use std::io;
use std::path::Path;

pub const SYS_ROOT: &str = "/sys/class/backlight";

#[derive(Clone, Debug, PartialEq)]
pub struct Backlight {
    pub name: String,
    pub max: u32,
}

fn read_u32(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

impl Backlight {
    pub fn find(root: &Path) -> Option<Backlight> {
        let mut names: Vec<String> = std::fs::read_dir(root)
            .ok()?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        names.sort();
        names.into_iter().find_map(|name| {
            let max = read_u32(&root.join(&name).join("max_brightness"))?;
            (max > 0).then_some(Backlight { name, max })
        })
    }

    pub fn read(&self, root: &Path) -> io::Result<u32> {
        read_u32(&root.join(&self.name).join("brightness"))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid brightness"))
    }

    pub fn to_fraction(&self, raw: u32) -> f32 {
        raw as f32 / self.max as f32
    }

    pub fn to_raw(&self, f: f32) -> u32 {
        if f.is_nan() || f <= 0.0 {
            return 0;
        }
        let raw = (f.min(1.0) * self.max as f32).round() as u32;
        raw.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_reads() {
        let d = tempfile::tempdir().unwrap();
        let b = d.path().join("intel_backlight");
        std::fs::create_dir(&b).unwrap();
        std::fs::write(b.join("max_brightness"), "19393\n").unwrap();
        std::fs::write(b.join("brightness"), "9696\n").unwrap();
        let bl = Backlight::find(d.path()).unwrap();
        assert_eq!(
            bl,
            Backlight {
                name: "intel_backlight".into(),
                max: 19393
            }
        );
        assert_eq!(bl.read(d.path()).unwrap(), 9696);
    }

    #[test]
    fn none_without_devices() {
        assert!(Backlight::find(tempfile::tempdir().unwrap().path()).is_none());
    }

    #[test]
    fn fraction_math() {
        let bl = Backlight {
            name: "x".into(),
            max: 200,
        };
        assert_eq!(bl.to_raw(0.5), 100);
        assert_eq!(bl.to_raw(1.7), 200);
        assert_eq!(bl.to_raw(0.001), 1);
        assert_eq!(bl.to_raw(0.0), 0);
        assert!((bl.to_fraction(50) - 0.25).abs() < 1e-6);
    }
}
