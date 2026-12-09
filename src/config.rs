//! Config file: what to watch. Everything machine-specific lives here, never in the code.

use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize, Default, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Shown top left. Default: the hostname in capitals.
    pub title: String,
    /// Redraw + fast sampling interval (CPU, memory, network, disks).
    pub refresh_ms: u64,
    /// Interfaces for the network graph. Empty = the default-route interface.
    pub net_interfaces: Vec<String>,
    /// Extra interfaces shown as one line each (e.g. a WireGuard tunnel).
    pub tunnels: Vec<String>,
    /// "auto" (nvidia-smi if present, else amdgpu sysfs), "nvidia", "amd" or "none".
    pub gpu: String,
    /// Show `docker ps` containers.
    pub docker: bool,
    #[serde(rename = "service")]
    pub services: Vec<Service>,
    #[serde(rename = "timer")]
    pub timers: Vec<Timer>,
    #[serde(rename = "disk")]
    pub disks: Vec<Disk>,
    #[serde(rename = "sensor")]
    pub sensors: Vec<Sensor>,
    #[serde(rename = "port")]
    pub ports: Vec<Port>,
    pub lilin: Option<Lilin>,
    pub vpn: Option<Vpn>,
    pub cloudflared: Option<Cloudflared>,
    pub qbittorrent: Option<Qbit>,
    pub dns: Option<Dns>,
    pub theme: Theme,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub name: String,
    pub unit: String,
    /// "system" (default) or "user".
    #[serde(default = "system")]
    pub scope: String,
    /// Local URL checked every few seconds (any HTTP answer below 500 = up).
    pub probe: Option<String>,
    /// Public URL checked every 30 s through the internet (catches tunnel/DNS trouble).
    pub public: Option<String>,
    /// Restart only: stopping it from the dashboard is refused (it would cut you off).
    #[serde(default)]
    pub nostop: bool,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Timer {
    pub name: String,
    pub unit: String,
    #[serde(default = "system")]
    pub scope: String,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Disk {
    pub label: String,
    pub path: String,
    /// hwmon sensor label (from [[sensor]]) whose temperature belongs to this disk.
    pub temp: Option<String>,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Sensor {
    pub label: String,
    /// hwmon `name` (prefix match, e.g. "it8689" matches "it8689_80050607").
    pub hwmon: String,
    /// Input inside that hwmon, e.g. "temp1" or "fan1".
    pub input: String,
    /// Where the bar turns red (°C for temps, rpm for fans).
    pub max: Option<f64>,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Port {
    pub label: String,
    pub port: u16,
}

/// A secret given directly or read from a KEY=VALUE env file (so it never has to be copied).
#[derive(Deserialize, Clone, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Secret {
    pub value: Option<String>,
    pub env_file: Option<String>,
    pub key: Option<String>,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Lilin {
    pub url: String,
    #[serde(default)]
    pub token: Secret,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Vpn {
    /// JSON status written by a VPN watchdog (Lilin's tools/torrent-vpn format).
    pub status_file: String,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Cloudflared {
    /// Prometheus metrics URL of cloudflared (`--metrics`).
    pub metrics: String,
    /// Expected HA connections (normally 4).
    #[serde(default = "four")]
    pub connections: u32,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Qbit {
    pub url: String,
    #[serde(default)]
    pub user: Secret,
    #[serde(default)]
    pub password: Secret,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Dns {
    /// Resolver to time, "127.0.0.1:53".
    pub server: String,
    /// Name to look up.
    #[serde(default = "example_com")]
    pub name: String,
    pub label: Option<String>,
}

#[derive(Deserialize, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub text: String,
    pub subtext: String,
    pub muted: String,
    pub line: String,
    pub accent: String,
    pub accent2: String,
    pub deep: String,
    pub ok: String,
    pub warn: String,
    pub bad: String,
}

impl Default for Theme {
    fn default() -> Self {
        Theme {
            text: "#d3e2dc".into(),
            subtext: "#9db3aa".into(),
            muted: "#62786f".into(),
            line: "#22332e".into(),
            accent: "#3fe08c".into(),
            accent2: "#4fd6c8".into(),
            deep: "#17a35d".into(),
            ok: "#a3d977".into(),
            warn: "#f5a524".into(),
            bad: "#e5484d".into(),
        }
    }
}

fn system() -> String {
    "system".into()
}
fn four() -> u32 {
    4
}
fn example_com() -> String {
    "example.com".into()
}

pub fn expand(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return Path::new(&home).join(rest);
    }
    PathBuf::from(path)
}

pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| expand("~/.config"));
    base.join("dogma").join("config.toml")
}

pub fn load(path: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut cfg: Config = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if cfg.refresh_ms == 0 {
        cfg.refresh_ms = 1000;
    }
    cfg.refresh_ms = cfg.refresh_ms.clamp(200, 10_000);
    if cfg.gpu.is_empty() {
        cfg.gpu = "auto".into();
    }
    if cfg.title.is_empty() {
        cfg.title = hostname().to_uppercase();
    }
    for s in &cfg.services {
        if s.scope != "system" && s.scope != "user" {
            return Err(format!(
                "service {}: scope must be \"system\" or \"user\"",
                s.name
            ));
        }
    }
    Ok(cfg)
}

pub fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "server".into())
}

impl Secret {
    pub fn resolve(&self) -> Option<String> {
        if let Some(v) = &self.value {
            return Some(v.clone());
        }
        let file = self.env_file.as_ref()?;
        let key = self.key.as_ref()?;
        let text = std::fs::read_to_string(expand(file)).ok()?;
        env_value(&text, key)
    }
}

/// Reads KEY from dotenv text: last assignment wins, quotes stripped, ` # comment` dropped.
pub fn env_value(text: &str, key: &str) -> Option<String> {
    let mut found = None;
    for line in text.lines() {
        let line = line.trim_start();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if k.trim() != key {
            continue;
        }
        let v = v.trim();
        let v = if let Some(q) = v.chars().next().filter(|c| *c == '"' || *c == '\'') {
            let inner = &v[1..];
            inner.find(q).map(|end| &inner[..end]).unwrap_or(inner)
        } else {
            let cut = v.find(" #").or_else(|| v.find("\t#")).unwrap_or(v.len());
            v[..cut].trim()
        };
        found = Some(v.to_string());
    }
    found.filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_values() {
        let t = "A=1\n# A=2\nB=\"x y\" # c\nC=abc # note\nexport D='q'\nC=last\n";
        assert_eq!(env_value(t, "A").as_deref(), Some("1"));
        assert_eq!(env_value(t, "B").as_deref(), Some("x y"));
        assert_eq!(env_value(t, "C").as_deref(), Some("last"));
        assert_eq!(env_value(t, "D").as_deref(), Some("q"));
        assert_eq!(env_value(t, "E"), None);
    }

    #[test]
    fn example_config_parses() {
        let text = include_str!("../config.example.toml");
        let cfg: Config = toml::from_str(text).expect("example config");
        assert!(!cfg.services.is_empty());
    }
}
