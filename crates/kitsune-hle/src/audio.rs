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

/// Plays the DSP's output on a host device: resamples the queued 32728 Hz stereo to the device
/// rate and follows the pace at which the emulation produces it, without changing the pitch.
///
/// The emulation delivers sound a video frame at a time while the device asks for it in its own
/// blocks, so the amount queued swings by tens of milliseconds even when both run at exactly the
/// same rate. Following that swing with the playback speed makes the pitch wobble, and even a
/// slow follower of a hundredth is heard on a held note (an engine, a chord). So the speed is
/// never touched. While the queue stays between a low mark and a full mark the sound goes out
/// as it came. Past the marks the queue itself is made longer or shorter by a splice: a stretch
/// of some milliseconds is played twice, or left out, joined where the two sides are most
/// alike and faded across the join. That costs a moment of doubled or missing sound, once,
/// where a speed change would bend every note for as long as it lasts.
#[derive(Debug, Clone)]
pub struct Playback {
    /// Source frames per device frame.
    step: f64,
    device_rate: f64,
    previous: [f32; 2],
    next: [f32; 2],
    phase: f64,
    /// Slow average of the queue length, in samples.
    level: f64,
    starved: bool,
    /// Splices made so far: stretches played twice, and stretches left out.
    splices: (u64, u64),
}

impl Playback {
    /// Queue length the splices steer towards, in samples (two per stereo frame): 100 ms.
    pub const TARGET: usize = SAMPLE_RATE as usize / 5;
    /// With fewer samples queued than this a stretch is played twice: the emulation is not
    /// keeping the console's pace.
    pub const LOW: usize = Self::TARGET * 2 / 5;
    /// When the slow average of the queue is above this the excess is left out: the device is
    /// a little slower than the console, or the emulation ran ahead to catch up.
    pub const FULL: usize = Self::TARGET * 2;
    /// Above this many queued samples the excess is left out at once.
    pub const HIGH: usize = SAMPLE_RATE as usize;
    /// Time constant of the queue average, in seconds.
    const AVERAGE: f64 = 1.0;
    /// Frames of a stretch played twice: 20 ms.
    const GRAIN: usize = SAMPLE_RATE as usize / 50;
    /// Frames a join is faded across: about 5 ms.
    const FADE: usize = 160;
    /// Frames over which the best place for a join is looked for.
    const SEARCH: usize = 256;

    /// A player for a device running at `device_rate` Hz. It starts silent until enough is queued.
    pub fn new(device_rate: u32) -> Self {
        Self {
            step: f64::from(SAMPLE_RATE) / f64::from(device_rate.max(1)),
            device_rate: f64::from(device_rate.max(1)),
            previous: [0.0; 2],
            next: [0.0; 2],
            phase: 0.0,
            level: Self::TARGET as f64,
            starved: true,
            splices: (0, 0),
        }
    }

    /// How many stretches were played twice and how many were left out so far.
    pub fn splices(&self) -> (u64, u64) {
        self.splices
    }

    /// Whether it is silent, waiting for the queue to fill.
    pub fn is_starved(&self) -> bool {
        self.starved
    }

    /// Where in `samples` (interleaved stereo), among the frames `from..to`, the `FADE` frames
    /// that follow are most like the `like` ones (both sides taken together).
    fn most_alike(samples: &[i16], like: &[i16], from: usize, to: usize) -> usize {
        let mono = |s: &[i16], frame: usize| f32::from(s[2 * frame]) + f32::from(s[2 * frame + 1]);
        let mut best = (from, f32::MIN);
        for at in from..to {
            let (mut dot, mut energy) = (0f32, 1f32);
            // Every other frame is enough to tell, and halves the work.
            for i in (0..Self::FADE).step_by(2) {
                let (a, b) = (mono(like, i), mono(samples, at + i));
                dot += a * b;
                energy += b * b;
            }
            let score = dot / energy.sqrt();
            if score > best.1 {
                best = (at, score);
            }
        }
        best.0
    }

    /// Fades from `from` into the `FADE` frames of `into`, in place.
    fn fade(from: &[i16], into: &mut [i16]) {
        for i in 0..Self::FADE {
            let t = (i + 1) as f32 / (Self::FADE + 1) as f32;
            for side in 0..2 {
                let (a, b) = (f32::from(from[2 * i + side]), f32::from(into[2 * i + side]));
                into[2 * i + side] = (a + (b - a) * t).round() as i16;
            }
        }
    }

    /// Leaves out about `excess` samples from the front of the queue: what is about to play
    /// fades into the place after them that is most like it.
    fn leave_out(queue: &mut VecDeque<i16>, excess: usize) {
        let frames = queue.len() / 2;
        let cut = excess / 2;
        if cut < Self::FADE || frames < cut + Self::SEARCH + Self::FADE {
            return;
        }
        let samples = queue.make_contiguous();
        let head = samples[..2 * Self::FADE].to_vec();
        let at = Self::most_alike(samples, &head, cut, cut + Self::SEARCH);
        Self::fade(&head, &mut samples[2 * at..2 * (at + Self::FADE)]);
        queue.drain(..2 * at);
    }

    /// Plays the first stretch of the queue twice: its end fades into the place near its
    /// beginning that is most like it. Returns whether there was enough queued to do so.
    fn play_twice(queue: &mut VecDeque<i16>) -> bool {
        if queue.len() < 2 * Self::GRAIN {
            return false;
        }
        let samples = queue.make_contiguous();
        let tail = samples[2 * (Self::GRAIN - Self::FADE)..2 * Self::GRAIN].to_vec();
        let at = Self::most_alike(samples, &tail, 0, Self::SEARCH);
        // The stretch up to its last `FADE` frames, as it is; then those frames fading into
        // the ones at `at`; and on from there, which the queue still holds.
        let mut again = samples[..2 * (Self::GRAIN - Self::FADE)].to_vec();
        Self::fade(&tail, &mut samples[2 * at..2 * (at + Self::FADE)]);
        queue.drain(..2 * at);
        for sample in again.drain(..).rev() {
            queue.push_front(sample);
        }
        true
    }

    /// Fills `out` (interleaved, `channels` samples per frame, values in -1..1) from `queue`.
    /// Mono devices get the mean of both sides; channels past the second stay silent.
    pub fn render(&mut self, queue: &mut VecDeque<i16>, out: &mut [f32], channels: usize) {
        let channels = channels.max(1);
        let mut fill = queue.len();
        if self.starved && fill >= Self::TARGET {
            (self.starved, self.level) = (false, fill as f64);
        }
        if self.starved {
            (self.previous, self.next) = ([0.0; 2], [0.0; 2]);
            out.fill(0.0);
            return;
        }
        let seconds = (out.len() / channels) as f64 / self.device_rate;
        self.level += (fill as f64 - self.level) * (seconds / Self::AVERAGE).min(1.0);
        if fill > Self::HIGH || self.level > Self::FULL as f64 {
            Self::leave_out(queue, fill - Self::TARGET);
            self.splices.1 += u64::from(queue.len() != fill);
            fill = queue.len();
            self.level = fill as f64;
        } else if fill < Self::LOW && Self::play_twice(queue) {
            self.splices.0 += 1;
        }
        for frame in out.chunks_mut(channels) {
            self.phase += self.step;
            while self.phase >= 1.0 {
                self.phase -= 1.0;
                self.previous = self.next;
                self.next = match (queue.pop_front(), queue.pop_front()) {
                    (Some(l), Some(r)) => [f32::from(l) / 32768.0, f32::from(r) / 32768.0],
                    _ => {
                        self.starved = true;
                        [0.0; 2]
                    }
                };
            }
            let t = self.phase as f32;
            let left = self.previous[0] + (self.next[0] - self.previous[0]) * t;
            let right = self.previous[1] + (self.next[1] - self.previous[1]) * t;
            for (i, sample) in frame.iter_mut().enumerate() {
                *sample = match (channels, i) {
                    (1, _) => (left + right) / 2.0,
                    (_, 0) => left,
                    (_, 1) => right,
                    _ => 0.0,
                };
            }
        }
    }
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

    /// Takes `bytes` as the buffer's contents from byte `at` on: what the application wrote
    /// there since the buffer started. Bytes past the buffer's end are ignored.
    pub fn rewrite(&mut self, at: usize, bytes: &[u8]) {
        if let Some(old) = self.data.get_mut(at..) {
            let len = old.len().min(bytes.len());
            old[..len].copy_from_slice(&bytes[..len]);
        }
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

    /// Runs `seconds` of playback on a 48 kHz device asking for 512 frames at a time while the
    /// emulation delivers a video frame's worth of a 440 Hz tone every `1 / pace` frames.
    /// Returns the player, how many blocks came out silent after the first five seconds, the
    /// most the queue held after them, and the largest step between two samples played.
    fn play(pace: f64, seconds: f64) -> (Playback, usize, usize, f32) {
        let frame = 4_481_136.0 / 268_111_856.0;
        let per_frame = (f64::from(SAMPLE_RATE) * frame).round() as usize;
        let mut queue = VecDeque::new();
        let mut playback = Playback::new(48_000);
        let (mut now, mut next_frame, mut made) = (0.0, 0.0, 0u64);
        let (mut silent, mut most, mut step, mut last) = (0, 0, 0f32, 0f32);
        let mut out = [0f32; 1024];
        while now < seconds {
            now += 512.0 / 48_000.0;
            while next_frame <= now {
                for _ in 0..per_frame {
                    let phase = made as f64 * 440.0 / f64::from(SAMPLE_RATE);
                    let sample = ((phase * std::f64::consts::TAU).sin() * 8000.0) as i16;
                    queue.extend([sample, sample]);
                    made += 1;
                }
                next_frame += frame / pace;
            }
            playback.render(&mut queue, &mut out, 2);
            if now > 5.0 {
                silent += usize::from(playback.is_starved());
                most = most.max(queue.len());
                for &sample in out.iter().step_by(2) {
                    step = step.max((sample - last).abs());
                    last = sample;
                }
            } else {
                last = out[1022];
            }
        }
        (playback, silent, most, step)
    }

    /// The largest step between two samples of the tone `play` makes, played untouched.
    const TONE_STEP: f32 = 8000.0 / 32768.0 * 440.0 * std::f32::consts::TAU / 48_000.0;

    #[test]
    fn playback_leaves_the_sound_alone_when_the_emulation_keeps_pace() {
        let (playback, silent, _, step) = play(1.0, 40.0);
        assert_eq!((silent, playback.splices()), (0, (0, 0)));
        assert!(step < TONE_STEP * 1.05, "step {step}");
    }

    #[test]
    fn playback_repeats_stretches_instead_of_breaking_up_when_the_emulation_is_slow() {
        for pace in [0.5, 0.8] {
            let (playback, silent, _, step) = play(pace, 30.0);
            assert_eq!(silent, 0, "pace {pace}");
            assert!(playback.splices().0 > 0 && playback.splices().1 == 0);
            // A join lands where the wave is alike, so the tone goes on without a click: no
            // step much larger than the tone's own.
            assert!(step < TONE_STEP * 3.0, "pace {pace}: step {step}");
        }
    }

    #[test]
    fn playback_leaves_out_stretches_when_the_queue_grows() {
        let (playback, silent, most, step) = play(1.03, 60.0);
        assert_eq!(silent, 0);
        assert!(playback.splices().1 > 0 && playback.splices().0 == 0);
        assert!(most < Playback::HIGH, "the queue reached {most}");
        assert!(step < TONE_STEP * 3.0, "step {step}");
    }

    #[test]
    fn playback_waits_for_the_target_and_interpolates_between_samples() {
        // A device at half the DSP's rate reads every second frame; at twice the rate it also
        // reads the midpoints.
        let ramp = |n: i16| -> VecDeque<i16> { (0..n).flat_map(|i| [i * 8, -i * 8]).collect() };
        let mut playback = Playback::new(SAMPLE_RATE * 2);
        let mut few = ramp(100);
        let mut out = [1f32; 12];
        playback.render(&mut few, &mut out, 2);
        assert!(playback.is_starved() && out == [0.0; 12] && few.len() == 200);
        let mut queue = ramp(Playback::TARGET as i16 / 2 + 1);
        playback.render(&mut queue, &mut out, 2);
        assert!(!playback.is_starved());
        // Starts from silence, then walks the ramp half a source frame at a time.
        let unit = 8.0 / 32768.0;
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        for (got, want) in left.iter().zip([0.0, 0.0, 0.0, 0.0, 0.5 * unit, unit]) {
            assert!((got - want).abs() < unit / 100.0, "{left:?}");
        }
        assert!((out[11] + unit).abs() < unit / 100.0);
        // Mono gets the mean of both sides.
        let mut mono = [1f32; 4];
        playback.render(&mut queue, &mut mono, 1);
        assert_eq!(mono, [0.0; 4]);
    }
}
