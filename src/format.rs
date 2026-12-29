//! Numbers as people read them. Unknown values are a dash, never zero.

pub const DASH: &str = "–";

/// Decimal places shrink as the number grows, so columns stay narrow.
/// Sizes are powers of 1024, matching Activity Monitor.
pub fn bytes(value: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = value.abs();
    let mut unit = 0;
    while size >= 1000.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    let sign = if value < 0.0 { "−" } else { "" };
    let places = if unit < 2 || size >= 100.0 { 0 } else { 1 };
    format!("{sign}{size:.places$} {}", UNITS[unit])
}

pub fn size(value: Option<u64>) -> String {
    value.map_or_else(|| DASH.into(), |v| bytes(v as f64))
}

pub fn rate(value: Option<f64>) -> String {
    value.map_or_else(|| DASH.into(), |v| format!("{}/s", bytes(v)))
}

/// Storage is sold and shown by Finder in powers of 1000.
pub fn storage(value: u64) -> String {
    let gb = value as f64 / 1e9;
    if gb >= 1000.0 {
        format!("{:.2} TB", gb / 1000.0)
    } else {
        format!("{gb:.0} GB")
    }
}

pub fn percent(value: Option<f64>) -> String {
    value.map_or_else(|| DASH.into(), |v| format!("{v:.1}%"))
}

pub fn temperature(value: Option<f32>) -> String {
    value.map_or_else(|| DASH.into(), |v| format!("{v:.0} °C"))
}

pub fn watts(value: Option<f32>) -> String {
    value.map_or_else(
        || DASH.into(),
        |v| {
            let places = if v < 9.95 { 1 } else { 0 };
            format!("{v:.places$} W")
        },
    )
}

pub fn fans(rpm: f32) -> String {
    if rpm < 1.0 {
        "fans off".into()
    } else {
        format!("fans {rpm:.0} rpm")
    }
}

pub fn duration(seconds: i64) -> String {
    let s = seconds.max(0);
    let (d, h, m) = (s / 86400, s / 3600 % 24, s / 60 % 60);
    match (d, h, m) {
        (0, 0, 0) => format!("{s}s"),
        (0, 0, _) => format!("{m}m {:02}s", s % 60),
        (0, _, _) => format!("{h}h {m:02}m"),
        _ => format!("{d}d {h}h"),
    }
}

pub fn date_time(ms: i64) -> String {
    local(ms).map_or_else(|| DASH.into(), |t| t.format("%-d %b %Y, %H:%M").to_string())
}

pub fn local(ms: i64) -> Option<chrono::DateTime<chrono::Local>> {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ms).single()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units() {
        assert_eq!(bytes(0.0), "0 B");
        assert_eq!(bytes(1023.0), "1 KB");
        assert_eq!(bytes(1.5 * 1024.0 * 1024.0), "1.5 MB");
        assert_eq!(bytes(-2.0 * 1024.0 * 1024.0 * 1024.0), "−2.0 GB");
        assert_eq!(size(None), DASH);
        assert_eq!(temperature(Some(87.6)), "88 °C");
        assert_eq!(
            [4.26, 9.96, 52.4].map(|w| watts(Some(w))),
            ["4.3 W", "10 W", "52 W"]
        );
        assert_eq!([0.0, 4120.8].map(fans), ["fans off", "fans 4121 rpm"]);
        assert_eq!(duration(59), "59s");
        assert_eq!(duration(3700), "1h 01m");
    }
}
