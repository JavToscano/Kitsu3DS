//! Runs the game's ARM code as host code: a run of instructions (a block) is translated to
//! ARM64 the first time execution reaches it, and from then on the processor executes the
//! translation instead of the interpreter stepping through it (docs/adr/ADR-016-native-code.md).
//!
//! The interpreter (`kitsune_arm::Cpu`) stays the definition of what an instruction does. A
//! block does the same things in the same order, runs a whole number of instructions and says
//! how many, so the same instructions run in the same time slices either way and a saved state
//! does not depend on which of the two ran it. Instructions the translator does not know are
//! run by the interpreter from inside the block.
//!
//! Only ARM64 hosts are translated for (Android devices and the development Mac); elsewhere
//! [`Jit::new`] gives nothing and the interpreter runs alone.

mod arena;
mod asm;
mod translate;

#[cfg(test)]
mod tests;

use arena::Arena;
use kitsune_arm::{Cpu, DecodeCache, Decoded, StepEvent};
use kitsune_errors::{KitsuneError, Result};
use kitsune_memory::{AddressSpace, Memory};
use translate::{DONE, FAILED, LEFT, SVC, outcome};

/// Most instructions in a block.
const MAX_BLOCK: usize = 48;
/// Room for translated code, in instructions (16 MiB).
const ARENA_WORDS: usize = 4 << 20;
/// Blocks are found by the address of their first instruction, in a table of this many places
/// that holds their numbers.
const TABLE: usize = 1 << 20;
/// "No block" in the table.
const NONE: u32 = u32::MAX;

/// What translated code is given besides the `Cpu`. The helpers' addresses come first, at the
/// offsets in [`translate::helper`].
#[repr(C)]
struct Ctx {
    helpers: [usize; 7],
    mem: *mut AddressSpace,
    /// The running block's instructions and the address of the first.
    insts: *const Decoded,
    pc: u32,
    /// The supervisor call a block stopped at.
    svc: u32,
    /// The code epoch when the block was entered.
    epoch: u64,
    error: Option<KitsuneError>,
}

/// Runs instruction `index` of the running block in the interpreter. Answers 0 to go on with
/// the next one, or the block's outcome.
extern "C" fn interpret(cpu: *mut Cpu, ctx: *mut Ctx, index: u32) -> u32 {
    // SAFETY: translated code passes the pointers it was entered with ([`Jit::enter`]): a
    // `Cpu`, a context and, in it, a memory, all distinct, alive and borrowed by nobody else
    // while the block runs; `index` is below the length of `insts`, which the block was
    // translated from.
    let (cpu, ctx) = unsafe { (&mut *cpu, &mut *ctx) };
    // SAFETY: as above.
    let (mem, d) = unsafe { (&mut *ctx.mem, *ctx.insts.add(index as usize)) };
    let pc = ctx.pc.wrapping_add(4 * index);
    cpu.regs[15] = pc;
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        cpu.execute_decoded(mem, pc, d)
    }));
    match ran {
        Ok(Ok(StepEvent::Executed)) => {
            let follows = cpu.regs[15] == pc.wrapping_add(4)
                && !cpu.thumb
                && mem.code_epoch() == Some(ctx.epoch);
            if follows { 0 } else { outcome(index + 1, LEFT) }
        }
        Ok(Ok(StepEvent::Svc(n))) => {
            ctx.svc = n;
            outcome(index + 1, SVC)
        }
        Ok(Err(e)) => {
            ctx.error = Some(e);
            cpu.regs[15] = pc;
            outcome(index, FAILED)
        }
        Err(_) => {
            ctx.error = Some(KitsuneError::new(
                kitsune_errors::ErrorKind::RecompilationFailed,
                "the interpreter panicked inside translated code",
            ));
            cpu.regs[15] = pc;
            outcome(index, FAILED)
        }
    }
}

/// A read for translated code: the value, or bit 32 set if it failed (the error is then in the
/// context).
fn read(ctx: *mut Ctx, f: impl FnOnce(&AddressSpace) -> Result<u32>) -> u64 {
    // SAFETY: translated code passes the context it was entered with; see `interpret`.
    let ctx = unsafe { &mut *ctx };
    // SAFETY: as above.
    match f(unsafe { &*ctx.mem }) {
        Ok(v) => u64::from(v),
        Err(e) => {
            ctx.error = Some(e);
            1 << 32
        }
    }
}

extern "C" fn read8(ctx: *mut Ctx, address: u32) -> u64 {
    read(ctx, |m| m.read_u8(address).map(u32::from))
}

extern "C" fn read16(ctx: *mut Ctx, address: u32) -> u64 {
    read(ctx, |m| m.read_u16(address).map(u32::from))
}

extern "C" fn read32(ctx: *mut Ctx, address: u32) -> u64 {
    read(ctx, |m| m.read_u32(address))
}

/// A write for translated code: 0, or one of the answers in [`translate`].
fn write(ctx: *mut Ctx, f: impl FnOnce(&mut AddressSpace) -> Result<()>) -> u32 {
    // SAFETY: translated code passes the context it was entered with; see `interpret`.
    let ctx = unsafe { &mut *ctx };
    // SAFETY: as above.
    let mem = unsafe { &mut *ctx.mem };
    match f(mem) {
        Ok(()) if mem.code_epoch() == Some(ctx.epoch) => 0,
        Ok(()) => translate::WRITE_CHANGED_CODE,
        Err(e) => {
            ctx.error = Some(e);
            translate::WRITE_FAILED
        }
    }
}

extern "C" fn write8(ctx: *mut Ctx, address: u32, value: u32) -> u32 {
    write(ctx, |m| m.write_u8(address, value as u8))
}

extern "C" fn write16(ctx: *mut Ctx, address: u32, value: u32) -> u32 {
    write(ctx, |m| m.write_u16(address, value as u16))
}

extern "C" fn write32(ctx: *mut Ctx, address: u32, value: u32) -> u32 {
    write(ctx, |m| m.write_u32(address, value))
}

/// A translated block.
struct Block {
    pc: u32,
    /// The code epoch its words were last checked against memory in.
    epoch: u64,
    /// The instruction words it was translated from.
    words: Vec<u32>,
    insts: Vec<Decoded>,
    /// Where its code starts in the arena.
    code: usize,
}

/// How much translated code has run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Instructions run inside blocks.
    pub translated: u64,
    /// Instructions the interpreter ran outside any block.
    pub interpreted: u64,
    /// Blocks translated.
    pub blocks: u64,
}

/// The translator and the code it has made.
pub struct Jit {
    arena: Arena,
    /// Where the way into translated code and the way out of it are in the arena.
    entry: usize,
    exit: usize,
    /// Where the first block starts.
    first: usize,
    table: Vec<u32>,
    blocks: Vec<Block>,
    /// Counters, for whoever asks.
    pub stats: Stats,
}

// SAFETY: the arena's mapping belongs to this value alone and is only touched through it; it
// can move to another thread like any owned buffer. (On Apple's systems which of writing and
// executing is allowed is per thread, and every write switches it for itself.)
unsafe impl Send for Jit {}

impl Jit {
    /// A translator, or `None` where there is nothing to translate for or executable memory
    /// is refused.
    pub fn new() -> Option<Self> {
        if !translate::layout_fits() {
            return None;
        }
        let mut arena = Arena::new(ARENA_WORDS)?;
        // The way in: keep the registers the translated code uses, then jump to the block.
        // The way out: put them back and return what the block left in w0.
        let mut a = asm::Asm::default();
        a.push_pair(29, 30, 48);
        a.store_pair(19, 20, 16);
        a.store_pair(21, 22, 32);
        a.mov_x(19, 0);
        a.mov_x(20, 1);
        a.br(2);
        let exit = a.here();
        a.load_pair(21, 22, 32);
        a.load_pair(19, 20, 16);
        a.pop_pair(29, 30, 48);
        a.ret();
        let entry = arena.push(&a.code)?;
        Some(Self {
            first: arena.used(),
            arena,
            entry,
            exit: entry + exit,
            table: vec![NONE; TABLE],
            blocks: Vec::new(),
            stats: Stats::default(),
        })
    }

    /// Forgets every block: for when memory was replaced without its code epoch telling (a
    /// state was loaded).
    pub fn clear(&mut self) {
        self.arena.truncate(self.first);
        self.table.fill(NONE);
        self.blocks.clear();
    }

    /// Runs the block whose code starts at `code`. Returns its outcome.
    fn enter(&self, cpu: &mut Cpu, ctx: &mut Ctx, code: usize) -> u32 {
        #[cfg(target_arch = "aarch64")]
        {
            type Entry = extern "C" fn(*mut Cpu, *mut Ctx, *const u32) -> u32;
            // SAFETY: `entry` is the start of the code `new` assembled, which follows the C
            // calling convention for these three arguments and returns in w0; `code` is the
            // start of a block translated for this arena, which ends by jumping to that code's
            // way out. The block reaches the `Cpu`, the context and the memory in it only
            // through these pointers, which stay valid and otherwise unused for the call.
            unsafe {
                let entry: Entry = std::mem::transmute(self.arena.address(self.entry));
                entry(cpu, ctx, self.arena.address(code))
            }
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = (cpu, ctx, code, self.entry);
            unreachable!("no translator exists on this host")
        }
    }

    /// The number of the block that starts at `pc`, translated now if it has to be. `None` if
    /// no block can start there.
    fn block(&mut self, pc: u32, mem: &AddressSpace, epoch: u64) -> Option<usize> {
        let place = (pc >> 2) as usize & (TABLE - 1);
        let number = self.table[place] as usize;
        if let Some(b) = self.blocks.get_mut(number)
            && b.pc == pc
        {
            if b.epoch == epoch {
                return Some(number);
            }
            // Code somewhere changed: the block stands if its own words did not.
            let same = b
                .words
                .iter()
                .enumerate()
                .all(|(i, w)| mem.fetch_u32(pc.wrapping_add(4 * i as u32)).ok() == Some(*w));
            if same {
                b.epoch = epoch;
                return Some(number);
            }
        }
        let (mut words, mut insts) = (Vec::new(), Vec::new());
        while insts.len() < MAX_BLOCK {
            let at = pc.wrapping_add(4 * insts.len() as u32);
            let Ok(word) = mem.fetch_u32(at) else { break };
            let Ok(d) = kitsune_arm::decode(word) else {
                break;
            };
            words.push(word);
            insts.push(d);
            if translate::ends_block(&d.inst) {
                break;
            }
        }
        if insts.is_empty() {
            return None;
        }
        let mut code = translate::translate(pc, &insts, self.arena.used(), self.exit);
        if !self.arena.fits(code.len()) {
            // Full: start over. Nothing is running in it now.
            self.clear();
            code = translate::translate(pc, &insts, self.arena.used(), self.exit);
        }
        let code = self.arena.push(&code)?;
        self.stats.blocks += 1;
        let block = Block {
            pc,
            epoch,
            words,
            insts,
            code,
        };
        // A block whose place another took, or whose words changed, gives up its number.
        let number = match self.blocks.get_mut(number) {
            Some(old) if self.table[place] as usize == number => {
                *old = block;
                number
            }
            _ => {
                self.blocks.push(block);
                self.blocks.len() - 1
            }
        };
        self.table[place] = number as u32;
        Some(number)
    }

    /// Like [`Cpu::run_steps`], and leaving the same state behind: executes up to `limit`
    /// instructions, stopping early after a supervisor call; returns how many ran and the
    /// call's number if that is why it stopped.
    pub fn run_steps(
        &mut self,
        cpu: &mut Cpu,
        mem: &mut AddressSpace,
        cache: &mut DecodeCache,
        limit: u64,
    ) -> (u64, Result<Option<u32>>) {
        // The debugging aids look at every instruction: the interpreter serves them.
        if !cache.trace_pcs.is_empty() || cache.coverage.is_some() || mem.wants_cpu_state() {
            return cpu.run_steps(mem, cache, limit);
        }
        let mut ctx = Ctx {
            helpers: [
                interpret as *const () as usize,
                read8 as *const () as usize,
                read16 as *const () as usize,
                read32 as *const () as usize,
                write8 as *const () as usize,
                write16 as *const () as usize,
                write32 as *const () as usize,
            ],
            mem: std::ptr::null_mut(),
            insts: std::ptr::null(),
            pc: 0,
            svc: 0,
            epoch: 0,
            error: None,
        };
        let mut done = 0;
        while done < limit {
            let epoch = mem.code_epoch().unwrap_or(0);
            let place = if cpu.thumb {
                None
            } else {
                self.block(cpu.regs[15], mem, epoch)
            };
            let fits = place
                .and_then(|p| self.blocks.get(p))
                .filter(|b| done + b.insts.len() as u64 <= limit);
            let Some(block) = fits else {
                // Thumb code, no block here, or one longer than what is left of the slice.
                let (n, result) = cpu.run_steps(mem, cache, 1);
                done += n;
                self.stats.interpreted += n;
                match result {
                    Ok(None) => continue,
                    other => return (done, other),
                }
            };
            ctx.mem = mem;
            ctx.insts = block.insts.as_ptr();
            ctx.pc = block.pc;
            ctx.epoch = epoch;
            let out = self.enter(cpu, &mut ctx, block.code);
            let count = u64::from(out >> 8);
            done += count;
            self.stats.translated += count;
            match out & 0xFF {
                DONE | LEFT => {}
                SVC => return (done, Ok(Some(ctx.svc))),
                _ => {
                    let error = ctx.error.take().unwrap_or_else(|| {
                        KitsuneError::new(
                            kitsune_errors::ErrorKind::RecompilationFailed,
                            "translated code failed without saying why",
                        )
                    });
                    return (done, Err(error));
                }
            }
        }
        (done, Ok(None))
    }
}
