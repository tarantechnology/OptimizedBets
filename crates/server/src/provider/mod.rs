//! Odds data providers.

pub mod mock;
pub mod the_odds_api;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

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

/// A paid call in flight (counted against budgets until settled).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub id: String,
    pub max_cost: i64,
    pub at: DateTime<Utc>,
}

/// Credit ledger: spent credits plus in-flight reservations. This is the
/// on-disk format of LEDGER_PATH (shared by the server and `ev-scan`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ledger {
    #[serde(default)]
    pub entries: Vec<LedgerEntry>,
    #[serde(default)]
    pub pending: Vec<Pending>,
}

/// Reservations older than this are assumed to belong to a crashed process
/// and are charged at their max cost (conservative).
const PENDING_TTL_MINS: i64 = 15;

/// Time zone that defines "today" / "this month" for credit budgets
/// (set from SCAN_TZ at startup; UTC if never set, e.g. in unit tests).
static BUDGET_TZ: std::sync::OnceLock<chrono_tz::Tz> = std::sync::OnceLock::new();

/// Make daily/monthly budgets roll over at local midnight in `tz`. First call wins.
pub fn set_budget_tz(tz: chrono_tz::Tz) {
    let _ = BUDGET_TZ.set(tz);
}

fn budget_tz() -> chrono_tz::Tz {
    BUDGET_TZ.get().copied().unwrap_or(chrono_tz::UTC)
}

/// Local midnight (DST-safe) of `date` in `tz`, as UTC.
fn local_midnight(date: chrono::NaiveDate, tz: chrono_tz::Tz, fallback: DateTime<Utc>) -> DateTime<Utc> {
    use chrono::TimeZone;
    date.and_hms_opt(0, 0, 0)
        .and_then(|naive| tz.from_local_datetime(&naive).earliest())
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or(fallback)
}

fn day_start_in(now: DateTime<Utc>, tz: chrono_tz::Tz) -> DateTime<Utc> {
    local_midnight(now.with_timezone(&tz).date_naive(), tz, now)
}

fn month_start_in(now: DateTime<Utc>, tz: chrono_tz::Tz) -> DateTime<Utc> {
    use chrono::Datelike;
    let local = now.with_timezone(&tz).date_naive();
    local.with_day(1).map_or(now, |d| local_midnight(d, tz, now))
}

fn day_start(now: DateTime<Utc>) -> DateTime<Utc> {
    day_start_in(now, budget_tz())
}

fn month_start(now: DateTime<Utc>) -> DateTime<Utc> {
    month_start_in(now, budget_tz())
}

impl Ledger {
    pub fn new(entries: Vec<LedgerEntry>) -> Self {
        Self { entries, pending: Vec::new() }
    }

    pub fn pending_total(&self) -> i64 {
        self.pending.iter().map(|p| p.max_cost).sum()
    }

    pub fn record(&mut self, credits: i64, now: DateTime<Utc>) {
        if credits > 0 {
            self.entries.push(LedgerEntry { at: now, credits });
        }
        // keep ~40 days (current month + projection window)
        let cutoff = now - chrono::Duration::days(40);
        self.entries.retain(|e| e.at >= cutoff);
    }

    /// Charge abandoned reservations (crashed process) at their max cost.
    fn reap(&mut self, now: DateTime<Utc>) {
        let ttl = chrono::Duration::minutes(PENDING_TTL_MINS);
        let (old, keep): (Vec<Pending>, Vec<Pending>) = self.pending.drain(..).partition(|p| now - p.at > ttl);
        self.pending = keep;
        for p in old {
            self.record(p.max_cost, p.at);
        }
    }

    /// `started` = when this process began observing (projection window floor).
    pub fn stats(&self, now: DateTime<Utc>, started: DateTime<Utc>) -> CreditStats {
        let sum_since = |t: DateTime<Utc>| self.entries.iter().filter(|e| e.at >= t).map(|e| e.credits).sum::<i64>();
        let last_hour = sum_since(now - chrono::Duration::hours(1));
        let day = sum_since(now - chrono::Duration::hours(24));
        let first = self.entries.iter().map(|e| e.at).min().map_or(started, |t| t.min(started));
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
        let st = self.stats(now, now);
        let pending = self.pending_total();
        if let Some(d) = budget.daily {
            if st.today + pending + max_cost > d {
                return Err(format!(
                    "daily credit budget: call costs up to {max_cost}, {} of {d} used today",
                    st.today + pending
                ));
            }
        }
        if let Some(m) = budget.monthly {
            if st.month + pending + max_cost > m {
                return Err(format!(
                    "monthly credit budget: call costs up to {max_cost}, {} of {m} used this month",
                    st.month + pending
                ));
            }
        }
        if let Some(r) = remaining {
            if r - pending < max_cost {
                return Err(format!("upstream quota: call costs up to {max_cost}, only {r} credits remaining"));
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
enum Backing {
    /// In-memory only (tests, mock).
    Memory(Mutex<Ledger>),
    /// LEDGER_PATH, guarded by an advisory lock on `<path>.lock`; every
    /// operation is a locked read-modify-write so concurrent processes
    /// (server + ev-scan) share one truth.
    File { path: PathBuf, threads: Mutex<()> },
}

/// Upstream quota counters (`x-requests-remaining` / `x-requests-used`) and
/// the budget-guarded credit ledger shared by every paid call.
#[derive(Debug)]
pub struct Quota {
    remaining: AtomicI64,
    used: AtomicI64,
    budget: Budget,
    started: DateTime<Utc>,
    backing: Backing,
    /// Set when the ledger is unreadable: ALL paid calls are refused.
    locked: Mutex<Option<String>>,
}

impl Default for Quota {
    fn default() -> Self {
        Self::new(Budget::default(), Vec::new())
    }
}

/// Reservation for one paid call. Settle it with the actual cost; if it is
/// dropped unsettled (e.g. the request future was cancelled) it is charged at
/// its max cost.
#[must_use]
pub struct Reservation<'a> {
    quota: &'a Quota,
    id: String,
    max_cost: i64,
    done: bool,
}

impl Reservation<'_> {
    /// Settle with the actual cost (None = unknown: charge the max).
    pub fn settle(mut self, actual: Option<i64>) {
        self.done = true;
        self.quota.finish(&self.id, actual.unwrap_or(self.max_cost));
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.quota.finish(&self.id, self.max_cost);
        }
    }
}

static RES_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_suffix() -> String {
    format!("{}-{}", std::process::id(), RES_SEQ.fetch_add(1, Ordering::Relaxed))
}

/// Atomic write: unique temp file per process/call, then rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", unique_suffix()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

fn read_ledger(path: &Path) -> Result<Ledger, String> {
    match std::fs::read(path) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("ledger {} is unreadable: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Ledger::default()),
        Err(e) => Err(format!("ledger {} cannot be read: {e}", path.display())),
    }
}

impl Quota {
    /// In-memory ledger (tests / mock / one-off tools).
    pub fn new(budget: Budget, entries: Vec<LedgerEntry>) -> Self {
        Self {
            remaining: AtomicI64::new(-1),
            used: AtomicI64::new(-1),
            budget,
            started: Utc::now(),
            backing: Backing::Memory(Mutex::new(Ledger::new(entries))),
            locked: Mutex::new(None),
        }
    }

    /// File-backed ledger at `path`. If the file exists but cannot be parsed
    /// it is renamed to `<path>.bad` and the quota is LOCKED: every paid call
    /// is refused until the file is fixed (the budget is never silently reset).
    pub fn open(path: &Path, budget: Budget) -> Self {
        let q = Self {
            remaining: AtomicI64::new(-1),
            used: AtomicI64::new(-1),
            budget,
            started: Utc::now(),
            backing: Backing::File { path: path.to_path_buf(), threads: Mutex::new(()) },
            locked: Mutex::new(None),
        };
        let bad = path.with_extension("json.bad");
        if bad.exists() && !path.exists() {
            // A previous run quarantined a corrupt ledger: starting from an
            // empty ledger would silently reset the budget, so stay locked.
            let reason = format!(
                "corrupt credit ledger was moved to {}; restore it to {} (or delete it to accept a reset budget)",
                bad.display(),
                path.display()
            );
            tracing::error!("{reason}");
            *q.locked.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason);
            return q;
        }
        if let Err(reason) = read_ledger(path) {
            let moved = std::fs::rename(path, &bad).is_ok();
            let reason = format!(
                "{reason}{}; all paid calls are refused until it is fixed or restored",
                if moved { format!(" (moved to {})", bad.display()) } else { String::new() }
            );
            tracing::error!("{reason}");
            *q.locked.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason);
        }
        q
    }

    /// Why paid calls are locked, if they are.
    pub fn locked_reason(&self) -> Option<String> {
        self.locked.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn lock_down(&self, reason: String) {
        tracing::error!("{reason}");
        *self.locked.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason);
    }

    /// Run `f` on the ledger (locked read-modify-write for the file backing).
    fn with_ledger<R>(&self, write: bool, f: impl FnOnce(&mut Ledger) -> R) -> Result<R, String> {
        match &self.backing {
            Backing::Memory(m) => {
                let mut l = m.lock().unwrap_or_else(|e| e.into_inner());
                l.reap(Utc::now());
                Ok(f(&mut l))
            }
            Backing::File { path, threads } => {
                let _t = threads.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                    std::fs::create_dir_all(dir).map_err(|e| format!("ledger dir: {e}"))?;
                }
                let lock_path = path.with_extension("lock");
                let lock = std::fs::OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(&lock_path)
                    .map_err(|e| format!("ledger lock {}: {e}", lock_path.display()))?;
                fs2::FileExt::lock_exclusive(&lock).map_err(|e| format!("ledger lock: {e}"))?;
                let result = (|| {
                    let mut l = read_ledger(path)?;
                    let before = (l.entries.len(), l.pending.len());
                    l.reap(Utc::now());
                    let r = f(&mut l);
                    if write || (l.entries.len(), l.pending.len()) != before {
                        let bytes = serde_json::to_vec(&l).map_err(|e| e.to_string())?;
                        write_atomic(path, &bytes).map_err(|e| format!("writing ledger {}: {e}", path.display()))?;
                    }
                    Ok(r)
                })();
                let _ = fs2::FileExt::unlock(&lock);
                result
            }
        }
    }

    pub fn budget(&self) -> Budget {
        self.budget
    }

    /// Reserve `max_cost` credits or refuse (the call must then not be sent).
    pub fn reserve(&self, max_cost: i64) -> Result<Reservation<'_>, ProviderError> {
        if let Some(r) = self.locked_reason() {
            return Err(ProviderError::Budget(format!("credit ledger locked: {r}")));
        }
        let id = unique_suffix();
        let remaining = self.remaining();
        let res = self.with_ledger(true, |l| {
            let now = Utc::now();
            l.check(max_cost, self.budget, remaining, now)?;
            l.pending.push(Pending { id: id.clone(), max_cost, at: now });
            Ok::<(), String>(())
        });
        match res {
            Ok(Ok(())) => Ok(Reservation { quota: self, id, max_cost, done: false }),
            Ok(Err(reason)) => Err(ProviderError::Budget(reason)),
            Err(io) => {
                self.lock_down(io.clone());
                Err(ProviderError::Budget(format!("credit ledger locked: {io}")))
            }
        }
    }

    fn finish(&self, id: &str, credits: i64) {
        let r = self.with_ledger(true, |l| {
            l.pending.retain(|p| p.id != id);
            l.record(credits, Utc::now());
        });
        if let Err(e) = r {
            self.lock_down(format!("failed to record {credits} spent credits: {e}"));
        }
    }

    /// Append past spend (migration from an older snapshot).
    pub fn import(&self, entries: &[LedgerEntry]) {
        let _ = self.with_ledger(true, |l| {
            for e in entries {
                if !l.entries.contains(e) {
                    l.entries.push(*e);
                }
            }
            l.entries.sort_by_key(|e| e.at);
        });
    }

    pub fn is_empty(&self) -> bool {
        self.with_ledger(false, |l| l.entries.is_empty() && l.pending.is_empty()).unwrap_or(false)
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
        let started = self.started;
        self.with_ledger(false, |l| l.stats(Utc::now(), started)).unwrap_or(CreditStats {
            last_hour: 0,
            today: 0,
            month: 0,
            projected_monthly: 0,
        })
    }

    pub fn entries(&self) -> Vec<LedgerEntry> {
        self.with_ledger(false, |l| l.entries.clone()).unwrap_or_default()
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
    #[test]
    fn budget_day_rolls_over_at_local_midnight() {
        let ny: chrono_tz::Tz = "America/New_York".parse().unwrap();
        // 19:06 ET on Dec 13 = 00:06 UTC Dec 14: still Dec 13 locally.
        let now: DateTime<Utc> = "2026-12-14T00:06:00Z".parse().unwrap();
        assert_eq!(day_start_in(now, ny), "2026-12-13T05:00:00Z".parse::<DateTime<Utc>>().unwrap());
        assert_eq!(month_start_in(now, ny), "2026-12-01T05:00:00Z".parse::<DateTime<Utc>>().unwrap());
        // summer (EDT, UTC-4)
        let jul: DateTime<Utc> = "2026-07-04T03:00:00Z".parse().unwrap();
        assert_eq!(day_start_in(jul, ny), "2026-07-03T04:00:00Z".parse::<DateTime<Utc>>().unwrap());
        assert_eq!(day_start_in(now, chrono_tz::UTC), "2026-12-14T00:00:00Z".parse::<DateTime<Utc>>().unwrap());
    }

    use super::*;
    use chrono::TimeZone;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 13, 10, 0, 0).unwrap()
    }

    #[test]
    fn ledger_stats() {
        let e = |h: i64, c: i64| LedgerEntry { at: t0() + chrono::Duration::hours(h), credits: c };
        // yesterday (Dec 12) 5, earlier this month (Dec 1) 7, today 3 + 4
        let mut l = Ledger::new(vec![e(-12 * 24, 7), e(-20, 5)]);
        l.record(3, t0());
        l.record(4, t0() + chrono::Duration::minutes(30));
        let s = l.stats(t0() + chrono::Duration::minutes(40), t0() - chrono::Duration::days(20));
        assert_eq!(s.last_hour, 7);
        assert_eq!(s.today, 7);
        assert_eq!(s.month, 19);
        // 12 credits in the last 24h -> 360/month
        assert_eq!(s.projected_monthly, 360);
    }

    #[test]
    fn budget_guard_never_exceeds() {
        let b = Budget { daily: Some(16), monthly: Some(500) };
        let mut l = Ledger::new(Vec::new());
        l.record(12, t0());
        assert!(l.check(3, b, None, t0()).is_ok()); // 12 + 3 <= 16
        assert!(l.check(4, b, None, t0()).is_ok()); // == 16
        assert!(l.check(5, b, None, t0()).unwrap_err().contains("daily"));
        // in-flight reservations count
        l.pending.push(Pending { id: "x".into(), max_cost: 3, at: t0() });
        assert!(l.check(2, b, None, t0()).is_err());
        l.pending.clear();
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
        r.settle(Some(2));
        assert_eq!(q.credits().today, 2);
        let r = q.reserve(3).expect("2 + 3 <= 5");
        assert!(q.reserve(1).is_err());
        r.settle(Some(0));
    }

    #[test]
    fn dropped_reservation_is_charged_at_max() {
        let q = Quota::new(Budget { daily: Some(10), monthly: None }, Vec::new());
        {
            let _r = q.reserve(4).unwrap();
            // dropped without settle (e.g. request future cancelled)
        }
        assert_eq!(q.credits().today, 4);
        assert!(q.reserve(7).is_err(), "4 spent + 7 > 10");
    }

    #[tokio::test]
    async fn cancelled_call_settles_via_drop() {
        let q = std::sync::Arc::new(Quota::new(Budget { daily: Some(10), monthly: None }, Vec::new()));
        let q2 = std::sync::Arc::clone(&q);
        let h = tokio::spawn(async move {
            let _r = q2.reserve(3).unwrap();
            tokio::time::sleep(std::time::Duration::from_secs(60)).await; // "in flight"
        });
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        h.abort();
        let _ = h.await;
        assert_eq!(q.credits().today, 3);
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ob-ledger-{tag}-{}", unique_suffix()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn ledger_file_shared_by_two_quotas() {
        let dir = tmp_dir("shared");
        let path = dir.join("ledger.json");
        let b = Budget { daily: Some(10), monthly: None };
        let server = Quota::open(&path, b);
        let cli = Quota::open(&path, b); // e.g. ev-scan in another process
        let r = server.reserve(6).unwrap();
        // the other instance sees the in-flight reservation
        assert!(matches!(cli.reserve(5), Err(ProviderError::Budget(_))));
        r.settle(Some(6));
        assert_eq!(cli.credits().today, 6);
        let r2 = cli.reserve(4).unwrap();
        r2.settle(Some(4));
        assert_eq!(server.credits().today, 10);
        assert!(server.reserve(1).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_ledger_locks_paid_calls() {
        let dir = tmp_dir("corrupt");
        let path = dir.join("ledger.json");
        std::fs::write(&path, b"{not json").unwrap();
        let q = Quota::open(&path, Budget::default());
        assert!(q.locked_reason().is_some());
        assert!(matches!(q.reserve(1), Err(ProviderError::Budget(r)) if r.contains("locked")));
        assert!(dir.join("ledger.json.bad").exists(), "corrupt file preserved as .bad");
        // restart: the main file is gone but .bad remains -> still locked
        let q2 = Quota::open(&path, Budget::default());
        assert!(q2.reserve(1).is_err(), "must not silently reset the budget");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
