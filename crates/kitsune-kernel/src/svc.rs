//! Supervisor call dispatch.

use crate::handles::{CURRENT_PROCESS, CURRENT_THREAD, Object, ResetType};
use crate::ipc::{COMMAND_BUFFER_OFFSET, COMMAND_WORDS, IpcRequest, IpcResponse, ServiceContext};
use crate::result::ResultCode;
use crate::{HEAP_BASE, HEAP_END, Kernel, KernelEvent, LINEAR_BASE, LINEAR_END, SvcOutcome};
use kitsune_arm::Cpu;
use kitsune_errors::{ErrorKind, KitsuneError, Result};
use kitsune_memory::{AddressSpace, Memory, Perm};

/// System tick frequency (ARM11 clock), used to convert sleeps into ticks.
const TICKS_PER_SECOND: u128 = 268_111_856;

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

fn deadlock(what: &str, cpu: &Cpu) -> KitsuneError {
    KitsuneError::new(
        ErrorKind::RuntimeCrash,
        format!("deadlock: {what} would block the only thread forever"),
    )
    .with_context("pc", format!("{:#010x}", cpu.regs[15].wrapping_sub(4)))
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

impl Kernel {
    /// Handles `SVC number`. On success the result code is in `r0` and outputs in `r1...`.
    ///
    /// Unimplemented SVCs return `UnsupportedService` (the caller should stop and report), and
    /// calls that would block the only thread forever return `RuntimeCrash`.
    pub fn svc(
        &mut self,
        number: u32,
        cpu: &mut Cpu,
        mem: &mut AddressSpace,
    ) -> Result<SvcOutcome> {
        self.ticks += 1_000; // placeholder clock: monotonic, not tied to executed cycles
        if self.trace_svcs {
            let args = [cpu.regs[0], cpu.regs[1], cpu.regs[2], cpu.regs[3]];
            self.record(KernelEvent::Svc { number, args });
        }
        match number {
            0x01 => self.control_memory(cpu, mem),
            0x02 => self.query_memory(cpu, mem),
            0x03 => return Ok(SvcOutcome::Exit),
            0x0A => {
                let ns = u128::from(cpu.regs[0]) | (u128::from(cpu.regs[1]) << 32);
                self.ticks +=
                    u64::try_from(ns * TICKS_PER_SECOND / 1_000_000_000).unwrap_or(u64::MAX);
                set_result(cpu, ResultCode::SUCCESS);
            }
            0x13 => {
                let h = self.handles.insert(Object::Mutex {
                    locked: cpu.regs[1] != 0,
                });
                set_result(cpu, ResultCode::SUCCESS);
                cpu.regs[1] = h;
            }
            0x14 => match self.handles.get_mut(cpu.regs[0]) {
                Some(Object::Mutex { locked }) => {
                    *locked = false;
                    set_result(cpu, ResultCode::SUCCESS);
                }
                _ => set_result(cpu, ResultCode::INVALID_HANDLE),
            },
            0x15 => {
                let (count, max) = (cpu.regs[1] as i32, cpu.regs[2] as i32);
                let h = self.handles.insert(Object::Semaphore { count, max });
                set_result(cpu, ResultCode::SUCCESS);
                cpu.regs[1] = h;
            }
            0x16 => {
                let amount = cpu.regs[2] as i32;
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
                        set_result(cpu, ResultCode::SUCCESS);
                        cpu.regs[1] = h;
                    }
                    None => set_result(cpu, ResultCode::INVALID_ENUM_VALUE),
                }
            }
            0x18 | 0x19 => match self.handles.get_mut(cpu.regs[0]) {
                Some(Object::Event { signaled, reset }) => {
                    *signaled = number == 0x18 && *reset != ResetType::Pulse;
                    set_result(cpu, ResultCode::SUCCESS);
                }
                _ => set_result(cpu, ResultCode::INVALID_HANDLE),
            },
            0x21 => {
                let h = self.handles.insert(Object::AddressArbiter);
                set_result(cpu, ResultCode::SUCCESS);
                cpu.regs[1] = h;
            }
            0x22 => self.arbitrate_address(cpu, mem)?,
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
            0x24 => self.wait_synchronization(cpu)?,
            0x28 => {
                cpu.regs[0] = self.ticks as u32;
                cpu.regs[1] = (self.ticks >> 32) as u32;
            }
            0x2D => self.connect_to_port(cpu, mem)?,
            0x32 => self.send_sync_request(cpu, mem)?,
            0x35 | 0x37 => {
                let (expected, value) = if number == 0x35 {
                    (CURRENT_PROCESS, self.config.process_id)
                } else {
                    (CURRENT_THREAD, 1)
                };
                if cpu.regs[1] == expected {
                    set_result(cpu, ResultCode::SUCCESS);
                    cpu.regs[1] = value;
                } else {
                    set_result(cpu, ResultCode::INVALID_HANDLE);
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
            let value: i64 = if current {
                match kind {
                    1 => i64::from(self.committed),
                    2 => 1,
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

    fn arbitrate_address(&mut self, cpu: &mut Cpu, mem: &mut AddressSpace) -> Result<()> {
        if !matches!(self.handles.get(cpu.regs[0]), Some(Object::AddressArbiter)) {
            set_result(cpu, ResultCode::INVALID_HANDLE);
            return Ok(());
        }
        let (addr, kind, value) = (cpu.regs[1], cpu.regs[2], cpu.regs[3] as i32);
        let current = mem.read_u32(addr)? as i32;
        let (waits, decrement, timed) = match kind {
            0 => {
                set_result(cpu, ResultCode::SUCCESS);
                return Ok(());
            }
            1 => (current < value, false, false),
            2 => (current < value, true, false),
            3 => (current < value, false, true),
            4 => (current < value, true, true),
            _ => {
                set_result(cpu, ResultCode::INVALID_ENUM_VALUE);
                return Ok(());
            }
        };
        if waits {
            if decrement {
                mem.write_u32(addr, (current - 1) as u32)?;
            }
            if !timed {
                return Err(deadlock("ArbitrateAddress", cpu));
            }
            set_result(cpu, ResultCode::TIMEOUT);
        } else {
            set_result(cpu, ResultCode::SUCCESS);
        }
        Ok(())
    }

    fn wait_synchronization(&mut self, cpu: &mut Cpu) -> Result<()> {
        let timeout = i64::from(cpu.regs[2]) | (i64::from(cpu.regs[3]) << 32);
        let acquired = match self.handles.get_mut(cpu.regs[0]) {
            Some(Object::Event { signaled, reset }) => {
                let was = *signaled;
                if was && *reset == ResetType::OneShot {
                    *signaled = false;
                }
                was
            }
            Some(Object::Semaphore { count, .. }) if *count > 0 => {
                *count -= 1;
                true
            }
            Some(Object::Mutex { locked }) if !*locked => {
                *locked = true;
                true
            }
            Some(Object::Semaphore { .. } | Object::Mutex { .. }) => false,
            Some(_) => return Err(unsupported_svc(0x24, cpu)),
            None => {
                set_result(cpu, ResultCode::INVALID_HANDLE);
                return Ok(());
            }
        };
        if acquired {
            set_result(cpu, ResultCode::SUCCESS);
        } else if timeout < 0 {
            return Err(deadlock(
                "WaitSynchronization with an infinite timeout",
                cpu,
            ));
        } else {
            self.ticks +=
                u64::try_from(timeout as u128 * TICKS_PER_SECOND / 1_000_000_000).unwrap_or(0);
            set_result(cpu, ResultCode::TIMEOUT);
        }
        Ok(())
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
        if name == "srv:" {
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
                    let r = svc.dispatch(
                        &req,
                        &mut ServiceContext {
                            handles: &mut self.handles,
                        },
                    );
                    self.services.insert(service.clone(), svc);
                    r?
                }
                None => {
                    self.record(KernelEvent::UnsupportedService { name: service });
                    IpcResponse::result(req.command_id, ResultCode::INVALID_COMMAND_HEADER)
                }
            },
        };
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
                let name = String::from_utf8_lossy(&bytes[..len]).into_owned();
                if self.services.contains_key(&name) {
                    let h = self.handles.insert(Object::Session { service: name });
                    IpcResponse::new(0x0005, &[ResultCode::SUCCESS.0], &[0, h])
                } else {
                    self.record(KernelEvent::UnsupportedService { name });
                    IpcResponse::result(0x0005, ResultCode::SERVICE_NOT_FOUND)
                }
            }
            // Subscribe / Unsubscribe (notifications are never delivered yet).
            0x0009 | 0x000A => IpcResponse::result(req.command_id, ResultCode::SUCCESS),
            _ => {
                self.record(KernelEvent::UnsupportedCommand {
                    service: "srv:".into(),
                    header: req.header,
                });
                IpcResponse::result(req.command_id, ResultCode::INVALID_COMMAND_HEADER)
            }
        }
    }
}
