//! Fast sampler: /proc and /sys only, no processes spawned. Runs every refresh tick.

use crate::config::{Config, expand};
use crate::state::{DiskStat, NetStat, Proc, SensorKind, SensorVal, State, push};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// (rx/s, tx/s, rx total, tx total) of one interface, None when it's gone.
type NetSample = (String, Option<(f64, f64, u64, u64)>);
/// label, kind, resolved input path, max, hwmon name, input name
type SensorSlot = (
    String,
    SensorKind,
    Option<PathBuf>,
    Option<f64>,
    String,
    String,
);

pub fn spawn(cfg: Config, state: Arc<Mutex<State>>) {
    std::thread::spawn(move || {
        let mut s = Sampler::new(&cfg);
        loop {
            let started = Instant::now();
            s.sample(&cfg, &state);
            let wait = Duration::from_millis(cfg.refresh_ms).saturating_sub(started.elapsed());
            std::thread::sleep(wait);
        }
    });
}

struct Sampler {
    at: Option<Instant>,
    cpu: Vec<(u64, u64)>,
    net: HashMap<String, (u64, u64)>,
    disk: HashMap<String, (u64, u64, u64)>,
    procs: HashMap<u32, u64>,
    sensors: Vec<SensorSlot>,
    sensor_scan: u32,
    clk: f64,
    page: u64,
    default_iface: Option<String>,
    iface_scan: u32,
}

impl Sampler {
    fn new(cfg: &Config) -> Self {
        // SAFETY: sysconf has no preconditions.
        let clk = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
        let sensors = cfg
            .sensors
            .iter()
            .map(|s| {
                let kind = if s.input.starts_with("fan") {
                    SensorKind::Fan
                } else {
                    SensorKind::Temp
                };
                (
                    s.label.clone(),
                    kind,
                    None,
                    s.max,
                    s.hwmon.clone(),
                    s.input.clone(),
                )
            })
            .collect();
        Sampler {
            at: None,
            cpu: Vec::new(),
            net: HashMap::new(),
            disk: HashMap::new(),
            procs: HashMap::new(),
            sensors,
            sensor_scan: 0,
            clk,
            page,
            default_iface: None,
            iface_scan: 0,
        }
    }

    fn sample(&mut self, cfg: &Config, state: &Arc<Mutex<State>>) {
        let now = Instant::now();
        let dt = self
            .at
            .map(|a| now.duration_since(a).as_secs_f64())
            .unwrap_or(0.0);
        self.at = Some(now);

        // CPU
        let stat = fs::read_to_string("/proc/stat").unwrap_or_default();
        let mut cur = Vec::new();
        for line in stat.lines().filter(|l| l.starts_with("cpu")) {
            let v: Vec<u64> = line
                .split_whitespace()
                .skip(1)
                .take(8)
                .filter_map(|x| x.parse().ok())
                .collect();
            if v.len() < 5 {
                continue;
            }
            let total: u64 = v.iter().sum();
            let idle = v[3] + v[4];
            cur.push((total, idle));
        }
        let usage: Vec<f64> = cur
            .iter()
            .enumerate()
            .map(|(i, &(t, idle))| match self.cpu.get(i) {
                Some(&(pt, pi)) if t > pt => {
                    (1.0 - (idle.saturating_sub(pi)) as f64 / (t - pt) as f64) * 100.0
                }
                _ => 0.0,
            })
            .collect();
        self.cpu = cur;

        // memory
        let mut mem: HashMap<&str, u64> = HashMap::new();
        let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
        for line in meminfo.lines() {
            if let Some((k, v)) = line.split_once(':') {
                let kb = v
                    .split_whitespace()
                    .next()
                    .and_then(|x| x.parse::<u64>().ok())
                    .unwrap_or(0);
                mem.insert(k, kb * 1024);
            }
        }
        let load = fs::read_to_string("/proc/loadavg").unwrap_or_default();
        let lv: Vec<f64> = load
            .split_whitespace()
            .take(3)
            .filter_map(|x| x.parse().ok())
            .collect();
        let uptime = fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| s.split_whitespace().next().and_then(|x| x.parse().ok()))
            .unwrap_or(0.0);

        // network
        if self.iface_scan == 0 {
            self.default_iface = default_route_iface();
        }
        self.iface_scan = (self.iface_scan + 1) % 30;
        let mut want: Vec<String> = cfg.net_interfaces.clone();
        if want.is_empty()
            && let Some(i) = &self.default_iface
        {
            want.push(i.clone());
        }
        let netdev = fs::read_to_string("/proc/net/dev").unwrap_or_default();
        let mut counters: HashMap<String, (u64, u64)> = HashMap::new();
        for line in netdev.lines().skip(2) {
            if let Some((name, rest)) = line.split_once(':') {
                let v: Vec<u64> = rest
                    .split_whitespace()
                    .filter_map(|x| x.parse().ok())
                    .collect();
                if v.len() >= 9 {
                    counters.insert(name.trim().to_string(), (v[0], v[8]));
                }
            }
        }
        let rate =
            |name: &str, prev: &HashMap<String, (u64, u64)>| -> Option<(f64, f64, u64, u64)> {
                let &(rx, tx) = counters.get(name)?;
                let (r, t) = match prev.get(name) {
                    Some(&(prx, ptx)) if dt > 0.0 => (
                        rx.saturating_sub(prx) as f64 / dt,
                        tx.saturating_sub(ptx) as f64 / dt,
                    ),
                    _ => (0.0, 0.0),
                };
                Some((r, t, rx, tx))
            };
        let net_now: Vec<NetSample> = want
            .iter()
            .map(|n| (n.clone(), rate(n, &self.net)))
            .collect();
        let tun_now: Vec<NetSample> = cfg
            .tunnels
            .iter()
            .map(|n| (n.clone(), rate(n, &self.net)))
            .collect();
        self.net = counters;

        // disks
        let mounts = mount_sources();
        let diskstats = fs::read_to_string("/proc/diskstats").unwrap_or_default();
        let mut dcount: HashMap<String, (u64, u64, u64)> = HashMap::new();
        for line in diskstats.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() >= 13 {
                let p = |i: usize| f[i].parse::<u64>().unwrap_or(0);
                dcount.insert(f[2].to_string(), (p(5) * 512, p(9) * 512, p(12)));
            }
        }
        let mut disks = Vec::new();
        for d in &cfg.disks {
            let path = expand(&d.path);
            let mut st = DiskStat {
                label: d.label.clone(),
                path: d.path.clone(),
                ..Default::default()
            };
            if let Some((total, avail)) = statvfs(&path) {
                st.total = total;
                st.avail = avail;
            }
            let src = mounts.get(path.to_string_lossy().as_ref()).cloned();
            st.mounted = src.is_some();
            if let Some(dev) = src.and_then(|s| s.strip_prefix("/dev/").map(str::to_string)) {
                if let (Some(c), Some(p)) = (dcount.get(&dev), self.disk.get(&dev))
                    && dt > 0.0
                {
                    st.read = c.0.saturating_sub(p.0) as f64 / dt;
                    st.write = c.1.saturating_sub(p.1) as f64 / dt;
                    st.busy = (c.2.saturating_sub(p.2) as f64 / (dt * 1000.0) * 100.0).min(100.0);
                }
                st.device = dev;
            }
            disks.push(st);
        }
        self.disk = dcount;

        // sensors (hwmon paths resolved now and then: hwmonN numbering can change after a module reload)
        if self.sensor_scan == 0
            || self.sensors.iter().any(|s| s.2.is_none()) && self.sensor_scan.is_multiple_of(10)
        {
            let hw = hwmons();
            for s in &mut self.sensors {
                s.2 = hw
                    .iter()
                    .find(|(name, _)| name.starts_with(&s.4))
                    .map(|(_, dir)| dir.join(format!("{}_input", s.5)));
            }
        }
        self.sensor_scan = self.sensor_scan.wrapping_add(1);
        let sensors: Vec<SensorVal> = self
            .sensors
            .iter()
            .map(|(label, kind, path, max, _, _)| {
                let raw = path
                    .as_ref()
                    .and_then(|p| fs::read_to_string(p).ok())
                    .and_then(|s| s.trim().parse::<f64>().ok());
                let value = raw.map(|v| {
                    if *kind == SensorKind::Temp {
                        v / 1000.0
                    } else {
                        v
                    }
                });
                SensorVal {
                    label: label.clone(),
                    kind: *kind,
                    value,
                    max: *max,
                }
            })
            .collect();
        for d in &mut disks {
            if let Some(cfgd) = cfg.disks.iter().find(|c| c.label == d.label)
                && let Some(t) = &cfgd.temp
            {
                d.temp = sensors.iter().find(|s| &s.label == t).and_then(|s| s.value);
            }
        }

        // processes
        let mut procs = Vec::new();
        let mut seen = HashMap::new();
        let mut tasks = 0;
        if let Ok(rd) = fs::read_dir("/proc") {
            for e in rd.flatten() {
                let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                    continue;
                };
                tasks += 1;
                let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
                    continue;
                };
                let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else {
                    continue;
                };
                let name = stat[open + 1..close].to_string();
                let rest: Vec<&str> = stat[close + 2..].split_whitespace().collect();
                if rest.len() < 22 {
                    continue;
                }
                let ticks =
                    rest[11].parse::<u64>().unwrap_or(0) + rest[12].parse::<u64>().unwrap_or(0);
                let rss = rest[21].parse::<u64>().unwrap_or(0) * self.page;
                seen.insert(pid, ticks);
                let cpu = match (self.procs.get(&pid), dt > 0.0) {
                    (Some(&p), true) => ticks.saturating_sub(p) as f64 / self.clk / dt * 100.0,
                    _ => 0.0,
                };
                procs.push(Proc {
                    pid,
                    name,
                    unit: String::new(),
                    cpu,
                    rss,
                });
            }
        }
        self.procs = seen;
        procs.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.rss.cmp(&a.rss)));
        procs.truncate(24);
        for p in &mut procs {
            p.unit = proc_unit(p.pid);
            if (p.name.starts_with("node") || p.name == "python" || p.name.starts_with("python3"))
                && let Some(script) = proc_script(p.pid)
            {
                p.name = format!("{} {}", p.name.trim_end_matches("-MainThread"), script);
            }
        }

        let mut st = state.lock().unwrap();
        let s = &mut st.sys;
        s.cpu = usage.first().copied().unwrap_or(0.0);
        push(&mut s.cpu_hist, s.cpu);
        s.cores = usage.get(1..).map(|x| x.to_vec()).unwrap_or_default();
        s.mem_total = mem.get("MemTotal").copied().unwrap_or(0);
        s.mem_avail = mem.get("MemAvailable").copied().unwrap_or(0);
        s.mem_cached =
            mem.get("Cached").copied().unwrap_or(0) + mem.get("Buffers").copied().unwrap_or(0);
        s.swap_total = mem.get("SwapTotal").copied().unwrap_or(0);
        s.swap_free = mem.get("SwapFree").copied().unwrap_or(0);
        if s.mem_total > 0 {
            let used =
                (s.mem_total - s.mem_avail.min(s.mem_total)) as f64 / s.mem_total as f64 * 100.0;
            push(&mut s.mem_hist, used);
        }
        if lv.len() == 3 {
            s.load = [lv[0], lv[1], lv[2]];
        }
        s.uptime = uptime;
        s.tasks = tasks;
        update_nets(&mut s.nets, net_now);
        update_nets(&mut s.tunnels, tun_now);
        s.disks = disks;
        s.sensors = sensors;
        s.procs = procs;
        if s.cpu_model.is_empty() {
            s.cpu_model = cpu_model();
        }
    }
}

fn update_nets(list: &mut Vec<NetStat>, now: Vec<NetSample>) {
    if list.len() != now.len() || list.iter().zip(&now).any(|(a, b)| a.name != b.0) {
        *list = now
            .iter()
            .map(|(n, _)| NetStat {
                name: n.clone(),
                ..Default::default()
            })
            .collect();
    }
    for (n, (_, v)) in list.iter_mut().zip(now) {
        match v {
            Some((rx, tx, rt, tt)) => {
                n.up = true;
                n.rx = rx;
                n.tx = tx;
                n.rx_total = rt;
                n.tx_total = tt;
                n.rx_peak = n.rx_peak.max(rx);
                n.tx_peak = n.tx_peak.max(tx);
                push(&mut n.rx_hist, rx);
                push(&mut n.tx_hist, tx);
            }
            None => {
                n.up = false;
                n.rx = 0.0;
                n.tx = 0.0;
            }
        }
    }
}

fn default_route_iface() -> Option<String> {
    let text = fs::read_to_string("/proc/net/route").ok()?;
    let mut best: Option<(u32, String)> = None;
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() > 7 && f[1] == "00000000" && f[7] == "00000000" {
            let metric = f[6].parse().unwrap_or(u32::MAX);
            if best.as_ref().is_none_or(|b| metric < b.0) {
                best = Some((metric, f[0].to_string()));
            }
        }
    }
    best.map(|b| b.1)
}

/// mount point -> source device
fn mount_sources() -> HashMap<String, String> {
    let mut out = HashMap::new();
    let text = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    for line in text.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let mp = left
            .split_whitespace()
            .nth(4)
            .unwrap_or("")
            .replace("\\040", " ");
        let src = right.split_whitespace().nth(1).unwrap_or("").to_string();
        out.insert(mp, src);
    }
    out
}

fn statvfs(path: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut v: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c is a valid NUL-terminated path, v is a valid out pointer.
    if unsafe { libc::statvfs(c.as_ptr(), &mut v) } != 0 {
        return None;
    }
    let frs = v.f_frsize as u64;
    Some((v.f_blocks as u64 * frs, v.f_bavail as u64 * frs))
}

fn hwmons() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir("/sys/class/hwmon") {
        for e in rd.flatten() {
            let dir = e.path();
            if let Ok(name) = fs::read_to_string(dir.join("name")) {
                out.push((name.trim().to_string(), dir));
            }
        }
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

/// The systemd unit a process runs in ("lilin.service", "docker"), from its cgroup path.
fn proc_unit(pid: u32) -> String {
    let text = fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default();
    let path = text
        .lines()
        .find_map(|l| l.strip_prefix("0::"))
        .unwrap_or("");
    let mut unit = "";
    for part in path.split('/') {
        if part.ends_with(".service") || part.ends_with(".scope") {
            unit = part;
        }
    }
    if unit.starts_with("docker-") {
        return "docker".into();
    }
    if unit.starts_with("session-") || unit == "init.scope" || unit.starts_with("user@") {
        return String::new();
    }
    unit.trim_end_matches(".service").to_string()
}

/// For interpreters: the script or package dir that's running, e.g. "server.js" -> its folder name.
fn proc_script(pid: u32) -> Option<String> {
    let raw = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let args: Vec<String> = raw
        .split(|b| *b == 0)
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    let script = args.iter().skip(1).find(|a| !a.starts_with('-'))?;
    let base = script.rsplit('/').next().unwrap_or(script);
    if matches!(
        base,
        "server.js" | "index.js" | "main.py" | "app.py" | "start" | "__main__.py"
    ) || base.is_empty()
    {
        let cwd = fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
        return cwd.file_name().map(|n| n.to_string_lossy().into_owned());
    }
    Some(base.chars().take(24).collect())
}

fn cpu_model() -> String {
    let text = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    text.lines()
        .find_map(|l| {
            l.strip_prefix("model name")
                .and_then(|r| r.split_once(':'))
                .map(|(_, v)| v.trim().to_string())
        })
        .map(|m| {
            m.replace("(R)", "")
                .replace("(TM)", "")
                .replace(" CPU", "")
                .replace("  ", " ")
        })
        .unwrap_or_default()
}
