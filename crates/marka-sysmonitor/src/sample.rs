use std::{collections::BTreeMap, fs, io, path::PathBuf, time::Instant};

#[derive(Debug, Clone)]
pub struct Roots {
    pub proc: PathBuf,
    pub sys: PathBuf,
}

impl Default for Roots {
    fn default() -> Self {
        Self {
            proc: "/proc".into(),
            sys: "/sys".into(),
        }
    }
}

/// Ticks since boot. All zero for a core that is offline.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CpuTicks {
    pub busy: u64,
    pub idle: u64,
}

/// In bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
}

#[derive(Debug, Clone)]
pub struct Raw {
    /// The total, then core `n` at `n + 1`.
    pub cpus: Vec<CpuTicks>,
    pub mem: Memory,
    /// Received and sent bytes by interface.
    pub net: BTreeMap<String, (u64, u64)>,
    pub at: Instant,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sample {
    /// From 0 to 1.
    pub cpu: f32,
    /// From 0 to 1, by core number. An offline core is 0.
    pub cores: Vec<f32>,
    pub mem: Memory,
    /// In bytes per second.
    pub down: f64,
    /// In bytes per second.
    pub up: f64,
}

pub fn read(roots: &Roots, at: Instant) -> io::Result<Raw> {
    let proc = |name: &str| fs::read_to_string(roots.proc.join(name));
    let class = roots.sys.join("class/net");
    Ok(Raw {
        cpus: cpus(&proc("stat")?).ok_or_else(|| invalid("no CPU total in stat"))?,
        mem: memory(&proc("meminfo")?).ok_or_else(|| invalid("no memory figures in meminfo"))?,
        net: real_cards(interfaces(&proc("net/dev")?), |name| {
            class.join(name).join("device").exists()
        }),
        at,
    })
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

fn cpus(stat: &str) -> Option<Vec<CpuTicks>> {
    let mut total = None;
    let mut cores = Vec::new();
    for line in stat.lines() {
        let Some((name, fields)) = line.split_once(' ') else {
            continue;
        };
        let Some(core) = name.strip_prefix("cpu") else {
            continue;
        };
        if core.is_empty() {
            total = Some(ticks(fields)?);
        } else if let Ok(core) = core.parse::<usize>() {
            if cores.len() <= core {
                cores.resize(core + 1, CpuTicks::default());
            }
            cores[core] = ticks(fields)?;
        }
    }
    cores.insert(0, total?);
    Some(cores)
}

fn ticks(fields: &str) -> Option<CpuTicks> {
    // The kernel already counts the guest fields after steal in user and nice.
    let fields: Vec<u64> = fields
        .split_whitespace()
        .take(8)
        .map(|f| f.parse().ok())
        .collect::<Option<_>>()?;
    let idle = fields.iter().skip(3).take(2).sum();
    Some(CpuTicks {
        busy: fields.iter().sum::<u64>() - idle,
        idle,
    })
}

fn memory(meminfo: &str) -> Option<Memory> {
    let bytes = |key: &str| {
        let value = meminfo
            .lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))?;
        let kib: u64 = value.split_whitespace().next()?.parse().ok()?;
        Some(kib * 1024)
    };
    let total = bytes("MemTotal")?;
    let swap_total = bytes("SwapTotal").unwrap_or(0);
    Some(Memory {
        total,
        used: total.saturating_sub(bytes("MemAvailable")?),
        swap_total,
        swap_used: swap_total.saturating_sub(bytes("SwapFree").unwrap_or(0)),
    })
}

fn interfaces(net_dev: &str) -> BTreeMap<String, (u64, u64)> {
    net_dev
        .lines()
        .filter_map(|line| {
            let (name, counters) = line.rsplit_once(':')?;
            let mut counters = counters.split_whitespace();
            let down = counters.next()?.parse().ok()?;
            let up = counters.nth(7)?.parse().ok()?;
            Some((name.trim().to_owned(), (down, up)))
        })
        .collect()
}

/// Cards only: VPN and container traffic also goes through one and would count twice.
/// With no card at all, as inside a container, every interface but `lo` counts.
fn real_cards(
    mut net: BTreeMap<String, (u64, u64)>,
    has_device: impl Fn(&str) -> bool,
) -> BTreeMap<String, (u64, u64)> {
    net.remove("lo");
    if net.keys().any(|name| has_device(name)) {
        net.retain(|name, _| has_device(name));
    }
    net
}

pub fn between(before: &Raw, after: &Raw) -> Sample {
    let mut usages = after
        .cpus
        .iter()
        .enumerate()
        .map(|(i, now)| before.cpus.get(i).map_or(0., |before| usage(*before, *now)));
    let cpu = usages.next().unwrap_or(0.);
    let cores = usages.collect();

    let (mut down, mut up) = (0, 0);
    for (name, now) in &after.net {
        if let Some(before) = before.net.get(name) {
            down += now.0.saturating_sub(before.0);
            up += now.1.saturating_sub(before.1);
        }
    }
    let secs = after.at.saturating_duration_since(before.at).as_secs_f64();
    let rate = |bytes: u64| if secs > 0. { bytes as f64 / secs } else { 0. };

    Sample {
        cpu,
        cores,
        mem: after.mem,
        down: rate(down),
        up: rate(up),
    }
}

fn usage(before: CpuTicks, after: CpuTicks) -> f32 {
    // A core that just came online would show its average since boot.
    if before == CpuTicks::default() {
        return 0.;
    }
    let busy = after.busy.saturating_sub(before.busy);
    let total = busy + after.idle.saturating_sub(before.idle);
    if total == 0 {
        return 0.;
    }
    (busy as f64 / total as f64) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::Path, time::Duration};
    use tempfile::TempDir;

    const STAT: &str = "cpu  100 0 100 700 100 0 0 0\ncpu0 100 0 100 700 100 0 0 0\nintr 1\n";
    const MEMINFO: &str = "MemTotal: 1000 kB\nMemFree: 100 kB\nMemAvailable: 400 kB\n\
                           SwapTotal: 0 kB\nSwapFree: 0 kB\n";

    struct Machine {
        dir: TempDir,
        roots: Roots,
        start: Instant,
    }

    impl Machine {
        fn new() -> Self {
            let dir = TempDir::new().unwrap();
            let roots = Roots {
                proc: dir.path().join("proc"),
                sys: dir.path().join("sys"),
            };
            let machine = Self {
                dir,
                roots,
                start: Instant::now(),
            };
            machine.stat(STAT);
            machine.meminfo(MEMINFO);
            machine.net(&[]);
            machine
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn stat(&self, text: &str) {
            self.write("proc/stat", text);
        }

        fn meminfo(&self, text: &str) {
            self.write("proc/meminfo", text);
        }

        fn net(&self, cards: &[(&str, u64, u64)]) {
            let mut text = String::from(
                "Inter-|   Receive                                                |  Transmit\n \
                 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n",
            );
            for (name, down, up) in cards {
                text += &format!("{name:>6}: {down} 1 2 3 4 5 6 7 {up} 1 2 3 4 5 6 7\n");
            }
            self.write("proc/net/dev", &text);
        }

        fn card(&self, name: &str) {
            let path = Path::new("class/net").join(name).join("device");
            fs::create_dir_all(self.roots.sys.join(path)).unwrap();
        }

        fn read(&self, secs: u64) -> Raw {
            read(&self.roots, self.start + Duration::from_secs(secs)).unwrap()
        }
    }

    fn names(raw: &Raw) -> Vec<&str> {
        raw.net.keys().map(String::as_str).collect()
    }

    #[test]
    fn cpu_from_ticks() {
        let machine = Machine::new();
        let before = machine.read(0);
        machine.stat("cpu  150 0 150 800 100 0 0 0\ncpu0 150 0 150 800 100 0 0 0\n");
        let after = machine.read(1);
        let sample = between(&before, &after);
        assert_eq!(sample.cpu, 0.5);
        assert_eq!(sample.cores, [0.5]);
        assert_eq!(between(&after, &after).cpu, 0.);
    }

    #[test]
    fn iowait_is_idle_and_guest_time_counts_once() {
        let machine = Machine::new();
        machine.stat("cpu  10 10 10 10 10 10 10 10 0 0\n");
        let before = machine.read(0);
        machine.stat("cpu  20 20 20 30 30 20 20 20 10 10\n");
        assert_eq!(between(&before, &machine.read(1)).cpu, 0.6);
    }

    #[test]
    fn memory_from_meminfo() {
        let mem = Machine::new().read(0).mem;
        assert_eq!(
            mem,
            Memory {
                total: 1_024_000,
                used: 614_400,
                swap_total: 0,
                swap_used: 0,
            }
        );
    }

    #[test]
    fn swap_in_use() {
        let machine = Machine::new();
        machine.meminfo(
            "MemTotal: 1000 kB\nMemAvailable: 400 kB\nSwapTotal: 50 kB\nSwapFree: 20 kB\n",
        );
        let raw = machine.read(0);
        assert_eq!(raw.mem.swap_total, 51_200);
        assert_eq!(raw.mem.swap_used, 30_720);
        assert_eq!(between(&raw, &raw).mem, raw.mem);
    }

    #[test]
    fn network_counts_real_cards() {
        let machine = Machine::new();
        machine.net(&[
            ("lo", 1, 2),
            ("docker0", 3, 4),
            ("wg0", 5, 6),
            ("eth0", 7, 8),
        ]);
        assert_eq!(names(&machine.read(0)), ["docker0", "eth0", "wg0"]);
        machine.card("eth0");
        let raw = machine.read(0);
        assert_eq!(names(&raw), ["eth0"]);
        assert_eq!(raw.net["eth0"], (7, 8));
    }

    #[test]
    fn network_speed() {
        let machine = Machine::new();
        machine.net(&[("eth0", 1_000, 500), ("wlan0", 10, 10)]);
        let before = machine.read(0);
        machine.net(&[("eth0", 2_001_000, 1_000_500), ("wlan0", 30, 30)]);
        let sample = between(&before, &machine.read(2));
        assert_eq!(sample.down, 1_000_010.);
        assert_eq!(sample.up, 500_010.);
    }

    #[test]
    fn restarted_or_changed_cards_add_nothing() {
        let machine = Machine::new();
        machine.net(&[("eth0", 9_000, 9_000), ("gone", 9_000, 9_000)]);
        let before = machine.read(0);
        machine.net(&[("eth0", 10, 10), ("new", 9_000, 9_000)]);
        let sample = between(&before, &machine.read(1));
        assert_eq!((sample.down, sample.up), (0., 0.));
    }

    #[test]
    fn no_time_between_reads_gives_no_speed() {
        let machine = Machine::new();
        machine.net(&[("eth0", 0, 0)]);
        let before = machine.read(0);
        machine.net(&[("eth0", 10, 10)]);
        let sample = between(&before, &machine.read(0));
        assert_eq!((sample.down, sample.up), (0., 0.));
    }

    #[test]
    fn core_count_changes() {
        let machine = Machine::new();
        machine.stat("cpu 0 0 0 0\ncpu0 100 0 0 100\ncpu1 100 0 0 100\ncpu2 100 0 0 100\n");
        let all = machine.read(0);
        machine.stat("cpu 0 0 0 0\ncpu0 100 0 0 200\ncpu2 200 0 0 100\n");
        let middle_off = machine.read(1);
        machine.stat("cpu 0 0 0 0\ncpu0 200 0 0 200\n");
        let one_left = machine.read(2);

        assert_eq!(between(&all, &middle_off).cores, [0., 0., 1.]);
        assert_eq!(between(&middle_off, &all).cores, [0., 0., 0.]);
        assert_eq!(between(&all, &one_left).cores, [0.5]);
        assert_eq!(between(&one_left, &all).cores, [0., 0., 0.]);
    }

    #[test]
    fn unreadable_figures_are_errors() {
        let machine = Machine::new();
        let fails = |machine: &Machine| read(&machine.roots, machine.start).is_err();
        machine.stat("intr 1\n");
        assert!(fails(&machine));
        machine.stat(STAT);
        machine.meminfo("MemTotal: 1000 kB\n");
        assert!(fails(&machine));
        machine.meminfo(MEMINFO);
        assert!(!fails(&machine));
        fs::remove_file(machine.roots.proc.join("net/dev")).unwrap();
        assert!(fails(&machine));
    }
}
