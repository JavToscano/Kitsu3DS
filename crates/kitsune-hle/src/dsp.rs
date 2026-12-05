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
use kitsune_kernel::{
    HleService, IpcRequest, IpcResponse, Object, ResetType, ResultCode, ServiceContext,
};
use kitsune_memory::{AddressSpace, Perm};

mod cmd {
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
/// One `SourceConfiguration::Configuration` is 0xC0 bytes.
const CFG_SIZE: u32 = 0xC0;
// Field offsets within a source configuration.
const CFG_BUFFERS_DIRTY: u32 = 74;
const CFG_BUFFERS: u32 = 76;
const CFG_ENABLE: u32 = 160;
const CFG_SYNC: u32 = 162;
const CFG_PLAY_POSITION: u32 = 164;
const CFG_EMBED_LENGTH: u32 = 176;
const CFG_EMBED_ID: u32 = 190;
// Field offsets within a queued Buffer (20 bytes).
const BUF_LENGTH: u32 = 4;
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

/// Little-endian `u16` at `addr`, or 0 if it is not mapped.
fn rd_u16(mem: &AddressSpace, addr: u32) -> u16 {
    mem.read_bytes(addr, 2)
        .ok()
        .and_then(|b| b.try_into().ok())
        .map(u16::from_le_bytes)
        .unwrap_or(0)
}

/// Little-endian `u32` at `addr`, or 0 if it is not mapped.
fn rd_u32(mem: &AddressSpace, addr: u32) -> u32 {
    mem.read_bytes(addr, 4)
        .ok()
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
        .unwrap_or(0)
}

/// A `u32` the DSP stores as two 16-bit words, high word first, at `addr` (0 if not mapped).
fn rd_u32_dsp(mem: &AddressSpace, addr: u32) -> u32 {
    rd_u32(mem, addr).rotate_left(16)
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
    /// Virtual tick of the next audio frame, once the pipe has been set up.
    next_frame: Option<u64>,
    /// Audio frames "processed" so far.
    pub frames: u64,
    /// Per-source playback state (24 sources).
    sources: Vec<SourceState>,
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

    /// Advances the HLE audio model by one frame: enqueues newly-queued buffers, advances the
    /// playing source positions, and writes each source's status. No samples are actually mixed.
    fn audio_tick(&mut self, ctx: &mut ServiceContext<'_>, region: u32) -> Result<()> {
        if self.sources.len() != NUM_SOURCES {
            self.sources = vec![SourceState::default(); NUM_SOURCES];
        }
        for (i, s) in self.sources.iter_mut().enumerate() {
            let cfg = region + SRC_CONFIG_OFFSET + i as u32 * CFG_SIZE;
            let st = region + SRC_STATUS_OFFSET + i as u32 * 12;
            let enabled = ctx
                .mem
                .read_bytes(cfg + CFG_ENABLE, 1)
                .ok()
                .and_then(|b| b.first().copied())
                .unwrap_or(0)
                != 0;
            if !enabled {
                s.playing = false;
                ctx.mem.kernel_write(st, &[0u8; 12])?;
                continue;
            }
            let dirty = rd_u16(ctx.mem, cfg + CFG_BUFFERS_DIRTY);
            for b in 0..4u32 {
                if dirty & (1 << b) != 0 {
                    let bp = cfg + CFG_BUFFERS + b * BUF_SIZE;
                    let len = rd_u32_dsp(ctx.mem, bp + BUF_LENGTH);
                    let looping = ctx
                        .mem
                        .read_bytes(bp + BUF_LOOP, 1)
                        .ok()
                        .and_then(|v| v.first().copied())
                        .unwrap_or(0)
                        != 0;
                    if len > 0 {
                        let id = rd_u16(ctx.mem, bp + BUF_ID);
                        s.queue.push_back((id, len, looping));
                    }
                }
            }
            if dirty != 0 {
                ctx.mem
                    .kernel_write(cfg + CFG_BUFFERS_DIRTY, &0u16.to_le_bytes())?;
            }
            if !s.playing {
                if let Some((id, len, _)) = s.queue.pop_front() {
                    s.cur_id = id;
                    s.cur_len = len;
                    s.pos = 0;
                    s.playing = true;
                } else {
                    let embed = rd_u32_dsp(ctx.mem, cfg + CFG_EMBED_LENGTH);
                    if embed > 0 {
                        s.cur_id = rd_u16(ctx.mem, cfg + CFG_EMBED_ID);
                        s.cur_len = embed;
                        s.pos = rd_u32_dsp(ctx.mem, cfg + CFG_PLAY_POSITION);
                        s.playing = true;
                        ctx.mem
                            .kernel_write(cfg + CFG_EMBED_LENGTH, &0u32.to_le_bytes())?;
                    }
                }
            }
            if s.playing && s.cur_len > 0 {
                s.pos = s.pos.saturating_add(SAMPLES_PER_FRAME);
                while s.playing && s.pos >= s.cur_len {
                    s.pos -= s.cur_len;
                    s.last_id = s.cur_id;
                    s.dirty = true;
                    if let Some((id, len, _)) = s.queue.pop_front() {
                        s.cur_id = id;
                        s.cur_len = len;
                    } else {
                        s.playing = false;
                    }
                }
            }
            let dsp_pos = s.pos.rotate_right(16); // u32_dsp storage is middle-endian
            let mut buf = [0u8; 12];
            buf[0] = 1; // is_enabled
            buf[1] = u8::from(s.dirty);
            buf[2..4].copy_from_slice(&rd_u16(ctx.mem, cfg + CFG_SYNC).to_le_bytes());
            buf[4..8].copy_from_slice(&dsp_pos.to_le_bytes());
            buf[8..10].copy_from_slice(&s.cur_id.to_le_bytes());
            buf[10..12].copy_from_slice(&s.last_id.to_le_bytes());
            s.dirty = false;
            ctx.mem.kernel_write(st, &buf)?;
        }
        Ok(())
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
        self.next_frame = Some(now + TICKS_PER_AUDIO_FRAME);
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
        ctx.mem.kernel_write(
            region + FINAL_MIX_OFFSET,
            &vec![0u8; SAMPLES_PER_FRAME as usize * 4],
        )?;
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
                self.interrupt_events.push((
                    request.normal[0],
                    request.normal[1],
                    request.translate[1],
                ));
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
                if channel == 2 {
                    self.answer_pipe_2(ctx)?;
                }
                IpcResponse::result(cmd::WRITE_PROCESS_PIPE, ResultCode::SUCCESS)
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
        bed.poll(&mut dsp, 3);
        let st = bed.mem.read_bytes(status, 12).unwrap();
        assert_eq!((st[1], &st[10..12]), (1, &[7, 0][..]), "buffer 7 finished");
        assert!(!dsp.sources[3].playing);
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
    fn unknown_commands_are_reported() {
        let (mut dsp, mut bed) = (Dsp::new(), TestBed::new());
        let r = bed.call(&mut dsp, 0x0001_0040, &[0]);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        assert!(matches!(
            bed.events[0],
            KernelEvent::UnsupportedCommand { .. }
        ));
    }
}
