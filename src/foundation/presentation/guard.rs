//! LAN の外と、別の Web サイトからの要求を拒否する。すべての要求で、最初に呼ぶ。

use super::web::Request;
use crate::foundation::domain::port::Cmd;
use crate::foundation::infrastructure::env::Env;
use std::net::{IpAddr, Ipv6Addr};

/// Pi のアドレスと名前。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Network {
    /// アドレスと、ネットワーク部の長さ。
    pub addresses: Vec<(IpAddr, u8)>,
    pub hostname: String,
}

impl Network {
    pub fn load(env: &Env) -> Self {
        let out = env.run(Cmd::new("ip", &["-json", "address", "show"])).map(|o| o.stdout).unwrap_or_default();
        let links: Vec<serde_json::Value> = serde_json::from_str(&out).unwrap_or_default();
        let addresses = links
            .iter()
            .flat_map(|l| l["addr_info"].as_array().cloned().unwrap_or_default())
            .filter_map(|a| Some((a["local"].as_str()?.parse().ok()?, a["prefixlen"].as_u64()? as u8)))
            .collect();
        let hostname = std::fs::read_to_string(env.paths.at("/proc/sys/kernel/hostname")).unwrap_or_default();
        Self { addresses, hostname: hostname.trim().to_ascii_lowercase() }
    }

    /// LAN の中の機器か（REQ-0013-02）。
    pub fn is_lan(&self, from: IpAddr) -> bool {
        let from = from.to_canonical();
        let private = match from {
            IpAddr::V4(a) => a.is_loopback() || a.is_private() || a.is_link_local(),
            IpAddr::V6(a) => a.is_loopback() || a.is_unique_local() || a.is_unicast_link_local(),
        };
        private || self.addresses.iter().any(|(a, prefix)| same_subnet(*a, from, *prefix))
    }

    /// この Pi を指す Host か。別の名前を許すと、よそのサイトの名前を Pi に向けて操作できてしまう。
    pub fn is_own_host(&self, host: &str) -> bool {
        let name = host_name(host).to_ascii_lowercase();
        if let Ok(ip) = name.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
            let ip = ip.to_canonical();
            return ip.is_loopback() || self.addresses.iter().any(|(a, _)| *a == ip);
        }
        let short = self.hostname.split('.').next().unwrap_or_default();
        name == "localhost"
            || (!short.is_empty() && (name == self.hostname || name == short || name == format!("{short}.local")))
    }

    /// 受け付けない理由。受け付けるなら None。
    pub fn refuse(&self, r: &Request) -> Option<&'static str> {
        if !self.is_lan(r.remote) {
            return Some("LAN の外からは使えません。NAS と同じネットワークにつないで開いてください。");
        }
        if !self.is_own_host(&r.host) {
            return Some("このアドレスでは開けません。http://<Pi の IP アドレス>:8470/ か http://<Pi のホスト名>.local:8470/ で開いてください。");
        }
        let safe = matches!(r.method.as_str(), "GET" | "HEAD");
        let own = r.origin.as_deref().is_some_and(|o| o.eq_ignore_ascii_case(&format!("http://{}", r.host)));
        (!safe && !own).then_some("別の Web サイトからの操作は受け付けません。この NAS の画面を開き直して、操作してください。")
    }
}

/// ポートを除いた名前。
fn host_name(host: &str) -> &str {
    match host.rfind(']') {
        Some(end) => &host[..=end],
        None => host.split(':').next().unwrap_or_default(),
    }
}

fn same_subnet(a: IpAddr, b: IpAddr, prefix: u8) -> bool {
    let bits = |ip: IpAddr| match ip {
        IpAddr::V4(x) => (u128::from(u32::from(x)) << 96, 32),
        IpAddr::V6(x) => (u128::from(Ipv6Addr::from(x.octets())), 128),
    };
    let ((x, width), (y, other)) = (bits(a), bits(b));
    // 長さ 0 は、すべてのアドレスに一致してしまうので使わない。
    width == other && prefix > 0 && prefix <= width && (x ^ y) >> (128 - u32::from(prefix)) == 0
}
