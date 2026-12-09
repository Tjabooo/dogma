//! Slower samplers that spawn processes: systemd units + timers, GPU, docker, the journal,
//! plus connection counts from /proc/net/tcp.

use crate::config::Config;
use crate::state::{Gpu, JournalLine, State, TimerStat, UnitStat, push};
use std::collections::HashMap;
use std::fs;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn spawn(cfg: Config, state: Arc<Mutex<State>>) {
    {
        let (cfg, state) = (cfg.clone(), state.clone());
        std::thread::spawn(move || units_loop(cfg, state));
    }
    {
        let (cfg, state) = (cfg.clone(), state.clone());
        std::thread::spawn(move || gpu_loop(cfg, state));
    }
    std::thread::spawn(move || slow_loop(cfg, state));
}

fn run(cmd: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("{cmd}: {e}"))?;
    if !out.status.success() && out.stdout.is_empty() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{cmd}: {}", err.lines().next().unwrap_or("failed")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `systemctl show` for many units at once: one property map per unit, in order.
fn show(user: bool, units: &[&str], props: &str) -> Result<Vec<HashMap<String, String>>, String> {
    if units.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec!["show", "--timestamp=unix", "-p", props];
    if user {
        args.insert(0, "--user");
    }
    args.extend_from_slice(units);
    let text = run("systemctl", &args)?;
    let mut out = Vec::new();
    let mut cur = HashMap::new();
    for line in text.lines() {
        if line.is_empty() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            cur.insert(k.to_string(), v.to_string());
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    Ok(out)
}

fn ts(v: Option<&String>) -> Option<i64> {
    v?.strip_prefix('@')?.parse().ok().filter(|t: &i64| *t > 0)
}

/// "1d 1h 36min 27.53s" -> seconds.
fn span(v: &str) -> Option<f64> {
    let mut total = 0.0;
    let mut any = false;
    for part in v.split_whitespace() {
        let i = part.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
        let n: f64 = part[..i].parse().ok()?;
        let mult = match &part[i..] {
            "y" => 31_557_600.0,
            "month" => 2_629_800.0,
            "w" => 604_800.0,
            "d" => 86_400.0,
            "h" => 3_600.0,
            "min" => 60.0,
            "s" => 1.0,
            "ms" => 1e-3,
            "us" | "µs" => 1e-6,
            _ => return None,
        };
        total += n * mult;
        any = true;
    }
    any.then_some(total)
}

fn monotonic() -> f64 {
    let mut t: libc::timespec = unsafe { std::mem::zeroed() };
    // SAFETY: valid out pointer.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as f64 + t.tv_nsec as f64 / 1e9
}

fn units_loop(cfg: Config, state: Arc<Mutex<State>>) {
    let mut prev_cpu: HashMap<String, (u64, Instant)> = HashMap::new();
    loop {
        let started = Instant::now();
        let mut rows: Vec<UnitStat> = vec![UnitStat::default(); cfg.services.len()];
        let mut err = None;
        for user in [false, true] {
            let scope = if user { "user" } else { "system" };
            let idx: Vec<usize> = (0..cfg.services.len())
                .filter(|&i| cfg.services[i].scope == scope)
                .collect();
            let names: Vec<&str> = idx.iter().map(|&i| cfg.services[i].unit.as_str()).collect();
            match show(
                user,
                &names,
                "Id,LoadState,ActiveState,SubState,MainPID,NRestarts,ActiveEnterTimestamp,ControlGroup,CPUUsageNSec,TasksCurrent",
            ) {
                Ok(maps) => {
                    for (i, m) in idx.iter().zip(maps) {
                        let r = &mut rows[*i];
                        r.found = m.get("LoadState").is_some_and(|s| s != "not-found");
                        r.active = m.get("ActiveState").cloned().unwrap_or_default();
                        r.sub = m.get("SubState").cloned().unwrap_or_default();
                        r.pid = m.get("MainPID").and_then(|v| v.parse().ok()).unwrap_or(0);
                        r.restarts = m.get("NRestarts").and_then(|v| v.parse().ok()).unwrap_or(0);
                        r.since = ts(m.get("ActiveEnterTimestamp"));
                        r.tasks = m
                            .get("TasksCurrent")
                            .and_then(|v| v.parse().ok())
                            .filter(|v| *v < u64::MAX / 2);
                        if let Some(ns) = m
                            .get("CPUUsageNSec")
                            .and_then(|v| v.parse::<u64>().ok())
                            .filter(|v| *v < u64::MAX / 2)
                        {
                            let key = format!("{scope}/{}", cfg.services[*i].unit);
                            let now = Instant::now();
                            if let Some((pns, pat)) = prev_cpu.get(&key) {
                                let dt = now.duration_since(*pat).as_nanos() as f64;
                                if dt > 0.0 && ns >= *pns {
                                    r.cpu = Some((ns - pns) as f64 / dt * 100.0);
                                }
                            }
                            prev_cpu.insert(key, (ns, now));
                        }
                        if let Some(cg) = m.get("ControlGroup").filter(|c| !c.is_empty()) {
                            r.mem = cgroup_anon(cg);
                        }
                    }
                }
                Err(e) => err = Some(e),
            }
        }

        // timers + the result of the service each one starts
        let mut timers: Vec<TimerStat> = vec![TimerStat::default(); cfg.timers.len()];
        for user in [false, true] {
            let scope = if user { "user" } else { "system" };
            let idx: Vec<usize> = (0..cfg.timers.len())
                .filter(|&i| cfg.timers[i].scope == scope)
                .collect();
            let names: Vec<&str> = idx.iter().map(|&i| cfg.timers[i].unit.as_str()).collect();
            let Ok(maps) = show(
                user,
                &names,
                "Id,LoadState,NextElapseUSecRealtime,NextElapseUSecMonotonic,LastTriggerUSec,Unit",
            ) else {
                continue;
            };
            let svcs: Vec<String> = maps
                .iter()
                .map(|m| m.get("Unit").cloned().unwrap_or_default())
                .collect();
            let svc_refs: Vec<&str> = svcs
                .iter()
                .map(String::as_str)
                .filter(|s| !s.is_empty())
                .collect();
            let results = show(user, &svc_refs, "Id,Result,ActiveState").unwrap_or_default();
            for (i, m) in idx.iter().zip(&maps) {
                let t = &mut timers[*i];
                t.found = m.get("LoadState").is_some_and(|s| s != "not-found");
                t.next = ts(m.get("NextElapseUSecRealtime")).or_else(|| {
                    // OnUnitActiveSec= timers only have a monotonic deadline: a time span since boot
                    let at = span(m.get("NextElapseUSecMonotonic")?)?;
                    Some(crate::fmt::now() + (at - monotonic()).round() as i64)
                });
                t.last = ts(m.get("LastTriggerUSec"));
                let svc = m.get("Unit").cloned().unwrap_or_default();
                if let Some(r) = results.iter().find(|r| r.get("Id") == Some(&svc)) {
                    t.result = r.get("Result").cloned().unwrap_or_default();
                    t.running = r
                        .get("ActiveState")
                        .is_some_and(|s| s == "activating" || s == "active");
                }
            }
        }

        let ports: Vec<(String, u32)> = {
            let conns = established();
            cfg.ports
                .iter()
                .map(|p| {
                    let mut peers: Vec<&String> = conns
                        .iter()
                        .filter(|(lp, _)| *lp == p.port)
                        .map(|(_, r)| r)
                        .collect();
                    peers.sort();
                    peers.dedup();
                    (p.label.clone(), peers.len() as u32)
                })
                .collect()
        };

        {
            let mut st = state.lock().unwrap();
            // keep probe results (written by the probe thread)
            for (new, old) in rows.iter_mut().zip(st.units.iter()) {
                new.probe = old.probe.clone();
                new.public = old.public.clone();
            }
            st.units = rows;
            st.timers = timers;
            st.ports = ports;
            st.set_err("systemd", err);
        }
        std::thread::sleep(Duration::from_secs(2).saturating_sub(started.elapsed()));
    }
}

/// Anonymous memory of a cgroup (what the service really uses, without page cache).
fn cgroup_anon(cg: &str) -> Option<u64> {
    let text = fs::read_to_string(format!("/sys/fs/cgroup{cg}/memory.stat")).ok()?;
    let mut anon = None;
    let mut shmem = 0;
    for line in text.lines() {
        let mut it = line.split_whitespace();
        match (it.next(), it.next().and_then(|v| v.parse::<u64>().ok())) {
            (Some("anon"), Some(v)) => anon = Some(v),
            (Some("shmem"), Some(v)) => shmem = v,
            _ => {}
        }
    }
    anon.map(|a| a + shmem)
}

/// (local port, remote address) of established TCP connections, IPv4 + IPv6.
fn established() -> Vec<(u16, String)> {
    let mut out = Vec::new();
    for f in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(text) = fs::read_to_string(f) else {
            continue;
        };
        for line in text.lines().skip(1) {
            let p: Vec<&str> = line.split_whitespace().collect();
            if p.len() < 4 || p[3] != "01" {
                continue;
            }
            let lport = p[1]
                .rsplit(':')
                .next()
                .and_then(|h| u16::from_str_radix(h, 16).ok())
                .unwrap_or(0);
            let raddr = p[2]
                .rsplit_once(':')
                .map(|(a, _)| a.to_string())
                .unwrap_or_default();
            out.push((lport, raddr));
        }
    }
    out
}

fn gpu_loop(cfg: Config, state: Arc<Mutex<State>>) {
    let mode = cfg.gpu.as_str();
    if mode == "none" {
        return;
    }
    let nvidia = mode == "nvidia" || (mode == "auto" && which("nvidia-smi"));
    let amd = if !nvidia && (mode == "auto" || mode == "amd") {
        amd_card()
    } else {
        None
    };
    if !nvidia && amd.is_none() {
        return;
    }
    let mut hist = std::collections::VecDeque::new();
    loop {
        let started = Instant::now();
        let g = if nvidia {
            nvidia_sample()
        } else {
            amd.as_deref().map_or(Err("no amdgpu".into()), amd_sample)
        };
        let mut st = state.lock().unwrap();
        match g {
            Ok(mut g) => {
                push(&mut hist, g.util);
                g.util_hist = hist.clone();
                st.gpu = Some(g);
                st.set_err("gpu", None);
            }
            Err(e) => st.set_err("gpu", Some(e)),
        }
        drop(st);
        std::thread::sleep(Duration::from_secs(2).saturating_sub(started.elapsed()));
    }
}

fn which(cmd: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
        .unwrap_or(false)
}

fn nvidia_sample() -> Result<Gpu, String> {
    let text = run(
        "nvidia-smi",
        &[
            "--query-gpu=name,utilization.gpu,utilization.encoder,utilization.decoder,temperature.gpu,fan.speed,power.draw,power.limit,memory.used,memory.total,clocks.gr",
            "--format=csv,noheader,nounits",
        ],
    )?;
    let line = text.lines().next().ok_or("nvidia-smi: no GPU")?;
    let f: Vec<&str> = line.split(',').map(str::trim).collect();
    let n = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok());
    Ok(Gpu {
        name: f
            .first()
            .unwrap_or(&"GPU")
            .replace("NVIDIA GeForce ", "")
            .replace("NVIDIA ", ""),
        util: n(1).unwrap_or(0.0),
        enc: n(2),
        dec: n(3),
        temp: n(4),
        fan: n(5),
        power: n(6),
        power_limit: n(7),
        mem_used: (n(8).unwrap_or(0.0) * 1048576.0) as u64,
        mem_total: (n(9).unwrap_or(0.0) * 1048576.0) as u64,
        clock: n(10),
        ..Default::default()
    })
}

/// The amdgpu card with the most VRAM (an iGPU has little).
fn amd_card() -> Option<String> {
    let mut best: Option<(u64, String)> = None;
    for e in fs::read_dir("/sys/class/drm").ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let dev = e.path().join("device");
        let Some(total) = fs::read_to_string(dev.join("mem_info_vram_total"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
        else {
            continue;
        };
        if best.as_ref().is_none_or(|b| total > b.0) {
            best = Some((total, dev.to_string_lossy().into_owned()));
        }
    }
    best.map(|b| b.1)
}

fn amd_sample(dev: &str) -> Result<Gpu, String> {
    let rd = |f: &str| {
        fs::read_to_string(format!("{dev}/{f}"))
            .ok()
            .and_then(|s| s.trim().parse::<f64>().ok())
    };
    let mut g = Gpu {
        name: "AMD GPU".into(),
        util: rd("gpu_busy_percent").ok_or("amdgpu: gpu_busy_percent unreadable")?,
        mem_used: rd("mem_info_vram_used").unwrap_or(0.0) as u64,
        mem_total: rd("mem_info_vram_total").unwrap_or(0.0) as u64,
        ..Default::default()
    };
    if let Some(hw) = fs::read_dir(format!("{dev}/hwmon"))
        .ok()
        .and_then(|mut r| r.next())
        .and_then(|e| e.ok())
    {
        let p = hw.path();
        let rd = |f: &str| {
            fs::read_to_string(p.join(f))
                .ok()
                .and_then(|s| s.trim().parse::<f64>().ok())
        };
        g.temp = rd("temp1_input").map(|v| v / 1000.0);
        g.power = rd("power1_average")
            .or_else(|| rd("power1_input"))
            .map(|v| v / 1e6);
        g.power_limit = rd("power1_cap").map(|v| v / 1e6);
        g.clock = rd("freq1_input").map(|v| v / 1e6);
    }
    Ok(g)
}

fn slow_loop(cfg: Config, state: Arc<Mutex<State>>) {
    let has_docker = cfg.docker && which("docker");
    loop {
        let started = Instant::now();
        let docker = if has_docker {
            match run(
                "docker",
                &["ps", "-a", "--format", "{{.Names}}\t{{.Status}}"],
            ) {
                Ok(t) => Some(
                    t.lines()
                        .filter_map(|l| l.split_once('\t'))
                        .map(|(n, s)| (n.to_string(), s.to_string()))
                        .collect(),
                ),
                Err(_) => None,
            }
        } else {
            None
        };
        let mut journal = Vec::new();
        for user in [false, true] {
            let mut args = vec![
                "-p",
                "3",
                "--since",
                "-12h",
                "-n",
                "40",
                "-o",
                "json",
                "--no-pager",
                "-q",
            ];
            if user {
                args.insert(0, "--user");
            }
            if let Ok(text) = run("journalctl", &args) {
                for line in text.lines() {
                    if let Some(j) = journal_line(line) {
                        journal.push(j);
                    }
                }
            }
        }
        journal.sort_by_key(|j| j.at);
        journal.dedup_by(|a, b| a.at == b.at && a.msg == b.msg);
        let cut = journal.len().saturating_sub(40);
        journal.drain(..cut);
        {
            let mut st = state.lock().unwrap();
            st.docker = docker;
            st.journal = journal;
        }
        std::thread::sleep(Duration::from_secs(15).saturating_sub(started.elapsed()));
    }
}

fn journal_line(line: &str) -> Option<JournalLine> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let msg = s("MESSAGE")?;
    let at = s("__REALTIME_TIMESTAMP")?.parse::<i64>().ok()? / 1_000_000;
    let unit = s("_SYSTEMD_USER_UNIT")
        .or_else(|| s("_SYSTEMD_UNIT"))
        .or_else(|| s("SYSLOG_IDENTIFIER"))
        .unwrap_or_else(|| "kernel".into());
    let unit = unit.trim_end_matches(".service").to_string();
    let prio = s("PRIORITY").and_then(|p| p.parse().ok()).unwrap_or(3);
    Some(JournalLine {
        at,
        unit,
        msg: msg.replace(['\n', '\r', '\t'], " "),
        prio,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn spans() {
        assert_eq!(
            super::span("1d 1h 36min 27.5s"),
            Some(86400.0 + 3600.0 + 36.0 * 60.0 + 27.5)
        );
        assert_eq!(super::span(""), None);
        assert_eq!(super::span("5x"), None);
    }
}
