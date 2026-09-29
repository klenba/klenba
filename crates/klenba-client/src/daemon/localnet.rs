//! Recognising macOS blocking local network access. macOS stops background processes
//! from reaching local-network addresses until the user allows them in System Settings.
//! The symptom is "no route to host" to a private address: the daemon says what to do.

use std::net::IpAddr;

use crate::error::Error;

pub const BLOCKED: &str = "macOS is blocking local network access: allow klenba in System Settings, \
                           Privacy & Security, Local Network";

/// Addresses on the local network (not on the internet).
pub fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback(),
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

/// Whether a failure looks like macOS blocking access to the server on the local network.
pub fn blocked(on_macos: bool, host_unreachable: bool, server_addresses: &[IpAddr]) -> bool {
    on_macos && host_unreachable && server_addresses.iter().any(|ip| is_local(*ip))
}

/// On macOS, the reason to show for `error` if it is that: resolves the server's name to
/// see whether it is on the local network.
pub async fn explain(error: &Error, server: &str) -> Option<&'static str> {
    if !cfg!(target_os = "macos") || !error.host_unreachable() {
        return None;
    }
    let url = url::Url::parse(server).ok()?;
    let host = url.host_str()?.to_owned();
    let port = url.port_or_known_default()?;
    let addresses: Vec<IpAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .ok()?
        .map(|a| a.ip())
        .collect();
    blocked(true, true, &addresses).then_some(BLOCKED)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn local_addresses() {
        for local in [
            "192.168.1.20",
            "10.0.0.5",
            "172.16.3.4",
            "169.254.1.1",
            "127.0.0.1",
            "fd12::1",
            "fe80::1",
            "::1",
        ] {
            assert!(is_local(ip(local)), "{local}");
        }
        for public in ["93.184.216.34", "1.1.1.1", "2606:4700::1111", "172.32.0.1"] {
            assert!(!is_local(ip(public)), "{public}");
        }
    }

    #[test]
    fn blocked_means_no_route_to_a_local_address_on_macos() {
        let home = [ip("192.168.1.20")];
        let away = [ip("93.184.216.34")];
        assert!(blocked(true, true, &home));
        assert!(
            !blocked(true, true, &away),
            "no route to the internet is a network problem"
        );
        assert!(
            !blocked(true, false, &home),
            "a refused connection is the server being down"
        );
        assert!(!blocked(false, true, &home), "only macOS does this");
    }

    #[test]
    fn the_message_names_the_setting() {
        assert!(
            BLOCKED.contains("System Settings")
                && BLOCKED.contains("Privacy & Security")
                && BLOCKED.contains("Local Network")
        );
    }
}
