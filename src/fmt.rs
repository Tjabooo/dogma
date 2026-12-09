//! Number and time formatting.

pub fn bytes(n: f64) -> String {
    const U: [&str; 6] = ["B", "K", "M", "G", "T", "P"];
    let mut v = n.max(0.0);
    let mut i = 0;
    while v >= 1000.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{v:.0}{}", U[i])
    } else if v < 10.0 {
        format!("{v:.1}{}", U[i])
    } else {
        format!("{v:.0}{}", U[i])
    }
}

pub fn rate(n: f64) -> String {
    if n < 1.0 {
        return "0".into();
    }
    format!("{}/s", bytes(n))
}

/// Megabit per second, how links and VPN servers are sized.
pub fn mbit(bytes_per_s: f64) -> String {
    let m = bytes_per_s * 8.0 / 1e6;
    if m >= 100.0 {
        format!("{m:.0} Mb/s")
    } else if m >= 10.0 {
        format!("{m:.1} Mb/s")
    } else {
        format!("{m:.2} Mb/s")
    }
}

pub fn dur(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    let (d, h, m) = (s / 86400, (s % 86400) / 3600, (s % 3600) / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{s}s")
    }
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn ago(ts: i64) -> String {
    dur((now() - ts) as f64)
}

/// Local time of a unix timestamp: (year, month, day, hour, min, sec).
pub fn local(ts: i64) -> (i32, u32, u32, u32, u32, u32) {
    let t = ts as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: valid pointers; localtime_r is thread-safe.
    unsafe { libc::localtime_r(&t, &mut tm) };
    (
        tm.tm_year + 1900,
        (tm.tm_mon + 1) as u32,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
        tm.tm_sec as u32,
    )
}

/// "21:04" today, "12-08 21:04" otherwise.
pub fn stamp(ts: i64) -> String {
    let (_, mo, d, h, m, _) = local(ts);
    let (_, tmo, td, ..) = local(now());
    if (mo, d) == (tmo, td) {
        format!("{h:02}:{m:02}")
    } else {
        format!("{mo:02}-{d:02} {h:02}:{m:02}")
    }
}

pub fn clock() -> String {
    let (_, _, _, h, m, s) = local(now());
    format!("{h:02}:{m:02}:{s:02}")
}

/// Cut to `n` display chars with an ellipsis.
pub fn cut(s: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn pad(s: &str, n: usize) -> String {
    let c = cut(s, n);
    let len = c.chars().count();
    format!("{c}{}", " ".repeat(n.saturating_sub(len)))
}

pub fn lpad(s: &str, n: usize) -> String {
    let c = cut(s, n);
    let len = c.chars().count();
    format!("{}{c}", " ".repeat(n.saturating_sub(len)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(bytes(0.0), "0B");
        assert_eq!(bytes(1536.0), "1.5K");
        assert_eq!(bytes(33458348032.0), "31G");
        assert_eq!(dur(91331.0), "1d 1h");
        assert_eq!(dur(3700.0), "1h 1m");
        assert_eq!(cut("abcdef", 4), "abc…");
        assert_eq!(pad("ab", 4), "ab  ");
        assert_eq!(lpad("ab", 4), "  ab");
    }
}
