//! Throttling of failed authentication attempts, per username and per client IP.
//!
//! In memory: per process, and reset on restart. A deployment with several server
//! processes would move this into the shared database.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

/// Failures that trigger throttling...
pub const MAX_FAILURES: usize = 10;
/// ...within this many seconds.
pub const WINDOW_SECS: i64 = 15 * 60;

#[derive(Clone, Default)]
pub struct Throttle {
    failures: Arc<Mutex<HashMap<String, VecDeque<i64>>>>,
}

fn keys(username: Option<&str>, ip: IpAddr) -> Vec<String> {
    let mut keys = vec![format!("ip:{ip}")];
    if let Some(u) = username {
        keys.push(format!("user:{u}"));
    }
    keys
}

impl Throttle {
    /// `Err(seconds)` when the username or IP must wait before trying again.
    pub fn check(&self, username: Option<&str>, ip: IpAddr, now: i64) -> Result<(), u64> {
        let mut failures = self.failures.lock().expect("throttle lock poisoned");
        let mut wait = 0;
        for key in keys(username, ip) {
            if let Some(times) = failures.get_mut(&key) {
                while times.front().is_some_and(|&t| t <= now - WINDOW_SECS) {
                    times.pop_front();
                }
                if times.len() >= MAX_FAILURES {
                    let oldest = *times.front().expect("non-empty");
                    wait = wait.max(oldest + WINDOW_SECS - now);
                }
            }
        }
        if wait > 0 { Err(wait as u64) } else { Ok(()) }
    }

    /// Records a failed attempt against the username (if any) and the IP.
    pub fn record_failure(&self, username: Option<&str>, ip: IpAddr, now: i64) {
        let mut failures = self.failures.lock().expect("throttle lock poisoned");
        for key in keys(username, ip) {
            let times = failures.entry(key).or_default();
            times.push_back(now);
            while times.len() > MAX_FAILURES {
                times.pop_front();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IP: &str = "203.0.113.5";

    #[test]
    fn ten_failures_block_the_username_until_the_window_passes() {
        let throttle = Throttle::default();
        let ip: IpAddr = IP.parse().unwrap();
        for t in 0..10 {
            assert!(throttle.check(Some("bob"), ip, t).is_ok());
            throttle.record_failure(Some("bob"), ip, t);
        }
        assert_eq!(throttle.check(Some("bob"), ip, 10), Err(890));
        // Another address is still blocked for this username.
        assert!(
            throttle
                .check(Some("bob"), "198.51.100.1".parse().unwrap(), 10)
                .is_err()
        );
        // Another username from this address is blocked by the IP counter too.
        assert!(throttle.check(Some("alice"), ip, 10).is_err());
        // An unrelated user from elsewhere is fine.
        assert!(
            throttle
                .check(Some("alice"), "198.51.100.1".parse().unwrap(), 10)
                .is_ok()
        );
        // Once the first failure is 15 minutes old, one attempt is allowed again.
        assert!(throttle.check(Some("bob"), ip, WINDOW_SECS).is_ok());
    }
}
