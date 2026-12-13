//! Manual scans (`POST /api/refresh`) and their cost estimate. Every paid
//! call goes through the provider's budget guard; a refused call is reported
//! as `skipped_reason` and nothing further is fetched.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde::Serialize;

use crate::config::Config;
use crate::provider::{OddsProvider, PropMap, Provider, ProviderError};
use crate::store::Store;

#[derive(Debug, Serialize)]
pub struct RefreshOutcome {
    pub ok: bool,
    pub credits_spent: i64,
    pub credits_today: i64,
    pub daily_budget: Option<i64>,
    pub skipped_reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Estimate {
    pub main_credits: i64,
    pub props_credits: i64,
    pub events_in_window: usize,
}

impl RefreshOutcome {
    pub fn failed(store: &Store, reason: String) -> Self {
        Self {
            ok: false,
            credits_spent: 0,
            credits_today: store.quota().credits().today,
            daily_budget: store.quota().budget().daily,
            skipped_reason: Some(reason),
        }
    }
}

/// Single-flight guard: released on drop (also on panic/cancel).
struct ScanGuard<'a>(&'a Store);

impl Drop for ScanGuard<'_> {
    fn drop(&mut self) {
        self.0.scan_busy.store(false, Ordering::Release);
    }
}

pub const SCAN_IN_PROGRESS: &str = "scan already in progress";

fn ledger_total(store: &Store) -> i64 {
    store.quota().entries().iter().map(|e| e.credits).sum()
}

/// One upstream scan of `sports` (game markets, then optionally props for
/// pregame events inside PROPS_LOOKAHEAD_HOURS, soonest first).
pub async fn refresh(
    cfg: &Config,
    provider: &Provider,
    store: &Arc<Store>,
    sports: &[String],
    with_props: bool,
) -> RefreshOutcome {
    if store.scan_busy.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return RefreshOutcome::failed(store, SCAN_IN_PROGRESS.into());
    }
    let _guard = ScanGuard(store);
    let before = ledger_total(store);
    let mut ok = true;
    let mut skipped: Option<String> = None;

    'sports: for sport in sports {
        match provider.fetch(sport).await {
            Ok(events) => {
                store.update_sport(sport, events);
            }
            Err(ProviderError::Budget(r)) => {
                skipped = Some(r);
                break 'sports;
            }
            Err(e @ (ProviderError::RateLimited | ProviderError::Unauthorized)) => {
                ok = false;
                skipped = Some(format!("{sport}: {e}; scan stopped"));
                break 'sports;
            }
            Err(e) => {
                ok = false;
                tracing::warn!(%sport, error = %e, "manual refresh failed");
                skipped.get_or_insert_with(|| format!("{sport}: {e}"));
                continue;
            }
        }
        if !with_props || cfg.prop_markets_for(sport).is_empty() {
            continue;
        }
        let window = store.prop_window(sport, cfg.props_tiers.lookahead_hours).unwrap_or_default();
        let mut props: PropMap = store.props(sport);
        let mut changed = false;
        for (id, _) in &window {
            match provider.fetch_props(sport, std::slice::from_ref(id)).await {
                Ok(map) => {
                    props.extend(map);
                    changed = true;
                }
                Err(ProviderError::Budget(r)) => {
                    skipped = Some(r);
                    if changed {
                        store.update_props(sport, props);
                    }
                    break 'sports;
                }
                // Rate limited / bad key: every further call would fail too
                // (and may still be billed) — stop like a budget refusal.
                Err(e @ (ProviderError::RateLimited | ProviderError::Unauthorized)) => {
                    ok = false;
                    skipped = Some(format!("{sport} props: {e}; scan stopped"));
                    if changed {
                        store.update_props(sport, props);
                    }
                    break 'sports;
                }
                Err(e) => tracing::warn!(%sport, event_id = %id, error = %e, "props refresh failed for event"),
            }
        }
        if changed {
            store.update_props(sport, props);
        }
    }

    store.refresh_health();
    store.persist();
    let credits = store.quota().credits();
    RefreshOutcome {
        ok: ok && skipped.is_none(),
        credits_spent: ledger_total(store) - before,
        credits_today: credits.today,
        daily_budget: store.quota().budget().daily,
        skipped_reason: skipped,
    }
}

/// Estimated maximum credits of a refresh (free: uses cached events, or the
/// free `/events` endpoint when nothing is cached).
pub async fn estimate(cfg: &Config, provider: &Provider, store: &Store, sports: &[String], with_props: bool) -> Estimate {
    let units = cfg.region_units() as i64;
    let main_credits = sports.len() as i64 * cfg.markets.len() as i64 * units;
    let mut props_credits = 0;
    let mut events_in_window = 0;
    if with_props {
        let now = chrono::Utc::now();
        let horizon = now + chrono::Duration::seconds((cfg.props_tiers.lookahead_hours * 3600.0) as i64);
        for sport in sports {
            let n_markets = cfg.prop_markets_for(sport).len() as i64;
            if n_markets == 0 {
                continue;
            }
            let n = match store.prop_window(sport, cfg.props_tiers.lookahead_hours) {
                Some(v) => v.len(),
                None => match provider.list_events(sport).await {
                    Ok(v) => v.iter().filter(|(_, t)| *t > now && *t <= horizon).count(),
                    Err(_) => 0,
                },
            };
            events_in_window += n;
            props_credits += n as i64 * n_markets * units;
        }
    }
    Estimate { main_credits, props_credits, events_in_window }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::builtin_sport;
    use crate::provider::mock::MockProvider;
    use crate::provider::Quota;

    #[tokio::test]
    async fn single_flight_refresh() {
        let dir = std::env::temp_dir().join(format!("ob-refresh-{}", std::process::id()));
        let mut cfg = Config::from_env().unwrap();
        cfg.mock_mode = true;
        cfg.sports = vec!["basketball_nba".into()];
        cfg.snapshot_path = dir.join("snapshot.json");
        cfg.ledger_path = dir.join("ledger.json");
        let provider = Provider::Mock(MockProvider::new(Default::default()));
        let info = cfg.sports.iter().map(|s| (s.clone(), builtin_sport(s))).collect();
        let store = Arc::new(Store::new(&cfg, "mock", Arc::new(Quota::default()), info));

        // a scan is in flight (flag held): a second caller is refused, no fetch
        store.scan_busy.store(true, Ordering::Release);
        let out = refresh(&cfg, &provider, &store, &cfg.sports, false).await;
        assert!(!out.ok);
        assert_eq!(out.skipped_reason.as_deref(), Some(SCAN_IN_PROGRESS));
        assert!(store.last_scan().is_none(), "refused scan fetched nothing");

        // released: scans run, and the flag is released after each
        store.scan_busy.store(false, Ordering::Release);
        let out = refresh(&cfg, &provider, &store, &cfg.sports, false).await;
        assert!(out.ok, "{:?}", out.skipped_reason);
        assert!(store.last_scan().is_some());
        assert!(!store.scan_busy.load(Ordering::Acquire));
        let again = refresh(&cfg, &provider, &store, &cfg.sports, false).await;
        assert!(again.ok);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
