use marka_settings::PickerFormat;

pub fn format(rgb: [u8; 3], f: PickerFormat) -> String {
    let [r, g, b] = rgb;
    match f {
        PickerFormat::Hex => format!("#{r:02x}{g:02x}{b:02x}"),
        PickerFormat::Rgb => format!("rgb({r}, {g}, {b})"),
        PickerFormat::Hsl => {
            let (h, s, l) = hsl(rgb);
            format!("hsl({h}, {s}%, {l}%)")
        }
    }
}

fn hsl(rgb: [u8; 3]) -> (u16, u16, u16) {
    let [r, g, b] = rgb.map(|c| c as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let l = (max + min) / 2.0;
    if d == 0.0 {
        return (0, 0, (l * 100.0).round() as u16);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0) * 60.0
    } else if max == g {
        ((b - r) / d + 2.0) * 60.0
    } else {
        ((r - g) / d + 4.0) * 60.0
    };
    // 359.8 rounds to 360, which must read as 0
    (
        (h.round() as u16) % 360,
        (s * 100.0).round() as u16,
        (l * 100.0).round() as u16,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(format([195, 158, 136], PickerFormat::Hex), "#c39e88");
        assert_eq!(
            format([195, 158, 136], PickerFormat::Rgb),
            "rgb(195, 158, 136)"
        );
        assert_eq!(
            format([195, 158, 136], PickerFormat::Hsl),
            "hsl(22, 33%, 65%)"
        );
    }

    #[test]
    fn hsl_greys_and_primaries() {
        assert_eq!(
            format([128, 128, 128], PickerFormat::Hsl),
            "hsl(0, 0%, 50%)"
        );
        assert_eq!(format([255, 0, 0], PickerFormat::Hsl), "hsl(0, 100%, 50%)");
        assert_eq!(
            format([0, 0, 255], PickerFormat::Hsl),
            "hsl(240, 100%, 50%)"
        );
        assert_eq!(format([255, 0, 1], PickerFormat::Hsl), "hsl(0, 100%, 50%)");
    }

    #[test]
    fn hsl_green_and_blue_max() {
        assert_eq!(
            format([0, 255, 0], PickerFormat::Hsl),
            "hsl(120, 100%, 50%)"
        );
        assert_eq!(
            format([0, 128, 255], PickerFormat::Hsl),
            "hsl(210, 100%, 50%)"
        );
    }
}
