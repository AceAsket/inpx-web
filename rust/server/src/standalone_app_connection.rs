//! Connection hints are requested only when the QR dialog opens. The listener
//! address is never changed to advertise a URL.
use std::net::{IpAddr, SocketAddr};

use crate::request_access::BrowserConnection;
use serde_json::{Value, json};
use url::{Host, Url};

fn local_host(host: &str) -> bool {
    let host = host
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| {
            let ip = ip.to_canonical();
            ip.is_loopback() || ip.is_unspecified()
        })
}

pub(super) fn valid_url(value: &str) -> bool {
    value.len() <= 2048
        && !value.chars().any(|c| c.is_control() || c == '\\')
        && value
            .split_once("://")
            .is_some_and(|(_, rest)| !rest.starts_with('/'))
        && Url::parse(value).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && match url.host() {
                    Some(Host::Domain(name)) => !local_host(name) && name != "*",
                    Some(Host::Ipv4(ip)) => {
                        !ip.is_loopback()
                            && !ip.is_unspecified()
                            && !ip.is_multicast()
                            && !ip.is_broadcast()
                            && !ip.is_link_local()
                    }
                    Some(Host::Ipv6(ip)) => {
                        !local_host(&ip.to_string())
                            && !ip.is_unicast_link_local()
                            && !ip.is_multicast()
                    }
                    None => false,
                }
        })
}

pub(super) fn env_url() -> Option<String> {
    let url = std::env::var("INPX_APP_CONNECTION_URL").ok()?;
    valid_url(url.trim()).then(|| url.trim().to_owned())
}

// Prefer physical LANs over tunnels. Never guess a Docker host from a bridge
// address. The browser's published URL or the configured override works there.
fn candidates(
    listener: IpAddr,
    interfaces: impl Iterator<Item = (IpAddr, String, bool)>,
) -> Vec<IpAddr> {
    let mut ranked = Vec::new();
    for (ip, name, tunnel) in interfaces {
        if !listener.is_unspecified() && ip != listener
            || listener.is_ipv4() && ip.is_ipv6()
            || cfg!(windows) && listener.is_ipv6() && ip.is_ipv4()
        {
            continue;
        }
        let rank = match ip {
            IpAddr::V4(v4) if v4.is_private() => match v4.octets()[0] {
                192 => 0,
                10 => 1,
                _ => 2,
            },
            IpAddr::V6(v6) if v6.is_unique_local() => 3,
            _ => continue,
        };
        let name = name.to_ascii_lowercase();
        // OpenWrt's br-lan can be the only interface reachable via Wi-Fi.
        if name
            .strip_prefix("br-")
            .is_some_and(|id| id.len() == 12 && id.bytes().all(|c| c.is_ascii_hexdigit()))
            || name.starts_with("veth") && !name.starts_with("vethernet")
            || [
                "docker",
                "virbr",
                "podman",
                "vethernet (wsl",
                "vethernet (default switch",
            ]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            continue;
        }
        let virtual_link = tunnel
            || [
                "tun",
                "tap",
                "wg",
                "utun",
                "tailscale",
                "zt",
                "vpn",
                "vethernet",
            ]
            .iter()
            .any(|prefix| name.starts_with(prefix))
            || name.contains("vpn")
            || name.contains("xray");
        ranked.push((virtual_link, rank, ip));
    }
    ranked.sort_unstable();
    let mut ips = Vec::new();
    for (_, _, ip) in ranked {
        if !ips.contains(&ip) {
            ips.push(ip);
        }
    }
    ips
}

fn direct_local(connection: &BrowserConnection) -> bool {
    let headers = connection.request.headers();
    connection.peer.to_canonical().is_loopback()
        && connection.admission.client.to_canonical().is_loopback()
        && connection.admission.forwarded_host.is_none()
        && ![
            "forwarded",
            "x-forwarded-for",
            "x-forwarded-host",
            "x-real-ip",
        ]
        .iter()
        .any(|h| headers.contains_key(*h))
        && headers
            .get(hyper::header::HOST)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<hyper::http::uri::Authority>().ok())
            .is_some_and(|authority| local_host(authority.host()))
}

pub(super) fn options(state: &super::State, connection: &BrowserConnection) -> Value {
    let config = state.settings.snapshot();
    let url = env_url().or_else(|| {
        config["appConnectionUrl"]
            .as_str()
            .map(str::trim)
            .filter(|s| valid_url(s))
            .map(str::to_owned)
    });
    let opds = &config["opds"];
    let mut addresses = Vec::new();
    let mut loopback_only = false;
    if url.is_none()
        && direct_local(connection)
        && let Some(bound) = state.launch["address"]
            .as_str()
            .and_then(|s| s.parse::<SocketAddr>().ok())
    {
        let ip = bound.ip().to_canonical();
        loopback_only = ip.is_loopback();
        if !loopback_only
            && !std::path::Path::new("/.dockerenv").exists()
            && !std::path::Path::new("/run/.containerenv").exists()
            && let Ok(interfaces) = if_addrs::get_if_addrs()
        {
            addresses = candidates(
                ip,
                interfaces
                    .into_iter()
                    .filter(|i| i.is_oper_up() && !i.is_loopback())
                    .map(|i| (i.ip(), i.name, i.is_p2p)),
            );
        }
    }
    json!({
        "url":url, "addresses":addresses, "loopbackOnly":loopback_only,
        "opdsRoot":(opds["enabled"] != false).then(|| opds["root"].as_str().unwrap_or("/opds")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_connectable_server_urls() {
        for url in [
            "https://books.example/library/",
            "http://192.168.10.2:9876",
            "http://[fd00::a]:8080/",
        ] {
            assert!(valid_url(url), "{url}");
        }
        for url in [
            "http://localhost:12380/",
            "http://0.0.0.0",
            "http://127.1",
            "http://[::1]",
            "http://[::]",
            "http://[::ffff:127.0.0.1]",
            "http://user:pass@host",
            "http://books/?secret",
            "http://books/#token",
            "file:///test",
            "https:example",
            "http://169.254.1.2",
        ] {
            assert!(!valid_url(url), "{url}");
        }
    }
    #[test]
    fn selects_only_reachable_lan_candidates() {
        let list = |bound: &str| {
            candidates(
                bound.parse().unwrap(),
                [
                    ("127.0.0.1", "lo", false),
                    ("192.168.1.23", "br-lan", false),
                    ("172.18.0.1", "br-0123456789ab", false),
                    ("10.0.0.4", "eth0", false),
                    ("172.17.0.1", "docker0", false),
                    ("10.0.0.4", "eth1", false),
                    ("172.16.0.4", "eth2", false),
                    ("172.32.0.1", "eth3", false),
                    ("192.0.2.1", "eth4", false),
                    ("192.168.0.1", "tun0", true),
                    ("fd00::1", "eth0", false),
                ]
                .into_iter()
                .map(|(ip, name, p2p)| (ip.parse().unwrap(), name.into(), p2p)),
            )
        };
        assert_eq!(
            json!(list("0.0.0.0")),
            json!(["192.168.1.23", "10.0.0.4", "172.16.0.4", "192.168.0.1"])
        );
        assert_eq!(json!(list("10.0.0.4")), json!(["10.0.0.4"]));
        assert!(list("127.0.0.1").is_empty());
        assert_eq!(json!(list("fd00::1")), json!(["fd00::1"]));
        #[cfg(windows)]
        assert_eq!(json!(list("::")), json!(["fd00::1"]));
    }
}
