//! Objective bench: RNNoise (what Formant ships) against DeepFilterNet3.
//!
//! Both denoisers work on 480-sample (10 ms) frames at 48 kHz mono, so the
//! bench drives them through one frame-level interface and measures:
//!
//! * speed: CPU time per second of audio on one thread, real-time factor,
//!   mean / p99 / worst time for one frame against the 10 ms frame budget,
//!   and heap allocations per frame (the audio thread must not allocate);
//! * latency: measured by cross-correlating output against input;
//! * quality on synthetic mixes with a known clean reference: SI-SDR before and
//!   after, noise reduction in the pauses, and how much the speech itself is
//!   attenuated;
//! * quality on real recordings (optional `--voice` files): as recorded (noise
//!   floor in the pauses before and after, speech level change), and mixed
//!   with the same synthetic noises, with the recording as the clean
//!   reference. That only works if the recording itself is quiet in pauses.
//!
//! `--dfn-model LABEL=PATH` adds another DeepFilterNet model from a .tar.gz,
//! for example `models/DeepFilterNet3_ll_onnx.tar.gz` from the upstream repo.
//!
//! Limits of the synthetic test: both models were trained on real speech. The
//! "speech" here is a formant synthesizer, so a model may treat part of it as
//! noise. The real-voice results matter more.
//!
//!     cd crates/denoise-bench
//!     cargo run --release -- [--voice FILE.wav]... [--dfn-model LABEL=MODEL.tar.gz]... [--runs N]
//!
//! WAVs (latency compensated, so they line up) go to `<repo>/target/denoise_lab/`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::f32::consts::{PI, TAU};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use nnnoiseless::DenoiseState;

const SR: u32 = 48_000;
const SRF: f32 = SR as f32;
const FRAME: usize = 480;
const FRAME_US: f32 = FRAME as f32 / SRF * 1e6;
/// Extra zero frames fed after the input so a delayed output still covers it.
const TAIL: usize = 8 * FRAME;
/// Warm-up excluded from the quality scores (model state settling).
const SKIP: usize = SR as usize / 2;

// ---------------------------------------------------------------- allocation counter

/// Counts heap allocations so the bench can report allocations per frame.
struct CountingAlloc;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

// ---------------------------------------------------------------- process CPU time

/// Process CPU time (user + kernel) in seconds, all threads together. If this
/// matches the wall time, the denoiser ran on one thread.
#[cfg(windows)]
fn cpu_seconds() -> f64 {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessTimes(h: *mut c_void, create: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    }
    let (mut c, mut e, mut k, mut u) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: the pseudo handle is always valid and each FILETIME out pointer
    // points to a live 8-byte u64.
    unsafe {
        GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u);
    }
    (k + u) as f64 * 1e-7
}

/// Linux: utime + stime from /proc, assuming the usual 100 ticks per second.
#[cfg(not(windows))]
fn cpu_seconds() -> f64 {
    let s = fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let rest = s.rsplit(')').next().unwrap_or("");
    let f: Vec<&str> = rest.split_whitespace().collect();
    let tick = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(f64::NAN);
    (tick(11) + tick(12)) / 100.0
}

// ---------------------------------------------------------------- denoisers

trait FrameDenoiser {
    /// Process one 480-sample frame of [-1, 1] float audio.
    fn frame(&mut self, input: &[f32], output: &mut [f32]);
}

/// RNNoise exactly as Formant feeds it: i16-range floats, one frame at a time.
struct Rnnoise {
    state: Box<DenoiseState<'static>>,
    inp: [f32; FRAME],
    out: [f32; FRAME],
}

impl Rnnoise {
    fn new() -> Self {
        Self { state: DenoiseState::new(), inp: [0.0; FRAME], out: [0.0; FRAME] }
    }
}

impl FrameDenoiser for Rnnoise {
    fn frame(&mut self, input: &[f32], output: &mut [f32]) {
        for (d, s) in self.inp.iter_mut().zip(input) {
            *d = s * 32768.0;
        }
        self.state.process_frame(&mut self.out, &self.inp);
        for (d, s) in output.iter_mut().zip(self.out.iter()) {
            *d = s / 32768.0;
        }
    }
}

#[cfg(feature = "dfn")]
mod dfn {
    use super::{FrameDenoiser, FRAME};
    use df::tract::{DfParams, DfTract, RuntimeParams};
    use ndarray::{ArrayView2, ArrayViewMut2};

    /// DeepFilterNet3 through the tract backend, library default runtime
    /// parameters (no post-filter, no attenuation limit).
    pub struct Dfn(DfTract);

    impl Dfn {
        pub fn new(params: &DfParams) -> Self {
            let m = DfTract::new(params.clone(), &RuntimeParams::default_with_ch(1)).expect("load DeepFilterNet");
            assert_eq!(m.hop_size, FRAME, "unexpected DeepFilterNet hop size");
            assert_eq!(m.sr, 48_000, "unexpected DeepFilterNet sample rate");
            Self(m)
        }
        /// (fft_size, hop_size, lookahead frames) from the model config.
        pub fn shape(&self) -> (usize, usize, usize) {
            (self.0.fft_size, self.0.hop_size, self.0.lookahead)
        }
    }

    impl FrameDenoiser for Dfn {
        fn frame(&mut self, input: &[f32], output: &mut [f32]) {
            let i = ArrayView2::from_shape((1, FRAME), input).unwrap();
            let o = ArrayViewMut2::from_shape((1, FRAME), output).unwrap();
            self.0.process(i, o).expect("DeepFilterNet frame");
        }
    }

    pub fn default_params() -> DfParams {
        DfParams::default()
    }

    pub fn params_from_file(path: &std::path::Path) -> DfParams {
        DfParams::new(path.to_path_buf()).expect("load DeepFilterNet model file")
    }
}

type Factory = Box<dyn Fn() -> Box<dyn FrameDenoiser>>;

struct Contender {
    label: String,
    make: Factory,
    /// Expected algorithmic latency from the model design, in samples.
    design_latency: usize,
}

fn contenders(extra_models: &[(String, PathBuf)]) -> Vec<Contender> {
    // nnnoiseless: 960-sample window, 480 hop, so one hop of internal delay.
    #[cfg_attr(not(feature = "dfn"), allow(unused_mut))]
    let mut v = vec![Contender {
        label: "rnnoise".into(),
        make: Box::new(|| Box::new(Rnnoise::new())),
        design_latency: FRAME,
    }];
    #[cfg(feature = "dfn")]
    {
        let mut models = vec![("dfn3".to_string(), dfn::default_params())];
        for (label, path) in extra_models {
            models.push((label.clone(), dfn::params_from_file(path)));
        }
        for (label, params) in models {
            let probe = dfn::Dfn::new(&params);
            let (fft, hop, la) = probe.shape();
            // STFT delay (fft - hop) plus the model's look-ahead frames.
            let design_latency = fft - hop + la * hop;
            v.push(Contender {
                label,
                make: Box::new(move || Box::new(dfn::Dfn::new(&params))),
                design_latency,
            });
        }
    }
    #[cfg(not(feature = "dfn"))]
    if !extra_models.is_empty() {
        eprintln!("--dfn-model ignored: built without the `dfn` feature");
    }
    v
}

struct RunStats {
    wall_s: f64,
    cpu_s: f64,
    frame_us: Vec<f32>,
    allocs: usize,
}

/// Run a denoiser over `x` frame by frame. Output has the denoiser's own
/// internal delay (no extra block buffering).
fn run(d: &mut dyn FrameDenoiser, x: &[f32]) -> (Vec<f32>, RunStats) {
    let mut padded = x.to_vec();
    padded.resize(x.len().div_ceil(FRAME) * FRAME + TAIL, 0.0);
    let mut out = vec![0.0f32; padded.len()];
    let mut frame_us = Vec::with_capacity(padded.len() / FRAME);
    let a0 = ALLOCS.load(Ordering::Relaxed);
    let c0 = cpu_seconds();
    let t0 = Instant::now();
    for (i, o) in padded.chunks_exact(FRAME).zip(out.chunks_exact_mut(FRAME)) {
        let t = Instant::now();
        d.frame(i, o);
        frame_us.push(t.elapsed().as_secs_f32() * 1e6);
    }
    let wall_s = t0.elapsed().as_secs_f64();
    let cpu_s = cpu_seconds() - c0;
    // frame_us was allocated up front, so every allocation here is the denoiser's.
    let allocs = ALLOCS.load(Ordering::Relaxed) - a0;
    (out, RunStats { wall_s, cpu_s, frame_us, allocs })
}

// ---------------------------------------------------------------- synthesis

struct Rng(u32);
impl Rng {
    /// Uniform in [-1, 1).
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.0 >> 8) as f32 / 16_777_216.0 * 2.0 - 1.0
    }
    /// Uniform in [a, b).
    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * (0.5 + 0.5 * self.next())
    }
    /// Roughly Gaussian, unit variance (sum of four uniforms).
    fn gauss(&mut self) -> f32 {
        (self.next() + self.next() + self.next() + self.next()) * 0.866
    }
}

/// Two-pole resonator (one formant), retunable while running.
#[derive(Default)]
struct Reso {
    a1: f32,
    a2: f32,
    g: f32,
    y1: f32,
    y2: f32,
}
impl Reso {
    fn set(&mut self, f: f32, bw: f32) {
        let r = (-PI * bw / SRF).exp();
        self.a1 = 2.0 * r * (TAU * f / SRF).cos();
        self.a2 = -r * r;
        self.g = 1.0 - r;
    }
    fn tick(&mut self, x: f32) -> f32 {
        let y = self.g * x + self.a1 * self.y1 + self.a2 * self.y2;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// Formants (Hz, bandwidth) of five vowels: a, i, u, e, o.
const VOWELS: [[(f32, f32); 4]; 5] = [
    [(730.0, 90.0), (1090.0, 110.0), (2440.0, 140.0), (3400.0, 180.0)],
    [(270.0, 60.0), (2290.0, 100.0), (3010.0, 140.0), (3600.0, 180.0)],
    [(300.0, 70.0), (870.0, 90.0), (2240.0, 140.0), (3400.0, 180.0)],
    [(530.0, 70.0), (1840.0, 100.0), (2480.0, 140.0), (3500.0, 180.0)],
    [(570.0, 80.0), (840.0, 90.0), (2410.0, 140.0), (3400.0, 180.0)],
];
const FORMANT_GAIN: [f32; 4] = [1.0, 0.6, 0.3, 0.15];

enum Seg {
    /// Voiced syllable: duration, f0 start, f0 end, vowel from, vowel to, level.
    Voiced(f32, f32, f32, usize, usize, f32),
    /// Fricative onset (like "s" or "sh"): duration, centre frequency.
    Fric(f32, f32),
    /// Silence: duration.
    Gap(f32),
}

/// Speech-like signal: words of 1 to 3 syllables with falling phrase
/// intonation, glottal pulses through moving vowel formants, some fricative
/// onsets, short closures inside words and 250-650 ms pauses between words.
/// Returns the signal (active speech RMS = 0.08, about -22 dBFS) and a
/// per-sample "speech active" mask.
fn synth_speech(seconds: f32, base_f0: f32, seed: u32) -> (Vec<f32>, Vec<bool>) {
    let mut rng = Rng(seed);
    let mut segs = vec![Seg::Gap(0.6)];
    let mut total = 0.6;
    let mut word_in_phrase = 0;
    while total < seconds - 1.0 {
        let syllables = 1 + (rng.range(0.0, 3.0) as usize).min(2);
        let decl = 1.12 - 0.06 * word_in_phrase as f32;
        for s in 0..syllables {
            if rng.next() > 0.2 {
                let d = rng.range(0.05, 0.09);
                segs.push(Seg::Fric(d, rng.range(3500.0, 6500.0)));
                total += d;
            }
            let d = rng.range(0.14, 0.26);
            let f0 = base_f0 * decl * rng.range(0.92, 1.1);
            let accent = if s == 0 { 1.08 } else { 0.97 };
            let v0 = (rng.range(0.0, 5.0) as usize).min(4);
            let v1 = (rng.range(0.0, 5.0) as usize).min(4);
            segs.push(Seg::Voiced(d, f0 * accent, f0 * 0.95, v0, v1, rng.range(0.7, 1.0)));
            total += d;
            if s + 1 < syllables {
                let g = rng.range(0.03, 0.06);
                segs.push(Seg::Gap(g));
                total += g;
            }
        }
        let p = rng.range(0.25, 0.65);
        segs.push(Seg::Gap(p));
        total += p;
        word_in_phrase = (word_in_phrase + 1) % 5;
    }
    segs.push(Seg::Gap(0.6));

    let mut out = Vec::new();
    let mut mask = Vec::new();
    let mut res: [Reso; 4] = Default::default();
    let mut fric = Reso::default();
    let mut phase = 0.0f32;
    let (mut jitter, mut shimmer) = (0.0f32, 1.0f32);
    // Raised-cosine edges: 25 ms in, 50 ms out.
    let env = |i: usize, n: usize| -> f32 {
        let (a, r) = (0.025 * SRF, 0.05 * SRF);
        let t = i as f32;
        let up = if t < a { 0.5 - 0.5 * (PI * t / a).cos() } else { 1.0 };
        let rem = (n - i) as f32;
        let down = if rem < r { 0.5 - 0.5 * (PI * rem / r).cos() } else { 1.0 };
        up * down
    };
    for seg in &segs {
        match *seg {
            Seg::Gap(d) => {
                let n = (d * SRF) as usize;
                out.extend(std::iter::repeat_n(0.0, n));
                mask.extend(std::iter::repeat_n(false, n));
            }
            Seg::Fric(d, fc) => {
                let n = (d * SRF) as usize;
                fric.set(fc, 1800.0);
                let mut prev = 0.0;
                for i in 0..n {
                    let w = rng.next();
                    let hp = w - prev;
                    prev = w;
                    out.push(0.5 * env(i, n) * fric.tick(hp));
                    mask.push(true);
                }
            }
            Seg::Voiced(d, f0a, f0b, va, vb, level) => {
                let n = (d * SRF) as usize;
                for i in 0..n {
                    let t = i as f32 / n as f32;
                    if i % 32 == 0 {
                        for (k, r) in res.iter_mut().enumerate() {
                            let (fa, ba) = VOWELS[va][k];
                            let (fb, bb) = VOWELS[vb][k];
                            r.set(fa + (fb - fa) * t, ba + (bb - ba) * t);
                        }
                    }
                    let hz = (f0a + (f0b - f0a) * t) * (1.0 + jitter);
                    phase += hz / SRF;
                    if phase >= 1.0 {
                        phase -= 1.0;
                        jitter = 0.005 * rng.next();
                        shimmer = 1.0 + 0.05 * rng.next();
                    }
                    // Glottal flow derivative: smooth open phase, sharp closure.
                    let open = 0.6;
                    let g = if phase < open {
                        let p = phase / open;
                        (PI * p).sin() * (PI * p).cos()
                    } else {
                        0.0
                    };
                    let src = shimmer * g + 0.02 * rng.next();
                    let y: f32 = res.iter_mut().zip(FORMANT_GAIN).map(|(r, gain)| gain * r.tick(src)).sum();
                    out.push(level * env(i, n) * y);
                    mask.push(true);
                }
            }
        }
    }
    let rms = active_rms(&out, &mask);
    for v in &mut out {
        *v *= 0.08 / rms;
    }
    (out, mask)
}

fn active_rms(x: &[f32], mask: &[bool]) -> f32 {
    let (s, n) = x.iter().zip(mask).filter(|(_, m)| **m).fold((0.0f64, 0usize), |(s, n), (v, _)| (s + (*v as f64).powi(2), n + 1));
    (s / n.max(1) as f64).sqrt() as f32
}

#[derive(Clone, Copy)]
enum Noise {
    White,
    Pink,
    Hum,
    Keyboard,
    Fan,
}
impl Noise {
    fn name(self) -> &'static str {
        match self {
            Noise::White => "white",
            Noise::Pink => "pink",
            Noise::Hum => "hum60",
            Noise::Keyboard => "keyboard",
            Noise::Fan => "fan",
        }
    }
}

/// Unscaled noise of `n` samples; the caller sets the level.
fn make_noise(kind: Noise, n: usize, seed: u32) -> Vec<f32> {
    let mut rng = Rng(seed);
    match kind {
        Noise::White => (0..n).map(|_| rng.gauss()).collect(),
        Noise::Pink => {
            // Paul Kellet's pink filter.
            let mut b = [0.0f32; 7];
            (0..n)
                .map(|_| {
                    let w = rng.gauss();
                    b[0] = 0.99886 * b[0] + w * 0.0555179;
                    b[1] = 0.99332 * b[1] + w * 0.0750759;
                    b[2] = 0.96900 * b[2] + w * 0.153852;
                    b[3] = 0.86650 * b[3] + w * 0.3104856;
                    b[4] = 0.55000 * b[4] + w * 0.5329522;
                    b[5] = -0.7616 * b[5] - w * 0.0168980;
                    let y = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
                    b[6] = w * 0.115926;
                    y
                })
                .collect()
        }
        Noise::Hum => {
            // Mains hum: 60 Hz and harmonics up to 480 Hz, odd ones stronger.
            let amps = [1.0, 0.45, 0.7, 0.25, 0.4, 0.15, 0.25, 0.1];
            let ph: Vec<f32> = amps.iter().map(|_| rng.range(0.0, TAU)).collect();
            (0..n)
                .map(|i| {
                    let t = i as f32 / SRF;
                    amps.iter().zip(&ph).enumerate().map(|(h, (a, p))| a * (TAU * 60.0 * (h + 1) as f32 * t + p).sin()).sum()
                })
                .collect()
        }
        Noise::Keyboard => {
            // Typing: bursts of key clicks, about 7 keys per second while
            // typing, with short rests. Each key is a 4 ms bright click plus a
            // 20 ms low thump.
            let mut out = vec![0.0f32; n];
            let mut t = (0.2 * SRF) as usize;
            let mut click = Reso::default();
            let mut thump = Reso::default();
            while t < n {
                let amp = rng.range(0.5, 1.0);
                click.set(rng.range(2500.0, 5000.0), 1500.0);
                thump.set(rng.range(150.0, 300.0), 80.0);
                let len = (0.03 * SRF) as usize;
                for k in 0..len.min(n - t) {
                    let kt = k as f32 / SRF;
                    let c = click.tick(rng.next() * (-kt / 0.0012).exp()) * 3.0;
                    let th = thump.tick(if k == 0 { 40.0 } else { 0.0 }) * (-kt / 0.008).exp();
                    out[t + k] += amp * (c + th);
                }
                let gap = if rng.next() > 0.85 { rng.range(0.4, 0.9) } else { rng.range(0.08, 0.2) };
                t += (gap * SRF) as usize;
            }
            out
        }
        Noise::Fan => {
            // Broadband air noise low-passed around 400 Hz, a little hiss,
            // and a slowly wavering blade tone at 95 Hz with one harmonic.
            let (mut l1, mut l2) = (0.0f32, 0.0f32);
            let a = 1.0 - (-TAU * 400.0 / SRF).exp();
            (0..n)
                .map(|i| {
                    let t = i as f32 / SRF;
                    let w = rng.gauss();
                    l1 += a * (w - l1);
                    l2 += a * (l1 - l2);
                    let am = 1.0 + 0.2 * (TAU * 0.3 * t).sin();
                    let blade = am * (0.25 * (TAU * 95.0 * t).sin() + 0.1 * (TAU * 190.0 * t).sin());
                    4.0 * l2 + 0.05 * w + blade
                })
                .collect()
        }
    }
}

// ---------------------------------------------------------------- metrics

/// Scale-invariant SDR (dB) of `est` against `reference`, from sample `from`.
fn si_sdr(est: &[f32], reference: &[f32], from: usize) -> f32 {
    let (mut dot, mut rr) = (0.0f64, 0.0f64);
    for (e, r) in est[from..].iter().zip(&reference[from..]) {
        dot += *e as f64 * *r as f64;
        rr += (*r as f64).powi(2);
    }
    let alpha = dot / rr.max(1e-20);
    let (mut ts, mut es) = (0.0f64, 0.0f64);
    for (e, r) in est[from..].iter().zip(&reference[from..]) {
        let t = alpha * *r as f64;
        ts += t * t;
        es += (*e as f64 - t).powi(2);
    }
    (10.0 * (ts / es.max(1e-20)).log10()) as f32
}

/// Mean energy of `x` over samples where `sel` is true, from `from`.
fn energy(x: &[f32], sel: &[bool], from: usize) -> f64 {
    let (s, n) = x[from..].iter().zip(&sel[from..]).filter(|(_, m)| **m).fold((0.0f64, 0usize), |(s, n), (v, _)| (s + (*v as f64).powi(2), n + 1));
    s / n.max(1) as f64
}

fn db(ratio: f64) -> f32 {
    (10.0 * ratio.max(1e-20).log10()) as f32
}

/// Samples with no speech within 50 ms on either side.
fn pause_mask(speech: &[bool]) -> Vec<bool> {
    let guard = (0.05 * SRF) as usize;
    let mut prefix = vec![0usize; speech.len() + 1];
    for (i, &m) in speech.iter().enumerate() {
        prefix[i + 1] = prefix[i] + m as usize;
    }
    (0..speech.len())
        .map(|i| {
            let lo = i.saturating_sub(guard);
            let hi = (i + guard + 1).min(speech.len());
            prefix[hi] - prefix[lo] == 0
        })
        .collect()
}

/// Delay of `out` relative to `inp` in samples: the lag with the highest
/// normalized cross-correlation, searched over 0..=max_lag on a 4 s window.
fn find_lag(inp: &[f32], out: &[f32], max_lag: usize) -> (usize, f32) {
    let start = SR as usize / 2;
    let len = (4 * SR as usize).min(inp.len().saturating_sub(start + max_lag));
    let a = &inp[start..start + len];
    let ea: f64 = a.iter().map(|v| (*v as f64).powi(2)).sum();
    let mut best = (0, -1.0f32);
    for lag in 0..=max_lag {
        let b = &out[start + lag..start + lag + len];
        let (mut num, mut eb) = (0.0f64, 0.0f64);
        for (x, y) in a.iter().zip(b) {
            num += *x as f64 * *y as f64;
            eb += (*y as f64).powi(2);
        }
        let c = (num / (ea * eb).sqrt().max(1e-20)) as f32;
        if c > best.1 {
            best = (lag, c);
        }
    }
    best
}

fn aligned(out: &[f32], lat: usize, n: usize) -> Vec<f32> {
    let mut v: Vec<f32> = out.iter().skip(lat).take(n).copied().collect();
    v.resize(n, 0.0);
    v
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn percentile(sorted: &[f32], p: f32) -> f32 {
    sorted[((sorted.len() - 1) as f32 * p).round() as usize]
}

// ---------------------------------------------------------------- WAV I/O

fn write_wav(path: &Path, x: &[f32]) {
    let mut f = fs::File::create(path).unwrap();
    let data_len = (x.len() * 2) as u32;
    f.write_all(b"RIFF").unwrap();
    f.write_all(&(36 + data_len).to_le_bytes()).unwrap();
    f.write_all(b"WAVEfmt ").unwrap();
    f.write_all(&16u32.to_le_bytes()).unwrap();
    f.write_all(&1u16.to_le_bytes()).unwrap();
    f.write_all(&1u16.to_le_bytes()).unwrap();
    f.write_all(&SR.to_le_bytes()).unwrap();
    f.write_all(&(SR * 2).to_le_bytes()).unwrap();
    f.write_all(&2u16.to_le_bytes()).unwrap();
    f.write_all(&16u16.to_le_bytes()).unwrap();
    f.write_all(b"data").unwrap();
    f.write_all(&data_len.to_le_bytes()).unwrap();
    for &v in x {
        f.write_all(&((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).unwrap();
    }
}

/// Read a PCM (16/24/32-bit int) or 32-bit float WAV, mixed down to mono.
/// Returns (samples, sample rate).
fn read_wav(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let b = fs::read(path).map_err(|e| e.to_string())?;
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let (mut fmt, mut ch, mut sr, mut bits) = (0u16, 0usize, 0u32, 0usize);
    let mut data: Option<&[u8]> = None;
    let mut p = 12;
    while p + 8 <= b.len() {
        let id = &b[p..p + 4];
        let size = u32_at(p + 4) as usize;
        let body = p + 8;
        let end = (body + size).min(b.len());
        if id == b"fmt " {
            fmt = u16_at(body);
            ch = u16_at(body + 2) as usize;
            sr = u32_at(body + 4);
            bits = u16_at(body + 14) as usize;
            if fmt == 0xFFFE && size >= 26 {
                fmt = u16_at(body + 24);
            }
        } else if id == b"data" {
            data = Some(&b[body..end]);
        }
        p = body + size + (size & 1);
    }
    let data = data.ok_or("no data chunk")?;
    if ch == 0 {
        return Err("no fmt chunk".into());
    }
    let bytes = bits / 8;
    let decode = |s: &[u8]| -> f32 {
        match (fmt, bits) {
            (1, 16) => i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0,
            (1, 24) => (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8_388_608.0,
            (1, 32) => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
            (3, 32) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
            _ => f32::NAN,
        }
    };
    if decode(&[0u8; 4]).is_nan() {
        return Err(format!("unsupported WAV format {fmt} / {bits} bit"));
    }
    let x = data.chunks_exact(bytes * ch).map(|f| f.chunks_exact(bytes).map(decode).sum::<f32>() / ch as f32).collect();
    Ok((x, sr))
}

/// Windowed-sinc resampler (Blackman, 64 taps), for the real-voice files.
fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to {
        return x.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let cutoff = (1.0 / ratio).min(1.0);
    let half = 32i64;
    let n_out = (x.len() as f64 / ratio) as usize;
    (0..n_out)
        .map(|j| {
            let t = j as f64 * ratio;
            let c = t.floor() as i64;
            let mut acc = 0.0f64;
            for k in c - half + 1..=c + half {
                if k < 0 || k as usize >= x.len() {
                    continue;
                }
                let d = t - k as f64;
                let arg = std::f64::consts::PI * d * cutoff;
                let sinc = if arg.abs() < 1e-9 { 1.0 } else { arg.sin() / arg };
                let w_pos = (d / half as f64 + 1.0) / 2.0;
                let w = 0.42 - 0.5 * (2.0 * std::f64::consts::PI * w_pos).cos() + 0.08 * (4.0 * std::f64::consts::PI * w_pos).cos();
                acc += x[k as usize] as f64 * sinc * cutoff * w;
            }
            acc as f32
        })
        .collect()
}

// ---------------------------------------------------------------- main

struct Args {
    voices: Vec<PathBuf>,
    models: Vec<(String, PathBuf)>,
    runs: usize,
}

fn parse_args() -> Args {
    let mut a = Args { voices: Vec::new(), models: Vec::new(), runs: 5 };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--voice" => a.voices.push(it.next().expect("--voice needs a path").into()),
            "--dfn-model" => {
                let v = it.next().expect("--dfn-model needs LABEL=PATH");
                let (l, p) = v.split_once('=').expect("--dfn-model needs LABEL=PATH");
                a.models.push((l.to_string(), p.into()));
            }
            "--runs" => a.runs = it.next().and_then(|v| v.parse().ok()).expect("--runs needs a number"),
            other => panic!("unknown argument {other}"),
        }
    }
    a
}

fn main() {
    let args = parse_args();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/denoise_lab");
    fs::create_dir_all(&dir).unwrap();
    let cs = contenders(&args.models);

    // ------------------------------------------------ speed
    // 30 s of noisy speech, long enough for the coarse OS CPU-time clock.
    let (clean, _) = synth_speech(30.0, 115.0, 0x5EED_0001);
    let noise = make_noise(Noise::Pink, clean.len(), 77);
    let nr = (noise.iter().map(|v| v * v).sum::<f32>() / noise.len() as f32).sqrt();
    let bench: Vec<f32> = clean.iter().zip(&noise).map(|(s, n)| s + n * 0.08 / 10f32.powf(10.0 / 20.0) / nr).collect();
    let secs = bench.len() as f64 / SR as f64;

    println!("SPEED: {secs:.0} s of noisy speech, {} runs each, one thread, frame = {FRAME} samples = {:.0} us", args.runs, FRAME_US);
    println!(
        "{:<10} {:>8} {:>10} {:>10} {:>8} {:>9} {:>9} {:>9} {:>9} {:>10} {:>7} {:>9}",
        "denoiser", "init_ms", "wall_ms/s", "cpu_ms/s", "x_rt", "mean_us", "p99_us", "p99.9_us", "max_us", "max/frame", ">5ms", "alloc/fr"
    );
    println!("(frame times exclude the first 5 frames of each run; max includes OS scheduling spikes; >5ms counts frames over half the budget)");
    for c in &cs {
        let (mut walls, mut cpus) = (Vec::new(), Vec::new());
        let mut all_frames: Vec<f32> = Vec::new();
        let mut inits = Vec::new();
        let mut allocs = 0usize;
        let mut nframes = 0usize;
        for _ in 0..args.runs {
            let t = Instant::now();
            let mut d = (c.make)();
            inits.push(t.elapsed().as_secs_f64() * 1e3);
            let (_, st) = run(d.as_mut(), &bench);
            walls.push(st.wall_s / secs * 1e3);
            cpus.push(st.cpu_s / secs * 1e3);
            // Ignore the first 5 frames of each run: one-time warm-up.
            all_frames.extend_from_slice(&st.frame_us[5..]);
            allocs += st.allocs;
            nframes += st.frame_us.len();
        }
        all_frames.sort_by(f32::total_cmp);
        let mean = all_frames.iter().sum::<f32>() / all_frames.len() as f32;
        let max = *all_frames.last().unwrap();
        let wall = median(&mut walls);
        println!(
            "{:<10} {:>8.1} {:>10.2} {:>10.2} {:>8.0} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>9.1}% {:>7} {:>9.1}",
            c.label,
            median(&mut inits),
            wall,
            median(&mut cpus),
            1000.0 / wall,
            mean,
            percentile(&all_frames, 0.99),
            percentile(&all_frames, 0.999),
            max,
            100.0 * max / FRAME_US,
            all_frames.iter().filter(|&&t| t > FRAME_US / 2.0).count(),
            allocs as f32 / nframes as f32
        );
    }

    // ------------------------------------------------ latency
    println!("\nLATENCY (measured by cross-correlation on clean synthetic speech; design value from the model shape)");
    let (lat_clean, _) = synth_speech(8.0, 115.0, 0x5EED_0002);
    let mut lat_of = Vec::new();
    for c in &cs {
        let mut d = (c.make)();
        let (out, _) = run(d.as_mut(), &lat_clean);
        let (lag, corr) = find_lag(&lat_clean, &out, 4000);
        println!(
            "{:<10} measured {:>5} samples = {:>5.1} ms (corr {:.3}), design {:>5} samples = {:>5.1} ms; in a Formant-style stream (+{FRAME} block buffering) = {:.1} ms",
            c.label,
            lag,
            lag as f32 / SRF * 1e3,
            corr,
            c.design_latency,
            c.design_latency as f32 / SRF * 1e3,
            (c.design_latency + FRAME) as f32 / SRF * 1e3
        );
        lat_of.push(c.design_latency);
    }
    // Formant's own streaming wrapper, for reference and as a check that the
    // frame path above is the same RNNoise the app runs.
    {
        let mut fd = formant_core::dsp::Denoise::new();
        let streamed: Vec<f32> = lat_clean.iter().chain(std::iter::repeat_n(&0.0, TAIL)).map(|&x| fd.process(x)).collect();
        let (lag, corr) = find_lag(&lat_clean, &streamed, 4000);
        let mut d = Rnnoise::new();
        let (framed, _) = run(&mut d, &lat_clean);
        let diff = streamed[FRAME..].iter().zip(&framed).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        println!(
            "formant Denoise wrapper: measured {lag} samples = {:.1} ms (corr {corr:.3}); Denoise::latency() reports {} samples; max diff vs frame path {diff:.2e}",
            lag as f32 / SRF * 1e3,
            formant_core::dsp::Denoise::latency()
        );
    }

    // ------------------------------------------------ quality: synthetic speech
    println!("\nQUALITY, SYNTHETIC SPEECH + NOISE (clean reference known)");
    let mut sources = Vec::new();
    for (vname, f0, seed) in [("male", 115.0, 0x5EED_0010u32), ("female", 210.0, 0x5EED_0020u32)] {
        let (clean, speech) = synth_speech(10.0, f0, seed);
        sources.push((format!("synth_{vname}"), clean, speech));
    }
    score_mixes(&cs, &lat_of, &dir, &sources);

    // ------------------------------------------------ quality: real voice
    if args.voices.is_empty() {
        println!("\nREAL VOICE: no --voice files given, skipped.");
        println!("\nWAVs in {}", dir.display());
        return;
    }
    let mut real = Vec::new();
    for path in &args.voices {
        match read_wav(path) {
            Ok((x, sr)) => {
                let stem = path.file_stem().unwrap().to_string_lossy().replace(' ', "_");
                real.push((format!("real_{stem}"), resample(&x, sr, SR)));
            }
            Err(e) => println!("{}: {e}", path.display()),
        }
    }

    println!("\nREAL VOICE AS RECORDED (no clean reference; 20 ms frames classed on the input level)");
    println!("floor: mean level of the quietest 15% of frames (the pauses), dBFS. nr: floor in minus floor out (output floored at -120 dBFS).");
    println!("peak: loudest 20 ms frame, dBFS. speech: level change on the loudest 30% of frames, output vs input, dB. lag: measured delay, samples.");
    print!("{:<20} {:>6} {:>8} {:>8}", "file", "sec", "floor_in", "peak_in");
    for c in &cs {
        print!(" | {:>14} {:>6} {:>7} {:>5}", format!("{}_floor", c.label), "nr", "speech", "lag");
    }
    println!();
    let blk = (0.02 * SRF) as usize;
    let frame_e = |v: &[f32]| -> Vec<f64> { v.chunks_exact(blk).map(|c| c.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / blk as f64).collect() };
    for (name, x) in &real {
        write_wav(&dir.join(format!("{name}_in.wav")), x);
        let ein = frame_e(x);
        let mut sorted = ein.clone();
        sorted.sort_by(f64::total_cmp);
        let lo = sorted[(sorted.len() as f32 * 0.15) as usize];
        let hi = sorted[(sorted.len() as f32 * 0.70) as usize];
        let quiet: Vec<usize> = (0..ein.len()).filter(|&i| ein[i] <= lo).collect();
        let loud: Vec<usize> = (0..ein.len()).filter(|&i| ein[i] >= hi).collect();
        let mean_at = |e: &[f64], idx: &[usize]| idx.iter().map(|&i| e[i]).sum::<f64>() / idx.len().max(1) as f64;
        let floor_in = db(mean_at(&ein, &quiet).max(1e-12));
        let peak_in = db(*sorted.last().unwrap());
        print!("{:<20} {:>6.1} {:>8.1} {:>8.1}", name, x.len() as f32 / SRF, floor_in, peak_in);
        for (ci, c) in cs.iter().enumerate() {
            let mut d = (c.make)();
            let (out, _) = run(d.as_mut(), x);
            let (lag, _) = find_lag(x, &out, 4000);
            let y = aligned(&out, lat_of[ci], x.len());
            let eout = frame_e(&y);
            let floor_out = db(mean_at(&eout, &quiet).max(1e-12));
            let speech = db(mean_at(&eout, &loud) / mean_at(&ein, &loud));
            print!(" | {:>14.1} {:>6.1} {:>7.2} {:>5}", floor_out, floor_in - floor_out, speech, lag);
            write_wav(&dir.join(format!("{name}_{}.wav", c.label)), &y);
        }
        println!();
    }

    // The recordings are close to clean, so they also serve as a real-speech
    // reference: mix them with the same noises and score like the synthetic set.
    println!("\nQUALITY, REAL VOICE + SYNTHETIC NOISE (the recording is the clean reference)");
    let sources: Vec<(String, Vec<f32>, Vec<bool>)> = real
        .iter()
        .map(|(name, x)| {
            // Speech = 20 ms frames within 35 dB of the loudest frame.
            let e = frame_e(x);
            let top = e.iter().copied().fold(0.0f64, f64::max);
            let mut mask = vec![false; x.len()];
            for (i, &fe) in e.iter().enumerate() {
                if fe > top * 10f64.powf(-3.5) {
                    mask[i * blk..(i + 1) * blk].iter_mut().for_each(|m| *m = true);
                }
            }
            let k = 0.08 / active_rms(x, &mask).max(1e-9);
            (name.clone(), x.iter().map(|v| v * k).collect(), mask)
        })
        .collect();
    score_mixes(&cs, &lat_of, &dir, &sources);

    println!("\nWAVs in {}", dir.display());
}

const NOISES: [Noise; 5] = [Noise::White, Noise::Pink, Noise::Hum, Noise::Keyboard, Noise::Fan];
const SNRS: [f32; 2] = [0.0, 10.0];

/// Mix each clean source with every noise at every SNR, run every denoiser,
/// print one row per mix, then the mean per denoiser and noise type.
fn score_mixes(cs: &[Contender], lat_of: &[usize], dir: &Path, sources: &[(String, Vec<f32>, Vec<bool>)]) {
    println!("SNR = active speech RMS over noise RMS. si_in: SI-SDR of the noisy input against the clean speech, dB.");
    println!("<name>_si: SI-SDR of the output; d_si: improvement. pause_nr: noise reduction in speech pauses, dB (output floored at -120 dBFS).");
    println!("speech: output level vs clean level inside speech regions, dB (negative = speech attenuated).");
    print!("{:<20} {:<9} {:>4} {:>7}", "source", "noise", "snr", "si_in");
    for c in cs {
        print!(" | {:>10} {:>6} {:>8} {:>7}", format!("{}_si", c.label), "d_si", "pause_nr", "speech");
    }
    println!();
    // sums[denoiser][noise] = (d_si, pause_nr, speech, count)
    let mut sums = vec![[(0.0f32, 0.0f32, 0.0f32, 0usize); NOISES.len()]; cs.len()];
    for (si, (name, clean0, speech)) in sources.iter().enumerate() {
        let pauses = pause_mask(speech);
        write_wav(&dir.join(format!("{name}_clean.wav")), clean0);
        for (ni, kind) in NOISES.iter().enumerate() {
            let raw = make_noise(*kind, clean0.len(), 0xA5A5 ^ (si as u32 * 104_729) ^ (ni as u32 * 7919 + 1));
            let nrms = (raw.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / raw.len() as f64).sqrt() as f32;
            for snr in SNRS {
                let g = active_rms(clean0, speech) / 10f32.powf(snr / 20.0) / nrms;
                let mut clean = clean0.clone();
                let mut noisy: Vec<f32> = clean.iter().zip(&raw).map(|(s, n)| s + g * n).collect();
                // Keep the mix under full scale; scale the reference with it.
                let peak = noisy.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                if peak > 0.95 {
                    let k = 0.95 / peak;
                    noisy.iter_mut().for_each(|v| *v *= k);
                    clean.iter_mut().for_each(|v| *v *= k);
                }
                let tag = format!("{name}_{}_{}dB", kind.name(), snr as i32);
                write_wav(&dir.join(format!("{tag}_noisy.wav")), &noisy);
                let si_in = si_sdr(&noisy, &clean, SKIP);
                print!("{:<20} {:<9} {:>4} {:>7.2}", name, kind.name(), snr as i32, si_in);
                for (ci, c) in cs.iter().enumerate() {
                    let mut d = (c.make)();
                    let (out, _) = run(d.as_mut(), &noisy);
                    let y = aligned(&out, lat_of[ci], noisy.len());
                    let si_out = si_sdr(&y, &clean, SKIP);
                    let nr = db(energy(&noisy, &pauses, SKIP) / energy(&y, &pauses, SKIP).max(1e-12));
                    let sp = db(energy(&y, speech, SKIP) / energy(&clean, speech, SKIP));
                    print!(" | {:>10.2} {:>6.2} {:>8.1} {:>7.2}", si_out, si_out - si_in, nr, sp);
                    let s = &mut sums[ci][ni];
                    s.0 += si_out - si_in;
                    s.1 += nr;
                    s.2 += sp;
                    s.3 += 1;
                    write_wav(&dir.join(format!("{tag}_{}.wav", c.label)), &y);
                }
                println!();
            }
        }
    }
    println!("mean per denoiser and noise (d_si / pause_nr / speech, dB):");
    print!("{:<10}", "");
    for kind in NOISES {
        print!(" {:>22}", kind.name());
    }
    println!(" {:>22}", "all");
    for (c, row) in cs.iter().zip(&sums) {
        print!("{:<10}", c.label);
        let mut all = (0.0f32, 0.0f32, 0.0f32, 0usize);
        for s in row {
            let n = s.3.max(1) as f32;
            print!(" {:>22}", format!("{:.1} / {:.1} / {:.2}", s.0 / n, s.1 / n, s.2 / n));
            all = (all.0 + s.0, all.1 + s.1, all.2 + s.2, all.3 + s.3);
        }
        let n = all.3.max(1) as f32;
        println!(" {:>22}", format!("{:.1} / {:.1} / {:.2}", all.0 / n, all.1 / n, all.2 / n));
    }
}

