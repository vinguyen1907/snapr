//! System monitor values: arithmetic and wording. Reading them is the platform's job.

use std::time::Duration;

/// How far back the CPU chart goes.
pub const WINDOW: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pressure {
    #[default]
    Normal,
    Warning,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Battery {
    pub percent: f32,
    pub charging: bool,
    pub plugged_in: bool,
}

/// The latest reading. `None` means this Mac does not report the value.
#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub chip: String,
    /// Busy fraction, 0 to 1.
    pub cpu: f32,
    pub cores: Vec<f32>,
    pub mem_used: u64,
    pub mem_total: u64,
    pub pressure: Pressure,
    pub gpu: Option<f32>,
    /// Hottest chip sensor, degrees Celsius.
    pub temp: Option<f32>,
    pub net_down: f64,
    pub net_up: f64,
    pub disk_free: u64,
    pub battery: Option<Battery>,
}

/// Cumulative busy and total ticks of one core.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ticks {
    pub busy: u32,
    pub total: u32,
}

/// Busy fraction of each core between two readings, and overall. The counters are 32 bits
/// and wrap. `None` if the readings are not comparable or no time passed.
pub fn cpu_usage(old: &[Ticks], new: &[Ticks]) -> Option<(f32, Vec<f32>)> {
    if old.len() != new.len() {
        return None;
    }
    let deltas: Vec<(u32, u32)> = old
        .iter()
        .zip(new)
        .map(|(o, n)| (n.busy.wrapping_sub(o.busy), n.total.wrapping_sub(o.total)))
        .collect();
    let part = |busy: u64, total: u64| {
        if total == 0 { 0.0 } else { (busy as f32 / total as f32).clamp(0.0, 1.0) }
    };
    let busy: u64 = deltas.iter().map(|d| u64::from(d.0)).sum();
    let total: u64 = deltas.iter().map(|d| u64::from(d.1)).sum();
    (total > 0).then(|| {
        let cores = deltas.iter().map(|d| part(d.0.into(), d.1.into())).collect();
        (part(busy, total), cores)
    })
}

/// CPU readings of the last [`WINDOW`], oldest first. Readings carry their time because the
/// interval between them changes.
#[derive(Debug, Default)]
pub struct History {
    points: Vec<(Duration, f32)>,
}

impl History {
    pub fn push(&mut self, now: Duration, value: f32) {
        // A clock set backwards would leave points in the future.
        self.points.retain(|(t, _)| *t < now && now - *t <= WINDOW);
        self.points.push((now, value));
    }

    /// `(x, value)` with x from 0 (a window ago) to 1 (now).
    pub fn plot(&self, now: Duration) -> Vec<(f32, f32)> {
        self.points
            .iter()
            .filter_map(|(t, v)| {
                let age = now.saturating_sub(*t).as_secs_f32() / WINDOW.as_secs_f32();
                (age <= 1.0).then_some((1.0 - age, *v))
            })
            .collect()
    }
}

/// Decimal units, as Finder shows them: `0 KB`, `812 KB`, `1.4 MB`, `312 GB`.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut v = n as f64 / 1000.0;
    let mut unit = 0;
    while v >= 999.5 && unit + 1 < UNITS.len() {
        v /= 1000.0;
        unit += 1;
    }
    if unit > 0 && v < 9.95 {
        format!("{v:.1} {}", UNITS[unit])
    } else {
        format!("{v:.0} {}", UNITS[unit])
    }
}

/// Memory in binary gigabytes, the way RAM is sold: 32 GB is 2^35 bytes.
pub fn mem_gb(n: u64) -> f32 {
    n as f32 / (1u64 << 30) as f32
}

/// A word for the chip temperature, and whether it deserves attention.
pub fn temp_word(c: f32) -> (&'static str, bool) {
    match c {
        c if c < 60.0 => ("Cool", false),
        c if c < 85.0 => ("Warm", false),
        c if c < 100.0 => ("Hot", true),
        _ => ("Very hot", true),
    }
}

/// Position of a temperature on the gauge, which runs from 20 to 110 degrees.
pub fn temp_fraction(c: f32) -> f32 {
    ((c - 20.0) / 90.0).clamp(0.0, 1.0)
}

/// Sensors without a probe report nonsense such as -9202.
pub fn plausible_temp(c: f64) -> bool {
    c > 0.0 && c < 130.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(busy: u32, total: u32) -> Ticks {
        Ticks { busy, total }
    }

    #[test]
    fn cpu_usage_per_core_and_overall_across_a_wrap() {
        let old = [t(100, 1000), t(u32::MAX - 9, u32::MAX - 49)];
        let new = [t(125, 1100), t(40, 50)];
        let (all, cores) = cpu_usage(&old, &new).unwrap();
        assert_eq!(cores, [0.25, 0.5]);
        assert_eq!(all, 0.375);
        assert_eq!(cpu_usage(&old, &old), None);
        assert_eq!(cpu_usage(&old[..1], &new), None);
    }

    #[test]
    fn history_drops_old_points_and_survives_clock_changes() {
        let s = Duration::from_secs;
        let mut h = History::default();
        for i in 0..100 {
            h.push(s(1000 + i), i as f32);
        }
        let p = h.plot(s(1099));
        assert_eq!(p.len(), 61);
        assert_eq!((p[0], p[60]), ((0.0, 39.0), (1.0, 99.0)));
        h.push(s(500), 7.0);
        assert_eq!(h.plot(s(500)), [(1.0, 7.0)]);
    }

    #[test]
    fn units_read_naturally() {
        assert_eq!(bytes(0), "0 KB");
        assert_eq!(bytes(812_000), "812 KB");
        assert_eq!(bytes(999_900), "1.0 MB");
        assert_eq!(bytes(1_440_000), "1.4 MB");
        assert_eq!(bytes(312_000_000_000), "312 GB");
        assert_eq!(mem_gb(34_359_738_368), 32.0);
    }

    #[test]
    fn temperatures() {
        assert!(!plausible_temp(-9202.9) && !plausible_temp(-1.0) && plausible_temp(36.5));
        assert_eq!(temp_word(45.0), ("Cool", false));
        assert_eq!(temp_word(95.0), ("Hot", true));
        assert_eq!((temp_fraction(0.0), temp_fraction(65.0), temp_fraction(200.0)), (0.0, 0.5, 1.0));
    }
}
