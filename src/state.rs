//! What the collectors know right now. Shared between the sampler threads and the UI.

use serde::Deserialize;
use std::collections::{BTreeMap, VecDeque};

pub const HISTORY: usize = 600;

pub fn push(hist: &mut VecDeque<f64>, v: f64) {
    if hist.len() == HISTORY {
        hist.pop_front();
    }
    hist.push_back(v);
}

#[derive(Default)]
pub struct State {
    pub sys: Sys,
    pub gpu: Option<Gpu>,
    pub units: Vec<UnitStat>,
    pub timers: Vec<TimerStat>,
    pub ports: Vec<(String, u32)>,
    pub docker: Option<Vec<(String, String)>>,
    pub journal: Vec<JournalLine>,
    pub lilin: Option<LilinStat>,
    pub vpn: Option<VpnStatus>,
    pub tunnel: Option<TunnelStat>,
    pub qbit: Option<QbitStat>,
    pub dns: Option<DnsStat>,
    /// Collector name -> last error (cleared on success).
    pub errors: BTreeMap<&'static str, String>,
}

impl State {
    pub fn set_err(&mut self, who: &'static str, err: Option<String>) {
        match err {
            Some(e) => {
                self.errors.insert(who, e);
            }
            None => {
                self.errors.remove(who);
            }
        }
    }
}

#[derive(Default)]
pub struct Sys {
    pub cpu: f64,
    pub cpu_hist: VecDeque<f64>,
    pub cores: Vec<f64>,
    pub mem_total: u64,
    pub mem_avail: u64,
    pub mem_cached: u64,
    pub swap_total: u64,
    pub swap_free: u64,
    pub mem_hist: VecDeque<f64>,
    pub load: [f64; 3],
    pub uptime: f64,
    pub tasks: usize,
    pub nets: Vec<NetStat>,
    pub tunnels: Vec<NetStat>,
    pub disks: Vec<DiskStat>,
    pub sensors: Vec<SensorVal>,
    pub procs: Vec<Proc>,
    pub cpu_model: String,
}

#[derive(Default, Clone)]
pub struct NetStat {
    pub name: String,
    pub up: bool,
    pub rx: f64,
    pub tx: f64,
    pub rx_hist: VecDeque<f64>,
    pub tx_hist: VecDeque<f64>,
    pub rx_total: u64,
    pub tx_total: u64,
    pub rx_peak: f64,
    pub tx_peak: f64,
}

#[derive(Default, Clone)]
pub struct DiskStat {
    pub label: String,
    pub path: String,
    pub device: String,
    pub total: u64,
    pub avail: u64,
    pub read: f64,
    pub write: f64,
    pub busy: f64,
    pub temp: Option<f64>,
    pub mounted: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SensorKind {
    Temp,
    Fan,
}

#[derive(Clone)]
pub struct SensorVal {
    pub label: String,
    pub kind: SensorKind,
    pub value: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Clone)]
pub struct Proc {
    pub pid: u32,
    pub name: String,
    pub unit: String,
    pub cpu: f64,
    pub rss: u64,
}

#[derive(Default, Clone)]
pub struct Gpu {
    pub name: String,
    pub util: f64,
    pub util_hist: VecDeque<f64>,
    pub enc: Option<f64>,
    pub dec: Option<f64>,
    pub temp: Option<f64>,
    pub fan: Option<f64>,
    pub power: Option<f64>,
    pub power_limit: Option<f64>,
    pub mem_used: u64,
    pub mem_total: u64,
    pub clock: Option<f64>,
}

#[derive(Default, Clone)]
pub struct UnitStat {
    pub found: bool,
    pub active: String,
    pub sub: String,
    pub since: Option<i64>,
    pub pid: u32,
    pub restarts: u32,
    pub cpu: Option<f64>,
    pub mem: Option<u64>,
    pub tasks: Option<u64>,
    pub probe: Option<Probe>,
    pub public: Option<Probe>,
}

#[derive(Clone)]
pub struct Probe {
    pub ok: bool,
    pub code: u16,
    pub ms: f64,
    pub err: Option<String>,
}

#[derive(Default, Clone)]
pub struct TimerStat {
    pub found: bool,
    pub last: Option<i64>,
    pub next: Option<i64>,
    /// Result of the service the timer starts ("success", "exit-code", ...).
    pub result: String,
    pub running: bool,
}

#[derive(Clone)]
pub struct JournalLine {
    pub at: i64,
    pub unit: String,
    pub msg: String,
    pub prio: u8,
}

#[derive(Default, Clone)]
pub struct LilinStat {
    pub load: Option<LilinLoad>,
    pub summary: Option<LilinSummary>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct LilinLoad {
    pub cpu: Option<f64>,
    pub lilin_cpu: Option<f64>,
    pub limits: LilinLimits,
    pub gpu: Option<LilinGpu>,
    pub net: Option<LilinNet>,
    pub internet: LilinShare,
    pub lan: LilinShare,
    pub streams: Vec<LilinStream>,
    pub jobs: Vec<LilinJob>,
    pub recent: Vec<LilinRecent>,
    pub warnings: Vec<String>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct LilinLimits {
    pub upload_mbps: Option<f64>,
    pub nvenc_sessions: Option<f64>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct LilinGpu {
    pub sessions: Option<f64>,
    pub fps: Option<f64>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct LilinNet {
    pub up: f64,
    pub down: f64,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct LilinShare {
    pub streams: f64,
    pub torrents: f64,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct LilinStream {
    pub who: String,
    pub device: String,
    #[serde(rename = "where")]
    pub place: String,
    pub label: String,
    pub since: Option<f64>,
    pub rate: f64,
    pub avg: f64,
    pub needs: Option<f64>,
    pub waiting: bool,
    pub behind: bool,
    pub sent: f64,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct LilinJob {
    pub kind: String,
    pub label: String,
    pub encoder: Option<String>,
    pub started: Option<f64>,
    pub cpu: Option<f64>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct LilinRecent {
    #[serde(rename = "type")]
    pub kind_of: String,
    pub kind: Option<String>,
    pub who: Option<String>,
    pub label: String,
    pub end: Option<f64>,
    pub sent: Option<f64>,
    pub ok: Option<bool>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct LilinSummary {
    pub ok: bool,
    pub issues: Vec<String>,
    pub machines: Vec<String>,
    pub away: Vec<String>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct VpnStatus {
    pub at: Option<String>,
    pub name: Option<String>,
    pub address: Option<String>,
    pub handshake_age_s: Option<f64>,
    pub server: Option<String>,
    pub tunnel: Option<String>,
    pub server_load: Option<VpnLoad>,
    pub qbit: Option<VpnQbit>,
    pub exit: Option<VpnExit>,
    pub problems: Vec<serde_json::Value>,
    pub leaks: Vec<serde_json::Value>,
    pub ok: bool,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct VpnLoad {
    pub server: Option<String>,
    pub load_pct: Option<f64>,
    pub free_mbit: Option<f64>,
    pub best: Option<String>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default, rename_all = "camelCase")]
pub struct VpnQbit {
    pub reachable: bool,
    pub connection: Option<String>,
    pub dl_speed: f64,
    pub up_speed: f64,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct VpnExit {
    pub ok: bool,
    pub ip: Option<String>,
    pub country: Option<String>,
}

#[derive(Default, Clone)]
pub struct TunnelStat {
    pub connections: u32,
    pub expected: u32,
    pub edges: Vec<String>,
    pub req_rate: f64,
    pub err_rate: f64,
    pub concurrent: f64,
    pub total: f64,
    pub errors: f64,
    pub req_hist: VecDeque<f64>,
}

#[derive(Default, Clone)]
pub struct QbitStat {
    pub dl: f64,
    pub up: f64,
    pub dl_total: u64,
    pub up_total: u64,
    pub status: String,
    pub dht: u64,
    pub torrents: Vec<Torrent>,
    pub counts: BTreeMap<String, u32>,
}

#[derive(Default, Clone)]
pub struct Torrent {
    pub name: String,
    pub progress: f64,
    pub dl: f64,
    pub up: f64,
    pub eta: i64,
    pub state: String,
}

#[derive(Clone)]
pub struct DnsStat {
    pub label: String,
    pub ok: bool,
    pub ms: f64,
    pub err: Option<String>,
}
