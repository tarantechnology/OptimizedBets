//! Odds data providers.

pub mod mock;
pub mod the_odds_api;

use std::future::Future;
use std::sync::atomic::{AtomicI64, Ordering};

use std::collections::HashMap;
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::{RawBook, RawEvent};

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("unauthorized (401): bad ODDS_API_KEY")]
    Unauthorized,
    #[error("rate limited (429)")]
    RateLimited,
    #[error("upstream server error ({0})")]
    Server(u16),
    #[error("upstream returned HTTP {status}: {body}")]
    Http { status: u16, body: String },
    #[error("network error: {0}")]
    Network(#[from] reqwest::Error),
    #[error("failed to decode upstream JSON: {0}")]
    Decode(#[from] serde_json::Error),
    /// The budget guard refused the call; nothing was sent.
    #[error("skipped by credit budget guard: {0}")]
    Budget(String),
}

impl ProviderError {
    /// Errors that warrant exponential backoff.
    pub fn is_backoff(&self) -> bool {
        matches!(self, Self::RateLimited | Self::Server(_))
    }
}

/// event id -> bookmakers carrying that event's player-prop markets.
pub type PropMap = HashMap<String, Vec<RawBook>>;

pub trait OddsProvider {
    /// Game markets (MARKETS) for every event of a sport.
    fn fetch<'a>(&'a self, sport: &'a str) -> impl Future<Output = Result<Vec<RawEvent>, ProviderError>> + Send + 'a;

    /// Free event discovery: (event id, commence time).
    fn list_events<'a>(
        &'a self,
        sport: &'a str,
    ) -> impl Future<Output = Result<Vec<(String, DateTime<Utc>)>, ProviderError>> + Send + 'a;

    /// Player props (PROP_MARKETS) for the given events (per-event endpoint).
    fn fetch_props<'a>(
        &'a self,
        sport: &'a str,
        event_ids: &'a [String],
    ) -> impl Future<Output = Result<PropMap, ProviderError>> + Send + 'a;
}

/// Hard credit budgets (None = unlimited).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Budget {
    pub daily: Option<i64>,
    pub monthly: Option<i64>,
}

/// One paid upstream call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub at: DateTime<Utc>,
    pub credits: i64,
}

/// Credit usage summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreditStats {
    pub last_hour: i64,
    pub today: i64,
    pub month: i64,
    pub projected_monthly: i64,
}

/// Persistent record of credits spent, plus in-flight reservations.
#[derive(Debug, Clone)]
pub struct Ledger {
    pub started: DateTime<Utc>,
    pub entries: Vec<LedgerEntry>,
    /// Max cost of calls currently in flight.
    pub pending: i64,
}

fn month_start(now: DateTime<Utc>) -> DateTime<Utc> {
    use chrono::Datelike;
    now.date_naive().with_day(1).and_then(|d| d.and_hms_opt(0, 0, 0)).map(|d| d.and_utc()).unwrap_or(now)
}

fn day_start(now: DateTime<Utc>) -> DateTime<Utc> {
    now.date_naive().and_hms_opt(0, 0, 0).map(|d| d.and_utc()).unwrap_or(now)
}

impl Ledger {
    pub fn new(started: DateTime<Utc>, entries: Vec<LedgerEntry>) -> Self {
        Self { started, entries, pending: 0 }
    }

    pub fn record(&mut self, credits: i64, now: DateTime<Utc>) {
        if credits > 0 {
            self.entries.push(LedgerEntry { at: now, credits });
        }
        // keep ~40 days (current month + projection window)
        let cutoff = now - chrono::Duration::days(40);
        self.entries.retain(|e| e.at >= cutoff);
    }

    pub fn stats(&self, now: DateTime<Utc>) -> CreditStats {
        let sum_since = |t: DateTime<Utc>| self.entries.iter().filter(|e| e.at >= t).map(|e| e.credits).sum::<i64>();
        let last_hour = sum_since(now - chrono::Duration::hours(1));
        let day = sum_since(now - chrono::Duration::hours(24));
        let first = self.entries.first().map_or(self.started, |e| e.at.min(self.started));
        let window = (now - first).num_seconds().clamp(3600, 86_400) as f64;
        CreditStats {
            last_hour,
            today: sum_since(day_start(now)),
            month: sum_since(month_start(now)),
            projected_monthly: (day as f64 / window * 30.0 * 86_400.0).round() as i64,
        }
    }

    /// Budget guard: may a call costing at most `max_cost` be sent?
    /// Checks daily/monthly budgets (including in-flight reservations) and the
    /// upstream `x-requests-remaining` counter.
    pub fn check(&self, max_cost: i64, budget: Budget, remaining: Option<i64>, now: DateTime<Utc>) -> Result<(), String> {
        let st = self.stats(now);
        if let Some(d) = budget.daily {
            if st.today + self.pending + max_cost > d {
                return Err(format!(
                    "daily credit budget: call costs up to {max_cost}, {} of {d} used today",
                    st.today + self.pending
                ));
            }
        }
        if let Some(m) = budget.monthly {
            if st.month + self.pending + max_cost > m {
                return Err(format!(
                    "monthly credit budget: call costs up to {max_cost}, {} of {m} used this month",
                    st.month + self.pending
                ));
            }
        }
        if let Some(r) = remaining {
            if r - self.pending < max_cost {
                return Err(format!("upstream quota: call costs up to {max_cost}, only {r} credits remaining"));
            }
        }
        Ok(())
    }
}

/// Upstream quota counters (`x-requests-remaining` / `x-requests-used`) and
/// the budget-guarded credit ledger shared by every paid call.
#[derive(Debug)]
pub struct Quota {
    remaining: AtomicI64,
    used: AtomicI64,
    budget: Budget,
    ledger: Mutex<Ledger>,
}

impl Default for Quota {
    fn default() -> Self {
        Self::new(Budget::default(), Vec::new())
    }
}

/// Reservation for one paid call; settle it with the actual cost.
#[must_use]
pub struct Reservation {
    max_cost: i64,
}

impl Quota {
    pub fn new(budget: Budget, entries: Vec<LedgerEntry>) -> Self {
        Self {
            remaining: AtomicI64::new(-1),
            used: AtomicI64::new(-1),
            budget,
            ledger: Mutex::new(Ledger::new(Utc::now(), entries)),
        }
    }

    fn ledger(&self) -> std::sync::MutexGuard<'_, Ledger> {
        self.ledger.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn budget(&self) -> Budget {
        self.budget
    }

    /// Reserve `max_cost` credits or refuse (the call must then not be sent).
    pub fn reserve(&self, max_cost: i64) -> Result<Reservation, ProviderError> {
        let mut l = self.ledger();
        l.check(max_cost, self.budget, self.remaining(), Utc::now()).map_err(ProviderError::Budget)?;
        l.pending += max_cost;
        Ok(Reservation { max_cost })
    }

    /// Settle a reservation with the actual cost (None = unknown: charge the max).
    pub fn settle(&self, r: Reservation, actual: Option<i64>) {
        let mut l = self.ledger();
        l.pending -= r.max_cost;
        l.record(actual.unwrap_or(r.max_cost), Utc::now());
    }

    pub fn set(&self, remaining: Option<i64>, used: Option<i64>) {
        if let Some(r) = remaining {
            self.remaining.store(r, Ordering::Relaxed);
        }
        if let Some(u) = used {
            self.used.store(u, Ordering::Relaxed);
        }
    }

    pub fn credits(&self) -> CreditStats {
        self.ledger().stats(Utc::now())
    }

    pub fn entries(&self) -> Vec<LedgerEntry> {
        self.ledger().entries.clone()
    }

    pub fn remaining(&self) -> Option<i64> {
        Some(self.remaining.load(Ordering::Relaxed)).filter(|v| *v >= 0)
    }
    pub fn used(&self) -> Option<i64> {
        Some(self.used.load(Ordering::Relaxed)).filter(|v| *v >= 0)
    }
}

/// Static dispatch over the configured provider.
pub enum Provider {
    TheOddsApi(the_odds_api::TheOddsApi),
    Mock(mock::MockProvider),
}

impl Provider {
    pub fn name(&self) -> &'static str {
        match self {
            Self::TheOddsApi(_) => "the_odds_api",
            Self::Mock(_) => "mock",
        }
    }
}

impl OddsProvider for Provider {
    async fn fetch(&self, sport: &str) -> Result<Vec<RawEvent>, ProviderError> {
        match self {
            Self::TheOddsApi(p) => p.fetch(sport).await,
            Self::Mock(p) => p.fetch(sport).await,
        }
    }

    async fn list_events(&self, sport: &str) -> Result<Vec<(String, DateTime<Utc>)>, ProviderError> {
        match self {
            Self::TheOddsApi(p) => p.list_events(sport).await,
            Self::Mock(p) => p.list_events(sport).await,
        }
    }

    async fn fetch_props(&self, sport: &str, event_ids: &[String]) -> Result<PropMap, ProviderError> {
        match self {
            Self::TheOddsApi(p) => p.fetch_props(sport, event_ids).await,
            Self::Mock(p) => p.fetch_props(sport, event_ids).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 13, 10, 0, 0).unwrap()
    }

    #[test]
    fn ledger_stats() {
        let e = |h: i64, c: i64| LedgerEntry { at: t0() + chrono::Duration::hours(h), credits: c };
        // yesterday (Dec 12) 5, earlier this month (Dec 1) 7, today 3 + 4
        let mut l = Ledger::new(t0() - chrono::Duration::days(20), vec![e(-12 * 24, 7), e(-20, 5)]);
        l.record(3, t0());
        l.record(4, t0() + chrono::Duration::minutes(30));
        let s = l.stats(t0() + chrono::Duration::minutes(40));
        assert_eq!(s.last_hour, 7);
        assert_eq!(s.today, 7);
        assert_eq!(s.month, 19);
        // 12 credits in the last 24h -> 360/month
        assert_eq!(s.projected_monthly, 360);
    }

    #[test]
    fn budget_guard_never_exceeds() {
        let b = Budget { daily: Some(16), monthly: Some(500) };
        let mut l = Ledger::new(t0(), Vec::new());
        l.record(12, t0());
        assert!(l.check(3, b, None, t0()).is_ok()); // 12 + 3 <= 16
        assert!(l.check(4, b, None, t0()).is_ok()); // == 16
        assert!(l.check(5, b, None, t0()).unwrap_err().contains("daily"));
        // in-flight reservations count
        l.pending = 3;
        assert!(l.check(2, b, None, t0()).is_err());
        l.pending = 0;
        // monthly
        let mb = Budget { daily: None, monthly: Some(13) };
        assert!(l.check(2, mb, None, t0()).unwrap_err().contains("monthly"));
        // upstream remaining
        assert!(l.check(3, Budget::default(), Some(2), t0()).unwrap_err().contains("remaining"));
        assert!(l.check(3, Budget::default(), Some(3), t0()).is_ok());
        // new day resets the daily budget, not the monthly one
        let next_day = t0() + chrono::Duration::days(1);
        assert!(l.check(16, b, None, next_day).is_ok());
    }

    #[test]
    fn quota_refuses_and_reserves() {
        let q = Quota::new(Budget { daily: Some(5), monthly: None }, Vec::new());
        let r = q.reserve(3).expect("fits");
        assert!(matches!(q.reserve(3), Err(ProviderError::Budget(_))), "pending reservation counted");
        q.settle(r, Some(2));
        assert_eq!(q.credits().today, 2);
        assert!(q.reserve(3).is_ok());
        assert!(q.reserve(4).is_err());
    }
}
