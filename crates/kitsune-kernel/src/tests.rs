use super::*;
use kitsune_arm::Cpu;
use kitsune_memory::Memory;

const TLS: u32 = 0x1FF8_2000;

fn setup() -> (Kernel, Cpu, AddressSpace) {
    let mut mem = AddressSpace::new();
    let kernel = Kernel::new(KernelConfig::old3ds(0).unwrap());
    kernel.install(&mut mem).unwrap();
    mem.map_zeroed(TLS, 0x1000, Perm::RW).unwrap();
    mem.map_zeroed(0x0010_0000, 0x1000, Perm::RW).unwrap();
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
    let e = call(
        &mut k,
        &mut cpu,
        &mut mem,
        0x24,
        &[ev, 0, u32::MAX, u32::MAX],
    )
    .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::RuntimeCrash);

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
    let e = call(&mut k, &mut cpu, &mut mem, 0x22, &[arb, 0x0010_0000, 1, 9]).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::RuntimeCrash);
    call(&mut k, &mut cpu, &mut mem, 0x22, &[arb, 0x0010_0000, 4, 9]).unwrap();
    assert_eq!(cpu.regs[0], ResultCode::TIMEOUT.0);
    assert_eq!(
        mem.read_u32(0x0010_0000).unwrap(),
        4,
        "decrement-and-wait decremented"
    );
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

    let t0 = {
        call(&mut k, &mut cpu, &mut mem, 0x28, &[]).unwrap();
        (u64::from(cpu.regs[1]) << 32) | u64::from(cpu.regs[0])
    };
    call(&mut k, &mut cpu, &mut mem, 0x0A, &[1_000_000_000, 0]).unwrap();
    call(&mut k, &mut cpu, &mut mem, 0x28, &[]).unwrap();
    let t1 = (u64::from(cpu.regs[1]) << 32) | u64::from(cpu.regs[0]);
    assert!(
        t1 - t0 >= 268_000_000,
        "a one second sleep advances the tick counter by about 268M"
    );

    assert_eq!(
        call(&mut k, &mut cpu, &mut mem, 0x3C, &[2]).unwrap(),
        SvcOutcome::Break(2)
    );
    assert_eq!(
        call(&mut k, &mut cpu, &mut mem, 0x03, &[]).unwrap(),
        SvcOutcome::Exit
    );
}
