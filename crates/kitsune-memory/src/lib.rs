//! Guest memory.
//!
//! [`Memory`] is the interface the CPU uses. [`AddressSpace`] is a 4 GiB paged address space with
//! per-page permissions; [`FlatMemory`] is a permissionless RAM block for tests and tools.
//!
//! Pages are owned by one address space. Shared memory (the same backing at several addresses)
//! is not supported yet and will change the page representation.

mod address_space;
mod flat;
pub mod state;

pub use address_space::{AddressSpace, Perm, Region, WatchHit};
pub use flat::FlatMemory;

use kitsune_errors::Result;

/// Size of a page in bytes.
pub const PAGE_SIZE: u32 = 0x1000;

/// Guest memory as seen by the CPU. Accesses may be unaligned and are little-endian.
pub trait Memory {
    /// Reads a byte.
    fn read_u8(&self, address: u32) -> Result<u8>;
    /// Reads a halfword.
    fn read_u16(&self, address: u32) -> Result<u16>;
    /// Reads a word.
    fn read_u32(&self, address: u32) -> Result<u32>;
    /// Writes a byte.
    fn write_u8(&mut self, address: u32, value: u8) -> Result<()>;
    /// Writes a halfword.
    fn write_u16(&mut self, address: u32, value: u16) -> Result<()>;
    /// Writes a word.
    fn write_u32(&mut self, address: u32, value: u32) -> Result<()>;
    /// Fetches an instruction word. Implementations with permissions require execute access.
    fn fetch_u32(&self, address: u32) -> Result<u32> {
        self.read_u32(address)
    }
    /// A counter that changes whenever executable memory may have changed (a write to an
    /// executable page, or any mapping, unmapping or permission change), or `None` if the
    /// implementation cannot tell. Callers may cache decoded instructions while it is unchanged.
    fn code_epoch(&self) -> Option<u64> {
        None
    }
    /// Records the guest CPU state at the instruction that is about to execute, so that a
    /// read/write watch hit can be attributed to it without single-stepping. Implementations that
    /// do not support watching may ignore it.
    fn note_cpu_state(&mut self, _pc: u32, _lr: u32, _sp: u32) {}
    /// Whether [`note_cpu_state`](Self::note_cpu_state) has any use right now. An interpreter may
    /// skip the calls while this is false; it must ask again whenever it is re-entered.
    fn wants_cpu_state(&self) -> bool {
        false
    }
    /// Fetches a Thumb instruction halfword. Implementations with permissions require execute access.
    fn fetch_u16(&self, address: u32) -> Result<u16> {
        self.read_u16(address)
    }
}
