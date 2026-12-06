//! `gsp::Gpu`, the graphics service: shared memory, interrupts, rendering rights and the GX
//! command queue.
//!
//! Layouts follow the public 3dbrew pages "GSP Services", "GSP Shared Memory" and the
//! `GSPGPU:*` command pages. **Scope**: the service delivers V-blank interrupts at 60 Hz, keeps the
//! interrupt queues and processes the GX command queue. It executes DMA requests, memory fills,
//! display transfers and texture copies (through `kitsune-gpu`); command lists (3D rendering) are
//! recorded and acknowledged but not executed yet. Each command is also recorded in
//! [`Gsp::commands`].

use kitsune_errors::Result;
use kitsune_gpu::PixelFormat;
use kitsune_gpu::pica::Pica;
use kitsune_gpu::screen::{BOTTOM_WIDTH, Image, TOP_WIDTH, decode_framebuffer};
use kitsune_gpu::transfer::{self, DisplayTransfer};
use kitsune_kernel::{HleService, IpcRequest, IpcResponse, Object, ResultCode, ServiceContext};
use kitsune_memory::{Memory, Perm};
use std::sync::{Arc, Mutex};

mod cmd {
    pub const SET_LCD_FORCE_BLACK: u16 = 0x000B;
    pub const SET_AXI_CONFIG_QOS_MODE: u16 = 0x0010;
    pub const IMPORT_DISPLAY_CAPTURE_INFO: u16 = 0x0018;
    pub const SAVE_VRAM_SYS_AREA: u16 = 0x0019;
    pub const RESTORE_VRAM_SYS_AREA: u16 = 0x001A;
    pub const SET_INTERNAL_PRIORITIES: u16 = 0x001E;
    pub const TRIGGER_CMD_REQ_QUEUE: u16 = 0x000C;
    pub const FLUSH_DATA_CACHE: u16 = 0x0008;
    pub const INVALIDATE_DATA_CACHE: u16 = 0x0009;
    pub const REGISTER_INTERRUPT_RELAY_QUEUE: u16 = 0x0013;
    pub const TRY_ACQUIRE_RIGHT: u16 = 0x0015;
    pub const ACQUIRE_RIGHT: u16 = 0x0016;
    pub const RELEASE_RIGHT: u16 = 0x0017;
}

/// Address the shared memory block is mapped at when the process asks for the default.
pub const SHARED_MEMORY_ADDRESS: u32 = 0x1000_2000;
/// Size of the shared memory block.
pub const SHARED_MEMORY_SIZE: usize = 0x1000;
/// VRAM, mapped into the process when it first registers with the GPU.
pub const VRAM_BASE: u32 = 0x1F00_0000;
/// Size of VRAM.
pub const VRAM_SIZE: u32 = 0x0060_0000;
/// Virtual ticks per display frame (ARM11 clock / 60 Hz).
pub const TICKS_PER_FRAME: u64 = 268_111_856 / 60;
/// Most GSP clients (processes) at once.
const MAX_CLIENTS: usize = 4;
/// Entries in a client's GX command queue.
const QUEUE_ENTRIES: u32 = 15;

/// GSP interrupt ids, as stored in the interrupt queues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interrupt {
    /// Memory fill, first unit.
    Psc0 = 0,
    /// Memory fill, second unit.
    Psc1 = 1,
    /// Top screen vertical blank.
    Pdc0 = 2,
    /// Bottom screen vertical blank.
    Pdc1 = 3,
    /// Display transfer or texture copy finished.
    Ppf = 4,
    /// Command list (3D) finished.
    P3d = 5,
    /// DMA finished.
    Dma = 6,
}

impl Interrupt {
    fn from_id(id: u8) -> Option<Self> {
        Some(match id {
            0 => Interrupt::Psc0,
            1 => Interrupt::Psc1,
            2 => Interrupt::Pdc0,
            3 => Interrupt::Pdc1,
            4 => Interrupt::Ppf,
            5 => Interrupt::P3d,
            6 => Interrupt::Dma,
            _ => return None,
        })
    }

    fn is_pdc(self) -> bool {
        matches!(self, Interrupt::Pdc0 | Interrupt::Pdc1)
    }
}

/// A GX command taken from a client's queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GxCommand {
    /// Client (thread index) that queued it.
    pub client: usize,
    /// The eight command words, header first.
    pub words: [u32; 8],
}

impl GxCommand {
    /// The command id (low byte of the header).
    pub fn id(&self) -> u8 {
        self.words[0] as u8
    }
}

#[derive(Debug, Clone)]
struct Client {
    event: u32,
}

/// The most recent contents of the two LCDs, shared with whoever wants to look at them (a
/// screenshot tool, a window). Updated at V-blank whenever a display transfer has run.
#[derive(Debug, Default)]
pub struct FrameSink {
    /// Top screen (400x240).
    pub top: Option<Image>,
    /// Bottom screen (320x240).
    pub bottom: Option<Image>,
    /// How many times the screens were captured.
    pub captures: u64,
    /// 3D pipeline counters.
    pub gpu: kitsune_gpu::pica::Stats,
    /// Notes the 3D pipeline recorded about skipped work.
    pub gpu_notes: Vec<String>,
}

/// Shared handle to a [`FrameSink`].
pub type SharedFrames = Arc<Mutex<FrameSink>>;

/// The LCD's current framebuffer description, read from GSP shared memory.
#[derive(Clone, Copy, Debug)]
struct FbDescription {
    left: u32,
    right: u32,
    stride: u32,
    format: PixelFormat,
}

/// Whose eye a display transfer's output is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Eye {
    Left,
    Right,
    /// Neither: the bottom screen, or a buffer not yet seen on the top one.
    Other,
}

/// Frames in a row with the right eye after the left before the right eye is left out.
const EYE_STREAK: u32 = 24;
/// Times the right eye was left out wrongly, each soon after the one before, after which it
/// is not tried again.
const EYE_FAULTS: u32 = 3;
/// Pictures rightly left out in a row (ten seconds of them) after which earlier faults are
/// forgotten: a game that changes what it draws now and then, at a menu or between scenes,
/// costs one picture each time and keeps the saving; one that goes wrong again and again
/// within moments does not suit this and is left alone.
const EYE_FORGIVEN: u32 = 600;

/// Leaving out the picture for the right eye.
///
/// A game with stereoscopic pictures draws the top screen twice a frame, into one render
/// buffer, and transfers each to its framebuffer; many do so whatever the 3D slider says.
/// Only the left one is shown here, so the other is work for nothing. A game asks for the
/// transfer after its draws are done, so which eye a draw is for is not known when it comes;
/// it is foretold from the frames before: when, time after time, the transfer that follows
/// one for the left eye goes from the same buffer to a right framebuffer, the draws into
/// that buffer after the next left one are left out, and so is the transfer. If it then
/// goes another way, that picture lacks its draws (once) and the count starts again. A game
/// that draws the right eye first is not helped.
///
/// None of this is in a saved state: after loading one, both eyes are drawn until the frames
/// say again which is which.
#[derive(Debug, Default)]
struct Eyes {
    /// Top framebuffers the game has put on display, for each eye.
    left: Vec<u32>,
    right: Vec<u32>,
    /// The render buffer of the last display transfer, if it was for the left eye.
    after_left: Option<u32>,
    /// Left transfers in a row followed by one for the right eye from the same buffer.
    streak: u32,
    /// The render buffer whose draws are being left out.
    leaving: Option<u32>,
    faults: u32,
    /// Pictures rightly left out since the last fault.
    kept: u32,
}

impl Eyes {
    /// Notes the framebuffers of the top screen the game has on display.
    fn shown(&mut self, left: u32, right: u32) {
        if right == 0 || right == left {
            return;
        }
        for (seen, addr) in [(&mut self.left, left), (&mut self.right, right)] {
            if !seen.contains(&addr) {
                if seen.len() >= 8 {
                    seen.remove(0);
                }
                seen.push(addr);
            }
        }
    }

    /// A display transfer from `src` to the `len` bytes at `dst` is about to run, and
    /// `left_out` draws were left out since the last one. Returns whether the transfer is to
    /// be left out too, and the render buffer whose draws are to be left out until the next.
    fn transfer(&mut self, src: u32, dst: u32, len: u32, left_out: u64) -> (bool, Option<u32>) {
        // A framebuffer on display may start some lines into what the transfer writes.
        let within = |seen: &[u32]| seen.iter().any(|&a| a >= dst && a - dst < len);
        let eye = if within(&self.left) {
            Eye::Left
        } else if within(&self.right) {
            Eye::Right
        } else {
            Eye::Other
        };
        let skip = self.leaving.take() == Some(src) && eye == Eye::Right;
        if let Some(left) = self.after_left.take() {
            self.streak = if eye == Eye::Right && src == left {
                self.streak + 1
            } else {
                0
            };
        }
        if skip {
            self.kept += 1;
        } else if left_out > 0 {
            self.faults = if self.kept >= EYE_FORGIVEN {
                1
            } else {
                self.faults + 1
            };
            (self.streak, self.kept) = (0, 0);
        }
        if kitsune_gpu::debug_env!("KITSUNE_EYES").is_some() {
            eprintln!(
                "eyes {src:#x} -> {dst:#x} {eye:?} streak {} skip {skip} left out {left_out}",
                self.streak
            );
        }
        if eye == Eye::Left {
            self.after_left = Some(src);
            if self.streak >= EYE_STREAK && self.faults < EYE_FAULTS {
                self.leaving = Some(src);
            }
        }
        (skip, self.leaving)
    }
}

/// Framebuffers whose picture was not drawn because the host was behind (see
/// [`HleService::hurry`]). The game goes on to put such a framebuffer on display, and what it
/// holds is the picture from two or three frames back; showing it would make the image jump
/// backwards. The framebuffer of the same size that last got a whole picture is shown instead.
#[derive(Debug, Default)]
struct Stale {
    /// By the output dimensions of the transfers: the destination of the last one that ran.
    fresh: Vec<(u32, u32)>,
    /// Destinations of transfers left out, their length in bytes, and what to show instead.
    instead: Vec<(u32, u32, u32)>,
}

impl Stale {
    /// A display transfer of output dimensions `dim` to the `len` bytes at `dst` ran
    /// (`whole`) or was left out.
    fn transfer(&mut self, dim: u32, dst: u32, len: u32, whole: bool) {
        self.instead.retain(|&(d, _, _)| d != dst);
        let fresh = self.fresh.iter_mut().find(|(d, _)| *d == dim);
        match (whole, fresh) {
            (true, Some(fresh)) => fresh.1 = dst,
            (true, None) => self.fresh.push((dim, dst)),
            (false, Some(fresh)) if fresh.1 != dst => self.instead.push((dst, len, fresh.1)),
            (false, _) => {}
        }
    }

    /// The address to show for the framebuffer at `addr`.
    fn shown(&self, addr: u32) -> u32 {
        self.instead
            .iter()
            .find(|&&(dst, len, _)| addr >= dst && addr - dst < len)
            .map_or(addr, |&(dst, _, fresh)| fresh + (addr - dst))
    }
}

/// The graphics service.
#[derive(Debug, Default)]
pub struct Gsp {
    pica: Pica,
    eyes: Eyes,
    stale: Stale,
    sink: Option<SharedFrames>,
    dirty: bool,
    /// How many times the screens were shown.
    presented: u64,
    shared: Option<u32>,
    clients: Vec<Client>,
    /// Whether rendering rights are held (acquired before or after registering a client).
    rights: bool,
    next_vblank: u64,
    pending: Vec<(usize, Interrupt)>,
    /// Every GX command received so far, oldest first (capped).
    pub commands: Vec<GxCommand>,
    /// Value of the last `SetLcdForceBlack`.
    pub lcd_force_black: Option<u32>,
}

const MAX_RECORDED: usize = 200_000;
/// Out of this many frames, one reaches the sink as an image even though the renderer shows
/// the screens on displays of its own (about twice a second).
const SINK_PERIOD: u64 = 30;

impl Gsp {
    /// Service name.
    pub const NAME: &'static str = "gsp::Gpu";

    /// Creates the service.
    pub fn new() -> Self {
        let mut gsp = Self::default();
        gsp.pica.trace = std::env::var_os("KITSUNE_GPU_TRACE").is_some();
        gsp
    }

    /// Turns per-draw tracing of the 3D pipeline on or off.
    pub fn set_gpu_trace(&mut self, on: bool) {
        self.pica.trace = on;
    }

    /// Creates the service, publishing the screens into `sink` at V-blank.
    pub fn with_sink(sink: SharedFrames) -> Self {
        Self {
            sink: Some(sink),
            ..Self::new()
        }
    }

    /// Renders 3D with `backend` (the host's graphics hardware) instead of in software.
    pub fn set_backend(&mut self, backend: Box<dyn kitsune_gpu::pica::hw::Backend>) {
        self.pica.set_backend(backend);
    }

    /// Reads the newest framebuffer description of a screen from shared memory.
    fn framebuffer_description(
        &self,
        ctx: &mut ServiceContext<'_>,
        client: usize,
        bottom: bool,
    ) -> Result<Option<FbDescription>> {
        let Some(shared) = self.shared.and_then(|h| ctx.shared_mapping(h)) else {
            return Ok(None);
        };
        let header = shared + if bottom { 0x240 } else { 0x200 } + client as u32 * 0x80;
        let index = u32::from(ctx.mem.read_u8(header)?) & 1;
        let entry = header + 4 + index * 0x1C;
        let fmt_word = ctx.mem.read_u32(entry + 16)?;
        let (left, right, stride, fmt_id) = (
            ctx.mem.read_u32(entry + 4)?,
            ctx.mem.read_u32(entry + 8)?,
            ctx.mem.read_u32(entry + 12)?,
            fmt_word & 7,
        );
        if std::env::var_os("KITSUNE_GSP_DEBUG").is_some() {
            use std::sync::atomic::{AtomicBool, Ordering};
            static PRINTED: AtomicBool = AtomicBool::new(false);
            if !PRINTED.swap(true, Ordering::Relaxed) {
                eprintln!(
                    "gsp shared {shared:#x} {} index {index} left {left:#x} right {right:#x} stride {stride:#x} format {fmt_id} interlace {}",
                    if bottom { "bottom" } else { "top" },
                    (fmt_word >> 4) & 3
                );
            }
        }
        let Some(format) = PixelFormat::from_id(fmt_id) else {
            return Ok(None);
        };
        Ok(Some(FbDescription {
            left,
            right,
            stride,
            format,
        }))
    }

    /// A screen's left framebuffer, right framebuffer, format and stride, as the newest
    /// description in shared memory has them (zeros before there is one).
    fn capture_info(
        &self,
        ctx: &mut ServiceContext<'_>,
        client: usize,
        bottom: bool,
    ) -> Result<[u32; 4]> {
        let Some(shared) = self.shared.and_then(|h| ctx.shared_mapping(h)) else {
            return Ok([0; 4]);
        };
        let header = shared + if bottom { 0x240 } else { 0x200 } + client as u32 * 0x80;
        let entry = header + 4 + (u32::from(ctx.mem.read_u8(header)?) & 1) * 0x1C;
        Ok([
            ctx.mem.read_u32(entry + 4)?,
            ctx.mem.read_u32(entry + 8)?,
            ctx.mem.read_u32(entry + 16)?,
            ctx.mem.read_u32(entry + 12)?,
        ])
    }

    /// Reads the newest framebuffer description of a screen from shared memory and shows it:
    /// on the renderer's own display of that screen when it has one, and as an image for the
    /// sink otherwise. With `image` set the image is made even when the screen is on display.
    fn capture_screen(
        &mut self,
        ctx: &mut ServiceContext<'_>,
        client: usize,
        bottom: bool,
        image: bool,
    ) -> Result<Option<Image>> {
        let Some(mut desc) = self.framebuffer_description(ctx, client, bottom)? else {
            return Ok(None);
        };
        if !bottom {
            self.eyes.shown(desc.left, desc.right);
        }
        desc.left = self.stale.shown(desc.left);
        let width = if bottom { BOTTOM_WIDTH } else { TOP_WIDTH };
        // A hardware renderer may hold this screen larger than the console shows it.
        let shown = self.pica.show_scaled_screen(
            ctx.mem,
            desc.left,
            width,
            desc.stride,
            desc.format,
            bottom,
        );
        if shown && !image {
            return Ok(None);
        }
        if let Some(image) =
            self.pica
                .scaled_screen(ctx.mem, desc.left, width, desc.stride, desc.format)
        {
            if !shown {
                self.pica.show_image(bottom, &image);
            }
            return Ok(Some(image));
        }
        // Memory may still be waiting for the transfer that wrote this framebuffer.
        if self.pica.has_backend() {
            let len = width * desc.stride as usize;
            self.pica.sync_ranges(ctx.mem, &[(desc.left, len)])?;
        }
        let decoded = decode_framebuffer(ctx.mem, desc.left, width, desc.stride, desc.format).ok();
        if let Some(image) = &decoded
            && !shown
        {
            self.pica.show_image(bottom, image);
        }
        Ok(decoded)
    }

    /// Executes the memory-side effects of a GX command, logging (not failing on) errors.
    fn execute(&mut self, ctx: &mut ServiceContext<'_>, w: &[u32; 8]) {
        // A display transfer from what the hardware renderer drew can wait: the renderer
        // keeps the screen, and memory gets it if something asks.
        if w[0] as u8 == 3 && kitsune_gpu::debug_env!("KITSUNE_BOTH_EYES").is_none() {
            let left_out = self.pica.leave_out(None);
            // At least two bytes a pixel.
            let len = (w[4] & 0xFFFF) * (w[4] >> 16) * 2;
            let (skip, next) = self.eyes.transfer(w[1], w[2], len, left_out);
            self.pica.leave_out(next);
            if skip {
                return;
            }
            // A picture that lost draws while the host was behind is not shown at all. (The
            // right eye's framebuffers are no measure of what is fresh: the left is shown.)
            let whole = !self.pica.take_hole(w[1]);
            if !self.eyes.right.iter().any(|&a| a >= w[2] && a - w[2] < len) {
                self.stale.transfer(w[4], w[2], len, whole);
            }
            if kitsune_gpu::debug_env!("KITSUNE_EYES").is_some() {
                eprintln!("picture {:#x} -> {:#x} whole {whole}", w[1], w[2]);
            }
            if !whole {
                self.dirty = true;
                return;
            }
        }
        if w[0] as u8 == 2 {
            self.pica.filled(w[1], w[3]);
            self.pica.filled(w[4], w[6]);
        }
        if w[0] as u8 == 3 {
            let transfer = DisplayTransfer {
                src: w[1],
                dst: w[2],
                in_dim: w[3],
                out_dim: w[4],
                flags: w[5],
            };
            if self.pica.transfer_late(ctx.mem, &transfer) {
                self.dirty = true;
                return;
            }
        }
        let synced = match w[0] as u8 {
            0 | 4 => self.pica.sync(ctx.mem),
            // A display transfer reads its input and writes its output, at most four bytes
            // a pixel.
            3 => {
                let bytes = |dim: u32| (dim & 0xFFFF) as usize * (dim >> 16) as usize * 4;
                self.pica
                    .sync_ranges(ctx.mem, &[(w[1], bytes(w[3])), (w[2], bytes(w[4]))])
            }
            2 => self.pica.sync_fills(ctx.mem, &[(w[1], w[3]), (w[4], w[6])]),
            _ => Ok(()),
        };
        if let Err(e) = synced {
            ctx.log(Self::NAME, format!("render target write-back failed: {e}"));
        }
        if kitsune_gpu::debug_env!("KITSUNE_GX_TRACE").is_some() {
            eprintln!("gx {:x?}", w);
        }
        let result = match w[0] as u8 {
            0 => transfer::dma(ctx.mem, w[1], w[2], w[3]),
            2 => {
                let mut r = Ok(());
                for (start, value, end, control) in [
                    (w[1], w[2], w[3], w[7] & 0xFFFF),
                    (w[4], w[5], w[6], w[7] >> 16),
                ] {
                    if start != 0 && r.is_ok() {
                        r = transfer::memory_fill(ctx.mem, start, end, value, control);
                    }
                }
                r
            }
            1 if kitsune_gpu::debug_env!("KITSUNE_NO_GPU").is_some() => Ok(()),
            1 => {
                if kitsune_gpu::debug_env!("KITSUNE_GX_SCAN").is_some()
                    && let Ok(bytes) = ctx.mem.read_bytes(w[1], (w[2] & !7) as usize)
                {
                    let (mut shift, mut virt) = (0u32, 0u32);
                    for c in bytes.as_chunks::<4>().0 {
                        let x = u32::from_le_bytes(*c);
                        if (0x0302_0000..=0x0304_E000).contains(&x) {
                            shift += 1;
                        }
                        if (0x1F10_0000..=0x1F27_0000).contains(&x) {
                            virt += 1;
                        }
                    }
                    if shift + virt > 0 || w[2] > 0x2000 {
                        eprintln!(
                            "gx list {:#010x} size {:#x} forest shift {shift} virt {virt}",
                            w[1], w[2]
                        );
                    }
                }
                self.pica.run_list(ctx.mem, w[1], w[2])
            }
            3 => {
                self.dirty = true;
                let orig = DisplayTransfer {
                    src: w[1],
                    dst: w[2],
                    in_dim: w[3],
                    out_dim: w[4],
                    flags: w[5],
                };
                if kitsune_gpu::debug_env!("KITSUNE_XFER").is_some() {
                    eprintln!(
                        "xfer display src {:#010x} dst {:#010x} in {:#x} out {:#x} flags {:#x}",
                        orig.src, orig.dst, orig.in_dim, orig.out_dim, orig.flags
                    );
                }
                let done = transfer::display_transfer(ctx.mem, orig);
                if done.is_ok() {
                    self.pica.transfer_scaled(ctx.mem, &orig);
                }
                done
            }
            4 => {
                self.dirty = true;
                if kitsune_gpu::debug_env!("KITSUNE_XFER").is_some() {
                    eprintln!(
                        "xfer texture src {:#010x} dst {:#010x} size {:#x} in {:#x} out {:#x}",
                        w[1], w[2], w[3], w[4], w[5]
                    );
                }
                transfer::texture_copy(ctx.mem, w[1], w[2], w[3], w[4], w[5])
            }
            _ => Ok(()),
        };
        if let Err(e) = result {
            ctx.log(
                Self::NAME,
                format!("GX command {:#04x} failed: {e}", w[0] as u8),
            );
        }
    }

    /// The client index that holds the rendering rights, if any.
    pub fn rights_holder(&self) -> Option<usize> {
        if self.rights {
            self.clients.len().checked_sub(1)
        } else {
            None
        }
    }

    fn queue_base(shared: u32, client: usize) -> u32 {
        shared + 0x800 + client as u32 * 0x200
    }

    /// Appends `interrupt` to a client's queue in shared memory and signals its event.
    fn deliver(
        &self,
        ctx: &mut ServiceContext<'_>,
        client: usize,
        interrupt: Interrupt,
    ) -> Result<bool> {
        let Some(shared) = self.shared.and_then(|h| ctx.shared_mapping(h)) else {
            return Ok(false); // not mapped yet; retry later
        };
        let base = shared + client as u32 * 0x40;
        let (offset, count) = (ctx.mem.read_u8(base)?, ctx.mem.read_u8(base + 1)?);
        let max = if interrupt.is_pdc() { 0x20 } else { 0x34 };
        // Bit 0 of the queue header's flags byte (written by the client) skips PDC interrupts. The
        // `flags` argument of RegisterInterruptRelayQueue is a different thing: software normally
        // passes 1 there and still expects V-blank interrupts.
        if interrupt.is_pdc() && ctx.mem.read_u8(base + 3)? & 1 != 0 {
            return Ok(true); // the client asked to skip PDC interrupts
        }
        if count >= max {
            // Queue full: record the miss instead of the interrupt.
            if interrupt.is_pdc() {
                let at = base + if interrupt == Interrupt::Pdc0 { 4 } else { 8 };
                let missed = ctx.mem.read_u32(at)?.wrapping_add(1);
                ctx.mem.kernel_write(at, &missed.to_le_bytes())?;
            } else {
                ctx.mem.kernel_write(base + 2, &[1])?;
            }
        } else {
            let slot = (u32::from(offset) + u32::from(count)) % 0x34;
            ctx.mem
                .kernel_write(base + 0xC + slot, &[interrupt as u8])?;
            ctx.mem.kernel_write(base + 1, &[count + 1])?;
        }
        if !interrupt.is_pdc() {
            ctx.log(
                Self::NAME,
                format!("interrupt {interrupt:?} delivered to client {client}"),
            );
        }
        ctx.signal_event(self.clients[client].event);
        Ok(true)
    }

    /// Takes commands out of a client's queue, recording each and scheduling its completion.
    fn process_queue(&mut self, ctx: &mut ServiceContext<'_>, client: usize) -> Result<()> {
        let Some(shared) = self.shared.and_then(|h| ctx.shared_mapping(h)) else {
            return Ok(());
        };
        let base = Self::queue_base(shared, client);
        loop {
            let (index, total, _status, flags) = (
                u32::from(ctx.mem.read_u8(base)?),
                ctx.mem.read_u8(base + 1)?,
                ctx.mem.read_u8(base + 2)?,
                ctx.mem.read_u8(base + 3)?,
            );
            if flags & 1 != 0 || total == 0 {
                return Ok(());
            }
            // `index` is the entry to take; it advances as the command is taken.
            let next = (index + 1) % QUEUE_ENTRIES;
            ctx.mem.kernel_write(base, &[next as u8])?;
            ctx.mem.kernel_write(base + 1, &[total - 1])?;
            let entry = base + 0x20 + index * 0x20;
            let mut words = [0u32; 8];
            for (i, w) in words.iter_mut().enumerate() {
                *w = ctx.mem.read_u32(entry + i as u32 * 4)?;
            }
            let command = GxCommand { client, words };
            if self.commands.len() < 400 || kitsune_gpu::debug_env!("KITSUNE_GX_ALL").is_some() {
                ctx.log(
                    Self::NAME,
                    format!("GX command {:#04x} {:x?}", command.id(), words),
                );
            }
            self.execute(ctx, &words);
            // The completion interrupt each command raises. MemoryFill raises PSC0, or PSC1 when
            // only buffer 1 is used.
            let done = match command.id() {
                0 => Some(Interrupt::Dma),
                1 => Some(Interrupt::P3d),
                2 if words[1] != 0 => Some(Interrupt::Psc0),
                2 if words[4] != 0 => Some(Interrupt::Psc1),
                3 | 4 => Some(Interrupt::Ppf),
                _ => None,
            };
            if let Some(i) = done {
                self.pending.push((client, i));
            }
            if self.commands.len() < MAX_RECORDED {
                self.commands.push(command);
            }
            // Bit 0 of the header's third byte: stop after this command.
            if words[0] >> 16 & 1 != 0 {
                return Ok(());
            }
        }
    }
}

impl HleService for Gsp {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn save_state(
        &mut self,
        w: &mut kitsune_memory::state::Writer,
        mem: &mut kitsune_memory::AddressSpace,
    ) -> Result<()> {
        self.pica.save_state(w, mem)?;
        w.put(&self.dirty);
        w.put(&self.shared);
        w.put(&self.clients.iter().map(|c| c.event).collect::<Vec<u32>>());
        w.put(&self.rights);
        w.put(&self.next_vblank);
        w.put(
            &self
                .pending
                .iter()
                .map(|&(client, interrupt)| (client, interrupt as u8))
                .collect::<Vec<_>>(),
        );
        w.put(&self.lcd_force_black);
        self.pica.save_lighting(w);
        Ok(())
    }

    fn load_state(&mut self, r: &mut kitsune_memory::state::Reader<'_>) -> Result<()> {
        self.pica.load_state(r)?;
        self.dirty = r.get()?;
        self.shared = r.get()?;
        self.clients = r
            .get::<Vec<u32>>()?
            .into_iter()
            .map(|event| Client { event })
            .collect();
        self.rights = r.get()?;
        self.next_vblank = r.get()?;
        self.pending = r
            .get::<Vec<(usize, u8)>>()?
            .into_iter()
            .map(|(client, id)| {
                Interrupt::from_id(id)
                    .map(|interrupt| (client, interrupt))
                    .ok_or_else(|| kitsune_memory::state::invalid("GSP interrupt"))
            })
            .collect::<Result<_>>()?;
        self.lcd_force_black = r.get()?;
        self.pica.load_lighting(r)?;
        Ok(())
    }

    fn next_poll(&self) -> Option<u64> {
        if self.clients.is_empty() {
            None
        } else if self.pending.is_empty() {
            Some(self.next_vblank)
        } else {
            Some(0)
        }
    }

    fn poll(&mut self, now: u64, ctx: &mut ServiceContext<'_>) -> Result<()> {
        // Completion interrupts go to the process with the rendering rights.
        let mut still = Vec::new();
        for (client, interrupt) in std::mem::take(&mut self.pending) {
            if !self.deliver(ctx, client, interrupt)? {
                still.push((client, interrupt));
            }
        }
        // If shared memory is not mapped yet, wait for the next frame rather than spinning.
        let retry_later = !still.is_empty();
        self.pending = still;
        if now >= self.next_vblank {
            // `KITSUNE_SKIP_EVERY=n`: only one frame in `n` is drawn, as if the host were
            // behind all the time, to look at what leaving pictures out does.
            if let Some(Ok(n)) =
                kitsune_gpu::debug_env!("KITSUNE_SKIP_EVERY").map(str::parse::<u64>)
            {
                self.pica
                    .hurry(n > 1 && !(now / TICKS_PER_FRAME).is_multiple_of(n));
            }
            if self.dirty
                && let (Some(sink), Some(client)) = (self.sink.clone(), self.rights_holder())
            {
                // A screen the renderer puts on a display itself still reaches the sink now
                // and then, for whoever wants a picture of it (a saved state's thumbnail).
                let image = self.presented.is_multiple_of(SINK_PERIOD);
                self.presented += 1;
                let top = self.capture_screen(ctx, client, false, image)?;
                let bottom = self.capture_screen(ctx, client, true, image)?;
                if let Ok(mut s) = sink.lock() {
                    s.top = top.or(s.top.take());
                    s.bottom = bottom.or(s.bottom.take());
                    s.captures += 1;
                    s.gpu = self.pica.stats.clone();
                    s.gpu_notes = self.pica.notes.clone();
                }
                self.dirty = false;
            }
            self.pica.pump();
            self.pica.begin_frame();
            for client in 0..self.clients.len() {
                self.deliver(ctx, client, Interrupt::Pdc0)?;
                self.deliver(ctx, client, Interrupt::Pdc1)?;
            }
            self.next_vblank = kitsune_kernel::next_period(self.next_vblank, now, TICKS_PER_FRAME);
        } else if retry_later {
            self.next_vblank = self.next_vblank.min(now + TICKS_PER_FRAME);
        }
        Ok(())
    }

    fn idle(&mut self) {
        self.pica.finish();
    }

    fn hurry(&mut self, behind: bool) {
        self.pica.hurry(behind);
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        let ok = ResultCode::SUCCESS;
        if kitsune_gpu::debug_env!("KITSUNE_GSP_TRACE").is_some() {
            eprintln!(
                "gsp cmd {:#07x} normal {:x?} translate {:x?}",
                request.command_id, request.normal, request.translate
            );
        }
        Ok(match request.command_id {
            // RegisterInterruptRelayQueue(flags) + event handle -> client index, shared memory handle.
            cmd::REGISTER_INTERRUPT_RELAY_QUEUE
                if request.normal.len() == 1 && request.translate.len() == 2 =>
            {
                if self.clients.len() >= MAX_CLIENTS {
                    return Ok(ctx.unsupported_command(Self::NAME, request));
                }
                let shared = *self.shared.get_or_insert_with(|| {
                    ctx.handles.insert(Object::SharedMemory {
                        data: vec![0; SHARED_MEMORY_SIZE],
                        mappings: Vec::new(),
                        default_address: SHARED_MEMORY_ADDRESS,
                    })
                });
                // The process may use VRAM for framebuffers from now on.
                if ctx.mem.query(VRAM_BASE).2.is_none() {
                    ctx.mem.map_zeroed(VRAM_BASE, VRAM_SIZE, Perm::RW)?;
                }
                let index = self.clients.len();
                ctx.log(
                    Self::NAME,
                    format!("client {index} registered, flags {:#x}", request.normal[0]),
                );
                self.clients.push(Client {
                    event: request.translate[1],
                });
                if index == 0 {
                    self.next_vblank = 0;
                }
                IpcResponse::new(
                    cmd::REGISTER_INTERRUPT_RELAY_QUEUE,
                    &[ok.0, index as u32],
                    &[0, shared],
                )
            }
            // AcquireRight(flag) + process handle: one process at a time holds the rights.
            id @ (cmd::ACQUIRE_RIGHT | cmd::TRY_ACQUIRE_RIGHT) if request.translate.len() == 2 => {
                self.rights = true;
                IpcResponse::result(id, ok)
            }
            cmd::RELEASE_RIGHT if request.normal.is_empty() => {
                self.rights = false;
                IpcResponse::result(cmd::RELEASE_RIGHT, ok)
            }
            // TriggerCmdReqQueue(): without rendering rights the commands are left alone.
            cmd::TRIGGER_CMD_REQ_QUEUE if request.normal.is_empty() => {
                if let Some(client) = self.rights_holder() {
                    self.process_queue(ctx, client)?;
                }
                IpcResponse::result(cmd::TRIGGER_CMD_REQ_QUEUE, ok)
            }
            // SetAxiConfigQoSMode(mode): bus priority tuning, which has no meaning here.
            cmd::SET_AXI_CONFIG_QOS_MODE if request.normal.len() == 1 => {
                IpcResponse::result(cmd::SET_AXI_CONFIG_QOS_MODE, ok)
            }
            // ImportDisplayCaptureInfo() -> for the top screen and then the bottom one: left
            // framebuffer, right framebuffer, format, stride, as the application last set
            // them. A title asks before it hands the screens to an applet.
            cmd::IMPORT_DISPLAY_CAPTURE_INFO if request.normal.is_empty() => {
                let mut words = vec![ok.0];
                let client = self.rights_holder().unwrap_or(0);
                for bottom in [false, true] {
                    words.extend(self.capture_info(ctx, client, bottom)?);
                }
                IpcResponse::new(cmd::IMPORT_DISPLAY_CAPTURE_INFO, &words, &[])
            }
            // SaveVramSysArea() and RestoreVramSysArea(): around an applet, which never
            // runs here and so never draws over the application's video memory.
            id @ (cmd::SAVE_VRAM_SYS_AREA | cmd::RESTORE_VRAM_SYS_AREA)
                if request.normal.is_empty() =>
            {
                IpcResponse::result(id, ok)
            }
            // SetInternalPriorities(two priorities): of the service's own threads on the
            // console, which do not exist here.
            cmd::SET_INTERNAL_PRIORITIES if request.normal.len() == 2 => {
                IpcResponse::result(cmd::SET_INTERNAL_PRIORITIES, ok)
            }
            cmd::SET_LCD_FORCE_BLACK if request.normal.len() == 1 => {
                self.lcd_force_black = Some(request.normal[0]);
                IpcResponse::result(cmd::SET_LCD_FORCE_BLACK, ok)
            }
            // Flush/InvalidateDataCache(address, size) + process handle: there is no host cache
            // to maintain, so these only acknowledge.
            id @ (cmd::FLUSH_DATA_CACHE | cmd::INVALIDATE_DATA_CACHE)
                if request.normal.len() == 2 && request.translate.len() == 2 =>
            {
                IpcResponse::result(id, ok)
            }
            _ => ctx.unsupported_command(Self::NAME, request),
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_right_eye_is_left_out_once_frames_repeat_and_a_change_is_noticed() {
        let mut eyes = super::Eyes::default();
        let (render, len) = (0x1F0F_8000, 0x3_4000);
        let (left, right, bottom) = (0x1F00_0000, 0x1F03_4000, 0x1F06_8000);
        // The framebuffers on display start some lines into what the transfers write.
        eyes.shown(left + 0x2000, right + 0x2000);
        for _ in 0..super::EYE_STREAK {
            assert_eq!(eyes.transfer(render, left, len, 0), (false, None));
            assert_eq!(eyes.transfer(render, right, len, 0), (false, None));
            assert_eq!(eyes.transfer(0x1F10_4000, bottom, len, 0), (false, None));
        }
        // From now on the draws after the left eye's transfer are left out, and the right
        // eye's transfer with them.
        assert_eq!(eyes.transfer(render, left, len, 0), (false, Some(render)));
        assert_eq!(eyes.transfer(render, right, len, 200), (true, None));
        // The game stops drawing the right eye: one picture lacks its draws, and both eyes
        // are drawn again until the frames repeat.
        assert_eq!(eyes.transfer(render, left, len, 0), (false, Some(render)));
        assert_eq!(eyes.transfer(render, left, len, 200), (false, None));
        assert_eq!(eyes.faults, 1);
        assert_eq!(eyes.transfer(render, right, len, 0), (false, None));
        // Faults that come after a long good run are forgotten; three close together end it.
        let mut eyes = super::Eyes::default();
        eyes.shown(left, right);
        let fault_after = |eyes: &mut super::Eyes, good: u32| {
            for _ in 0..super::EYE_STREAK {
                eyes.transfer(render, left, len, 0);
                eyes.transfer(render, right, len, 0);
            }
            for _ in 0..good {
                assert_eq!(eyes.transfer(render, left, len, 0), (false, Some(render)));
                assert_eq!(eyes.transfer(render, right, len, 200), (true, None));
            }
            assert_eq!(eyes.transfer(render, left, len, 0), (false, Some(render)));
            eyes.transfer(render, left, len, 200);
            eyes.transfer(render, right, len, 0);
            eyes.faults
        };
        for _ in 0..5 {
            assert_eq!(fault_after(&mut eyes, super::EYE_FORGIVEN), 1);
        }
        assert_eq!(fault_after(&mut eyes, 10), 2);
        assert_eq!(fault_after(&mut eyes, 10), 3);
        for _ in 0..2 * super::EYE_STREAK {
            assert_eq!(eyes.transfer(render, left, len, 0), (false, None));
            assert_eq!(eyes.transfer(render, right, len, 0), (false, None));
        }
        // A game with one picture a frame is never touched.
        let mut mono = super::Eyes::default();
        mono.shown(left, left);
        mono.shown(left, 0);
        for _ in 0..100 {
            assert_eq!(mono.transfer(render, left, len, 0), (false, None));
        }
    }

    #[test]
    fn a_framebuffer_whose_picture_was_left_out_shows_the_last_whole_one() {
        let mut stale = super::Stale::default();
        let (top, bottom, len) = (0x0190_00F0, 0x0140_00F0, 0x4_6500);
        let (a, b, c) = (0x1F00_0000, 0x1F10_0000, 0x1F20_0000);
        stale.transfer(top, a, len, true);
        stale.transfer(bottom, c, len, true);
        assert_eq!(stale.shown(a + 0x2000), a + 0x2000);
        // The picture for `b` is left out: `a`, the last whole one of that size, stands in.
        stale.transfer(top, b, len, false);
        assert_eq!(stale.shown(b + 0x2000), a + 0x2000);
        assert_eq!(stale.shown(c), c);
        // And again for `a` itself, twice in a row: nothing newer than itself to show.
        stale.transfer(top, a, len, false);
        assert_eq!(stale.shown(a), a);
        assert_eq!(stale.shown(b), a);
        // Once `b` gets a whole picture it is shown, and `a` (still stale) shows `b`.
        stale.transfer(top, b, len, true);
        assert_eq!(stale.shown(b), b);
        stale.transfer(top, a, len, false);
        assert_eq!(stale.shown(a), b);
    }

    use super::*;
    use crate::testbed::TestBed;
    use kitsune_kernel::ResetType;

    const SHARED: u32 = 0x1000_2000;

    fn event(bed: &mut TestBed) -> u32 {
        bed.handles.insert(Object::Event {
            signaled: false,
            reset: ResetType::OneShot,
        })
    }

    /// Registers a client and maps its shared block the way the guest would.
    fn register(gsp: &mut Gsp, bed: &mut TestBed, flags: u32) -> (u32, u32, IpcResponse) {
        let ev = event(bed);
        let r = bed.call_words(gsp, &[0x0013_0042, flags, 0, ev]);
        let shared = r.words()[4];
        if bed.mem.query(SHARED).2.is_none() {
            bed.mem.map_zeroed(SHARED, 0x1000, Perm::RW).unwrap();
            if let Some(Object::SharedMemory { mappings, .. }) = bed.handles.get_mut(shared) {
                mappings.push(SHARED);
            }
        }
        (ev, shared, r)
    }

    fn signaled(bed: &TestBed, ev: u32) -> bool {
        matches!(
            bed.handles.get(ev),
            Some(Object::Event { signaled: true, .. })
        )
    }

    #[test]
    fn registering_returns_the_client_index_and_a_shared_block() {
        let (mut gsp, mut bed) = (Gsp::new(), TestBed::new());
        let (_, shared, r) = register(&mut gsp, &mut bed, 0);
        assert_eq!(
            &r.words()[..4],
            &[0x0013_0082, 0, 0, 0],
            "result, client 0, copy-handle descriptor"
        );
        match bed.handles.get(shared) {
            Some(Object::SharedMemory {
                data,
                default_address,
                ..
            }) => {
                assert_eq!(
                    (data.len(), *default_address),
                    (0x1000, SHARED_MEMORY_ADDRESS)
                );
            }
            other => panic!("expected shared memory, got {other:?}"),
        }
        assert!(
            bed.mem.query(VRAM_BASE).2.is_some(),
            "VRAM is mapped for the process"
        );
        let (_, shared2, r2) = register(&mut gsp, &mut bed, 0);
        assert_eq!(
            (shared2, r2.words()[2]),
            (shared, 1),
            "second client, same block"
        );
        assert_eq!(
            gsp.next_poll(),
            Some(0),
            "the first frame is due immediately"
        );
    }

    #[test]
    fn vblank_interrupts_are_queued_and_signalled_every_frame() {
        let (mut gsp, mut bed) = (Gsp::new(), TestBed::new());
        let (ev, _, _) = register(&mut gsp, &mut bed, 0);
        bed.poll(&mut gsp, 0);
        assert!(signaled(&bed, ev));
        // Queue header: offset 0, count 2, list [PDC0, PDC1].
        assert_eq!(
            bed.mem.read_bytes(SHARED, 0xE).unwrap(),
            [0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 3]
        );
        assert_eq!(gsp.next_poll(), Some(TICKS_PER_FRAME));
        bed.poll(&mut gsp, TICKS_PER_FRAME);
        assert_eq!(bed.mem.read_u8(SHARED + 1).unwrap(), 4, "two more entries");
    }

    #[test]
    fn a_full_queue_counts_missed_pdc_interrupts() {
        let (mut gsp, mut bed) = (Gsp::new(), TestBed::new());
        register(&mut gsp, &mut bed, 0);
        for frame in 0..20u64 {
            bed.poll(&mut gsp, frame * TICKS_PER_FRAME);
        }
        // 16 frames fill the 0x20-entry PDC limit; the remaining 4 frames miss 4 of each.
        assert_eq!(bed.mem.read_u8(SHARED + 1).unwrap(), 0x20);
        assert_eq!(bed.mem.read_u32(SHARED + 4).unwrap(), 4, "missed PDC0");
        assert_eq!(bed.mem.read_u32(SHARED + 8).unwrap(), 4, "missed PDC1");
    }

    #[test]
    fn clients_can_opt_out_of_pdc_interrupts() {
        let (mut gsp, mut bed) = (Gsp::new(), TestBed::new());
        register(&mut gsp, &mut bed, 1);
        bed.mem.kernel_write(SHARED + 3, &[1]).unwrap();
        bed.poll(&mut gsp, 0);
        assert_eq!(bed.mem.read_u8(SHARED + 1).unwrap(), 0);
    }

    fn queue_command(bed: &mut TestBed, words: [u32; 8]) {
        let q = SHARED + 0x800;
        let (index, total) = (bed.mem.read_u8(q).unwrap(), bed.mem.read_u8(q + 1).unwrap());
        let slot = (u32::from(index) + u32::from(total)) % 15;
        for (i, w) in words.iter().enumerate() {
            bed.mem
                .write_u32(q + 0x20 + slot * 0x20 + i as u32 * 4, *w)
                .unwrap();
        }
        bed.mem.write_u8(q + 1, total + 1).unwrap();
    }

    #[test]
    fn gx_commands_need_rights_and_complete_with_interrupts() {
        let (mut gsp, mut bed) = (Gsp::new(), TestBed::new());
        let (ev, _, _) = register(&mut gsp, &mut bed, 1); // no PDC noise
        // MemoryFill into buffer 0, then a DisplayTransfer.
        queue_command(&mut bed, [2, 0x1F00_0000, 0, 0x1F00_1000, 0, 0, 0, 0x201]);
        queue_command(&mut bed, [3, 0x1F00_0000, 0x1400_0000, 0, 0, 0, 0, 0]);

        // Without rendering rights, triggering does nothing.
        assert_eq!(
            bed.call_words(&mut gsp, &[0x000C_0000]).words(),
            &[0x000C_0040, 0]
        );
        assert!(gsp.commands.is_empty());
        assert_eq!(
            bed.mem.read_u8(SHARED + 0x801).unwrap(),
            2,
            "commands still queued"
        );

        assert_eq!(
            bed.call_words(&mut gsp, &[0x0016_0042, 0, 0, 0xFFFF_8001])
                .words(),
            &[0x0016_0040, 0]
        );
        assert_eq!(gsp.rights_holder(), Some(0));
        bed.call_words(&mut gsp, &[0x000C_0000]);
        assert_eq!(
            gsp.commands.iter().map(GxCommand::id).collect::<Vec<_>>(),
            [2, 3]
        );
        assert_eq!(bed.mem.read_u8(SHARED + 0x801).unwrap(), 0, "queue drained");
        assert_eq!(
            bed.mem.read_u8(SHARED + 0x800).unwrap(),
            2,
            "index advanced past the two commands taken"
        );

        assert!(!signaled(&bed, ev));
        bed.poll(&mut gsp, 1);
        assert!(signaled(&bed, ev));
        // PSC0 for the fill, PPF for the display transfer.
        assert_eq!(bed.mem.read_bytes(SHARED + 0xC, 2).unwrap(), [0, 4]);
    }

    #[test]
    fn halted_queues_and_stop_bits_are_respected() {
        let (mut gsp, mut bed) = (Gsp::new(), TestBed::new());
        register(&mut gsp, &mut bed, 1);
        bed.call_words(&mut gsp, &[0x0016_0042, 0, 0, 0xFFFF_8001]);
        // First command has the "stop after this one" bit set in its header.
        queue_command(&mut bed, [0x0001_0005, 0x1F00_0000, 0x100, 0, 0, 0, 0, 0]);
        queue_command(&mut bed, [5, 0, 0, 0, 0, 0, 0, 0]);
        bed.call_words(&mut gsp, &[0x000C_0000]);
        assert_eq!(gsp.commands.len(), 1, "stopped after the first command");
        assert_eq!(bed.mem.read_u8(SHARED + 0x801).unwrap(), 1);
        // A halted queue is left alone.
        bed.mem.write_u8(SHARED + 0x803, 1).unwrap();
        bed.call_words(&mut gsp, &[0x000C_0000]);
        assert_eq!(gsp.commands.len(), 1);
    }

    #[test]
    fn small_commands_acknowledge_and_unknown_ones_are_reported() {
        let (mut gsp, mut bed) = (Gsp::new(), TestBed::new());
        register(&mut gsp, &mut bed, 0);
        assert_eq!(
            bed.call_words(&mut gsp, &[0x000B_0040, 1]).words(),
            &[0x000B_0040, 0]
        );
        assert_eq!(gsp.lcd_force_black, Some(1));
        assert_eq!(
            bed.call_words(&mut gsp, &[0x0008_0082, 0x1400_0000, 0x100, 0, 0xFFFF_8001])
                .words(),
            &[0x0008_0040, 0]
        );
        assert_eq!(
            bed.call_words(&mut gsp, &[0x0017_0000]).words(),
            &[0x0017_0040, 0]
        );
        assert_eq!(gsp.rights_holder(), None);
        let r = bed.call_words(&mut gsp, &[0x0001_0082, 0x1EB0_0000, 4, 0, 0]);
        assert_eq!(
            r.words()[1],
            ResultCode::INVALID_COMMAND_HEADER.0,
            "WriteHWRegs is not implemented"
        );
        // The registration log line plus the unsupported-command report.
        assert_eq!(bed.events.len(), 2);
    }
}
