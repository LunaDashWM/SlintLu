//! The spectrum of what is playing: the default output's monitor, recorded through `parec`,
//! turned into frequency bands with a Fourier transform, for visualisers.

use std::f32::consts::PI;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const RATE: usize = 48_000;
/// Samples per transform: 2048 at 48 kHz resolves 23 Hz.
const SIZE: usize = 2048;
/// Samples between two spectra: 60 a second, so what shows them needs no animation.
const HOP: usize = RATE / 60;
/// How far a level rises towards a louder sound, and what is left of it, each spectrum.
const RISE: f32 = 0.37;
const FALL: f32 = 0.905;
const LOWEST_HZ: f32 = 40.0;
const HIGHEST_HZ: f32 = 16_000.0;
/// Music loses about this much an octave; made up for, treble shows as much as bass.
const TILT_DB: f32 = 3.0;
/// Bands this much quieter than the loudest of late read as silence.
const RANGE_DB: f32 = 42.0;
/// The quietest "loudest of late": below it, noise is not blown up to fill the view.
const LEAST_PEAK_DB: f32 = -45.0;
/// Above 1, peaks stand out from what is around them.
const CONTRAST: f32 = 1.6;

/// In-place radix-2 FFT of `re`/`im` (their length a power of two).
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -2.0 * PI / len as f32;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (sin, cos) = (angle * k as f32).sin_cos();
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * cos - im[b] * sin, re[b] * sin + im[b] * cos);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        len <<= 1;
    }
}

/// Turns sound into `bands` levels in 0..1, spaced like hearing (logarithmically) from 40 Hz to
/// 16 kHz, rising quickly and falling gently, and scaled to the loudness of late.
pub struct Analyzer {
    window: Vec<f32>,
    samples: Vec<f32>,
    /// FFT bins each band covers.
    ranges: Vec<(usize, usize)>,
    /// What [`TILT_DB`] adds to each band.
    tilt: Vec<f32>,
    levels: Vec<f32>,
    /// The loudest band of late in dB, decaying slowly: quiet music still fills the view.
    peak_db: f32,
}

impl Analyzer {
    pub fn new(bands: usize) -> Self {
        let bin_hz = RATE as f32 / SIZE as f32;
        let ranges = (0..bands)
            .map(|i| {
                let hz =
                    |i: usize| LOWEST_HZ * (HIGHEST_HZ / LOWEST_HZ).powf(i as f32 / bands as f32);
                let low = (hz(i) / bin_hz).floor() as usize;
                let high = ((hz(i + 1) / bin_hz).ceil() as usize).max(low + 1);
                (low.max(1), high.min(SIZE / 2))
            })
            .collect();
        Self {
            window: (0..SIZE)
                .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / SIZE as f32).cos())
                .collect(),
            samples: vec![0.0; SIZE],
            ranges,
            tilt: (0..bands)
                .map(|i| TILT_DB * (HIGHEST_HZ / LOWEST_HZ).log2() * i as f32 / bands as f32)
                .collect(),
            levels: vec![0.0; bands],
            peak_db: LEAST_PEAK_DB,
        }
    }

    /// Adds newly recorded samples and returns the levels over the latest `SIZE` samples.
    pub fn push(&mut self, new: &[f32]) -> Vec<f32> {
        let keep = SIZE.saturating_sub(new.len());
        self.samples.drain(..SIZE - keep);
        self.samples.extend_from_slice(&new[new.len().saturating_sub(SIZE)..]);
        let mut re: Vec<f32> = self.samples.iter().zip(&self.window).map(|(s, w)| s * w).collect();
        let mut im = vec![0.0; SIZE];
        fft(&mut re, &mut im);
        let db: Vec<f32> = self
            .ranges
            .iter()
            .zip(&self.tilt)
            .map(|(&(low, high), tilt)| {
                let power = (low..high).map(|k| re[k] * re[k] + im[k] * im[k]).fold(0.0, f32::max);
                10.0 * (power.max(1e-12) / (SIZE * SIZE) as f32).log10() + tilt
            })
            .collect();
        let loudest = db.iter().copied().fold(f32::MIN, f32::max);
        self.peak_db = loudest.max(self.peak_db - 0.075).max(LEAST_PEAK_DB);
        let floor = self.peak_db - RANGE_DB;
        for (level, db) in self.levels.iter_mut().zip(db) {
            let target = ((db - floor) / RANGE_DB).clamp(0.0, 1.0).powf(CONTRAST);
            *level = if target > *level {
                *level + (target - *level) * RISE
            } else {
                *level * FALL + target * (1.0 - FALL)
            };
        }
        blend(&blend(&self.levels))
    }
}

/// Blends each level with its neighbours, so tones rise as hills rather than needles.
fn blend(levels: &[f32]) -> Vec<f32> {
    let at = |i: usize| levels[i.min(levels.len() - 1)];
    (0..levels.len()).map(|i| (at(i.saturating_sub(1)) + 2.0 * at(i) + at(i + 1)) / 4.0).collect()
}

/// A smooth closed wave through `levels` (0..1) for a Path with `viewbox-width: 1000` and
/// `viewbox-height: 100`: it rises from the bottom edge and closes along it, or `hanging`, falls
/// from the top edge (its reflection).
pub fn wave_path(levels: &[f32], hanging: bool) -> String {
    if levels.is_empty() {
        return String::new();
    }
    let step = 1000.0 / (levels.len().max(2) - 1) as f32;
    let (edge, sign) = if hanging { (0.0, 1.0) } else { (100.0, -1.0) };
    let point = |i: usize| (i as f32 * step, edge + sign * 100.0 * levels[i].clamp(0.0, 1.0));
    let mut path = format!("M 0 {edge} L {:.1} {:.1}", point(0).0, point(0).1);
    // Catmull-Rom through the points, as cubic Béziers.
    for i in 0..levels.len() - 1 {
        let (p0, p1, p2) = (point(i.saturating_sub(1)), point(i), point(i + 1));
        let p3 = point((i + 2).min(levels.len() - 1));
        let c1 = (p1.0 + (p2.0 - p0.0) / 6.0, p1.1 + (p2.1 - p0.1) / 6.0);
        let c2 = (p2.0 - (p3.0 - p1.0) / 6.0, p2.1 - (p3.1 - p1.1) / 6.0);
        path +=
            &format!(" C {:.1} {:.1} {:.1} {:.1} {:.1} {:.1}", c1.0, c1.1, c2.0, c2.1, p2.0, p2.1);
    }
    path + &format!(" L 1000 {edge} Z")
}

/// Vertical lines `pitch` apart through `levels` (0..1) for a Path of `width` by
/// `height`, to be stroked: from the bottom edge up, or `hanging` from the top one down. The
/// first level is in the middle and the last at both ends, and the lines between two levels
/// follow a curve.
pub fn lines_path(levels: &[f32], width: f32, height: f32, pitch: f32, hanging: bool) -> String {
    use std::fmt::Write;
    let count = if pitch >= 1.0 { (width / pitch).clamp(0.0, 2000.0) as usize } else { 0 };
    let mut path = String::new();
    if levels.len() < 2 || count < 2 {
        return path;
    }
    let start = (width - (count - 1) as f32 * pitch) / 2.0;
    for i in 0..count {
        let from_middle = (2.0 * i as f32 / (count - 1) as f32 - 1.0).abs();
        let at = from_middle * (levels.len() - 1) as f32;
        let band = (at as usize).min(levels.len() - 2);
        let t = at - band as f32;
        let eased = t * t * (3.0 - 2.0 * t);
        let length = height * (levels[band] * (1.0 - eased) + levels[band + 1] * eased);
        if length < 0.5 {
            continue;
        }
        let x = start + i as f32 * pitch;
        let (from, to) = if hanging { (0.0, length) } else { (height, height - length) };
        // Infallible: writing to a String.
        let _ = write!(path, "M{x:.1} {from:.1}L{x:.1} {to:.1}");
    }
    path
}

/// Records the default output while it lives and hands `bands` levels to `deliver` 60 times
/// a second, from a thread of its own. Silence is delivered once, not over and over.
pub struct SpectrumCapture {
    running: Arc<AtomicBool>,
    child: Child,
}

impl SpectrumCapture {
    pub fn start(
        bands: usize,
        deliver: impl Fn(Vec<f32>) + Send + 'static,
    ) -> std::io::Result<Self> {
        let mut child = Command::new("parec")
            .args([
                "--device=@DEFAULT_MONITOR@",
                "--format=float32le",
                "--channels=1",
                "--latency-msec=30",
                "--client-name=SlintLu",
                "--stream-name=Visualiser",
            ])
            .arg(format!("--rate={RATE}"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
        let running = Arc::new(AtomicBool::new(true));
        let still = running.clone();
        std::thread::Builder::new().name("slintlu-spectrum".into()).spawn(move || {
            let mut analyzer = Analyzer::new(bands);
            let mut bytes = vec![0u8; HOP * 4];
            let mut silent = false;
            while still.load(Ordering::Relaxed) && stdout.read_exact(&mut bytes).is_ok() {
                let samples: Vec<f32> =
                    bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
                let levels = analyzer.push(&samples);
                let quiet = levels.iter().all(|l| *l < 0.004);
                if !(quiet && silent) {
                    deliver(levels);
                }
                silent = quiet;
            }
        })?;
        Ok(Self { running, child })
    }
}

impl Drop for SpectrumCapture {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_lights_its_band() {
        let mut analyzer = Analyzer::new(32);
        let tone: Vec<f32> =
            (0..SIZE).map(|i| (2.0 * PI * 1000.0 * i as f32 / RATE as f32).sin() * 0.5).collect();
        let levels = analyzer.push(&tone);
        let loudest = levels.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        let band_hz = |i: usize| LOWEST_HZ * (HIGHEST_HZ / LOWEST_HZ).powf(i as f32 / 32.0);
        assert!(band_hz(loudest) <= 1000.0 && 1000.0 <= band_hz(loudest + 1) * 1.05, "{loudest}");
        assert!(levels[0] < 0.2);
    }

    #[test]
    fn lines_mirror_around_the_middle() {
        let path = lines_path(&[1.0, 0.5, 0.0], 90.0, 100.0, 10.0, false);
        // Nine lines; the two outermost have no length.
        let lines: Vec<&str> = path.split('M').skip(1).collect();
        assert_eq!(lines.len(), 7);
        assert_eq!(lines[3], "45.0 100.0L45.0 0.0");
        assert_eq!(lines[1].split(' ').next_back(), lines[5].split(' ').next_back());
        assert!(lines_path(&[1.0, 1.0], 20.0, 8.0, 10.0, true).starts_with("M5.0 0.0L5.0 8.0"));
        assert_eq!(lines_path(&[1.0, 1.0], 90.0, 8.0, 0.0, false), "");
    }

    #[test]
    fn wave_is_a_closed_path_across_the_viewbox() {
        let path = wave_path(&[0.0, 1.0, 0.5], false);
        assert!(path.starts_with("M 0 100 L 0.0 100.0"));
        assert!(path.ends_with("L 1000 100 Z"));
        assert_eq!(path.matches(" C ").count(), 2);
        let hanging = wave_path(&[0.0, 1.0, 0.5], true);
        assert!(hanging.starts_with("M 0 0 L 0.0 0.0"));
        assert!(hanging.ends_with("L 1000 0 Z"));
    }
}
