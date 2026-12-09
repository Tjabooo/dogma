//! Network samplers: Lilin's house API, the VPN watchdog file, cloudflared metrics, qBittorrent,
//! a DNS round trip and the per-service HTTP probes.

use crate::config::{Config, Qbit};
use crate::state::{
    DnsStat, LilinLoad, LilinStat, LilinSummary, Probe, QbitStat, State, Torrent, TunnelStat,
    VpnStatus, push,
};
use std::collections::BTreeMap;
use std::net::UdpSocket;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn agent(timeout: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout)))
        .http_status_as_error(false)
        .max_redirects(0)
        .user_agent("dogma")
        .build()
        .into()
}

pub fn spawn(cfg: Config, state: Arc<Mutex<State>>) {
    {
        let (cfg, state) = (cfg.clone(), state.clone());
        std::thread::spawn(move || api_loop(cfg, state));
    }
    {
        let (cfg, state) = (cfg.clone(), state.clone());
        std::thread::spawn(move || probe_loop(cfg, state, false));
    }
    std::thread::spawn(move || probe_loop(cfg, state, true));
}

fn get(a: &ureq::Agent, url: &str, headers: &[(&str, &str)]) -> Result<(u16, String), String> {
    let mut req = a.get(url);
    for (k, v) in headers.iter().filter(|(_, v)| !v.is_empty()) {
        req = req.header(*k, *v);
    }
    let mut resp = req.call().map_err(short_err)?;
    let code = resp.status().as_u16();
    let body = resp
        .body_mut()
        .with_config()
        .limit(8 << 20)
        .read_to_string()
        .map_err(short_err)?;
    Ok((code, body))
}

fn short_err(e: ureq::Error) -> String {
    let s = e.to_string();
    let s = s.rsplit(": ").next().unwrap_or(&s).to_string();
    s.chars().take(60).collect()
}

fn api_loop(cfg: Config, state: Arc<Mutex<State>>) {
    let a = agent(4);
    let lilin_token = cfg.lilin.as_ref().and_then(|l| l.token.resolve());
    let mut tick: u64 = 0;
    let mut tunnel_prev: Option<(f64, f64, Instant)> = None;
    let mut tunnel_hist = std::collections::VecDeque::new();
    let mut summary: Option<LilinSummary> = None;
    let mut qbit = cfg.qbittorrent.clone().map(QbitClient::new);
    loop {
        let started = Instant::now();

        // Lilin
        let mut lilin = None;
        let mut lilin_err = None;
        if let Some(l) = &cfg.lilin {
            let base = l.url.trim_end_matches('/');
            let headers: Vec<(&str, &str)> = lilin_token
                .as_deref()
                .map(|t| vec![("x-lilin-token", t)])
                .unwrap_or_default();
            let load = match get(&a, &format!("{base}/api/house/load"), &headers) {
                Ok((200, body)) => {
                    serde_json::from_str::<LilinLoad>(&body).map_err(|e| format!("load: {e}"))
                }
                Ok((403, _)) => Err("house API: not allowed (token?)".into()),
                Ok((code, _)) => Err(format!("house API: HTTP {code}")),
                Err(e) => Err(e),
            };
            if tick.is_multiple_of(5) {
                summary = match get(&a, &format!("{base}/api/house/summary"), &headers) {
                    Ok((200, body)) => serde_json::from_str(&body).ok(),
                    _ => None,
                };
            }
            match load {
                Ok(ld) => {
                    lilin = Some(LilinStat {
                        load: Some(ld),
                        summary: summary.clone(),
                    });
                }
                Err(e) => {
                    lilin = Some(LilinStat {
                        load: None,
                        summary: summary.clone(),
                    });
                    lilin_err = Some(e);
                }
            }
        }

        // VPN watchdog status
        let mut vpn = None;
        let mut vpn_err = None;
        if let Some(v) = &cfg.vpn {
            match std::fs::read_to_string(crate::config::expand(&v.status_file)) {
                Ok(t) => match serde_json::from_str::<VpnStatus>(&t) {
                    Ok(s) => vpn = Some(s),
                    Err(e) => vpn_err = Some(format!("vpn status: {e}")),
                },
                Err(e) => vpn_err = Some(format!("vpn status: {e}")),
            }
        }

        // cloudflared
        let mut tunnel = None;
        let mut tunnel_err = None;
        if let Some(c) = &cfg.cloudflared {
            match get(&a, &c.metrics, &[]) {
                Ok((200, body)) => {
                    let mut t = parse_cloudflared(&body);
                    t.expected = c.connections;
                    let now = Instant::now();
                    if let Some((preq, perr, pat)) = tunnel_prev {
                        let dt = now.duration_since(pat).as_secs_f64();
                        if dt > 0.0 {
                            t.req_rate = ((t.total - preq) / dt).max(0.0);
                            t.err_rate = ((t.errors - perr) / dt).max(0.0);
                        }
                    }
                    tunnel_prev = Some((t.total, t.errors, now));
                    push(&mut tunnel_hist, t.req_rate);
                    t.req_hist = tunnel_hist.clone();
                    tunnel = Some(t);
                }
                Ok((code, _)) => tunnel_err = Some(format!("cloudflared metrics: HTTP {code}")),
                Err(e) => tunnel_err = Some(format!("cloudflared metrics: {e}")),
            }
        }

        // qBittorrent
        let mut q = None;
        let mut q_err = None;
        if let Some(client) = &mut qbit
            && tick.is_multiple_of(2)
        {
            match client.sample(&a) {
                Ok(s) => q = Some(s),
                Err(e) => q_err = Some(e),
            }
        }

        // DNS
        let mut dns = None;
        if let Some(d) = &cfg.dns {
            let label = d.label.clone().unwrap_or_else(|| "dns".into());
            let r = dns_probe(&d.server, &d.name);
            let ms = r.as_ref().map(|m| *m).unwrap_or(0.0);
            dns = Some(DnsStat {
                label,
                ok: r.is_ok(),
                ms,
                err: r.err(),
            });
        }

        {
            let mut st = state.lock().unwrap();
            if cfg.lilin.is_some() {
                st.lilin = lilin;
                st.set_err("lilin", lilin_err);
            }
            if cfg.vpn.is_some() {
                st.vpn = vpn;
                st.set_err("vpn", vpn_err);
            }
            if cfg.cloudflared.is_some() {
                if tunnel.is_some() || tunnel_err.is_some() {
                    st.tunnel = tunnel;
                }
                st.set_err("tunnel", tunnel_err);
            }
            if qbit.is_some() && (q.is_some() || q_err.is_some()) {
                if q.is_some() || st.qbit.is_some() && q_err.is_some() {
                    st.qbit = q;
                }
                st.set_err("qbittorrent", q_err);
            }
            if dns.is_some() {
                st.dns = dns;
            }
        }
        tick += 1;
        std::thread::sleep(Duration::from_secs(2).saturating_sub(started.elapsed()));
    }
}

fn body_counter(body: &str, name: &str) -> f64 {
    body.lines()
        .filter(|l| l.starts_with(name) && l[name.len()..].starts_with([' ', '{']))
        .filter_map(|l| l.rsplit(' ').next()?.parse::<f64>().ok())
        .sum()
}

fn parse_cloudflared(body: &str) -> TunnelStat {
    let mut edges = Vec::new();
    for l in body
        .lines()
        .filter(|l| l.starts_with("cloudflared_tunnel_server_locations{"))
    {
        if l.ends_with(" 1")
            && let Some(loc) = l
                .split("edge_location=\"")
                .nth(1)
                .and_then(|r| r.split('"').next())
        {
            edges.push(loc.to_string());
        }
    }
    TunnelStat {
        connections: body_counter(body, "cloudflared_tunnel_ha_connections") as u32,
        edges,
        total: body_counter(body, "cloudflared_tunnel_total_requests"),
        errors: body_counter(body, "cloudflared_tunnel_request_errors"),
        concurrent: body_counter(body, "cloudflared_tunnel_concurrent_requests_per_tunnel"),
        ..Default::default()
    }
}

struct QbitClient {
    cfg: Qbit,
    sid: Option<String>,
    last_login: Option<Instant>,
    blocked_until: Option<Instant>,
    last_err: Option<String>,
}

impl QbitClient {
    fn new(cfg: Qbit) -> Self {
        QbitClient {
            cfg,
            sid: None,
            last_login: None,
            blocked_until: None,
            last_err: None,
        }
    }

    /// Logs in at most once a minute, and backs off for 10 minutes after a refusal: qBittorrent bans
    /// an address after repeated failed logins, which would lock out everything else on localhost too.
    fn login(&mut self, a: &ureq::Agent) -> Result<(), String> {
        if let Some(until) = self.blocked_until
            && Instant::now() < until
        {
            return Err(self
                .last_err
                .clone()
                .unwrap_or_else(|| "qBittorrent login paused".into()));
        }
        if self
            .last_login
            .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
        {
            return Err("qBittorrent: session refused, retrying in a minute".into());
        }
        self.last_login = Some(Instant::now());
        let user = self.cfg.user.resolve().unwrap_or_default();
        let pass = self.cfg.password.resolve().unwrap_or_default();
        let base = self.cfg.url.trim_end_matches('/');
        let mut resp = a
            .post(format!("{base}/api/v2/auth/login"))
            .header("Referer", base)
            .send_form([("username", user.as_str()), ("password", pass.as_str())])
            .map_err(short_err)?;
        let code = resp.status().as_u16();
        // newer versions name the cookie QBT_SID_<port>, older ones SID
        let cookie = resp
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|h| h.to_str().ok())
            .find_map(|c| c.split(';').next().map(str::to_string));
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        if code == 403
            || !(200..300).contains(&code)
            || text.trim().to_ascii_lowercase().starts_with("fails")
        {
            let e = if code == 403 {
                "qBittorrent: login banned (too many failures)".to_string()
            } else {
                "qBittorrent: wrong user/password".to_string()
            };
            self.blocked_until = Some(Instant::now() + Duration::from_secs(600));
            self.last_err = Some(e.clone());
            return Err(e);
        }
        // no cookie = localhost auth bypass is on: plain requests work
        self.sid = Some(cookie.unwrap_or_default());
        Ok(())
    }

    fn call(&mut self, a: &ureq::Agent, path: &str) -> Result<String, String> {
        let base = self.cfg.url.trim_end_matches('/').to_string();
        for attempt in 0..2 {
            let cookie = self.sid.clone().unwrap_or_default();
            let (code, body) = get(
                a,
                &format!("{base}{path}"),
                &[("Cookie", &cookie), ("Referer", &base)],
            )?;
            if code == 200 {
                return Ok(body);
            }
            if code == 403 && attempt == 0 {
                self.login(a)?;
                continue;
            }
            return Err(format!("qBittorrent: HTTP {code}"));
        }
        Err("qBittorrent: not allowed".into())
    }

    fn sample(&mut self, a: &ureq::Agent) -> Result<QbitStat, String> {
        let info: serde_json::Value = serde_json::from_str(&self.call(a, "/api/v2/transfer/info")?)
            .map_err(|e| e.to_string())?;
        let all: Vec<serde_json::Value> =
            serde_json::from_str(&self.call(a, "/api/v2/torrents/info")?)
                .map_err(|e| e.to_string())?;
        let f = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
        let mut counts = BTreeMap::new();
        let mut torrents = Vec::new();
        for t in &all {
            let state = t
                .get("state")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
            let bucket = match state.as_str() {
                "downloading" | "forcedDL" | "metaDL" | "forcedMetaDL" => "downloading",
                "stalledDL" => "stalled",
                "uploading" | "forcedUP" | "stalledUP" => "seeding",
                "pausedDL" | "stoppedDL" => "paused",
                "pausedUP" | "stoppedUP" => "done",
                "queuedDL" | "queuedUP" => "queued",
                "checkingDL" | "checkingUP" | "checkingResumeData" | "moving" => "checking",
                "error" | "missingFiles" => "error",
                _ => "other",
            };
            *counts.entry(bucket.to_string()).or_insert(0) += 1;
            let active = f(t, "dlspeed") > 0.0
                || f(t, "upspeed") > 0.0
                || matches!(bucket, "downloading" | "stalled" | "error" | "checking");
            if active {
                torrents.push(Torrent {
                    name: t
                        .get("name")
                        .and_then(|s| s.as_str())
                        .unwrap_or("?")
                        .to_string(),
                    progress: f(t, "progress"),
                    dl: f(t, "dlspeed"),
                    up: f(t, "upspeed"),
                    eta: f(t, "eta") as i64,
                    state,
                });
            }
        }
        torrents.sort_by(|a, b| (b.dl + b.up).total_cmp(&(a.dl + a.up)));
        Ok(QbitStat {
            dl: f(&info, "dl_info_speed"),
            up: f(&info, "up_info_speed"),
            dl_total: f(&info, "dl_info_data") as u64,
            up_total: f(&info, "up_info_data") as u64,
            status: info
                .get("connection_status")
                .and_then(|s| s.as_str())
                .unwrap_or("?")
                .to_string(),
            dht: f(&info, "dht_nodes") as u64,
            torrents,
            counts,
        })
    }
}

/// One A query over UDP; returns the round trip in ms.
fn dns_probe(server: &str, name: &str) -> Result<f64, String> {
    let sock = UdpSocket::bind(if server.starts_with('[') {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    })
    .map_err(|e| e.to_string())?;
    sock.set_read_timeout(Some(Duration::from_secs(2))).ok();
    let id: u16 = (Instant::now().elapsed().subsec_nanos() as u16) ^ (std::process::id() as u16);
    let mut q = Vec::with_capacity(64);
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.trim_end_matches('.').split('.') {
        q.push(label.len().min(63) as u8);
        q.extend_from_slice(&label.as_bytes()[..label.len().min(63)]);
    }
    q.extend_from_slice(&[0, 0, 1, 0, 1]);
    let t = Instant::now();
    sock.send_to(&q, server).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 512];
    let n = sock.recv(&mut buf).map_err(|_| "no answer".to_string())?;
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    if n < 12 || buf[0..2] != id.to_be_bytes() {
        return Err("bad answer".into());
    }
    match buf[3] & 0x0f {
        0 => Ok(ms),
        3 => Err("NXDOMAIN".into()),
        2 => Err("SERVFAIL".into()),
        r => Err(format!("rcode {r}")),
    }
}

/// Local probes every 5 s, public ones every 30 s (they go out through the internet and back).
fn probe_loop(cfg: Config, state: Arc<Mutex<State>>, public: bool) {
    let a = agent(if public { 8 } else { 3 });
    let every = Duration::from_secs(if public { 30 } else { 5 });
    loop {
        let started = Instant::now();
        let mut results: Vec<Option<Probe>> = Vec::new();
        for s in &cfg.services {
            let url = if public {
                s.public.as_ref()
            } else {
                s.probe.as_ref()
            };
            results.push(url.map(|u| probe(&a, u)));
        }
        {
            let mut st = state.lock().unwrap();
            if st.units.len() < cfg.services.len() {
                st.units.resize(cfg.services.len(), Default::default());
            }
            for (u, r) in st.units.iter_mut().zip(results) {
                if public {
                    u.public = r;
                } else {
                    u.probe = r;
                }
            }
        }
        std::thread::sleep(every.saturating_sub(started.elapsed()));
    }
}

fn probe(a: &ureq::Agent, url: &str) -> Probe {
    let t = Instant::now();
    match a.get(url).call() {
        Ok(resp) => {
            let code = resp.status().as_u16();
            // Cloudflare's own error pages (502/530 when the tunnel or origin is down) count as down.
            Probe {
                ok: code < 500,
                code,
                ms: t.elapsed().as_secs_f64() * 1000.0,
                err: None,
            }
        }
        Err(e) => Probe {
            ok: false,
            code: 0,
            ms: t.elapsed().as_secs_f64() * 1000.0,
            err: Some(short_err(e)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloudflared_metrics() {
        let body = "# HELP x\ncloudflared_tunnel_ha_connections 4\ncloudflared_tunnel_total_requests 113391\n\
cloudflared_tunnel_request_errors 2122\ncloudflared_tunnel_concurrent_requests_per_tunnel 4\n\
cloudflared_tunnel_server_locations{connection_id=\"0\",edge_location=\"arn02\"} 1\n\
cloudflared_tunnel_server_locations{connection_id=\"0\",edge_location=\"arn04\"} 0\n";
        let t = parse_cloudflared(body);
        assert_eq!(t.connections, 4);
        assert_eq!(t.total, 113391.0);
        assert_eq!(t.edges, vec!["arn02"]);
        assert_eq!(
            body_counter(body, "cloudflared_tunnel_request_errors"),
            2122.0
        );
    }
}
