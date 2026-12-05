use super::*;
use kitsune_arm::Cpu;
use kitsune_memory::Memory;

const TLS: u32 = 0x1FF8_2000;

fn setup() -> (Kernel, Cpu, AddressSpace) {
    let mut mem = AddressSpace::new();
    let mut kernel = Kernel::new(KernelConfig::old3ds(0).unwrap());
    kernel.install(&mut mem).unwrap();
    mem.map_zeroed(0x0010_0000, 0x1000, Perm::RW).unwrap();
    kernel
        .create_main_thread(&mut mem, 0x0010_0000, 0x0010_1000, 0x30)
        .unwrap();
    let mut cpu = Cpu::new(0x0010_0000);
    cpu.tls = TLS;
    (kernel, cpu, mem)
}

fn call(
    k: &mut Kernel,
    cpu: &mut Cpu,
    mem: &mut AddressSpace,
    n: u32,
    regs: &[u32],
) -> Result<SvcOutcome> {
    for (i, r) in regs.iter().enumerate() {
        cpu.regs[i] = *r;
    }
    k.svc(n, cpu, mem)
}

fn ipc(
    k: &mut Kernel,
    cpu: &mut Cpu,
    mem: &mut AddressSpace,
    session: u32,
    words: &[u32],
) -> Vec<u32> {
    for (i, w) in words.iter().enumerate() {
        mem.write_u32(TLS + COMMAND_BUFFER_OFFSET + i as u32 * 4, *w)
            .unwrap();
    }
    call(k, cpu, mem, 0x32, &[session]).unwrap();
    assert_eq!(cpu.regs[0], 0, "SendSyncRequest itself succeeds");
    (0..8)
        .map(|i| mem.read_u32(TLS + COMMAND_BUFFER_OFFSET + i * 4).unwrap())
        .collect()
}

#[test]
fn config_page_publishes_memory_layout_and_is_read_only() {
    let (_, _, mut mem) = setup();
    assert_eq!(mem.read_u32(CONFIG_PAGE + 0x40).unwrap(), 0x0400_0000);
    assert_eq!(mem.read_u32(CONFIG_PAGE + 0x30).unwrap(), 0);
    assert_eq!(
        mem.read_u8(CONFIG_PAGE + 2).unwrap(),
        2,
        "kernel major version"
    );
    assert!(mem.write_u32(CONFIG_PAGE + 0x40, 1).is_err());
    assert!(
        KernelConfig::old3ds(2).is_err(),
        "other system modes are not implemented"
    );
}

#[test]
fn control_memory_commits_queries_and_frees() {
    let (mut k, mut cpu, mut mem) = setup();
    call(
        &mut k,
        &mut cpu,
        &mut mem,
        0x01,
        &[3, HEAP_BASE, 0, 0x4000, 3],
    )
    .unwrap();
    assert_eq!((cpu.regs[0], cpu.regs[1]), (0, HEAP_BASE));
    mem.write_u32(HEAP_BASE + 0x3ffc, 0xAB).unwrap();

    call(
        &mut k,
        &mut cpu,
        &mut mem,
        0x02,
        &[0, 0, HEAP_BASE + 0x1000],
    )
    .unwrap();
    assert_eq!(
        (cpu.regs[1], cpu.regs[2], cpu.regs[3], cpu.regs[4]),
        (HEAP_BASE, 0x4000, 3, 5)
    );

    call(
        &mut k,
        &mut cpu,
        &mut mem,
        0x01,
        &[1, HEAP_BASE, 0, 0x4000, 0],
    )
    .unwrap();
    assert_eq!(cpu.regs[0], 0);
    assert!(mem.read_u8(HEAP_BASE).is_err(), "freed memory is unmapped");
    call(&mut k, &mut cpu, &mut mem, 0x02, &[0, 0, HEAP_BASE]).unwrap();
    assert_eq!((cpu.regs[3], cpu.regs[4]), (0, 0), "free region");
}

#[test]
fn control_memory_rejects_bad_requests_and_enforces_the_limit() {
    let (mut k, mut cpu, mut mem) = setup();
    for regs in [
        [3, HEAP_BASE + 1, 0, 0x1000, 3],
        [3, HEAP_BASE, 0, 0x123, 3],
        [3, 0x0010_0000, 0, 0x1000, 3],
        [3, HEAP_END, 0, 0x1000, 3],
    ] {
        call(&mut k, &mut cpu, &mut mem, 0x01, &regs).unwrap();
        assert_eq!(cpu.regs[0], ResultCode::INVALID_ADDRESS.0, "{regs:x?}");
    }
    // Committing more than the application memory allowance fails.
    call(
        &mut k,
        &mut cpu,
        &mut mem,
        0x01,
        &[3, HEAP_BASE, 0, 0x0400_0000, 3],
    )
    .unwrap();
    assert_eq!(cpu.regs[0], 0);
    call(
        &mut k,
        &mut cpu,
        &mut mem,
        0x01,
        &[0x1_0003, LINEAR_BASE, 0, 0x1000, 3],
    )
    .unwrap();
    assert_eq!(cpu.regs[0], ResultCode::OUT_OF_MEMORY.0);
}

#[test]
fn linear_allocation_picks_consecutive_addresses() {
    let (mut k, mut cpu, mut mem) = setup();
    call(
        &mut k,
        &mut cpu,
        &mut mem,
        0x01,
        &[0x1_0003, 0, 0, 0x2000, 3],
    )
    .unwrap();
    assert_eq!(cpu.regs[1], LINEAR_BASE);
    call(
        &mut k,
        &mut cpu,
        &mut mem,
        0x01,
        &[0x1_0003, 0, 0, 0x1000, 3],
    )
    .unwrap();
    assert_eq!(cpu.regs[1], LINEAR_BASE + 0x2000);
}

#[test]
fn handles_events_mutexes_and_semaphores() {
    let (mut k, mut cpu, mut mem) = setup();
    call(&mut k, &mut cpu, &mut mem, 0x17, &[0, 0]).unwrap();
    let ev = cpu.regs[1];
    // Unsignalled with a finite timeout: times out. Signal, then the wait succeeds and clears it.
    call(&mut k, &mut cpu, &mut mem, 0x24, &[ev, 0, 0, 0]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::TIMEOUT.0);
    call(&mut k, &mut cpu, &mut mem, 0x18, &[ev]).unwrap();
    call(&mut k, &mut cpu, &mut mem, 0x24, &[ev, 0, 0, 0]).unwrap();
    assert_eq!(cpu.regs[0], 0);
    call(&mut k, &mut cpu, &mut mem, 0x24, &[ev, 0, 0, 0]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::TIMEOUT.0, "one-shot events clear");
    // An infinite wait on an unsignalled event can never finish with one thread.
    assert_eq!(
        call(
            &mut k,
            &mut cpu,
            &mut mem,
            0x24,
            &[ev, 0, u32::MAX, u32::MAX]
        )
        .unwrap(),
        SvcOutcome::Blocked,
        "an infinite wait on an unsignalled event blocks the thread"
    );

    call(&mut k, &mut cpu, &mut mem, 0x15, &[0, 1, 3]).unwrap();
    let sem = cpu.regs[1];
    call(&mut k, &mut cpu, &mut mem, 0x16, &[0, sem, 2]).unwrap();
    assert_eq!(
        (cpu.regs[0], cpu.regs[1]),
        (0, 1),
        "previous count is returned"
    );
    call(&mut k, &mut cpu, &mut mem, 0x16, &[0, sem, 1]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::OUT_OF_RANGE.0, "past the maximum");

    call(&mut k, &mut cpu, &mut mem, 0x13, &[0, 0]).unwrap();
    let mutex = cpu.regs[1];
    call(&mut k, &mut cpu, &mut mem, 0x24, &[mutex, 0, 0, 0]).unwrap();
    assert_eq!(cpu.regs[0], 0, "acquired");
    call(&mut k, &mut cpu, &mut mem, 0x14, &[mutex]).unwrap();
    assert_eq!(cpu.regs[0], 0);

    call(&mut k, &mut cpu, &mut mem, 0x23, &[ev]).unwrap();
    assert_eq!(cpu.regs[0], 0);
    call(&mut k, &mut cpu, &mut mem, 0x23, &[ev]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::INVALID_HANDLE.0, "double close");
    call(&mut k, &mut cpu, &mut mem, 0x18, &[0xDEAD]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::INVALID_HANDLE.0);
}

#[test]
fn address_arbiter_waits_are_deadlocks_with_one_thread() {
    let (mut k, mut cpu, mut mem) = setup();
    call(&mut k, &mut cpu, &mut mem, 0x21, &[0]).unwrap();
    let arb = cpu.regs[1];
    mem.write_u32(0x0010_0000, 5).unwrap();
    call(&mut k, &mut cpu, &mut mem, 0x22, &[arb, 0x0010_0000, 0, 1]).unwrap();
    assert_eq!(cpu.regs[0], 0, "signal succeeds");
    call(&mut k, &mut cpu, &mut mem, 0x22, &[arb, 0x0010_0000, 1, 3]).unwrap();
    assert_eq!(cpu.regs[0], 0, "5 is not less than 3: no wait");
    assert_eq!(
        call(&mut k, &mut cpu, &mut mem, 0x22, &[arb, 0x0010_0000, 1, 9]).unwrap(),
        SvcOutcome::Blocked
    );
    call(&mut k, &mut cpu, &mut mem, 0x22, &[arb, 0x0010_0000, 4, 9]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::TIMEOUT.0);
    assert_eq!(
        mem.read_u32(0x0010_0000).unwrap(),
        4,
        "decrement-and-wait decremented"
    );
}

#[test]
fn timed_arbiter_reports_timeout_when_it_does_not_wait() {
    let (mut k, mut cpu, mut mem) = setup();
    call(&mut k, &mut cpu, &mut mem, 0x21, &[0]).unwrap();
    let arb = cpu.regs[1];
    mem.write_u32(0x0010_0000, 5).unwrap();
    // WaitIfLessThanWithTimeout (3) with value 3: 5 is not less than 3, so it does not wait,
    // but a timed arbitration still reports Timeout to its caller.
    call(&mut k, &mut cpu, &mut mem, 0x22, &[arb, 0x0010_0000, 3, 3]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::TIMEOUT.0);
    assert_eq!(mem.read_u32(0x0010_0000).unwrap(), 5, "no decrement");
    // The non-timed form reports success when it does not wait.
    call(&mut k, &mut cpu, &mut mem, 0x22, &[arb, 0x0010_0000, 1, 3]).unwrap();
    assert_eq!(cpu.regs[0], 0);
}

#[test]
fn srv_register_client_and_unknown_service() {
    let (mut k, mut cpu, mut mem) = setup();
    mem.write_bytes(0x0010_0000, b"srv:\0").unwrap();
    call(&mut k, &mut cpu, &mut mem, 0x2D, &[0, 0x0010_0000]).unwrap();
    assert_eq!(cpu.regs[0], 0);
    let srv = cpu.regs[1];

    let r = ipc(&mut k, &mut cpu, &mut mem, srv, &[0x0001_0002, 0x20, 0]);
    assert_eq!(&r[..2], &[0x0001_0040, 0], "RegisterClient succeeds");

    // GetServiceHandle("APT:U", len 5, flags 0): unknown, so a failure response and a diagnostic.
    let r = ipc(
        &mut k,
        &mut cpu,
        &mut mem,
        srv,
        &[
            0x0005_0100,
            u32::from_le_bytes(*b"APT:"),
            u32::from_le_bytes(*b"U\0\0\0"),
            5,
            0,
        ],
    );
    assert_eq!(r[0], 0x0005_0040);
    assert_eq!(r[1], ResultCode::SERVICE_NOT_FOUND.0);
    assert!(k.events.contains(&KernelEvent::UnsupportedService {
        name: "APT:U".into()
    }));

    // Overlong names and unknown commands are failures too, not fake successes.
    let r = ipc(&mut k, &mut cpu, &mut mem, srv, &[0x0005_0100, 0, 0, 9, 0]);
    assert_eq!(r[1], ResultCode::INVALID_ENUM_VALUE.0);
    let r = ipc(&mut k, &mut cpu, &mut mem, srv, &[0x0123_0000]);
    assert_eq!(r[1], ResultCode::INVALID_COMMAND_HEADER.0);
    assert!(k.events.iter().any(|e| matches!(
        e,
        KernelEvent::UnsupportedCommand {
            header: 0x0123_0000,
            ..
        }
    )));

    // Malformed header: declares more words than fit in the buffer.
    let r = ipc(&mut k, &mut cpu, &mut mem, srv, &[0x0001_0FFF]);
    assert_eq!(r[1], ResultCode::INVALID_COMMAND_HEADER.0);
}

struct Echo;

impl HleService for Echo {
    fn name(&self) -> &str {
        "echo"
    }
    fn dispatch(&mut self, req: &IpcRequest, _ctx: &mut ServiceContext<'_>) -> Result<IpcResponse> {
        let mut out = vec![0];
        out.extend_from_slice(&req.normal);
        Ok(IpcResponse::new(req.command_id, &out, &[]))
    }
}

#[test]
fn registered_services_are_reachable_through_srv() {
    let (mut k, mut cpu, mut mem) = setup();
    k.register_service(Box::new(Echo));
    mem.write_bytes(0x0010_0000, b"srv:\0").unwrap();
    call(&mut k, &mut cpu, &mut mem, 0x2D, &[0, 0x0010_0000]).unwrap();
    let srv = cpu.regs[1];
    let r = ipc(
        &mut k,
        &mut cpu,
        &mut mem,
        srv,
        &[0x0005_0100, u32::from_le_bytes(*b"echo"), 0, 4, 0],
    );
    assert_eq!((r[0], r[1], r[2]), (0x0005_0042, 0, 0));
    let session = r[3];
    let r = ipc(&mut k, &mut cpu, &mut mem, session, &[0x0007_0080, 11, 22]);
    assert_eq!(&r[..4], &[0x0007_00C0, 0, 11, 22]);
}

#[test]
fn unknown_ports_handles_and_svcs() {
    let (mut k, mut cpu, mut mem) = setup();
    mem.write_bytes(0x0010_0000, b"err:f\0").unwrap();
    call(&mut k, &mut cpu, &mut mem, 0x2D, &[0, 0x0010_0000]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::SERVICE_NOT_FOUND.0);
    assert!(k.events.contains(&KernelEvent::UnsupportedService {
        name: "err:f".into()
    }));
    call(&mut k, &mut cpu, &mut mem, 0x32, &[0x1234]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::INVALID_HANDLE.0);
    let e = call(&mut k, &mut cpu, &mut mem, 0x7F, &[1, 2, 3, 4]).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::UnsupportedService);
    assert!(e.to_string().contains("0x7f"));
    assert!(e.to_string().contains("r1=0x2"));
}

#[test]
fn process_info_debug_output_break_and_exit() {
    let (mut k, mut cpu, mut mem) = setup();
    call(&mut k, &mut cpu, &mut mem, 0x35, &[0, CURRENT_PROCESS]).unwrap();
    assert_eq!((cpu.regs[0], cpu.regs[1]), (0, k.config.process_id));
    call(&mut k, &mut cpu, &mut mem, 0x35, &[0, 5]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::INVALID_HANDLE.0);

    mem.write_bytes(0x0010_0000, b"hello").unwrap();
    call(&mut k, &mut cpu, &mut mem, 0x3D, &[0x0010_0000, 5]).unwrap();
    assert!(k.events.contains(&KernelEvent::DebugString("hello".into())));

    let before = k.ticks;
    assert_eq!(
        call(&mut k, &mut cpu, &mut mem, 0x0A, &[1_000_000_000, 0]).unwrap(),
        SvcOutcome::Blocked
    );
    let deadline = match &k.threads[0].state {
        ThreadState::Waiting(Wait::Sleep { deadline }) => *deadline,
        other => panic!("expected a sleeping thread, got {other:?}"),
    };
    assert!(
        deadline - before >= 268_000_000,
        "a one second sleep is about 268M ticks"
    );
    k.update_waiters();
    assert!(
        matches!(k.threads[0].state, ThreadState::Waiting(_)),
        "not expired yet"
    );
    k.ticks = deadline;
    k.update_waiters();
    assert_eq!(k.threads[0].state, ThreadState::Ready);

    assert_eq!(
        call(&mut k, &mut cpu, &mut mem, 0x3C, &[2]).unwrap(),
        SvcOutcome::Break(2)
    );
    assert_eq!(
        call(&mut k, &mut cpu, &mut mem, 0x03, &[]).unwrap(),
        SvcOutcome::Exit
    );
}

// ---- scheduler, driven by assembled programs ----

use crate::thread_programs::*;

const CODE: u32 = 0x0010_0000;
const DATA: u32 = 0x0020_0000;

fn boot(words: &[u32]) -> (Kernel, AddressSpace) {
    let mut mem = AddressSpace::new();
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    mem.map_bytes(CODE, 0x1000, &bytes, Perm::RX).unwrap();
    mem.map_zeroed(DATA, 0x1000, Perm::RW).unwrap();
    mem.map_zeroed(0x002F_0000, 0x0003_0000, Perm::RW).unwrap();
    let mut k = Kernel::new(KernelConfig::old3ds(0).unwrap());
    k.install(&mut mem).unwrap();
    k.create_main_thread(&mut mem, CODE, 0x0032_0000, 0x30)
        .unwrap();
    (k, mem)
}

fn finish(words: &[u32]) -> Kernel {
    let (mut k, mut mem) = boot(words);
    assert_eq!(k.run(&mut mem, 1_000_000).unwrap(), RunOutcome::ProcessExit);
    k
}

fn reg(k: &Kernel, r: usize) -> u32 {
    k.threads[0].cpu.regs[r]
}

#[test]
fn a_blocked_thread_is_woken_by_another_threads_signal() {
    let k = finish(EVENT_HANDOFF);
    assert_eq!(reg(&k, 7), 0, "wait succeeded");
    assert_eq!(reg(&k, 8), 0x77, "the child wrote before signalling");
    assert!(
        k.events
            .iter()
            .any(|e| matches!(e, KernelEvent::ThreadSwitch { from: 1, to: 2 }))
    );
}

#[test]
fn higher_priority_threads_preempt_and_lower_ones_wait() {
    let k = finish(PRIORITIES);
    assert_eq!(
        reg(&k, 5),
        1,
        "a higher-priority thread ran as soon as it was created"
    );
    assert_eq!(reg(&k, 6), 0, "a lower-priority thread did not run yet");
    assert_eq!(reg(&k, 7), 1, "it ran while the main thread slept");
}

#[test]
fn mutex_ownership_blocks_other_threads_until_release() {
    let k = finish(MUTEX);
    assert_eq!(
        reg(&k, 6),
        0,
        "the child was blocked while main held the mutex"
    );
    assert_eq!(reg(&k, 8), 0, "ReleaseMutex by the owner succeeds");
    assert_eq!(reg(&k, 7), 0xAA, "the child acquired it after the release");
}

#[test]
fn address_arbiter_wait_and_signal() {
    let k = finish(ARBITER);
    assert_eq!(reg(&k, 6), 0, "the waiter is blocked until signalled");
    assert_eq!(reg(&k, 7), 0xBB, "SIGNAL woke it");
}

#[test]
fn sleeping_threads_wake_in_deadline_order() {
    let k = finish(SLEEP_ORDER);
    assert_eq!(reg(&k, 7), 2, "two log entries");
    assert_eq!(
        (reg(&k, 5), reg(&k, 6)),
        (0x59, 0x58),
        "Y (1 ms) before X (3 ms)"
    );
}

#[test]
fn wait_synchronization_n_any_and_all() {
    let k = finish(WAIT_N);
    assert_eq!(
        (reg(&k, 8), reg(&k, 7)),
        (0, 1),
        "any: success with the index of the second event"
    );
    assert_eq!(reg(&k, 9), 0, "all: satisfied once both were signalled");
}

#[test]
fn waiting_on_a_thread_handle_finishes_when_it_exits() {
    let k = finish(THREAD_EXIT_WAIT);
    assert_eq!((reg(&k, 7), reg(&k, 8)), (0, 0x42));
}

#[test]
fn deadlock_is_detected_and_describes_the_blocked_threads() {
    let (mut k, mut mem) = boot(DEADLOCK);
    let e = k.run(&mut mem, 1_000_000).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::RuntimeCrash);
    assert!(
        e.to_string().contains("deadlock") && e.to_string().contains("thread 1"),
        "{e}"
    );
}

#[test]
fn equal_priority_busy_waiting_is_resolved_by_the_quantum() {
    let (mut k, mut mem) = boot(SPIN);
    k.quantum = 1_000;
    assert_eq!(k.run(&mut mem, 5_000_000).unwrap(), RunOutcome::ProcessExit);
    assert_eq!(mem.read_u32(DATA).unwrap(), 1);
}

#[test]
fn the_step_budget_stops_a_runaway_program() {
    // `b .`: an infinite loop.
    let (mut k, mut mem) = boot(&[0xEAFF_FFFE]);
    assert_eq!(k.run(&mut mem, 10_000).unwrap(), RunOutcome::StepLimit);
}

#[test]
fn unsupported_svcs_stop_the_run_with_the_thread_named() {
    // svc #0x7f
    let (mut k, mut mem) = boot(&[0xEF00_007F]);
    let e = k.run(&mut mem, 100).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::UnsupportedService);
    assert!(e.to_string().contains("thread=1"), "{e}");
}

#[test]
fn duplicated_handles_share_the_object() {
    let (mut k, mut cpu, mut mem) = setup();
    call(&mut k, &mut cpu, &mut mem, 0x17, &[0, 1]).unwrap(); // sticky event
    let ev = cpu.regs[1];
    call(&mut k, &mut cpu, &mut mem, 0x27, &[0, ev]).unwrap();
    let dup = cpu.regs[1];
    assert_ne!(dup, ev);
    call(&mut k, &mut cpu, &mut mem, 0x18, &[dup]).unwrap();
    call(&mut k, &mut cpu, &mut mem, 0x24, &[ev, 0, 0, 0]).unwrap();
    assert_eq!(
        cpu.regs[0], 0,
        "signalled through the duplicate, observed through the original"
    );
    // The object survives closing one handle and goes with the last.
    call(&mut k, &mut cpu, &mut mem, 0x23, &[ev]).unwrap();
    call(&mut k, &mut cpu, &mut mem, 0x24, &[dup, 0, 0, 0]).unwrap();
    assert_eq!(cpu.regs[0], 0);
    call(&mut k, &mut cpu, &mut mem, 0x23, &[dup]).unwrap();
    call(&mut k, &mut cpu, &mut mem, 0x24, &[dup, 0, 0, 0]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::INVALID_HANDLE.0);
}

#[test]
fn thread_ids_priorities_and_mutex_ownership_errors() {
    let (mut k, mut cpu, mut mem) = setup();
    call(&mut k, &mut cpu, &mut mem, 0x37, &[0, CURRENT_THREAD]).unwrap();
    assert_eq!((cpu.regs[0], cpu.regs[1]), (0, 1));
    call(&mut k, &mut cpu, &mut mem, 0x27, &[0, CURRENT_THREAD]).unwrap();
    let h = cpu.regs[1];
    call(&mut k, &mut cpu, &mut mem, 0x0B, &[0, h]).unwrap();
    assert_eq!((cpu.regs[0], cpu.regs[1]), (0, 0x30));
    call(&mut k, &mut cpu, &mut mem, 0x0C, &[h, 0x20]).unwrap();
    assert_eq!(cpu.regs[0], 0);
    assert_eq!(k.threads[0].priority, 0x20);
    call(&mut k, &mut cpu, &mut mem, 0x0C, &[h, 0x40]).unwrap();
    assert_eq!(
        cpu.regs[0],
        ResultCode::INVALID_ENUM_VALUE.0,
        "priority above 0x3f"
    );

    // Releasing a mutex that is not held (or not owned) fails.
    call(&mut k, &mut cpu, &mut mem, 0x13, &[0, 0]).unwrap();
    let m = cpu.regs[1];
    call(&mut k, &mut cpu, &mut mem, 0x14, &[m]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::NOT_OWNER.0);
}

#[test]
fn shared_memory_blocks_map_update_and_unmap() {
    let (mut k, mut cpu, mut mem) = setup();
    let h = k.handles.insert(Object::SharedMemory {
        data: (0..0x30u8).collect(),
        mappings: vec![],
        default_address: 0,
    });
    call(
        &mut k,
        &mut cpu,
        &mut mem,
        0x1F,
        &[h, SHARED_BASE + 0x1000, 3, 3],
    )
    .unwrap();
    assert_eq!(cpu.regs[0], 0);
    assert_eq!(
        mem.read_bytes(SHARED_BASE + 0x1000, 4).unwrap(),
        [0, 1, 2, 3],
        "content is copied in"
    );
    assert_eq!(
        mem.query(SHARED_BASE + 0x1000).1,
        0x1000,
        "mapped in whole pages"
    );

    // Updates reach the stored content and the live mapping.
    assert!(k.update_shared_memory(h, 2, &[9, 9], &mut mem).unwrap());
    assert_eq!(
        mem.read_bytes(SHARED_BASE + 0x1000, 4).unwrap(),
        [0, 1, 9, 9]
    );
    assert!(
        !k.update_shared_memory(h, 0x2F, &[1, 2], &mut mem).unwrap(),
        "out of range"
    );
    assert!(
        !k.update_shared_memory(0xDEAD, 0, &[1], &mut mem).unwrap(),
        "not a shared block"
    );

    call(&mut k, &mut cpu, &mut mem, 0x20, &[h, SHARED_BASE + 0x1000]).unwrap();
    assert_eq!(cpu.regs[0], 0);
    assert!(mem.read_u8(SHARED_BASE + 0x1000).is_err(), "unmapped");
    call(&mut k, &mut cpu, &mut mem, 0x20, &[h, SHARED_BASE + 0x1000]).unwrap();
    assert_eq!(
        cpu.regs[0],
        ResultCode::INVALID_ADDRESS.0,
        "not mapped any more"
    );
}

#[test]
fn shared_memory_mapping_is_validated() {
    let (mut k, mut cpu, mut mem) = setup();
    let h = k.handles.insert(Object::SharedMemory {
        data: vec![0; 0x10],
        mappings: vec![],
        default_address: 0,
    });
    for addr in [
        SHARED_BASE + 1,
        SHARED_BASE - 0x1000,
        SHARED_END,
        0x0010_0000,
    ] {
        call(&mut k, &mut cpu, &mut mem, 0x1F, &[h, addr, 3, 3]).unwrap();
        assert_eq!(cpu.regs[0], ResultCode::INVALID_ADDRESS.0, "{addr:#x}");
    }
    call(
        &mut k,
        &mut cpu,
        &mut mem,
        0x1F,
        &[0xBEEF, SHARED_BASE, 3, 3],
    )
    .unwrap();
    assert_eq!(cpu.regs[0], ResultCode::INVALID_HANDLE.0);
    // A handle that is not shared memory.
    call(&mut k, &mut cpu, &mut mem, 0x21, &[0]).unwrap();
    let arbiter = cpu.regs[1];
    call(
        &mut k,
        &mut cpu,
        &mut mem,
        0x1F,
        &[arbiter, SHARED_BASE, 3, 3],
    )
    .unwrap();
    assert_eq!(cpu.regs[0], ResultCode::INVALID_HANDLE.0);
    // Mapping twice at the same place fails and leaves one mapping.
    call(&mut k, &mut cpu, &mut mem, 0x1F, &[h, SHARED_BASE, 3, 3]).unwrap();
    assert_eq!(cpu.regs[0], 0);
    call(&mut k, &mut cpu, &mut mem, 0x1F, &[h, SHARED_BASE, 3, 3]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::INVALID_ADDRESS.0);
}

#[test]
fn mapping_with_address_zero_uses_the_blocks_default_address() {
    let (mut k, mut cpu, mut mem) = setup();
    let with_default = k.handles.insert(Object::SharedMemory {
        data: vec![7; 8],
        mappings: vec![],
        default_address: SHARED_BASE + 0x8000,
    });
    call(&mut k, &mut cpu, &mut mem, 0x1F, &[with_default, 0, 1, 0]).unwrap();
    assert_eq!(cpu.regs[0], 0);
    assert_eq!(mem.read_u8(SHARED_BASE + 0x8000).unwrap(), 7);
    assert!(
        mem.write_u8(SHARED_BASE + 0x8000, 1).is_err(),
        "mapped read-only as asked"
    );

    let without = k.handles.insert(Object::SharedMemory {
        data: vec![0; 8],
        mappings: vec![],
        default_address: 0,
    });
    call(&mut k, &mut cpu, &mut mem, 0x1F, &[without, 0, 3, 0]).unwrap();
    assert_eq!(
        cpu.regs[0],
        ResultCode::INVALID_ADDRESS.0,
        "no default address to fall back on"
    );
}

/// A service that signals an event at a given virtual tick.
struct Ticker {
    event: u32,
    at: Option<u64>,
    polled_at: Vec<u64>,
}

impl HleService for Ticker {
    fn name(&self) -> &str {
        "ticker"
    }
    fn dispatch(&mut self, req: &IpcRequest, ctx: &mut ServiceContext<'_>) -> Result<IpcResponse> {
        Ok(ctx.unsupported_command("ticker", req))
    }
    fn save_state(
        &mut self,
        w: &mut kitsune_memory::state::Writer,
        _mem: &mut AddressSpace,
    ) -> Result<()> {
        w.put(&self.event);
        w.put(&self.at);
        Ok(())
    }
    fn load_state(&mut self, r: &mut kitsune_memory::state::Reader<'_>) -> Result<()> {
        self.event = r.get()?;
        self.at = r.get()?;
        Ok(())
    }
    fn next_poll(&self) -> Option<u64> {
        self.at
    }
    fn poll(&mut self, now: u64, ctx: &mut ServiceContext<'_>) -> Result<()> {
        self.polled_at.push(now);
        if let Some(Object::Event { signaled, .. }) = ctx.handles.get_mut(self.event) {
            *signaled = true;
        }
        self.at = None;
        Ok(())
    }
}

#[test]
fn a_service_event_wakes_threads_even_when_everything_is_blocked() {
    // mvn r2,#0; mvn r3,#0; mov r0,#0x100; svc 0x24 (wait forever); mov r4,#0x200000;
    // mov r1,#0x55; str r1,[r4]; svc 3
    let program = [
        0xE3E0_2000,
        0xE3E0_3000,
        0xE3A0_0C01,
        0xEF00_0024,
        0xE3A0_4602,
        0xE3A0_1055,
        0xE584_1000,
        0xEF00_0003,
    ];
    let (mut k, mut mem) = boot(&program);
    let event = k.handles.insert(Object::Event {
        signaled: false,
        reset: ResetType::OneShot,
    });
    assert_eq!(event, 0x100, "the program waits on the first handle");
    k.register_service(Box::new(Ticker {
        event,
        at: Some(5_000_000),
        polled_at: vec![],
    }));
    // Without the service this would be a deadlock; the idle clock jumps to its wake-up instead.
    assert_eq!(k.run(&mut mem, 1_000_000).unwrap(), RunOutcome::ProcessExit);
    assert_eq!(mem.read_u32(DATA).unwrap(), 0x55);
    assert!(
        k.ticks >= 5_000_000,
        "time advanced to the poll: {}",
        k.ticks
    );
}

#[test]
fn exclusive_accesses_stay_atomic_across_preemption() {
    // Two equal-priority threads each add 1 to a shared word 1000 times with LDREX/STREX. A small
    // quantum preempts them between the load and the store; the reservation must not survive a
    // context switch or updates are lost. (Quanta of a few instructions would livelock the loop,
    // since every STREX would follow a switch; these still preempt mid-sequence.)
    for quantum in [8, 9, 10, 11, 13, 17, 23] {
        let (mut k, mut mem) = boot(ATOMICS);
        k.quantum = quantum;
        assert_eq!(
            k.run(&mut mem, 50_000_000).unwrap(),
            RunOutcome::ProcessExit,
            "quantum {quantum}"
        );
        assert_eq!(
            reg(&k, 8),
            2000,
            "quantum {quantum}: no increment may be lost"
        );
    }
}

/// The program of `a_service_event_wakes_threads_even_when_everything_is_blocked`: waits on handle
/// 0x100, then stores 0x55 at `DATA` and exits.
const WAIT_THEN_STORE: [u32; 8] = [
    0xE3E0_2000,
    0xE3E0_3000,
    0xE3A0_0C01,
    0xEF00_0024,
    0xE3A0_4602,
    0xE3A0_1055,
    0xE584_1000,
    0xEF00_0003,
];

#[test]
fn a_snapshot_resumes_exactly_where_it_was_taken() {
    let (mut k, mut mem) = boot(&WAIT_THEN_STORE);
    let event = k.handles.insert(Object::Event {
        signaled: false,
        reset: ResetType::OneShot,
    });
    k.register_service(Box::new(Ticker {
        event,
        at: Some(5_000_000),
        polled_at: vec![],
    }));
    // Stop while the thread is blocked and the service has not fired yet.
    k.tick_limit = Some(1_000);
    assert_eq!(k.run(&mut mem, 1_000_000).unwrap(), RunOutcome::TickLimit);
    let snapshot = k.save_state(&mut mem).unwrap();
    assert_eq!(
        k.save_state(&mut mem).unwrap(),
        snapshot,
        "taking a snapshot does not change the state"
    );

    // The original run, continued.
    k.tick_limit = None;
    assert_eq!(k.run(&mut mem, 1_000_000).unwrap(), RunOutcome::ProcessExit);
    assert_eq!(mem.read_u32(DATA).unwrap(), 0x55);

    // A fresh kernel with the same services but different state, restored from the snapshot.
    let (mut k2, mut mem2) = boot(&WAIT_THEN_STORE);
    k2.register_service(Box::new(Ticker {
        event: 0,
        at: None,
        polled_at: vec![],
    }));
    k2.load_state(&mut mem2, &snapshot).unwrap();
    assert_eq!(mem2.read_u32(DATA).unwrap(), 0, "not stored yet");
    assert_eq!(
        k2.run(&mut mem2, 1_000_000).unwrap(),
        RunOutcome::ProcessExit
    );
    assert_eq!(mem2.read_u32(DATA).unwrap(), 0x55);
    assert_eq!(k2.ticks, k.ticks);
    assert_eq!(
        k2.save_state(&mut mem2).unwrap(),
        k.save_state(&mut mem).unwrap(),
        "both runs end in the same state"
    );
}

#[test]
fn a_bad_snapshot_is_rejected() {
    let (mut k, mut mem) = boot(&WAIT_THEN_STORE);
    let snapshot = k.save_state(&mut mem).unwrap();
    assert!(k.load_state(&mut mem, b"not a snapshot").is_err());
    assert!(
        k.load_state(&mut mem, &snapshot[..snapshot.len() - 1])
            .is_err(),
        "truncated"
    );
    let mut wrong_version = snapshot.clone();
    wrong_version[8] ^= 0xFF;
    assert!(k.load_state(&mut mem, &wrong_version).is_err());
    // A snapshot naming a service this kernel does not have cannot be restored.
    let (mut with_service, mut mem2) = boot(&WAIT_THEN_STORE);
    with_service.register_service(Box::new(Ticker {
        event: 0,
        at: None,
        polled_at: vec![],
    }));
    let other = with_service.save_state(&mut mem2).unwrap();
    assert!(k.load_state(&mut mem, &other).is_err());
}

#[test]
fn control_memory_mirrors_heap_memory_and_gives_it_back() {
    let (mut k, mut cpu, mut mem) = setup();
    let (source, mirror) = (HEAP_BASE, MIRROR_BASE);
    call(&mut k, &mut cpu, &mut mem, 0x01, &[3, source, 0, 0x2000, 3]).unwrap();
    assert_eq!(cpu.regs[0], 0);
    mem.write_u32(source + 0x1004, 0xCAFE_F00D).unwrap();

    // MAP: the content appears at the mirror address.
    call(
        &mut k,
        &mut cpu,
        &mut mem,
        0x01,
        &[4, mirror, source, 0x2000, 3],
    )
    .unwrap();
    assert_eq!((cpu.regs[0], cpu.regs[1]), (0, mirror));
    assert_eq!(mem.read_u32(mirror + 0x1004).unwrap(), 0xCAFE_F00D);
    // Removing access from the mirrored source succeeds; other protections of it do not.
    call(&mut k, &mut cpu, &mut mem, 0x01, &[6, source, 0, 0x2000, 0]).unwrap();
    assert_eq!(cpu.regs[0], 0);
    call(&mut k, &mut cpu, &mut mem, 0x01, &[6, source, 0, 0x2000, 3]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::INVALID_ADDRESS.0);
    // PROTECT on mapped memory changes its permissions.
    call(&mut k, &mut cpu, &mut mem, 0x01, &[6, mirror, 0, 0x1000, 1]).unwrap();
    assert_eq!(cpu.regs[0], 0);
    assert!(mem.write_u32(mirror, 1).is_err(), "now read-only");
    mem.write_u32(mirror + 0x1000, 2).unwrap();

    // UNMAP: the memory returns to the source address with its content.
    call(
        &mut k,
        &mut cpu,
        &mut mem,
        0x01,
        &[5, mirror, source, 0x2000, 0],
    )
    .unwrap();
    assert_eq!(cpu.regs[0], 0);
    assert_eq!(mem.read_u32(source + 0x1004).unwrap(), 0xCAFE_F00D);
    assert!(mem.read_u32(mirror).is_err());

    // Mirrors only go in the mirror region, from mapped memory, onto free addresses.
    for regs in [
        [4, HEAP_BASE + 0x10_0000, source, 0x2000, 3],
        [4, mirror, source + 0x10_0000, 0x2000, 3],
        [4, MIRROR_END - 0x1000, source, 0x2000, 3],
        [5, mirror, source, 0x2000, 0],
    ] {
        call(&mut k, &mut cpu, &mut mem, 0x01, &regs).unwrap();
        assert_eq!(cpu.regs[0], ResultCode::INVALID_ADDRESS.0, "{regs:x?}");
    }
}

#[test]
fn a_registered_service_can_be_reached_as_a_port() {
    let (mut k, mut cpu, mut mem) = setup();
    k.register_service(Box::new(Ticker {
        event: 0,
        at: None,
        polled_at: vec![],
    }));
    for (i, b) in b"ticker\0".iter().enumerate() {
        mem.write_u8(0x0010_0000 + i as u32, *b).unwrap();
    }
    call(&mut k, &mut cpu, &mut mem, 0x2D, &[0, 0x0010_0000]).unwrap();
    assert_eq!(cpu.regs[0], 0);
    assert_eq!(
        k.handles.get(cpu.regs[1]),
        Some(&Object::Session {
            service: "ticker".into()
        })
    );
}

#[test]
fn a_memory_block_can_be_created_over_the_process_own_memory() {
    let (mut k, mut cpu, mut mem) = setup();
    call(
        &mut k,
        &mut cpu,
        &mut mem,
        0x01,
        &[3, HEAP_BASE, 0, 0x2000, 3],
    )
    .unwrap();
    call(&mut k, &mut cpu, &mut mem, 0x1E, &[3, HEAP_BASE, 0x2000, 0]).unwrap();
    assert_eq!(cpu.regs[0], 0);
    assert_eq!(
        k.handles.get(cpu.regs[1]),
        Some(&Object::SharedMemory {
            data: vec![],
            mappings: vec![],
            default_address: HEAP_BASE
        })
    );
    // Unmapped, unaligned, empty or kernel-allocated blocks are refused.
    for regs in [
        [3, HEAP_BASE, 0x3000, 0],
        [3, HEAP_BASE + 0x800, 0x1000, 0],
        [3, HEAP_BASE, 0, 0],
        [3, 0, 0x1000, 0],
    ] {
        call(&mut k, &mut cpu, &mut mem, 0x1E, &regs).unwrap();
        assert_eq!(cpu.regs[0], ResultCode::INVALID_ADDRESS.0, "{regs:x?}");
    }
}

/// Runs `words` for `steps` instructions with and without skipping repetitions; returns both
/// kernels and memories.
fn with_and_without_skipping(words: &[u32], steps: u64) -> [(Kernel, AddressSpace); 2] {
    [true, false].map(|skip| {
        let (mut k, mut mem) = boot(words);
        k.skip_spins = skip;
        k.quantum = 10_000;
        assert_eq!(k.run(&mut mem, steps).unwrap(), RunOutcome::StepLimit);
        (k, mem)
    })
}

#[test]
fn a_loop_that_repeats_itself_is_skipped_and_ends_in_the_same_state() {
    // A polling loop: it bumps a word, puts it back and starts over.
    let words = [
        0xE3A0_4602, // mov r4, #0x200000
        0xE594_1000, // loop: ldr r1, [r4]
        0xE281_1001, // add r1, r1, #1
        0xE584_1000, // str r1, [r4]
        0xE241_1001, // sub r1, r1, #1
        0xE584_1000, // str r1, [r4]
        0xEAFF_FFF9, // b loop
    ];
    // Not a multiple of the loop length, so the run ends in the middle of an iteration.
    let [(fast, fast_mem), (slow, slow_mem)] = with_and_without_skipping(&words, 500_003);
    assert_eq!(slow.skipped(), 0);
    assert!(fast.skipped() > 400_000, "skipped {}", fast.skipped());
    assert_eq!(fast.threads[0].cpu, slow.threads[0].cpu);
    assert_eq!(fast.ticks(), slow.ticks());
    assert_eq!(
        fast_mem.read_bytes(DATA, 0x1000).unwrap(),
        slow_mem.read_bytes(DATA, 0x1000).unwrap()
    );
    // The loop was caught mid-iteration: the word is either bumped or back, and both runs agree.
    let word = fast_mem.read_u32(DATA).unwrap();
    assert!(word <= 1);
    assert_eq!(word, slow_mem.read_u32(DATA).unwrap());
    // A write that the loop does not undo must not be skipped over: the count keeps growing.
    let counting = [
        0xE285_5001, // loop: add r5, r5, #1
        0xEAFF_FFFD, // b loop
    ];
    let [(fast, _), (slow, _)] = with_and_without_skipping(&counting, 500_003);
    assert_eq!(fast.skipped(), 0);
    assert_eq!(reg(&fast, 5), 250_002);
    assert_eq!(fast.threads[0].cpu, slow.threads[0].cpu);
    // Nor a loop that leaves memory different each time round.
    let storing = [
        0xE3A0_4602, // mov r4, #0x200000
        0xE594_1000, // loop: ldr r1, [r4]
        0xE281_1001, // add r1, r1, #1
        0xE584_1000, // str r1, [r4]
        0xE3A0_1000, // mov r1, #0
        0xEAFF_FFFA, // b loop
    ];
    let [(fast, fast_mem), (_, slow_mem)] = with_and_without_skipping(&storing, 500_003);
    assert_eq!(fast.skipped(), 0);
    assert_eq!(fast_mem.read_u32(DATA).unwrap(), 100_000);
    assert_eq!(slow_mem.read_u32(DATA).unwrap(), 100_000);
}

#[test]
fn a_periodic_service_polled_late_keeps_its_period() {
    // Polled 30 ticks late: the next one is still a period after the one that was due.
    assert_eq!(next_period(1_000, 1_030, 100), 1_100);
    assert_eq!(next_period(1_000, 1_000, 100), 1_100);
    // A whole period (or more) late: start over rather than fire twice in a row.
    assert_eq!(next_period(1_000, 1_100, 100), 1_200);
    assert_eq!(next_period(0, 5_000, 100), 5_100);
    assert_eq!(next_period(u64::MAX - 5, u64::MAX - 5, 100), u64::MAX);
}

#[test]
fn the_shared_page_carries_the_clock_the_system_started_with() {
    let (kernel, _, mem) = setup();
    // Both date-time records: milliseconds since 1900, the tick they were read at, ticks per
    // second, tick offset.
    for record in [SHARED_PAGE + 0x20, SHARED_PAGE + 0x40] {
        let raw = mem.read_bytes(record, 0x20).unwrap();
        let word = |i: usize| u64::from_le_bytes(raw[i * 8..i * 8 + 8].try_into().unwrap());
        assert_eq!(word(0), kernel.config.boot_time_ms);
        assert_eq!((word(1), word(2), word(3)), (0, TICKS_PER_SECOND, 0));
    }
    // The default is noon, so software that follows the time of day starts in daylight.
    assert_eq!(DEFAULT_BOOT_TIME_MS % 86_400_000, 12 * 3_600_000);
}
