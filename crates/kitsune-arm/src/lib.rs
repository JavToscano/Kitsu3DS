//! ARM11 (ARMv6K) instruction decoding and a reference interpreter.
//!
//! Scope of this first slice: ARM-mode data processing, multiplies, `CLZ`, single and halfword
//! loads/stores, block transfers, branches, `BX`/`BLX`, `SWI`, ARMv6 media and DSP instructions,
//! exclusive accesses, VFPv2, CP15 thread ID and user-mode status registers. Thumb-1 (ARMv6K) is supported through
//! [`decode_thumb`]. Not yet implemented: parallel add/subtract, VFP scalar moves, CPU exceptions and timing. Unsupported words decode to `UnsupportedInstruction`, never to a guess.

pub mod cpu;
pub mod decode;
pub mod memory;
pub mod thumb;
pub mod vfp;

#[cfg(test)]
mod testprograms;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod thumb_programs;

pub use cpu::{Cpu, DecodeCache, StepEvent, TraceHit};
pub use decode::{Condition, Decoded, Inst, decode};
pub use memory::{FlatMemory, Memory};
pub use thumb::decode_thumb;
pub use vfp::Vfp;
