//! `klenba-server health`: asks the running server whether it can reach its database, as
//! a container's health check does.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use klenba_protocol::HealthResponse;

/// How long the server has to answer.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Where to ask a server listening on `listen`: on this machine, so an address that means
/// every interface becomes the loopback one.
pub fn url(listen: SocketAddr) -> String {
    let ip = match listen.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    format!("http://{}/v1/health", SocketAddr::new(ip, listen.port()))
}

/// Ok when the server on `listen` answers that it is healthy; otherwise why not.
pub async fn check(listen: SocketAddr) -> Result<(), String> {
    let url = url(listen);
    let unhealthy = |why: String| format!("not healthy: {why}");
    let client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| unhealthy(e.to_string()))?;
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|e| unhealthy(format!("no answer from {url}: {}", e.without_url())))?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    match serde_json::from_str::<HealthResponse>(&body) {
        Ok(health) if status.is_success() && health.status == "ok" => Ok(()),
        _ => Err(unhealthy(format!(
            "{url} answered {status}: {}",
            body.trim()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestServer;

    #[test]
    fn every_interface_is_asked_on_the_loopback_one() {
        assert_eq!(
            url("0.0.0.0:8080".parse().unwrap()),
            "http://127.0.0.1:8080/v1/health"
        );
        assert_eq!(url("[::]:80".parse().unwrap()), "http://[::1]:80/v1/health");
        assert_eq!(
            url("192.0.2.4:9000".parse().unwrap()),
            "http://192.0.2.4:9000/v1/health"
        );
    }

    #[tokio::test]
    async fn a_running_server_is_healthy_and_a_stopped_one_is_not() {
        let server = TestServer::start().await;
        let listen: SocketAddr = server.url.trim_start_matches("http://").parse().unwrap();
        check(listen).await.unwrap();
        drop(server);
        let err = check(listen).await.unwrap_err();
        assert!(err.starts_with("not healthy: no answer"), "{err}");
    }
}
