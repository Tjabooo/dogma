//! Drawing. btop-ish: rounded boxes, braille area graphs, gradient meters.

use crate::config::{Config, Theme};
use crate::fmt::{self, bytes, cut, dur, lpad, pad, rate};
use crate::state::{SensorKind, State};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Cell, Paragraph, Row, Table, TableState, Widget};
use std::collections::VecDeque;
use std::time::Instant;

#[derive(Clone, Copy)]
pub struct Pal {
    pub text: Color,
    pub sub: Color,
    pub muted: Color,
    pub line: Color,
    pub accent: Color,
    pub accent2: Color,
    pub deep: Color,
    pub ok: Color,
    pub warn: Color,
    pub bad: Color,
}

fn hex(s: &str) -> Color {
    let s = s.trim_start_matches('#');
    let p = |i: usize| u8::from_str_radix(s.get(i..i + 2).unwrap_or("ff"), 16).unwrap_or(255);
    Color::Rgb(p(0), p(2), p(4))
}

impl Pal {
    pub fn new(t: &Theme) -> Pal {
        Pal {
            text: hex(&t.text),
            sub: hex(&t.subtext),
            muted: hex(&t.muted),
            line: hex(&t.line),
            accent: hex(&t.accent),
            accent2: hex(&t.accent2),
            deep: hex(&t.deep),
            ok: hex(&t.ok),
            warn: hex(&t.warn),
            bad: hex(&t.bad),
        }
    }

    /// Low -> high: deep green, green, teal, amber, red.
    pub fn grad(&self, f: f64) -> Color {
        let stops = [
            (0.0, self.deep),
            (0.35, self.accent),
            (0.6, self.accent2),
            (0.8, self.warn),
            (1.0, self.bad),
        ];
        let f = f.clamp(0.0, 1.0);
        for w in stops.windows(2) {
            let ((a, ca), (b, cb)) = (w[0], w[1]);
            if f <= b {
                return mix(ca, cb, (f - a) / (b - a));
            }
        }
        self.bad
    }

    /// Calm gradient for traffic graphs (no red: lots of traffic isn't a problem).
    pub fn cool(&self, f: f64) -> Color {
        let f = f.clamp(0.0, 1.0);
        if f < 0.5 {
            mix(self.deep, self.accent, f * 2.0)
        } else {
            mix(self.accent, self.accent2, (f - 0.5) * 2.0)
        }
    }
}

fn mix(a: Color, b: Color, t: f64) -> Color {
    match (a, b) {
        (Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) => {
            let l =
                |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * t.clamp(0.0, 1.0)).round() as u8;
            Color::Rgb(l(r1, r2), l(g1, g2), l(b1, b2))
        }
        _ => a,
    }
}

pub enum Pending {
    Restart(usize),
    Stop(usize),
}

pub struct Ui {
    pub pal: Pal,
    pub table: TableState,
    pub msg: Option<(String, Instant, bool)>,
    pub pending: Option<Pending>,
    pub help: bool,
}

impl Ui {
    pub fn new(cfg: &Config) -> Ui {
        let mut table = TableState::default();
        if !cfg.services.is_empty() {
            table.select(Some(0));
        }
        Ui {
            pal: Pal::new(&cfg.theme),
            table,
            msg: None,
            pending: None,
            help: false,
        }
    }
    pub fn say(&mut self, text: impl Into<String>, bad: bool) {
        self.msg = Some((text.into(), Instant::now(), bad));
    }
}

// ---------- widgets ----------

/// Filled braille area graph, newest sample on the right. `invert` grows down from the top.
struct Graph<'a> {
    data: &'a VecDeque<f64>,
    max: f64,
    invert: bool,
    pal: Pal,
    cool: bool,
}

impl Widget for Graph<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let cols = area.width as usize * 2;
        let dots_h = area.height as usize * 4;
        let n = self.data.len();
        let max = if self.max > 0.0 { self.max } else { 1.0 };
        let sample = |i: usize| -> usize {
            // i = dot column from the left; right-aligned data
            let off = cols - i;
            if off > n {
                return 0;
            }
            let v = self.data[n - off];
            let h = (v / max * dots_h as f64).round() as usize;
            if v > 0.0 { h.clamp(1, dots_h) } else { 0 }
        };
        let heights: Vec<usize> = (0..cols).map(sample).collect();
        const BITS: [[u32; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];
        for cy in 0..area.height as usize {
            // rows counted from the baseline
            let row_from_base = if self.invert {
                cy
            } else {
                area.height as usize - 1 - cy
            };
            let frac = (row_from_base as f64 + 0.5) / area.height as f64;
            let color = if self.cool {
                self.pal.cool(frac)
            } else {
                self.pal.grad(frac)
            };
            for cx in 0..area.width as usize {
                let mut bits = 0u32;
                for (sc, col_bits) in BITS.iter().enumerate() {
                    let h = heights[cx * 2 + sc];
                    for (dr, bit) in col_bits.iter().enumerate() {
                        // dot index from the baseline
                        let d = if self.invert {
                            row_from_base * 4 + dr
                        } else {
                            row_from_base * 4 + (3 - dr)
                        };
                        if d < h {
                            bits |= bit;
                        }
                    }
                }
                if bits != 0
                    && let Some(cell) = buf.cell_mut((area.x + cx as u16, area.y + cy as u16))
                {
                    cell.set_char(char::from_u32(0x2800 + bits).unwrap_or(' '))
                        .set_fg(color);
                }
            }
        }
    }
}

fn graph(
    f: &mut Frame,
    area: Rect,
    data: &VecDeque<f64>,
    max: f64,
    invert: bool,
    pal: Pal,
    cool: bool,
) {
    f.render_widget(
        Graph {
            data,
            max,
            invert,
            pal,
            cool,
        },
        area,
    );
}

/// Percent graph that zooms in when everything is quiet (top = the next step above the visible peak),
/// with the scale written in the corner so a full-looking graph at 10 % doesn't read as 100 %.
fn pct_graph(f: &mut Frame, area: Rect, data: &VecDeque<f64>, pal: Pal) {
    let visible = (area.width as usize * 2).min(data.len());
    let peak = data.iter().rev().take(visible).copied().fold(0.0, f64::max);
    let top = [10.0, 25.0, 50.0, 100.0]
        .into_iter()
        .find(|t| peak <= *t * 0.9)
        .unwrap_or(100.0);
    graph(f, area, data, top, false, pal, false);
    if top < 100.0 && area.height >= 2 && area.width >= 6 {
        f.render_widget(
            Paragraph::new(s(format!("{top:.0}%"), pal.muted)),
            Rect {
                width: 4,
                height: 1,
                ..area
            },
        );
    }
}

/// btop-style meter: ■ per cell, gradient along the bar, rest dimmed.
fn meter(width: usize, frac: f64, pal: Pal) -> Vec<Span<'static>> {
    let frac = if frac.is_finite() {
        frac.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let filled = (frac * width as f64).round() as usize;
    let mut out = Vec::with_capacity(width);
    for i in 0..width {
        if i < filled {
            out.push(Span::styled(
                "■",
                Style::new().fg(pal.grad((i as f64 + 0.5) / width as f64)),
            ));
        } else {
            out.push(Span::styled("■", Style::new().fg(pal.line)));
        }
    }
    out
}

fn boxed<'a>(title: &str, right: Vec<Span<'a>>, pal: Pal) -> Block<'a> {
    let mut b = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(pal.line))
        .title_top(Line::from(vec![
            Span::styled("┤", Style::new().fg(pal.line)),
            Span::styled(
                title.to_string(),
                Style::new().fg(pal.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled("├", Style::new().fg(pal.line)),
        ]));
    if !right.is_empty() {
        let mut spans = vec![Span::styled("┤", Style::new().fg(pal.line))];
        spans.extend(right);
        spans.push(Span::styled("├", Style::new().fg(pal.line)));
        b = b.title_top(Line::from(spans).right_aligned());
    }
    b
}

fn s<'a>(t: impl Into<String>, c: Color) -> Span<'a> {
    Span::styled(t.into(), Style::new().fg(c))
}

fn b<'a>(t: impl Into<String>, c: Color) -> Span<'a> {
    Span::styled(t.into(), Style::new().fg(c).add_modifier(Modifier::BOLD))
}

fn dot<'a>(ok: Option<bool>, pal: Pal) -> Span<'a> {
    match ok {
        Some(true) => s("●", pal.ok),
        Some(false) => s("●", pal.bad),
        None => s("○", pal.muted),
    }
}

fn pct_color(p: f64, pal: Pal) -> Color {
    pal.grad(p / 100.0)
}

// ---------- layout ----------

pub fn draw(f: &mut Frame, st: &State, cfg: &Config, ui: &mut Ui) {
    let pal = ui.pal;
    let area = f.area();
    let svc_rows = cfg.services.len() as u16 + 3;
    let room = area.height.saturating_sub(2);
    let top_h = 11;
    let low_h = 12;
    let bottom_h = 10;
    let with_bottom = room >= top_h + low_h + bottom_h + svc_rows.min(10);
    let mut rows = vec![
        Constraint::Length(1),
        Constraint::Length(top_h),
        Constraint::Min(6),
        Constraint::Length(low_h),
    ];
    if with_bottom {
        rows.push(Constraint::Length(bottom_h));
    }
    rows.push(Constraint::Length(1));
    let r = Layout::vertical(rows).split(area);

    header(f, r[0], st, cfg, pal);

    let top = Layout::horizontal([
        Constraint::Percentage(44),
        Constraint::Percentage(26),
        Constraint::Percentage(30),
    ])
    .split(r[1]);
    cpu_box(f, top[0], st, pal);
    mem_box(f, top[1], st, pal);
    gpu_box(f, top[2], st, pal);

    let mid =
        Layout::horizontal([Constraint::Percentage(62), Constraint::Percentage(38)]).split(r[2]);
    services_box(f, mid[0], st, cfg, ui);
    net_box(f, mid[1], st, cfg, pal);

    let low = Layout::horizontal([
        Constraint::Percentage(44),
        Constraint::Percentage(31),
        Constraint::Percentage(25),
    ])
    .split(r[3]);
    lilin_box(f, low[0], st, cfg, pal);
    torrent_box(f, low[1], st, cfg, pal);
    disks_box(f, low[2], st, pal);

    if with_bottom {
        let bot = Layout::horizontal([
            Constraint::Percentage(28),
            Constraint::Percentage(30),
            Constraint::Percentage(42),
        ])
        .split(r[4]);
        timers_box(f, bot[0], st, cfg, pal);
        procs_box(f, bot[1], st, pal);
        journal_box(f, bot[2], st, pal);
    }
    footer(f, *r.last().unwrap(), st, cfg, ui);
    if ui.help {
        help(f, area, pal);
    }
}

fn header(f: &mut Frame, area: Rect, st: &State, cfg: &Config, pal: Pal) {
    let sys = &st.sys;
    let up = st.units.iter().filter(|u| u.active == "active").count();
    let total = cfg.services.len();
    let mut l = vec![
        b(format!(" ◆ {} ", cfg.title), pal.accent),
        s(format!(" up {} ", dur(sys.uptime)), pal.sub),
        s(" load ", pal.muted),
        s(
            format!("{:.2} {:.2} {:.2}", sys.load[0], sys.load[1], sys.load[2]),
            pal.text,
        ),
        s(format!("  {} tasks", sys.tasks), pal.muted),
        s("  │ ", pal.line),
    ];
    if total > 0 {
        l.push(dot(Some(up == total), pal));
        l.push(s(
            format!(" services {up}/{total}  "),
            if up == total { pal.text } else { pal.bad },
        ));
    }
    if let Some(t) = &st.tunnel {
        let ok = t.connections >= t.expected;
        l.push(dot(Some(t.connections > 0), pal));
        l.push(s(
            format!(" tunnel {}/{}  ", t.connections, t.expected),
            if ok { pal.text } else { pal.warn },
        ));
    } else if cfg.cloudflared.is_some() {
        l.push(dot(Some(false), pal));
        l.push(s(" tunnel ?  ", pal.bad));
    }
    if let Some(v) = &st.vpn {
        let name = v
            .server_load
            .as_ref()
            .and_then(|l| l.server.clone())
            .unwrap_or_else(|| "vpn".into());
        l.push(dot(Some(v.ok), pal));
        l.push(s(
            format!(" vpn {name}  "),
            if v.ok { pal.text } else { pal.bad },
        ));
    }
    if let Some(d) = &st.dns {
        l.push(dot(Some(d.ok), pal));
        l.push(s(
            if d.ok {
                format!(" {} {:.1}ms  ", d.label, d.ms)
            } else {
                format!(" {} down  ", d.label)
            },
            if d.ok { pal.text } else { pal.bad },
        ));
    }
    if let Some(ld) = st.lilin.as_ref().and_then(|l| l.load.as_ref()) {
        let n = ld.streams.len();
        l.push(s("▶", if n > 0 { pal.accent } else { pal.muted }));
        l.push(s(format!(" {n} watching  "), pal.text));
    }
    let clock = fmt::clock();
    let used: usize = l.iter().map(|x| x.width()).sum();
    let gap = (area.width as usize).saturating_sub(used + clock.len() + 1);
    l.push(s(" ".repeat(gap), pal.text));
    l.push(b(clock, pal.sub));
    f.render_widget(Paragraph::new(Line::from(l)), area);
}

fn cpu_box(f: &mut Frame, area: Rect, st: &State, pal: Pal) {
    let sys = &st.sys;
    let mut right = vec![b(format!("{:.0}%", sys.cpu), pct_color(sys.cpu, pal))];
    if let Some(t) = sys
        .sensors
        .iter()
        .find(|x| x.kind == SensorKind::Temp && x.value.is_some())
    {
        let v = t.value.unwrap_or(0.0);
        right.push(s(
            format!(" {:.0}°C", v),
            pal.grad(v / t.max.unwrap_or(95.0)),
        ));
    }
    if let Some(fan) = sys
        .sensors
        .iter()
        .find(|x| x.kind == SensorKind::Fan && x.value.is_some())
    {
        right.push(s(format!(" {:.0}rpm", fan.value.unwrap_or(0.0)), pal.sub));
    }
    let title = if sys.cpu_model.is_empty() {
        "cpu".to_string()
    } else {
        format!("cpu {}", cut(&sys.cpu_model, 28))
    };
    let blk = boxed(&title, right, pal);
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    if inner.height < 2 {
        return;
    }
    let n = sys.cores.len().max(1);
    let cell_w = 15u16;
    let cols = (inner.width / cell_w).max(1) as usize;
    let core_rows = n.div_ceil(cols).min(inner.height as usize / 2) as u16;
    let [g, c] = Layout::vertical([Constraint::Min(1), Constraint::Length(core_rows)]).areas(inner);
    pct_graph(f, g, &sys.cpu_hist, pal);
    let shown_rows = core_rows as usize;
    let mut lines = vec![Vec::new(); shown_rows];
    for (i, u) in sys.cores.iter().enumerate() {
        let row = i % shown_rows.max(1);
        if i / shown_rows.max(1) >= cols {
            break;
        }
        let l = &mut lines[row];
        l.push(s(format!("{:>2} ", i), pal.muted));
        l.extend(meter(7, u / 100.0, pal));
        l.push(s(
            format!("{:>4} ", format!("{:.0}%", u)),
            pct_color(*u, pal),
        ));
    }
    f.render_widget(
        Paragraph::new(lines.into_iter().map(Line::from).collect::<Vec<_>>()),
        c,
    );
}

fn mem_box(f: &mut Frame, area: Rect, st: &State, pal: Pal) {
    let sys = &st.sys;
    let used = sys.mem_total.saturating_sub(sys.mem_avail);
    let frac = if sys.mem_total > 0 {
        used as f64 / sys.mem_total as f64
    } else {
        0.0
    };
    let blk = boxed(
        "mem",
        vec![s(
            format!("{} / {}", bytes(used as f64), bytes(sys.mem_total as f64)),
            pal.sub,
        )],
        pal,
    );
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    let w = inner.width as usize;
    let bar = w.saturating_sub(11).max(4);
    let mut lines = Vec::new();
    let mut l = vec![s("used ", pal.muted)];
    l.extend(meter(bar, frac, pal));
    l.push(s(
        format!("{:>5}", format!("{:.0}%", frac * 100.0)),
        pct_color(frac * 100.0, pal),
    ));
    lines.push(Line::from(l));
    lines.push(Line::from(vec![
        s("avail ", pal.muted),
        s(bytes(sys.mem_avail as f64), pal.text),
        s("  cache ", pal.muted),
        s(bytes(sys.mem_cached as f64), pal.text),
    ]));
    if sys.swap_total > 0 {
        let su = sys.swap_total.saturating_sub(sys.swap_free);
        let mut l = vec![s("swap ", pal.muted)];
        l.extend(meter(bar, su as f64 / sys.swap_total as f64, pal));
        l.push(s(format!("{:>5}", bytes(su as f64)), pal.text));
        lines.push(Line::from(l));
    }
    // sensors, two per line
    let sensors: Vec<Span> = sys
        .sensors
        .iter()
        .map(|x| match (x.kind, x.value) {
            (SensorKind::Temp, Some(v)) => s(
                format!("{} {:.0}° ", x.label, v),
                pal.grad(v / x.max.unwrap_or(95.0)),
            ),
            (SensorKind::Fan, Some(v)) => s(format!("{} {:.0} ", x.label, v), pal.sub),
            (_, None) => s(format!("{} ? ", x.label), pal.muted),
        })
        .collect();
    let mut line: Vec<Span> = Vec::new();
    let mut lw = 0;
    for sp in sensors {
        if lw + sp.width() > w && !line.is_empty() {
            lines.push(Line::from(std::mem::take(&mut line)));
            lw = 0;
        }
        lw += sp.width();
        line.push(sp);
    }
    if !line.is_empty() {
        lines.push(Line::from(line));
    }
    let text_h = (lines.len() as u16).min(inner.height);
    let [t, g] = Layout::vertical([Constraint::Length(text_h), Constraint::Min(0)]).areas(inner);
    f.render_widget(Paragraph::new(lines), t);
    graph(f, g, &sys.mem_hist, 100.0, false, pal, false);
}

fn gpu_box(f: &mut Frame, area: Rect, st: &State, pal: Pal) {
    let Some(g) = &st.gpu else {
        let blk = boxed("gpu", vec![], pal);
        let inner = blk.inner(area);
        f.render_widget(blk, area);
        let msg = st
            .errors
            .get("gpu")
            .cloned()
            .unwrap_or_else(|| "no GPU".into());
        f.render_widget(Paragraph::new(s(msg, pal.muted)), inner);
        return;
    };
    let blk = boxed(
        &format!("gpu {}", cut(&g.name, 20)),
        vec![b(format!("{:.0}%", g.util), pct_color(g.util, pal))],
        pal,
    );
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    let w = inner.width as usize;
    let bar = w.saturating_sub(11).max(4);
    let mut lines = Vec::new();
    let mut l = vec![s("vram ", pal.muted)];
    let vf = if g.mem_total > 0 {
        g.mem_used as f64 / g.mem_total as f64
    } else {
        0.0
    };
    l.extend(meter(bar, vf, pal));
    l.push(s(format!("{:>5}", bytes(g.mem_used as f64)), pal.text));
    lines.push(Line::from(l));
    let mut l = Vec::new();
    if let Some(e) = g.enc {
        l.push(s("enc ", pal.muted));
        l.push(s(format!("{e:.0}%  "), pct_color(e, pal)));
    }
    if let Some(d) = g.dec {
        l.push(s("dec ", pal.muted));
        l.push(s(format!("{d:.0}%  "), pct_color(d, pal)));
    }
    if let Some(ld) = st.lilin.as_ref().and_then(|x| x.load.as_ref())
        && let Some(sess) = ld.gpu.as_ref().and_then(|g| g.sessions)
    {
        let lim = ld.limits.nvenc_sessions.unwrap_or(0.0);
        l.push(s("sessions ", pal.muted));
        l.push(s(
            format!("{sess:.0}/{lim:.0}"),
            if lim > 0.0 && sess >= lim {
                pal.bad
            } else {
                pal.text
            },
        ));
    }
    if !l.is_empty() {
        lines.push(Line::from(l));
    }
    let mut l = Vec::new();
    if let Some(t) = g.temp {
        l.push(s(format!("{t:.0}°C  "), pal.grad(t / 90.0)));
    }
    if let Some(fan) = g.fan {
        l.push(s("fan ", pal.muted));
        l.push(s(format!("{fan:.0}%  "), pal.text));
    }
    if let Some(p) = g.power {
        l.push(s(format!("{p:.0}W"), pal.text));
        if let Some(pl) = g.power_limit {
            l.push(s(format!("/{pl:.0}W"), pal.muted));
        }
        l.push(s("  ", pal.muted));
    }
    if let Some(c) = g.clock {
        l.push(s(format!("{c:.0}MHz"), pal.sub));
    }
    lines.push(Line::from(l));
    let text_h = (lines.len() as u16).min(inner.height);
    let [t, gr] = Layout::vertical([Constraint::Length(text_h), Constraint::Min(0)]).areas(inner);
    f.render_widget(Paragraph::new(lines), t);
    pct_graph(f, gr, &g.util_hist, pal);
}

fn services_box(f: &mut Frame, area: Rect, st: &State, cfg: &Config, ui: &mut Ui) {
    let pal = ui.pal;
    let up = st.units.iter().filter(|u| u.active == "active").count();
    let blk = boxed(
        "services",
        vec![s(format!("{up}/{} up", cfg.services.len()), pal.sub)],
        pal,
    );
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    // columns in display order: (id, width, header, priority: lower = kept longer when narrow)
    let name_w = cfg
        .services
        .iter()
        .map(|x| x.name.chars().count())
        .max()
        .unwrap_or(8)
        .clamp(8, 24) as u16;
    let all: [(&str, u16, &str, u8); 10] = [
        ("dot", 1, "", 0),
        ("name", name_w, "service", 0),
        ("state", 9, "state", 1),
        ("up", 7, "up", 5),
        ("cpu", 6, "cpu", 3),
        ("mem", 6, "mem", 4),
        ("tasks", 5, "tasks", 7),
        ("restarts", 2, "rs", 8),
        ("local", 10, "local", 2),
        ("public", 10, "public", 6),
    ];
    let spacing = if inner.width >= 100 { 2 } else { 1 };
    let mut keep: Vec<bool> = vec![true; all.len()];
    let fits = |keep: &[bool]| -> bool {
        let cols: Vec<u16> = all
            .iter()
            .zip(keep)
            .filter(|(_, k)| **k)
            .map(|(c, _)| c.1)
            .collect();
        cols.iter().sum::<u16>() + spacing * cols.len().saturating_sub(1) as u16 <= inner.width
    };
    for prio in (1..=8).rev() {
        if fits(&keep) {
            break;
        }
        for (i, c) in all.iter().enumerate() {
            if c.3 == prio {
                keep[i] = false;
            }
        }
    }
    let cols: Vec<&(&str, u16, &str, u8)> = all
        .iter()
        .zip(&keep)
        .filter(|(_, k)| **k)
        .map(|(c, _)| c)
        .collect();
    let header: Vec<Cell> = cols.iter().map(|c| Cell::from(s(c.2, pal.muted))).collect();
    let rows: Vec<Row> = cfg
        .services
        .iter()
        .enumerate()
        .map(|(i, svc)| {
            let u = st.units.get(i).cloned().unwrap_or_default();
            let (dot_c, state_c) = match u.active.as_str() {
                "active" => (pal.ok, pal.text),
                "activating" | "reloading" | "deactivating" => (pal.warn, pal.warn),
                "failed" => (pal.bad, pal.bad),
                "" => (pal.muted, pal.muted),
                _ if !u.found => (pal.muted, pal.muted),
                _ => (pal.bad, pal.bad),
            };
            let state = if !u.found && !u.active.is_empty() {
                "missing".to_string()
            } else if u.sub.is_empty() || u.sub == "running" {
                u.active.clone()
            } else {
                u.sub.clone()
            };
            let probe_cell = |p: &Option<crate::state::Probe>, configured: bool| -> Cell {
                match p {
                    Some(p) if p.ok => Cell::from(Line::from(vec![
                        s(format!("{} ", p.code), pal.ok),
                        s(
                            format!("{:.0}ms", p.ms),
                            if p.ms > 1500.0 { pal.warn } else { pal.sub },
                        ),
                    ])),
                    Some(p) => Cell::from(s(
                        if p.code > 0 {
                            format!("{} {:.0}ms", p.code, p.ms)
                        } else {
                            cut(p.err.as_deref().unwrap_or("down"), 10)
                        },
                        pal.bad,
                    )),
                    None if configured => Cell::from(s("…", pal.muted)),
                    None => Cell::from(s("·", pal.line)),
                }
            };
            let cells: Vec<Cell> = cols
                .iter()
                .map(|c| match c.0 {
                    "dot" => Cell::from(s("●", dot_c)),
                    "name" => Cell::from(s(svc.name.clone(), pal.text)),
                    "state" => Cell::from(s(state.clone(), state_c)),
                    "up" => Cell::from(s(
                        if u.active == "active" {
                            u.since.map(fmt::ago).unwrap_or_default()
                        } else {
                            String::new()
                        },
                        pal.sub,
                    )),
                    "cpu" => Cell::from(s(
                        u.cpu.map(|c| format!("{c:.1}%")).unwrap_or_default(),
                        u.cpu.map(|c| pct_color(c / 2.0, pal)).unwrap_or(pal.muted),
                    )),
                    "mem" => Cell::from(s(
                        u.mem.map(|m| bytes(m as f64)).unwrap_or_default(),
                        pal.text,
                    )),
                    "tasks" => Cell::from(s(
                        u.tasks.map(|t| t.to_string()).unwrap_or_default(),
                        pal.sub,
                    )),
                    "restarts" => Cell::from(s(
                        if u.restarts > 0 {
                            u.restarts.to_string()
                        } else {
                            String::new()
                        },
                        pal.warn,
                    )),
                    "local" => probe_cell(&u.probe, svc.probe.is_some()),
                    _ => probe_cell(&u.public, svc.public.is_some()),
                })
                .collect();
            Row::new(cells)
        })
        .collect();
    let widths: Vec<Constraint> = cols.iter().map(|c| Constraint::Length(c.1)).collect();
    let table = Table::new(rows, widths)
        .header(Row::new(header))
        .column_spacing(spacing)
        .flex(ratatui::layout::Flex::Start)
        .row_highlight_style(Style::new().bg(pal.line).add_modifier(Modifier::BOLD));
    f.render_stateful_widget(table, inner, &mut ui.table);
}

fn net_box(f: &mut Frame, area: Rect, st: &State, cfg: &Config, pal: Pal) {
    let sys = &st.sys;
    let main = sys.nets.first();
    let right = main
        .map(|n| {
            vec![
                s(n.name.clone(), pal.sub),
                s(if n.up { "" } else { " down" }, pal.bad),
            ]
        })
        .unwrap_or_default();
    let blk = boxed("net", right, pal);
    let inner = blk.inner(area);
    f.render_widget(blk, area);

    // text lines under the graphs
    let mut lines: Vec<Line> = Vec::new();
    for t in &sys.tunnels {
        lines.push(Line::from(vec![
            dot(Some(t.up), pal),
            s(format!(" {} ", pad(&t.name, 10)), pal.text),
            s("↓ ", pal.muted),
            s(lpad(&rate(t.rx), 9), pal.accent),
            s("  ↑ ", pal.muted),
            s(lpad(&rate(t.tx), 9), pal.accent2),
        ]));
    }
    if let Some(t) = &st.tunnel {
        let ok = t.connections >= t.expected;
        lines.push(Line::from(vec![
            dot(Some(t.connections > 0), pal),
            s(" tunnel     ", pal.text),
            s(
                format!("{}/{} ", t.connections, t.expected),
                if ok { pal.ok } else { pal.warn },
            ),
            s(cut(&t.edges.join(" "), 24), pal.sub),
        ]));
        lines.push(Line::from(vec![
            s("  ", pal.muted),
            s(format!("{:.1} req/s ", t.req_rate), pal.text),
            s(
                format!("{:.2} err/s ", t.err_rate),
                if t.err_rate > 0.5 {
                    pal.warn
                } else {
                    pal.muted
                },
            ),
            s(format!("{:.0} open", t.concurrent), pal.muted),
        ]));
    } else if cfg.cloudflared.is_some() {
        let e = st
            .errors
            .get("tunnel")
            .cloned()
            .unwrap_or_else(|| "waiting".into());
        lines.push(Line::from(vec![
            dot(Some(false), pal),
            s(format!(" tunnel {}", cut(&e, 30)), pal.bad),
        ]));
    }
    if !st.ports.is_empty() {
        let mut l = vec![s("  clients ", pal.muted)];
        for (i, (label, n)) in st.ports.iter().enumerate() {
            if i > 0 {
                l.push(s(" · ", pal.line));
            }
            l.push(s(format!("{label} "), pal.sub));
            l.push(s(
                n.to_string(),
                if *n > 0 { pal.accent } else { pal.muted },
            ));
        }
        lines.push(Line::from(l));
    }
    let text_h = (lines.len() as u16).min(inner.height.saturating_sub(4));
    let [g, t] = Layout::vertical([Constraint::Min(2), Constraint::Length(text_h)]).areas(inner);
    f.render_widget(Paragraph::new(lines), t);

    if let Some(n) = main {
        // one shared scale so up and down compare honestly; floor at 1 Mbit/s to keep idle flat
        let peak = n
            .rx_hist
            .iter()
            .chain(n.tx_hist.iter())
            .copied()
            .fold(125_000.0, f64::max);
        let half = g.height / 2;
        let [gd, gu] = Layout::vertical([
            Constraint::Length(g.height - half),
            Constraint::Length(half),
        ])
        .areas(g);
        graph(f, gd, &n.rx_hist, peak, false, pal, true);
        graph(f, gu, &n.tx_hist, peak, true, pal, true);
        let label = |dir: &str, now: f64, total: u64, c: Color| {
            Line::from(vec![
                s(format!("{dir} "), pal.muted),
                b(rate(now), c),
                s(format!("  {}", fmt::mbit(now)), pal.sub),
                s(format!("  total {}", bytes(total as f64)), pal.muted),
            ])
        };
        f.render_widget(
            Paragraph::new(label("↓", n.rx, n.rx_total, pal.accent)),
            Rect { height: 1, ..gd },
        );
        if gu.height > 0 {
            f.render_widget(
                Paragraph::new(label("↑", n.tx, n.tx_total, pal.accent2)),
                Rect {
                    y: gu.y + gu.height - 1,
                    height: 1,
                    ..gu
                },
            );
        }
    }
}

fn lilin_box(f: &mut Frame, area: Rect, st: &State, cfg: &Config, pal: Pal) {
    let Some(lc) = &cfg.lilin else {
        let blk = boxed("apps", vec![], pal);
        f.render_widget(blk, area);
        return;
    };
    let _ = lc;
    let lilin = st.lilin.as_ref();
    let load = lilin.and_then(|l| l.load.as_ref());
    let mut right = Vec::new();
    if let Some(ld) = load {
        let up: f64 = ld.streams.iter().map(|x| x.rate).sum();
        right.push(s(format!("{} streaming ", ld.streams.len()), pal.text));
        right.push(s(format!("↑ {}", rate(up)), pal.accent2));
        if let Some(c) = ld.lilin_cpu {
            right.push(s(format!(" cpu {c:.1}%"), pal.sub));
        }
    }
    let blk = boxed("lilin", right, pal);
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    let w = inner.width as usize;
    let mut lines: Vec<Line> = Vec::new();
    let Some(ld) = load else {
        let e = st
            .errors
            .get("lilin")
            .cloned()
            .unwrap_or_else(|| "connecting…".into());
        f.render_widget(Paragraph::new(s(e, pal.bad)), inner);
        return;
    };
    let now_ms = fmt::now() as f64 * 1000.0;
    for x in &ld.streams {
        let struggling =
            x.waiting || x.behind || x.needs.is_some_and(|n| x.rate > 0.0 && x.rate < n * 0.9);
        let mark = if x.waiting {
            s("‖", pal.muted)
        } else if struggling {
            s("▶", pal.warn)
        } else {
            s("▶", pal.ok)
        };
        let tail = format!(
            "{} {}",
            lpad(&rate(x.rate), 9),
            x.since
                .map(|t| lpad(&dur((now_ms - t) / 1000.0), 6))
                .unwrap_or_default()
        );
        let where_ = if x.place == "lan" { "lan" } else { "net" };
        let name_w = 11;
        let label_w = w.saturating_sub(3 + name_w + tail.chars().count() + 5);
        lines.push(Line::from(vec![
            mark,
            s(format!(" {} ", pad(&x.who, name_w)), pal.accent),
            s(pad(&x.label, label_w), pal.text),
            s(format!(" {where_} "), pal.muted),
            s(tail, if struggling { pal.warn } else { pal.sub }),
        ]));
    }
    for j in &ld.jobs {
        let age = j
            .started
            .map(|t| dur((now_ms - t) / 1000.0))
            .unwrap_or_default();
        let enc = j.encoder.clone().unwrap_or_default();
        lines.push(Line::from(vec![
            s("◇ ", pal.accent2),
            s(pad(&j.kind, 18), pal.sub),
            s(pad(&j.label, w.saturating_sub(34)), pal.text),
            s(format!(" {} {}", pad(&enc, 6), lpad(&age, 6)), pal.muted),
        ]));
    }
    if ld.streams.is_empty() && ld.jobs.is_empty() {
        lines.push(Line::from(s("nothing playing", pal.muted)));
    }
    let mut extra: Vec<Line> = Vec::new();
    for warn in &ld.warnings {
        extra.push(Line::from(vec![
            s("! ", pal.warn),
            s(cut(warn, w.saturating_sub(2)), pal.warn),
        ]));
    }
    if let Some(sum) = lilin.and_then(|l| l.summary.as_ref()) {
        for i in &sum.issues {
            extra.push(Line::from(vec![
                s("! ", pal.bad),
                s(cut(i, w.saturating_sub(2)), pal.bad),
            ]));
        }
        if !sum.machines.is_empty() || !sum.away.is_empty() {
            let mut l = vec![s("house ", pal.muted)];
            for m in &sum.machines {
                l.push(s("● ", pal.ok));
                l.push(s(format!("{m}  "), pal.text));
            }
            for m in &sum.away {
                l.push(s("○ ", pal.muted));
                l.push(s(format!("{m}  "), pal.muted));
            }
            l.push(s(
                format!(
                    "  lan {} · net {}",
                    ld.lan.streams as u64,
                    rate(ld.internet.streams)
                ),
                pal.muted,
            ));
            extra.push(Line::from(l));
        }
    }
    // fill leftover space with what just ended
    let room = (inner.height as usize).saturating_sub(lines.len() + extra.len());
    if room >= 2 {
        let recent: Vec<_> = ld
            .recent
            .iter()
            .filter(|r| r.end.is_some())
            .take(room - 1)
            .collect();
        if !recent.is_empty() {
            lines.push(Line::from(s("recent", pal.muted)));
            for r in recent {
                let ago = r
                    .end
                    .map(|e| dur((now_ms - e) / 1000.0))
                    .unwrap_or_default();
                let who = r.who.clone().or_else(|| r.kind.clone()).unwrap_or_default();
                let bad = r.ok == Some(false);
                lines.push(Line::from(vec![
                    s(
                        if r.kind_of == "job" {
                            "  ◇ "
                        } else {
                            "  ▸ "
                        },
                        if bad { pal.bad } else { pal.line },
                    ),
                    s(format!("{} ", pad(&who, 11)), pal.sub),
                    s(pad(&r.label, w.saturating_sub(25)), pal.muted),
                    s(lpad(&ago, 7), pal.muted),
                ]));
            }
        }
    }
    let keep = (inner.height as usize).saturating_sub(extra.len());
    lines.truncate(keep);
    let pad_n = keep.saturating_sub(lines.len());
    lines.extend(std::iter::repeat_n(Line::from(""), pad_n));
    lines.extend(extra);
    f.render_widget(Paragraph::new(lines), inner);
}

fn torrent_box(f: &mut Frame, area: Rect, st: &State, cfg: &Config, pal: Pal) {
    let mut right = Vec::new();
    if let Some(q) = &st.qbit {
        right.push(s(format!("↓ {} ", rate(q.dl)), pal.accent));
        right.push(s(format!("↑ {}", rate(q.up)), pal.accent2));
    } else if let Some(vq) = st.vpn.as_ref().and_then(|v| v.qbit.as_ref()) {
        right.push(s(format!("↓ {} ", rate(vq.dl_speed)), pal.accent));
        right.push(s(format!("↑ {}", rate(vq.up_speed)), pal.accent2));
    }
    let blk = boxed("torrents", right, pal);
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    let w = inner.width as usize;
    let mut lines: Vec<Line> = Vec::new();
    if let Some(v) = &st.vpn {
        let sl = v.server_load.clone().unwrap_or_default();
        let name = sl
            .server
            .clone()
            .or(v.server.clone())
            .unwrap_or_else(|| "?".into());
        let mut l = vec![
            dot(Some(v.ok), pal),
            s(
                format!(" {} ", v.name.clone().unwrap_or_else(|| "vpn".into())),
                pal.text,
            ),
            b(name.clone(), pal.accent),
        ];
        if let Some(p) = sl.load_pct {
            l.push(s(format!(" load {p:.0}%"), pal.grad(p / 100.0)));
        }
        if let Some(h) = v.handshake_age_s {
            l.push(s(
                format!(" hs {}", dur(h)),
                if h > 180.0 { pal.bad } else { pal.sub },
            ));
        }
        lines.push(Line::from(l));
        if let Some(e) = &v.exit {
            lines.push(Line::from(vec![
                s("  exit ", pal.muted),
                s(
                    e.ip.clone().unwrap_or_default(),
                    if e.ok { pal.text } else { pal.bad },
                ),
                s(
                    format!(" {}", e.country.clone().unwrap_or_default()),
                    pal.sub,
                ),
                s(
                    match (&sl.best, sl.free_mbit) {
                        (Some(best), _) if *best != name => format!("  best {best}"),
                        _ => String::new(),
                    },
                    pal.muted,
                ),
            ]));
        }
        for p in v.problems.iter().chain(v.leaks.iter()) {
            let t = p
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| p.to_string());
            lines.push(Line::from(vec![
                s("! ", pal.bad),
                s(cut(&t, w.saturating_sub(2)), pal.bad),
            ]));
        }
    } else if cfg.vpn.is_some() {
        let e = st
            .errors
            .get("vpn")
            .cloned()
            .unwrap_or_else(|| "no status yet".into());
        lines.push(Line::from(vec![
            dot(Some(false), pal),
            s(format!(" {}", cut(&e, w.saturating_sub(2))), pal.bad),
        ]));
    }
    if let Some(q) = &st.qbit {
        let mut l = vec![
            s("qbt ", pal.muted),
            s(
                q.status.clone(),
                if q.status == "connected" {
                    pal.ok
                } else {
                    pal.warn
                },
            ),
            s(format!("  dht {}", q.dht), pal.muted),
        ];
        l.push(s(
            format!(
                "  ↓{} ↑{}",
                bytes(q.dl_total as f64),
                bytes(q.up_total as f64)
            ),
            pal.muted,
        ));
        lines.push(Line::from(l));
        let mut l = vec![s("    ", pal.muted)];
        if q.counts.is_empty() {
            l.push(s("no torrents", pal.muted));
        }
        for (k, n) in &q.counts {
            let c = match k.as_str() {
                "downloading" => pal.accent,
                "seeding" => pal.accent2,
                "error" => pal.bad,
                "stalled" => pal.warn,
                _ => pal.sub,
            };
            l.push(s(format!("{n} "), c));
            l.push(s(format!("{k}  "), pal.muted));
        }
        lines.push(Line::from(l));
        for t in &q.torrents {
            let pct = t.progress * 100.0;
            let tail = if t.dl > 0.0 {
                format!(
                    "{} {}",
                    lpad(&rate(t.dl), 8),
                    if t.eta > 0 && t.eta < 8_640_000 {
                        lpad(&dur(t.eta as f64), 6)
                    } else {
                        "      ".into()
                    }
                )
            } else if t.up > 0.0 {
                format!("↑{} {:>6}", lpad(&rate(t.up), 8), "")
            } else {
                lpad(&t.state, 15)
            };
            let name_w = w.saturating_sub(tail.chars().count() + 12);
            let mut l = vec![s(pad(&t.name, name_w), pal.text), s(" ", pal.text)];
            l.extend(meter(5, t.progress, pal));
            l.push(s(format!("{:>4} ", format!("{pct:.0}%")), pal.sub));
            l.push(s(
                tail,
                if t.state == "error" || t.state == "stalledDL" {
                    pal.warn
                } else {
                    pal.sub
                },
            ));
            lines.push(Line::from(l));
        }
        if q.torrents.is_empty() && !q.counts.is_empty() {
            lines.push(Line::from(s("    nothing active", pal.muted)));
        }
    } else if cfg.qbittorrent.is_some() {
        let e = st
            .errors
            .get("qbittorrent")
            .cloned()
            .unwrap_or_else(|| "connecting…".into());
        lines.push(Line::from(s(
            format!("qbt {}", cut(&e, w.saturating_sub(4))),
            pal.bad,
        )));
    } else if let Some(vq) = st.vpn.as_ref().and_then(|v| v.qbit.as_ref()) {
        lines.push(Line::from(vec![
            s("qbt ", pal.muted),
            s(
                vq.connection.clone().unwrap_or_default(),
                if vq.reachable { pal.ok } else { pal.bad },
            ),
        ]));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn disks_box(f: &mut Frame, area: Rect, st: &State, pal: Pal) {
    let blk = boxed("disks", vec![], pal);
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    let w = inner.width as usize;
    let mut lines = Vec::new();
    for d in &st.sys.disks {
        if !d.mounted || d.total == 0 {
            lines.push(Line::from(vec![
                s(pad(&d.label, 8), pal.text),
                s(" not mounted", pal.bad),
            ]));
            lines.push(Line::from(s(format!("  {}", d.path), pal.muted)));
            continue;
        }
        let used = d.total.saturating_sub(d.avail) as f64 / d.total as f64;
        let mut l = vec![s(pad(&d.label, 8), pal.text)];
        let bar = w.saturating_sub(8 + 12).max(3);
        l.extend(meter(bar, used, pal));
        l.push(s(
            format!("{:>4}", format!("{:.0}%", used * 100.0)),
            pct_color(used * 100.0, pal),
        ));
        l.push(s(format!("{:>7}", bytes(d.avail as f64)), pal.sub));
        lines.push(Line::from(l));
        let mut l = vec![
            s(format!("  {} ", pad(&d.device, 9)), pal.muted),
            s("r ", pal.muted),
            s(
                pad(&rate(d.read), 8),
                if d.read > 0.0 { pal.accent } else { pal.muted },
            ),
            s("w ", pal.muted),
            s(
                pad(&rate(d.write), 8),
                if d.write > 0.0 {
                    pal.accent2
                } else {
                    pal.muted
                },
            ),
        ];
        if d.busy >= 1.0 {
            l.push(s(format!("{:.0}% ", d.busy), pct_color(d.busy, pal)));
        }
        if let Some(t) = d.temp {
            l.push(s(format!("{t:.0}°"), pal.grad(t / 70.0)));
        }
        lines.push(Line::from(l));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn timers_box(f: &mut Frame, area: Rect, st: &State, cfg: &Config, pal: Pal) {
    let blk = boxed("timers", vec![], pal);
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    let w = inner.width as usize;
    let mut lines = Vec::new();
    for (i, t) in cfg.timers.iter().enumerate() {
        let ts = st.timers.get(i).cloned().unwrap_or_default();
        let (c, word) = if !ts.found {
            (pal.muted, "missing".to_string())
        } else if ts.running {
            (pal.accent2, "running".to_string())
        } else if ts.result == "success" || ts.result.is_empty() {
            (
                pal.ok,
                ts.last.map(fmt::stamp).unwrap_or_else(|| "never".into()),
            )
        } else {
            (pal.bad, ts.result.clone())
        };
        let next = ts
            .next
            .map(|n| format!("in {}", dur((n - fmt::now()) as f64)))
            .unwrap_or_default();
        let name_w = w.saturating_sub(2 + 12 + 9);
        lines.push(Line::from(vec![
            s("● ", c),
            s(pad(&t.name, name_w), pal.text),
            s(pad(&word, 12), c),
            s(lpad(&next, 9), pal.muted),
        ]));
    }
    if let Some(d) = &st.docker {
        for (name, status) in d {
            let up = status.starts_with("Up");
            let healthy = !status.contains("unhealthy");
            lines.push(Line::from(vec![
                s("▣ ", if up && healthy { pal.ok } else { pal.bad }),
                s(pad(name, w.saturating_sub(2 + 14)), pal.text),
                s(
                    lpad(
                        &status
                            .replace(" hours", "h")
                            .replace(" minutes", "m")
                            .replace("About an hour", "1h"),
                        14,
                    ),
                    pal.muted,
                ),
            ]));
        }
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn procs_box(f: &mut Frame, area: Rect, st: &State, pal: Pal) {
    let blk = boxed(
        "top",
        vec![s(format!("{} tasks", st.sys.tasks), pal.muted)],
        pal,
    );
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    let w = inner.width as usize;
    let mut lines = vec![Line::from(vec![
        s(lpad("pid", 7), pal.muted),
        s(
            format!(" {}", pad("name", w.saturating_sub(7 + 1 + 6 + 6 + 12))),
            pal.muted,
        ),
        s(pad("unit", 12), pal.muted),
        s(lpad("cpu", 6), pal.muted),
        s(lpad("mem", 6), pal.muted),
    ])];
    for p in st
        .sys
        .procs
        .iter()
        .take(inner.height.saturating_sub(1) as usize)
    {
        lines.push(Line::from(vec![
            s(lpad(&p.pid.to_string(), 7), pal.muted),
            s(
                format!(" {}", pad(&p.name, w.saturating_sub(7 + 1 + 6 + 6 + 12))),
                pal.text,
            ),
            s(pad(&p.unit, 12), pal.sub),
            s(
                lpad(&format!("{:.1}", p.cpu), 6),
                pct_color(p.cpu / 2.0, pal),
            ),
            s(lpad(&bytes(p.rss as f64), 6), pal.sub),
        ]));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn journal_box(f: &mut Frame, area: Rect, st: &State, pal: Pal) {
    let blk = boxed("journal", vec![s("errors, last 12 h", pal.muted)], pal);
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    let w = inner.width as usize;
    if st.journal.is_empty() {
        f.render_widget(Paragraph::new(s("no errors", pal.ok)), inner);
        return;
    }
    let n = inner.height as usize;
    let lines: Vec<Line> = st
        .journal
        .iter()
        .rev()
        .take(n)
        .map(|j| {
            let c = if j.prio <= 2 { pal.bad } else { pal.text };
            let stamp = fmt::stamp(j.at);
            let head = format!("{} {} ", lpad(&stamp, 11), pad(&j.unit, 14));
            Line::from(vec![
                s(head.clone(), pal.muted),
                s(cut(&j.msg, w.saturating_sub(head.chars().count())), c),
            ])
        })
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

fn footer(f: &mut Frame, area: Rect, st: &State, cfg: &Config, ui: &Ui) {
    let pal = ui.pal;
    let key = |k: &str, what: &str| {
        vec![
            b(format!(" {k}"), pal.accent),
            s(format!(" {what} "), pal.muted),
        ]
    };
    let mut l: Vec<Span> = Vec::new();
    if let Some(p) = &ui.pending {
        let (verb, i) = match p {
            Pending::Restart(i) => ("restart", *i),
            Pending::Stop(i) => ("stop", *i),
        };
        let name = cfg.services.get(i).map(|x| x.name.as_str()).unwrap_or("?");
        l.push(b(format!(" {verb} {name}? "), pal.warn));
        l.extend(key("y", "yes"));
        l.extend(key("any key", "no"));
    } else {
        l.extend(key("↑↓", "select"));
        l.extend(key("⏎", "logs"));
        l.extend(key("r", "restart"));
        l.extend(key("s", "stop/start"));
        l.extend(key("?", "help"));
        l.extend(key("q", "quit"));
        if let Some((m, at, bad)) = &ui.msg
            && at.elapsed().as_secs() < 8
        {
            l.push(s("  │ ", pal.line));
            l.push(s(m.clone(), if *bad { pal.bad } else { pal.ok }));
        } else if let Some((who, e)) = st.errors.iter().next() {
            l.push(s("  │ ", pal.line));
            l.push(s(format!("{who}: {e}"), pal.warn));
            if st.errors.len() > 1 {
                l.push(s(format!(" (+{})", st.errors.len() - 1), pal.warn));
            }
        }
    }
    f.render_widget(Paragraph::new(Line::from(l)), area);
}

fn help(f: &mut Frame, area: Rect, pal: Pal) {
    let w = 58.min(area.width);
    let h = 16.min(area.height);
    let r = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    };
    f.render_widget(ratatui::widgets::Clear, r);
    let blk = boxed("help", vec![], pal);
    let inner = blk.inner(r);
    f.render_widget(blk, r);
    let row = |k: &str, t: &str| {
        Line::from(vec![
            b(format!("{:<10}", k), pal.accent),
            s(t.to_string(), pal.text),
        ])
    };
    let lines = vec![
        row("↑ ↓ j k", "select a service"),
        row("⏎ l", "its logs (journalctl, q to come back)"),
        row("r", "restart it (asks first)"),
        row("s", "stop / start it (asks before stopping)"),
        row("g G", "first / last service"),
        row("?", "this help"),
        row("q Esc", "quit"),
        Line::from(""),
        Line::from(s("local = HTTP probe on the box, every 5 s", pal.sub)),
        Line::from(s("public = through the internet, every 30 s", pal.sub)),
        Line::from(s("mem = anonymous memory of the unit's cgroup", pal.sub)),
        Line::from(s(
            "system units use sudo -n (needs a sudoers rule)",
            pal.sub,
        )),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}
