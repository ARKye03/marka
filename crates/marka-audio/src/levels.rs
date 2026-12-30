use std::f32::consts::TAU;
use std::num::NonZeroUsize;
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};
use smol::channel::Sender;

pub(crate) const RATE: u32 = 44_100;
/// Samples in one frame at 60 frames a second.
pub(crate) const FRAME: usize = RATE as usize / 60;

const LOWEST: f32 = 50.0;
const HIGHEST: f32 = 10_000.0;
/// Below this the long window is used: bass needs the resolution, treble needs the speed.
const CROSSOVER: f32 = 500.0;
const LONG: usize = 4096;
const SHORT: usize = 1024;

/// Seconds to cover most of the way to a new value.
const RISE: f32 = 0.03;
const FALL: f32 = 0.15;
const GAIN_DOWN: f32 = 0.15;
const GAIN_UP: f32 = 2.0;
const MAX_GAIN: f32 = 100.0;
/// Anything quieter leaves the gain alone, so a pause does not amplify noise.
const FLOOR: f32 = 0.001;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    Keep,
    Stop,
    Start(String),
}

/// `current` is the source being captured now.
pub(crate) fn plan(wanted: bool, default_sink: Option<&str>, current: Option<&str>) -> Plan {
    let source = default_sink
        .filter(|_| wanted)
        .map(|sink| format!("{sink}.monitor"));
    match source {
        Some(s) if Some(s.as_str()) == current => Plan::Keep,
        Some(s) => Plan::Start(s),
        None if current.is_some() => Plan::Stop,
        None => Plan::Keep,
    }
}

struct Spectrum {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    input: Vec<f32>,
    output: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    magnitudes: Vec<f32>,
}

impl Spectrum {
    fn new(len: usize) -> Self {
        let fft = RealFftPlanner::new().plan_fft_forward(len);
        let output = fft.make_output_vec();
        // Hann window, scaled so that a full-scale sine has magnitude 1.
        let window = (0..len)
            .map(|i| (1.0 - (TAU * i as f32 / len as f32).cos()) * 2.0 / len as f32)
            .collect();
        Self {
            window,
            input: fft.make_input_vec(),
            magnitudes: vec![0.0; output.len()],
            scratch: fft.make_scratch_vec(),
            output,
            fft,
        }
    }

    fn update(&mut self, history: &[f32]) {
        let recent = &history[history.len() - self.input.len()..];
        for ((x, s), w) in self.input.iter_mut().zip(recent).zip(&self.window) {
            *x = s * w;
        }
        let done =
            self.fft
                .process_with_scratch(&mut self.input, &mut self.output, &mut self.scratch);
        debug_assert!(done.is_ok());
        for (m, c) in self.magnitudes.iter_mut().zip(&self.output) {
            *m = c.norm();
        }
    }
}

struct Band {
    long: bool,
    bins: RangeInclusive<usize>,
    /// Fractional bin, read by interpolation because a low band can be narrower than one bin.
    center: f32,
    /// Music has less energy the higher the frequency.
    weight: f32,
}

impl Band {
    fn new(n: usize, bars: usize) -> Self {
        let freq = |at: f32| LOWEST * (HIGHEST / LOWEST).powf(at / bars as f32);
        let center = freq(n as f32 + 0.5);
        let long = center < CROSSOVER;
        let bin = |f: f32| f * if long { LONG } else { SHORT } as f32 / RATE as f32;
        Self {
            long,
            bins: bin(freq(n as f32)).ceil() as usize..=bin(freq(n as f32 + 1.0)).floor() as usize,
            center: bin(center),
            weight: (center / 1000.0).sqrt(),
        }
    }

    fn read(&self, magnitudes: &[f32]) -> f32 {
        let below = self.center as usize;
        let part = self.center.fract();
        let center = magnitudes[below] * (1.0 - part) + magnitudes[below + 1] * part;
        let peak = self
            .bins
            .clone()
            .map(|i| magnitudes[i])
            .fold(center, f32::max);
        peak * self.weight
    }
}

fn approach(value: f32, target: f32, dt: f32, time: f32) -> f32 {
    value + (target - value) * (1.0 - (-dt / time).exp())
}

/// Turns mono samples at [`RATE`] into smoothed bars from 0 to 1, low to high frequencies.
pub(crate) struct Analyser {
    history: Vec<f32>,
    long: Spectrum,
    short: Spectrum,
    bands: Vec<Band>,
    levels: Vec<f32>,
    gain: f32,
    due: usize,
    elapsed: usize,
}

impl Analyser {
    pub(crate) fn new(bars: NonZeroUsize) -> Self {
        let bars = bars.get();
        Self {
            history: vec![0.0; LONG],
            long: Spectrum::new(LONG),
            short: Spectrum::new(SHORT),
            bands: (0..bars).map(|n| Band::new(n, bars)).collect(),
            levels: vec![0.0; bars],
            gain: 1.0,
            due: 0,
            elapsed: 0,
        }
    }

    /// Returns a frame once enough samples came in, at most 60 for each second of sound.
    pub(crate) fn push(&mut self, samples: &[f32]) -> Option<Vec<f32>> {
        let recent = &samples[samples.len().saturating_sub(LONG)..];
        self.history.drain(..recent.len());
        self.history.extend(recent.iter().map(|s| {
            if s.is_finite() {
                s.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        }));

        self.elapsed += samples.len();
        self.due += samples.len();
        if self.due < FRAME {
            return None;
        }
        // Carrying the rest keeps the rate steady when fragments are slightly short of a frame.
        self.due = (self.due - FRAME).min(FRAME - 1);
        let dt = std::mem::take(&mut self.elapsed) as f32 / RATE as f32;
        Some(self.frame(dt))
    }

    fn frame(&mut self, dt: f32) -> Vec<f32> {
        self.long.update(&self.history);
        self.short.update(&self.history);
        let raw: Vec<f32> = self
            .bands
            .iter()
            .map(|b| {
                let spectrum = if b.long { &self.long } else { &self.short };
                b.read(&spectrum.magnitudes)
            })
            .collect();

        let peak = raw.iter().copied().fold(0.0, f32::max);
        if peak > FLOOR {
            let target = (1.0 / peak).min(MAX_GAIN);
            let time = if target < self.gain {
                GAIN_DOWN
            } else {
                GAIN_UP
            };
            self.gain = approach(self.gain, target, dt, time);
        }

        for (level, raw) in self.levels.iter_mut().zip(raw) {
            let target = (raw * self.gain).min(1.0);
            let time = if target > *level { RISE } else { FALL };
            *level = approach(*level, target, dt, time).clamp(0.0, 1.0);
        }
        self.levels.clone()
    }
}

pub(crate) fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone)]
pub(crate) struct Request {
    pub id: u64,
    pub bars: NonZeroUsize,
    pub tx: Sender<Vec<f32>>,
}

impl Request {
    /// Replaces a frame that was not read yet.
    pub(crate) fn send(&self, frame: Vec<f32>) {
        let _ = self.tx.force_send(frame);
    }

    pub(crate) fn flatten(&self) {
        self.send(vec![0.0; self.bars.get()]);
    }
}

/// Who wants levels. The newest request wins, and only its own stop ends it.
#[derive(Default)]
pub(crate) struct Demand(Option<Request>);

impl Demand {
    pub(crate) fn start(&mut self, r: Request) {
        self.0 = Some(r);
    }

    pub(crate) fn stop(&mut self, id: u64) {
        self.0.take_if(|r| r.id == id);
    }

    pub(crate) fn current(&self) -> Option<&Request> {
        self.0.as_ref()
    }

    /// Leaves the wave flat instead of frozen while there is nothing to capture.
    pub(crate) fn flatten(&self) {
        if let Some(r) = &self.0 {
            r.flatten();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BARS: NonZeroUsize = NonZeroUsize::new(32).unwrap();

    fn tone(freq: f32, amplitude: f32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| {
                let turns = f64::from(freq) * i as f64 / f64::from(RATE);
                (turns.fract() * std::f64::consts::TAU).sin() as f32 * amplitude
            })
            .collect()
    }

    fn feed(a: &mut Analyser, samples: &[f32]) -> Vec<Vec<f32>> {
        samples.chunks(FRAME).filter_map(|c| a.push(c)).collect()
    }

    fn settled(freq: f32, amplitude: f32) -> Vec<f32> {
        let mut a = Analyser::new(BARS);
        feed(&mut a, &tone(freq, amplitude, RATE as usize * 2))
            .pop()
            .expect("a frame")
    }

    fn loudest(bars: &[f32]) -> usize {
        (0..bars.len())
            .max_by(|&a, &b| bars[a].total_cmp(&bars[b]))
            .unwrap()
    }

    fn assert_in_range(frame: &[f32]) {
        assert_eq!(frame.len(), BARS.get());
        assert!(
            frame
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v)),
            "{frame:?}"
        );
    }

    #[test]
    fn huge_fragment_does_not_panic() {
        let frame = Analyser::new(BARS).push(&tone(440.0, 1.0, 100_000));
        assert_in_range(&frame.expect("a frame"));
    }

    #[test]
    fn tones_raise_the_bar_at_their_frequency() {
        let at = |freq: f32| (32.0 * (freq / 50.0).ln() / 200f32.ln()) as usize;
        for freq in [100.0, 440.0, 1000.0, 5000.0] {
            let frame = settled(freq, 0.5);
            let bar = loudest(&frame);
            assert!(bar.abs_diff(at(freq)) <= 1, "{freq} Hz raised bar {bar}");
            assert!(frame[bar] > 0.5, "{freq} Hz: {frame:?}");
        }
    }

    #[test]
    fn quiet_sound_still_fills_the_wave() {
        let frame = settled(440.0, 0.02);
        assert!(frame[loudest(&frame)] > 0.5, "{frame:?}");
    }

    #[test]
    fn silence_after_sound_falls_to_zero() {
        let mut a = Analyser::new(BARS);
        feed(&mut a, &tone(440.0, 0.8, RATE as usize));
        let last = feed(&mut a, &vec![0.0; RATE as usize * 2]).pop().unwrap();
        assert!(last.iter().all(|&v| v < 0.01), "{last:?}");
    }

    #[test]
    fn output_stays_finite_and_between_zero_and_one() {
        let mut a = Analyser::new(BARS);
        let mut input = tone(60.0, 0.001, RATE as usize);
        input.extend(tone(3000.0, 50.0, RATE as usize / 2));
        input.extend([f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX].repeat(FRAME));
        input.extend(vec![0.0; RATE as usize]);
        input.extend(tone(200.0, 1.0, RATE as usize));
        let frames = feed(&mut a, &input);
        assert!(!frames.is_empty());
        for f in &frames {
            assert_in_range(f);
        }
        assert!(frames.last().unwrap().iter().any(|&v| v > 0.5));
    }

    #[test]
    fn any_bar_count_works() {
        for bars in [1, 2, 7, 500, 3000] {
            let bars = NonZeroUsize::new(bars).unwrap();
            let frame = Analyser::new(bars).push(&tone(440.0, 0.5, 8192)).unwrap();
            assert_eq!(frame.len(), bars.get());
        }
    }

    #[test]
    fn at_most_sixty_frames_a_second() {
        for chunk in [64, 256, FRAME, 1024] {
            let mut a = Analyser::new(BARS);
            let samples = tone(440.0, 0.5, RATE as usize);
            let frames = samples.chunks(chunk).filter_map(|c| a.push(c)).count();
            assert!((40..=60).contains(&frames), "{chunk}: {frames}");
        }
    }

    #[test]
    fn plan_follows_the_default_sink() {
        assert_eq!(plan(false, Some("a"), Some("a.monitor")), Plan::Stop);
        assert_eq!(
            plan(true, Some("b"), Some("a.monitor")),
            Plan::Start("b.monitor".into())
        );
        assert_eq!(plan(true, Some("a"), None), Plan::Start("a.monitor".into()));
        assert_eq!(plan(true, Some("a"), Some("a.monitor")), Plan::Keep);
        assert_eq!(plan(true, None, Some("a.monitor")), Plan::Stop);
        assert_eq!(plan(false, Some("a"), None), Plan::Keep);
        assert_eq!(plan(true, None, None), Plan::Keep);
    }
}
