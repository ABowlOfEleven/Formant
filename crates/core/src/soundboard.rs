//! The soundboard: short sounds mixed into the output.
//!
//! The window decodes a sound file to 48 kHz stereo and hands the frames to
//! the audio thread. [`SoundPlayer`] mixes the sounds that play into the
//! signal for other apps and into the headphones. The sounds do not go
//! through the effect chain.

use std::sync::Arc;

use crate::backend::Frame;
use crate::types::SAMPLE_RATE;

/// Sounds that can play at the same time. One more replaces the oldest.
pub const VOICES: usize = 8;

/// Length of the fade when a sound is stopped, in frames.
const FADE_FRAMES: u32 = SAMPLE_RATE / 100; // 10 ms

/// The frames of one decoded sound.
pub type SoundData = Arc<[Frame]>;

struct Voice {
    /// The id of the sound, so that a second press starts it again.
    id: u64,
    data: SoundData,
    position: usize,
    gain: f32,
    /// Frames of fade left, when the voice is being stopped.
    fading: Option<u32>,
    /// Larger is newer.
    started: u64,
}

/// The audio thread's side of the soundboard. `play` and `mix` do not
/// allocate.
#[derive(Default)]
pub struct SoundPlayer {
    voices: [Option<Voice>; VOICES],
    starts: u64,
}

impl SoundPlayer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a sound. If the sound with this id plays already, it fades out
    /// and the new one starts from the beginning.
    pub fn play(&mut self, id: u64, data: SoundData, gain: f32) {
        for voice in self.voices.iter_mut().flatten() {
            if voice.id == id && voice.fading.is_none() {
                voice.fading = Some(FADE_FRAMES);
            }
        }
        self.starts += 1;
        let voice = Voice { id, data, position: 0, gain, fading: None, started: self.starts };
        // A free voice, or else the oldest one.
        let slot = match self.voices.iter().position(Option::is_none) {
            Some(free) => free,
            None => {
                let oldest = self.voices.iter().enumerate().min_by_key(|(_, v)| v.as_ref().map_or(0, |v| v.started));
                oldest.map_or(0, |(i, _)| i)
            }
        };
        self.voices[slot] = Some(voice);
    }

    /// Fade out every sound.
    pub fn stop_all(&mut self) {
        for voice in self.voices.iter_mut().flatten() {
            voice.fading.get_or_insert(FADE_FRAMES);
        }
    }

    /// Sounds that play at this time.
    pub fn active(&self) -> usize {
        self.voices.iter().flatten().count()
    }

    /// Add the sounds to `main` at full level and to `monitor` at
    /// `monitor_gain`. The two have the same length.
    pub fn mix(&mut self, main: &mut [Frame], monitor: &mut [Frame], monitor_gain: f32) {
        for slot in &mut self.voices {
            let Some(voice) = slot else { continue };
            let mut done = false;
            for (out, mon) in main.iter_mut().zip(monitor.iter_mut()) {
                let Some(&[l, r]) = voice.data.get(voice.position) else {
                    done = true;
                    break;
                };
                voice.position += 1;
                let mut gain = voice.gain;
                if let Some(left) = &mut voice.fading {
                    gain *= *left as f32 / FADE_FRAMES as f32;
                    if *left == 0 {
                        done = true;
                        break;
                    }
                    *left -= 1;
                }
                out[0] += l * gain;
                out[1] += r * gain;
                mon[0] += l * gain * monitor_gain;
                mon[1] += r * gain * monitor_gain;
            }
            if done || voice.position >= voice.data.len() {
                *slot = None;
            }
        }
    }
}

/// Convert decoded audio to the 48 kHz stereo frames the player uses.
///
/// `samples` holds `channels` values for each moment in time. One channel
/// goes to both sides. Of three or more channels, the first two are used.
/// The rate changes with a cubic curve through the four nearest samples.
pub fn to_frames(samples: &[f32], channels: usize, rate: u32) -> Vec<Frame> {
    if channels == 0 || rate == 0 {
        return Vec::new();
    }
    let source: Vec<Frame> = samples
        .chunks_exact(channels)
        .map(|c| if channels == 1 { [c[0], c[0]] } else { [c[0], c[1]] })
        .map(|[l, r]| [if l.is_finite() { l } else { 0.0 }, if r.is_finite() { r } else { 0.0 }])
        .collect();
    if rate == SAMPLE_RATE || source.is_empty() {
        return source;
    }
    let step = rate as f64 / SAMPLE_RATE as f64;
    let length = (source.len() as f64 / step) as usize;
    let at = |i: isize| source[i.clamp(0, source.len() as isize - 1) as usize];
    (0..length)
        .map(|n| {
            let position = n as f64 * step;
            let i = position.floor() as isize;
            let t = (position - i as f64) as f32;
            let (p0, p1, p2, p3) = (at(i - 1), at(i), at(i + 1), at(i + 2));
            let side = |s: usize| {
                // Catmull-Rom.
                let (a, b, c, d) = (p0[s], p1[s], p2[s], p3[s]);
                b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a)))
            };
            [side(0), side(1)]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(value: f32, frames: usize) -> SoundData {
        vec![[value, -value]; frames].into()
    }

    fn mix(player: &mut SoundPlayer, frames: usize, monitor_gain: f32) -> (Vec<Frame>, Vec<Frame>) {
        let (mut main, mut monitor) = (vec![[0.1, 0.1]; frames], vec![[0.0; 2]; frames]);
        player.mix(&mut main, &mut monitor, monitor_gain);
        (main, monitor)
    }

    #[test]
    fn a_sound_is_added_to_the_voice_and_ends() {
        let mut player = SoundPlayer::new();
        player.play(1, sound(0.5, 100), 0.5);
        let (main, monitor) = mix(&mut player, 150, 0.5);
        assert_eq!(main[0], [0.35, -0.15]);
        assert_eq!(monitor[0], [0.125, -0.125]);
        assert_eq!(main[99], [0.35, -0.15]);
        assert_eq!(main[100], [0.1, 0.1]);
        assert_eq!(player.active(), 0);
    }

    #[test]
    fn a_sound_continues_across_blocks() {
        let mut player = SoundPlayer::new();
        player.play(1, sound(0.5, 100), 1.0);
        mix(&mut player, 60, 1.0);
        assert_eq!(player.active(), 1);
        let (main, _) = mix(&mut player, 60, 1.0);
        assert_eq!(main[39], [0.6, -0.4]);
        assert_eq!(main[40], [0.1, 0.1]);
    }

    #[test]
    fn two_sounds_play_together() {
        let mut player = SoundPlayer::new();
        player.play(1, sound(0.25, 50), 1.0);
        player.play(2, sound(0.5, 50), 1.0);
        let (main, _) = mix(&mut player, 10, 1.0);
        assert_eq!(main[0], [0.85, -0.65]);
    }

    #[test]
    fn a_second_press_starts_the_sound_again() {
        let mut player = SoundPlayer::new();
        player.play(1, sound(0.5, 48_000), 1.0);
        mix(&mut player, 1000, 1.0);
        player.play(1, sound(0.5, 48_000), 1.0);
        assert_eq!(player.active(), 2, "the first one fades while the second starts");
        mix(&mut player, 1000, 1.0);
        assert_eq!(player.active(), 1);
    }

    #[test]
    fn stop_fades_every_sound_out() {
        let mut player = SoundPlayer::new();
        player.play(1, sound(0.5, 48_000), 1.0);
        player.play(2, sound(0.5, 48_000), 1.0);
        player.stop_all();
        let (main, _) = mix(&mut player, 1000, 1.0);
        assert!(main[10][0] < main[0][0], "the level falls");
        assert_eq!(main[999], [0.1, 0.1]);
        assert_eq!(player.active(), 0);
    }

    #[test]
    fn one_more_sound_than_voices_replaces_the_oldest() {
        let mut player = SoundPlayer::new();
        for id in 0..VOICES as u64 + 1 {
            player.play(id, sound(0.01, 48_000), 1.0);
        }
        assert_eq!(player.active(), VOICES);
        assert!(player.voices.iter().flatten().all(|v| v.id != 0));
    }

    #[test]
    fn mono_goes_to_both_sides_and_extra_channels_are_dropped() {
        assert_eq!(to_frames(&[0.5, -0.5], 1, SAMPLE_RATE), vec![[0.5, 0.5], [-0.5, -0.5]]);
        assert_eq!(to_frames(&[0.1, 0.2, 0.3, 0.4, 0.5, 0.6], 3, SAMPLE_RATE), vec![[0.1, 0.2], [0.4, 0.5]]);
        assert!(to_frames(&[f32::NAN], 1, SAMPLE_RATE)[0][0] == 0.0);
        assert!(to_frames(&[0.5], 0, SAMPLE_RATE).is_empty());
    }

    #[test]
    fn another_rate_keeps_the_length_in_time_and_the_pitch() {
        // One second of a 441 Hz sine at 44.1 kHz.
        let input: Vec<f32> =
            (0..44_100).map(|i| (std::f32::consts::TAU * 441.0 * i as f32 / 44_100.0).sin()).collect();
        let out = to_frames(&input, 1, 44_100);
        assert_eq!(out.len(), 48_000);
        let worst = out
            .iter()
            .enumerate()
            .take(47_900)
            .map(|(n, f)| (f[0] - (std::f32::consts::TAU * 441.0 * n as f32 / 48_000.0).sin()).abs())
            .fold(0.0f32, f32::max);
        assert!(worst < 1e-3, "error {worst}");
    }
}
