//! End-to-end pipeline freshness for the live status indicator.
//!
//! Ingest's [`ConnectionStatus`] only says whether ingest is connected to its
//! upstream feeds. It stays "connected" even when nothing downstream is
//! processing (for example, if `run` is hung), so on its own it can't tell
//! browsers whether live data is actually flowing.
//!
//! `run` records the newest ingest timestamp it has processed for each source
//! in a [`PipelineFreshness`] and publishes it as a [`PipelineHeartbeat`] on
//! NATS. The web process combines the latest heartbeat with ingest's connection
//! status in [`browser_status`] to decide what browsers see.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::connection_status::{BrowserConnectionStatus, ConnectionStatus};

/// How often `run` publishes its heartbeat.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);

/// A source counts as live only if `run` has processed a message that ingest
/// received within this window. Long enough to ride out a quiet minute on OGN
/// and the heartbeat interval; short enough that a stall shows within minutes.
pub const FRESHNESS_THRESHOLD: TimeDelta = TimeDelta::minutes(2);

/// Get the pipeline heartbeat topic based on environment
pub fn get_pipeline_topic() -> &'static str {
    match std::env::var("SOAR_ENV") {
        Ok(env) if env == "production" => "status.pipeline",
        _ => "staging.status.pipeline",
    }
}

/// Heartbeat published by `run`: the ingest timestamp of the newest message it
/// has processed from each source. `None` means nothing processed since `run`
/// started.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct PipelineHeartbeat {
    pub last_ogn_received_at: Option<DateTime<Utc>>,
    pub last_adsb_received_at: Option<DateTime<Utc>>,
    pub timestamp: DateTime<Utc>,
}

/// Lock-free tracker of the newest processed message per source, shared by
/// `run`'s intake workers.
#[derive(Debug)]
pub struct PipelineFreshness {
    last_ogn_ms: AtomicI64,
    last_adsb_ms: AtomicI64,
}

/// Sentinel for "nothing processed yet"
const NONE_MS: i64 = i64::MIN;

impl Default for PipelineFreshness {
    fn default() -> Self {
        Self {
            last_ogn_ms: AtomicI64::new(NONE_MS),
            last_adsb_ms: AtomicI64::new(NONE_MS),
        }
    }
}

impl PipelineFreshness {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Record that an OGN/APRS message ingest received at `received_at` was processed
    pub fn record_ogn(&self, received_at: DateTime<Utc>) {
        self.last_ogn_ms
            .fetch_max(received_at.timestamp_millis(), Ordering::Relaxed);
    }

    /// Record that an ADS-B (Beast or SBS) message ingest received at `received_at` was processed
    pub fn record_adsb(&self, received_at: DateTime<Utc>) {
        self.last_adsb_ms
            .fetch_max(received_at.timestamp_millis(), Ordering::Relaxed);
    }

    fn load(cell: &AtomicI64) -> Option<DateTime<Utc>> {
        match cell.load(Ordering::Relaxed) {
            NONE_MS => None,
            ms => DateTime::from_timestamp_millis(ms),
        }
    }

    /// Snapshot the current state as a heartbeat
    pub fn heartbeat(&self) -> PipelineHeartbeat {
        PipelineHeartbeat {
            last_ogn_received_at: Self::load(&self.last_ogn_ms),
            last_adsb_received_at: Self::load(&self.last_adsb_ms),
            timestamp: Utc::now(),
        }
    }
}

/// Connect to NATS and publish `freshness` every [`HEARTBEAT_INTERVAL`].
/// Failures are logged and never affect message processing.
pub async fn start_heartbeat_publisher(nats_url: &str, freshness: Arc<PipelineFreshness>) {
    let client_name = crate::nats_client_name("pipeline-heartbeat");
    let client = match async_nats::ConnectOptions::new()
        .name(&client_name)
        .connect(nats_url)
        .await
    {
        Ok(client) => client,
        Err(e) => {
            warn!(error = %e, "Failed to connect pipeline heartbeat publisher to NATS; live indicator will show no data");
            return;
        }
    };

    let topic = get_pipeline_topic();
    info!(
        "Publishing pipeline heartbeat to {} every {}s",
        topic,
        HEARTBEAT_INTERVAL.as_secs()
    );

    tokio::spawn(async move {
        let mut interval = tokio::time::interval(HEARTBEAT_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            match serde_json::to_vec(&freshness.heartbeat()) {
                Ok(payload) => {
                    if let Err(e) = client.publish(topic, payload.into()).await {
                        warn!(error = %e, "Failed to publish pipeline heartbeat");
                    }
                }
                Err(e) => warn!(error = %e, "Failed to serialize pipeline heartbeat"),
            }
        }
    });
}

fn is_fresh(last: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    last.is_some_and(|t| now - t <= FRESHNESS_THRESHOLD)
}

/// Combine ingest's connection status with `run`'s latest heartbeat into what
/// browsers see. A source is fresh only if ingest is connected to it *and*
/// `run` has recently processed data from it.
pub fn browser_status(
    ingest: &ConnectionStatus,
    heartbeat: Option<&PipelineHeartbeat>,
    now: DateTime<Utc>,
) -> BrowserConnectionStatus {
    let last_ogn = heartbeat.and_then(|h| h.last_ogn_received_at);
    let last_adsb = heartbeat.and_then(|h| h.last_adsb_received_at);
    BrowserConnectionStatus {
        ogn: ingest.ogn_connected,
        adsb: ingest.adsb_connected,
        ogn_fresh: ingest.ogn_connected && is_fresh(last_ogn, now),
        adsb_fresh: ingest.adsb_connected && is_fresh(last_adsb, now),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ingest(ogn: bool, adsb: bool) -> ConnectionStatus {
        ConnectionStatus {
            ogn_connected: ogn,
            adsb_connected: adsb,
            ..Default::default()
        }
    }

    fn heartbeat(
        ogn: Option<DateTime<Utc>>,
        adsb: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> PipelineHeartbeat {
        PipelineHeartbeat {
            last_ogn_received_at: ogn,
            last_adsb_received_at: adsb,
            timestamp: now,
        }
    }

    #[test]
    fn connected_with_recent_data_is_fresh() {
        let now = Utc::now();
        let hb = heartbeat(
            Some(now - TimeDelta::seconds(5)),
            Some(now - TimeDelta::seconds(1)),
            now,
        );
        let status = browser_status(&ingest(true, true), Some(&hb), now);
        assert!(status.ogn && status.ogn_fresh);
        assert!(status.adsb && status.adsb_fresh);
    }

    #[test]
    fn connected_but_stalled_is_not_fresh() {
        // Ingest is connected but run hasn't processed anything recent: the
        // case that used to show "Live - OGN" with no aircraft
        let now = Utc::now();
        let hb = heartbeat(Some(now - TimeDelta::hours(16)), None, now);
        let status = browser_status(&ingest(true, true), Some(&hb), now);
        assert!(status.ogn && !status.ogn_fresh);
        assert!(status.adsb && !status.adsb_fresh);
    }

    #[test]
    fn no_heartbeat_is_not_fresh() {
        let now = Utc::now();
        let status = browser_status(&ingest(true, false), None, now);
        assert!(status.ogn && !status.ogn_fresh);
        assert!(!status.adsb && !status.adsb_fresh);
    }

    #[test]
    fn disconnected_is_never_fresh() {
        let now = Utc::now();
        let hb = heartbeat(Some(now), Some(now), now);
        let status = browser_status(&ingest(false, false), Some(&hb), now);
        assert!(!status.ogn_fresh && !status.adsb_fresh);
    }

    #[test]
    fn freshness_threshold_boundary() {
        let now = Utc::now();
        let at_limit = heartbeat(Some(now - FRESHNESS_THRESHOLD), None, now);
        assert!(browser_status(&ingest(true, false), Some(&at_limit), now).ogn_fresh);
        let past_limit = heartbeat(
            Some(now - FRESHNESS_THRESHOLD - TimeDelta::seconds(1)),
            None,
            now,
        );
        assert!(!browser_status(&ingest(true, false), Some(&past_limit), now).ogn_fresh);
    }

    #[test]
    fn freshness_keeps_newest_timestamp() {
        let freshness = PipelineFreshness::default();
        assert_eq!(freshness.heartbeat().last_ogn_received_at, None);

        let newer = DateTime::from_timestamp_millis(2_000_000).unwrap();
        let older = DateTime::from_timestamp_millis(1_000_000).unwrap();
        freshness.record_ogn(newer);
        freshness.record_ogn(older); // out-of-order worker must not move it back
        freshness.record_adsb(older);

        let hb = freshness.heartbeat();
        assert_eq!(hb.last_ogn_received_at, Some(newer));
        assert_eq!(hb.last_adsb_received_at, Some(older));
    }
}
