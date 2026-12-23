//! Tailscale (read-only): `tailscale status --json`, which only asks the local tailscaled. Only an
//! allow-list of fields is read; keys, login URLs and user details are skipped by the parser.

use crate::util::Res;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Device {
    #[serde(rename = "HostName", default)]
    pub name: String,
    #[serde(rename = "DNSName", default)]
    pub dns: String,
    #[serde(rename = "OS", default)]
    pub os: String,
    #[serde(rename = "TailscaleIPs", default)]
    pub ips: Vec<String>,
    #[serde(rename = "Online", default)]
    pub online: bool,
    /// Data went to or from it lately: a live connection.
    #[serde(rename = "Active", default)]
    pub active: bool,
    /// The direct address of a live connection ("" = none).
    #[serde(rename = "CurAddr", default)]
    pub direct: String,
    /// The relay it goes through when there is no direct way.
    #[serde(rename = "Relay", default)]
    pub relay: String,
    #[serde(rename = "RxBytes", default)]
    pub rx: u64,
    #[serde(rename = "TxBytes", default)]
    pub tx: u64,
    #[serde(rename = "LastSeen", default)]
    pub last_seen: Option<String>,
}

impl Device {
    /// What the connection is now, in words.
    pub fn state(&self) -> String {
        match (self.online, self.active, self.direct.is_empty()) {
            (_, true, false) => "Connected directly".into(),
            (_, true, true) if !self.relay.is_empty() => format!("Connected through the relay {}", self.relay),
            (_, true, true) => "Connected".into(),
            (true, false, _) => "Online, nothing sent lately".into(),
            (false, ..) => "Offline".into(),
        }
    }
}

#[derive(Deserialize)]
struct Raw {
    #[serde(rename = "BackendState")]
    backend: Option<String>,
    #[serde(rename = "Self")]
    me: Option<Device>,
    #[serde(rename = "Peer")]
    peers: Option<BTreeMap<String, Device>>,
    #[serde(rename = "MagicDNSSuffix")]
    suffix: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Tailnet {
    /// "Running", "Stopped", "NeedsLogin" ... as tailscaled says it.
    pub state: String,
    /// The tailnet's DNS suffix, e.g. "tail1234.ts.net".
    pub name: String,
    pub me: Option<Device>,
    /// The other devices: live connections first, then online, then the rest, by name.
    pub devices: Vec<Device>,
}

pub fn parse(json: &str) -> Res<Tailnet> {
    // Only the position of a parse error: serde messages can quote values.
    let r: Raw = serde_json::from_str(json).map_err(|e| format!("tailscale status: unexpected format at line {} column {}", e.line(), e.column()))?;
    let mut devices: Vec<Device> = r.peers.unwrap_or_default().into_values().collect();
    devices.sort_by_key(|d| (!d.active, !d.online, d.name.to_lowercase()));
    Ok(Tailnet { state: r.backend.unwrap_or_default(), name: r.suffix.unwrap_or_default(), me: r.me, devices })
}

/// Where the Tailscale installer puts its command-line tool. None = not installed.
#[cfg(windows)]
pub fn exe() -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os("ProgramFiles")?).join("Tailscale").join("tailscale.exe");
    p.exists().then_some(p)
}

/// Ask the local tailscaled. Slow or missing: an error, never a wait longer than 5 s.
pub fn status() -> Res<Tailnet> {
    let exe = exe().ok_or("Tailscale is not installed")?;
    // Its error text can hold a sign-in link: only say that it failed.
    // ponytail: run_with_timeout keeps 64 KB of output, enough for a tailnet of about 50 devices.
    let out = crate::sensors::run_with_timeout(&exe.to_string_lossy(), &["status", "--json"], Duration::from_secs(5)).map_err(|_| "Tailscale did not answer")?;
    parse(&out)
}

#[cfg(target_os = "linux")]
pub fn exe() -> Option<PathBuf> {
    crate::linux::desktop::find("tailscale")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn reads_devices_and_skips_keys() {
        let t = parse(
            r#"{"BackendState":"Running","AuthURL":"https://login.secret","MagicDNSSuffix":"tail1.ts.net",
                "Self":{"HostName":"laptop","PublicKey":"nodekey:SECRET","Online":true,"TailscaleIPs":["100.1.1.1"]},
                "Peer":{"k1":{"HostName":"nas","Online":true,"Active":false},
                        "k2":{"HostName":"gpu-box","Online":true,"Active":true,"CurAddr":"192.168.1.9:41641","RxBytes":10,"TxBytes":20},
                        "k3":{"HostName":"phone","Online":false},
                        "k4":{"HostName":"vps","Online":true,"Active":true,"CurAddr":"","Relay":"fra"}}}"#,
        )
        .unwrap();
        assert!(!serde_json::to_string(&t).unwrap().contains("SECRET"));
        assert_eq!((t.state.as_str(), t.name.as_str(), t.me.as_ref().map(|m| m.name.as_str())), ("Running", "tail1.ts.net", Some("laptop")));
        assert_eq!(t.devices.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["gpu-box", "vps", "nas", "phone"]);
        assert_eq!(t.devices.iter().map(Device::state).collect::<Vec<_>>(), ["Connected directly", "Connected through the relay fra", "Online, nothing sent lately", "Offline"]);
        assert!(parse("{").is_err());
    }
}