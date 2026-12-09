//! dogma: a btop-style dashboard for a self-hosted home server.

mod config;
mod fmt;
mod remote;
mod state;
mod sys;
mod ui;
mod units;

use config::Config;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use state::State;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use ui::{Pending, Ui};

const USAGE: &str = "dogma: terminal dashboard for a home server

usage: dogma [--config FILE] [--once] [--snapshot WxH] [--wait SECS] [--example]

  --config FILE   config file (default: $XDG_CONFIG_HOME/dogma/config.toml)
  --once          sample for a few seconds, print a plain-text report and exit
  --snapshot WxH  render one frame of the dashboard as ANSI text (e.g. 200x55) and exit
  --wait SECS     how long --once / --snapshot sample first (default 5; longer fills the graphs)
  --example       print an example config
  --version       print the version";

fn main() {
    let mut args = std::env::args().skip(1);
    let mut path = config::default_path();
    let mut once = false;
    let mut snapshot: Option<(u16, u16)> = None;
    let mut wait = 5.0f64;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" | "-c" => match args.next() {
                Some(p) => path = config::expand(&p),
                None => die("--config needs a file"),
            },
            "--once" => once = true,
            "--wait" => {
                wait = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| die("--wait needs seconds"));
            }
            "--snapshot" => {
                let size = args.next().unwrap_or_default();
                let parsed = size
                    .split_once('x')
                    .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
                snapshot = Some(
                    parsed.unwrap_or_else(|| die("--snapshot needs WIDTHxHEIGHT, e.g. 200x55")),
                );
            }
            "--example" => {
                print!("{}", include_str!("../config.example.toml"));
                return;
            }
            "--version" | "-V" => {
                println!("dogma {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return;
            }
            other => die(&format!("unknown argument {other}\n\n{USAGE}")),
        }
    }
    let cfg = if path.exists() {
        config::load(&path).unwrap_or_else(|e| die(&e))
    } else {
        eprintln!(
            "dogma: no config at {} (showing the machine only; `dogma --example` prints one)",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(800));
        let mut c: Config = toml::from_str("").unwrap_or_default();
        c.refresh_ms = 1000;
        c.gpu = "auto".into();
        c.title = config::hostname().to_uppercase();
        c
    };

    let state = Arc::new(Mutex::new(State::default()));
    state
        .lock()
        .unwrap()
        .units
        .resize(cfg.services.len(), Default::default());
    sys::spawn(cfg.clone(), state.clone());
    units::spawn(cfg.clone(), state.clone());
    remote::spawn(cfg.clone(), state.clone());

    if let Some((w, h)) = snapshot {
        std::thread::sleep(Duration::from_secs_f64(wait.max(1.5)));
        print!("{}", render_snapshot(&state.lock().unwrap(), &cfg, w, h));
        return;
    }
    if once {
        std::thread::sleep(Duration::from_secs_f64(wait.max(1.5)));
        print!("{}", report(&state.lock().unwrap(), &cfg));
        return;
    }
    if let Err(e) = run_tui(&cfg, &state) {
        die(&e.to_string());
    }
}

/// One frame drawn off-screen, emitted as 24-bit ANSI.
fn render_snapshot(st: &State, cfg: &Config, w: u16, h: u16) -> String {
    use ratatui::style::{Color, Modifier};
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).expect("test backend");
    let mut ui = Ui::new(cfg);
    let _ = term.draw(|f| ui::draw(f, st, cfg, &mut ui));
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..h {
        let mut last: Option<(Color, Color, bool)> = None;
        for x in 0..w {
            let c = &buf[(x, y)];
            let key = (c.fg, c.bg, c.modifier.contains(Modifier::BOLD));
            if last != Some(key) {
                out.push_str("\x1b[0m");
                if key.2 {
                    out.push_str("\x1b[1m");
                }
                if let Color::Rgb(r, g, b) = c.fg {
                    out.push_str(&format!("\x1b[38;2;{r};{g};{b}m"));
                }
                if let Color::Rgb(r, g, b) = c.bg {
                    out.push_str(&format!("\x1b[48;2;{r};{g};{b}m"));
                }
                last = Some(key);
            }
            out.push_str(c.symbol());
        }
        out.push_str("\x1b[0m\n");
    }
    out
}

fn die(msg: &str) -> ! {
    eprintln!("dogma: {msg}");
    std::process::exit(2);
}

fn run_tui(cfg: &Config, state: &Arc<Mutex<State>>) -> std::io::Result<()> {
    let mut term = ratatui::init();
    let mut ui = Ui::new(cfg);
    let tick = Duration::from_millis(cfg.refresh_ms.min(1000));
    let mut last = Instant::now() - tick;
    let result = loop {
        if last.elapsed() >= tick {
            let st = state.lock().unwrap();
            if let Err(e) = term.draw(|f| ui::draw(f, &st, cfg, &mut ui)) {
                break Err(e);
            }
            drop(st);
            last = Instant::now();
        }
        let wait = tick
            .saturating_sub(last.elapsed())
            .max(Duration::from_millis(10));
        if !event::poll(wait)? {
            continue;
        }
        let ev = event::read()?;
        let Event::Key(k) = ev else {
            if let Event::Resize(..) = ev {
                last = Instant::now() - tick;
            }
            continue;
        };
        if k.kind != KeyEventKind::Press {
            continue;
        }
        last = Instant::now() - tick; // redraw right away
        if let Some(p) = ui.pending.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                match p {
                    Pending::Restart(i) => act(cfg, &mut ui, i, "restart"),
                    Pending::Stop(i) => act(cfg, &mut ui, i, "stop"),
                }
            } else {
                ui.say("cancelled", false);
            }
            continue;
        }
        if ui.help {
            ui.help = false;
            continue;
        }
        let n = cfg.services.len();
        let sel = ui.table.selected().unwrap_or(0);
        match (k.code, k.modifiers) {
            (KeyCode::Char('q') | KeyCode::Esc, _)
            | (KeyCode::Char('c'), KeyModifiers::CONTROL) => break Ok(()),
            (KeyCode::Down | KeyCode::Char('j'), _) if n > 0 => {
                ui.table.select(Some((sel + 1) % n))
            }
            (KeyCode::Up | KeyCode::Char('k'), _) if n > 0 => {
                ui.table.select(Some((sel + n - 1) % n))
            }
            (KeyCode::Char('g') | KeyCode::Home, _) if n > 0 => ui.table.select(Some(0)),
            (KeyCode::Char('G') | KeyCode::End, _) if n > 0 => ui.table.select(Some(n - 1)),
            (KeyCode::Char('?'), _) => ui.help = true,
            (KeyCode::Char('r'), _) if n > 0 => ui.pending = Some(Pending::Restart(sel)),
            (KeyCode::Char('s'), _) if n > 0 => {
                let active = state
                    .lock()
                    .unwrap()
                    .units
                    .get(sel)
                    .is_some_and(|u| u.active == "active");
                if !active {
                    act(cfg, &mut ui, sel, "start");
                } else if cfg.services[sel].nostop {
                    ui.say(
                        format!("{} is restart-only (nostop)", cfg.services[sel].name),
                        true,
                    );
                } else {
                    ui.pending = Some(Pending::Stop(sel));
                }
            }
            (KeyCode::Enter | KeyCode::Char('l'), _) if n > 0 => {
                ratatui::restore();
                let svc = &cfg.services[sel];
                let mut c = Command::new("journalctl");
                if svc.scope == "user" {
                    c.arg("--user");
                }
                let status = c.args(["-u", &svc.unit, "-n", "2000", "-e"]).status();
                term = ratatui::init();
                term.clear()?;
                if let Err(e) = status {
                    ui.say(format!("journalctl: {e}"), true);
                }
            }
            _ => {}
        }
    };
    ratatui::restore();
    result
}

/// systemctl VERB --no-block on the selected unit. System units go through `sudo -n`.
fn act(cfg: &Config, ui: &mut Ui, i: usize, verb: &str) {
    let svc = &cfg.services[i];
    let mut c = if svc.scope == "user" {
        let mut c = Command::new("systemctl");
        c.arg("--user");
        c
    } else if unsafe { libc::geteuid() } == 0 {
        Command::new("systemctl")
    } else {
        let mut c = Command::new("sudo");
        c.args(["-n", "systemctl"]);
        c
    };
    c.args([verb, "--no-block", &svc.unit])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    match c.output() {
        Ok(o) if o.status.success() => ui.say(format!("{verb}: {} queued", svc.name), false),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr);
            let hint = if err.contains("password") || err.contains("sudo") {
                format!("needs sudo: sudo systemctl {verb} {}", svc.unit)
            } else {
                err.lines().next().unwrap_or("failed").to_string()
            };
            ui.say(format!("{verb} {}: {hint}", svc.name), true);
        }
        Err(e) => ui.say(format!("{verb}: {e}"), true),
    }
}

/// Plain-text snapshot for scripts, SSH one-liners and agents.
fn report(st: &State, cfg: &Config) -> String {
    use std::fmt::Write;
    let mut o = String::new();
    let s = &st.sys;
    let used = s.mem_total.saturating_sub(s.mem_avail);
    let _ = writeln!(
        o,
        "{}  up {}  load {:.2} {:.2} {:.2}  cpu {:.0}%  mem {}/{}",
        cfg.title,
        fmt::dur(s.uptime),
        s.load[0],
        s.load[1],
        s.load[2],
        s.cpu,
        fmt::bytes(used as f64),
        fmt::bytes(s.mem_total as f64)
    );
    if let Some(g) = &st.gpu {
        let _ = writeln!(
            o,
            "gpu {}  {:.0}%  enc {:.0}%  {}°C  vram {}/{}",
            g.name,
            g.util,
            g.enc.unwrap_or(0.0),
            g.temp.unwrap_or(0.0),
            fmt::bytes(g.mem_used as f64),
            fmt::bytes(g.mem_total as f64)
        );
    }
    let sensors: Vec<String> = s
        .sensors
        .iter()
        .filter_map(|x| x.value.map(|v| format!("{} {:.0}", x.label, v)))
        .collect();
    if !sensors.is_empty() {
        let _ = writeln!(o, "sensors {}", sensors.join(", "));
    }
    let _ = writeln!(o, "\nservices");
    for (i, svc) in cfg.services.iter().enumerate() {
        let u = st.units.get(i).cloned().unwrap_or_default();
        let probe = |p: &Option<state::Probe>| match p {
            Some(p) if p.ok => format!("{} {:.0}ms", p.code, p.ms),
            Some(p) => format!(
                "DOWN {}",
                p.err.clone().unwrap_or_else(|| p.code.to_string())
            ),
            None => "-".into(),
        };
        let _ = writeln!(
            o,
            "  {} {:<18} {:<10} up {:<8} cpu {:>5}  mem {:>6}  local {:<12} public {}",
            if u.active == "active" { "ok " } else { "BAD" },
            svc.name,
            if u.sub.is_empty() {
                u.active.clone()
            } else {
                u.sub.clone()
            },
            u.since.map(fmt::ago).unwrap_or_else(|| "-".into()),
            u.cpu
                .map(|c| format!("{c:.1}%"))
                .unwrap_or_else(|| "-".into()),
            u.mem
                .map(|m| fmt::bytes(m as f64))
                .unwrap_or_else(|| "-".into()),
            probe(&u.probe),
            probe(&u.public)
        );
    }
    if let Some(t) = &st.tunnel {
        let _ = writeln!(
            o,
            "\ntunnel {}/{} connections  edges {}",
            t.connections,
            t.expected,
            t.edges.join(" ")
        );
    }
    if let Some(v) = &st.vpn {
        let sl = v.server_load.clone().unwrap_or_default();
        let _ = writeln!(
            o,
            "vpn {}  {}  load {}%  handshake {}s  exit {}",
            if v.ok { "ok" } else { "PROBLEM" },
            sl.server.unwrap_or_default(),
            sl.load_pct.unwrap_or(0.0),
            v.handshake_age_s.unwrap_or(0.0),
            v.exit
                .as_ref()
                .and_then(|e| e.ip.clone())
                .unwrap_or_default()
        );
    }
    if let Some(d) = &st.dns {
        let _ = writeln!(
            o,
            "{} {}",
            d.label,
            if d.ok {
                format!("{:.1} ms", d.ms)
            } else {
                format!("DOWN {}", d.err.clone().unwrap_or_default())
            }
        );
    }
    if let Some(q) = &st.qbit {
        let _ = writeln!(
            o,
            "qbittorrent {}  down {}  up {}  {} active",
            q.status,
            fmt::rate(q.dl),
            fmt::rate(q.up),
            q.torrents.len()
        );
    }
    if let Some(ld) = st.lilin.as_ref().and_then(|l| l.load.as_ref()) {
        let _ = writeln!(
            o,
            "\nlilin: {} streaming, {} jobs",
            ld.streams.len(),
            ld.jobs.len()
        );
        for x in &ld.streams {
            let _ = writeln!(
                o,
                "  {} · {} · {} · {}",
                x.who,
                x.label,
                fmt::rate(x.rate),
                x.device
            );
        }
    }
    let _ = writeln!(o, "\ndisks");
    for d in &s.disks {
        let _ = writeln!(
            o,
            "  {:<10} {:>6} free of {:>6}  {}",
            d.label,
            fmt::bytes(d.avail as f64),
            fmt::bytes(d.total as f64),
            d.path
        );
    }
    for (i, t) in cfg.timers.iter().enumerate() {
        if let Some(ts) = st.timers.get(i) {
            let _ = writeln!(
                o,
                "timer {} last {} {}",
                t.name,
                ts.last.map(fmt::stamp).unwrap_or_else(|| "never".into()),
                ts.result
            );
        }
    }
    if !st.journal.is_empty() {
        let _ = writeln!(o, "\njournal errors (last 12 h): {}", st.journal.len());
        for j in st.journal.iter().rev().take(5) {
            let _ = writeln!(
                o,
                "  {} {} {}",
                fmt::stamp(j.at),
                j.unit,
                fmt::cut(&j.msg, 100)
            );
        }
    }
    for (who, e) in &st.errors {
        let _ = writeln!(o, "! {who}: {e}");
    }
    o
}
