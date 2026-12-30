//! Requests to new-api's two key endpoints, `/api/usage/token/` and `/api/log/token`.
//! A site answers 20 of them per client IP in 20 minutes, both endpoints together,
//! so every caller in this process counts them here before sending one.
use std::{
    collections::{HashMap, VecDeque},
    sync::{Mutex, MutexGuard},
    time::SystemTime,
};

const WINDOW: u64 = 1200;
/// Two below what a site answers.
const LIMIT: usize = 18;
/// What automatic quota reads may use of it; settlement needs the rest.
const AUTOMATIC_LIMIT: usize = 6;
/// Pause after a 429 without `Retry-After` (seconds).
pub const COOLDOWN: u64 = 300;

/// Counts by site (`upstream::site`). Times are Unix seconds. Kept in memory only.
#[derive(Default)]
pub struct KeyRequests(Mutex<HashMap<String, Site>>);

#[derive(Default)]
struct Site {
    /// Requests of the last window, oldest first, and whether each was automatic.
    sent: VecDeque<(u64, bool)>,
    paused_until: u64,
}

impl Site {
    fn blocked_until(&mut self, automatic: bool, now: u64) -> Option<u64> {
        self.sent.retain(|(at, _)| at + WINDOW > now);
        // Room comes back when enough of the oldest requests leave the window.
        let full = |only_automatic: bool, limit: usize| {
            let times: Vec<u64> = self
                .sent
                .iter()
                .filter(|(_, automatic)| *automatic || !only_automatic)
                .map(|(at, _)| at + WINDOW)
                .collect();
            times.len().checked_sub(limit).map(|index| times[index])
        };
        let paused = (self.paused_until > now).then_some(self.paused_until);
        let automatic = automatic.then(|| full(true, AUTOMATIC_LIMIT)).flatten();
        full(false, LIMIT).max(automatic).max(paused)
    }
}

impl KeyRequests {
    fn sites(&self) -> MutexGuard<'_, HashMap<String, Site>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Count one request that is about to be sent, or say when to try again.
    pub fn take(&self, site: &str, automatic: bool, now: u64) -> Result<(), u64> {
        let mut sites = self.sites();
        let site = sites.entry(site.to_owned()).or_default();
        match site.blocked_until(automatic, now) {
            Some(until) => Err(until),
            None => {
                site.sent.push_back((now, automatic));
                Ok(())
            }
        }
    }
    /// When the next request may go out; `None` when one may go out now.
    pub fn blocked_until(&self, site: &str, automatic: bool, now: u64) -> Option<u64> {
        self.sites().get_mut(site)?.blocked_until(automatic, now)
    }
    /// The site answered 429: nobody asks again before `until`.
    pub fn pause(&self, site: &str, until: u64) {
        let mut sites = self.sites();
        let site = sites.entry(site.to_owned()).or_default();
        site.paused_until = site.paused_until.max(until);
    }
}

/// Seconds to wait according to a `Retry-After` value: a number, possibly with a
/// fraction, or an HTTP date.
pub fn retry_after(value: &str, now: SystemTime) -> Option<u64> {
    let value = value.trim();
    if value.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && let Ok(seconds) = value.parse::<f64>()
    {
        return Some(seconds.ceil().max(1.0) as u64);
    }
    let at = httpdate::parse_http_date(value).ok()?;
    let wait = at.duration_since(now).unwrap_or_default().as_secs();
    Some(wait.saturating_add(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const SITE: &str = "https://example.invalid:443";

    #[test]
    fn a_site_gets_eighteen_requests_in_twenty_minutes_and_six_automatic_ones() {
        let requests = KeyRequests::default();
        for n in 0..6 {
            assert_eq!(requests.take(SITE, true, 1000 + n), Ok(()));
        }
        // The first automatic request has to leave the window.
        assert_eq!(requests.take(SITE, true, 1010), Err(2200));
        assert_eq!(requests.blocked_until(SITE, false, 1010), None);
        for n in 0..12 {
            assert_eq!(requests.take(SITE, false, 1100 + n), Ok(()));
        }
        assert_eq!(requests.take(SITE, false, 1200), Err(2200));
        assert_eq!(requests.blocked_until(SITE, false, 1200), Some(2200));
        // Other sites count on their own.
        assert_eq!(
            requests.take("https://other.invalid:443", true, 1200),
            Ok(())
        );
        // One left the window: room for one more, whoever comes first.
        assert_eq!(requests.take(SITE, false, 2200), Ok(()));
        assert_eq!(requests.take(SITE, true, 2200), Err(2201));
    }

    #[test]
    fn a_429_pauses_the_whole_site_until_the_later_time() {
        let requests = KeyRequests::default();
        requests.pause(SITE, 1300);
        requests.pause(SITE, 1100);
        assert_eq!(requests.take(SITE, false, 1299), Err(1300));
        assert_eq!(requests.take(SITE, true, 1299), Err(1300));
        assert_eq!(requests.take(SITE, false, 1300), Ok(()));
    }

    #[test]
    fn retry_after_reads_seconds_fractions_and_dates() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        for (value, expected) in [
            (" 120 ", Some(120)),
            ("1.5", Some(2)),
            ("0", Some(1)),
            ("-5", None),
            ("1e3", None),
            ("", None),
            ("soon", None),
        ] {
            assert_eq!(retry_after(value, now), expected, "{value}");
        }
        let date = |seconds| httpdate::fmt_http_date(now + Duration::from_secs(seconds));
        assert_eq!(retry_after(&date(180), now), Some(181));
        assert_eq!(
            retry_after(&date(0), now + Duration::from_secs(60)),
            Some(1)
        );
    }
}
