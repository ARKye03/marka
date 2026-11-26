use std::ffi::OsString;
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
use lewton::inside_ogg::OggStreamReader;
use marka_notifd::model::SoundReq;

const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SECONDS: usize = 10;
const MAX_CHANNELS: u16 = 8;
const MAX_RATE: u32 = 192_000;
const DEFAULT_NAME: &str = "message";
const WAIT_MARGIN: Duration = Duration::from_secs(1);
const DRAIN: Duration = Duration::from_millis(120);

macro_rules! warn_once {
    ($($arg:tt)*) => {{
        static ONCE: Once = Once::new();
        ONCE.call_once(|| log::warn!($($arg)*));
    }};
}

pub fn data_dirs() -> Vec<PathBuf> {
    compute_data_dirs(
        std::env::var_os("XDG_DATA_HOME"),
        std::env::var_os("XDG_DATA_DIRS"),
        std::env::var_os("HOME"),
    )
}

fn compute_data_dirs(
    data_home: Option<OsString>,
    data_dirs: Option<OsString>,
    home: Option<OsString>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    match data_home.filter(|v| !v.is_empty()) {
        Some(h) => out.push(PathBuf::from(h)),
        None => {
            if let Some(h) = home.filter(|v| !v.is_empty()) {
                out.push(PathBuf::from(h).join(".local/share"));
            }
        }
    }
    let dirs = data_dirs
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| OsString::from("/usr/local/share:/usr/share"));
    out.extend(std::env::split_paths(&dirs).filter(|p| !p.as_os_str().is_empty()));
    out
}

pub fn lookup(name: &str, data_dirs: &[PathBuf]) -> Option<PathBuf> {
    if name.is_empty() || name.contains(['/', '\\', '\0']) || name.starts_with('.') {
        return None;
    }
    data_dirs
        .iter()
        .map(|d| {
            d.join("sounds/freedesktop/stereo")
                .join(format!("{name}.oga"))
        })
        .find(|p| p.is_file())
}

#[derive(Debug)]
pub struct Pcm {
    channels: u16,
    rate: u32,
    samples: Vec<i16>,
}

fn validate_format(channels: u16, rate: u32) -> Result<(), String> {
    if channels == 0 || channels > MAX_CHANNELS {
        return Err(format!("unsupported channel count {channels}"));
    }
    if rate == 0 || rate > MAX_RATE {
        return Err(format!("unsupported sample rate {rate}"));
    }
    Ok(())
}

fn max_samples(channels: u16, rate: u32) -> usize {
    channels as usize * rate as usize * MAX_SECONDS
}

fn decode_reader<R: Read + Seek>(reader: R) -> Result<Pcm, String> {
    let mut ogg = OggStreamReader::new(reader).map_err(|e| e.to_string())?;
    let channels = u16::from(ogg.ident_hdr.audio_channels);
    let rate = ogg.ident_hdr.audio_sample_rate;
    validate_format(channels, rate)?;
    let cap = max_samples(channels, rate);
    let mut samples = Vec::new();
    while let Some(packet) = ogg.read_dec_packet_itl().map_err(|e| e.to_string())? {
        if samples.len() + packet.len() > cap {
            return Err(format!("longer than {MAX_SECONDS}s"));
        }
        samples.extend_from_slice(&packet);
    }
    if samples.len() < channels as usize {
        return Err("no audio data".into());
    }
    Ok(Pcm {
        channels,
        rate,
        samples,
    })
}

pub fn decode_file(path: &Path) -> Result<Pcm, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!("larger than {MAX_FILE_BYTES} bytes"));
    }
    let file = File::open(path).map_err(|e| e.to_string())?;
    catch_unwind(AssertUnwindSafe(|| decode_reader(BufReader::new(file))))
        .unwrap_or_else(|_| Err("decoder panicked".into()))
}

fn remap_channels(src: &[i16], in_ch: usize, out_ch: usize) -> Vec<f32> {
    if in_ch == 0 || out_ch == 0 {
        return Vec::new();
    }
    let scale = 1.0 / 32768.0;
    let frames = src.len() / in_ch;
    let mut out = vec![0.0f32; frames * out_ch];
    for (frame, dst) in src.chunks_exact(in_ch).zip(out.chunks_exact_mut(out_ch)) {
        if in_ch == out_ch {
            for (d, s) in dst.iter_mut().zip(frame) {
                *d = f32::from(*s) * scale;
            }
        } else if out_ch == 1 {
            let sum: f32 = frame.iter().map(|s| f32::from(*s)).sum();
            dst[0] = sum / in_ch as f32 * scale;
        } else if in_ch == 1 {
            let v = f32::from(frame[0]) * scale;
            dst[0] = v;
            dst[1] = v;
        } else {
            for (d, s) in dst.iter_mut().zip(frame) {
                *d = f32::from(*s) * scale;
            }
        }
    }
    out
}

fn resample_linear(src: &[f32], channels: usize, from: u32, to: u32) -> Vec<f32> {
    if from == to || channels == 0 || src.len() < channels {
        return src.to_vec();
    }
    let frames = src.len() / channels;
    let out_frames = ((frames as u64 * u64::from(to)).div_ceil(u64::from(from))) as usize;
    let ratio = f64::from(from) / f64::from(to);
    let mut out = Vec::with_capacity(out_frames * channels);
    for i in 0..out_frames {
        let pos = i as f64 * ratio;
        let i0 = (pos as usize).min(frames - 1);
        let i1 = (i0 + 1).min(frames - 1);
        let frac = (pos - i0 as f64) as f32;
        for c in 0..channels {
            let a = src[i0 * channels + c];
            let b = src[i1 * channels + c];
            out.push(a + (b - a) * frac);
        }
    }
    out
}

fn prepare(pcm: &Pcm, out_ch: u16, out_rate: u32) -> Result<Vec<f32>, String> {
    if out_ch == 0 || out_ch > 64 || out_rate == 0 || out_rate > 768_000 {
        return Err(format!("unsupported device format {out_ch}ch {out_rate}Hz"));
    }
    let remapped = remap_channels(&pcm.samples, pcm.channels as usize, out_ch as usize);
    Ok(resample_linear(
        &remapped,
        out_ch as usize,
        pcm.rate,
        out_rate,
    ))
}

struct Inner {
    busy: AtomicBool,
    cache: Mutex<Cache>,
    #[cfg(test)]
    spawned: std::sync::atomic::AtomicUsize,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            busy: AtomicBool::new(false),
            cache: Mutex::new(Cache::default()),
            #[cfg(test)]
            spawned: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

#[derive(Default)]
struct Cache {
    default: Option<Arc<Pcm>>,
    last: Option<(PathBuf, Arc<Pcm>)>,
}

struct BusyGuard(Arc<Inner>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

impl Inner {
    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn try_acquire(inner: &Arc<Inner>) -> Option<BusyGuard> {
    inner
        .busy
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .ok()
        .map(|_| BusyGuard(Arc::clone(inner)))
}

enum Source {
    Default(PathBuf),
    Other(PathBuf),
}

fn resolve(req: &SoundReq, dirs: &[PathBuf]) -> Option<Source> {
    let default = || match lookup(DEFAULT_NAME, dirs) {
        Some(p) => Some(Source::Default(p)),
        None => {
            warn_once!("default notification sound `{DEFAULT_NAME}` not found");
            None
        }
    };
    match req {
        SoundReq::Suppressed => None,
        SoundReq::Default => default(),
        SoundReq::Named(name) => match lookup(name, dirs) {
            Some(p) if name == DEFAULT_NAME => Some(Source::Default(p)),
            Some(p) => Some(Source::Other(p)),
            None => default(),
        },
        SoundReq::File(p) => Some(Source::Other(p.clone())),
    }
}

fn load(inner: &Inner, source: Source) -> Option<Arc<Pcm>> {
    let (path, is_default) = match &source {
        Source::Default(p) => (p, true),
        Source::Other(p) => (p, false),
    };
    {
        let cache = inner.cache();
        if is_default {
            if let Some(pcm) = &cache.default {
                return Some(Arc::clone(pcm));
            }
        } else if let Some((p, pcm)) = &cache.last
            && p == path
        {
            return Some(Arc::clone(pcm));
        }
    }
    match decode_file(path) {
        Ok(pcm) => {
            let pcm = Arc::new(pcm);
            let mut cache = inner.cache();
            if is_default {
                cache.default = Some(Arc::clone(&pcm));
            } else {
                cache.last = Some((path.clone(), Arc::clone(&pcm)));
            }
            Some(pcm)
        }
        Err(e) => {
            warn_once!("cannot decode notification sound {}: {e}", path.display());
            None
        }
    }
}

enum Msg {
    Done,
    Failed(String),
}

fn build_stream<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    data: Vec<f32>,
    tx: Sender<Msg>,
) -> Result<Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32>,
{
    let err_tx = tx.clone();
    let mut pos = 0usize;
    let mut notified = false;
    device.build_output_stream(
        config,
        move |out: &mut [T], _| {
            for sample in out.iter_mut() {
                let v = data.get(pos).copied().unwrap_or(0.0);
                *sample = T::from_sample(v);
                pos = (pos + 1).min(data.len());
            }
            if pos >= data.len() && !notified {
                notified = true;
                let _ = tx.send(Msg::Done);
            }
        },
        move |e| {
            let _ = err_tx.send(Msg::Failed(e.to_string()));
        },
        None,
    )
}

fn play_pcm(pcm: &Pcm) {
    let host = cpal::default_host();
    let Some(device) = host.default_output_device() else {
        warn_once!("no audio output device; notification sounds disabled");
        return;
    };
    let supported = match device.default_output_config() {
        Ok(c) => c,
        Err(e) => {
            warn_once!("no usable audio output config: {e}");
            return;
        }
    };
    let format = supported.sample_format();
    let config = supported.config();
    let data = match prepare(pcm, config.channels, config.sample_rate.0) {
        Ok(d) => d,
        Err(e) => {
            warn_once!("cannot prepare notification sound: {e}");
            return;
        }
    };
    let frames = data.len() / config.channels as usize;
    let wait =
        Duration::from_secs_f64(frames as f64 / f64::from(config.sample_rate.0)) + WAIT_MARGIN;

    let (tx, rx) = mpsc::channel();
    let stream = match format {
        SampleFormat::F32 => build_stream::<f32>(&device, &config, data, tx),
        SampleFormat::F64 => build_stream::<f64>(&device, &config, data, tx),
        SampleFormat::I16 => build_stream::<i16>(&device, &config, data, tx),
        SampleFormat::U16 => build_stream::<u16>(&device, &config, data, tx),
        SampleFormat::I32 => build_stream::<i32>(&device, &config, data, tx),
        SampleFormat::U32 => build_stream::<u32>(&device, &config, data, tx),
        SampleFormat::I8 => build_stream::<i8>(&device, &config, data, tx),
        SampleFormat::U8 => build_stream::<u8>(&device, &config, data, tx),
        other => {
            warn_once!("unsupported audio sample format {other:?}");
            return;
        }
    };
    let stream = match stream {
        Ok(s) => s,
        Err(e) => {
            warn_once!("cannot open audio stream: {e}");
            return;
        }
    };
    if let Err(e) = stream.play() {
        warn_once!("cannot start audio stream: {e}");
        return;
    }
    match rx.recv_timeout(wait) {
        Ok(Msg::Done) => std::thread::sleep(DRAIN),
        Ok(Msg::Failed(e)) => warn_once!("audio stream error: {e}"),
        Err(RecvTimeoutError::Timeout) => warn_once!("audio stream timed out"),
        Err(RecvTimeoutError::Disconnected) => {}
    }
}

fn run(inner: &Inner, req: &SoundReq) {
    let Some(source) = resolve(req, &data_dirs()) else {
        return;
    };
    if let Some(pcm) = load(inner, source) {
        play_pcm(&pcm);
    }
}

#[derive(Clone, Default)]
pub struct Player {
    inner: Arc<Inner>,
}

impl Player {
    pub fn play(&self, req: &SoundReq) {
        if matches!(req, SoundReq::Suppressed) {
            return;
        }
        let Some(guard) = try_acquire(&self.inner) else {
            return;
        };
        #[cfg(test)]
        self.inner.spawned.fetch_add(1, Ordering::Relaxed);
        let inner = Arc::clone(&self.inner);
        let req = req.clone();
        let spawned = std::thread::Builder::new()
            .name("marka-sound".into())
            .spawn(move || {
                let _guard = guard;
                run(&inner, &req);
            });
        if let Err(e) = spawned {
            warn_once!("cannot spawn sound thread: {e}");
        }
    }

    pub fn is_busy(&self) -> bool {
        self.inner.busy.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn touch(dir: &Path, name: &str) -> PathBuf {
        let d = dir.join("sounds/freedesktop/stereo");
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join(format!("{name}.oga"));
        std::fs::write(&p, b"x").unwrap();
        p
    }

    fn wait_idle(p: &Player) {
        let start = Instant::now();
        while p.is_busy() {
            assert!(start.elapsed() < Duration::from_secs(5), "still busy");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn lookup_finds_first_dir() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let hit = touch(b.path(), "message");
        let dirs = vec![a.path().to_path_buf(), b.path().to_path_buf()];
        assert_eq!(lookup("message", &dirs), Some(hit));
    }

    #[test]
    fn lookup_prefers_earlier_dir() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let first = touch(a.path(), "bell");
        touch(b.path(), "bell");
        let dirs = vec![a.path().to_path_buf(), b.path().to_path_buf()];
        assert_eq!(lookup("bell", &dirs), Some(first));
    }

    #[test]
    fn lookup_missing_is_none() {
        let a = tempfile::tempdir().unwrap();
        assert_eq!(lookup("message", &[a.path().to_path_buf()]), None);
        assert_eq!(lookup("message", &[]), None);
    }

    #[test]
    fn lookup_rejects_path_names() {
        let a = tempfile::tempdir().unwrap();
        touch(a.path(), "message");
        let dirs = [a.path().to_path_buf()];
        for bad in ["", "../x", "a/b", ".hidden", "a\\b"] {
            assert_eq!(lookup(bad, &dirs), None, "{bad:?}");
        }
    }

    #[test]
    fn data_dirs_defaults() {
        let got = compute_data_dirs(None, None, Some("/home/u".into()));
        assert_eq!(
            got,
            ["/home/u/.local/share", "/usr/local/share", "/usr/share"].map(PathBuf::from)
        );
    }

    #[test]
    fn data_dirs_env_and_empty_entries() {
        let got = compute_data_dirs(
            Some("/h".into()),
            Some("/a::/b:".into()),
            Some("/home/u".into()),
        );
        assert_eq!(got, ["/h", "/a", "/b"].map(PathBuf::from));
        let got = compute_data_dirs(Some("".into()), Some("".into()), None);
        assert_eq!(got, ["/usr/local/share", "/usr/share"].map(PathBuf::from));
    }

    #[test]
    fn resolve_variants() {
        let a = tempfile::tempdir().unwrap();
        let msg = touch(a.path(), "message");
        let bell = touch(a.path(), "bell");
        let dirs = [a.path().to_path_buf()];
        assert!(resolve(&SoundReq::Suppressed, &dirs).is_none());
        assert!(matches!(
            resolve(&SoundReq::Default, &dirs),
            Some(Source::Default(p)) if p == msg
        ));
        assert!(matches!(
            resolve(&SoundReq::Named("bell".into()), &dirs),
            Some(Source::Other(p)) if p == bell
        ));
        assert!(matches!(
            resolve(&SoundReq::Named("nope".into()), &dirs),
            Some(Source::Default(p)) if p == msg
        ));
        let f = PathBuf::from("/tmp/custom.oga");
        assert!(matches!(
            resolve(&SoundReq::File(f.clone()), &dirs),
            Some(Source::Other(p)) if p == f
        ));
        assert!(resolve(&SoundReq::Default, &[]).is_none());
    }

    #[test]
    fn busy_skips() {
        let p = Player::default();
        p.inner.busy.store(true, Ordering::SeqCst);
        p.play(&SoundReq::Default);
        assert!(p.is_busy());
        assert_eq!(p.inner.spawned.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn suppressed_is_noop() {
        let p = Player::default();
        p.play(&SoundReq::Suppressed);
        assert!(!p.is_busy());
        assert_eq!(p.inner.spawned.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn try_acquire_is_exclusive_and_guard_releases() {
        let inner = Arc::new(Inner::default());
        let g = try_acquire(&inner).expect("first acquire");
        assert!(try_acquire(&inner).is_none());
        drop(g);
        assert!(try_acquire(&inner).is_some());
    }

    #[test]
    fn guard_releases_on_panic() {
        let inner = Arc::new(Inner::default());
        let g = try_acquire(&inner).unwrap();
        let res = std::thread::spawn(move || {
            let _g = g;
            panic!("boom");
        })
        .join();
        assert!(res.is_err());
        assert!(!inner.busy.load(Ordering::SeqCst));
    }

    #[test]
    fn failed_decode_clears_busy() {
        let p = Player::default();
        p.play(&SoundReq::File("/nonexistent/none.oga".into()));
        wait_idle(&p);
        assert_eq!(p.inner.spawned.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn corrupt_file_is_error_not_panic() {
        let dir = tempfile::tempdir().unwrap();
        let junk = dir.path().join("junk.oga");
        std::fs::write(&junk, vec![0xA5u8; 4096]).unwrap();
        assert!(decode_file(&junk).is_err());
        let empty = dir.path().join("empty.oga");
        std::fs::write(&empty, b"").unwrap();
        assert!(decode_file(&empty).is_err());
        let ogg_magic = dir.path().join("magic.oga");
        std::fs::write(&ogg_magic, b"OggS\0\x02\0\0\0\0\0\0\0\0").unwrap();
        assert!(decode_file(&ogg_magic).is_err());
    }

    #[test]
    fn oversized_and_non_regular_files_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.oga");
        File::create(&big)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        assert!(decode_file(&big).unwrap_err().contains("larger"));
        assert!(decode_file(dir.path()).is_err());
        assert!(decode_file(Path::new("/dev/zero")).is_err());
    }

    #[test]
    fn format_validation() {
        assert!(validate_format(2, 44100).is_ok());
        assert!(validate_format(0, 44100).is_err());
        assert!(validate_format(2, 0).is_err());
        assert!(validate_format(MAX_CHANNELS + 1, 44100).is_err());
        assert!(validate_format(2, MAX_RATE + 1).is_err());
    }

    #[test]
    fn remap_mono_to_stereo_duplicates() {
        let out = remap_channels(&[16384, -16384], 1, 2);
        assert_eq!(out, vec![0.5, 0.5, -0.5, -0.5]);
    }

    #[test]
    fn remap_stereo_to_mono_averages() {
        let out = remap_channels(&[16384, -16384, 16384, 16384], 2, 1);
        assert_eq!(out, vec![0.0, 0.5]);
    }

    #[test]
    fn remap_other_maps_by_index() {
        let out = remap_channels(&[16384, 0, 0, 0, 0, 0], 6, 2);
        assert_eq!(out, vec![0.5, 0.0]);
        let out = remap_channels(&[16384, 0], 2, 4);
        assert_eq!(out, vec![0.5, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn remap_handles_degenerate_input() {
        assert!(remap_channels(&[1, 2, 3], 0, 2).is_empty());
        assert!(remap_channels(&[1, 2, 3], 2, 0).is_empty());
        assert_eq!(remap_channels(&[1, 2, 3], 2, 2).len(), 2);
        assert!(remap_channels(&[], 2, 2).is_empty());
    }

    #[test]
    fn resample_identity_and_length() {
        let src = vec![0.0, 1.0, 0.0, 1.0];
        assert_eq!(resample_linear(&src, 1, 48000, 48000), src);
        assert_eq!(resample_linear(&src, 1, 24000, 48000).len(), 8);
        assert_eq!(resample_linear(&src, 1, 48000, 24000).len(), 2);
    }

    #[test]
    fn resample_interpolates() {
        let out = resample_linear(&[0.0, 1.0], 1, 1, 2);
        assert_eq!(out.len(), 4);
        assert!((out[1] - 0.5).abs() < 1e-6);
        assert!(resample_linear(&[], 1, 1, 2).is_empty());
    }

    #[test]
    fn prepare_rejects_bad_device_format() {
        let pcm = Pcm {
            channels: 2,
            rate: 44100,
            samples: vec![0; 8],
        };
        assert!(prepare(&pcm, 0, 48000).is_err());
        assert!(prepare(&pcm, 2, 0).is_err());
        assert_eq!(prepare(&pcm, 1, 44100).unwrap().len(), 4);
    }

    #[test]
    #[ignore = "plays the system message sound on the default device"]
    fn plays_system_message_and_goes_idle() {
        let p = Player::default();
        p.play(&SoundReq::Default);
        wait_idle(&p);
    }

    #[test]
    #[ignore = "needs /usr/share/sounds/freedesktop/stereo/message.oga"]
    fn decodes_system_message() {
        let path = Path::new("/usr/share/sounds/freedesktop/stereo/message.oga");
        if !path.exists() {
            return;
        }
        let pcm = decode_file(path).unwrap();
        assert!(!pcm.samples.is_empty());
        assert!(pcm.rate > 0);
        assert!(pcm.channels > 0);
    }
}
