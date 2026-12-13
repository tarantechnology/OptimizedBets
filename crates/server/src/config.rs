//! Environment configuration (with defaults). See `.env.example`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};

use crate::ev::EvConfig;

pub const MOCK_PROP_MARKETS: &[&str] = &[
    "player_points",
    "player_rebounds",
    "player_assists",
    "player_pass_yds",
    "player_receptions",
    "player_shots_on_goal",
];

pub const SUPPORTED_MARKETS: &[&str] = &["h2h", "spreads", "totals"];

#[derive(Debug, Clone)]
pub struct Config {
    pub odds_api_key: String,
    pub odds_api_base: String,
    pub regions: String,
    pub bookmakers: Option<String>,
    pub markets: Vec<String>,
    pub sports: Vec<String>,
    pub poll_interval: Duration,
    pub live_poll_interval: Duration,
    pub mock_mode: bool,
    pub book_order: Vec<String>,
    pub sharp_books: Vec<String>,
    pub host: String,
    pub port: u16,
    pub web_dist: PathBuf,
    // +EV engine
    pub ev_target_books: Vec<String>,
    pub ev_min_pct: f64,
    pub ev_min_ref_books: usize,
    pub ev_recommended_ref_books: usize,
    pub sharp_weight: f64,
    pub odds_stale_secs: i64,
    pub ev_exclude_push_lines: bool,
    /// EXCLUDE_LIVE (default true): never surface bets on started events.
    pub exclude_live: bool,
    /// Scheduled scans: local times (SCAN_TIMES) in SCAN_TZ.
    pub scan_times: Vec<chrono::NaiveTime>,
    pub scan_tz: chrono_tz::Tz,
    pub scan_props: bool,
    /// Empty = all tracked sports.
    pub scan_sports: Vec<String>,
    /// USER_STATE (e.g. `ga`): substituted for `{state}` in bet links.
    pub user_state: String,
    // player props
    /// `PROP_MARKETS` (fallback for sports without a per-sport list).
    pub prop_markets: Vec<String>,
    /// Resolved per-sport prop markets (`PROP_MARKETS_<SPORT>` or fallback).
    pub sport_prop_markets: HashMap<String, Vec<String>>,
    pub props_tiers: PropTiers,
    pub dfs_breakeven_prob: f64,
    // budget mode
    pub daily_credit_budget: Option<i64>,
    pub monthly_credit_budget: Option<i64>,
    pub snapshot_path: PathBuf,
    /// Credit ledger file (shared by server and ev-scan under a file lock).
    pub ledger_path: PathBuf,
    /// Browser origins allowed to call the API cross-origin.
    pub cors_origins: Vec<String>,
    // DFS slips
    pub slip_rules: Vec<slips::SlipRule>,
    pub slip_cfg: slips::SlipConfig,
}

/// Tiered prop polling windows (pregame only).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PropTiers {
    pub lookahead_hours: f64,
    pub near_hours: f64,
    pub close_hours: f64,
    pub far_interval: Duration,
    pub near_interval: Duration,
    pub close_interval: Duration,
}

impl Default for PropTiers {
    fn default() -> Self {
        Self {
            lookahead_hours: 24.0,
            near_hours: 6.0,
            close_hours: 2.0,
            far_interval: Duration::from_secs(3600),
            near_interval: Duration::from_secs(600),
            close_interval: Duration::from_secs(180),
        }
    }
}

impl PropTiers {
    /// How often an event's props should be fetched, or None if it must not
    /// be fetched at all (live/started, or beyond the lookahead window).
    pub fn interval(&self, commence: DateTime<Utc>, now: DateTime<Utc>) -> Option<Duration> {
        let hours = (commence - now).num_seconds() as f64 / 3600.0;
        if hours <= 0.0 || hours > self.lookahead_hours {
            None
        } else if hours <= self.close_hours {
            Some(self.close_interval)
        } else if hours <= self.near_hours {
            Some(self.near_interval)
        } else {
            Some(self.far_interval)
        }
    }
}

/// Read an env var, treating empty / whitespace-only values as unset.
fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn var_or(name: &str, default: &str) -> String {
    var(name).unwrap_or_else(|| default.to_string())
}

fn list(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in raw.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()) {
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

fn parse_bool(name: &str, default: bool) -> Result<bool> {
    match var(name) {
        None => Ok(default),
        Some(v) => match v.to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            _ => anyhow::bail!("{name} must be true/false, got {v:?}"),
        },
    }
}

fn parse_secs(name: &str, default: u64) -> Result<Duration> {
    let secs = match var(name) {
        None => default,
        Some(v) => v.parse::<u64>().with_context(|| format!("{name} must be an integer number of seconds"))?,
    };
    Ok(Duration::from_secs(secs.max(1)))
}

/// Seconds where 0 is meaningful (manual mode).
fn parse_secs0(name: &str, default: u64) -> Result<Duration> {
    match var(name) {
        None => Ok(Duration::from_secs(default)),
        Some(v) => Ok(Duration::from_secs(v.parse::<u64>().with_context(|| format!("{name} must be an integer number of seconds"))?)),
    }
}

fn parse_num<T: std::str::FromStr>(name: &str, default: T) -> Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    match var(name) {
        None => Ok(default),
        Some(v) => v.parse::<T>().with_context(|| format!("{name} has an invalid value {v:?}")),
    }
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let mut markets = list(&var_or("MARKETS", "h2h,spreads,totals"));
        markets.retain(|m| {
            let ok = SUPPORTED_MARKETS.contains(&m.as_str());
            if !ok {
                tracing::warn!(market = %m, "unsupported market in MARKETS, ignoring");
            }
            ok
        });
        if markets.is_empty() {
            markets = SUPPORTED_MARKETS.iter().map(|s| s.to_string()).collect();
        }
        let sports = list(&var_or(
            "SPORTS",
            "basketball_nba,americanfootball_nfl,icehockey_nhl,basketball_ncaab,americanfootball_ncaaf,soccer_epl",
        ));
        anyhow::ensure!(!sports.is_empty(), "SPORTS must list at least one sport key");

        Ok(Self {
            odds_api_key: var("ODDS_API_KEY").unwrap_or_default(),
            odds_api_base: var_or("ODDS_API_BASE", "https://api.the-odds-api.com").trim_end_matches('/').to_string(),
            regions: var_or("ODDS_REGIONS", "us,us2"),
            bookmakers: var("ODDS_BOOKMAKERS"),
            markets,
            sports,
            poll_interval: parse_secs0("POLL_INTERVAL_SECS", 30)?,
            live_poll_interval: parse_secs0("LIVE_POLL_INTERVAL_SECS", 10)?,
            mock_mode: parse_bool("MOCK_MODE", false)?,
            book_order: var("BOOK_ORDER").map(|s| list(&s)).unwrap_or_default(),
            sharp_books: list(&var_or("SHARP_BOOKS", "pinnacle,circasports,betonlineag,lowvig,betcris")),
            host: var_or("HOST", "127.0.0.1"),
            port: var_or("PORT", "8080").parse().context("PORT must be a valid port number")?,
            web_dist: PathBuf::from(var_or("WEB_DIST", "web/dist")),
            ev_target_books: var("EV_TARGET_BOOKS").map(|s| list(&s)).unwrap_or_default(),
            ev_min_pct: parse_num("EV_MIN_PCT", 0.0)?,
            ev_min_ref_books: parse_num::<usize>("EV_MIN_REF_BOOKS", 2)?.max(1),
            ev_recommended_ref_books: parse_num("EV_RECOMMENDED_REF_BOOKS", 4)?,
            sharp_weight: parse_num("SHARP_WEIGHT", 3.0)?,
            odds_stale_secs: parse_num("ODDS_STALE_SECS", 300)?,
            ev_exclude_push_lines: parse_bool("EV_EXCLUDE_PUSH_LINES", true)?,
            exclude_live: parse_bool("EXCLUDE_LIVE", true)?,
            scan_times: crate::schedule::parse_times(&var("SCAN_TIMES").unwrap_or_default()).map_err(anyhow::Error::msg)?,
            scan_tz: {
                let raw = var_or("SCAN_TZ", "America/New_York");
                raw.parse::<chrono_tz::Tz>().map_err(|_| anyhow::anyhow!("SCAN_TZ: unknown IANA time zone {raw:?}"))?
            },
            scan_props: parse_bool("SCAN_PROPS", true)?,
            scan_sports: list(&var("SCAN_SPORTS").unwrap_or_default()),
            user_state: var("USER_STATE").unwrap_or_default().to_lowercase(),
            sport_prop_markets: HashMap::new(),
            prop_markets: var("PROP_MARKETS").map(|s| list(&s)).unwrap_or_default(),
            props_tiers: PropTiers {
                lookahead_hours: parse_num("PROPS_LOOKAHEAD_HOURS", 24.0)?,
                near_hours: parse_num("PROPS_NEAR_HOURS", 6.0)?,
                close_hours: parse_num("PROPS_CLOSE_HOURS", 2.0)?,
                far_interval: parse_secs("PROPS_FAR_INTERVAL_SECS", 3600)?,
                near_interval: parse_secs("PROPS_NEAR_INTERVAL_SECS", 600)?,
                close_interval: parse_secs("PROPS_CLOSE_INTERVAL_SECS", 180)?,
            },
            dfs_breakeven_prob: parse_num("DFS_BREAKEVEN_PROB", 0.5421)?,
            daily_credit_budget: var("DAILY_CREDIT_BUDGET").map(|v| v.parse()).transpose().context("DAILY_CREDIT_BUDGET must be an integer")?,
            monthly_credit_budget: var("MONTHLY_CREDIT_BUDGET").map(|v| v.parse()).transpose().context("MONTHLY_CREDIT_BUDGET must be an integer")?,
            snapshot_path: PathBuf::from(var_or("SNAPSHOT_PATH", "data/snapshot.json")),
            ledger_path: PathBuf::from(var_or("LEDGER_PATH", "data/ledger.json")),
            cors_origins: list(&var_or("CORS_ORIGINS", "http://localhost:5173,http://localhost:5199")),
            slip_rules: slips::parse_rules(&var_or(
                "SLIP_RULES",
                "underdog:2:2=3;prizepicks:3:3=5;pick6:3:3=5;parlayplay:3:3=5;dabble_us_dfs:3:3=5",
            ))
            .map_err(|e| anyhow::anyhow!("SLIP_RULES: {e}"))?,
            slip_cfg: slips::SlipConfig {
                max_candidates_per_book: parse_num("SLIP_MAX_CANDIDATES", 15)?,
                top_n: parse_num("SLIP_TOP_N", 10)?,
                require_different_games: parse_bool("SLIP_REQUIRE_DIFFERENT_GAMES", true)?,
                allow_thin_reference: parse_bool("SLIP_ALLOW_THIN_REFERENCE", false)?,
                min_slip_ev_pct: parse_num("SLIP_MIN_EV_PCT", 0.0)?,
            },
        }
        .resolve_props())
    }

    /// EV engine configuration (default params; no query filters).
    /// SCAN_TIMES as `HH:MM` strings.
    pub fn scan_times_raw(&self) -> Vec<String> {
        self.scan_times.iter().map(|t| t.format("%H:%M").to_string()).collect()
    }

    pub fn ev_config(&self) -> EvConfig {
        EvConfig {
            min_ev_pct: self.ev_min_pct,
            min_ref_books: self.ev_min_ref_books,
            recommended_ref_books: self.ev_recommended_ref_books,
            stale_secs: self.odds_stale_secs,
            exclude_push_lines: self.ev_exclude_push_lines,
            exclude_live: self.exclude_live,
            user_state: self.user_state.clone(),
            sharp_books: self.sharp_books.clone(),
            sharp_weight: self.sharp_weight,
            target_books: self.ev_target_books.clone(),
            dfs_breakeven_prob: self.dfs_breakeven_prob,
            dfs_breakevens: crate::slipsvc::breakevens(&self.slip_rules),
            sport: None,
            market: None,
            book: None,
            book_type: None,
        }
    }

    fn resolve_props(mut self) -> Self {
        self.sport_prop_markets = self
            .sports
            .iter()
            .map(|s| {
                let per = var(&format!("PROP_MARKETS_{}", s.to_ascii_uppercase())).map(|v| list(&v));
                (s.clone(), per.unwrap_or_else(|| self.prop_markets.clone()))
            })
            .collect();
        self
    }

    /// Manual mode (`POLL_INTERVAL_SECS=0`): no automatic upstream paid calls.
    pub fn manual(&self) -> bool {
        self.poll_interval.is_zero()
    }

    /// Live polling interval (falls back to the normal one when 0).
    pub fn live_interval(&self) -> Duration {
        if self.live_poll_interval.is_zero() {
            self.poll_interval
        } else {
            self.live_poll_interval
        }
    }

    pub fn budget(&self) -> crate::provider::Budget {
        crate::provider::Budget { daily: self.daily_credit_budget, monthly: self.monthly_credit_budget }
    }

    /// Prop markets for a sport (empty = no prop calls).
    pub fn prop_markets_for(&self, sport: &str) -> &[String] {
        self.sport_prop_markets.get(sport).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn any_props(&self) -> bool {
        self.sport_prop_markets.values().any(|v| !v.is_empty())
    }

    /// Mock mode with no prop markets configured still exercises props using
    /// a built-in set (mock data costs nothing).
    pub fn apply_mock_prop_defaults(&mut self) {
        if self.use_mock() && !self.any_props() {
            self.prop_markets = MOCK_PROP_MARKETS.iter().map(|s| s.to_string()).collect();
            for v in self.sport_prop_markets.values_mut() {
                *v = self.prop_markets.clone();
            }
        }
    }

    /// Upstream "region units" per call: ceil(books/10) with ODDS_BOOKMAKERS,
    /// else the number of regions.
    pub fn region_units(&self) -> usize {
        match &self.bookmakers {
            Some(b) => list(b).len().div_ceil(10).max(1),
            None => list(&self.regions).len().max(1),
        }
    }

    /// Mock provider is used when explicitly requested or when no key is set.
    pub fn use_mock(&self) -> bool {
        self.mock_mode || self.odds_api_key.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn prop_tier_scheduling() {
        let t = PropTiers::default();
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        let h = |x: f64| now + chrono::Duration::seconds((x * 3600.0) as i64);
        assert_eq!(t.interval(h(-0.1), now), None, "live: no prop calls");
        assert_eq!(t.interval(now, now), None, "starting now counts as live");
        assert_eq!(t.interval(h(1.0), now), Some(Duration::from_secs(180)));
        assert_eq!(t.interval(h(2.0), now), Some(Duration::from_secs(180)));
        assert_eq!(t.interval(h(2.5), now), Some(Duration::from_secs(600)));
        assert_eq!(t.interval(h(6.0), now), Some(Duration::from_secs(600)));
        assert_eq!(t.interval(h(6.5), now), Some(Duration::from_secs(3600)));
        assert_eq!(t.interval(h(24.0), now), Some(Duration::from_secs(3600)));
        assert_eq!(t.interval(h(24.5), now), None, "beyond lookahead");
    }
}
