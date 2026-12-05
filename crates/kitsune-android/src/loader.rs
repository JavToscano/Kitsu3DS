//! Maps a game's executable into a new address space, the way the console's loader lays it out.

use kitsune_formats::ReadAt;
use kitsune_formats::ncch::Ncch;
use kitsune_formats::ncsd::Ncsd;
use kitsune_memory::{AddressSpace, Perm};

/// Top of the main thread's stack.
pub const STACK_TOP: u32 = 0x1000_0000;
/// Address of the main thread's local storage page.
const TLS_BASE: u32 = 0x1FF8_2000;
const PAGE: u32 = 0x1000;

/// A process image ready to run.
pub struct Process {
    /// Name from the extended header.
    pub name: String,
    /// Entry point.
    pub entry: u32,
    /// The mapped memory.
    pub memory: AddressSpace,
    /// Memory layout the title asks for.
    pub system_mode: u8,
    /// Priority of the main thread.
    pub priority: u8,
}

/// The executable partition of a cartridge image.
pub fn executable(src: &dyn ReadAt) -> Result<Ncch, String> {
    let ncsd = Ncsd::parse(src).map_err(|e| e.to_string())?;
    let partition = ncsd
        .partition(0)
        .ok_or("the image has no executable partition")?;
    Ncch::parse(src, partition.offset).map_err(|e| e.to_string())
}

/// Maps text (r-x), rodata (r--), data and bss (rw-), the main thread's stack and one page of
/// thread-local storage.
pub fn load(src: &dyn ReadAt) -> Result<Process, String> {
    let ncch = executable(src)?;
    let ex = ncch.exheader(src).map_err(|e| e.to_string())?;
    let code = ncch.code(src).map_err(|e| e.to_string())?;

    // `.code` holds text, rodata and data back to back, each padded to whole pages.
    let (tp, rp, dp) = (ex.text.pages, ex.rodata.pages, ex.data.pages);
    let pages = u64::from(tp) + u64::from(rp) + u64::from(dp);
    if code.len() as u64 != pages * u64::from(PAGE) {
        return Err(format!(
            "the executable is {} bytes, its header describes {pages} pages",
            code.len()
        ));
    }
    let segment =
        |first: u32, count: u32| &code[(first * PAGE) as usize..((first + count) * PAGE) as usize];
    let data_pages =
        (u64::from(ex.data.size) + u64::from(ex.bss_size)).div_ceil(u64::from(PAGE)) as u32;

    let mut memory = AddressSpace::new();
    let mapped = (|| {
        memory.map_bytes(ex.text.address, tp * PAGE, segment(0, tp), Perm::RX)?;
        memory.map_bytes(ex.rodata.address, rp * PAGE, segment(tp, rp), Perm::R)?;
        memory.map_bytes(
            ex.data.address,
            data_pages.max(dp) * PAGE,
            segment(tp + rp, dp),
            Perm::RW,
        )?;
        memory.map_zeroed(
            STACK_TOP.wrapping_sub(ex.stack_size),
            ex.stack_size,
            Perm::RW,
        )?;
        memory.map_zeroed(TLS_BASE, PAGE, Perm::RW)
    })();
    mapped.map_err(|e| format!("the executable cannot be mapped: {e}"))?;
    Ok(Process {
        name: ex.name.clone(),
        entry: ex.text.address,
        memory,
        system_mode: ex.aci.map_or(0, |a| a.old3ds_system_mode()),
        priority: ex.aci.map_or(0x30, |a| a.thread_priority),
    })
}
