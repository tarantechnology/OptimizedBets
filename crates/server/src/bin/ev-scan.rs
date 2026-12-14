//! `ev-scan`: one-shot +EV scan. Same config (.env), providers and EV engine
//! as the server.
//!
//! ```text
//! ev-scan [--sport all|KEY] [--min-ev PCT] [--market KEY] [--book KEY]
//!         [--format table|json|csv] [--source live|mock|FILE.json|http://host:port]
//! ```

use std::io::Write;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use tracing_subscriber::EnvFilter;

use optimizedbets::config::Config;
use optimizedbets::{ev, slipsvc};
use optimizedbets::model::{RawBook, RawEvent};
use optimizedbets::provider::{mock::MockProvider, the_odds_api::TheOddsApi, OddsProvider, PropMap, Provider, ProviderError, Quota};
use optimizedbets::snapshot::{self, SportSnap};

const USAGE: &str = "\
ev-scan — rank +EV opportunities once and exit

USAGE:
  ev-scan [OPTIONS]

OPTIONS:
  --sport all|KEY          sport key or 'all' (default: all configured SPORTS)
  --min-ev PCT             minimum EV% (default: EV_MIN_PCT)
  --market KEY             only this market (h2h, spreads, totals, player_*, or 'props')
  --book-type TYPE         only sportsbook | exchange | dfs targets
  --slips                  print DFS slips (SLIP_RULES) instead of single bets
  --book KEY               only this target book (within EV_TARGET_BOOKS)
  --format table|json|csv  output format (default: table)
  --source SRC             live | mock | path/to/raw.json | http://host:port
                           (default: the local server http://localhost:PORT if
                           reachable — free, uses its cached scan — else mock.
                           'live' spends Odds API credits and must be explicit)
  -h, --help               show this help
";

#[derive(Default)]
struct Args {
    sport: Option<String>,
    min_ev: Option<f64>,
    market: Option<String>,
    book: Option<String>,
    book_type: Option<String>,
    slips: bool,
    format: Option<String>,
    source: Option<String>,
}

fn parse_args() -> Result<Args> {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        if flag == "--slips" {
            a.slips = true;
            continue;
        }
        if flag == "-h" || flag == "--help" {
            print!("{USAGE}");
            std::process::exit(0);
        }
        let mut value = || -> Result<String> {
            inline.clone().or_else(|| it.next()).with_context(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--sport" => a.sport = Some(value()?),
            "--min-ev" => a.min_ev = Some(value()?.parse().context("--min-ev must be a number")?),
            "--market" => a.market = Some(value()?),
            "--book" => a.book = Some(value()?),
            "--book-type" => a.book_type = Some(value()?),
            "--format" => a.format = Some(value()?),
            "--source" => a.source = Some(value()?),
            other => bail!("unknown argument {other:?}\n\n{USAGE}"),
        }
    }
    Ok(a)
}

#[derive(Deserialize)]
struct RawSnapshot {
    generated_at: DateTime<Utc>,
    events: Vec<RawEvent>,
}

/// One sport's fetch result.
struct Fetched {
    sport: String,
    main: Vec<RawEvent>,
    props: PropMap,
}

/// Game odds for each sport, then props for pregame events inside
/// PROPS_LOOKAHEAD_HOURS (soonest first). Sequential so the budget guard sees
/// every call in order; a budget refusal stops further paid calls.
async fn fetch_provider(provider: &Provider, cfg: &Config, sports: &[String]) -> Vec<Fetched> {
    let now = Utc::now();
    let horizon = now + chrono::Duration::seconds((cfg.props_tiers.lookahead_hours * 3600.0) as i64);
    let mut out = Vec::new();
    for s in sports {
        let mut main = match provider.fetch(s).await {
            Ok(evs) => evs,
            Err(e @ (ProviderError::Budget(_) | ProviderError::RateLimited | ProviderError::Unauthorized)) => {
                eprintln!("warning: {s}: {e} (stopping)");
                break;
            }
            Err(e) => {
                eprintln!("warning: {s}: {e}");
                continue;
            }
        };
        stamp(main.iter_mut().flat_map(|e| e.books.iter_mut()), Utc::now());
        let mut props = PropMap::new();
        let mut stop = false;
        if !cfg.prop_markets_for(s).is_empty() {
            let mut window: Vec<&RawEvent> =
                main.iter().filter(|e| e.commence_time > now && e.commence_time <= horizon).collect();
            window.sort_by_key(|e| e.commence_time);
            for e in window {
                match provider.fetch_props(s, std::slice::from_ref(&e.id)).await {
                    Ok(mut map) => {
                        stamp(map.values_mut().flat_map(|b| b.iter_mut()), Utc::now());
                        props.extend(map);
                    }
                    Err(err @ (ProviderError::Budget(_) | ProviderError::RateLimited | ProviderError::Unauthorized)) => {
                        eprintln!("warning: {s} props: {err} (stopping)");
                        stop = true;
                        break;
                    }
                    Err(err) => eprintln!("warning: {s} props {}: {err}", e.id),
                }
            }
        }
        out.push(Fetched { sport: s.clone(), main, props });
        if stop {
            break;
        }
    }
    out
}

/// Is an OptimizedBets server answering at `base`? (short timeout, free)
async fn server_reachable(base: &str) -> bool {
    let Ok(client) = reqwest::Client::builder().timeout(std::time::Duration::from_millis(800)).build() else {
        return false;
    };
    matches!(client.get(format!("{base}/api/health")).send().await, Ok(r) if r.status().is_success())
}

fn stamp<'a>(books: impl Iterator<Item = &'a mut RawBook>, now: DateTime<Utc>) {
    for b in books {
        for m in &mut b.markets {
            m.fetched_at.get_or_insert(now);
        }
    }
}

fn merged(f: &[Fetched]) -> Vec<RawEvent> {
    let mut out = Vec::new();
    for x in f {
        for e in &x.main {
            let mut e = e.clone();
            if let Some(books) = x.props.get(&e.id) {
                for pb in books {
                    match e.books.iter_mut().find(|b| b.key == pb.key) {
                        Some(b) => b.markets.extend(pb.markets.iter().cloned()),
                        None => e.books.push(pb.clone()),
                    }
                }
            }
            out.push(e);
        }
    }
    out
}

#[tokio::main]
async fn main() -> Result<()> {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(EnvFilter::try_from_env("EV_SCAN_LOG").unwrap_or_else(|_| EnvFilter::new("warn")))
        .init();

    let args = parse_args()?;
    let mut cfg = Config::from_env()?;
    // Budgets roll over at local midnight in SCAN_TZ, not UTC.
    optimizedbets::provider::set_budget_tz(cfg.scan_tz);
    cfg.apply_mock_prop_defaults();
    let sport_filter = args.sport.clone().filter(|s| s != "all");
    let sports: Vec<String> = match &sport_filter {
        Some(s) => vec![s.clone()],
        None => cfg.sports.clone(),
    };

    // Paid calls only with an explicit `--source live`. Default: the local
    // server's cached snapshot (free) if reachable, else mock.
    let source = match args.source.clone() {
        Some(s) => s,
        None => {
            let local = format!("http://localhost:{}", cfg.port);
            if server_reachable(&local).await {
                local
            } else {
                "mock".into()
            }
        }
    };
    eprintln!(
        "source: {source}{}",
        match source.as_str() {
            "live" => " (PAID: The Odds API, budget-guarded)",
            "mock" => " (synthetic data, free)",
            s if s.starts_with("http") => " (server cache, free)",
            _ => " (file)",
        }
    );
    let (events, now): (Vec<RawEvent>, DateTime<Utc>) = match source.as_str() {
        "mock" => {
            let p = Provider::Mock(MockProvider::new(cfg.sport_prop_markets.clone()).with_bookmakers(cfg.bookmakers.clone()));
            (merged(&fetch_provider(&p, &cfg, &sports).await), Utc::now())
        }
        "live" => {
            if cfg.odds_api_key.is_empty() {
                bail!("--source live needs ODDS_API_KEY (set it in .env) — or use --source mock");
            }
            // Same budget guard + the SAME locked ledger file as the server.
            let mut snap = snapshot::load(&cfg.snapshot_path)
                .unwrap_or_else(|e| {
                    eprintln!("warning: ignoring unreadable snapshot: {e:#}");
                    None
                })
                .unwrap_or_default();
            let quota = Arc::new(Quota::open(&cfg.ledger_path, cfg.budget()));
            if let Some(r) = quota.locked_reason() {
                bail!("paid calls locked: {r}");
            }
            if !snap.ledger.is_empty() && quota.is_empty() {
                quota.import(&snap.ledger);
            }
            snap.ledger.clear();
            let api = TheOddsApi::new(&cfg, Arc::clone(&quota))?;
            let fetched = fetch_provider(&Provider::TheOddsApi(api), &cfg, &sports).await;
            let now = Utc::now();
            let events = merged(&fetched);
            for f in fetched {
                snap.sports.insert(f.sport, SportSnap { scanned_at: now, main: f.main, props: f.props });
            }
            snap.saved_at = Some(now);
            snapshot::save(&cfg.snapshot_path, &snap)?;
            let c = quota.credits();
            eprintln!(
                "credits: today {} (budget {:?}), month {} (budget {:?}); ledger {}; snapshot -> {}",
                c.today,
                cfg.daily_credit_budget,
                c.month,
                cfg.monthly_credit_budget,
                cfg.ledger_path.display(),
                cfg.snapshot_path.display()
            );
            (events, now)
        }
        url if url.starts_with("http://") || url.starts_with("https://") => {
            let url = format!("{}/api/raw?sport=all", url.trim_end_matches('/'));
            let body = reqwest::get(&url).await?.error_for_status()?.bytes().await?;
            let snap: RawSnapshot = serde_json::from_slice(&body).context("server /api/raw response")?;
            (snap.events, snap.generated_at)
        }
        path => {
            let body = std::fs::read(path).with_context(|| format!("reading {path}"))?;
            let snap: RawSnapshot = serde_json::from_slice(&body).context("expected an /api/raw snapshot")?;
            (snap.events, snap.generated_at)
        }
    };

    let mut ev_cfg = cfg.ev_config();
    if let Some(m) = args.min_ev {
        ev_cfg.min_ev_pct = m;
    }
    ev_cfg.sport = sport_filter;
    ev_cfg.market = args.market;
    ev_cfg.book = args.book;
    ev_cfg.book_type = args.book_type;
    if args.slips {
        let mut r = slipsvc::build_report(events.iter(), &cfg.ev_config(), &cfg.slip_rules, &cfg.slip_cfg, now);
        r.scan_age_secs = Some((Utc::now() - now).num_seconds().max(0));
        if let Some(b) = &ev_cfg.book {
            r = r.for_book(b);
        }
        let out = match args.format.as_deref().unwrap_or("table") {
            "json" => serde_json::to_vec(&r)?,
            _ => slipsvc::to_txt(&r).into_bytes(),
        };
        std::io::stdout().lock().write_all(&out)?;
        return Ok(());
    }
    let mut report = ev::scan(&events, &ev_cfg, now);
    report.scan_age_secs = Some((Utc::now() - now).num_seconds().max(0));

    let out = match args.format.as_deref().unwrap_or("table") {
        "table" | "txt" => ev::to_txt(&report).into_bytes(),
        "json" => ev::to_json(&report),
        "csv" => ev::to_csv(&report).into_bytes(),
        other => bail!("unknown --format {other:?} (table|json|csv)"),
    };
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(&out)?;
    if !out.ends_with(b"\n") {
        stdout.write_all(b"\n")?;
    }
    Ok(())
}
