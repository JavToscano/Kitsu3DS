//! Shared by the `boot` example and the real-dump regression test.

use kitsune_formats::SeekSource;
use kitsune_formats::ncch::Ncch;
use kitsune_formats::ncsd::Ncsd;
use kitsune_memory::{AddressSpace, Perm};

pub const STACK_TOP: u32 = 0x1000_0000;
pub const TLS_BASE: u32 = 0x1FF8_2000;
pub const PAGE: u32 = 0x1000;

/// A process image mapped the way the 3DS loader lays it out, plus its identity.
#[allow(dead_code)] // each user of this module reads a different subset of the fields
pub struct Process {
    pub name: String,
    pub program_id: u64,
    pub entry: u32,
    pub memory: AddressSpace,
    pub system_mode: u8,
    pub priority: u8,
}

/// Maps the executable of a decrypted dump: text (r-x), rodata (r--), data and bss (rw-), the
/// main thread stack below `STACK_TOP` and one TLS page.
pub fn load_process(path: &std::path::Path) -> Process {
    let src = SeekSource::new(std::fs::File::open(path).unwrap()).unwrap();
    let ncsd = Ncsd::parse(&src).unwrap();
    let ncch = Ncch::parse(&src, ncsd.partition(0).unwrap().offset).unwrap();
    let ex = ncch.exheader(&src).unwrap();
    let code = ncch.code(&src).unwrap();

    // `.code` holds text, rodata and data back to back, each padded to whole pages.
    let (tp, rp, dp) = (ex.text.pages, ex.rodata.pages, ex.data.pages);
    assert_eq!(
        code.len() as u64,
        u64::from(tp + rp + dp) * u64::from(PAGE),
        "unexpected .code size"
    );
    let seg = |first_page: u32, pages: u32| {
        &code[(first_page * PAGE) as usize..((first_page + pages) * PAGE) as usize]
    };
    let data_total =
        (u64::from(ex.data.size) + u64::from(ex.bss_size)).div_ceil(u64::from(PAGE)) as u32;

    let mut memory = AddressSpace::new();
    memory
        .map_bytes(ex.text.address, tp * PAGE, seg(0, tp), Perm::RX)
        .unwrap();
    memory
        .map_bytes(ex.rodata.address, rp * PAGE, seg(tp, rp), Perm::R)
        .unwrap();
    memory
        .map_bytes(
            ex.data.address,
            data_total.max(dp) * PAGE,
            seg(tp + rp, dp),
            Perm::RW,
        )
        .unwrap();
    memory
        .map_zeroed(STACK_TOP - ex.stack_size, ex.stack_size, Perm::RW)
        .unwrap();
    memory.map_zeroed(TLS_BASE, PAGE, Perm::RW).unwrap();
    Process {
        name: ex.name.clone(),
        program_id: ncch.program_id,
        entry: ex.text.address,
        memory,
        system_mode: ex.aci.map_or(0, |a| a.old3ds_system_mode()),
        priority: ex.aci.map_or(0x30, |a| a.thread_priority),
    }
}
