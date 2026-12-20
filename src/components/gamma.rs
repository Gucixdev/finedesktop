//! Colour temperature and gamma ramps: the arithmetic of night light, with no hardware in it. `compositor_drm.rs` writes the
//! ramps to the screens, `handlers/gamma.rs` takes them from clients such as gammastep and wlsunset.

/// Neutral white: the temperature at which a screen is left alone.
pub const DAY_K: f64 = 6500.0;

/// The factors (0 to 1) for red, green and blue that turn white into the light of a black body at `kelvin`: Tanner Helland's
/// fit of the Planckian locus (1000 to 40000 K), divided by its value at 6500 K so that 6500 K is exactly neutral. Below 6500 K
/// blue falls first, then green; above it red and green fall and blue stays full.
pub fn white_point(kelvin: f64) -> [f64; 3] {
    fn raw(k: f64) -> [f64; 3] {
        let t = k.clamp(1000.0, 40000.0) / 100.0;
        let r = if t <= 66.0 { 255.0 } else { 329.698727446 * (t - 60.0).powf(-0.1332047592) };
        let g = if t <= 66.0 { 99.4708025861 * t.ln() - 161.1195681661 } else { 288.1221695283 * (t - 60.0).powf(-0.0755148492) };
        let b = if t >= 66.0 { 255.0 } else if t <= 19.0 { 0.0 } else { 138.5177312231 * (t - 10.0).ln() - 305.0447927307 };
        [r, g, b].map(|c| c.clamp(0.0, 255.0) / 255.0)
    }
    let (day, now) = (raw(DAY_K), raw(kelvin));
    [0, 1, 2].map(|i| (now[i] / day[i]).clamp(0.0, 1.0))
}

/// The three ramps (red, green, blue) of `size` entries each: a straight line from 0 to the factor times 65535.
pub fn ramp(size: usize, factor: [f64; 3]) -> [Vec<u16>; 3] {
    let last = size.max(2) - 1;
    factor.map(|f| (0..size).map(|i| (i as f64 / last as f64 * f * 65535.0).round() as u16).collect())
}

/// `HH:MM` as minutes after midnight.
pub fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// How far into the night `now` is, 0 (day) to 1 (full night). The night runs from `start` to `end` (minutes after midnight,
/// across midnight when `end` is the smaller), fades in over the first `fade` minutes and out over the last `fade`.
fn night_fraction(now: u32, start: u32, end: u32, fade: u32) -> f64 {
    const DAY: u32 = 1440;
    let since = (now % DAY + DAY - start % DAY) % DAY;
    let len = (end % DAY + DAY - start % DAY) % DAY;
    if len == 0 || since >= len {
        return 0.0;
    }
    let fade = fade.min(len / 2) as f64;
    if fade == 0.0 {
        return 1.0;
    }
    (since as f64 / fade).min((len - since) as f64 / fade).clamp(0.0, 1.0)
}

/// What the built-in night light wants at `now`: `off` is neutral, `on` is `night_k` all day, `auto` follows the clock.
pub fn kelvin_at(mode: &str, now: u32, start: u32, end: u32, fade: u32, night_k: f64) -> f64 {
    match mode {
        "on" => night_k,
        "auto" => DAY_K + (night_k - DAY_K) * night_fraction(now, start, end, fade),
        _ => DAY_K,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With `FD_ORACLE_NIGHT=file` (lean4/run): the lines `oracle night` of the Lean model prints (the fraction in millionths).
    #[test]
    fn oracle_night() {
        let Some(path) = std::env::var_os("FD_ORACLE_NIGHT") else { return };
        let mut out = String::new();
        for (start, end, fade) in [(1320u32, 360u32, 60u32), (0, 720, 0), (600, 600, 30), (60, 120, 100), (1380, 60, 10), (1500, 1450, 15)] {
            for now in (0..1440u32).step_by(7).chain([0, 1439, 1440, 2879]) {
                out += &format!("night {start} {end} {fade} {now} -> {}\n", (night_fraction(now, start, end, fade) * 1e6).round() as i64);
            }
        }
        std::fs::write(path, out).unwrap();
    }


    #[test]
    fn daylight_is_left_alone_and_warm_light_loses_blue_first() {
        assert_eq!(white_point(6500.0), [1.0, 1.0, 1.0]);
        let w = white_point(4000.0);
        assert_eq!(w[0], 1.0);
        assert!((0.75..0.85).contains(&w[1]) && (0.6..0.7).contains(&w[2]), "{w:?}");
        let c = white_point(2000.0);
        assert!(c[1] < w[1] && c[2] < w[2], "colder is redder: {c:?}");
        let b = white_point(9000.0);
        assert!(b[0] < 1.0 && b[1] < 1.0 && b[2] == 1.0, "a bluer light keeps its blue: {b:?}");
    }

    #[test]
    fn a_ramp_is_a_straight_line_to_its_factor() {
        let [r, g, b] = ramp(256, [1.0, 0.5, 0.0]);
        assert_eq!((r[0], r[255], g[255], b[255]), (0, 65535, 32768, 0));
        assert!(r.windows(2).all(|w| w[0] <= w[1]));
        assert!(ramp(0, [1.0; 3])[0].is_empty());
        assert_eq!(ramp(1, [1.0; 3])[0], vec![0]);
    }

    #[test]
    fn times_parse_and_bad_ones_do_not() {
        assert_eq!(parse_hhmm("20:00"), Some(1200));
        assert_eq!(parse_hhmm(" 7:05 "), Some(425));
        assert_eq!((parse_hhmm("24:00"), parse_hhmm("12:60"), parse_hhmm("noon"), parse_hhmm("12")), (None, None, None, None));
    }

    #[test]
    fn the_night_crosses_midnight_and_fades_at_both_ends() {
        let (start, end, fade) = (20 * 60, 7 * 60, 30);
        let at = |h: u32, m: u32| kelvin_at("auto", h * 60 + m, start, end, fade, 3500.0);
        assert_eq!(at(12, 0), DAY_K);
        assert_eq!(at(19, 59), DAY_K);
        assert_eq!(at(20, 0), DAY_K, "the fade starts from day");
        assert!((at(20, 15) - 5000.0).abs() < 1.0, "half way in: {}", at(20, 15));
        assert_eq!(at(21, 0), 3500.0);
        assert_eq!(at(3, 0), 3500.0);
        assert!((at(6, 45) - 5000.0).abs() < 1.0);
        assert_eq!(at(7, 0), DAY_K);
        assert_eq!(kelvin_at("on", 12 * 60, start, end, fade, 3500.0), 3500.0);
        assert_eq!(kelvin_at("off", 3 * 60, start, end, fade, 3500.0), DAY_K);
        assert_eq!(kelvin_at("auto", 3 * 60, 600, 600, fade, 3500.0), DAY_K, "start = end is no night");
        assert_eq!(kelvin_at("auto", 60, 0, 120, 0, 3500.0), 3500.0, "no fade is a step");
    }
}
