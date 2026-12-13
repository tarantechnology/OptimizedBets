//! Scheduled scans (`SCAN_TIMES` in `SCAN_TZ`): at each local time, daily,
//! run exactly the same code path as `POST /api/refresh` (single-flight,
//! budget guard, ledger, snapshot, SSE). Works in manual mode. No catch-up
//! for times missed while the server was down.

use std::sync::Arc;

use chrono::{DateTime, Duration, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use tracing::{info, warn};

use crate::config::Config;
use crate::provider::Provider;
use crate::refresh;
use crate::store::Store;

/// Parse `HH:MM[,HH:MM...]` (sorted, deduplicated).
pub fn parse_times(raw: &str) -> Result<Vec<NaiveTime>, String> {
    let mut v = Vec::new();
    for t in raw.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        let nt = NaiveTime::parse_from_str(t, "%H:%M").map_err(|_| format!("SCAN_TIMES: invalid time {t:?} (want HH:MM)"))?;
        v.push(nt);
    }
    v.sort();
    v.dedup();
    Ok(v)
}

/// Next fire time strictly after `now`. DST-correct: an ambiguous local time
/// (fall back) fires once, at its first occurrence; a nonexistent one (spring
/// forward gap) fires at the first valid instant after the gap.
pub fn next_fire(times: &[NaiveTime], tz: Tz, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let today = now.with_timezone(&tz).date_naive();
    let mut best: Option<DateTime<Utc>> = None;
    for day in 0..3 {
        let date = today + Duration::days(day);
        for t in times {
            let naive = date.and_time(*t);
            let at = match tz.from_local_datetime(&naive).earliest() {
                Some(dt) => dt.with_timezone(&Utc),
                None => {
                    // in a DST gap: step forward minute by minute (gaps are <= 2h)
                    let Some(dt) = (1..=180)
                        .find_map(|m| tz.from_local_datetime(&(naive + Duration::minutes(m))).earliest())
                    else {
                        continue;
                    };
                    dt.with_timezone(&Utc)
                }
            };
            if at > now && best.is_none_or(|b| at < b) {
                best = Some(at);
            }
        }
        if best.is_some() {
            break;
        }
    }
    best
}

/// Spawn the scheduler (no-op when SCAN_TIMES is empty).
pub fn spawn(cfg: Arc<Config>, provider: Arc<Provider>, store: Arc<Store>) {
    if cfg.scan_times.is_empty() {
        return;
    }
    let sports = if cfg.scan_sports.is_empty() { cfg.sports.clone() } else { cfg.scan_sports.clone() };
    info!(times = ?cfg.scan_times_raw(), tz = %cfg.scan_tz, props = cfg.scan_props, ?sports, "scheduled scans enabled");
    tokio::spawn(async move {
        loop {
            let Some(next) = next_fire(&cfg.scan_times, cfg.scan_tz, Utc::now()) else { return };
            store.set_next_scan(Some(next));
            info!(next = %next.with_timezone(&cfg.scan_tz), "next scheduled scan");
            // Sleep in bounded chunks so clock changes / sleep drift can't skip a fire.
            loop {
                let left = next - Utc::now();
                if left <= Duration::zero() {
                    break;
                }
                let chunk = left.to_std().unwrap_or_default().min(std::time::Duration::from_secs(60));
                tokio::time::sleep(chunk).await;
            }
            let (c, p, s, sp) = (Arc::clone(&cfg), Arc::clone(&provider), Arc::clone(&store), sports.clone());
            let props = cfg.scan_props;
            let out = tokio::spawn(async move { refresh::refresh(&c, &p, &s, &sp, props).await }).await;
            match out {
                Ok(o) if o.ok => info!(credits_spent = o.credits_spent, credits_today = o.credits_today, "scheduled scan done"),
                Ok(o) => warn!(
                    reason = o.skipped_reason.as_deref().unwrap_or("partial failure"),
                    credits_spent = o.credits_spent,
                    "scheduled scan skipped/incomplete"
                ),
                Err(e) => warn!(error = %e, "scheduled scan task failed"),
            }
            // never fire the same slot twice
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::America::New_York;

    fn ny(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        New_York.with_ymd_and_hms(y, mo, d, h, mi, 0).earliest().unwrap().with_timezone(&Utc)
    }

    #[test]
    fn parses_and_sorts() {
        let t = parse_times(" 20:30,18:30,18:30 ").unwrap();
        assert_eq!(t, [NaiveTime::from_hms_opt(18, 30, 0).unwrap(), NaiveTime::from_hms_opt(20, 30, 0).unwrap()]);
        assert!(parse_times("25:00").is_err());
        assert!(parse_times("").unwrap().is_empty());
    }

    #[test]
    fn later_today_then_tomorrow() {
        let t = parse_times("18:30,20:30").unwrap();
        assert_eq!(next_fire(&t, New_York, ny(2026, 12, 13, 16, 40)), Some(ny(2026, 12, 13, 18, 30)));
        assert_eq!(next_fire(&t, New_York, ny(2026, 12, 13, 18, 30)), Some(ny(2026, 12, 13, 20, 30)), "strictly after");
        // past every time today -> first time tomorrow
        assert_eq!(next_fire(&t, New_York, ny(2026, 12, 13, 21, 0)), Some(ny(2026, 12, 14, 18, 30)));
        // 18:30 EST = 23:30 UTC
        assert_eq!(ny(2026, 12, 13, 18, 30), Utc.with_ymd_and_hms(2026, 12, 13, 23, 30, 0).unwrap());
    }

    #[test]
    fn dst_boundaries() {
        // spring forward 2027-03-14: 18:30 is EDT (22:30 UTC)
        let t = parse_times("18:30").unwrap();
        let next = next_fire(&t, New_York, ny(2027, 3, 13, 19, 0)).unwrap();
        assert_eq!(next, Utc.with_ymd_and_hms(2027, 3, 14, 22, 30, 0).unwrap());
        // fall back 2027-11-07: 18:30 is EST again (23:30 UTC)
        let next = next_fire(&t, New_York, ny(2027, 11, 6, 19, 0)).unwrap();
        assert_eq!(next, Utc.with_ymd_and_hms(2027, 11, 7, 23, 30, 0).unwrap());
        // 02:30 doesn't exist on spring-forward day -> 03:00 EDT (07:00 UTC)
        let gap = parse_times("02:30").unwrap();
        let next = next_fire(&gap, New_York, ny(2027, 3, 14, 0, 0)).unwrap();
        assert_eq!(next, Utc.with_ymd_and_hms(2027, 3, 14, 7, 0, 0).unwrap());
        // 01:30 happens twice on fall-back day -> fires once (first, EDT = 05:30 UTC)
        let amb = parse_times("01:30").unwrap();
        let first = next_fire(&amb, New_York, ny(2027, 11, 7, 0, 0)).unwrap();
        assert_eq!(first, Utc.with_ymd_and_hms(2027, 11, 7, 5, 30, 0).unwrap());
        let after = next_fire(&amb, New_York, first).unwrap();
        assert_eq!(after, Utc.with_ymd_and_hms(2027, 11, 8, 6, 30, 0).unwrap(), "no second fire in the repeated hour");
    }
}
