//! Dated download directories used by `pull-data` and `pull-airspaces`.

use anyhow::{Context, Result};
use chrono::{Days, NaiveDate};
use std::path::{Path, PathBuf};
use std::{env, fs};
use tracing::{info, warn};

pub const DATA_PREFIX: &str = "data-";
pub const AIRSPACES_PREFIX: &str = "airspaces-";

/// Number of days of downloads to keep, including today.
const RETENTION_DAYS: u64 = 7;

/// Base directory for downloaded data, based on environment
///
/// In production (SOAR_ENV=production), uses /tmp/soar
/// In staging (SOAR_ENV=staging), uses /tmp/soar/staging
/// In development, uses ~/.cache/soar
pub fn base_directory() -> Result<PathBuf> {
    match env::var("SOAR_ENV").unwrap_or_default().as_str() {
        "production" => Ok(PathBuf::from("/tmp/soar")),
        "staging" => Ok(PathBuf::from("/tmp/soar/staging")),
        _ => {
            let home = env::var("HOME").context("HOME environment variable not set")?;
            Ok(PathBuf::from(home).join(".cache/soar"))
        }
    }
}

/// Path of the download directory for a given prefix and date (YYYYMMDD)
pub fn dated_directory(prefix: &str, date: &str) -> Result<String> {
    Ok(format!(
        "{}/{}{}",
        base_directory()?.display(),
        prefix,
        date
    ))
}

/// Delete dated download directories older than the retention period.
///
/// Failures are logged rather than returned: stale directories must never
/// prevent an import from running.
pub fn prune_old_directories(base: &Path, today: NaiveDate) {
    let entries = match fs::read_dir(base) {
        Ok(entries) => entries,
        Err(e) => {
            warn!("Failed to list {} for pruning: {}", base.display(), e);
            return;
        }
    };

    let mut pruned = 0;
    for entry in entries.flatten() {
        // file_type() does not follow symlinks, so those are left alone
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        let expired = entry
            .file_name()
            .to_str()
            .and_then(directory_date)
            .is_some_and(|date| date + Days::new(RETENTION_DAYS) <= today);
        if !is_dir || !expired {
            continue;
        }

        let path = entry.path();
        match fs::remove_dir_all(&path) {
            Ok(()) => {
                info!("Pruned old data directory: {}", path.display());
                pruned += 1;
            }
            Err(e) => warn!("Failed to prune {}: {}", path.display(), e),
        }
    }
    info!("Pruned {} old data directories", pruned);
}

/// Parse the date from a `data-YYYYMMDD` or `airspaces-YYYYMMDD` name.
/// Returns None for anything else (e.g. `deploy`, `staging`).
fn directory_date(name: &str) -> Option<NaiveDate> {
    let date = name
        .strip_prefix(DATA_PREFIX)
        .or_else(|| name.strip_prefix(AIRSPACES_PREFIX))?;
    if date.len() != 8 || !date.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    NaiveDate::parse_from_str(date, "%Y%m%d").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prunes_only_expired_dated_directories() {
        let base = tempfile::tempdir().unwrap();
        let expired = ["data-20260706", "data-20261210", "airspaces-20261210"];
        let kept = [
            "data-20261211",
            "data-20261217",
            "airspaces-20261211",
            "deploy",
            "staging",
            "data-backup",
            "data-20260706-keep",
            "other-20260706",
        ];
        for name in expired.iter().chain(&kept) {
            fs::create_dir(base.path().join(name)).unwrap();
            fs::write(base.path().join(name).join("file.txt"), "x").unwrap();
        }
        fs::write(base.path().join("nasr_edition.txt"), "x").unwrap();
        fs::write(base.path().join("data-20260101"), "a file").unwrap();

        prune_old_directories(base.path(), NaiveDate::from_ymd_opt(2026, 12, 17).unwrap());

        for name in expired {
            assert!(!base.path().join(name).exists(), "{name} should be pruned");
        }
        for name in kept.iter().chain(&["nasr_edition.txt", "data-20260101"]) {
            assert!(base.path().join(name).exists(), "{name} should be kept");
        }
    }
}
