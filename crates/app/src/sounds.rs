//! Soundboard files: decode an audio file for the audio thread.

use std::path::Path;

use anyhow::{anyhow, bail, Context};
use formant_core::soundboard::{to_frames, SoundData};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// File types the open dialog offers.
pub const EXTENSIONS: [&str; 5] = ["wav", "mp3", "ogg", "flac", "oga"];

/// Longest sound, in seconds. A longer file is cut. Two minutes of stereo
/// audio is 46 MB in memory.
pub const MAX_SECONDS: usize = 120;

/// Decode a file to 48 kHz stereo frames.
pub fn load(path: &Path) -> anyhow::Result<SoundData> {
    let file = std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(extension);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, stream, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|_| anyhow!("not an audio file that Formant can read (WAV, MP3, OGG or FLAC)"))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| anyhow!("the file has no audio in it"))?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|_| anyhow!("Formant cannot decode this kind of audio"))?;

    let mut samples: Vec<f32> = Vec::new();
    let (mut channels, mut rate) = (0usize, 0u32);
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            // The end of the file comes as an I/O error.
            Err(Error::IoError(_)) | Err(Error::ResetRequired) => break,
            Err(e) => bail!("the file is damaged: {e}"),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // One bad packet: skip it and go on.
            Err(Error::DecodeError(_)) => continue,
            Err(Error::IoError(_)) => break,
            Err(e) => bail!("the file is damaged: {e}"),
        };
        let spec = *decoded.spec();
        if channels == 0 {
            channels = spec.channels.count();
            rate = spec.rate;
        } else if spec.channels.count() != channels || spec.rate != rate {
            break; // A file that changes format part way: keep the first part.
        }
        let mut buffer = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        buffer.copy_interleaved_ref(decoded);
        samples.extend_from_slice(buffer.samples());
        if samples.len() >= MAX_SECONDS * rate as usize * channels {
            samples.truncate(MAX_SECONDS * rate as usize * channels);
            break;
        }
    }
    let frames = to_frames(&samples, channels, rate);
    if frames.is_empty() {
        bail!("the file has no audio in it");
    }
    Ok(frames.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 16-bit PCM WAV file with a ramp in it.
    fn wav(channels: u16, rate: u32, frames: usize) -> Vec<u8> {
        let data: Vec<u8> = (0..frames * channels as usize).flat_map(|i| ((i % 100) as i16 * 100).to_le_bytes()).collect();
        let mut out = Vec::new();
        out.extend(b"RIFF");
        out.extend((36 + data.len() as u32).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(channels.to_le_bytes());
        out.extend(rate.to_le_bytes());
        out.extend((rate * channels as u32 * 2).to_le_bytes());
        out.extend((channels * 2).to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    fn temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("formant-test-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_wav_file_becomes_48k_stereo() {
        let path = temp("mono.wav", &wav(1, 24_000, 2400));
        let sound = load(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(sound.len(), 4800);
        assert_eq!(sound[100][0], sound[100][1]);
        assert!(sound.iter().any(|f| f[0].abs() > 0.1));
    }

    #[test]
    fn a_file_that_is_not_audio_gives_a_reason() {
        let path = temp("notes.wav", b"this is a text file, not a sound");
        let error = load(&path).unwrap_err().to_string();
        std::fs::remove_file(&path).unwrap();
        assert!(error.contains("not an audio file"), "{error}");
        assert!(load(Path::new("no-such-file.wav")).is_err());
    }
}
