//! Threads and the scheduler.
//!
//! One emulated core. The highest-priority ready thread runs (priority 0 is the highest, 0x3F the
//! lowest); equal priorities round-robin when a thread blocks, yields or exhausts its quantum.
//! Time is virtual: one tick per executed instruction plus a fixed cost per SVC, with idle time
//! skipped to the next timeout. Nothing here models real cycle timing.

use crate::handles::{ObjId, Object, ResetType};
use crate::result::ResultCode;
use crate::{Kernel, KernelEvent};
use kitsune_arm::Cpu;
use kitsune_errors::{ErrorKind, KitsuneError, Result};
use kitsune_memory::{AddressSpace, Perm};

/// Lowest priority value (least urgent).
pub const MAX_PRIORITY: u8 = 0x3F;
/// Base address of thread-local storage; each thread owns a 0x200-byte slot.
pub const TLS_BASE: u32 = 0x1FF8_2000;
const TLS_SLOT_SIZE: u32 = 0x200;
const TLS_SLOTS_PER_PAGE: u32 = 8;
/// Conversion between nanoseconds and ticks (ARM11 clock).
const TICKS_PER_SECOND: u128 = 268_111_856;

/// Why a thread is not runnable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wait {
    /// Waiting on kernel objects (`WaitSynchronization`).
    Sync {
        /// Objects waited on.
        objects: Vec<ObjId>,
        /// Whether all of them are required (otherwise any).
        all: bool,
        /// Whether the index of the satisfied object is returned in `r1`.
        with_index: bool,
        /// Absolute tick at which the wait times out.
        deadline: Option<u64>,
    },
    /// Sleeping.
    Sleep {
        /// Tick at which the thread wakes.
        deadline: u64,
    },
    /// Waiting on an address through an arbiter.
    Arbiter {
        /// Address waited on.
        addr: u32,
        /// Absolute tick at which the wait times out.
        deadline: Option<u64>,
    },
}

/// Thread state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadState {
    /// Runnable.
    Ready,
    /// Blocked.
    Waiting(Wait),
    /// Finished.
    Exited,
}

/// A guest thread.
#[derive(Debug)]
pub struct Thread {
    /// Thread id.
    pub id: u32,
    /// Priority, 0 (highest) to 0x3F.
    pub priority: u8,
    /// Saved CPU context.
    pub cpu: Cpu,
    /// State.
    pub state: ThreadState,
    /// Thread-local storage address.
    pub tls: u32,
    pub(crate) last_ran: u64,
}

/// Why [`Kernel::run`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    /// Every thread finished or the process called `ExitProcess`.
    ProcessExit,
    /// A thread called `Break` with this reason.
    Break(u32),
    /// The instruction budget was used up.
    StepLimit,
    /// Virtual time reached [`Kernel::tick_limit`].
    TickLimit,
}

pub(crate) fn ns_to_ticks(ns: u64) -> u64 {
    u64::try_from(u128::from(ns) * TICKS_PER_SECOND / 1_000_000_000).unwrap_or(u64::MAX)
}

/// How a thread's recent turns went, to decide when looking for a repeating stretch is worth it.
#[derive(Debug, Default)]
pub(crate) struct Spin {
    /// Turns in a row that used everything they were given without a supervisor call.
    streak: u32,
    /// Turns to let pass before the next probe, and the wait after the next failed one.
    wait: u32,
    backoff: u32,
}

impl Spin {
    /// Whether to probe this turn: only threads that have been running flat out, and less and
    /// less often while probes keep failing.
    fn due(&mut self) -> bool {
        if self.streak < 2 {
            return false;
        }
        if self.wait > 0 {
            self.wait -= 1;
            return false;
        }
        true
    }

    fn probed(&mut self, found: bool) {
        self.backoff = if found {
            0
        } else {
            (self.backoff * 2).clamp(1, 64)
        };
        self.wait = self.backoff;
    }

    fn ran(&mut self, full: bool) {
        self.streak = if full { self.streak + 1 } else { 0 };
    }
}

/// Instructions a probe follows before giving up on finding a repetition.
const SPIN_PROBE: u64 = 8192;

/// Runs `chunk` instructions like [`Cpu::run_steps`], looking for a repetition first: if the CPU
/// returns to the exact state it started in, with every byte it wrote back to its old value, the
/// same instructions would repeat until something outside the thread changes, and nothing
/// outside changes within a chunk. Whole repetitions are then counted without being executed,
/// which leaves the CPU and memory exactly as executing them would. Also returns how many
/// instructions were counted that way, if a repetition was found.
/// [`Cpu::run_steps`], through translated code when there is a translator.
fn run_steps(
    cpu: &mut Cpu,
    mem: &mut AddressSpace,
    cache: &mut kitsune_arm::DecodeCache,
    jit: Option<&mut kitsune_jit::Jit>,
    limit: u64,
) -> (u64, Result<Option<u32>>) {
    match jit {
        Some(jit) => jit.run_steps(cpu, mem, cache, limit),
        None => cpu.run_steps(mem, cache, limit),
    }
}

fn run_probing(
    cpu: &mut Cpu,
    mem: &mut AddressSpace,
    cache: &mut kitsune_arm::DecodeCache,
    jit: Option<&mut kitsune_jit::Jit>,
    chunk: u64,
) -> (u64, Result<Option<u32>>, Option<u64>) {
    use kitsune_memory::Memory;
    let anchor = cpu.clone();
    let epoch = mem.code_epoch();
    mem.begin_journal();
    let budget = chunk.min(SPIN_PROBE);
    let mut done = 0;
    let mut skipped = None;
    while done < budget {
        let (n, outcome) = cpu.run_until_pc(mem, cache, budget - done, anchor.regs[15]);
        done += n;
        if !matches!(outcome, Ok(None)) {
            mem.end_journal();
            return (done, outcome, None);
        }
        if *cpu == anchor && mem.code_epoch() == epoch && mem.journal_restored() {
            let repeats = (chunk - done) / done * done;
            done += repeats;
            skipped = Some(repeats);
            break;
        }
    }
    mem.end_journal();
    if done < chunk {
        let (n, outcome) = run_steps(cpu, mem, cache, jit, chunk - done);
        return (done + n, outcome, skipped);
    }
    (done, Ok(None), skipped)
}

impl Kernel {
    fn allocate_tls(&mut self, mem: &mut AddressSpace) -> Result<u32> {
        let slot = self.tls_slots;
        self.tls_slots += 1;
        let addr = TLS_BASE + slot * TLS_SLOT_SIZE;
        let page = TLS_BASE + (slot / TLS_SLOTS_PER_PAGE) * 0x1000;
        if mem.query(page).2.is_none() {
            mem.map_zeroed(page, 0x1000, Perm::RW)?;
        }
        Ok(addr)
    }

    fn spawn(
        &mut self,
        mem: &mut AddressSpace,
        priority: u8,
        entry: u32,
        arg: u32,
        stack_top: u32,
    ) -> Result<u32> {
        let tls = self.allocate_tls(mem)?;
        let mut cpu = Cpu::new(entry & !1);
        cpu.thumb = entry & 1 == 1;
        cpu.regs[0] = arg;
        cpu.regs[13] = stack_top & !7;
        cpu.tls = tls;
        let id = self.next_thread_id;
        self.next_thread_id += 1;
        let stamp = self.next_stamp();
        self.threads.push(Thread {
            id,
            priority,
            cpu,
            state: ThreadState::Ready,
            tls,
            last_ran: stamp,
        });
        Ok(id)
    }

    /// Creates the main thread and makes it current.
    pub fn create_main_thread(
        &mut self,
        mem: &mut AddressSpace,
        entry: u32,
        stack_top: u32,
        priority: u8,
    ) -> Result<u32> {
        let id = self.spawn(mem, priority.min(MAX_PRIORITY), entry, 0, stack_top)?;
        self.current = self.threads.len() - 1;
        Ok(id)
    }

    /// Creates a thread (used by `CreateThread`).
    pub(crate) fn create_thread(
        &mut self,
        mem: &mut AddressSpace,
        priority: u8,
        entry: u32,
        arg: u32,
        stack_top: u32,
    ) -> Result<u32> {
        self.spawn(mem, priority, entry, arg, stack_top)
    }

    pub(crate) fn next_stamp(&mut self) -> u64 {
        self.stamp += 1;
        self.stamp
    }

    /// Index of the thread whose SVC is being handled.
    pub(crate) fn cur(&self) -> usize {
        self.current
    }

    pub(crate) fn thread_index(&self, id: u32) -> Option<usize> {
        self.threads.iter().position(|t| t.id == id)
    }

    pub(crate) fn block(&mut self, wait: Wait) {
        let i = self.cur();
        self.threads[i].state = ThreadState::Waiting(wait);
    }

    pub(crate) fn exit_current_thread(&mut self) {
        let i = self.cur();
        let id = self.threads[i].id;
        self.threads[i].state = ThreadState::Exited;
        // Mutexes held by an exiting thread are released.
        for o in self.handles.objects_mut() {
            if let Object::Mutex { owner, count } = o
                && *owner == Some(id)
            {
                *owner = None;
                *count = 0;
            }
        }
    }

    fn can_acquire(&self, obj: ObjId, tid: u32) -> Option<bool> {
        Some(match self.handles.object(obj)? {
            Object::Event { signaled, .. } => *signaled,
            Object::Semaphore { count, .. } => *count > 0,
            Object::Mutex { owner, .. } => owner.is_none() || *owner == Some(tid),
            Object::Thread { id } => self
                .thread_index(*id)
                .is_none_or(|i| self.threads[i].state == ThreadState::Exited),
            _ => return None,
        })
    }

    fn acquire(&mut self, obj: ObjId, tid: u32) {
        match self.handles.object_mut(obj) {
            Some(Object::Event { signaled, reset }) if *reset == ResetType::OneShot => {
                *signaled = false
            }
            Some(Object::Semaphore { count, .. }) => *count -= 1,
            Some(Object::Mutex { owner, count }) => {
                *owner = Some(tid);
                *count += 1;
            }
            _ => {}
        }
    }

    /// Tries to satisfy a wait without blocking. Returns the index of the satisfied object.
    fn try_satisfy(&mut self, objects: &[ObjId], all: bool, tid: u32) -> Option<usize> {
        if all {
            if objects
                .iter()
                .all(|&o| self.can_acquire(o, tid) == Some(true))
            {
                for &o in objects {
                    self.acquire(o, tid);
                }
                return Some(0);
            }
            return None;
        }
        let i = objects
            .iter()
            .position(|&o| self.can_acquire(o, tid) == Some(true))?;
        self.acquire(objects[i], tid);
        Some(i)
    }

    /// Implements `WaitSynchronization1/N`. On return the thread is either satisfied (`r0` set),
    /// timed out, or blocked. Returns `true` when the thread blocked.
    pub(crate) fn wait_sync(
        &mut self,
        cpu: &mut Cpu,
        objects: Vec<ObjId>,
        all: bool,
        timeout_ns: i64,
        with_index: bool,
    ) -> Result<bool> {
        let tid = self.threads[self.cur()].id;
        for &o in &objects {
            if self.can_acquire(o, tid).is_none() {
                return Err(KitsuneError::new(
                    ErrorKind::UnsupportedService,
                    "waiting on this kernel object type is not implemented",
                )
                .with_context("pc", format!("{:#010x}", cpu.regs[15].wrapping_sub(4))));
            }
        }
        if let Some(i) = self.try_satisfy(&objects, all, tid) {
            cpu.regs[0] = ResultCode::SUCCESS.0;
            if with_index {
                cpu.regs[1] = i as u32;
            }
            return Ok(false);
        }
        if timeout_ns == 0 {
            cpu.regs[0] = ResultCode::TIMEOUT.0;
            return Ok(false);
        }
        let deadline =
            (timeout_ns > 0).then(|| self.ticks.saturating_add(ns_to_ticks(timeout_ns as u64)));
        self.block(Wait::Sync {
            objects,
            all,
            with_index,
            deadline,
        });
        Ok(true)
    }

    fn wake(&mut self, index: usize, result: ResultCode, extra_r1: Option<u32>) {
        let t = &mut self.threads[index];
        t.state = ThreadState::Ready;
        t.cpu.regs[0] = result.0;
        if let Some(v) = extra_r1 {
            t.cpu.regs[1] = v;
        }
    }

    fn wait_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.threads.len()).collect();
        order.sort_by_key(|&i| (self.threads[i].priority, self.threads[i].last_ran));
        order
    }

    /// Wakes up to `count` threads (all when negative) waiting on `addr`.
    pub(crate) fn signal_arbiter(&mut self, addr: u32, count: i32) {
        let mut left = if count < 0 {
            usize::MAX
        } else {
            count as usize
        };
        for i in self.wait_order() {
            if left == 0 {
                break;
            }
            if matches!(self.threads[i].state, ThreadState::Waiting(Wait::Arbiter { addr: a, .. }) if a == addr)
            {
                self.wake(i, ResultCode::SUCCESS, None);
                left -= 1;
            }
        }
    }

    /// Applies expired timeouts and wakes threads whose wait conditions now hold.
    pub fn update_waiters(&mut self) {
        let now = self.ticks;
        for i in 0..self.threads.len() {
            let expired = match &self.threads[i].state {
                ThreadState::Waiting(
                    Wait::Sync {
                        deadline: Some(d), ..
                    }
                    | Wait::Arbiter {
                        deadline: Some(d), ..
                    },
                ) if *d <= now => Some(ResultCode::TIMEOUT),
                ThreadState::Waiting(Wait::Sleep { deadline }) if *deadline <= now => {
                    Some(ResultCode::SUCCESS)
                }
                _ => None,
            };
            if let Some(code) = expired {
                self.wake(i, code, None);
            }
        }
        loop {
            let mut progressed = false;
            // Only threads waiting on objects can be woken here, in the same order
            // `wait_order` gives them (ties go to the lower index, as its stable sort does).
            let mut order: Vec<usize> = (0..self.threads.len())
                .filter(|&i| {
                    matches!(
                        self.threads[i].state,
                        ThreadState::Waiting(Wait::Sync { .. })
                    )
                })
                .collect();
            if order.is_empty() {
                break;
            }
            order
                .sort_unstable_by_key(|&i| (self.threads[i].priority, self.threads[i].last_ran, i));
            for i in order {
                let ThreadState::Waiting(Wait::Sync {
                    objects,
                    all,
                    with_index,
                    ..
                }) = self.threads[i].state.clone()
                else {
                    continue;
                };
                let tid = self.threads[i].id;
                if let Some(idx) = self.try_satisfy(&objects, all, tid) {
                    self.wake(i, ResultCode::SUCCESS, with_index.then_some(idx as u32));
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }
        // Pulse events release the waiters present at signal time and then clear.
        for o in self.handles.objects_mut() {
            if let Object::Event {
                signaled,
                reset: ResetType::Pulse,
            } = o
            {
                *signaled = false;
            }
        }
    }

    /// Lets every service finish work it left running on other threads (see
    /// [`HleService::idle`](crate::HleService::idle)). For a host that is about to wait.
    pub fn idle(&mut self) {
        for service in self.services.values_mut() {
            service.idle();
        }
    }

    /// Tells every service whether the host is running behind the console's pace (see
    /// [`HleService::hurry`](crate::HleService::hurry)).
    pub fn hurry(&mut self, behind: bool) {
        for service in self.services.values_mut() {
            service.hurry(behind);
        }
    }

    /// The earliest tick at which a service wants to be polled.
    fn service_wakeup(&self) -> Option<u64> {
        self.services.values().filter_map(|s| s.next_poll()).min()
    }

    /// Polls every service whose time has come.
    fn poll_services(&mut self, mem: &mut AddressSpace) -> Result<()> {
        let now = self.ticks;
        let mut due: Vec<String> = self
            .services
            .iter()
            .filter(|(_, s)| s.next_poll().is_some_and(|t| t <= now))
            .map(|(name, _)| name.clone())
            .collect();
        // Poll in name order so a run does not depend on the hash map's iteration order.
        due.sort();
        let tls = self.threads.get(self.current).map_or(0, |t| t.tls);
        for name in due {
            let Some(mut service) = self.services.remove(&name) else {
                continue;
            };
            let mut created = Vec::new();
            let result = service.poll(
                now,
                &mut crate::ServiceContext {
                    handles: &mut self.handles,
                    events: &mut self.events,
                    mem: &mut *mem,
                    tls,
                    new_services: &mut created,
                    next_session: &mut self.next_session,
                },
            );
            self.services.insert(name, service);
            self.services.extend(created);
            result?;
        }
        Ok(())
    }

    fn next_deadline(&self) -> Option<u64> {
        self.threads
            .iter()
            .filter_map(|t| match &t.state {
                ThreadState::Waiting(
                    Wait::Sync { deadline, .. } | Wait::Arbiter { deadline, .. },
                ) => *deadline,
                ThreadState::Waiting(Wait::Sleep { deadline }) => Some(*deadline),
                _ => None,
            })
            .min()
    }

    fn pick(&self) -> Option<usize> {
        (0..self.threads.len())
            .filter(|&i| self.threads[i].state == ThreadState::Ready)
            .min_by_key(|&i| (self.threads[i].priority, self.threads[i].last_ran))
    }

    fn deadlock_error(&self) -> KitsuneError {
        let mut e = KitsuneError::new(
            ErrorKind::RuntimeCrash,
            "deadlock: every thread is blocked and none has a timeout",
        );
        for t in &self.threads {
            if let ThreadState::Waiting(w) = &t.state {
                e = e.with_context(format!("thread {}", t.id), format!("{w:?}"));
            }
        }
        e
    }

    /// Runs the process: schedules threads and handles SVCs until the process exits, breaks,
    /// faults, deadlocks or `max_steps` instructions have executed.
    pub fn run(&mut self, mem: &mut AddressSpace, max_steps: u64) -> Result<RunOutcome> {
        let mut steps = 0u64;
        loop {
            if self.tick_limit.is_some_and(|limit| self.ticks >= limit) {
                return Ok(RunOutcome::TickLimit);
            }
            self.poll_services(mem)?;
            self.update_waiters();
            let Some(t) = self.pick() else {
                if self.threads.iter().all(|t| t.state == ThreadState::Exited) {
                    return Ok(RunOutcome::ProcessExit);
                }
                // Idle: jump to the next timeout or service event, whichever comes first.
                match [self.next_deadline(), self.service_wakeup()]
                    .into_iter()
                    .flatten()
                    .min()
                {
                    Some(d) => {
                        self.ticks = self.ticks.max(d);
                        continue;
                    }
                    None => return Err(self.deadlock_error()),
                }
            };
            if t != self.current {
                self.record(KernelEvent::ThreadSwitch {
                    from: self.threads.get(self.current).map_or(0, |x| x.id),
                    to: self.threads[t].id,
                });
            }
            self.current = t;
            let mut cpu = std::mem::take(&mut self.threads[t].cpu);
            let mut dcache = self.decode_cache.take().unwrap_or_default();
            let mut quantum = self.quantum;
            let result: Result<Option<RunOutcome>> = loop {
                if steps >= max_steps {
                    break Ok(Some(RunOutcome::StepLimit));
                }
                // The interpreter records traced PCs itself, and watch hits carry the CPU state of
                // the access, so neither needs to change the execution granularity.
                dcache.trace_pcs = if self.ticks >= self.trace_pc_from_tick {
                    self.trace_pcs.clone()
                } else {
                    Vec::new()
                };
                let chunk = quantum.min(max_steps - steps);
                let id = self.threads[t].id;
                let probe = self.skip_spins
                    && dcache.trace_pcs.is_empty()
                    && dcache.coverage.is_none()
                    && !mem.is_watching()
                    && self.spins.entry(id).or_default().due();
                let (done, outcome) = if probe {
                    let (done, outcome, skipped) =
                        run_probing(&mut cpu, mem, &mut dcache, self.jit.as_mut(), chunk);
                    self.spins.entry(id).or_default().probed(skipped.is_some());
                    self.skipped += skipped.unwrap_or(0);
                    (done, outcome)
                } else {
                    run_steps(&mut cpu, mem, &mut dcache, self.jit.as_mut(), chunk)
                };
                let full = done == chunk && matches!(outcome, Ok(None));
                self.spins.entry(id).or_default().ran(full);
                steps += done;
                self.ticks += done;
                quantum = quantum.saturating_sub(done);
                if !dcache.trace_hits.is_empty() {
                    let thread = self.threads[t].id;
                    for hit in dcache.trace_hits.drain(..) {
                        self.record(KernelEvent::TracePc {
                            thread,
                            pc: hit.pc,
                            regs: hit.regs,
                            stack: hit.stack,
                        });
                    }
                }
                if mem.has_watch_hits() {
                    let thread = self.threads[t].id;
                    for hit in mem.take_watch_hits() {
                        let stack = (0..160u32)
                            .map(|i| {
                                kitsune_memory::Memory::read_u32(mem, hit.sp.wrapping_add(i * 4))
                                    .unwrap_or(0)
                            })
                            .collect();
                        self.record(KernelEvent::Watch {
                            tick: self.ticks,
                            thread,
                            pc: hit.pc,
                            lr: hit.lr,
                            stack,
                            watched: hit.watched,
                            address: hit.address,
                            bytes: hit.bytes,
                        });
                    }
                }
                match outcome {
                    Ok(Some(n)) => {
                        break match self.svc(n, &mut cpu, mem) {
                            Ok(crate::SvcOutcome::Exit) => Ok(Some(RunOutcome::ProcessExit)),
                            Ok(crate::SvcOutcome::Break(r)) => Ok(Some(RunOutcome::Break(r))),
                            Ok(_) => Ok(None),
                            Err(e) => Err(e),
                        };
                    }
                    Ok(None) => {
                        if quantum == 0 {
                            break Ok(None);
                        }
                    }
                    Err(e) => break Err(e),
                }
            };
            // A context switch ends any LDREX reservation, as the local monitor does on hardware;
            // otherwise a STREX in this thread could succeed after another thread wrote the word.
            cpu.exclusive = None;
            self.decode_cache = Some(dcache);
            self.threads[t].cpu = cpu;
            self.threads[t].last_ran = self.next_stamp();
            match result {
                Ok(Some(outcome)) => return Ok(outcome),
                Ok(None) => {}
                Err(e) => return Err(e.with_context("thread", self.threads[t].id.to_string())),
            }
        }
    }
}
