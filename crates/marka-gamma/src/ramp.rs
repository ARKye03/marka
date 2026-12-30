// Tanner Helland blackbody approximation, same as Morghulis Gamma.vala.
pub fn kelvin_to_rgb(temp: u16) -> [f64; 3] {
    let t = f64::from(temp) / 100.0;
    let red = if t <= 66.0 {
        255.0
    } else {
        329.698727446 * (t - 60.0).powf(-0.1332047592)
    };
    let green = if t <= 66.0 {
        99.4708025861 * t.ln() - 161.1195681661
    } else {
        288.1221695283 * (t - 60.0).powf(-0.0755148492)
    };
    let blue = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        138.5177312231 * (t - 10.0).ln() - 305.0447927307
    };
    [red, green, blue].map(|c| c.clamp(0.0, 255.0) / 255.0)
}

pub fn ramp(size: u32, temp: u16) -> Vec<u16> {
    scaled_ramp(size, kelvin_to_rgb(temp))
}

pub(crate) fn neutral_ramp(size: u32) -> Vec<u16> {
    scaled_ramp(size, [1.0; 3])
}

fn scaled_ramp(size: u32, rgb: [f64; 3]) -> Vec<u16> {
    let n = size as usize;
    let mut out = Vec::with_capacity(3 * n);
    for c in rgb {
        for i in 0..n {
            let v = if n > 1 {
                (i as f64 / (n - 1) as f64 * c * 65535.0).round() as u16
            } else {
                0
            };
            out.push(v);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01)
    }

    #[test]
    fn rgb_6500() {
        assert!(close(kelvin_to_rgb(6500), [1.0, 0.9965, 0.9805]));
    }

    #[test]
    fn rgb_4000() {
        assert!(close(kelvin_to_rgb(4000), [1.0, 0.8071, 0.6513]));
    }

    #[test]
    fn rgb_2500() {
        assert!(close(kelvin_to_rgb(2500), [1.0, 0.6238, 0.2748]));
    }

    #[test]
    fn ramp_layout() {
        let r = ramp(256, 6500);
        assert_eq!(r.len(), 768);
        assert_eq!(r[0], 0);
        assert_eq!(r[255], 65535);
        assert!((r[511] as f64 - 0.9965 * 65535.).abs() < 0.01 * 65535.);
    }

    #[test]
    fn neutral_ramp_is_identity() {
        let one: Vec<u16> = (0..=255).map(|i| i * 257).collect();
        assert_eq!(neutral_ramp(256), one.repeat(3));
    }

    #[test]
    fn ramp_size_one_is_zero() {
        assert_eq!(ramp(1, 4000), vec![0, 0, 0]);
    }
}
