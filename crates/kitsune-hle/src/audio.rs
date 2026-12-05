//! Sample decoding for the DSP's inputs: PCM8, PCM16 and Nintendo's 4-bit ADPCM.
//!
//! The buffer formats are the ones listed on 3dbrew's "DSP Memory Region" page (codec 0 = PCM8,
//! 1 = PCM16, 2 = ADPCM; two channels are interleaved). The ADPCM layout is the widely documented
//! "DSP-ADPCM": 8-byte frames of one header byte (predictor index in the high nibble, shift in the
//! low one) and 14 signed 4-bit samples, each reconstructed from the two previous outputs with a
//! pair of signed 5.11 fixed-point coefficients. **Not verified against hardware.**

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Output sample rate of the DSP in Hz.
pub const SAMPLE_RATE: u32 = 32_728;
/// Stereo frames produced per DSP audio frame.
pub const SAMPLES_PER_FRAME: usize = 160;
/// Samples (two per stereo frame) kept for a consumer that has fallen behind; older ones are
/// dropped.
const SINK_CAPACITY: usize = SAMPLE_RATE as usize * 2;

/// Interleaved stereo samples (left, right) the DSP has produced and nobody has consumed yet.
pub type SharedAudio = Arc<Mutex<VecDeque<i16>>>;

/// Appends one audio frame to `sink`, dropping the oldest samples if the consumer is behind.
pub fn push_frame(sink: &SharedAudio, left: &[i16], right: &[i16]) {
    let Ok(mut queue) = sink.lock() else {
        return;
    };
    for (l, r) in left.iter().zip(right) {
        queue.push_back(*l);
        queue.push_back(*r);
    }
    let excess = queue.len().saturating_sub(SINK_CAPACITY);
    queue.drain(..excess & !1);
}

/// How a buffer's bytes encode samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Codec {
    /// Signed 8-bit.
    #[default]
    Pcm8,
    /// Signed 16-bit little-endian.
    Pcm16,
    /// 4-bit ADPCM (mono only).
    Adpcm,
}

/// A source's sample format (the `Format` word of its configuration).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Format {
    /// The codec.
    pub codec: Codec,
    /// Whether samples come in left/right pairs.
    pub stereo: bool,
}

impl Format {
    /// Decodes the configuration's format word: bits 0..=1 channel count (2 = stereo), bits 2..=3
    /// codec.
    pub fn from_word(word: u16) -> Self {
        let codec = match (word >> 2) & 3 {
            0 => Codec::Pcm8,
            1 => Codec::Pcm16,
            _ => Codec::Adpcm,
        };
        Self {
            codec,
            // ADPCM carries one channel.
            stereo: word & 3 == 2 && codec != Codec::Adpcm,
        }
    }

    /// Bytes holding `samples` samples (per channel).
    pub fn byte_len(self, samples: u32) -> usize {
        let samples = samples as usize;
        let channels = if self.stereo { 2 } else { 1 };
        match self.codec {
            Codec::Pcm8 => samples * channels,
            Codec::Pcm16 => samples * channels * 2,
            Codec::Adpcm => samples.div_ceil(14) * 8,
        }
    }
}

/// ADPCM decoder state carried from sample to sample (and from buffer to buffer in a stream).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdpcmState {
    /// Header byte of the frame being decoded.
    pub header: u8,
    /// The two previous outputs, most recent first.
    pub history: [i16; 2],
}

/// A buffer being played: its bytes and how far decoding has got.
#[derive(Clone, Debug, Default)]
pub struct Decoder {
    data: Vec<u8>,
    format: Format,
    /// Index of the next sample to decode.
    next: u32,
}

impl Decoder {
    /// Starts decoding `data` at sample `start`.
    pub fn new(data: Vec<u8>, format: Format, start: u32) -> Self {
        Self {
            data,
            format,
            next: start,
        }
    }

    /// The same buffer, from its first sample.
    #[must_use]
    pub fn rewound(mut self) -> Self {
        self.next = 0;
        self
    }

    /// Decodes the next sample as a (left, right) pair; a mono sample is returned on both sides.
    /// Past the end of the data the result is silence.
    pub fn next(&mut self, adpcm: &mut AdpcmState, coefficients: &[i16; 16]) -> [i16; 2] {
        let i = self.next as usize;
        self.next += 1;
        let byte = |at: usize| self.data.get(at).copied().unwrap_or(0);
        let word = |at: usize| i16::from_le_bytes([byte(at), byte(at + 1)]);
        match (self.format.codec, self.format.stereo) {
            (Codec::Pcm8, false) => {
                let s = i16::from(byte(i) as i8) << 8;
                [s, s]
            }
            (Codec::Pcm8, true) => [
                i16::from(byte(2 * i) as i8) << 8,
                i16::from(byte(2 * i + 1) as i8) << 8,
            ],
            (Codec::Pcm16, false) => {
                let s = word(2 * i);
                [s, s]
            }
            (Codec::Pcm16, true) => [word(4 * i), word(4 * i + 2)],
            (Codec::Adpcm, _) => {
                let (frame, k) = (i / 14, i % 14);
                if k == 0 {
                    adpcm.header = byte(frame * 8);
                }
                let packed = byte(frame * 8 + 1 + k / 2);
                let nibble = if k % 2 == 0 {
                    packed >> 4
                } else {
                    packed & 0xF
                };
                let s = decode_adpcm(nibble, adpcm, coefficients);
                [s, s]
            }
        }
    }
}

/// Reconstructs one ADPCM sample from its 4-bit code and updates the history.
fn decode_adpcm(nibble: u8, state: &mut AdpcmState, coefficients: &[i16; 16]) -> i16 {
    let code = i32::from(((nibble << 4) as i8) >> 4);
    let shift = u32::from(state.header & 0xF);
    let predictor = usize::from((state.header >> 4) & 7);
    let (c1, c2) = (
        i32::from(coefficients[predictor * 2]),
        i32::from(coefficients[predictor * 2 + 1]),
    );
    let predicted = c1 * i32::from(state.history[0]) + c2 * i32::from(state.history[1]);
    // Shifts above 12 do not occur in valid data; the widening keeps a corrupt header harmless.
    let delta = (i64::from(code) << shift) << 11;
    let value = ((delta + 1024 + i64::from(predicted)) >> 11)
        .clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
    state.history = [value, state.history[0]];
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_format_word_selects_codec_and_channels() {
        assert_eq!(
            Format::from_word(0x0009),
            Format {
                codec: Codec::Adpcm,
                stereo: false
            }
        );
        assert_eq!(
            Format::from_word(0x0006),
            Format {
                codec: Codec::Pcm16,
                stereo: true
            }
        );
        assert_eq!(Format::from_word(0x0006).byte_len(10), 40);
        assert_eq!(Format::from_word(0x0001).byte_len(10), 10);
        assert_eq!(Format::from_word(0x0009).byte_len(15), 16, "two frames");
    }

    #[test]
    fn pcm_samples_are_read_in_order() {
        let (mut state, coef) = (AdpcmState::default(), [0i16; 16]);
        let mono8 = Format::from_word(1);
        let mut d = Decoder::new(vec![0x7F, 0x80, 0x01], mono8, 1);
        assert_eq!(d.next(&mut state, &coef), [-0x8000, -0x8000]);
        assert_eq!(d.next(&mut state, &coef), [0x100, 0x100]);
        assert_eq!(d.next(&mut state, &coef), [0, 0], "past the end");
        let stereo16 = Format::from_word(6);
        let mut d = Decoder::new(vec![0x34, 0x12, 0xFE, 0xFF], stereo16, 0);
        assert_eq!(d.next(&mut state, &coef), [0x1234, -2]);
    }

    #[test]
    fn adpcm_reconstructs_from_the_shift_and_the_history() {
        // Predictor 1 with coefficients (1.0, -0.5) in 5.11; frame header: predictor 1, shift 2.
        let mut coef = [0i16; 16];
        (coef[2], coef[3]) = (0x800, -0x400);
        let data = vec![0x12, 0x3F, 0x10, 0, 0, 0, 0, 0];
        let mut d = Decoder::new(data, Format::from_word(9), 0);
        let mut state = AdpcmState::default();
        // 3 << 2 = 12 with no history.
        assert_eq!(d.next(&mut state, &coef)[0], 12);
        // -1 << 2 = -4, plus 1.0 * 12.
        assert_eq!(d.next(&mut state, &coef)[0], 8);
        // 1 << 2 = 4, plus 1.0 * 8 - 0.5 * 12.
        assert_eq!(d.next(&mut state, &coef)[0], 6);
        assert_eq!(state.history, [6, 8]);
    }

    #[test]
    fn the_sink_keeps_only_the_most_recent_samples() {
        let sink = SharedAudio::default();
        for i in 0..500 {
            push_frame(&sink, &[i; SAMPLES_PER_FRAME], &[-i; SAMPLES_PER_FRAME]);
        }
        let q = sink.lock().unwrap();
        assert!(q.len() <= SINK_CAPACITY && q.len() % 2 == 0);
        assert_eq!((q[q.len() - 2], q[q.len() - 1]), (499, -499));
    }
}
