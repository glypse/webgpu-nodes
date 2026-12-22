//! Decoding audio files for analysis. Every file is resampled to the block
//! rate and keeps its channels; compressed formats aren't read yet.

use std::io::Cursor;

use audioadapter::Adapter as _;
use audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Async, FixedAsync, Resampler, SincInterpolationParameters, WindowFunction};
use thiserror::Error;

use super::asset::MAX_AUDIO_CHANNELS;
use crate::nodes::block::BLOCK_RATE;

/// The sample rates read, in Hz. A file's rate sets how far its samples are
/// stretched to the block rate, so an absurd claim would blow up memory.
const MIN_SAMPLE_RATE: u32 = 8_000;
const MAX_SAMPLE_RATE: u32 = 384_000;

/// Decoded audio: its channels as samples at [`BLOCK_RATE`].
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedAudio {
    channels: Vec<Vec<f32>>,
    /// The file's length in seconds, as it was.
    pub seconds: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum AudioError {
    #[error("only WAV files can be read so far")]
    Unsupported,
    #[error("{0}")]
    Malformed(String),
    #[error("it has no samples")]
    Empty,
}

impl DecodedAudio {
    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    /// The samples of channel `index`, or of the mix of all channels (their mean) for `None`.
    pub fn samples(&self, channel: Option<usize>) -> Option<Vec<f32>> {
        match channel {
            Some(index) => self.channels.get(index).cloned(),
            None => {
                let count = self.channels.len() as f32;
                let frames = self.channels.first()?.len();
                Some(
                    (0..frames)
                        .map(|i| self.channels.iter().map(|c| c[i]).sum::<f32>() / count)
                        .collect(),
                )
            }
        }
    }
}

/// Decodes a WAV file: its channels resampled to [`BLOCK_RATE`].
pub fn decode_wav(bytes: &[u8]) -> Result<DecodedAudio, AudioError> {
    if !bytes.starts_with(b"RIFF") {
        return Err(AudioError::Unsupported);
    }
    let mut reader = hound::WavReader::new(Cursor::new(bytes))
        .map_err(|e| AudioError::Malformed(e.to_string()))?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    if channels == 0 || spec.channels as u32 > MAX_AUDIO_CHANNELS {
        return Err(AudioError::Malformed(format!(
            "it has {} channels, and up to {MAX_AUDIO_CHANNELS} are read",
            spec.channels
        )));
    }
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .map_err(|e| AudioError::Malformed(e.to_string()))?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 * scale))
                .collect::<Result<_, _>>()
                .map_err(|e| AudioError::Malformed(e.to_string()))?
        }
    };
    let frames = interleaved.len() / channels;
    let mut deinterleaved = vec![Vec::with_capacity(frames); channels];
    for frame in interleaved.chunks_exact(channels) {
        for (channel, &x) in deinterleaved.iter_mut().zip(frame) {
            channel.push(x);
        }
    }
    DecodedAudio::from_channels(deinterleaved, spec.sample_rate)
}

impl DecodedAudio {
    /// Audio from its channels as they were decoded, at `rate` Hz. Each is
    /// resampled to the block rate; an empty channel list, a silent file, or a rate
    /// outside [`MIN_SAMPLE_RATE`] to [`MAX_SAMPLE_RATE`] is refused.
    pub fn from_channels(channels: Vec<Vec<f32>>, rate: u32) -> Result<Self, AudioError> {
        if channels.is_empty() || channels.len() as u32 > MAX_AUDIO_CHANNELS {
            return Err(AudioError::Malformed(format!(
                "it has {} channels, and up to {MAX_AUDIO_CHANNELS} are read",
                channels.len()
            )));
        }
        let frames = channels[0].len();
        if frames == 0 {
            return Err(AudioError::Empty);
        }
        if channels.iter().any(|c| c.len() != frames) {
            return Err(AudioError::Malformed(
                "its channels differ in length".into(),
            ));
        }
        if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&rate) {
            return Err(AudioError::Malformed(format!(
                "it has a sample rate of {rate} Hz, and rates from {MIN_SAMPLE_RATE} to {MAX_SAMPLE_RATE} Hz are read"
            )));
        }
        let seconds = frames as f64 / f64::from(rate);
        let channels = resample(channels, rate)?;
        Ok(Self { channels, seconds })
    }
}

/// Resamples each channel from `from` Hz to the block rate with a windowed
/// sinc (Blackman-Harris 2, 256 taps), which band-limits the result to the
/// new Nyquist frequency.
fn resample(channels: Vec<Vec<f32>>, from: u32) -> Result<Vec<Vec<f32>>, AudioError> {
    let target = BLOCK_RATE as u32;
    if from == target {
        return Ok(channels);
    }
    let count = channels.len();
    let frames = channels[0].len();
    let interleaved: Vec<f64> = (0..frames)
        .flat_map(|i| channels.iter().map(move |c| f64::from(c[i])))
        .collect();
    let parameters = SincInterpolationParameters::new(256, WindowFunction::BlackmanHarris2);
    let malformed =
        |e: &dyn std::fmt::Display| AudioError::Malformed(format!("it can't be resampled: {e}"));
    let mut resampler = Async::<f64>::new_sinc(
        f64::from(target) / f64::from(from),
        1.1,
        &parameters,
        1024,
        count,
        FixedAsync::Input,
    )
    .map_err(|e| malformed(&e))?;
    let input = InterleavedSlice::new(&interleaved, count, frames).map_err(|e| malformed(&e))?;
    let output = resampler
        .process_all(&input, frames, None)
        .map_err(|e| malformed(&e))?;
    let out_frames = output.frames();
    let mut out = vec![Vec::with_capacity(out_frames); count];
    for i in 0..out_frames {
        for (c, channel) in out.iter_mut().enumerate() {
            channel.push(output.read_sample(c, i).unwrap_or(0.0) as f32);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_at(rate: u32) -> Result<DecodedAudio, AudioError> {
        DecodedAudio::from_channels(vec![vec![0.5; 16]], rate)
    }

    #[test]
    fn a_rate_below_the_range_is_refused_with_the_range() {
        for rate in [0, 1, MIN_SAMPLE_RATE - 1] {
            let Err(AudioError::Malformed(message)) = decode_at(rate) else {
                panic!("{rate} Hz is accepted");
            };
            assert!(message.contains(&format!("{rate} Hz")), "{message}");
            assert!(
                message.contains("8000") && message.contains("384000"),
                "{message}"
            );
        }
    }

    #[test]
    fn a_rate_above_the_range_is_refused() {
        for rate in [MAX_SAMPLE_RATE + 1, u32::MAX] {
            assert!(matches!(decode_at(rate), Err(AudioError::Malformed(_))));
        }
    }

    #[test]
    fn the_ends_of_the_range_are_accepted() {
        for rate in [
            MIN_SAMPLE_RATE,
            MIN_SAMPLE_RATE + 1,
            MAX_SAMPLE_RATE - 1,
            MAX_SAMPLE_RATE,
        ] {
            assert!(decode_at(rate).is_ok(), "{rate} Hz is refused");
        }
    }
}
