//! `dsp::DSP`, the audio DSP service (start-up subset).
//!
//! Command headers come from 3dbrew's DSP Services list; the page gives names only, so the
//! parameter and reply layouts below follow from the headers' word counts and are **unverified**
//! beyond that. No DSP is emulated: the firmware is "loaded" without running and no pipe or
//! semaphore traffic is produced, except for one **synthetic** firmware answer: a write to pipe 2
//! (which software uses to ask the firmware where its shared structures are) is answered with 15
//! u16 addresses of our own layout, in the `0x1FF50000` area described on 3dbrew's "DSP Memory
//! Region" page, and the pipe's interrupt event is signalled. The structures start zeroed. The
//! real firmware's pipe protocol is not documented there, so this answer is a stand-in that lets
//! start-up proceed; it says nothing about audio behaviour. Everything else is refused and
//! reported so the next missing command shows up in the diagnostics.

use std::collections::{HashMap, VecDeque};

use kitsune_errors::Result;
use kitsune_gpu::pica::phys_to_virt;
use kitsune_kernel::{
    HleService, IpcRequest, IpcResponse, Object, ResetType, ResultCode, ServiceContext,
};
use kitsune_memory::{AddressSpace, Perm};

use crate::audio::{self, AdpcmState, Decoder, Format, SharedAudio};

mod cmd {
    pub const RECV_DATA: u16 = 0x0001;
    pub const RECV_DATA_IS_READY: u16 = 0x0002;
    pub const CONVERT_PROCESS_ADDRESS_FROM_DSP_DRAM: u16 = 0x000C;
    pub const WRITE_PROCESS_PIPE: u16 = 0x000D;
    pub const READ_PIPE: u16 = 0x000E;
    pub const GET_PIPE_READABLE_SIZE: u16 = 0x000F;
    pub const READ_PIPE_IF_POSSIBLE: u16 = 0x0010;
    pub const SET_SEMAPHORE: u16 = 0x0007;
    pub const LOAD_COMPONENT: u16 = 0x0011;
    pub const UNLOAD_COMPONENT: u16 = 0x0012;
    pub const FLUSH_DATA_CACHE: u16 = 0x0013;
    pub const INVALIDATE_DATA_CACHE: u16 = 0x0014;
    pub const REGISTER_INTERRUPT_EVENTS: u16 = 0x0015;
    pub const GET_SEMAPHORE_EVENT_HANDLE: u16 = 0x0016;
    pub const SET_SEMAPHORE_MASK: u16 = 0x0017;
    pub const GET_HEADPHONE_STATUS: u16 = 0x001F;
}

/// Process address of the start of the DSP data RAM window.
pub const DSP_DRAM: u32 = 0x1FF4_0000;
/// Size of the window we map (covers both 0x8000-byte shared areas).
pub const DSP_DRAM_SIZE: u32 = 0x4_0000;
/// The two DSP shared-memory regions (double buffered), as process addresses.
const REGION0: u32 = 0x1FF5_0000;
const REGION1: u32 = 0x1FF7_0000;
/// Byte offset of the `DspStatus` structure inside a region (DSP word 0x8400).
const DSP_STATUS_OFFSET: u32 = 0x800;
/// Byte offset of the frame counter (the last `u16` of a region, DSP word 0xBFFF).
const FRAME_COUNTER_OFFSET: u32 = 0x7FFE;
/// DSP word addresses of the 15 shared structures, in the order the audio pipe returns them.
/// Layout follows the public DSP shared-memory format (frame counter first, then the source
/// configuration/status, coefficients, configuration, status, samples, ...).
const STRUCT_ADDRS: [u16; 15] = [
    0xBFFF, // frame counter
    0x9E92, // source configurations
    0x8680, // source statuses
    0xA792, // ADPCM coefficients
    0x9430, // DSP configuration
    0x8400, // DSP status
    0x8540, // final mix samples
    0x9492, // intermediate mix samples
    0x8710, // compressor table
    0x8410, // DSP debug info
    0xA912, // surround-related
    0xAA12, // surround-related
    0xAAD2, // surround-related
    0xAC52, // surround-related
    0xAC5C, // surround-related
];

const NUM_SOURCES: usize = 24;
const SAMPLES_PER_FRAME: u32 = 160;
/// Region-relative byte offset of a structure (DSP word address minus the 0x8000 region base, in
/// words, times two).
const SRC_CONFIG_OFFSET: u32 = 0x3D24; // (0x9E92 - 0x8000) * 2
const SRC_STATUS_OFFSET: u32 = 0xD00; // (0x8680 - 0x8000) * 2
const FINAL_MIX_OFFSET: u32 = 0xA80; // (0x8540 - 0x8000) * 2
const ADPCM_COEF_OFFSET: u32 = 0x4F24; // (0xA792 - 0x8000) * 2
const DSP_CONFIG_OFFSET: u32 = 0x2860; // (0x9430 - 0x8000) * 2
const INTERMEDIATE_MIX_OFFSET: u32 = 0x2924; // (0x9492 - 0x8000) * 2
// Field offsets within the DSP configuration.
/// Three floats: the main mix's volume, then what each auxiliary mix comes back with.
const DSP_VOLUMES: u32 = 4;
/// 0 for one channel, 1 for two, 2 for surround.
const DSP_OUTPUT_FORMAT: u32 = 22;
/// 0: a sum that does not fit wraps around; 1: it stays at the limit.
const DSP_CLIPPING: u32 = 24;
/// Two words: whether each auxiliary mix goes through the application.
const DSP_AUX_BUS_ENABLE: u32 = 40;
const DSP_CONFIG_SIZE: u32 = 44;
/// The mixes an input is added to: the main one and two auxiliary ones, each of four
/// channels (front left and right, back left and right).
const MIXES: usize = 3;
const CHANNELS: usize = 4;
/// Fastest playback rate honoured, as a multiple of the output rate.
const MAX_RATE: f32 = 32.0;
/// One `SourceConfiguration::Configuration` is 0xC0 bytes.
const CFG_SIZE: u32 = 0xC0;
// Field offsets within a source configuration.
const CFG_GAIN: u32 = 4;
const CFG_RATE: u32 = 52;
/// Bit 0: the one-pole filter is on; bit 1: the two-pole one.
const CFG_FILTERS: u32 = 58;
/// The one-pole filter: b0 and a1, 16-bit with 15 bits of fraction.
const CFG_SIMPLE_FILTER: u32 = 60;
/// The two-pole filter: a2, a1, b2, b1 and b0, 16-bit with 14 bits of fraction.
const CFG_BIQUAD_FILTER: u32 = 64;
const CFG_EMBED_ADDR: u32 = 172;
const CFG_FORMAT: u32 = 180;
const CFG_EMBED_ADPCM: u32 = 182;
const CFG_EMBED_FLAGS: u32 = 188;
const CFG_BUFFERS_DIRTY: u32 = 74;
const CFG_BUFFERS: u32 = 76;
const CFG_ENABLE: u32 = 160;
const CFG_SYNC: u32 = 162;
const CFG_PLAY_POSITION: u32 = 164;
const CFG_EMBED_LENGTH: u32 = 176;
const CFG_EMBED_ID: u32 = 190;
// Field offsets within a queued Buffer (20 bytes).
const BUF_LENGTH: u32 = 4;
const BUF_ADPCM: u32 = 8;
const BUF_ADPCM_DIRTY: u32 = 14;
const BUF_LOOP: u32 = 15;
const BUF_ID: u32 = 16;
const BUF_SIZE: u32 = 20;

/// Per-source playback state the DSP firmware keeps across audio frames.
#[derive(Clone, Debug, Default)]
struct SourceState {
    /// Samples into the current buffer.
    pos: u32,
    /// Length of the current buffer in samples (0 = none).
    cur_len: u32,
    /// Buffer id of the current buffer.
    cur_id: u16,
    /// Buffer id most recently finished.
    last_id: u16,
    playing: bool,
    /// Set when `current_buffer_id` changed since the last status write.
    dirty: bool,
    /// Buffers the application queued but the DSP has not reached yet.
    queue: VecDeque<(u16, u32, bool)>,
}

/// Reads the little-endian `u16` frame counter at `addr`, or 0 if it is not mapped.
fn read_counter(mem: &AddressSpace, addr: u32) -> u16 {
    mem.read_bytes(addr, 2)
        .ok()
        .and_then(|b| b.try_into().ok())
        .map(u16::from_le_bytes)
        .unwrap_or(0)
}

/// Which shared-memory region (0 or 1) holds the newest data: the one with the higher frame
/// counter, with the wraparound cases handled the way the DSP firmware does.
fn current_region(c0: u16, c1: u16) -> u8 {
    if c0 == 0xFFFF && c1 != 0xFFFE {
        return 1;
    }
    if c1 == 0xFFFF && c0 != 0xFFFE {
        return 0;
    }
    u8::from(c0 <= c1)
}

/// The audio DSP service.
#[derive(Debug, Default)]
pub struct Dsp {
    semaphore_event: Option<u32>,
    /// Whether a component has been loaded.
    pub loaded: bool,
    /// Last semaphore value and mask written.
    pub semaphore: (u16, u16),
    /// Events registered with `RegisterInterruptEvents`: (interrupt, channel, event handle).
    pub interrupt_events: Vec<(u32, u32, u32)>,
    /// Bytes the "firmware" has queued for software, per pipe channel.
    pipes: HashMap<u32, VecDeque<u8>>,
    /// The application asked the firmware to shut down and has not started it again.
    shut_down: bool,
    /// Virtual tick of the next audio frame, once the pipe has been set up.
    next_frame: Option<u64>,
    /// Audio frames "processed" so far.
    pub frames: u64,
    /// Per-source playback state (24 sources).
    sources: Vec<SourceState>,
    /// Per-source decoding state (not part of a snapshot).
    voices: Vec<Voice>,
    /// Where the mixed output goes, if anyone is listening.
    audio: Option<SharedAudio>,
    /// The application has written the DSP configuration (not part of a snapshot).
    configured: bool,
}

/// Virtual ticks per DSP audio frame: 160 samples at 32728 Hz on a 268.11 MHz clock.
pub const TICKS_PER_AUDIO_FRAME: u64 = 268_111_856 * 160 / 32_728;

impl Dsp {
    /// Service name.
    pub const NAME: &'static str = "dsp::DSP";

    /// Creates the service.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates the service and has it publish the audio it mixes into `sink`.
    pub fn with_audio(sink: SharedAudio) -> Self {
        Self {
            audio: Some(sink),
            ..Self::default()
        }
    }
}

impl Dsp {
    /// Queues the synthetic "where are the structures" answer on pipe 2 and signals its event.
    fn answer_pipe_2(&mut self, ctx: &mut ServiceContext<'_>) -> Result<()> {
        if ctx.mem.query(DSP_DRAM).2.is_none() {
            ctx.mem.map_zeroed(DSP_DRAM, DSP_DRAM_SIZE, Perm::RW)?;
        }
        let queue = self.pipes.entry(2).or_default();
        queue.extend((STRUCT_ADDRS.len() as u16).to_le_bytes());
        for &address in &STRUCT_ADDRS {
            queue.extend(address.to_le_bytes());
        }
        let events: Vec<u32> = self
            .interrupt_events
            .iter()
            .filter(|(interrupt, channel, _)| *interrupt == 2 && *channel == 2)
            .map(|e| e.2)
            .collect();
        for handle in events {
            ctx.signal_event(handle);
        }
        if self.next_frame.is_none() {
            self.next_frame = Some(0);
        }
        Ok(())
    }

    /// Runs the DSP for one audio frame: takes the buffers the application queued, decodes,
    /// resamples and filters every playing input, adds it to the main mix and the two
    /// auxiliary ones with its gains, brings the three together into the stereo output and
    /// writes each input's status. An auxiliary mix the application asked to process itself
    /// (its reverberation and delay) is handed to it and what it left of the frame before
    /// is taken back. The DSP's own delay and reverberation effects, surround processing and
    /// the compressor are not applied.
    fn audio_tick(&mut self, ctx: &mut ServiceContext<'_>, region: u32) -> Result<()> {
        if self.sources.len() != NUM_SOURCES {
            self.sources = vec![SourceState::default(); NUM_SOURCES];
        }
        if self.voices.len() != NUM_SOURCES {
            self.voices = vec![Voice::default(); NUM_SOURCES];
        }
        let mut mixes = [[[0f32; SAMPLES_PER_FRAME as usize]; CHANNELS]; MIXES];
        for (i, (s, voice)) in self.sources.iter_mut().zip(&mut self.voices).enumerate() {
            let cfg = region + SRC_CONFIG_OFFSET + i as u32 * CFG_SIZE;
            let st = region + SRC_STATUS_OFFSET + i as u32 * 12;
            let Ok(raw) = ctx.mem.read_bytes(cfg, CFG_SIZE as usize) else {
                continue;
            };
            let config = SourceConfig(&raw);
            if !config.enabled() {
                s.playing = false;
                *voice = Voice::default();
                ctx.mem.kernel_write(st, &[0u8; 12])?;
                continue;
            }
            // The application bumps the sync count when it starts a new sound on an input, so a
            // change ends whatever was playing (a looping buffer would otherwise never yield).
            let sync = config.u16(CFG_SYNC);
            // So does a new embedded buffer: the application writes one to start a sound or to
            // restart a stream elsewhere, and queues what follows it in the same frame.
            if voice.sync.is_some_and(|seen| seen != sync) || config.embedded().len > 0 {
                s.playing = false;
                s.pos = 0;
                s.queue.clear();
                voice.stop();
                voice.pending.clear();
            }
            voice.sync = Some(sync);
            let dirty = config.u16(CFG_BUFFERS_DIRTY);
            for b in 0..4u32 {
                if dirty & (1 << b) != 0 {
                    let buffer = config.buffer(b);
                    if buffer.len > 0 {
                        s.queue.push_back((buffer.id, buffer.len, buffer.looping));
                        voice.pending.insert(buffer.id, buffer);
                    }
                }
            }
            if dirty != 0 {
                ctx.mem
                    .kernel_write(cfg + CFG_BUFFERS_DIRTY, &0u16.to_le_bytes())?;
            }
            let format = Format::from_word(config.u16(CFG_FORMAT));
            if !s.playing {
                // The buffer embedded in the configuration is the first one of a sound; the
                // queued ones follow it (a looping sound queues its loop behind its start).
                let embedded = config.embedded();
                if embedded.len > 0 {
                    s.cur_id = embedded.id;
                    s.cur_len = embedded.len;
                    s.pos = config.u32_dsp(CFG_PLAY_POSITION).min(embedded.len - 1);
                    s.playing = true;
                    voice.pending.insert(embedded.id, embedded);
                    voice.start(ctx.mem, &config, embedded.id, format, s.pos);
                    ctx.mem
                        .kernel_write(cfg + CFG_EMBED_LENGTH, &0u32.to_le_bytes())?;
                } else if let Some((id, len, _)) = s.queue.pop_front() {
                    s.cur_id = id;
                    s.cur_len = len;
                    s.pos = 0;
                    s.playing = true;
                    voice.start(ctx.mem, &config, id, format, 0);
                }
            }
            if s.playing && s.cur_len > 0 {
                let coefficients = adpcm_coefficients(ctx.mem, region, i);
                let rate = config.f32(CFG_RATE);
                // A rate that is not a sane number plays nothing rather than stalling the loop.
                let rate = if rate.is_finite() {
                    rate.clamp(0.0, MAX_RATE)
                } else {
                    0.0
                };
                // Where the input goes: (mix, channel, gain before, gain now), for the gains
                // that are not zero. A channel takes the input's left or right as it is itself
                // left or right. A gain that changed is reached little by little over the
                // frame: a game moves a sound's volume and side every frame (an engine, a kart
                // going by), and a step every 160 samples is heard as a buzz. A sound that is
                // only now starting has no gain before. (The slope is not checked against the
                // console.)
                let mut sends = [(0usize, 0usize, 0f32, 0f32); MIXES * CHANNELS];
                let mut sent = 0;
                let earlier = voice.gains;
                for at in 0..MIXES * CHANNELS {
                    let gain = config.f32(CFG_GAIN + 4 * at as u32);
                    let gain = if gain.is_finite() { gain } else { 0.0 };
                    let before = earlier.map_or(gain, |g| g[at]);
                    if gain != 0.0 || before != 0.0 {
                        sends[sent] = (at / CHANNELS, at % CHANNELS, before, gain);
                        sent += 1;
                    }
                    voice.gains.get_or_insert([0.0; MIXES * CHANNELS])[at] = gain;
                }
                // A buffer that loops is one the application may go on writing to while it
                // plays (a stream kept in a ring), so what this frame will play is read again.
                if voice.looping {
                    let ahead = (rate * SAMPLES_PER_FRAME as f32).ceil() as u32 + 2;
                    voice.reread(ctx.mem, s.pos, ahead);
                }
                let filters = config.filters();
                let mut played = [[0f32; 2]; SAMPLES_PER_FRAME as usize];
                for out in &mut played {
                    voice.phase += rate;
                    while voice.phase >= 1.0 && s.playing {
                        voice.phase -= 1.0;
                        voice.step(&coefficients);
                        s.pos += 1;
                        if s.pos < s.cur_len {
                            continue;
                        }
                        // The current buffer is over: on to the next queued one, around again
                        // if it loops, or stop.
                        s.last_id = s.cur_id;
                        s.pos = 0;
                        if let Some((id, len, _)) = s.queue.pop_front() {
                            s.dirty = true;
                            s.cur_id = id;
                            s.cur_len = len;
                            voice.start(ctx.mem, &config, id, format, 0);
                        } else if voice.looping {
                            voice.restart();
                        } else {
                            // Nothing left to play: the input reports no current buffer, which
                            // is how the application learns that a one-shot sound is over.
                            s.playing = false;
                            s.dirty = true;
                            s.cur_id = 0;
                            voice.stop();
                        }
                    }
                    *out = voice.filtered(&filters);
                }
                for &(mix, channel, before, gain) in &sends[..sent] {
                    let to = mixes[mix][channel].iter_mut().zip(&played);
                    if before == gain {
                        to.for_each(|(to, sample)| *to += sample[channel % 2] * gain);
                    } else {
                        let step = (gain - before) / SAMPLES_PER_FRAME as f32;
                        for (n, (to, sample)) in to.enumerate() {
                            *to += sample[channel % 2] * (before + step * (n + 1) as f32);
                        }
                    }
                }
            }
            // The application ORs the fields it changed into the dirty flags and leaves clearing
            // them to the DSP. (What each bit means is not used: the whole configuration is read.)
            if config.u32_dsp(0) != 0 {
                ctx.mem.kernel_write(cfg, &0u32.to_le_bytes())?;
            }
            let dsp_pos = s.pos.rotate_right(16); // stored as two words, high first
            let mut buf = [0u8; 12];
            buf[0] = 1; // is_enabled
            buf[1] = u8::from(s.dirty);
            buf[2..4].copy_from_slice(&config.u16(CFG_SYNC).to_le_bytes());
            buf[4..8].copy_from_slice(&dsp_pos.to_le_bytes());
            buf[8..10].copy_from_slice(&s.cur_id.to_le_bytes());
            buf[10..12].copy_from_slice(&s.last_id.to_le_bytes());
            s.dirty = false;
            ctx.mem.kernel_write(st, &buf)?;
        }
        let pcm = self.final_mix(ctx, region, &mixes)?;
        // The output structure holds the left channel's samples, then the right's.
        let mut out = Vec::with_capacity(SAMPLES_PER_FRAME as usize * 4);
        for sample in pcm.iter().flatten() {
            out.extend(sample.to_le_bytes());
        }
        ctx.mem.kernel_write(region + FINAL_MIX_OFFSET, &out)?;
        if let Some(sink) = &self.audio {
            audio::push_frame(sink, &pcm[0], &pcm[1]);
        }
        Ok(())
    }
}

impl Dsp {
    /// Brings the main mix and the auxiliary ones together as the DSP configuration says,
    /// and gives the frame's left and right samples.
    fn final_mix(
        &mut self,
        ctx: &mut ServiceContext<'_>,
        region: u32,
        mixes: &[[[f32; SAMPLES_PER_FRAME as usize]; CHANNELS]; MIXES],
    ) -> Result<[[i16; SAMPLES_PER_FRAME as usize]; 2]> {
        // A configuration that is not there, or that the application has not written yet,
        // is the one the DSP starts with: everything at full volume, straight to two
        // speakers. The application marks what it writes in the first two words; after a
        // snapshot is loaded, volumes that are not all zero show it has written them.
        let raw = ctx
            .mem
            .read_bytes(region + DSP_CONFIG_OFFSET, DSP_CONFIG_SIZE as usize)
            .unwrap_or_default();
        let written = |at: usize, len: usize| {
            raw.get(at..at + len)
                .is_some_and(|b| b.iter().any(|b| *b != 0))
        };
        self.configured |= written(0, 4) || written(DSP_VOLUMES as usize, 12);
        let raw = if self.configured { raw } else { Vec::new() };
        let word = |at: u32| {
            let at = at as usize;
            raw.get(at..at + 2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
        };
        let volume = |index: u32| {
            let at = (DSP_VOLUMES + 4 * index) as usize;
            raw.get(at..at + 4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .filter(|v| v.is_finite())
                .unwrap_or(1.0)
        };
        let mut quad = mixes[0].map(|channel| channel.map(|v| v * volume(0)));
        for aux in 0..MIXES - 1 {
            let comes_back = volume(aux as u32 + 1);
            let through = word(DSP_AUX_BUS_ENABLE + 2 * aux as u32).is_some_and(|w| w != 0);
            let at =
                region + INTERMEDIATE_MIX_OFFSET + (aux * CHANNELS) as u32 * SAMPLES_PER_FRAME * 4;
            let size = CHANNELS * SAMPLES_PER_FRAME as usize * 4;
            // Through the application: what it made of the frame before comes back, and
            // this frame's goes to it. Each sample is 32 bits as two words, the high one
            // first.
            let returned = through.then(|| ctx.mem.read_bytes(at, size).ok()).flatten();
            for (channel, out) in quad.iter_mut().enumerate() {
                for (n, out) in out.iter_mut().enumerate() {
                    let back = match &returned {
                        Some(bytes) => {
                            let b = &bytes[(channel * SAMPLES_PER_FRAME as usize + n) * 4..][..4];
                            let value = u32::from(u16::from_le_bytes([b[0], b[1]])) << 16
                                | u32::from(u16::from_le_bytes([b[2], b[3]]));
                            value as i32 as f32
                        }
                        None => mixes[aux + 1][channel][n],
                    };
                    *out += back * comes_back;
                }
            }
            if through {
                let mut bytes = Vec::with_capacity(size);
                for sample in mixes[aux + 1].iter().flatten() {
                    let value = sample.clamp(-2_147_483_600.0, 2_147_483_600.0) as i32 as u32;
                    bytes.extend(((value >> 16) as u16).to_le_bytes());
                    bytes.extend((value as u16).to_le_bytes());
                }
                ctx.mem.kernel_write(at, &bytes)?;
            }
        }
        // Two speakers: each side is its front and its back. One: both carry half of all.
        let mono = word(DSP_OUTPUT_FORMAT) == Some(0);
        let wraps = word(DSP_CLIPPING) == Some(0);
        let (mono, wraps) = (mono && self.configured, wraps && self.configured);
        let mut pcm = [[0i16; SAMPLES_PER_FRAME as usize]; 2];
        for n in 0..SAMPLES_PER_FRAME as usize {
            let (left, right) = (quad[0][n] + quad[2][n], quad[1][n] + quad[3][n]);
            let sides = if mono {
                [(left + right) / 2.0; 2]
            } else {
                [left, right]
            };
            for (side, value) in sides.into_iter().enumerate() {
                // The sums are kept whole up to here and rounded once, to the nearest.
                let value = value.round();
                pcm[side][n] = if wraps {
                    value.clamp(-2_147_483_600.0, 2_147_483_600.0) as i32 as i16
                } else {
                    value.clamp(-32768.0, 32767.0) as i16
                };
            }
        }
        Ok(pcm)
    }
}

/// The filters of an input, as its configuration gives them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Filters {
    /// The one-pole filter's b0 and a1 (15 bits of fraction), if it is on.
    simple: Option<[i16; 2]>,
    /// The two-pole filter's a2, a1, b2, b1 and b0 (14 bits of fraction), if it is on.
    biquad: Option<[i16; 5]>,
}

/// What an input's filters remember of one channel.
#[derive(Clone, Copy, Debug, Default)]
struct FilterState {
    /// The one-pole filter's last output.
    simple: i32,
    /// The two-pole filter's last two inputs and last two outputs, newest first.
    inputs: [i32; 2],
    outputs: [i32; 2],
}

impl FilterState {
    /// One sample through `filters`: the one-pole filter, then the two-pole one, each
    /// staying within 16 bits.
    fn run(&mut self, filters: &Filters, sample: f32) -> f32 {
        let fits = |v: i64| v.clamp(-32768, 32767) as i32;
        let mut x = fits(sample as i64);
        if let Some([b0, a1]) = filters.simple {
            let y = (i64::from(b0) * i64::from(x) + i64::from(a1) * i64::from(self.simple)) >> 15;
            self.simple = fits(y);
            x = self.simple;
        }
        if let Some([a2, a1, b2, b1, b0]) = filters.biquad {
            let sum = i64::from(b0) * i64::from(x)
                + i64::from(b1) * i64::from(self.inputs[0])
                + i64::from(b2) * i64::from(self.inputs[1])
                + i64::from(a1) * i64::from(self.outputs[0])
                + i64::from(a2) * i64::from(self.outputs[1]);
            let y = fits(sum >> 14);
            self.inputs = [x, self.inputs[0]];
            self.outputs = [y, self.outputs[0]];
            x = y;
        }
        x as f32
    }
}

/// The 16 ADPCM coefficients of input `source` (zeros if the structure is not mapped).
fn adpcm_coefficients(mem: &AddressSpace, region: u32, source: usize) -> [i16; 16] {
    let mut out = [0i16; 16];
    if let Ok(raw) = mem.read_bytes(region + ADPCM_COEF_OFFSET + source as u32 * 32, 32) {
        for (c, b) in out.iter_mut().zip(raw.as_chunks::<2>().0) {
            *c = i16::from_le_bytes(*b);
        }
    }
    out
}

/// A buffer an input was told to play.
#[derive(Clone, Copy, Debug, Default)]
struct BufferInfo {
    /// Physical address of the sample data.
    addr: u32,
    /// Length in samples.
    len: u32,
    /// ADPCM state to start from, when the application supplied one.
    adpcm: Option<AdpcmState>,
    looping: bool,
    id: u16,
}

/// One input's 192-byte configuration, as the application wrote it.
struct SourceConfig<'a>(&'a [u8]);

impl SourceConfig<'_> {
    fn u16(&self, at: u32) -> u16 {
        let at = at as usize;
        u16::from_le_bytes([self.0[at], self.0[at + 1]])
    }

    /// A 32-bit value stored as two 16-bit words, high word first.
    fn u32_dsp(&self, at: u32) -> u32 {
        u32::from(self.u16(at)) << 16 | u32::from(self.u16(at + 2))
    }

    fn f32(&self, at: u32) -> f32 {
        let at = at as usize;
        f32::from_le_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }

    fn enabled(&self) -> bool {
        self.0[CFG_ENABLE as usize] != 0
    }

    fn filters(&self) -> Filters {
        let on = self.u16(CFG_FILTERS);
        let at = |from: u32, k: u32| self.u16(from + 2 * k) as i16;
        Filters {
            simple: (on & 1 != 0).then(|| [0, 1].map(|k| at(CFG_SIMPLE_FILTER, k))),
            biquad: (on & 2 != 0).then(|| [0, 1, 2, 3, 4].map(|k| at(CFG_BIQUAD_FILTER, k))),
        }
    }

    /// The ADPCM data block at `at`: predictor/scale byte, padding, y[n-1], y[n-2].
    fn adpcm(&self, at: u32) -> AdpcmState {
        AdpcmState {
            header: self.0[at as usize],
            history: [self.u16(at + 2) as i16, self.u16(at + 4) as i16],
        }
    }

    /// Slot `slot` of the buffer queue.
    fn buffer(&self, slot: u32) -> BufferInfo {
        let at = CFG_BUFFERS + slot * BUF_SIZE;
        BufferInfo {
            addr: self.u32_dsp(at),
            len: self.u32_dsp(at + BUF_LENGTH),
            adpcm: (self.0[(at + BUF_ADPCM_DIRTY) as usize] != 0)
                .then(|| self.adpcm(at + BUF_ADPCM)),
            looping: self.0[(at + BUF_LOOP) as usize] != 0,
            id: self.u16(at + BUF_ID),
        }
    }

    /// The embedded buffer (the one an input starts with).
    fn embedded(&self) -> BufferInfo {
        let flags = self.u16(CFG_EMBED_FLAGS);
        BufferInfo {
            addr: self.u32_dsp(CFG_EMBED_ADDR),
            len: self.u32_dsp(CFG_EMBED_LENGTH),
            adpcm: (flags & 1 != 0).then(|| self.adpcm(CFG_EMBED_ADPCM)),
            looping: flags & 2 != 0,
            id: self.u16(CFG_EMBED_ID),
        }
    }

    /// The buffer with id `id`, if the configuration still describes it.
    fn find(&self, id: u16) -> Option<BufferInfo> {
        (0..4)
            .map(|slot| self.buffer(slot))
            .chain([self.embedded()])
            .find(|b| b.id == id && b.len > 0)
    }
}

/// Decoding state of one input. It is not part of a snapshot: an input that was playing when a
/// snapshot was taken stays silent until its next buffer starts.
#[derive(Clone, Debug, Default)]
struct Voice {
    /// The gains of the frame before, while the sound plays (see where they are used).
    gains: Option<[f32; MIXES * CHANNELS]>,
    /// Buffers queued but not started, by id (where their data is).
    pending: HashMap<u16, BufferInfo>,
    decoder: Option<Decoder>,
    /// The buffer being played, to start it again when it loops.
    current: BufferInfo,
    format: Format,
    looping: bool,
    adpcm: AdpcmState,
    /// The two most recent input samples, for interpolation.
    previous: [i16; 2],
    next: [i16; 2],
    /// Fraction of an input sample elapsed since `previous`.
    phase: f32,
    /// The configuration's sync count when last seen.
    sync: Option<u16>,
    /// What the filters remember, per channel.
    filtered: [FilterState; 2],
}

impl Voice {
    /// Starts playing buffer `id` at sample `start`.
    fn start(
        &mut self,
        mem: &AddressSpace,
        config: &SourceConfig<'_>,
        id: u16,
        format: Format,
        start: u32,
    ) {
        let info = self.pending.remove(&id).or_else(|| config.find(id));
        self.decoder = None;
        self.looping = false;
        let Some(info) = info else {
            return;
        };
        self.current = info;
        self.format = format;
        self.looping = info.looping;
        if let Some(state) = info.adpcm {
            self.adpcm = state;
        }
        // Buffers are in linear memory, given by physical address.
        self.decoder = phys_to_virt(info.addr)
            .and_then(|at| mem.read_bytes(at, format.byte_len(info.len)).ok())
            .map(|data| Decoder::new(data, format, start));
    }

    /// Plays the current buffer again from its beginning.
    fn restart(&mut self) {
        if let Some(state) = self.current.adpcm {
            self.adpcm = state;
        }
        if let Some(d) = self.decoder.take() {
            self.decoder = Some(d.rewound());
        }
    }

    /// Reads again from memory the `ahead` samples of the current buffer that follow sample
    /// `pos`, going round to its beginning when they reach its end.
    fn reread(&mut self, mem: &AddressSpace, pos: u32, ahead: u32) {
        let (info, format) = (self.current, self.format);
        let (Some(decoder), Some(base)) = (&mut self.decoder, phys_to_virt(info.addr)) else {
            return;
        };
        let end = pos.saturating_add(ahead);
        let spans = [
            (pos, end.min(info.len)),
            (0, end.saturating_sub(info.len).min(pos)),
        ];
        for (from, to) in spans {
            // Whole bytes (and whole ADPCM frames) around the samples.
            let (first, last) = (format.byte_len(from / 14 * 14), format.byte_len(to));
            if last > first
                && let Ok(bytes) = mem.read_bytes(base + first as u32, last - first)
            {
                decoder.rewrite(first, &bytes);
            }
        }
    }

    fn stop(&mut self) {
        self.gains = None;
        self.decoder = None;
        self.filtered = Default::default();
        self.pending.clear();
    }

    /// Moves on by one input sample.
    fn step(&mut self, coefficients: &[i16; 16]) {
        self.previous = self.next;
        self.next = match &mut self.decoder {
            Some(d) => d.next(&mut self.adpcm, coefficients),
            None => [0, 0],
        };
    }

    /// The output at the current phase, linearly interpolated between the two nearest input
    /// samples.
    fn sample(&self) -> [f32; 2] {
        let t = self.phase.clamp(0.0, 1.0);
        [0, 1].map(|c| {
            let (a, b) = (f32::from(self.previous[c]), f32::from(self.next[c]));
            a + (b - a) * t
        })
    }
}

impl Voice {
    /// The output at the current phase after the input's filters.
    fn filtered(&mut self, filters: &Filters) -> [f32; 2] {
        let sample = self.sample();
        if *filters == Filters::default() {
            return sample;
        }
        [0, 1].map(|c| self.filtered[c].run(filters, sample[c]))
    }
}

impl HleService for Dsp {
    fn name(&self) -> &str {
        Self::NAME
    }

    service_state!(
        semaphore_event,
        loaded,
        semaphore,
        interrupt_events,
        pipes,
        next_frame,
        frames,
        sources,
    );

    fn next_poll(&self) -> Option<u64> {
        self.next_frame
    }

    /// One audio frame has elapsed: the firmware raises the pipe-2 interrupt every frame. The
    /// shared-memory DSP status is kept healthy so the sound library's sync keeps moving; no audio
    /// is actually mixed.
    fn poll(&mut self, now: u64, ctx: &mut ServiceContext<'_>) -> Result<()> {
        self.frames += 1;
        self.next_frame = Some(kitsune_kernel::next_period(
            self.next_frame.unwrap_or(now),
            now,
            TICKS_PER_AUDIO_FRAME,
        ));
        if ctx.mem.query(DSP_DRAM).2.is_none() {
            ctx.mem.map_zeroed(DSP_DRAM, DSP_DRAM_SIZE, Perm::RW)?;
        }
        // Process the region the application most recently filled (the higher frame counter),
        // writing source statuses and the DSP status there so its sound library sees playback
        // advance (no samples are actually mixed: the final mix is silence).
        let (c0, c1) = (
            read_counter(ctx.mem, REGION0 + FRAME_COUNTER_OFFSET),
            read_counter(ctx.mem, REGION1 + FRAME_COUNTER_OFFSET),
        );
        let region = if current_region(c0, c1) == 0 {
            REGION0
        } else {
            REGION1
        };
        self.audio_tick(ctx, region)?;
        ctx.mem
            .kernel_write(region + DSP_STATUS_OFFSET, &[0u8; 32])?;
        let events: Vec<u32> = self
            .interrupt_events
            .iter()
            .filter(|(interrupt, channel, _)| *interrupt == 2 && *channel == 2)
            .map(|e| e.2)
            .collect();
        for handle in events {
            ctx.signal_event(handle);
        }
        Ok(())
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        let ok = ResultCode::SUCCESS.0;
        Ok(match request.command_id {
            cmd::SET_SEMAPHORE if request.normal.len() == 1 => {
                self.semaphore.0 = request.normal[0] as u16;
                IpcResponse::result(cmd::SET_SEMAPHORE, ResultCode::SUCCESS)
            }
            cmd::SET_SEMAPHORE_MASK if request.normal.len() == 1 => {
                self.semaphore.1 = request.normal[0] as u16;
                IpcResponse::result(cmd::SET_SEMAPHORE_MASK, ResultCode::SUCCESS)
            }
            // LoadComponent(size, program mask, data mask, buffer) -> loaded flag, buffer.
            cmd::LOAD_COMPONENT if request.normal.len() == 3 && request.translate.len() == 2 => {
                self.loaded = true;
                ctx.log(
                    Self::NAME,
                    format!(
                        "component of {:#x} bytes \"loaded\" (not run)",
                        request.normal[0]
                    ),
                );
                IpcResponse::new(
                    cmd::LOAD_COMPONENT,
                    &[ok, 1],
                    &[request.translate[0], request.translate[1]],
                )
            }
            cmd::UNLOAD_COMPONENT if request.normal.is_empty() => {
                self.loaded = false;
                // The application closes the semaphore event along with the session; the next
                // one gets a new event instead of the stale handle.
                self.semaphore_event = None;
                IpcResponse::result(cmd::UNLOAD_COMPONENT, ResultCode::SUCCESS)
            }
            // FlushDataCache / InvalidateDCache(address, size, process handle): nothing to do.
            cmd::FLUSH_DATA_CACHE | cmd::INVALIDATE_DATA_CACHE if request.normal.len() == 2 => {
                IpcResponse::result(request.command_id, ResultCode::SUCCESS)
            }
            // RegisterInterruptEvents(interrupt, channel, event handle)
            cmd::REGISTER_INTERRUPT_EVENTS
                if request.normal.len() == 2 && request.translate.len() == 2 =>
            {
                ctx.log(
                    Self::NAME,
                    format!(
                        "RegisterInterruptEvents interrupt {} channel {} event {:#x}",
                        request.normal[0], request.normal[1], request.translate[1]
                    ),
                );
                // One event per interrupt and channel: registering again replaces it, and a null
                // handle only removes it.
                let (interrupt, channel, event) =
                    (request.normal[0], request.normal[1], request.translate[1]);
                self.interrupt_events
                    .retain(|e| (e.0, e.1) != (interrupt, channel));
                if event != 0 {
                    self.interrupt_events.push((interrupt, channel, event));
                }
                IpcResponse::result(cmd::REGISTER_INTERRUPT_EVENTS, ResultCode::SUCCESS)
            }
            // GetSemaphoreEventHandle() -> event handle.
            cmd::GET_SEMAPHORE_EVENT_HANDLE if request.normal.is_empty() => {
                let handle = *self.semaphore_event.get_or_insert_with(|| {
                    ctx.handles.insert(Object::Event {
                        signaled: false,
                        reset: ResetType::OneShot,
                    })
                });
                ctx.log(Self::NAME, format!("semaphore event {handle:#x}"));
                IpcResponse::new(cmd::GET_SEMAPHORE_EVENT_HANDLE, &[ok], &[0, handle])
            }
            // ConvertProcessAddressFromDspDram(DSP word address) -> process address.
            cmd::CONVERT_PROCESS_ADDRESS_FROM_DSP_DRAM if request.normal.len() == 1 => {
                IpcResponse::new(
                    request.command_id,
                    &[ok, DSP_DRAM + (request.normal[0] & 0xFFFF) * 2],
                    &[],
                )
            }
            // WriteProcessPipe(channel, size, buffer)
            cmd::WRITE_PROCESS_PIPE
                if request.normal.len() == 2 && request.translate.len() == 2 =>
            {
                let (channel, size) = (request.normal[0], request.normal[1]);
                let data = ctx.mem.read_bytes(request.translate[1], size as usize)?;
                ctx.log(Self::NAME, format!("pipe {channel} write {data:02x?}"));
                // The first byte written to the audio pipe is the state the application asks
                // for: 0 starts the firmware (it answers with the structure addresses), 1 shuts
                // it down before the component is unloaded.
                match (channel, data.first()) {
                    (2, Some(1)) => {
                        self.next_frame = None;
                        self.pipes.remove(&2);
                        self.sources.clear();
                        self.voices.clear();
                        self.shut_down = true;
                        self.semaphore_event = None;
                    }
                    (2, _) => {
                        self.shut_down = false;
                        self.answer_pipe_2(ctx)?;
                    }
                    _ => {}
                }
                IpcResponse::result(cmd::WRITE_PROCESS_PIPE, ResultCode::SUCCESS)
            }
            // RecvDataIsReady(register) -> flag, RecvData(register) -> value. The application
            // polls register 0 after asking for a shutdown and waits for it to read 1. (The
            // value comes from how homebrew audio libraries are documented to end a session;
            // not verified against hardware.)
            cmd::RECV_DATA_IS_READY if request.normal.len() == 1 => {
                IpcResponse::new(request.command_id, &[ok, 1], &[])
            }
            cmd::RECV_DATA if request.normal.len() == 1 => {
                let value = u32::from(request.normal[0] == 0 && self.shut_down);
                IpcResponse::new(request.command_id, &[ok, value], &[])
            }
            // GetPipeReadableSize(channel, peer) -> bytes queued.
            cmd::GET_PIPE_READABLE_SIZE if request.normal.len() == 2 => {
                let n = self.pipes.get(&request.normal[0]).map_or(0, VecDeque::len);
                IpcResponse::new(request.command_id, &[ok, n as u32], &[])
            }
            // ReadPipe(channel, peer, size) / ReadPipeIfPossible(...) -> bytes read, data in the
            // caller's static buffer 0.
            cmd::READ_PIPE | cmd::READ_PIPE_IF_POSSIBLE if request.normal.len() == 3 => {
                ctx.log(
                    Self::NAME,
                    format!(
                        "pipe read cmd {:#x} {:x?} {:x?}",
                        request.command_id, request.normal, request.translate
                    ),
                );
                // The third word is a static-buffer descriptor (size << 14 | 2) in what the game
                // sends; the amount to read is the receive buffer's capacity.
                let buffer = ctx.static_buffer(0)?;
                let want = buffer.map_or(request.normal[2] as usize, |b| b.size as usize);
                let queue = self.pipes.entry(request.normal[0]).or_default();
                if request.command_id == cmd::READ_PIPE && queue.len() < want {
                    return Ok(ctx.unsupported_command(Self::NAME, request));
                }
                let take = want.min(queue.len());
                let data: Vec<u8> = queue.drain(..take).collect();
                if let Some(buffer) = buffer {
                    ctx.write_buffer(buffer, &data)?;
                }
                IpcResponse::new(
                    request.command_id,
                    &[ok, data.len() as u32],
                    &[
                        kitsune_kernel::GuestBuffer {
                            address: 0,
                            size: 0,
                        }
                        .descriptor(),
                        0,
                    ],
                )
            }
            cmd::GET_HEADPHONE_STATUS if request.normal.is_empty() => {
                IpcResponse::new(cmd::GET_HEADPHONE_STATUS, &[ok, 0], &[])
            }
            _ => ctx.unsupported_command(Self::NAME, request),
        })
    }
}

kitsune_memory::impl_state!(SourceState {
    pos,
    cur_len,
    cur_id,
    last_id,
    playing,
    dirty,
    queue
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testbed::TestBed;
    use kitsune_kernel::KernelEvent;
    use kitsune_memory::Memory;

    fn event(bed: &mut TestBed) -> u32 {
        bed.handles.insert(Object::Event {
            signaled: false,
            reset: ResetType::OneShot,
        })
    }

    #[test]
    fn a_source_plays_its_embedded_buffer_to_the_end() {
        let (mut dsp, mut bed) = (Dsp::new(), TestBed::new());
        bed.poll(&mut dsp, 0); // maps the shared memory
        // The source configurations are where the address the pipe gives converts to.
        let configs = DSP_DRAM + u32::from(STRUCT_ADDRS[1]) * 2;
        assert_eq!(configs, REGION0 + SRC_CONFIG_OFFSET);
        // Source 3: enabled, with an embedded buffer of 400 samples (two 16-bit words, high
        // first) whose id is 7.
        // The application filled region 0 most recently.
        bed.mem
            .write_bytes(REGION0 + FRAME_COUNTER_OFFSET, &[1, 0])
            .unwrap();
        let cfg = configs + 3 * CFG_SIZE;
        bed.mem.write_bytes(cfg + CFG_ENABLE, &[1]).unwrap();
        bed.mem
            .write_bytes(cfg + CFG_EMBED_LENGTH, &[0, 0, 0x90, 0x01])
            .unwrap();
        bed.mem.write_bytes(cfg + CFG_EMBED_ID, &[7, 0]).unwrap();
        // Mono PCM16 at the output rate, full volume on the left and half on the right; the
        // samples are a constant 1000 in linear memory (physical 0x2000_0000).
        bed.mem.write_bytes(cfg + CFG_FORMAT, &[5, 0]).unwrap();
        bed.mem
            .write_bytes(cfg + CFG_RATE, &1.0f32.to_le_bytes())
            .unwrap();
        bed.mem
            .write_bytes(cfg + CFG_GAIN, &1.0f32.to_le_bytes())
            .unwrap();
        bed.mem
            .write_bytes(cfg + CFG_GAIN + 4, &0.5f32.to_le_bytes())
            .unwrap();
        bed.mem
            .write_bytes(cfg + CFG_EMBED_ADDR, &[0x00, 0x20, 0, 0])
            .unwrap();
        let data = phys_to_virt(0x2000_0000).unwrap();
        bed.mem.map_zeroed(data, 0x1000, Perm::RW).unwrap();
        bed.mem
            .write_bytes(data, &1000i16.to_le_bytes().repeat(400))
            .unwrap();
        let sink = audio::SharedAudio::default();
        dsp.audio = Some(sink.clone());
        let status = REGION0 + SRC_STATUS_OFFSET + 3 * 12;
        // 160 samples a frame: still playing after two frames, finished after the third.
        bed.poll(&mut dsp, 1);
        bed.poll(&mut dsp, 2);
        let st = bed.mem.read_bytes(status, 12).unwrap();
        assert_eq!(
            (st[0], &st[8..10], &st[10..12]),
            (1, &[7, 0][..], &[0, 0][..])
        );
        assert!(dsp.sources[3].playing);
        // The mix is in the region (left block, then right) and in the sink (interleaved).
        let mix = bed.mem.read_bytes(REGION0 + FINAL_MIX_OFFSET, 640).unwrap();
        let at = |i: usize| i16::from_le_bytes([mix[2 * i], mix[2 * i + 1]]);
        assert_eq!((at(100), at(160 + 100)), (1000, 500));
        {
            let q = sink.lock().unwrap();
            assert_eq!(q.len(), 2 * 2 * audio::SAMPLES_PER_FRAME);
            assert_eq!((q[200], q[201]), (1000, 500));
        }
        bed.poll(&mut dsp, 3);
        let st = bed.mem.read_bytes(status, 12).unwrap();
        assert_eq!((st[1], &st[10..12]), (1, &[7, 0][..]), "buffer 7 finished");
        assert_eq!(&st[8..10], &[0, 0], "and nothing is current any more");
        assert!(!dsp.sources[3].playing);
    }

    /// Maps the shared memory and has source 0 play a constant 1000 for ever, on both of
    /// its sides, with the gains `gains` (by their place among the twelve).
    fn steady(dsp: &mut Dsp, bed: &mut TestBed, gains: &[(u32, f32)]) -> u32 {
        bed.poll(dsp, 0);
        bed.mem
            .write_bytes(REGION0 + FRAME_COUNTER_OFFSET, &[1, 0])
            .unwrap();
        let cfg = REGION0 + SRC_CONFIG_OFFSET;
        bed.mem.write_bytes(cfg + CFG_ENABLE, &[1]).unwrap();
        bed.mem
            .write_bytes(cfg + CFG_EMBED_LENGTH, &[0, 0, 0x90, 0x01])
            .unwrap();
        bed.mem.write_bytes(cfg + CFG_EMBED_ID, &[7, 0]).unwrap();
        bed.mem.write_bytes(cfg + CFG_EMBED_FLAGS, &[2, 0]).unwrap();
        bed.mem.write_bytes(cfg + CFG_FORMAT, &[5, 0]).unwrap();
        bed.mem
            .write_bytes(cfg + CFG_RATE, &1.0f32.to_le_bytes())
            .unwrap();
        for &(place, gain) in gains {
            bed.mem
                .write_bytes(cfg + CFG_GAIN + 4 * place, &gain.to_le_bytes())
                .unwrap();
        }
        bed.mem
            .write_bytes(cfg + CFG_EMBED_ADDR, &[0x00, 0x20, 0, 0])
            .unwrap();
        let data = phys_to_virt(0x2000_0000).unwrap();
        bed.mem.map_zeroed(data, 0x1000, Perm::RW).unwrap();
        bed.mem
            .write_bytes(data, &1000i16.to_le_bytes().repeat(400))
            .unwrap();
        cfg
    }

    /// The left and right samples at place 100 of the frame last mixed.
    fn mixed(bed: &TestBed) -> (i16, i16) {
        let mix = bed.mem.read_bytes(REGION0 + FINAL_MIX_OFFSET, 640).unwrap();
        let at = |i: usize| i16::from_le_bytes([mix[2 * i], mix[2 * i + 1]]);
        (at(100), at(160 + 100))
    }

    #[test]
    fn a_gain_that_changes_is_reached_over_the_frame() {
        let (mut dsp, mut bed) = (Dsp::new(), TestBed::new());
        let cfg = steady(&mut dsp, &mut bed, &[(0, 1.0), (1, 1.0)]);
        bed.poll(&mut dsp, 1);
        bed.poll(&mut dsp, 2);
        // A sound that starts is at its gain from its first sample.
        assert_eq!(mixed(&bed), (1000, 1000));
        // The left goes down to a half: sample 100 of the frame is 101/160 of the way there.
        bed.mem
            .write_bytes(cfg + CFG_GAIN, &0.5f32.to_le_bytes())
            .unwrap();
        bed.poll(&mut dsp, 3);
        assert_eq!(mixed(&bed), (684, 1000));
        // And from the next frame on it is there.
        bed.poll(&mut dsp, 4);
        assert_eq!(mixed(&bed), (500, 1000));
    }

    #[test]
    fn the_three_mixes_come_together_with_their_volumes() {
        let (mut dsp, mut bed) = (Dsp::new(), TestBed::new());
        // Main mix: front left 1 and back left 0.5. First auxiliary mix: front right 0.25.
        // Second: back right 2.
        steady(
            &mut dsp,
            &mut bed,
            &[(0, 1.0), (2, 0.5), (5, 0.25), (11, 2.0)],
        );
        // Before the application writes the configuration everything is at full volume.
        bed.poll(&mut dsp, 1);
        bed.poll(&mut dsp, 2);
        assert_eq!(mixed(&bed), (1500, 2250));
        // Main volume a half, the first auxiliary mix back at twice, the second not at all.
        let config = REGION0 + DSP_CONFIG_OFFSET;
        let volumes: Vec<u8> = [0.5f32, 2.0, 0.0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        bed.mem.write_bytes(config + DSP_VOLUMES, &volumes).unwrap();
        bed.mem
            .write_bytes(config + DSP_OUTPUT_FORMAT, &[1, 0, 1, 0])
            .unwrap();
        bed.poll(&mut dsp, 3);
        assert_eq!(mixed(&bed), (750, 500));
        // One speaker: both sides carry half of everything.
        bed.mem
            .write_bytes(config + DSP_OUTPUT_FORMAT, &[0, 0])
            .unwrap();
        bed.poll(&mut dsp, 4);
        assert_eq!(mixed(&bed), (625, 625));
    }

    #[test]
    fn a_sum_too_large_stays_at_the_limit_or_wraps_as_asked() {
        let (mut dsp, mut bed) = (Dsp::new(), TestBed::new());
        steady(&mut dsp, &mut bed, &[(0, 40.0), (1, 1.0)]);
        let config = REGION0 + DSP_CONFIG_OFFSET;
        bed.mem
            .write_bytes(config + DSP_VOLUMES, &1.0f32.to_le_bytes().repeat(3))
            .unwrap();
        bed.mem
            .write_bytes(config + DSP_OUTPUT_FORMAT, &[1, 0, 1, 0])
            .unwrap();
        bed.poll(&mut dsp, 1);
        bed.poll(&mut dsp, 2);
        assert_eq!(mixed(&bed), (32767, 1000));
        bed.mem.write_bytes(config + DSP_CLIPPING, &[0, 0]).unwrap();
        bed.poll(&mut dsp, 3);
        assert_eq!(mixed(&bed), (40000u32 as u16 as i16, 1000));
    }

    #[test]
    fn an_auxiliary_mix_goes_through_the_application_when_asked() {
        let (mut dsp, mut bed) = (Dsp::new(), TestBed::new());
        // Only the second auxiliary mix, front left.
        steady(&mut dsp, &mut bed, &[(8, 1.0)]);
        let config = REGION0 + DSP_CONFIG_OFFSET;
        bed.mem
            .write_bytes(config + DSP_VOLUMES, &1.0f32.to_le_bytes().repeat(3))
            .unwrap();
        bed.mem
            .write_bytes(config + DSP_OUTPUT_FORMAT, &[1, 0, 1, 0])
            .unwrap();
        bed.mem
            .write_bytes(config + DSP_AUX_BUS_ENABLE + 2, &[1, 0])
            .unwrap();
        bed.poll(&mut dsp, 1);
        bed.poll(&mut dsp, 2);
        // What the DSP hands over: 32 bits a sample, the high word first.
        let second = REGION0 + INTERMEDIATE_MIX_OFFSET + 4 * 160 * 4;
        assert_eq!(
            bed.mem.read_bytes(second + 400, 4).unwrap(),
            [0, 0, 0xE8, 0x03]
        );
        // What the application leaves there instead comes back in the next frame.
        let made: Vec<u8> = [0xFFu8, 0xFF, 0x38, 0xFF].repeat(160);
        bed.mem.write_bytes(second, &made).unwrap();
        bed.poll(&mut dsp, 3);
        assert_eq!(mixed(&bed), (-200, 0));
    }

    #[test]
    fn filters_are_applied_as_their_fixed_point_sums() {
        // One pole: half the input and half the last output.
        let mut state = FilterState::default();
        let simple = Filters {
            simple: Some([0x4000, 0x4000]),
            biquad: None,
        };
        let out: Vec<f32> = (0..3).map(|_| state.run(&simple, 1000.0)).collect();
        assert_eq!(out, [500.0, 750.0, 875.0]);
        // Two poles: the input, plus the one before, minus half the output before last.
        let mut state = FilterState::default();
        let biquad = Filters {
            simple: None,
            biquad: Some([-0x2000, 0, 0, 0x4000, 0x4000]),
        };
        let out: Vec<f32> = (0..4).map(|_| state.run(&biquad, 1000.0)).collect();
        assert_eq!(out, [1000.0, 2000.0, 1500.0, 1000.0]);
        // What does not fit in 16 bits stays at the limit.
        let loud = Filters {
            simple: None,
            biquad: Some([0, 0, 0, 0, 0x7FFF]),
        };
        assert_eq!(FilterState::default().run(&loud, 30000.0), 32767.0);
        // A source with a filter on plays through it.
        let (mut dsp, mut bed) = (Dsp::new(), TestBed::new());
        let cfg = steady(&mut dsp, &mut bed, &[(0, 1.0)]);
        bed.mem.write_bytes(cfg + CFG_FILTERS, &[1, 0]).unwrap();
        bed.mem
            .write_bytes(cfg + CFG_SIMPLE_FILTER, &[0, 0x20, 0, 0])
            .unwrap();
        bed.poll(&mut dsp, 1);
        bed.poll(&mut dsp, 2);
        assert_eq!(mixed(&bed), (250, 0));
    }

    #[test]
    fn a_looping_buffer_the_application_rewrites_plays_what_is_there_now() {
        let (mut dsp, mut bed) = (Dsp::new(), TestBed::new());
        // One input at full volume on the left, looping 400 samples that are all 1000.
        steady(&mut dsp, &mut bed, &[(0, 1.0)]);
        bed.poll(&mut dsp, 1);
        bed.poll(&mut dsp, 2);
        assert_eq!(mixed(&bed).0, 1000);
        // The application writes 3000 over the whole buffer while it goes round.
        let data = phys_to_virt(0x2000_0000).unwrap();
        bed.mem
            .write_bytes(data, &3000i16.to_le_bytes().repeat(400))
            .unwrap();
        for tick in 3..8 {
            bed.poll(&mut dsp, tick);
            assert_eq!(mixed(&bed).0, 3000, "tick {tick}");
        }
    }

    #[test]
    fn a_new_embedded_buffer_replaces_a_looping_sound_and_its_queue() {
        let (mut dsp, mut bed) = (Dsp::new(), TestBed::new());
        bed.poll(&mut dsp, 0);
        bed.mem
            .write_bytes(REGION0 + FRAME_COUNTER_OFFSET, &[1, 0])
            .unwrap();
        let cfg = REGION0 + SRC_CONFIG_OFFSET;
        let status = REGION0 + SRC_STATUS_OFFSET;
        let current = |bed: &TestBed| bed.mem.read_u16(status + 8).unwrap();
        bed.mem.write_bytes(cfg + CFG_ENABLE, &[1]).unwrap();
        bed.mem
            .write_bytes(cfg + CFG_RATE, &1.0f32.to_le_bytes())
            .unwrap();
        // A sound's start (embedded, id 1, 160 samples) with its loop queued behind it (id 2).
        bed.mem
            .write_bytes(cfg + CFG_EMBED_LENGTH, &[0, 0, 160, 0])
            .unwrap();
        bed.mem.write_bytes(cfg + CFG_EMBED_ID, &[1, 0]).unwrap();
        let slot = cfg + CFG_BUFFERS;
        bed.mem
            .write_bytes(slot + BUF_LENGTH, &[0, 0, 160, 0])
            .unwrap();
        bed.mem.write_bytes(slot + BUF_LOOP, &[1]).unwrap();
        bed.mem.write_bytes(slot + BUF_ID, &[2, 0]).unwrap();
        bed.mem
            .write_bytes(cfg + CFG_BUFFERS_DIRTY, &[1, 0])
            .unwrap();
        // The embedded buffer plays first; the loop then goes round for as long as it is left.
        bed.poll(&mut dsp, 1);
        assert_eq!(current(&bed), 2, "the start has ended and the loop follows");
        for tick in 2..6 {
            bed.poll(&mut dsp, tick);
            assert_eq!(current(&bed), 2);
            assert!(dsp.sources[0].playing);
        }
        // Starting another sound on the input ends the loop.
        bed.mem
            .write_bytes(cfg + CFG_EMBED_LENGTH, &[0, 0, 0x40, 0x01])
            .unwrap();
        bed.mem.write_bytes(cfg + CFG_EMBED_ID, &[9, 0]).unwrap();
        bed.poll(&mut dsp, 6);
        assert_eq!(current(&bed), 9);
        bed.poll(&mut dsp, 7);
        assert!(!dsp.sources[0].playing, "the new sound ran to its end");
    }

    #[test]
    fn loading_a_component_reports_it_loaded_and_echoes_the_buffer() {
        let (mut dsp, mut bed) = (Dsp::new(), TestBed::new());
        let r = bed.call_words(
            &mut dsp,
            &[0x0011_00C2, 0x100, 0xFF, 0xFF, 0x1002, 0x0030_0000],
        );
        assert_eq!(r.words(), &[0x0011_0082, 0, 1, 0x1002, 0x0030_0000][..]);
        assert!(dsp.loaded);
    }

    #[test]
    fn pipe_2_answers_with_a_count_and_fifteen_addresses_and_signals_its_event() {
        let (mut dsp, mut bed) = (Dsp::new(), TestBed::new());
        let ev = event(&mut bed);
        bed.call_words(&mut dsp, &[0x0015_0082, 2, 2, 0, ev]);
        bed.mem.map_zeroed(0x0030_0000, 0x1000, Perm::RW).unwrap();
        let r = bed.call_words(&mut dsp, &[0x000D_0082, 2, 4, 0x4A, 0x0030_0000]);
        assert_eq!(r.words(), &[0x000D_0040, 0]);
        assert!(matches!(
            bed.handles.get(ev),
            Some(Object::Event { signaled: true, .. })
        ));
        let r = bed.call(&mut dsp, 0x000F_0080, &[2, 0]);
        assert_eq!(r.words()[2], 2 + 15 * 2);

        bed.static_buffer(0, 0x0031_0000, 2);
        bed.call(&mut dsp, 0x0010_00C0, &[2, 0, 0x8002]);
        assert_eq!(bed.mem.read_u16(0x0031_0000).unwrap(), 15);
        bed.static_buffer(0, 0x0031_0000, 30);
        bed.call(&mut dsp, 0x0010_00C0, &[2, 0, 0x78002]);
        let first = bed.mem.read_u16(0x0031_0000).unwrap();
        let second = bed.mem.read_u16(0x0031_0002).unwrap();
        assert_eq!(u32::from(first), u32::from(STRUCT_ADDRS[0]));
        assert_eq!(u32::from(second), u32::from(STRUCT_ADDRS[1]));
        assert!(bed.mem.query(DSP_DRAM + u32::from(first) * 2).2.is_some());
    }

    #[test]
    fn dsp_addresses_convert_to_process_addresses() {
        let (mut dsp, mut bed) = (Dsp::new(), TestBed::new());
        let r = bed.call(&mut dsp, 0x000C_0040, &[0x8000]);
        assert_eq!(r.words(), &[0x000C_0080, 0, 0x1FF5_0000]);
    }

    #[test]
    fn a_shutdown_is_acknowledged_and_the_next_session_gets_a_new_semaphore_event() {
        let (mut dsp, mut bed) = (Dsp::new(), TestBed::new());
        let ev = event(&mut bed);
        bed.call_words(&mut dsp, &[0x0015_0082, 2, 2, 0, ev]);
        let first = bed.call(&mut dsp, 0x0016_0000, &[]).words()[3];
        bed.mem.map_zeroed(0x0030_0000, 0x1000, Perm::RW).unwrap();
        bed.call_words(&mut dsp, &[0x000D_0082, 2, 4, 0x4A, 0x0030_0000]);
        assert!(dsp.next_frame.is_some());
        assert_eq!(bed.call(&mut dsp, 0x0001_0040, &[0]).words()[2], 0);
        // State 1 on the audio pipe: frames stop and register 0 reads 1.
        bed.mem.write_bytes(0x0030_0000, &[1, 0, 0, 0]).unwrap();
        bed.call_words(&mut dsp, &[0x000D_0082, 2, 4, 0x4A, 0x0030_0000]);
        assert!(dsp.next_frame.is_none());
        assert_eq!(
            bed.call(&mut dsp, 0x0002_0040, &[0]).words(),
            &[0x0002_0080, 0, 1]
        );
        assert_eq!(
            bed.call(&mut dsp, 0x0001_0040, &[0]).words(),
            &[0x0001_0080, 0, 1]
        );
        // Unregistering with a null handle, then a new session.
        bed.call_words(&mut dsp, &[0x0015_0082, 2, 2, 0, 0]);
        assert!(dsp.interrupt_events.is_empty());
        let second = bed.call(&mut dsp, 0x0016_0000, &[]).words()[3];
        assert_ne!(first, second);
        bed.mem.write_bytes(0x0030_0000, &[0, 0, 0, 0]).unwrap();
        bed.call_words(&mut dsp, &[0x000D_0082, 2, 4, 0x4A, 0x0030_0000]);
        assert!(dsp.next_frame.is_some());
    }

    #[test]
    fn unknown_commands_are_reported() {
        let (mut dsp, mut bed) = (Dsp::new(), TestBed::new());
        let r = bed.call(&mut dsp, 0x0003_0040, &[0]);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        assert!(matches!(
            bed.events[0],
            KernelEvent::UnsupportedCommand { .. }
        ));
    }
}
