//! One independent polling task per sport.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use tracing::{debug, error, info, warn};

use crate::config::Config;
use crate::provider::{OddsProvider, PropMap, Provider, ProviderError};
use crate::store::Store;

const MAX_BACKOFF: Duration = Duration::from_secs(600);
const UNAUTHORIZED_RETRY: Duration = Duration::from_secs(300);

const DISCOVERY_EVERY: Duration = Duration::from_secs(600);

/// Start automatic polling. Does nothing in manual mode (POLL_INTERVAL_SECS=0):
/// then upstream is only called via POST /api/refresh.
pub fn spawn_all(cfg: &Arc<Config>, provider: &Arc<Provider>, store: &Arc<Store>) {
    if cfg.manual() {
        info!("manual mode (POLL_INTERVAL_SECS=0): no automatic upstream calls; use POST /api/refresh");
        return;
    }
    for sport in &cfg.sports {
        tokio::spawn(run_sport(sport.clone(), Arc::clone(cfg), Arc::clone(provider), Arc::clone(store)));
        if !cfg.prop_markets_for(sport).is_empty() {
            tokio::spawn(run_props(sport.clone(), Arc::clone(cfg), Arc::clone(provider), Arc::clone(store)));
        }
    }
}

/// Tiered player-prop polling for one sport: free `/events` discovery, then
/// per-event prop calls only for pregame events inside the prop windows, each
/// at its tier's interval. No prop calls once an event is live.
async fn run_props(sport: String, cfg: Arc<Config>, provider: Arc<Provider>, store: Arc<Store>) {
    let tiers = cfg.props_tiers;
    let tick = Duration::from_secs(30).min(tiers.close_interval);
    let mut events: Vec<(String, DateTime<Utc>)> = Vec::new();
    let mut last_discovery: Option<std::time::Instant> = None;
    let mut last_fetch: HashMap<String, DateTime<Utc>> = HashMap::new();
    let mut props: PropMap = PropMap::new();
    tokio::time::sleep(Duration::from_secs(2)).await; // let the first game poll land
    loop {
        if last_discovery.is_none_or(|t| t.elapsed() >= DISCOVERY_EVERY) {
            match provider.list_events(&sport).await {
                Ok(v) => {
                    events = v;
                    last_discovery = Some(std::time::Instant::now());
                }
                Err(e) => warn!(%sport, error = %e, "event discovery failed"),
            }
        }
        let now = Utc::now();
        let eligible: HashMap<&str, Duration> =
            events.iter().filter_map(|(id, t)| tiers.interval(*t, now).map(|iv| (id.as_str(), iv))).collect();
        let before = props.len();
        props.retain(|id, _| eligible.contains_key(id.as_str()));
        last_fetch.retain(|id, _| eligible.contains_key(id.as_str()));
        let mut changed = props.len() != before;

        let mut due: Vec<String> = eligible
            .iter()
            .filter(|(id, iv)| {
                last_fetch.get(**id).is_none_or(|t| (now - *t).to_std().unwrap_or_default() >= **iv)
            })
            .map(|(id, _)| id.to_string())
            .collect();
        due.sort();
        let mut pause = tick;
        if !due.is_empty() {
            match provider.fetch_props(&sport, &due).await {
                Ok(map) => {
                    debug!(%sport, events = due.len(), "props polled");
                    for id in &due {
                        last_fetch.insert(id.clone(), now);
                    }
                    props.extend(map);
                    changed = true;
                }
                Err(ProviderError::Unauthorized) => {
                    error!(%sport, "bad ODDS_API_KEY: props request returned 401 Unauthorized");
                    pause = UNAUTHORIZED_RETRY;
                }
                Err(ProviderError::Budget(reason)) => {
                    warn!(%sport, %reason, "props poll skipped by credit budget guard");
                    pause = tiers.near_interval;
                }
                Err(e) if e.is_backoff() => {
                    warn!(%sport, error = %e, "props: upstream error, backing off");
                    pause = tiers.near_interval;
                }
                Err(e) => warn!(%sport, error = %e, "props poll failed; keeping last good data"),
            }
            store.refresh_health();
        }
        if changed {
            store.update_props(&sport, props.clone());
            store.persist();
        }
        tokio::time::sleep(pause).await;
    }
}

async fn run_sport(sport: String, cfg: Arc<Config>, provider: Arc<Provider>, store: Arc<Store>) {
    let mut backoff: Option<Duration> = None;
    let mut last_ok = true;
    loop {
        let started = std::time::Instant::now();
        let delay = match provider.fetch(&sport).await {
            Ok(events) => {
                let n = events.len();
                let live = store.update_sport(&sport, events);
                store.persist();
                if !last_ok {
                    info!(%sport, "upstream recovered");
                }
                last_ok = true;
                backoff = None;
                debug!(%sport, events = n, live, elapsed_ms = started.elapsed().as_millis() as u64, "polled");
                if live {
                    cfg.live_interval()
                } else {
                    cfg.poll_interval
                }
            }
            Err(e) => {
                last_ok = false;
                store.refresh_health();
                match &e {
                    ProviderError::Unauthorized => {
                        error!(%sport, "bad ODDS_API_KEY: The Odds API returned 401 Unauthorized. Check ODDS_API_KEY in .env (or unset it to use mock data). Keeping last good data.");
                        UNAUTHORIZED_RETRY.max(cfg.poll_interval)
                    }
                    e if e.is_backoff() => {
                        let next = backoff.map_or(cfg.poll_interval, |b| (b * 2).min(MAX_BACKOFF));
                        backoff = Some(next);
                        warn!(%sport, error = %e, retry_in_secs = next.as_secs(), "upstream error, backing off; keeping last good data");
                        next
                    }
                    ProviderError::Budget(reason) => {
                        warn!(%sport, %reason, "poll skipped by credit budget guard; keeping last good data");
                        cfg.poll_interval.max(Duration::from_secs(300))
                    }
                    e => {
                        warn!(%sport, error = %e, "poll failed; keeping last good data");
                        cfg.poll_interval
                    }
                }
            }
        };
        tokio::time::sleep(delay).await;
    }
}
