//! The computer's network addresses, which the daemon reads while it is offline: when
//! they change, the network may be back, and it retries at once (`machine`).

use std::fmt;
use std::sync::{Arc, Mutex};

/// Where the daemon learns the computer's addresses.
pub trait Network: Send + Sync {
    /// Every interface's addresses, in a stable order, or None when they cannot be read.
    fn addresses(&self) -> Option<Vec<String>>;
}

/// The computer's own interfaces.
pub struct System;

impl Network for System {
    fn addresses(&self) -> Option<Vec<String>> {
        let mut found: Vec<String> = if_addrs::get_if_addrs()
            .ok()?
            .into_iter()
            .map(|i| format!("{} {}", i.name, i.ip()))
            .collect();
        found.sort();
        Some(found)
    }
}

/// For tests: addresses set by hand.
#[derive(Clone, Default)]
pub struct Scripted(Arc<Mutex<Vec<String>>>);

impl Scripted {
    pub fn set(&self, addresses: &[&str]) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) =
            addresses.iter().map(|a| (*a).to_owned()).collect();
    }
}

impl Network for Scripted {
    fn addresses(&self) -> Option<Vec<String>> {
        Some(self.0.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
}

/// Shared by the daemon's options.
#[derive(Clone)]
pub struct Shared(pub Arc<dyn Network>);

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Network")
    }
}

/// Notices a change in the addresses, reading them only when asked.
#[derive(Default)]
pub struct Watch {
    last: Option<Vec<String>>,
}

impl Watch {
    /// Reads the addresses: whether they differ from the last reading. The first reading,
    /// and one that fails, is no change.
    pub fn changed(&mut self, network: &dyn Network) -> bool {
        let Some(now) = network.addresses() else {
            return false;
        };
        match self.last.replace(now) {
            Some(before) => self.last.as_ref() != Some(&before),
            None => false,
        }
    }

    /// Forgets the last reading: the next starts afresh.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_after_the_first_reading() {
        let network = Scripted::default();
        let mut watch = Watch::default();
        network.set(&["lo 127.0.0.1"]);
        assert!(!watch.changed(&network), "the first reading is a baseline");
        assert!(!watch.changed(&network));
        network.set(&["lo 127.0.0.1", "wlan0 192.168.1.20"]);
        assert!(watch.changed(&network), "an address added");
        assert!(!watch.changed(&network));
        network.set(&["lo 127.0.0.1"]);
        assert!(watch.changed(&network), "an address removed");
        watch.reset();
        network.set(&["lo 127.0.0.1", "wlan0 10.0.0.5"]);
        assert!(!watch.changed(&network), "after a reset, a baseline again");
    }

    #[test]
    fn this_computer_has_addresses() {
        let found = System.addresses().expect("addresses can be read");
        assert!(!found.is_empty(), "at least the loopback interface");
    }
}
