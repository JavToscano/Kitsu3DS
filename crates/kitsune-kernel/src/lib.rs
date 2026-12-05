//! Horizon kernel services for a single recompiled process.
//!
//! Scope: one process on one emulated core. Implemented: threads with a priority scheduler,
//! handles, events, mutexes, semaphores, address arbiters, blocking waits with timeouts,
//! `ControlMemory`/`QueryMemory`, the kernel configuration and shared pages, IPC over
//! `SendSyncRequest`, and the `srv:` service manager. **Not implemented**: multiple cores,
//! time-accurate scheduling, shared memory blocks, timers and most services. Unsupported SVCs and services are explicit errors/diagnostics, never fake
//! successes.

mod handles;
mod ipc;
mod result;
mod sched;
mod state;
mod svc;

pub use handles::{CURRENT_PROCESS, CURRENT_THREAD, HandleTable, ObjId, Object, ResetType};
pub use ipc::next_period;
pub use ipc::{
    COMMAND_BUFFER_OFFSET, COMMAND_WORDS, GuestBuffer, HleService, IpcRequest, IpcResponse,
    ServiceContext,
};
pub use result::ResultCode;
pub use sched::{MAX_PRIORITY, RunOutcome, TLS_BASE, Thread, ThreadState, Wait};

use kitsune_errors::{ErrorKind, KitsuneError, Result};
use kitsune_memory::{AddressSpace, Perm};
use std::collections::HashMap;

/// Kernel configuration page (read-only for the process).
pub const CONFIG_PAGE: u32 = 0x1FF8_0000;
/// Shared page (time, battery, sliders; not populated yet).
pub const SHARED_PAGE: u32 = 0x1FF8_1000;
/// Application heap region.
pub const HEAP_BASE: u32 = 0x0800_0000;
/// End of the application heap region.
pub const HEAP_END: u32 = 0x0E00_0000;
/// Region where `ControlMemory` MAP mirrors heap memory (thread stacks live here).
pub const MIRROR_BASE: u32 = 0x0E00_0000;
/// End of the mirror region.
pub const MIRROR_END: u32 = 0x1000_0000;
/// Region where shared memory blocks can be mapped.
pub const SHARED_BASE: u32 = 0x1000_0000;
/// End of the shared memory region.
pub const SHARED_END: u32 = 0x1C00_0000;
/// Linear (physically contiguous) heap region.
pub const LINEAR_BASE: u32 = 0x1400_0000;
/// End of the linear heap region.
pub const LINEAR_END: u32 = 0x1C00_0000;

/// Values published through the configuration page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KernelConfig {
    /// Application memory mode as reported at `0x1FF80030`.
    pub app_mem_type: u32,
    /// Bytes available to the application (`0x1FF80040`).
    pub app_mem_alloc: u32,
    /// Bytes reserved for system modules (`0x1FF80044`).
    pub sys_mem_alloc: u32,
    /// Bytes reserved for the base region (`0x1FF80048`).
    pub base_mem_alloc: u32,
    /// Kernel version as (major, minor, revision). **Assumed**, typical of a late retail kernel.
    pub kernel_version: (u8, u8, u8),
    /// Process ID reported to the guest. **Arbitrary.**
    pub process_id: u32,
    /// The console's clock when the system starts, in milliseconds since 1900-01-01 00:00 (local
    /// time). Fixed by default so runs repeat exactly.
    pub boot_time_ms: u64,
}

/// Default clock at start: 2015-06-15 12:00, so software that follows the time of day sees
/// daylight. (42168 days after 1900-01-01, plus twelve hours.)
pub const DEFAULT_BOOT_TIME_MS: u64 = (42_168 * 24 + 12) * 3_600_000;
/// Virtual ticks per second (the ARM11's 268 MHz clock).
pub const TICKS_PER_SECOND: u64 = 268_111_856;

impl KernelConfig {
    /// Configuration for an Old 3DS system mode. Only mode 0 (64 MiB application memory, 44 MiB
    /// system, 20 MiB base) is implemented.
    pub fn old3ds(system_mode: u8) -> Result<Self> {
        if system_mode != 0 {
            return Err(KitsuneError::new(
                ErrorKind::UnsupportedFormat,
                "only Old 3DS system mode 0 is implemented",
            )
            .with_context("system_mode", system_mode.to_string()));
        }
        Ok(Self {
            app_mem_type: 0,
            app_mem_alloc: 0x0400_0000,
            sys_mem_alloc: 0x02C0_0000,
            base_mem_alloc: 0x0140_0000,
            kernel_version: (2, 50, 11),
            process_id: 0x20,
            boot_time_ms: DEFAULT_BOOT_TIME_MS,
        })
    }
}

/// Something worth telling the developer about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KernelEvent {
    /// A supervisor call (only recorded while tracing is on).
    Svc {
        /// SVC number.
        number: u32,
        /// r0-r3 on entry.
        args: [u32; 4],
    },
    /// The guest asked for a service or port that is not implemented.
    UnsupportedService {
        /// Requested name.
        name: String,
    },
    /// A service received a command it does not implement.
    UnsupportedCommand {
        /// Service name.
        service: String,
        /// IPC header word.
        header: u32,
        /// Normal parameters followed by translate parameters, for diagnosis.
        params: Vec<u32>,
    },
    /// Text from `OutputDebugString`.
    DebugString(String),
    /// A message a service chose to record (for example each GX command received).
    ServiceLog {
        /// Service name.
        service: String,
        /// Message.
        message: String,
    },
    /// A guest write to a watched address (see `AddressSpace::watch`).
    Watch {
        /// Virtual tick after the watched access.
        tick: u64,
        /// Thread that wrote.
        thread: u32,
        /// Program counter of the writing instruction.
        pc: u32,
        /// Link register at the time of the write.
        lr: u32,
        /// The first words at the stack pointer, to read return addresses from.
        stack: Vec<u32>,
        /// The watched address.
        watched: u32,
        /// Start of the write that covered the watched address. When the write is wider than the
        /// watched word, `bytes` starts here, not at `watched`.
        address: u32,
        /// Bytes written, starting at `address`.
        bytes: Vec<u8>,
    },
    /// A requested instruction address was about to execute.
    TracePc {
        /// Thread executing the instruction.
        thread: u32,
        /// Program counter of the instruction.
        pc: u32,
        /// General-purpose registers on entry to the instruction.
        regs: [u32; 16],
        /// The first words at the stack pointer, to read return addresses from.
        stack: Vec<u32>,
    },
    /// The scheduler switched threads.
    ThreadSwitch {
        /// Previous thread id.
        from: u32,
        /// Next thread id.
        to: u32,
    },
}

/// What the caller should do after an SVC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvcOutcome {
    /// Keep running.
    Continue,
    /// The process called `ExitProcess`.
    Exit,
    /// The process called `Break` with this reason.
    Break(u32),
    /// The calling thread is now waiting; its `r0` is set when it wakes.
    Blocked,
    /// The calling thread exited.
    ThreadExit,
}

/// Kernel state for one process.
pub struct Kernel {
    /// Open handles.
    pub handles: HandleTable,
    /// Configuration published to the guest.
    pub config: KernelConfig,
    /// Diagnostics, oldest first.
    pub events: Vec<KernelEvent>,
    /// Record every SVC as a [`KernelEvent::Svc`].
    pub trace_svcs: bool,
    /// Only trace supervisor calls once virtual time has reached this tick.
    pub trace_from_tick: u64,
    /// Instruction addresses whose register state should be recorded when executed.
    pub trace_pcs: Vec<u32>,
    /// Only trace instruction addresses once virtual time has reached this tick.
    pub trace_pc_from_tick: u64,
    /// Instructions a thread may run before equal-priority threads get a turn.
    pub quantum: u64,
    /// Stop [`Kernel::run`] once virtual time reaches this tick (useful because idle time is
    /// skipped and does not count as steps).
    pub tick_limit: Option<u64>,
    /// The translator of the game's code to host code, when it is in use
    /// ([`Kernel::translate_code`]). It holds nothing a saved state needs.
    pub(crate) jit: Option<kitsune_jit::Jit>,
    /// Decoded instructions shared by all threads (taken while a thread runs).
    pub(crate) decode_cache: Option<kitsune_arm::DecodeCache>,
    /// All threads ever created, including exited ones.
    pub threads: Vec<Thread>,
    pub(crate) services: HashMap<String, Box<dyn HleService>>,
    pub(crate) aliases: HashMap<String, String>,
    pub(crate) committed: u32,
    pub(crate) linear_next: u32,
    pub(crate) ticks: u64,
    pub(crate) current: usize,
    pub(crate) next_thread_id: u32,
    pub(crate) stamp: u64,
    pub(crate) tls_slots: u32,
    pub(crate) next_session: u32,
    /// Skip over stretches in which a thread provably repeats itself (a polling loop that finds
    /// nothing): virtual time advances as if they had run. On by default; the result is the same
    /// either way, only the host time differs.
    pub skip_spins: bool,
    /// Per thread id, how its recent turns went (see [`sched`]); not part of the saved state.
    pub(crate) spins: HashMap<u32, sched::Spin>,
    /// Instructions counted without being executed (diagnostic).
    pub(crate) skipped: u64,
}

const MAX_EVENTS: usize = 20_000_000;

impl Kernel {
    /// Starts (or stops) counting how often each instruction address executes.
    pub fn set_coverage(&mut self, on: bool) {
        let cache = self.decode_cache.get_or_insert_with(Default::default);
        cache.coverage = on.then(Default::default);
    }

    /// Takes the execution counts gathered since [`Kernel::set_coverage`].
    pub fn take_coverage(&mut self) -> std::collections::HashMap<u32, u64> {
        self.decode_cache
            .as_mut()
            .and_then(|c| c.coverage.take())
            .unwrap_or_default()
    }

    /// Runs the game's code translated to host code from now on (or stops doing so). The
    /// result is the same either way, only the host time differs. Returns whether translated
    /// code is in use: it cannot be on hosts the translator does not know.
    pub fn translate_code(&mut self, on: bool) -> bool {
        match (on, self.jit.is_some()) {
            (true, false) => self.jit = kitsune_jit::Jit::new(),
            (false, true) => self.jit = None,
            _ => {}
        }
        self.jit.is_some()
    }

    /// How much translated code has run, if it is in use.
    pub fn translation_stats(&self) -> Option<kitsune_jit::Stats> {
        self.jit.as_ref().map(|j| j.stats)
    }

    /// Instructions that were counted without being executed because a thread was repeating
    /// itself (see [`Kernel::skip_spins`]).
    pub fn skipped(&self) -> u64 {
        self.skipped
    }

    /// Virtual time elapsed, in ticks.
    pub fn ticks(&self) -> u64 {
        self.ticks
    }

    /// Creates a kernel with the given configuration and no services except the built-in `srv:`.
    pub fn new(config: KernelConfig) -> Self {
        Self {
            handles: HandleTable::new(),
            config,
            events: Vec::new(),
            trace_svcs: false,
            trace_from_tick: 0,
            trace_pcs: Vec::new(),
            trace_pc_from_tick: 0,
            quantum: 100_000,
            tick_limit: None,
            jit: None,
            decode_cache: None,
            threads: Vec::new(),
            services: HashMap::new(),
            aliases: HashMap::new(),
            committed: 0,
            linear_next: LINEAR_BASE,
            ticks: 0,
            current: 0,
            next_thread_id: 1,
            stamp: 0,
            tls_slots: 0,
            next_session: 0,
            skip_spins: true,
            spins: HashMap::new(),
            skipped: 0,
        }
    }

    /// Registers an HLE service that `srv:` can hand out.
    pub fn register_service(&mut self, service: Box<dyn HleService>) {
        self.services.insert(service.name().to_string(), service);
    }

    /// Makes `alias` resolve to the already registered service `target` (several `srv:` names can
    /// share one service and its state; access control per name is not modelled).
    pub fn register_alias(&mut self, alias: &str, target: &str) {
        self.aliases.insert(alias.to_string(), target.to_string());
    }

    pub(crate) fn record(&mut self, event: KernelEvent) {
        if self.events.len() < MAX_EVENTS {
            self.events.push(event);
        }
    }

    /// Maps and fills the configuration and shared pages (read-only for the guest).
    pub fn install(&self, mem: &mut AddressSpace) -> Result<()> {
        mem.map_zeroed(CONFIG_PAGE, 0x1000, Perm::R)?;
        mem.map_zeroed(SHARED_PAGE, 0x1000, Perm::R)?;
        let c = &self.config;
        let (major, minor, revision) = c.kernel_version;
        let mut put = |offset: u32, bytes: &[u8]| mem.kernel_write(CONFIG_PAGE + offset, bytes);
        put(0x00, &[revision, minor, major])?;
        put(0x14, &1u32.to_le_bytes())?; // ENVINFO: retail
        put(0x30, &c.app_mem_type.to_le_bytes())?;
        put(0x40, &c.app_mem_alloc.to_le_bytes())?;
        put(0x44, &c.sys_mem_alloc.to_le_bytes())?;
        put(0x48, &c.base_mem_alloc.to_le_bytes())?;
        // Debug aid: publish a 3D slider value (`KITSUNE_3D_SLIDER=0.0..=1.0`) and enabled LED
        // (`KITSUNE_3D_LED`) into the shared page, which PTM would normally own.
        if let Ok(value) = std::env::var("KITSUNE_3D_SLIDER") {
            let slider: f32 = value.parse().unwrap_or(0.0);
            mem.kernel_write(SHARED_PAGE + 0x80, &slider.to_le_bytes())?;
        }
        if std::env::var_os("KITSUNE_3D_LED").is_some() {
            mem.kernel_write(SHARED_PAGE + 0x84, &[1])?;
        }
        self.write_clock(mem)
    }

    /// Publishes the clock in the shared page: both date-time records (selected by the counter
    /// at offset 0, left at zero) say "`boot_time_ms` at tick 0", and software adds the ticks
    /// elapsed since. Layout per 3dbrew: milliseconds since 1900, the tick of that reading,
    /// ticks per second and a tick offset.
    pub fn write_clock(&self, mem: &mut AddressSpace) -> Result<()> {
        let mut record = Vec::with_capacity(0x20);
        record.extend(self.config.boot_time_ms.to_le_bytes());
        record.extend(0u64.to_le_bytes());
        record.extend(TICKS_PER_SECOND.to_le_bytes());
        record.extend(0u64.to_le_bytes());
        mem.kernel_write(SHARED_PAGE + 0x20, &record)?;
        mem.kernel_write(SHARED_PAGE + 0x40, &record)
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod thread_programs;
