#[cfg(not(target_env = "msvc"))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use diesel::connection::{Instrumentation, InstrumentationEvent, set_default_instrumentation};
use diesel::r2d2::{ConnectionManager, Pool};
use diesel::{PgConnection, QueryableByName, RunQueryDsl};
use diesel_migrations::{EmbeddedMigrations, MigrationHarness, embed_migrations};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tracing::{error, info, warn};

mod commands;
mod log_format;
mod migration_email_reporter;
mod telemetry;

use commands::{
    handle_archive, handle_dump_aircraft_dbs, handle_fix_address_types, handle_ingest,
    handle_load_data, handle_pull_airspaces, handle_pull_data, handle_resurrect, handle_run,
    handle_seed_test_data, handle_sitemap_generation, handle_station_xref,
};
use migration_email_reporter::{
    MigrationEmailConfig, MigrationReport, send_migration_email_report,
};

// Embed migrations at compile time
pub const MIGRATIONS: EmbeddedMigrations = embed_migrations!("migrations/");

/// How long `soar migrate` waits for another migration to finish before giving up
const MIGRATION_LOCK_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const MIGRATION_LOCK_RETRY_INTERVAL: Duration = Duration::from_secs(5);

#[derive(QueryableByName)]
struct LockResult {
    #[diesel(sql_type = diesel::sql_types::Bool)]
    pg_try_advisory_lock: bool,
}

#[derive(QueryableByName)]
struct UnlockResult {
    #[diesel(sql_type = diesel::sql_types::Bool)]
    pg_advisory_unlock: bool,
}

/// Release the migration lock, warning if this session did not actually hold it.
///
/// `pg_advisory_unlock` returns false rather than failing in that case, which means the
/// lock is still held by another session (e.g. because a pooler switched connections).
fn release_migration_lock(connection: &mut PgConnection, lock_id: i64) {
    match diesel::sql_query(format!("SELECT pg_advisory_unlock({lock_id})"))
        .get_result::<UnlockResult>(connection)
    {
        Ok(result) if result.pg_advisory_unlock => info!("Migration lock released"),
        Ok(_) => warn!(
            "Migration lock was not held by this session and may still be held by another one. \
             Migrations must connect directly to PostgreSQL, not through a transaction pooler"
        ),
        // Don't fail - the lock is released when the session ends anyway
        Err(e) => warn!("Failed to release migration lock: {e}"),
    }
}

/// Add connection parameters to a database URL.
///
/// libpq lets a `port` parameter override the port earlier in the URL.
fn build_database_url(base_url: &str, app_name: &str, port: Option<u16>) -> String {
    let separator = if base_url.contains('?') { '&' } else { '?' };
    let mut url = format!("{base_url}{separator}application_name={app_name}");
    if let Some(port) = port {
        url.push_str(&format!("&port={port}"));
    }
    url
}

#[derive(Parser)]
#[command(name = "soar")]
#[command(about = "SOAR - Soaring Observation And Records")]
#[command(version = env!("VERGEN_GIT_DESCRIBE"))]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Generate sitemap files for the website
    Sitemap {
        /// Static root directory where sitemap files will be stored (defaults to SITEMAP_ROOT env var)
        #[arg(long)]
        static_root: Option<String>,
    },
    /// Load aircraft model and registration data, receivers, and devices from files
    ///
    /// Aircraft registrations and models should come from the "releasable aircraft" FAA database.
    /// Airports and runways should come from "our airports" database.
    /// Receivers JSON file can be created from <https://github.com/hut8/ogn-rdb>
    /// Devices file should be the unified FlarmNet database from <https://turbo87.github.io/united-flarmnet/united.fln>
    LoadData {
        /// Path to the aircraft model data file (from ACFTREF.txt in the "releasable aircraft" FAA database
        /// <https://www.faa.gov/licenses_certificates/aircraft_certification/aircraft_registry/releasable_aircraft_download>)
        /// <https://registry.faa.gov/database/ReleasableAircraft.zip>
        #[arg(long)]
        aircraft_models: Option<String>,
        /// Path to the aircraft registrations data file (from MASTER.txt in the "releasable aircraft" FAA database)
        /// <https://www.faa.gov/licenses_certificates/aircraft_certification/aircraft_registry/releasable_aircraft_download>
        /// <https://registry.faa.gov/database/ReleasableAircraft.zip>
        #[arg(long)]
        aircraft_registrations: Option<String>,
        /// Path to the airports CSV file (from "our airports" database)
        /// <https://davidmegginson.github.io/ourairports-data/airports.csv>
        #[arg(long)]
        airports: Option<String>,
        /// Path to the runways CSV file (from "our airports" database)
        /// <https://davidmegginson.github.io/ourairports-data/runways.csv>
        #[arg(long)]
        runways: Option<String>,
        /// Path to the receivers JSON file (can be created from <https://github.com/hut8/ogn-rdb>)
        #[arg(long)]
        receivers: Option<String>,
        /// Path to the devices file (unified FlarmNet database from <https://turbo87.github.io/united-flarmnet/united.fln>)
        #[arg(long)]
        devices: Option<String>,
        /// Path to the ADS-B Exchange basic aircraft database JSON file
        /// <http://downloads.adsbexchange.com/downloads/basic-ac-db.json.gz>
        #[arg(long)]
        adsb_exchange: Option<String>,
        /// Geocode registered addresses of aircraft belonging to clubs that haven't been geocoded yet
        #[arg(long)]
        geocode: bool,
        /// Link soaring clubs to their nearest airports (within 10 miles) as home bases
        #[arg(long)]
        link_home_bases: bool,
    },
    /// Pull data from HTTP sources and then load it
    ///
    /// Downloads airports and runways data from ourairports-data, creates a temporary directory,
    /// and then invokes the same procedures as load-data.
    PullData {},
    /// Pull airspace data from OpenAIP
    ///
    /// Downloads airspace boundaries from OpenAIP API and stores them in the database.
    /// Requires OPENAIP_API_KEY environment variable.
    /// Data is licensed under CC BY-NC 4.0 (non-commercial use only).
    PullAirspaces {
        /// Perform incremental sync (only fetch updated airspaces since last successful sync)
        #[arg(long)]
        incremental: bool,

        /// Filter by specific countries (ISO 3166-1 alpha-2 codes, comma-separated)
        /// Example: --countries US,CA,MX
        #[arg(long, value_delimiter = ',')]
        countries: Option<Vec<String>>,
    },
    /// Unified ingestion service for OGN (APRS) and ADS-B messages (uses persistent queues + Unix socket)
    ///
    /// Data sources are configured via a TOML config file. The file is watched for changes
    /// and streams are hot-reloaded without process restart.
    ///
    /// Config path resolution: SOAR_INGEST_CONFIG env var > /etc/soar/ingest.toml > ./ingest.toml
    Ingest {
        /// Path to the ingest config TOML file (overrides default path resolution)
        #[arg(long)]
        config: Option<String>,
    },
    /// Run the main APRS processing service
    Run {
        /// Base directory for message archive (optional)
        #[arg(long)]
        archive_dir: Option<String>,

        /// Enable automatic archiving (uses /var/lib/soar/archive if writable, otherwise $HOME/soar-archive/)
        #[arg(long)]
        archive: bool,

        /// NATS server URL for pub/sub
        #[arg(long, default_value = "nats://localhost:4222")]
        nats_url: String,

        /// APRS type(s) to suppress from processing (e.g., OGADSB, OGFLR)
        /// Can be specified multiple times to suppress multiple types
        #[arg(long)]
        suppress_aprs_type: Vec<String>,

        /// OGN aircraft type(s) to skip processing (e.g., JetTurboprop, Glider)
        /// Can be specified multiple times to skip multiple types
        #[arg(long)]
        skip_ogn_aircraft_type: Vec<String>,

        /// Disable APRS/OGN message consumption from NATS
        #[arg(long)]
        no_aprs: bool,

        /// Disable ADS-B (Beast) message consumption from NATS
        #[arg(long)]
        no_adsb: bool,

        /// Listen for TCP connections from remote ingest instances.
        /// Can be specified multiple times (e.g., --tcp-listen 127.0.0.1:9384)
        #[arg(long)]
        tcp_listen: Vec<String>,

        /// Also listen on the Tailscale interface for TCP connections.
        /// Discovers the Tailscale IPv4 address via `tailscale ip -4`.
        /// Uses port 9384 by default, or specify a custom port.
        #[arg(long, default_missing_value = "9384", num_args = 0..=1)]
        listen_tailscale: Option<u16>,

        /// Enable tokio-console for async task monitoring (port 6669)
        #[arg(long)]
        enable_tokio_console: bool,
    },
    /// Start the web server
    Web {
        /// Port to bind the web server to
        #[arg(long, default_value = "61225")]
        port: u16,

        /// Interface to bind the web server to
        #[arg(long, default_value = "localhost")]
        interface: String,

        /// Enable test mode (auto-generates JWT_SECRET, sets test database and NATS)
        #[arg(long)]
        test_mode: bool,

        /// Enable tokio-console for async task monitoring (port 6670)
        #[arg(long)]
        enable_tokio_console: bool,
    },
    /// Archive old data to compressed CSV files and delete from database
    ///
    /// Archives data in correct order to respect foreign key constraints:
    /// 1. Fixes (children - reference flights and raw_messages)
    /// 2. ReceiverStatuses (children - reference raw_messages)
    /// 3. Flights (parents - after fixing self-references)
    /// 4. RawMessages (parents - archived last)
    ///
    /// Default: Uses 45 days ago, which archives all data 45+ days old
    ///
    /// Each day's data is written to files named YYYYMMDD-{table}.csv.zst
    Archive {
        /// Maximum age of data to keep in days (archives data older than this)
        /// Defaults to 45 days if not specified.
        #[arg(long, value_name = "DAYS", conflicts_with = "before")]
        max_age_days: Option<i64>,

        /// Archive data before this date (YYYY-MM-DD format, exclusive, UTC)
        /// Cannot be a future date. All tables archive data before this date.
        /// DEPRECATED: Use --max-age-days instead.
        #[arg(long, value_name = "BEFORE_DATE")]
        before: Option<String>,

        /// Directory where archive files will be stored
        #[arg(long)]
        archive_path: String,
    },
    /// Resurrect archived data from compressed CSV files back into the database
    ///
    /// Restores data from archive files in the reverse order of archival to respect foreign key constraints:
    /// 1. AprsMessages (must be restored first)
    /// 2. Fixes and ReceiverStatuses (depend on aprs_messages)
    /// 3. Flights (depend on fixes)
    ///
    /// Reads files named YYYYMMDD-{table}.csv.zst for the specified date
    Resurrect {
        /// Date to resurrect (YYYY-MM-DD format, UTC)
        /// Will look for archive files for this specific date
        #[arg(value_name = "DATE")]
        date: String,

        /// Directory where archive files are stored
        #[arg(long)]
        archive_path: String,
    },
    /// Verify runtime initialization (Sentry, tracing, tokio-console)
    ///
    /// Tests that the runtime can initialize without panicking. Used for CI/CD
    /// to catch configuration issues like missing tokio_unstable flag.
    VerifyRuntime {
        /// Enable tokio-console for async task monitoring (port 7779)
        #[arg(long)]
        enable_tokio_console: bool,
    },
    /// Run database migrations
    ///
    /// Runs all pending database migrations and exits. This is the only command that
    /// runs migrations - other commands (run, web, etc.) skip migrations on startup.
    /// Run this command before starting services after deploying a new version.
    Migrate {},
    /// Seed test data for E2E testing
    ///
    /// Creates a known set of test data for E2E tests:
    /// - Test user with known credentials (configurable via env vars)
    /// - Test club
    /// - Test devices
    ///
    /// Environment variables:
    /// - TEST_USER_EMAIL (default: test@example.com)
    /// - TEST_USER_PASSWORD (default: testpassword123)
    /// - TEST_USER_FIRST_NAME (default: Test)
    /// - TEST_USER_LAST_NAME (default: User)
    SeedTestData {},
    /// Run all scheduled aggregation tasks
    ///
    /// Aggregates data for analytics and coverage visualization. This includes:
    /// - H3 coverage hexes from position fixes
    /// - Flight analytics (daily/hourly stats, duration buckets)
    /// - Aircraft analytics (per-aircraft stats with z-scores)
    /// - Club and airport analytics
    ///
    /// If start/end dates are omitted, automatically determines what needs aggregation by:
    /// - Finding the most recent coverage date in the database
    /// - Aggregating from (last coverage date + 1) to yesterday
    /// - If no coverage exists, defaults to 30 days ago
    ///
    /// Example: soar run-aggregates --start-date 2025-12-25 --end-date 2025-12-26 --resolutions 6,7,8
    /// Example: soar run-aggregates --resolutions 6,7,8  (auto-detect date range)
    RunAggregates {
        /// Start date for aggregation (YYYY-MM-DD). If omitted, auto-detects from database.
        #[arg(long)]
        start_date: Option<chrono::NaiveDate>,

        /// End date for aggregation (YYYY-MM-DD). If omitted, defaults to yesterday.
        #[arg(long)]
        end_date: Option<chrono::NaiveDate>,

        /// H3 resolutions to aggregate (comma-separated, e.g., "3,4,5,6,7,8")
        /// Resolution 3: ~12,400km² per hex, Resolution 4: ~1,770km² per hex, Resolution 5: ~252km² per hex, Resolution 6: ~36km² per hex, Resolution 7: ~5km² per hex, Resolution 8: ~0.7km² per hex
        #[arg(long, default_value = "3,4,5,6,7,8", value_delimiter = ',')]
        resolutions: Vec<i16>,
    },
    /// Dump aircraft databases (FlarmNet and ADS-B Exchange) to JSONL file
    ///
    /// Downloads the unified FlarmNet database from <https://turbo87.github.io/united-flarmnet/united.fln>
    /// and the ADS-B Exchange database from <https://downloads.adsbexchange.com/downloads/basic-ac-db.json.gz>,
    /// then exports all aircraft records to a JSONL (JSON Lines) file.
    /// Each line contains one complete aircraft record with all fields.
    DumpAircraftDbs {
        /// Output file path for JSONL export
        #[arg(value_name = "OUTPUT_FILE")]
        output: String,
        /// Optional local FlarmNet source file (if not specified, downloads from remote)
        #[arg(long)]
        flarmnet_source: Option<String>,
        /// Optional local ADS-B Exchange source file (if not specified, downloads from remote)
        #[arg(long)]
        adsb_source: Option<String>,
    },
    /// One-time fix: move misidentified aircraft addresses to correct typed columns
    ///
    /// Aircraft created from live APRS data had their address routed to other_address
    /// instead of the correct column (icao_address, flarm_address, ogn_address) because
    /// the address_type from the OGN ID field was not used. This command re-parses raw
    /// messages to determine the correct address_type and moves addresses accordingly.
    FixAddressTypes {
        /// Only report what would be changed without making any modifications
        #[arg(long)]
        dry_run: bool,
    },
    /// Cross-reference FAI glider tracking stations against our receivers table
    ///
    /// Fetches the station list from <https://glidertracking.fai.org/stations.php> and
    /// compares it with the receivers in the SOAR database. Reports stations only in FAI,
    /// only in SOAR, and location mismatches exceeding ~1 km (0.01°).
    StationXref {
        /// Print all entries (not just counts)
        #[arg(long)]
        verbose: bool,
    },
}

// Query logger that logs SQL statements to tracing
struct QueryLogger;

impl Instrumentation for QueryLogger {
    fn on_connection_event(&mut self, event: InstrumentationEvent<'_>) {
        match event {
            InstrumentationEvent::StartQuery { query, .. } => {
                info!("Executing SQL: {}", query);
            }
            InstrumentationEvent::FinishQuery {
                query,
                error: Some(err),
                ..
            } => {
                warn!("Query failed: {} - Error: {}", query, err);
            }
            _ => {} // Ignore other events
        }
    }
}

/// Find the git repository root by walking up the directory tree
fn find_git_root() -> Result<PathBuf> {
    let current_dir = env::current_dir().context("Failed to get current directory")?;

    let mut path = current_dir.as_path();
    loop {
        let git_dir = path.join(".git");
        if git_dir.exists() {
            return Ok(path.to_path_buf());
        }

        match path.parent() {
            Some(parent) => path = parent,
            None => {
                return Err(anyhow::anyhow!(
                    "Could not find .git directory. Started from: {}",
                    current_dir.display()
                ));
            }
        }
    }
}

/// Dump database schema to schema.sql if not in production, staging, test, or CI
fn dump_schema_if_non_production(database_url: &str) -> Result<()> {
    // Check environment
    let soar_env = env::var("SOAR_ENV").unwrap_or_default();
    let is_production = soar_env == "production";
    let is_staging = soar_env == "staging";
    let is_test = soar_env == "test";
    let is_ci = env::var("CI").is_ok();

    if is_production {
        info!("Skipping schema dump in production environment");
        return Ok(());
    }

    if is_staging {
        info!("Skipping schema dump in staging environment");
        return Ok(());
    }

    if is_test {
        info!("Skipping schema dump in test environment");
        return Ok(());
    }

    if is_ci {
        info!("Skipping schema dump in CI environment");
        return Ok(());
    }

    info!("Dumping database schema to schema.sql...");

    // Run pg_dump with flags to ensure deterministic output
    let output = std::process::Command::new("pg_dump")
        .arg("--schema-only") // Only dump schema, not data
        .arg("--no-owner") // Don't include ownership commands
        .arg("--no-privileges") // Don't include GRANT/REVOKE
        .arg("--no-tablespaces") // Don't include tablespace assignments
        .arg("--no-comments") // Don't include comments (may contain timestamps)
        .arg("--restrict-key=SOAR") // Use fixed key to prevent random \restrict hash changes
        .arg(database_url)
        .output()
        .context("Failed to execute pg_dump - is PostgreSQL client installed?")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(anyhow::anyhow!("pg_dump failed: {}", stderr));
    }

    // Write output to schema.sql in repository root
    // Find the repository root by looking for .git directory
    let repo_root = find_git_root().context("Failed to find repository root (.git directory)")?;
    let schema_path = repo_root.join("schema.sql");
    std::fs::write(&schema_path, &output.stdout).context("Failed to write schema.sql")?;

    info!("Successfully dumped schema to {}", schema_path.display());
    Ok(())
}

/// Read system load average from /proc/loadavg (Linux only)
/// Returns a formatted string like "load=1.23,2.34,3.45" or "load=unavailable" on error
fn get_system_load() -> String {
    match fs::read_to_string("/proc/loadavg") {
        Ok(contents) => {
            // Format: "1.23 2.34 3.45 1/234 12345"
            // We want the first three numbers (1min, 5min, 15min load averages)
            let parts: Vec<&str> = contents.split_whitespace().collect();
            if parts.len() >= 3 {
                format!("load={},{},{}", parts[0], parts[1], parts[2])
            } else {
                "load=unavailable".to_string()
            }
        }
        Err(_) => "load=unavailable".to_string(),
    }
}

/// Migration result containing the pool and migration information
pub struct MigrationResult {
    pub pool: Pool<ConnectionManager<PgConnection>>,
    pub applied_migrations: Vec<String>,
    pub duration_secs: f64,
}

async fn setup_diesel_database(
    app_name_prefix: &str,
    run_migrations: bool,
) -> Result<MigrationResult> {
    let migration_start = std::time::Instant::now();

    // Load environment variables from .env file
    dotenvy::dotenv().ok();

    // Get the database URL from environment variables
    let base_database_url =
        env::var("DATABASE_URL").expect("DATABASE_URL must be set in environment variables");

    // Construct application_name from command and environment
    let soar_env = env::var("SOAR_ENV").unwrap_or_default();
    let app_name = match soar_env.as_str() {
        "staging" => format!("{}-staging", app_name_prefix),
        "" => format!("{}-dev", app_name_prefix),
        _ => app_name_prefix.to_string(), // production or other
    };

    // DATABASE_URL points at pgdog, whose transaction pooling can run each query in a
    // different PostgreSQL session. The migration lock belongs to a single session, so
    // migrations must bypass pgdog. Set by soar-migrate@.service.
    let direct_port = match env::var("MIGRATION_DATABASE_PORT") {
        Ok(port) if run_migrations => Some(
            port.parse::<u16>()
                .with_context(|| format!("Invalid MIGRATION_DATABASE_PORT: {port}"))?,
        ),
        _ => None,
    };
    if let Some(port) = direct_port {
        info!("Connecting directly to PostgreSQL on port {port} for migrations");
    }

    // Append application_name to DATABASE_URL for PostgreSQL connection tracking
    let database_url = build_database_url(&base_database_url, &app_name, direct_port);

    info!(
        "Connecting to PostgreSQL with application_name: {}",
        app_name
    );

    // Clone for schema dump later (database_url will be moved into ConnectionManager)
    let database_url_for_dump = database_url.clone();

    // Create a Diesel connection pool - sized for pgdog in front
    // pgdog handles actual PostgreSQL connection pooling:
    // - pgdog default_pool_size: 100 (actual PG connections per db/user pair)
    // In transaction mode, pgdog multiplexes: r2d2 connections are just client
    // connections to pgdog, and actual PG connections are only held during
    // transactions. Multiple processes (run, web, archive, pull-data) each create
    // their own pool, but periodic jobs only use a handful of connections in practice
    // since r2d2 creates connections on demand. The 75 limit mainly matters for
    // the `run` command which has high concurrency:
    // - 50 OGN workers + 50 Beast workers + 50 SBS workers (batched, so ~3 batcher tasks)
    // - Flight lifecycle (takeoffs, landings, timeouts, bounding box calculations)
    // - Web API handlers, receiver updates, etc.
    let manager = ConnectionManager::<PgConnection>::new(database_url);
    let pool = Pool::builder()
        .max_size(75)
        .min_idle(Some(5))
        .build(manager)
        .map_err(|e| anyhow::anyhow!("Failed to create Diesel connection pool: {e}"))?;

    info!("Successfully created Diesel connection pool (max connections: 75)");

    // Skip migrations if not requested (staging/production services should use `soar migrate`)
    if !run_migrations {
        info!("Skipping migrations (use `soar migrate` to run migrations)");
        let duration_secs = migration_start.elapsed().as_secs_f64();
        return Ok(MigrationResult {
            pool,
            applied_migrations: vec![],
            duration_secs,
        });
    }

    // Run embedded migrations with a PostgreSQL advisory lock
    info!("Running database migrations...");
    let mut connection = pool
        .get()
        .map_err(|e| anyhow::anyhow!("Failed to get database connection for migrations: {e}"))?;

    // Use a fixed, unique lock ID for migrations (arbitrary but consistent)
    // This ensures only one process can run migrations at a time
    let migration_lock_id: i64 = 19150118; // Ordinal Positions of "SOAR" in English alphabet: S(19) O(15) A(1) R(18)

    // Use session-scoped advisory lock with retry logic
    info!("Attempting to acquire migration lock...");

    // Try to acquire the lock with retries, giving up if it stays unavailable
    let lock_wait_start = Instant::now();
    let mut attempts = 0;
    let mut lock_acquired = false;

    while !lock_acquired {
        let lock_result =
            diesel::sql_query(format!("SELECT pg_try_advisory_lock({migration_lock_id})"))
                .get_result::<LockResult>(&mut connection)
                .map_err(|e| {
                    anyhow::anyhow!("Failed to attempt migration lock acquisition: {e}")
                })?;

        let result = lock_result.pg_try_advisory_lock;

        if result {
            lock_acquired = true;
            info!("Migration lock acquired on attempt {}", attempts + 1);
        } else {
            attempts += 1;
            if lock_wait_start.elapsed() >= MIGRATION_LOCK_TIMEOUT {
                return Err(anyhow::anyhow!(
                    "Migration lock still unavailable after {} seconds. No migrations were run. \
                     Find the session holding it with: \
                     SELECT pid FROM pg_locks WHERE locktype = 'advisory' AND objid = {}",
                    lock_wait_start.elapsed().as_secs(),
                    migration_lock_id
                ));
            }
            info!(
                "Migration lock unavailable, retrying in {} seconds... (attempt {})",
                MIGRATION_LOCK_RETRY_INTERVAL.as_secs(),
                attempts
            );
            std::thread::sleep(MIGRATION_LOCK_RETRY_INTERVAL);
        }
    }

    info!("Migration lock acquired successfully");

    // Check for pending migrations before running them
    match connection.pending_migrations(MIGRATIONS) {
        Ok(pending) => {
            if pending.is_empty() {
                info!("No pending migrations found");
            } else {
                info!("Found {} pending migration(s) to apply:", pending.len());
                for migration in &pending {
                    info!("  - Will apply: {}", migration.name());
                }
            }
        }
        Err(e) => {
            warn!("Could not list pending migrations: {}", e);
        }
    };

    // Run migrations in a background thread while printing progress to keep SSH alive
    // This prevents GitHub Actions from timing out during long migrations
    let migration_start_time = Instant::now();
    info!("running migration: elapsed=0s {}", get_system_load());

    // Use a channel to receive the migration result from the background thread
    // The thread handles both migration execution and lock release
    let (tx, rx) = mpsc::channel::<Result<Vec<String>, String>>();

    // Clone database URL for schema dump (done in main thread after migration completes)
    let database_url_for_dump_clone = database_url_for_dump.clone();

    // Spawn the migration in a separate thread
    // The thread runs migrations and releases the lock before returning
    std::thread::spawn(move || {
        let result = match connection.run_pending_migrations(MIGRATIONS) {
            Ok(applied_migrations) => {
                let migration_names: Vec<String> =
                    applied_migrations.iter().map(|m| m.to_string()).collect();

                release_migration_lock(&mut connection, migration_lock_id);

                Ok(migration_names)
            }
            Err(migration_error) => {
                // Release the advisory lock even if migrations failed
                release_migration_lock(&mut connection, migration_lock_id);

                Err(format!("{migration_error}"))
            }
        };
        let _ = tx.send(result);
    });

    // Poll for completion while printing progress every 30 seconds
    let progress_interval = Duration::from_secs(30);
    let mut last_progress = Instant::now();

    let migration_result = loop {
        // Check if migration completed
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(result) => break result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Migration still running - print progress if interval elapsed
                if last_progress.elapsed() >= progress_interval {
                    let elapsed = migration_start_time.elapsed().as_secs();
                    info!(
                        "running migration: elapsed={}s {}",
                        elapsed,
                        get_system_load()
                    );
                    last_progress = Instant::now();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // Thread panicked or was otherwise lost
                return Err(anyhow::anyhow!("Migration thread terminated unexpectedly"));
            }
        }
    };

    // Handle migration result
    let applied_migration_names = match migration_result {
        Ok(migration_names) => {
            if migration_names.is_empty() {
                info!("No pending migrations to apply");
            } else {
                info!(
                    "Successfully applied {} migration(s):",
                    migration_names.len()
                );
                for migration in &migration_names {
                    info!("  - Applied migration: {}", migration);
                }
            }
            info!("Database migrations completed successfully");

            // Dump schema to schema.sql (non-production only)
            dump_schema_if_non_production(&database_url_for_dump_clone)?;

            migration_names
        }
        Err(migration_error) => {
            return Err(anyhow::anyhow!(
                "Failed to run migrations: {migration_error}"
            ));
        }
    };

    let duration_secs = migration_start.elapsed().as_secs_f64();

    Ok(MigrationResult {
        pool,
        applied_migrations: applied_migration_names,
        duration_secs,
    })
}

/// Determine the best archive directory to use
fn determine_archive_dir() -> Result<String> {
    let var_lib_soar_archive = "/var/lib/soar/archive";

    // Check if /var/lib/soar/archive exists and is writable
    if Path::new(var_lib_soar_archive).exists() {
        // Test if we can write to it by trying to create a temporary file
        let test_file = format!("{}/test_write_{}", var_lib_soar_archive, std::process::id());
        match fs::write(&test_file, b"test") {
            Ok(()) => {
                // Clean up test file
                let _ = fs::remove_file(&test_file);
                info!("Using archive directory: {}", var_lib_soar_archive);
                return Ok(var_lib_soar_archive.to_string());
            }
            Err(_) => {
                info!(
                    "/var/lib/soar/archive exists but is not writable, falling back to $HOME/soar-archive/"
                );
            }
        }
    }

    // Fallback to $HOME/soar-archive/
    let home_dir =
        env::var("HOME").map_err(|_| anyhow::anyhow!("HOME environment variable not set"))?;
    let home_archive = format!("{home_dir}/soar-archive");

    // Create the directory if it doesn't exist
    fs::create_dir_all(&home_archive)
        .map_err(|e| anyhow::anyhow!("Failed to create archive directory {home_archive}: {e}"))?;

    info!("Using archive directory: {}", home_archive);
    Ok(home_archive)
}

/// Discover the Tailscale IPv4 address by running `tailscale ip -4`.
///
/// If Tailscale returns multiple addresses (one per line), uses the first one.
async fn discover_tailscale_ip() -> Result<String> {
    let output = tokio::process::Command::new("tailscale")
        .args(["ip", "-4"])
        .output()
        .await
        .context("Failed to run `tailscale ip -4` — is Tailscale installed?")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!(
            "`tailscale ip -4` exited with {}: {}",
            output.status,
            stderr.trim()
        );
    }

    let stdout = String::from_utf8(output.stdout).context("Tailscale returned non-UTF8 output")?;

    // tailscale ip -4 can return multiple addresses (one per line); take the first
    let ip = stdout
        .lines()
        .find(|line| !line.trim().is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("`tailscale ip -4` returned empty output — is Tailscale connected?")
        })?
        .trim()
        .to_string();

    // Validate it parses as an IP address
    ip.parse::<std::net::Ipv4Addr>()
        .with_context(|| format!("Tailscale returned invalid IPv4 address: {}", ip))?;

    Ok(ip)
}

#[tokio::main]
async fn main() -> Result<()> {
    // Load environment variables from .env file early
    dotenvy::dotenv().ok();

    // Check if we're in production or staging mode
    let soar_env = env::var("SOAR_ENV").unwrap_or_default();
    let is_production = soar_env == "production";
    let is_staging = soar_env == "staging";

    // Initialize Sentry for error tracking (must be done early, guard must stay alive)
    //
    // Two-layer rate limiting to stay within the Sentry free plan (10K events/month):
    //
    // 1. Monthly budget: hard cap on total events per calendar month.
    //    Packs (month_id, count) into AtomicU64 — upper 32 = year*12+month0, lower 32 = count.
    //    Default 9,000 (90% of 10K quota). Override with SENTRY_MONTHLY_BUDGET env var.
    //
    // 2. Per-minute rate limit: smooths out bursts within the monthly budget.
    //    Packs (minute, count) into AtomicU64 — upper 32 = unix minute, lower 32 = count.
    static SENTRY_RATE_LIMIT: AtomicU64 = AtomicU64::new(0);
    static SENTRY_MONTHLY_COUNTER: AtomicU64 = AtomicU64::new(0);
    static SENTRY_BUDGET_EXHAUSTED_LOGGED: AtomicBool = AtomicBool::new(false);
    const SENTRY_MAX_EVENTS_PER_MINUTE: u32 = 5;
    let sentry_monthly_budget: u32 = env::var("SENTRY_MONTHLY_BUDGET")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(9_000);

    let _sentry_guard = if let Ok(dsn) = env::var("SENTRY_DSN") {
        if !dsn.is_empty() {
            let guard = sentry::init((
                dsn,
                sentry::ClientOptions::new()
                    .release(env!("VERGEN_GIT_DESCRIBE"))
                    .environment(soar_env.clone())
                    // Sample rate for performance tracing (transactions), not error capture
                    .traces_sample_rate(if is_production { 0.01 } else { 0.1 })
                    .before_send(move |mut event| {
                        // Filter out transient database errors (e.g. during PostgreSQL restarts)
                        const TRANSIENT_PATTERNS: &[&str] = &[
                            "the database system is shutting down",
                            "terminating connection due to administrator command",
                            "server closed the connection unexpectedly",
                        ];

                        if let Some(ref msg) = event.message
                            && TRANSIENT_PATTERNS.iter().any(|p| msg.contains(p))
                        {
                            warn!(message = %msg, "Filtering transient database error from Sentry");
                            return None;
                        }

                        for exc in event.exception.values.iter() {
                            if let Some(ref val) = exc.value
                                && TRANSIENT_PATTERNS.iter().any(|p| val.contains(p))
                            {
                                warn!(exception = %val, "Filtering transient database error from Sentry");
                                return None;
                            }
                        }

                        // Group known high-volume errors into single Sentry issues
                        if let Some(ref msg) = event.message
                            && msg.contains("callsign mismatch")
                        {
                            event.fingerprint =
                                std::borrow::Cow::Owned(vec![std::borrow::Cow::Borrowed(
                                    "callsign-mismatch",
                                )]);
                        }

                        // Label unlabeled OpenTelemetry SDK events (e.g. OTLP export failures)
                        if event.message.as_deref().unwrap_or("").is_empty()
                            && let Some(logger) = event.logger.as_deref()
                            && logger.starts_with("opentelemetry")
                        {
                            // Extract error from "Rust Tracing Fields" context
                            let error_detail = event
                                .contexts
                                .get("Rust Tracing Fields")
                                .and_then(|ctx| match ctx {
                                    sentry::protocol::Context::Other(map) => map.get("error"),
                                    _ => None,
                                })
                                .and_then(|v| v.as_str())
                                .unwrap_or("unknown error");
                            event.message =
                                Some(format!("OpenTelemetry export failed: {error_detail}"));
                            event.fingerprint =
                                std::borrow::Cow::Owned(vec![std::borrow::Cow::Borrowed(
                                    "opentelemetry-export-failed",
                                )]);
                        }

                        // Two-gate rate limiting: both monthly budget and per-minute limit
                        // must pass. We increment both counters atomically only when the
                        // event passes both gates, so per-minute drops don't waste budget.
                        let now = chrono::Utc::now();
                        let now_minute = (now.timestamp() as u64 / 60) as u32;
                        let month_id = {
                            use chrono::Datelike;
                            (now.year() as u32) * 12 + now.month0()
                        };

                        loop {
                            // Snapshot both counters
                            let monthly_current = SENTRY_MONTHLY_COUNTER.load(Ordering::Relaxed);
                            let rate_current = SENTRY_RATE_LIMIT.load(Ordering::Relaxed);

                            let stored_month = (monthly_current >> 32) as u32;
                            let monthly_count = monthly_current as u32;
                            let stored_minute = (rate_current >> 32) as u32;
                            let minute_count = rate_current as u32;

                            // Gate 1: monthly budget
                            if stored_month == month_id && monthly_count >= sentry_monthly_budget {
                                if !SENTRY_BUDGET_EXHAUSTED_LOGGED.swap(true, Ordering::Relaxed) {
                                    warn!(
                                        budget = sentry_monthly_budget,
                                        sent = monthly_count,
                                        "Sentry monthly event budget exhausted, dropping remaining events"
                                    );
                                }
                                metrics::counter!("sentry.events.budget_exhausted").increment(1);
                                return None;
                            }

                            // Gate 2: per-minute rate limit
                            let effective_minute = std::cmp::max(now_minute, stored_minute);
                            let new_minute_count = if effective_minute != stored_minute {
                                1u32
                            } else if minute_count < SENTRY_MAX_EVENTS_PER_MINUTE {
                                minute_count + 1
                            } else {
                                return None; // Over per-minute limit
                            };

                            // Both gates passed — atomically increment both counters
                            let (new_month_id, new_monthly_count) = if stored_month != month_id {
                                SENTRY_BUDGET_EXHAUSTED_LOGGED.store(false, Ordering::Relaxed);
                                (month_id, 1u32)
                            } else {
                                (stored_month, monthly_count + 1)
                            };

                            let new_monthly_val =
                                ((new_month_id as u64) << 32) | (new_monthly_count as u64);
                            let new_rate_val =
                                ((effective_minute as u64) << 32) | (new_minute_count as u64);

                            // CAS both — if either fails, retry from the top
                            if SENTRY_MONTHLY_COUNTER
                                .compare_exchange_weak(
                                    monthly_current,
                                    new_monthly_val,
                                    Ordering::Relaxed,
                                    Ordering::Relaxed,
                                )
                                .is_err()
                            {
                                continue;
                            }
                            if SENTRY_RATE_LIMIT
                                .compare_exchange_weak(
                                    rate_current,
                                    new_rate_val,
                                    Ordering::Relaxed,
                                    Ordering::Relaxed,
                                )
                                .is_err()
                            {
                                // Rate CAS failed but monthly already incremented.
                                // This is benign: we consumed one budget slot but
                                // the event won't be sent. At worst this wastes a
                                // handful of slots under extreme contention.
                                continue;
                            }

                            return Some(event);
                        }
                    }),
            ));
            info!("Sentry initialized for environment: {}", soar_env);
            Some(guard)
        } else {
            None
        }
    } else {
        None
    };

    // Initialize OpenTelemetry for distributed tracing and observability
    // Note: Tracer initialization is deferred until after CLI parsing to get the component name
    // See tracer setup in each subcommand handler below

    let cli = Cli::parse();

    // Determine component name for OpenTelemetry service identification
    let component_name = match &cli.command {
        Commands::Run { .. } => "run",
        Commands::Web { .. } => "web",
        Commands::Ingest { .. } => "ingest",
        Commands::Migrate { .. } => "migrate",
        Commands::LoadData { .. } => "load-data",
        Commands::PullData { .. } => "pull-data",
        Commands::PullAirspaces { .. } => "pull-airspaces",
        Commands::Sitemap { .. } => "sitemap",
        Commands::Archive { .. } => "archive",
        Commands::Resurrect { .. } => "resurrect",
        Commands::VerifyRuntime { .. } => "verify-runtime",
        Commands::DumpAircraftDbs { .. } => "dump-aircraft-dbs",
        Commands::FixAddressTypes { .. } => "fix-address-types",
        Commands::SeedTestData { .. } => "seed-test-data",
        Commands::RunAggregates { .. } => "run-aggregates",
        Commands::StationXref { .. } => "station-xref",
    };

    // Initialize OpenTelemetry tracer with component name
    // This enables distributed tracing across SOAR services via OTLP export to Tempo
    let version = env!("VERGEN_GIT_DESCRIBE");
    let otel_enabled = match telemetry::init_tracer(&soar_env, component_name, version) {
        Ok(_) => {
            info!(
                "OpenTelemetry tracer initialized successfully - exporting traces to OTLP collector"
            );
            true
        }
        Err(e) => {
            warn!("Failed to initialize OpenTelemetry tracer: {}", e);
            false
        }
    };

    // Optionally initialize OpenTelemetry meter provider for OTLP metrics export
    // This runs alongside Prometheus metrics export
    if let Ok(_meter_provider) = telemetry::init_meter_provider(&soar_env, component_name, version)
    {
        info!(
            "OpenTelemetry OTLP metrics export initialized for {}",
            component_name
        );
    }

    // Initialize OpenTelemetry logger provider for log export to Loki via Alloy
    let logger_provider = match telemetry::init_logger_provider(&soar_env, component_name, version)
    {
        Ok(provider) => {
            info!("OpenTelemetry logger provider initialized - logs will export to Loki via Alloy");
            Some(provider)
        }
        Err(e) => {
            warn!("Failed to initialize OpenTelemetry logger provider: {}", e);
            None
        }
    };

    // Initialize tracing/tokio-console based on subcommand
    use tracing_subscriber::{
        EnvFilter, Layer, filter, layer::SubscriberExt, util::SubscriberInitExt,
    };

    // Create separate filter for fmt_layer (console output)
    // Use RUST_LOG if set, otherwise default based on environment
    // Note: async_nats is set to warn to suppress "slow consumers" INFO logs during high load
    // Note: pprof=warn suppresses INFO logs from pprof crate ("starting/stopping cpu profiler")
    // Note: log=warn suppresses any other log crate messages that might slip through
    let fmt_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        if is_production {
            EnvFilter::new("warn,hyper_util=info,rustls=info,async_nats=warn,pprof=warn,log=warn")
        } else if is_staging {
            EnvFilter::new("info,hyper_util=info,rustls=info,async_nats=warn,pprof=warn,log=warn")
        } else {
            // Development: debug by default, but suppress noisy OpenTelemetry internals
            EnvFilter::new(
                "debug,hyper_util=info,rustls=info,async_nats=warn,pprof=warn,log=warn,opentelemetry_sdk=info,opentelemetry_otlp=info,opentelemetry_http=info",
            )
        }
    });

    // Create filter for tokio-console layer (needs tokio=trace,runtime=trace for task visibility)
    let console_filter = EnvFilter::new("warn,tokio=trace,runtime=trace,pprof=warn,log=warn");

    // Create filter for OpenTelemetry layer - exclude tokio runtime internals to prevent
    // trace bloat from waker.clone/waker.drop events being attached to every span
    let otel_filter = EnvFilter::new("info,tokio=off,runtime=off,pprof=warn,log=warn");

    // Create filter for OpenTelemetry logs layer (Loki export)
    // - Production: info level only (no debug logs to Loki)
    // - Staging/Dev: debug for soar::* packages, info for external packages
    // This filters at the source to avoid sending logs that would be dropped anyway
    let logs_filter = if is_production {
        EnvFilter::new("info,tokio=off,runtime=off,pprof=warn,log=warn")
    } else {
        // Allow debug from soar crate, info from everything else
        EnvFilter::new("info,soar=debug,tokio=off,runtime=off,pprof=warn,log=warn")
    };

    // Helper to create logs layer - bridges tracing events to OpenTelemetry logs for Loki export
    // Returns unfiltered layer; filtering is applied inline using .with_filter()
    let create_logs_layer = || {
        logger_provider
            .as_ref()
            .map(opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge::new)
    };

    // Note: tracing-subscriber's "tracing-log" feature automatically bridges
    // `log` crate events to tracing. We use both `pprof=warn` and `log=warn` to suppress
    // the pprof crate's "starting/stopping cpu profiler" INFO-level messages

    // Create sentry-tracing layers to forward errors/warnings to Sentry
    // ERROR -> Sentry events, WARN/INFO -> breadcrumbs for context, INFO and above spans -> traces
    let registry = tracing_subscriber::registry()
        .with(sentry_tracing::SpanLayer::new().with_filter(filter::LevelFilter::INFO))
        .with(
            sentry_tracing::BreadcrumbLayer::new().with_filter(filter::filter_fn(|metadata| {
                matches!(
                    *metadata.level(),
                    tracing::Level::WARN | tracing::Level::INFO
                )
            })),
        )
        .with(sentry_tracing::ErrorLayer::new().with_filter(filter::LevelFilter::ERROR));

    let fmt_layer = filter::Filtered::new(
        tracing_subscriber::fmt::layer().event_format(log_format::TargetFirstFormat),
        fmt_filter,
    );

    match &cli.command {
        Commands::Run {
            enable_tokio_console,
            ..
        } => {
            if *enable_tokio_console {
                // Run subcommand uses tokio-console on port 6669
                let console_layer = filter::Filtered::new(
                    console_subscriber::ConsoleLayer::builder()
                        .server_addr(([0, 0, 0, 0], 6669))
                        .spawn(),
                    console_filter.clone(),
                );

                if otel_enabled {
                    let otel_layer = filter::Filtered::new(
                        tracing_opentelemetry::layer()
                            .with_tracer(opentelemetry::global::tracer(component_name)),
                        otel_filter.clone(),
                    );
                    registry
                        .with(fmt_layer)
                        .with(console_layer)
                        .with(otel_layer)
                        .with(create_logs_layer().map(|l| l.with_filter(logs_filter.clone())))
                        .init();
                    info!("OpenTelemetry tracing and logging layers integrated with subscriber");
                } else {
                    registry.with(fmt_layer).with(console_layer).init();
                }

                info!(
                    "tokio-console subscriber initialized on port 6669 - connect with `tokio-console http://localhost:6669`"
                );
            } else {
                // No tokio-console overhead
                if otel_enabled {
                    let otel_layer = filter::Filtered::new(
                        tracing_opentelemetry::layer()
                            .with_tracer(opentelemetry::global::tracer(component_name)),
                        otel_filter.clone(),
                    );
                    registry
                        .with(fmt_layer)
                        .with(otel_layer)
                        .with(create_logs_layer().map(|l| l.with_filter(logs_filter.clone())))
                        .init();
                    info!("OpenTelemetry tracing and logging layers integrated with subscriber");
                } else {
                    registry.with(fmt_layer).init();
                }
            }
        }
        Commands::VerifyRuntime {
            enable_tokio_console,
        } => {
            if *enable_tokio_console {
                // VerifyRuntime uses tokio-console on port 7779 to avoid conflict with Run
                let console_layer = filter::Filtered::new(
                    console_subscriber::ConsoleLayer::builder()
                        .server_addr(([0, 0, 0, 0], 7779))
                        .spawn(),
                    console_filter.clone(),
                );

                if otel_enabled {
                    let otel_layer = filter::Filtered::new(
                        tracing_opentelemetry::layer()
                            .with_tracer(opentelemetry::global::tracer(component_name)),
                        otel_filter.clone(),
                    );
                    registry
                        .with(fmt_layer)
                        .with(console_layer)
                        .with(otel_layer)
                        .with(create_logs_layer().map(|l| l.with_filter(logs_filter.clone())))
                        .init();
                    info!("OpenTelemetry tracing and logging layers integrated with subscriber");
                } else {
                    registry.with(fmt_layer).with(console_layer).init();
                }

                info!(
                    "tokio-console subscriber initialized on port 7779 - connect with `tokio-console http://localhost:7779`"
                );
            } else {
                // No tokio-console overhead
                if otel_enabled {
                    let otel_layer = filter::Filtered::new(
                        tracing_opentelemetry::layer()
                            .with_tracer(opentelemetry::global::tracer(component_name)),
                        otel_filter.clone(),
                    );
                    registry
                        .with(fmt_layer)
                        .with(otel_layer)
                        .with(create_logs_layer().map(|l| l.with_filter(logs_filter.clone())))
                        .init();
                    info!("OpenTelemetry tracing and logging layers integrated with subscriber");
                } else {
                    registry.with(fmt_layer).init();
                }
            }
        }
        Commands::Web {
            enable_tokio_console,
            ..
        } => {
            // Skip console subscriber in test mode to avoid port conflicts
            let is_test_mode = env::var("SOAR_ENV").map(|v| v == "test").unwrap_or(false);

            if is_test_mode {
                // Test mode: skip console subscriber
                if otel_enabled {
                    let otel_layer = filter::Filtered::new(
                        tracing_opentelemetry::layer()
                            .with_tracer(opentelemetry::global::tracer(component_name)),
                        otel_filter.clone(),
                    );
                    registry
                        .with(fmt_layer)
                        .with(otel_layer)
                        .with(create_logs_layer().map(|l| l.with_filter(logs_filter.clone())))
                        .init();
                    info!("OpenTelemetry tracing and logging layers integrated with subscriber");
                } else {
                    registry.with(fmt_layer).init();
                }
                info!("Running in test mode - console subscriber disabled");
            } else if *enable_tokio_console {
                // Production/development mode with tokio-console enabled
                let console_layer = filter::Filtered::new(
                    console_subscriber::ConsoleLayer::builder()
                        .server_addr(([0, 0, 0, 0], 6670))
                        .spawn(),
                    console_filter.clone(),
                );

                if otel_enabled {
                    let otel_layer = filter::Filtered::new(
                        tracing_opentelemetry::layer()
                            .with_tracer(opentelemetry::global::tracer(component_name)),
                        otel_filter.clone(),
                    );
                    registry
                        .with(fmt_layer)
                        .with(console_layer)
                        .with(otel_layer)
                        .with(create_logs_layer().map(|l| l.with_filter(logs_filter.clone())))
                        .init();
                    info!("OpenTelemetry tracing and logging layers integrated with subscriber");
                } else {
                    registry.with(fmt_layer).with(console_layer).init();
                }

                info!(
                    "tokio-console subscriber initialized on port 6670 - connect with `tokio-console http://localhost:6670`"
                );
            } else {
                // No tokio-console overhead
                if otel_enabled {
                    let otel_layer = filter::Filtered::new(
                        tracing_opentelemetry::layer()
                            .with_tracer(opentelemetry::global::tracer(component_name)),
                        otel_filter.clone(),
                    );
                    registry
                        .with(fmt_layer)
                        .with(otel_layer)
                        .with(create_logs_layer().map(|l| l.with_filter(logs_filter.clone())))
                        .init();
                    info!("OpenTelemetry tracing and logging layers integrated with subscriber");
                } else {
                    registry.with(fmt_layer).init();
                }
            }
        }
        _ => {
            // Other subcommands use regular tracing (no tokio-console overhead)
            if otel_enabled {
                let otel_layer = filter::Filtered::new(
                    tracing_opentelemetry::layer()
                        .with_tracer(opentelemetry::global::tracer(component_name)),
                    otel_filter.clone(),
                );
                registry
                    .with(fmt_layer)
                    .with(otel_layer)
                    .with(create_logs_layer().map(|l| l.with_filter(logs_filter.clone())))
                    .init();
                info!("OpenTelemetry tracing and logging layers integrated with subscriber");
            } else {
                registry.with(fmt_layer).init();
            }
        }
    }

    // Handle commands that don't need database access early.
    // Results are returned via log_command_result to ensure Sentry captures any errors.
    match &cli.command {
        Commands::VerifyRuntime {
            enable_tokio_console,
        } => {
            info!("Runtime verification successful:");
            info!("  ✓ Tracing subscriber initialized");
            if *enable_tokio_console {
                info!("  ✓ tokio-console layer initialized (port 7779)");
            }
            info!("  ✓ All runtime components ready");
            info!("Runtime verification PASSED");
            return Ok(());
        }
        Commands::Ingest { config } => {
            let result = handle_ingest(commands::ingest::IngestConfig {
                config_path: config.as_ref().map(std::path::PathBuf::from),
            })
            .await;
            return log_command_result(result, component_name);
        }
        Commands::DumpAircraftDbs {
            output,
            flarmnet_source,
            adsb_source,
        } => {
            let result = handle_dump_aircraft_dbs(
                output.clone(),
                flarmnet_source.clone(),
                adsb_source.clone(),
            )
            .await;
            return log_command_result(result, component_name);
        }
        _ => {
            // All other commands need database access
        }
    }

    // Check if we're in test mode and configure environment BEFORE database setup
    if let Commands::Web { test_mode, .. } = &cli.command
        && *test_mode
    {
        info!("Test mode enabled: configuring test environment");

        // Set JWT_SECRET for authentication
        // SAFETY: We're setting environment variables during startup before any threads are spawned.
        // This is safe because:
        // 1. We're in main() and haven't started the async runtime yet
        // 2. No other threads exist that could be reading these variables
        // 3. These are only set in test mode, not in production
        unsafe {
            env::set_var("JWT_SECRET", "test-jwt-secret-for-e2e-tests");
        }
        info!("  ✓ JWT_SECRET configured");

        // Set test database URL (if not already set)
        if env::var("DATABASE_URL").is_err() {
            unsafe {
                env::set_var(
                    "DATABASE_URL",
                    "postgres://postgres:postgres@localhost:5432/soar_test",
                );
            }
            info!("  ✓ DATABASE_URL set to test database");
        }

        // Set NATS URL (if not already set)
        if env::var("NATS_URL").is_err() {
            unsafe {
                env::set_var("NATS_URL", "nats://localhost:4222");
            }
            info!("  ✓ NATS_URL configured");
        }

        // Set SOAR_ENV to test (if not already set)
        if env::var("SOAR_ENV").is_err() {
            unsafe {
                env::set_var("SOAR_ENV", "test");
            }
            info!("  ✓ SOAR_ENV set to 'test'");
        }

        info!("Test environment configuration complete");
    }

    // Enable SQL query logging only for the migrate command
    if matches!(cli.command, Commands::Migrate {}) {
        set_default_instrumentation(|| Some(Box::new(QueryLogger)))
            .expect("Failed to set default instrumentation");
    }

    // Set up database connection for commands that need it
    // Only the Migrate command runs migrations; other commands skip them
    // Determine application name prefix based on command
    let app_name_prefix = match &cli.command {
        Commands::Run { .. } => "soar-run",
        Commands::Web { .. } => "soar-web",
        Commands::Archive { .. } => "soar-archive",
        Commands::Resurrect { .. } => "soar-resurrect",
        Commands::LoadData { .. } => "soar-load-data",
        Commands::PullData {} => "soar-pull-data",
        Commands::PullAirspaces { .. } => "soar-pull-airspaces",
        Commands::Sitemap { .. } => "soar-sitemap",
        Commands::Migrate {} => "soar-migrate",
        Commands::SeedTestData {} => "soar-seed-test-data",
        Commands::FixAddressTypes { .. } => "soar-fix-address-types",
        Commands::RunAggregates { .. } => "soar-run-aggregates",
        Commands::StationXref { .. } => "soar-station-xref",
        // These should not reach here due to early returns
        Commands::Ingest { .. } => unreachable!(),
        Commands::VerifyRuntime { .. } => unreachable!(),
        Commands::DumpAircraftDbs { .. } => unreachable!(),
    };

    // For Migrate command, handle errors specially to send notifications
    let (diesel_pool, migration_info) = if matches!(cli.command, Commands::Migrate {}) {
        let migrate_started_at = chrono::Local::now();
        let migrate_start = std::time::Instant::now();
        match setup_diesel_database(app_name_prefix, true).await {
            Ok(result) => (
                result.pool,
                Some((
                    result.applied_migrations,
                    result.duration_secs,
                    migrate_started_at,
                )),
            ),
            Err(e) => {
                let duration_secs = migrate_start.elapsed().as_secs_f64();
                let error_message = format!("{:#}", e);

                // Send failure email
                if let Ok(email_config) = MigrationEmailConfig::from_env() {
                    let report = MigrationReport::failure(
                        error_message.clone(),
                        None,
                        duration_secs,
                        migrate_started_at,
                    );
                    if let Err(email_err) = send_migration_email_report(&email_config, &report) {
                        warn!("Failed to send migration failure email: {}", email_err);
                    }
                } else {
                    warn!(
                        "Email configuration not available, skipping migration failure notification"
                    );
                }

                return Err(e);
            }
        }
    } else {
        let result = setup_diesel_database(app_name_prefix, false).await?;
        (result.pool, None)
    };

    let result = match cli.command {
        Commands::Sitemap { static_root } => {
            let sitemap_path = static_root.unwrap_or_else(|| {
                env::var("SITEMAP_ROOT").unwrap_or_else(|_| "/var/lib/soar/sitemap".to_string())
            });
            handle_sitemap_generation(diesel_pool, sitemap_path).await
        }
        Commands::LoadData {
            aircraft_models,
            aircraft_registrations,
            airports,
            runways,
            receivers,
            devices,
            adsb_exchange,
            geocode,
            link_home_bases,
        } => {
            handle_load_data(
                diesel_pool,
                aircraft_models,
                aircraft_registrations,
                airports,
                runways,
                receivers,
                devices,
                adsb_exchange,
                geocode,
                link_home_bases,
            )
            .await
        }
        Commands::PullData {} => handle_pull_data(diesel_pool).await,
        Commands::PullAirspaces {
            incremental,
            countries,
        } => handle_pull_airspaces(diesel_pool, incremental, countries).await,
        Commands::Ingest { .. } => {
            // This should never be reached due to early return above
            unreachable!("Ingest should be handled before database setup")
        }
        Commands::Run {
            archive_dir,
            archive,
            nats_url,
            suppress_aprs_type,
            skip_ogn_aircraft_type,
            no_aprs,
            no_adsb,
            mut tcp_listen,
            listen_tailscale,
            enable_tokio_console: _,
        } => {
            // If --listen-tailscale was given, discover the Tailscale IP and add it
            if let Some(port) = listen_tailscale {
                let tailscale_ip = discover_tailscale_ip()
                    .await
                    .context("--listen-tailscale requires Tailscale to be running")?;
                let addr = format!("{}:{}", tailscale_ip, port);
                info!("Tailscale listener: {}", addr);
                tcp_listen.push(addr);
            }

            // Determine archive directory if --archive flag is used
            let final_archive_dir = if archive {
                Some(determine_archive_dir()?)
            } else {
                archive_dir
            };

            handle_run(
                final_archive_dir,
                nats_url,
                &suppress_aprs_type,
                &skip_ogn_aircraft_type,
                no_aprs,
                no_adsb,
                &tcp_listen,
                diesel_pool,
            )
            .await
        }
        Commands::Web {
            interface,
            port,
            test_mode: _,
            enable_tokio_console: _,
        } => {
            // Test mode environment is configured earlier, before database setup
            // Check SOAR_ENV and override port only for development mode
            let final_port = match env::var("SOAR_ENV") {
                Ok(soar_env) if soar_env == "production" => {
                    info!("Running in production mode on port {}", port);
                    port
                }
                Ok(soar_env) if soar_env == "staging" => {
                    info!("Running in staging mode on port {}", port);
                    port
                }
                Ok(soar_env) if soar_env == "test" => {
                    info!("Running in test mode on port {}", port);
                    port
                }
                Ok(soar_env) => {
                    info!(
                        "Running in {} mode, overriding port to 1337 (development default)",
                        soar_env
                    );
                    1337
                }
                Err(_) => {
                    info!("SOAR_ENV not set, defaulting to development mode on port 1337");
                    1337
                }
            };

            // Live fixes service is initialized inside start_web_server
            soar::web::start_web_server(interface, final_port, diesel_pool).await
        }
        Commands::Archive {
            max_age_days,
            before,
            archive_path,
        } => {
            // Convert max_age_days to before date, or use before directly
            let before_date = if let Some(days) = max_age_days {
                let date = chrono::Utc::now().date_naive() - chrono::Duration::days(days);
                Some(date.format("%Y-%m-%d").to_string())
            } else {
                before
            };
            handle_archive(diesel_pool, before_date, archive_path).await
        }
        Commands::Resurrect { date, archive_path } => {
            handle_resurrect(diesel_pool, date, archive_path).await
        }
        Commands::VerifyRuntime { .. } => {
            // This should never be reached due to early return above
            unreachable!("VerifyRuntime should be handled before database setup")
        }
        Commands::Migrate {} => {
            // Migrations are already run by setup_diesel_database()
            // Send email notification
            info!("Database migrations completed successfully");
            info!("All pending migrations have been applied");

            // Query and display the latest migration version
            use diesel::prelude::*;
            match diesel_pool.get() {
                Ok(mut conn) => {
                    #[derive(QueryableByName)]
                    struct MigrationVersion {
                        #[diesel(sql_type = diesel::sql_types::Text)]
                        version: String,
                    }

                    match diesel::sql_query(
                        "SELECT version FROM __diesel_schema_migrations ORDER BY version DESC LIMIT 1",
                    )
                    .get_result::<MigrationVersion>(&mut conn)
                    {
                        Ok(latest) => {
                            info!("Latest migration applied: {}", latest.version);
                        }
                        Err(e) => {
                            warn!("Could not query latest migration version: {}", e);
                        }
                    }
                }
                Err(e) => {
                    warn!(
                        "Could not get database connection to query latest migration: {}",
                        e
                    );
                }
            }

            // Send success notification (email) only if migrations were actually applied
            let (applied_migrations, duration_secs, started_at) =
                migration_info.unwrap_or((vec![], 0.0, chrono::Local::now()));
            if !applied_migrations.is_empty() {
                if let Ok(email_config) = MigrationEmailConfig::from_env() {
                    let report =
                        MigrationReport::success(applied_migrations, duration_secs, started_at);
                    if let Err(e) = send_migration_email_report(&email_config, &report) {
                        warn!("Failed to send migration success email: {}", e);
                    }
                } else {
                    warn!(
                        "Email configuration not available, skipping migration email notification"
                    );
                }
            } else {
                info!("No migrations applied, skipping email notification");
            }

            Ok(())
        }
        Commands::RunAggregates {
            start_date,
            end_date,
            resolutions,
        } => commands::run_aggregates(diesel_pool, start_date, end_date, resolutions.clone()).await,
        Commands::SeedTestData {} => handle_seed_test_data(&diesel_pool).await,
        Commands::FixAddressTypes { dry_run } => {
            handle_fix_address_types(&diesel_pool, dry_run).await
        }
        Commands::StationXref { verbose } => handle_station_xref(diesel_pool, verbose).await,
        Commands::DumpAircraftDbs { .. } => {
            // This should never be reached due to early return above
            unreachable!("DumpAircraftDbs should be handled before database setup")
        }
    };

    log_command_result(result, component_name)
}

/// Log command errors via tracing so Sentry captures them.
/// Without this, errors returned from main() are only printed to stderr
/// by anyhow and never reach the sentry-tracing layer.
fn log_command_result(result: Result<()>, command: &str) -> Result<()> {
    if let Err(ref e) = result {
        error!(error = %e, command = command, "Command failed: {:#}", e);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_database_url_appends_parameters() {
        assert_eq!(
            build_database_url("postgres://soar@localhost:6435/soar", "soar-web", None),
            "postgres://soar@localhost:6435/soar?application_name=soar-web"
        );
        assert_eq!(
            build_database_url(
                "postgres://soar@localhost:6435/soar?sslmode=disable",
                "soar-migrate",
                Some(5432)
            ),
            "postgres://soar@localhost:6435/soar?sslmode=disable&application_name=soar-migrate&port=5432"
        );
    }
}
