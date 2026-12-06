//! Supervisor call dispatch.

use crate::handles::{CURRENT_PROCESS, CURRENT_THREAD, Object, ResetType};
use crate::ipc::{COMMAND_BUFFER_OFFSET, COMMAND_WORDS, IpcRequest, IpcResponse, ServiceContext};
use crate::result::ResultCode;
use crate::sched::{MAX_PRIORITY, ThreadState, Wait, ns_to_ticks};
use crate::{
    HEAP_BASE, HEAP_END, Kernel, KernelEvent, LINEAR_BASE, LINEAR_END, MIRROR_BASE, MIRROR_END,
    SHARED_BASE, SHARED_END, SvcOutcome,
};
use kitsune_arm::Cpu;
use kitsune_errors::{ErrorKind, KitsuneError, Result};
use kitsune_memory::{AddressSpace, Memory, Perm};

fn unsupported_svc(number: u32, cpu: &Cpu) -> KitsuneError {
    KitsuneError::new(
        ErrorKind::UnsupportedService,
        format!("supervisor call {number:#04x} is not implemented"),
    )
    .with_context("pc", format!("{:#010x}", cpu.regs[15].wrapping_sub(4)))
    .with_context("r0", format!("{:#x}", cpu.regs[0]))
    .with_context("r1", format!("{:#x}", cpu.regs[1]))
    .with_context("r2", format!("{:#x}", cpu.regs[2]))
    .with_context("r3", format!("{:#x}", cpu.regs[3]))
}

fn perm_from_bits(bits: u32) -> Perm {
    let mut p = Perm::NONE;
    if bits & 1 != 0 {
        p = p | Perm::R;
    }
    if bits & 2 != 0 {
        p = p | Perm::W;
    }
    if bits & 4 != 0 {
        p = p | Perm::X;
    }
    p
}

fn set_result(cpu: &mut Cpu, code: ResultCode) {
    cpu.regs[0] = code.0;
}

fn i64_from(lo: u32, hi: u32) -> i64 {
    (u64::from(lo) | (u64::from(hi) << 32)) as i64
}

impl Kernel {
    /// Handles `SVC number` for the current thread (`cpu` holds its registers). On success the
    /// result code is in `r0` and outputs in `r1...`.
    ///
    /// Unimplemented SVCs return `UnsupportedService` (the caller should stop and report). Calls
    /// that must wait mark the thread blocked and return [`SvcOutcome::Blocked`]; `r0` is filled in
    /// when the thread wakes.
    pub fn svc(
        &mut self,
        number: u32,
        cpu: &mut Cpu,
        mem: &mut AddressSpace,
    ) -> Result<SvcOutcome> {
        let args = [cpu.regs[0], cpu.regs[1], cpu.regs[2], cpu.regs[3]];
        let outcome = self.svc_inner(number, cpu, mem)?;
        // With tracing on, report calls that return an error code (bit 31 set in r0 and a
        // result-looking value), since software often ignores them.
        if self.trace_svcs
            && self.ticks >= self.trace_from_tick
            && matches!(outcome, SvcOutcome::Continue)
            && cpu.regs[0] & 0xC000_0000 == 0xC000_0000
            && !matches!(number, 0x21..=0x25 | 0x28 | 0x32)
        {
            self.record(KernelEvent::ServiceLog {
                service: format!("svc {number:#04x}"),
                message: format!("{args:x?} returned {:#010x}", cpu.regs[0]),
            });
        }
        Ok(outcome)
    }

    fn svc_inner(
        &mut self,
        number: u32,
        cpu: &mut Cpu,
        mem: &mut AddressSpace,
    ) -> Result<SvcOutcome> {
        self.ticks += 1_000; // fixed SVC cost on the virtual clock
        if self.trace_svcs && self.ticks >= self.trace_from_tick {
            let args = [cpu.regs[0], cpu.regs[1], cpu.regs[2], cpu.regs[3]];
            self.record(KernelEvent::Svc { number, args });
        }
        match number {
            0x01 => self.control_memory(cpu, mem),
            0x02 => self.query_memory(cpu, mem),
            0x03 => return Ok(SvcOutcome::Exit),
            0x08 => self.create_thread_svc(cpu, mem)?,
            0x09 => {
                self.exit_current_thread();
                return Ok(SvcOutcome::ThreadExit);
            }
            0x0A => {
                let ns = i64_from(cpu.regs[0], cpu.regs[1]);
                set_result(cpu, ResultCode::SUCCESS);
                if ns <= 0 {
                    // Yield: stay ready; the scheduler moves this thread behind its peers.
                    return Ok(SvcOutcome::Continue);
                }
                let deadline = self.ticks.saturating_add(ns_to_ticks(ns as u64));
                self.block(Wait::Sleep { deadline });
                return Ok(SvcOutcome::Blocked);
            }
            0x0B | 0x0C => self.thread_priority_svc(number == 0x0C, cpu),
            0x11 => {
                set_result(cpu, ResultCode::SUCCESS);
                cpu.regs[1] = 0;
            }
            0x13 => {
                let owner = (cpu.regs[1] != 0).then(|| self.threads[self.cur()].id);
                let h = self.handles.insert(Object::Mutex {
                    owner,
                    count: u32::from(owner.is_some()),
                });
                set_result(cpu, ResultCode::SUCCESS);
                cpu.regs[1] = h;
            }
            0x14 => {
                let tid = self.threads[self.cur()].id;
                match self.handles.get_mut(cpu.regs[0]) {
                    Some(Object::Mutex { owner, count }) if *owner == Some(tid) => {
                        *count -= 1;
                        if *count == 0 {
                            *owner = None;
                        }
                        set_result(cpu, ResultCode::SUCCESS);
                    }
                    Some(Object::Mutex { .. }) => set_result(cpu, ResultCode::NOT_OWNER),
                    _ => set_result(cpu, ResultCode::INVALID_HANDLE),
                }
            }
            0x15 => {
                let (count, max) = (cpu.regs[1] as i32, cpu.regs[2] as i32);
                let h = self.handles.insert(Object::Semaphore { count, max });
                set_result(cpu, ResultCode::SUCCESS);
                cpu.regs[1] = h;
            }
            0x16 => {
                let amount = cpu.regs[2] as i32;
                if event_trace() {
                    eprintln!(
                        "[sem] release handle={} obj={:?} amount={amount} lr={:#x} tick={}",
                        cpu.regs[1],
                        self.handles.obj_id(cpu.regs[1]),
                        cpu.regs[14],
                        self.ticks
                    );
                }
                match self.handles.get_mut(cpu.regs[1]) {
                    Some(Object::Semaphore { count, max }) if *count + amount <= *max => {
                        cpu.regs[1] = *count as u32;
                        *count += amount;
                        set_result(cpu, ResultCode::SUCCESS);
                    }
                    Some(Object::Semaphore { .. }) => set_result(cpu, ResultCode::OUT_OF_RANGE),
                    _ => set_result(cpu, ResultCode::INVALID_HANDLE),
                }
            }
            0x17 => {
                let reset = match cpu.regs[1] {
                    0 => Some(ResetType::OneShot),
                    1 => Some(ResetType::Sticky),
                    2 => Some(ResetType::Pulse),
                    _ => None,
                };
                match reset {
                    Some(reset) => {
                        let h = self.handles.insert(Object::Event {
                            signaled: false,
                            reset,
                        });
                        if event_trace() {
                            eprintln!(
                                "[event] create handle={h} obj={:?} reset={reset:?} lr={:#x} tick={}",
                                self.handles.obj_id(h),
                                cpu.regs[14],
                                self.ticks
                            );
                        }
                        set_result(cpu, ResultCode::SUCCESS);
                        cpu.regs[1] = h;
                    }
                    None => set_result(cpu, ResultCode::INVALID_ENUM_VALUE),
                }
            }
            0x18 | 0x19 => {
                let obj = self.handles.obj_id(cpu.regs[0]);
                match self.handles.get_mut(cpu.regs[0]) {
                    Some(Object::Event { signaled, .. }) => {
                        if event_trace() {
                            eprintln!(
                                "[event] {} handle={} obj={:?} lr={:#x} tick={}",
                                if number == 0x18 { "signal" } else { "clear" },
                                cpu.regs[0],
                                obj,
                                cpu.regs[14],
                                self.ticks
                            );
                        }
                        *signaled = number == 0x18;
                        set_result(cpu, ResultCode::SUCCESS);
                    }
                    _ => set_result(cpu, ResultCode::INVALID_HANDLE),
                }
            }
            0x1E => self.create_memory_block(cpu, mem),
            0x1F => self.map_memory_block(cpu, mem),
            0x20 => self.unmap_memory_block(cpu, mem),
            0x21 => {
                let h = self.handles.insert(Object::AddressArbiter);
                set_result(cpu, ResultCode::SUCCESS);
                cpu.regs[1] = h;
            }
            0x22 => return self.arbitrate_address(cpu, mem),
            0x23 => {
                let ok = self.handles.close(cpu.regs[0]);
                set_result(
                    cpu,
                    if ok {
                        ResultCode::SUCCESS
                    } else {
                        ResultCode::INVALID_HANDLE
                    },
                );
            }
            0x24 => {
                let timeout = i64_from(cpu.regs[2], cpu.regs[3]);
                let Some(obj) = self.handles.obj_id(cpu.regs[0]) else {
                    set_result(cpu, ResultCode::INVALID_HANDLE);
                    return Ok(SvcOutcome::Continue);
                };
                let blocked = self.wait_sync(cpu, vec![obj], false, timeout, false)?;
                return Ok(if blocked {
                    SvcOutcome::Blocked
                } else {
                    SvcOutcome::Continue
                });
            }
            0x25 => return self.wait_sync_n(cpu, mem),
            0x27 => {
                let handle = match cpu.regs[1] {
                    CURRENT_THREAD => Some(self.handles.insert(Object::Thread {
                        id: self.threads[self.cur()].id,
                    })),
                    CURRENT_PROCESS => Some(self.handles.insert(Object::Process)),
                    h => self.handles.duplicate(h),
                };
                match handle {
                    Some(h) => {
                        set_result(cpu, ResultCode::SUCCESS);
                        cpu.regs[1] = h;
                    }
                    None => set_result(cpu, ResultCode::INVALID_HANDLE),
                }
            }
            0x28 => {
                cpu.regs[0] = self.ticks as u32;
                cpu.regs[1] = (self.ticks >> 32) as u32;
            }
            // GetProcessInfo(process, type) -> s64 in r1 (low) and r2 (high).
            0x2B => {
                let own = cpu.regs[1] == CURRENT_PROCESS
                    || matches!(self.handles.get(cpu.regs[1]), Some(Object::Process));
                let value = match cpu.regs[2] {
                    // Memory the process uses. The console counts its code, its stacks and
                    // its handle table too; here it is what it has committed (**approximate**).
                    0 | 2 => Some(u64::from(self.committed)),
                    // What to add to an address of linear memory to get the physical one.
                    20 => Some(u64::from(0x2000_0000 - LINEAR_BASE)),
                    _ => None,
                };
                match (own, value) {
                    (false, _) => set_result(cpu, ResultCode::INVALID_HANDLE),
                    (true, Some(v)) => {
                        set_result(cpu, ResultCode::SUCCESS);
                        cpu.regs[1] = v as u32;
                        cpu.regs[2] = (v >> 32) as u32;
                    }
                    (true, None) => {
                        self.events.push(KernelEvent::ServiceLog {
                            service: "svc".to_string(),
                            message: format!("GetProcessInfo type {} is not known", cpu.regs[2]),
                        });
                        set_result(cpu, ResultCode::INVALID_ENUM_VALUE);
                    }
                }
            }
            0x2D => self.connect_to_port(cpu, mem)?,
            0x32 => self.send_sync_request(cpu, mem)?,
            0x35 => {
                if cpu.regs[1] == CURRENT_PROCESS
                    || matches!(self.handles.get(cpu.regs[1]), Some(Object::Process))
                {
                    set_result(cpu, ResultCode::SUCCESS);
                    cpu.regs[1] = self.config.process_id;
                } else {
                    set_result(cpu, ResultCode::INVALID_HANDLE);
                }
            }
            0x37 => {
                let id = match cpu.regs[1] {
                    CURRENT_THREAD => Some(self.threads[self.cur()].id),
                    h => match self.handles.get(h) {
                        Some(Object::Thread { id }) => Some(*id),
                        _ => None,
                    },
                };
                match id {
                    Some(id) => {
                        set_result(cpu, ResultCode::SUCCESS);
                        cpu.regs[1] = id;
                    }
                    None => set_result(cpu, ResultCode::INVALID_HANDLE),
                }
            }
            0x38 => {
                if cpu.regs[1] == CURRENT_PROCESS {
                    let h = self.handles.insert(Object::ResourceLimit);
                    set_result(cpu, ResultCode::SUCCESS);
                    cpu.regs[1] = h;
                } else {
                    set_result(cpu, ResultCode::INVALID_HANDLE);
                }
            }
            0x39 | 0x3A => self.resource_limit_values(number == 0x3A, cpu, mem)?,
            0x3C => return Ok(SvcOutcome::Break(cpu.regs[0])),
            0x3D => {
                let (ptr, len) = (cpu.regs[0], cpu.regs[1].min(4096));
                let text = mem.read_bytes(ptr, len as usize)?;
                self.record(KernelEvent::DebugString(
                    String::from_utf8_lossy(&text).into_owned(),
                ));
                set_result(cpu, ResultCode::SUCCESS);
            }
            _ => return Err(unsupported_svc(number, cpu)),
        }
        Ok(SvcOutcome::Continue)
    }

    /// `CreateThread(priority r0, entry r1, arg r2, stack_top r3, processor r4)` -> handle in `r1`.
    fn create_thread_svc(&mut self, cpu: &mut Cpu, mem: &mut AddressSpace) -> Result<()> {
        let priority = cpu.regs[0];
        if priority > u32::from(MAX_PRIORITY) {
            set_result(cpu, ResultCode::INVALID_ENUM_VALUE);
            return Ok(());
        }
        let id = self.create_thread(mem, priority as u8, cpu.regs[1], cpu.regs[2], cpu.regs[3])?;
        let h = self.handles.insert(Object::Thread { id });
        set_result(cpu, ResultCode::SUCCESS);
        cpu.regs[1] = h;
        Ok(())
    }

    /// `GetThreadPriority` (`r1` = handle, result in `r1`) and `SetThreadPriority` (`r0` = handle,
    /// `r1` = priority).
    fn thread_priority_svc(&mut self, set: bool, cpu: &mut Cpu) {
        let handle = if set { cpu.regs[0] } else { cpu.regs[1] };
        let id = match handle {
            CURRENT_THREAD => Some(self.threads[self.cur()].id),
            h => match self.handles.get(h) {
                Some(Object::Thread { id }) => Some(*id),
                _ => None,
            },
        };
        let Some(index) = id.and_then(|id| self.thread_index(id)) else {
            return set_result(cpu, ResultCode::INVALID_HANDLE);
        };
        if set {
            if cpu.regs[1] > u32::from(MAX_PRIORITY) {
                return set_result(cpu, ResultCode::INVALID_ENUM_VALUE);
            }
            self.threads[index].priority = cpu.regs[1] as u8;
            set_result(cpu, ResultCode::SUCCESS);
        } else {
            set_result(cpu, ResultCode::SUCCESS);
            cpu.regs[1] = u32::from(self.threads[index].priority);
        }
    }

    /// `WaitSynchronizationN`: `r0` timeout low, `r1` handles pointer, `r2` count, `r3` wait-all,
    /// `r4` timeout high; the index of the satisfied handle is returned in `r1`.
    fn wait_sync_n(&mut self, cpu: &mut Cpu, mem: &mut AddressSpace) -> Result<SvcOutcome> {
        let timeout = i64_from(cpu.regs[0], cpu.regs[4]);
        let (ptr, count, all) = (cpu.regs[1], cpu.regs[2], cpu.regs[3] != 0);
        if count == 0 || count > 64 {
            set_result(cpu, ResultCode::INVALID_ENUM_VALUE);
            return Ok(SvcOutcome::Continue);
        }
        let mut objects = Vec::new();
        for i in 0..count {
            let h = mem.read_u32(ptr.wrapping_add(i * 4))?;
            match self.handles.obj_id(h) {
                Some(o) => objects.push(o),
                None => {
                    set_result(cpu, ResultCode::INVALID_HANDLE);
                    return Ok(SvcOutcome::Continue);
                }
            }
        }
        let blocked = self.wait_sync(cpu, objects, all, timeout, true)?;
        Ok(if blocked {
            SvcOutcome::Blocked
        } else {
            SvcOutcome::Continue
        })
    }

    /// `ArbitrateAddress`: `r0` arbiter, `r1` address, `r2` type, `r3` value, `r4`/`r5` timeout.
    fn arbitrate_address(&mut self, cpu: &mut Cpu, mem: &mut AddressSpace) -> Result<SvcOutcome> {
        if !matches!(self.handles.get(cpu.regs[0]), Some(Object::AddressArbiter)) {
            set_result(cpu, ResultCode::INVALID_HANDLE);
            return Ok(SvcOutcome::Continue);
        }
        let (addr, kind, value) = (cpu.regs[1], cpu.regs[2], cpu.regs[3] as i32);
        if event_trace() {
            eprintln!(
                "[arb] addr={addr:#x} kind={kind} value={value} mem={:?} lr={:#x} tick={}",
                mem.read_u32(addr).ok().map(|v| v as i32),
                cpu.regs[14],
                self.ticks
            );
        }
        if kind == 0 {
            self.signal_arbiter(addr, value);
            set_result(cpu, ResultCode::SUCCESS);
            return Ok(SvcOutcome::Continue);
        }
        if !(1..=4).contains(&kind) {
            set_result(cpu, ResultCode::INVALID_ENUM_VALUE);
            return Ok(SvcOutcome::Continue);
        }
        let (decrement, timed) = (kind == 2 || kind == 4, kind >= 3);
        let current = mem.read_u32(addr)? as i32;
        if current >= value {
            // Not less than the value: do not wait. A timed arbitration still reports Timeout
            // (the wait result becomes Success only if a Signal later wakes the thread).
            set_result(
                cpu,
                if timed {
                    ResultCode::TIMEOUT
                } else {
                    ResultCode::SUCCESS
                },
            );
            return Ok(SvcOutcome::Continue);
        }
        if decrement {
            mem.write_u32(addr, (current - 1) as u32)?;
        }
        let timeout = if timed {
            i64_from(cpu.regs[4], cpu.regs[5])
        } else {
            -1
        };
        if timeout == 0 {
            set_result(cpu, ResultCode::TIMEOUT);
            return Ok(SvcOutcome::Continue);
        }
        let deadline =
            (timeout > 0).then(|| self.ticks.saturating_add(ns_to_ticks(timeout as u64)));
        self.block(Wait::Arbiter { addr, deadline });
        Ok(SvcOutcome::Blocked)
    }

    /// `CreateMemoryBlock(other permissions r0, address r1, size r2, own permissions r3)`, handle
    /// returned in `r1`.
    ///
    /// Software uses this to hand part of its own memory to a service. The block is recorded
    /// with no content of its own: the memory stays where it is in the process (`default_address`
    /// names it), and a service given the handle reads and writes it there. Blocks the kernel
    /// would allocate itself (address 0) are not supported.
    fn create_memory_block(&mut self, cpu: &mut Cpu, mem: &AddressSpace) {
        let (addr, size) = (cpu.regs[1], cpu.regs[2]);
        let mapped = |a: u32| mem.query(a).2.is_some();
        if addr == 0
            || size == 0
            || !addr.is_multiple_of(0x1000)
            || !size.is_multiple_of(0x1000)
            || u64::from(addr) + u64::from(size) > 1 << 32
            || !(0..size / 0x1000).all(|page| mapped(addr + page * 0x1000))
        {
            return set_result(cpu, ResultCode::INVALID_ADDRESS);
        }
        let h = self.handles.insert(Object::SharedMemory {
            data: Vec::new(),
            mappings: Vec::new(),
            default_address: addr,
        });
        set_result(cpu, ResultCode::SUCCESS);
        cpu.regs[1] = h;
    }

    /// `MapMemoryBlock(handle r0, address r1, own permissions r2, other permissions r3)`.
    ///
    /// Shared blocks can only be mapped into the shared-memory region. The content is copied into
    /// the process's pages; later changes go through [`Kernel::update_shared_memory`].
    fn map_memory_block(&mut self, cpu: &mut Cpu, mem: &mut AddressSpace) {
        let (handle, addr, perm) = (cpu.regs[0], cpu.regs[1], cpu.regs[2]);
        let (data, default_address) = match self.handles.get(handle) {
            Some(Object::SharedMemory {
                data,
                default_address,
                ..
            }) => (data.clone(), *default_address),
            _ => return set_result(cpu, ResultCode::INVALID_HANDLE),
        };
        let addr = if addr == 0 { default_address } else { addr };
        let size = (data.len() as u32).div_ceil(0x1000) * 0x1000;
        let end = u64::from(addr) + u64::from(size);
        if size == 0
            || !addr.is_multiple_of(0x1000)
            || addr < SHARED_BASE
            || end > u64::from(SHARED_END)
        {
            return set_result(cpu, ResultCode::INVALID_ADDRESS);
        }
        // Without an explicit permission (0 or "don't care") map read/write.
        let perm = if perm & 7 == 0 {
            Perm::RW
        } else {
            perm_from_bits(perm)
        };
        if mem.map_zeroed(addr, size, perm).is_err() || mem.kernel_write(addr, &data).is_err() {
            return set_result(cpu, ResultCode::INVALID_ADDRESS);
        }
        if let Some(Object::SharedMemory { mappings, .. }) = self.handles.get_mut(handle) {
            mappings.push(addr);
        }
        set_result(cpu, ResultCode::SUCCESS);
    }

    /// `UnmapMemoryBlock(handle r0, address r1)`.
    fn unmap_memory_block(&mut self, cpu: &mut Cpu, mem: &mut AddressSpace) {
        let (handle, addr) = (cpu.regs[0], cpu.regs[1]);
        let size = match self.handles.get(handle) {
            Some(Object::SharedMemory { data, mappings, .. }) if mappings.contains(&addr) => {
                (data.len() as u32).div_ceil(0x1000) * 0x1000
            }
            Some(Object::SharedMemory { .. }) => {
                return set_result(cpu, ResultCode::INVALID_ADDRESS);
            }
            _ => return set_result(cpu, ResultCode::INVALID_HANDLE),
        };
        let _ = mem.unmap(addr, size);
        if let Some(Object::SharedMemory { mappings, .. }) = self.handles.get_mut(handle) {
            mappings.retain(|&a| a != addr);
        }
        set_result(cpu, ResultCode::SUCCESS);
    }

    /// Writes `bytes` at `offset` of a shared memory block, in its stored content and in every
    /// place it is mapped. Returns `false` if `handle` is not a shared block or the range does not
    /// fit. Services use this to publish state (such as input) after the guest mapped the block.
    pub fn update_shared_memory(
        &mut self,
        handle: u32,
        offset: u32,
        bytes: &[u8],
        mem: &mut AddressSpace,
    ) -> Result<bool> {
        let Some(Object::SharedMemory { data, mappings, .. }) = self.handles.get_mut(handle) else {
            return Ok(false);
        };
        let end = offset as usize + bytes.len();
        if end > data.len() {
            return Ok(false);
        }
        data[offset as usize..end].copy_from_slice(bytes);
        for &base in mappings.iter() {
            mem.kernel_write(base + offset, bytes)?;
        }
        Ok(true)
    }

    /// `GetResourceLimitLimitValues` (`current == false`) and `GetResourceLimitCurrentValues`.
    ///
    /// The limits follow the application resource limit category as remembered from public
    /// documentation (**assumed, not verified**): commit = application memory, 0x20 threads,
    /// events and mutexes, 8 semaphores and timers, 0x10 shared memory blocks, 2 address arbiters.
    fn resource_limit_values(
        &mut self,
        current: bool,
        cpu: &mut Cpu,
        mem: &mut AddressSpace,
    ) -> Result<()> {
        let (values, handle, names, count) = (cpu.regs[0], cpu.regs[1], cpu.regs[2], cpu.regs[3]);
        if !matches!(self.handles.get(handle), Some(Object::ResourceLimit)) {
            set_result(cpu, ResultCode::INVALID_HANDLE);
            return Ok(());
        }
        for i in 0..count.min(16) {
            let kind = mem.read_u32(names.wrapping_add(i * 4))?;
            let live = self
                .threads
                .iter()
                .filter(|t| t.state != ThreadState::Exited)
                .count() as i64;
            let value: i64 = if current {
                match kind {
                    1 => i64::from(self.committed),
                    2 => live,
                    3 => self.handles.count(|o| matches!(o, Object::Event { .. })) as i64,
                    4 => self.handles.count(|o| matches!(o, Object::Mutex { .. })) as i64,
                    5 => self
                        .handles
                        .count(|o| matches!(o, Object::Semaphore { .. }))
                        as i64,
                    8 => self.handles.count(|o| matches!(o, Object::AddressArbiter)) as i64,
                    0 | 6 | 7 | 9 => 0,
                    _ => {
                        set_result(cpu, ResultCode::INVALID_ENUM_VALUE);
                        return Ok(());
                    }
                }
            } else {
                match kind {
                    0 => 0x18,
                    1 => i64::from(self.config.app_mem_alloc),
                    2..=4 => 0x20,
                    5 | 6 => 8,
                    7 => 0x10,
                    8 => 2,
                    9 => 0,
                    _ => {
                        set_result(cpu, ResultCode::INVALID_ENUM_VALUE);
                        return Ok(());
                    }
                }
            };
            let at = values.wrapping_add(i * 8);
            mem.write_u32(at, value as u32)?;
            mem.write_u32(at.wrapping_add(4), (value >> 32) as u32)?;
        }
        set_result(cpu, ResultCode::SUCCESS);
        Ok(())
    }

    fn control_memory(&mut self, cpu: &mut Cpu, mem: &mut AddressSpace) {
        let (op, addr0, size, perm) = (cpu.regs[0], cpu.regs[1], cpu.regs[3], cpu.regs[4]);
        let linear = op & 0x1_0000 != 0;
        let (lo, hi) = if linear {
            (LINEAR_BASE, LINEAR_END)
        } else {
            (HEAP_BASE, HEAP_END)
        };
        let aligned = size.is_multiple_of(0x1000) && addr0.is_multiple_of(0x1000);
        match op & 0xFF {
            3 if aligned && size > 0 => {
                let addr = if addr0 == 0 && linear {
                    self.linear_next
                } else {
                    addr0
                };
                let end = u64::from(addr) + u64::from(size);
                if addr < lo || end > u64::from(hi) {
                    return set_result(cpu, ResultCode::INVALID_ADDRESS);
                }
                if u64::from(self.committed) + u64::from(size)
                    > u64::from(self.config.app_mem_alloc)
                {
                    return set_result(cpu, ResultCode::OUT_OF_MEMORY);
                }
                if mem.map_zeroed(addr, size, perm_from_bits(perm)).is_err() {
                    return set_result(cpu, ResultCode::INVALID_ADDRESS);
                }
                self.committed += size;
                if linear {
                    self.linear_next = self.linear_next.max(end as u32);
                }
                set_result(cpu, ResultCode::SUCCESS);
                cpu.regs[1] = addr;
            }
            1 if aligned && size > 0 && addr0 >= lo => {
                if mem.unmap(addr0, size).is_err() {
                    return set_result(cpu, ResultCode::INVALID_ADDRESS);
                }
                self.committed = self.committed.saturating_sub(size);
                set_result(cpu, ResultCode::SUCCESS);
                cpu.regs[1] = addr0;
            }
            // MAP: make the memory at `addr1` appear at `addr0`. On hardware the source stays
            // allocated but loses its permissions while mirrored; since it cannot be accessed, the
            // pages are simply moved (so `QueryMemory` on the source reports it free, which is
            // **not** what hardware does). Software uses this to place thread stacks in the
            // 0x0E000000 region. UNMAP moves them back.
            4 | 5 if aligned && size > 0 && cpu.regs[2].is_multiple_of(0x1000) => {
                let (mirror, source) = (addr0, cpu.regs[2]);
                let in_mirror_region = mirror >= MIRROR_BASE
                    && u64::from(mirror) + u64::from(size) <= u64::from(MIRROR_END);
                let moved = if !in_mirror_region {
                    false
                } else if op & 0xFF == 4 {
                    mem.move_range(source, mirror, size, perm_from_bits(perm))
                        .is_ok()
                } else {
                    mem.move_range(mirror, source, size, Perm::RW).is_ok()
                };
                if !moved {
                    return set_result(cpu, ResultCode::INVALID_ADDRESS);
                }
                set_result(cpu, ResultCode::SUCCESS);
                cpu.regs[1] = addr0;
            }
            // PROTECT: change the permissions of a mapped range.
            6 if aligned && size > 0 => {
                // Software removes all access from memory it has just mirrored elsewhere. Those
                // pages were moved by MAP, so there is nothing left here to protect.
                let (start, free, mapped) = mem.query(addr0);
                let mirrored_away = mapped.is_none()
                    && perm & 7 == 0
                    && addr0 >= HEAP_BASE
                    && u64::from(addr0) + u64::from(size) <= u64::from(start) + free;
                if !mirrored_away && mem.protect(addr0, size, perm_from_bits(perm)).is_err() {
                    return set_result(cpu, ResultCode::INVALID_ADDRESS);
                }
                set_result(cpu, ResultCode::SUCCESS);
                cpu.regs[1] = addr0;
            }
            _ => set_result(cpu, ResultCode::INVALID_ADDRESS),
        }
    }

    fn query_memory(&mut self, cpu: &mut Cpu, mem: &AddressSpace) {
        let (base, size, perm) = mem.query(cpu.regs[2]);
        // Memory states are approximated: free = 0, executable = CODE (4), otherwise PRIVATE (5).
        let (perm_bits, state) = match perm {
            None => (0, 0),
            Some(p) => (
                u32::from(p.contains(Perm::R))
                    | u32::from(p.contains(Perm::W)) << 1
                    | u32::from(p.contains(Perm::X)) << 2,
                if p.contains(Perm::X) { 4 } else { 5 },
            ),
        };
        set_result(cpu, ResultCode::SUCCESS);
        cpu.regs[1] = base;
        cpu.regs[2] = size.min(u64::from(u32::MAX)) as u32;
        cpu.regs[3] = perm_bits;
        cpu.regs[4] = state;
        cpu.regs[5] = 0;
    }

    fn connect_to_port(&mut self, cpu: &mut Cpu, mem: &AddressSpace) -> Result<()> {
        let mut name = Vec::new();
        for i in 0..12 {
            let b = mem.read_u8(cpu.regs[1].wrapping_add(i))?;
            if b == 0 {
                break;
            }
            name.push(b);
        }
        let name = String::from_utf8_lossy(&name).into_owned();
        // `srv:` is built in; other ports (`err:f`) are served by a registered service of that
        // name, if there is one.
        if name == "srv:" || self.services.contains_key(&name) {
            let h = self.handles.insert(Object::Session { service: name });
            set_result(cpu, ResultCode::SUCCESS);
            cpu.regs[1] = h;
        } else {
            self.record(KernelEvent::UnsupportedService { name });
            set_result(cpu, ResultCode::SERVICE_NOT_FOUND);
        }
        Ok(())
    }

    fn send_sync_request(&mut self, cpu: &mut Cpu, mem: &mut AddressSpace) -> Result<()> {
        let Some(Object::Session { service }) = self.handles.get(cpu.regs[0]).cloned() else {
            set_result(cpu, ResultCode::INVALID_HANDLE);
            return Ok(());
        };
        let base = cpu.tls.wrapping_add(COMMAND_BUFFER_OFFSET);
        let mut words = [0u32; COMMAND_WORDS];
        for (i, w) in words.iter_mut().enumerate() {
            *w = mem.read_u32(base.wrapping_add(i as u32 * 4))?;
        }
        let response = match IpcRequest::parse(&words) {
            None => {
                IpcResponse::result((words[0] >> 16) as u16, ResultCode::INVALID_COMMAND_HEADER)
            }
            Some(req) if service == "srv:" => self.srv(&req),
            Some(req) => match self.services.remove(&service) {
                Some(mut svc) => {
                    let mut created = Vec::new();
                    let r = svc.dispatch(
                        &req,
                        &mut ServiceContext {
                            handles: &mut self.handles,
                            events: &mut self.events,
                            mem: &mut *mem,
                            tls: cpu.tls,
                            new_services: &mut created,
                            next_session: &mut self.next_session,
                        },
                    );
                    self.services.insert(service.clone(), svc);
                    self.services.extend(created);
                    r?
                }
                None => {
                    self.record(KernelEvent::UnsupportedService {
                        name: service.clone(),
                    });
                    IpcResponse::result(req.command_id, ResultCode::INVALID_COMMAND_HEADER)
                }
            },
        };
        // A reply whose result word is an error is worth a diagnostic line: services report
        // failures to software, which often swallows them.
        if let Some(&code) = response.words().get(1)
            && code != 0
            && code != ResultCode::SUCCESS.0
        {
            self.record(KernelEvent::ServiceLog {
                service: service.clone(),
                message: format!(
                    "reply to command {:#06x} is an error: {code:#010x}",
                    words[0] >> 16
                ),
            });
        }
        for (i, w) in response.words().iter().enumerate() {
            mem.write_u32(base.wrapping_add(i as u32 * 4), *w)?;
        }
        set_result(cpu, ResultCode::SUCCESS);
        Ok(())
    }

    /// The `srv:` service manager.
    fn srv(&mut self, req: &IpcRequest) -> IpcResponse {
        match req.command_id {
            // RegisterClient
            0x0001 => IpcResponse::result(0x0001, ResultCode::SUCCESS),
            // EnableNotification: returns a semaphore handle.
            0x0002 => {
                let h = self.handles.insert(Object::Semaphore { count: 0, max: 1 });
                IpcResponse::new(0x0002, &[ResultCode::SUCCESS.0], &[0, h])
            }
            // GetServiceHandle(name[8], name_len, flags)
            0x0005 if req.normal.len() == 4 => {
                let len = req.normal[2] as usize;
                if len > 8 {
                    return IpcResponse::result(0x0005, ResultCode::INVALID_ENUM_VALUE);
                }
                let mut bytes = [0u8; 8];
                bytes[..4].copy_from_slice(&req.normal[0].to_le_bytes());
                bytes[4..].copy_from_slice(&req.normal[1].to_le_bytes());
                let requested = String::from_utf8_lossy(&bytes[..len]).into_owned();
                let name = self
                    .aliases
                    .get(&requested)
                    .cloned()
                    .unwrap_or_else(|| requested.clone());
                if self.services.contains_key(&name) {
                    let h = self.handles.insert(Object::Session { service: name });
                    IpcResponse::new(0x0005, &[ResultCode::SUCCESS.0], &[0, h])
                } else {
                    self.record(KernelEvent::UnsupportedService { name: requested });
                    IpcResponse::result(0x0005, ResultCode::SERVICE_NOT_FOUND)
                }
            }
            // Subscribe / Unsubscribe (notifications are never delivered yet).
            0x0009 | 0x000A => IpcResponse::result(req.command_id, ResultCode::SUCCESS),
            _ => {
                self.record(KernelEvent::UnsupportedCommand {
                    service: "srv:".into(),
                    header: req.header,
                    params: req.normal.iter().chain(&req.translate).copied().collect(),
                });
                IpcResponse::result(req.command_id, ResultCode::INVALID_COMMAND_HEADER)
            }
        }
    }
}

/// Whether `KITSUNE_EVENT_TRACE` is set: prints event creation, signal and clear SVCs to stderr.
fn event_trace() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("KITSUNE_EVENT_TRACE").is_some())
}
