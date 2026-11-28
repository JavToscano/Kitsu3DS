//! ARM11 (ARMv6K) instruction decoding and a reference interpreter.
//!
//! Scope of this first slice: ARM-mode data processing, multiplies, `CLZ`, single and halfword
//! loads/stores, block transfers, branches, `BX`/`BLX` and `SWI`. Not yet implemented: Thumb,
//! VFP, exclusive accesses, ARMv6 media instructions, coprocessor access, `MRS`/`MSR`, and CPU
//! exceptions. Unsupported words decode to `UnsupportedInstruction`, never to a guess.

pub mod cpu;
pub mod decode;
pub mod memory;

#[cfg(test)]
mod testprograms;
#[cfg(test)]
mod tests;

pub use cpu::{Cpu, StepEvent};
pub use decode::{Condition, Decoded, Inst, decode};
pub use memory::{FlatMemory, Memory};
