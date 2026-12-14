//! OptimizedBets — fast odds-screen backend.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use optimizedbets::catalog::{builtin_sport, SportInfo};
use optimizedbets::config::Config;
use optimizedbets::provider::{mock::MockProvider, the_odds_api::TheOddsApi, Provider, ProviderError, Quota};
use optimizedbets::store::Store;
use optimizedbets::{poller, routes, schedule, snapshot};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();

    let mut cfg = Config::from_env()?;
    // Budgets roll over at local midnight in SCAN_TZ, not UTC.
    optimizedbets::provider::set_budget_tz(cfg.scan_tz);
    cfg.apply_mock_prop_defaults();
    if cfg.use_mock() {
        // never mix mock data/ledger into the real snapshot
        cfg.snapshot_path = cfg.snapshot_path.with_extension("mock.json");
        cfg.ledger_path = cfg.ledger_path.with_extension("mock.json");
    }
    let cfg = Arc::new(cfg);

    // An unreadable snapshot only costs cached odds: start empty.
    let snap = match snapshot::load(&cfg.snapshot_path) {
        Ok(s) => s,
        Err(e) => {
            warn!(error = %e, "ignoring unreadable snapshot (starting empty)");
            None
        }
    };
    // An unreadable LEDGER is different: Quota::open moves it to .bad and
    // refuses every paid call (health mode "locked") rather than reset budgets.
    let quota = Arc::new(Quota::open(&cfg.ledger_path, cfg.budget()));
    if let Some(legacy) = snap.as_ref().map(|s| &s.ledger).filter(|l| !l.is_empty()) {
        if quota.locked_reason().is_none() && quota.is_empty() {
            quota.import(legacy);
            info!(entries = legacy.len(), path = %cfg.ledger_path.display(), "migrated credit ledger out of the snapshot");
        }
    }
    if let Some(r) = quota.locked_reason() {
        warn!("PAID CALLS LOCKED: {r}");
    }

    let provider = if cfg.use_mock() {
        if !cfg.mock_mode {
            info!("ODDS_API_KEY not set; using mock provider");
        }
        Provider::Mock(MockProvider::new(cfg.sport_prop_markets.clone()).with_bookmakers(cfg.bookmakers.clone()))
    } else {
        Provider::TheOddsApi(TheOddsApi::new(&cfg, Arc::clone(&quota))?)
    };
    info!(provider = provider.name(), sports = ?cfg.sports, markets = ?cfg.markets, "starting");
    log_costs(&cfg, provider.name());

    let sport_info = load_sport_info(&cfg, &provider).await;
    let store = Arc::new(Store::new(&cfg, provider.name(), quota, sport_info));
    if let Some(snap) = snap {
        let n = snap.sports.len();
        for (sport, s) in snap.sports {
            store.load_snapshot_sport(&sport, s);
        }
        info!(path = %cfg.snapshot_path.display(), sports = n, "loaded snapshot (screens render from it; no re-fetch needed)");
    }
    let c = store.quota().credits();
    info!(
        mode = if cfg.manual() { "manual" } else { "auto" },
        daily_budget = ?cfg.daily_credit_budget,
        monthly_budget = ?cfg.monthly_credit_budget,
        credits_today = c.today,
        credits_month = c.month,
        "credit budget"
    );
    let provider = Arc::new(provider);
    poller::spawn_all(&cfg, &provider, &store);
    schedule::spawn(Arc::clone(&cfg), Arc::clone(&provider), Arc::clone(&store));

    let ctx = Arc::new(routes::AppCtx { store: Arc::clone(&store), provider: Arc::clone(&provider), cfg: Arc::clone(&cfg) });
    let app = routes::router(ctx, &cfg.web_dist);
    let addr = format!("{}:{}", cfg.host, cfg.port);
    let listener = tokio::net::TcpListener::bind(&addr).await.with_context(|| format!("failed to bind {addr}"))?;
    info!("listening on http://{addr}");
    axum::serve(listener, app).await?;
    Ok(())
}

/// Log upstream credit cost per call (markets x region units).
fn log_costs(cfg: &Config, provider: &str) {
    let units = cfg.region_units();
    let mode = match &cfg.bookmakers {
        Some(b) => format!("ODDS_BOOKMAKERS ({} books = {units} region unit(s))", b.split(',').filter(|s| !s.trim().is_empty()).count()),
        None => format!("ODDS_REGIONS={} ({units} region(s)); consider ODDS_BOOKMAKERS to cut cost", cfg.regions),
    };
    let game = cfg.markets.len() * units;
    let per_hour = |secs: u64| if secs == 0 { 0.0 } else { 3600.0 / secs as f64 };
    info!(
        "cost: game odds = {} markets x {units} = {game} credits per sport poll (~{:.0}/hour per sport at POLL_INTERVAL_SECS={}) via {mode}{}",
        cfg.markets.len(),
        game as f64 * per_hour(cfg.poll_interval.as_secs()),
        cfg.poll_interval.as_secs(),
        if provider == "mock" { " [mock: no credits used]" } else { "" }
    );
    for s in &cfg.sports {
        let pm = cfg.prop_markets_for(s);
        if !pm.is_empty() {
            info!(sport = %s, "cost: props = {} markets x {units} = {} credits per event call (tiers: far {}s / near {}s / close {}s)",
                pm.len(), pm.len() * units, cfg.props_tiers.far_interval.as_secs(),
                cfg.props_tiers.near_interval.as_secs(), cfg.props_tiers.close_interval.as_secs());
        }
    }
}

/// Titles/groups from `/v4/sports` (free endpoint), falling back to the
/// built-in table for mock mode or on failure.
async fn load_sport_info(cfg: &Config, provider: &Provider) -> HashMap<String, SportInfo> {
    let mut map: HashMap<String, SportInfo> = cfg.sports.iter().map(|s| (s.clone(), builtin_sport(s))).collect();
    if let Provider::TheOddsApi(api) = provider {
        match tokio::time::timeout(Duration::from_secs(10), api.fetch_sports()).await {
            Ok(Ok(list)) => {
                for s in list {
                    if let Some(info) = map.get_mut(&s.key) {
                        *info = SportInfo { title: s.title, group: s.group };
                    }
                }
                info!("loaded sport titles from /v4/sports");
            }
            Ok(Err(ProviderError::Unauthorized)) => {
                warn!("bad ODDS_API_KEY: /v4/sports returned 401 Unauthorized; using built-in sport titles")
            }
            Ok(Err(e)) => warn!(error = %e, "failed to fetch /v4/sports; using built-in sport titles"),
            Err(_) => warn!("timed out fetching /v4/sports; using built-in sport titles"),
        }
    }
    map
}
