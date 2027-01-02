const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];

pub fn size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let tenths = |v: f64| (v * 10.).round() / 10.;
    let mut value = bytes as f64 / 1024.;
    let mut unit = 0;
    while tenths(value) >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    format!("{} {}", tenths(value), UNITS[unit])
}

pub fn speed(bytes_per_s: f64) -> String {
    format!("{}/s", size(bytes_per_s.round() as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(1536), "1.5 KiB");
        assert_eq!(size(16 << 30), "16 GiB");
        assert_eq!(size(u64::MAX), "16777216 TiB");
    }

    #[test]
    fn rounding_up_moves_to_the_next_unit() {
        assert_eq!(size((1 << 20) - 1), "1 MiB");
        assert_eq!(speed(1023.7), "1 KiB/s");
    }

    #[test]
    fn speeds() {
        assert_eq!(speed(0.), "0 B/s");
        assert_eq!(speed(1536.), "1.5 KiB/s");
    }
}
