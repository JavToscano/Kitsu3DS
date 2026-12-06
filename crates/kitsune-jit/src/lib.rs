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
pub mod shader;
mod translate;

#[cfg(test)]
mod tests;

use arena::Arena;
use kitsune_arm::{Cpu, DecodeCache, Decoded, StepEvent};
use kitsune_errors::{KitsuneError, Result};
use kitsune_memory::{AddressSpace, Memory};
use std::collections::HashMap;
use translate::{DONE, FAILED, LEFT, LINK, SHORT, SVC, outcome};

/// Most instructions in a block.
const MAX_BLOCK: usize = 48;
/// Room for translated code, in instructions (16 MiB).
const ARENA_WORDS: usize = 4 << 20;
/// Blocks are found by the address of their first instruction, in a table of this many places
/// that holds their numbers.
const TABLE: usize = 1 << 20;
/// "No block" in the table.
const NONE: u32 = u32::MAX;
/// Most ways out that can be linked: their numbers travel in 24 bits.
const MAX_LINKS: usize = 1 << 24;

/// What translated code is given besides the `Cpu`. The helpers' addresses come first, at the
/// offsets in [`translate::helper`].
#[repr(C)]
struct Ctx {
    helpers: [usize; 7],
    mem: *mut AddressSpace,
    /// The pages translated code reads by itself, then those it writes by itself: for a page
    /// number, the pair at its low bits holds it and the host address of its bytes
    /// (`AddressSpace::host_page`), or no page's number. Filled by the helpers, emptied
    /// when the answers stop holding.
    pages: [[Page; translate::PAGES]; 2],
    /// Instructions left in the time slice when translated code was left.
    left_in_slice: u32,
    /// The supervisor call a block stopped at.
    svc: u32,
    /// The code epoch when the block was entered.
    epoch: u64,
    error: Option<KitsuneError>,
    /// Instructions of blocks that the interpreter ran.
    helped: u64,
}

/// A page translated code can reach by itself.
#[repr(C)]
#[derive(Clone, Copy)]
struct Page {
    number: u64,
    host: u64,
}

/// No page has this number.
const NO_PAGE: Page = Page {
    number: u64::MAX,
    host: 0,
};

const _: () = assert!(std::mem::offset_of!(Ctx, pages) == translate::PAGES_OFFSET as usize);

impl Ctx {
    /// Lets translated code reach the page of `address` by itself from now on, if it may.
    fn learn(&mut self, mem: &mut AddressSpace, address: u32, write: bool) {
        if let Some(host) = mem.host_page(address, write) {
            let number = u64::from(address >> 12);
            self.pages[usize::from(write)][number as usize % translate::PAGES] = Page {
                number,
                host: host as u64,
            };
        }
    }
}

/// Runs in the interpreter the instruction `d`, which is at `pc` and is number `index` of the
/// running block. Answers 0 to go on with the next one, or how many of the block's
/// instructions have run and why it stops ([`outcome`]).
extern "C" fn interpret(
    cpu: *mut Cpu,
    ctx: *mut Ctx,
    d: *const Decoded,
    pc: u32,
    index: u32,
) -> u32 {
    // SAFETY: translated code passes the pointers it was entered with ([`Jit::enter`]): a
    // `Cpu`, a context and, in it, a memory, all distinct, alive and borrowed by nobody else
    // while the block runs; `d` points into the instructions the block was translated from,
    // which live as long as its code can run ([`Block::insts`]).
    let (cpu, ctx, d) = unsafe { (&mut *cpu, &mut *ctx, *d) };
    // SAFETY: as above.
    let mem = unsafe { &mut *ctx.mem };
    cpu.regs[15] = pc;
    ctx.helped += 1;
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
fn read(ctx: *mut Ctx, address: u32, f: impl FnOnce(&AddressSpace) -> Result<u32>) -> u64 {
    // SAFETY: translated code passes the context it was entered with; see `interpret`.
    let ctx = unsafe { &mut *ctx };
    // SAFETY: as above.
    let mem = unsafe { &mut *ctx.mem };
    match f(mem) {
        Ok(v) => {
            ctx.learn(mem, address, false);
            u64::from(v)
        }
        Err(e) => {
            ctx.error = Some(e);
            1 << 32
        }
    }
}

extern "C" fn read8(ctx: *mut Ctx, address: u32) -> u64 {
    read(ctx, address, |m| m.read_u8(address).map(u32::from))
}

extern "C" fn read16(ctx: *mut Ctx, address: u32) -> u64 {
    read(ctx, address, |m| m.read_u16(address).map(u32::from))
}

extern "C" fn read32(ctx: *mut Ctx, address: u32) -> u64 {
    read(ctx, address, |m| m.read_u32(address))
}

/// A write for translated code: 0, or one of the answers in [`translate`].
fn write(ctx: *mut Ctx, address: u32, f: impl FnOnce(&mut AddressSpace) -> Result<()>) -> u32 {
    // SAFETY: translated code passes the context it was entered with; see `interpret`.
    let ctx = unsafe { &mut *ctx };
    // SAFETY: as above.
    let mem = unsafe { &mut *ctx.mem };
    match f(mem) {
        Ok(()) if mem.code_epoch() == Some(ctx.epoch) => {
            ctx.learn(mem, address, true);
            0
        }
        Ok(()) => translate::WRITE_CHANGED_CODE,
        Err(e) => {
            ctx.error = Some(e);
            translate::WRITE_FAILED
        }
    }
}

extern "C" fn write8(ctx: *mut Ctx, address: u32, value: u32) -> u32 {
    write(ctx, address, |m| m.write_u8(address, value as u8))
}

extern "C" fn write16(ctx: *mut Ctx, address: u32, value: u32) -> u32 {
    write(ctx, address, |m| m.write_u16(address, value as u16))
}

extern "C" fn write32(ctx: *mut Ctx, address: u32, value: u32) -> u32 {
    write(ctx, address, |m| m.write_u32(address, value))
}

/// A translated block.
struct Block {
    pc: u32,
    /// Those words decoded. Its code holds the addresses of these, so they stay where they
    /// are (a vector's contents do not move with it) until the code is discarded.
    #[allow(dead_code)]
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
    /// Instructions inside blocks that were handed to the interpreter all the same.
    pub helped: u64,
    /// Times every block was discarded (code changed somewhere, or the room ran out).
    pub discarded: u64,
    /// Nanoseconds spent translating.
    pub translating: u64,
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
    /// Every block's number by its address: what the table forgets when two share a place.
    numbers: HashMap<u32, u32>,
    blocks: Vec<Block>,
    /// The ways out of blocks that can be linked, by number: where the jump is in the arena
    /// and the address execution goes on at.
    links: Vec<(usize, u32)>,
    /// The code epoch every block and link was made in.
    epoch: u64,
    /// What translated code is given; `None` only while it runs.
    ctx: Option<Box<Ctx>>,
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
        a.push_pair(29, 30, 64);
        a.store_pair(19, 20, 16);
        a.store_pair(21, 22, 32);
        a.store_pair(23, 24, 48);
        a.mov_x(19, 0);
        a.mov_x(20, 1);
        a.mov(translate::LEFT_IN_SLICE, 3);
        a.br(2);
        let exit = a.here();
        a.str(
            translate::LEFT_IN_SLICE,
            20,
            std::mem::offset_of!(Ctx, left_in_slice) as u32,
        );
        a.load_pair(23, 24, 48);
        a.load_pair(21, 22, 32);
        a.load_pair(19, 20, 16);
        a.pop_pair(29, 30, 64);
        a.ret();
        let entry = arena.push(&a.code)?;
        Some(Self {
            first: arena.used(),
            arena,
            entry,
            exit: entry + exit,
            table: vec![NONE; TABLE],
            numbers: HashMap::new(),
            blocks: Vec::new(),
            links: Vec::new(),
            epoch: 0,
            ctx: Some(Box::new(Ctx {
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
                pages: [[NO_PAGE; translate::PAGES]; 2],
                left_in_slice: 0,
                svc: 0,
                epoch: 0,
                error: None,
                helped: 0,
            })),
            stats: Stats::default(),
        })
    }

    /// Forgets every block: for when memory was replaced without its code epoch telling (a
    /// state was loaded).
    pub fn clear(&mut self) {
        if !self.blocks.is_empty() {
            self.stats.discarded += 1;
        }
        self.arena.truncate(self.first);
        for pc in self.numbers.keys() {
            self.table[(pc >> 2) as usize & (TABLE - 1)] = NONE;
        }
        self.numbers.clear();
        self.blocks.clear();
        self.links.clear();
        if let Some(ctx) = &mut self.ctx {
            ctx.pages = [[NO_PAGE; translate::PAGES]; 2];
        }
    }

    /// [`Jit::clear`] while the context is out.
    fn clear_with(&mut self, ctx: &mut Ctx) {
        self.clear();
        ctx.pages = [[NO_PAGE; translate::PAGES]; 2];
    }

    /// Runs the block whose code starts at `code`, and those it is linked to, for at most
    /// `slice` instructions. Returns why it came back; how much of the slice is left is in
    /// the context.
    fn enter(&self, cpu: &mut Cpu, ctx: &mut Ctx, code: usize, slice: u32) -> u32 {
        #[cfg(target_arch = "aarch64")]
        {
            type Entry = extern "C" fn(*mut Cpu, *mut Ctx, *const u32, u32) -> u32;
            // SAFETY: `entry` is the start of the code `new` assembled, which follows the C
            // calling convention for these four arguments and returns in w0; `code` is the
            // start of a block translated for this arena, which ends by jumping to that code's
            // way out or to another such block. The blocks reach the `Cpu`, the context and
            // the memory in it only through these pointers, which stay valid and otherwise
            // unused for the call, and the decoded instructions they were made from, which
            // are discarded only together with all the code (`clear`).
            unsafe {
                let entry: Entry = std::mem::transmute(self.arena.address(self.entry));
                entry(cpu, ctx, self.arena.address(code), slice)
            }
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = (cpu, ctx, code, slice, self.entry);
            unreachable!("no translator exists on this host")
        }
    }

    /// The number of the block that starts at `pc`, translated now if it has to be. `None` if
    /// no block can start there. Only for the code epoch the others were made in.
    fn block(&mut self, pc: u32, mem: &AddressSpace) -> Option<usize> {
        let place = (pc >> 2) as usize & (TABLE - 1);
        let number = self.table[place] as usize;
        if self.blocks.get(number).is_some_and(|b| b.pc == pc) {
            return Some(number);
        }
        if let Some(&number) = self.numbers.get(&pc) {
            self.table[place] = number;
            return Some(number as usize);
        }
        let started = std::time::Instant::now();
        let mut insts = Vec::new();
        while insts.len() < MAX_BLOCK {
            let at = pc.wrapping_add(4 * insts.len() as u32);
            let Ok(word) = mem.fetch_u32(at) else { break };
            let Ok(d) = kitsune_arm::decode(word) else {
                break;
            };
            insts.push(d);
            if translate::ends_block(&d.inst) {
                break;
            }
        }
        if insts.is_empty() {
            return None;
        }
        let make = |jit: &Self| {
            translate::translate(
                pc,
                &insts,
                jit.arena.used(),
                jit.exit,
                jit.links.len() as u32,
            )
        };
        let mut made = make(self);
        if !self.arena.fits(made.code.len()) || self.links.len() + made.links.len() > MAX_LINKS {
            // Full: start over. Nothing is running in it now.
            self.clear();
            made = make(self);
        }
        let code = self.arena.push(&made.code)?;
        self.links
            .extend(made.links.iter().map(|&(at, to)| (code + at, to)));
        self.stats.blocks += 1;
        let number = self.blocks.len();
        self.blocks.push(Block { pc, insts, code });
        self.numbers.insert(pc, number as u32);
        self.table[place] = number as u32;
        self.stats.translating += started.elapsed().as_nanos() as u64;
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
        // So does one that sees every write (the journal of a probed slice).
        if mem.observes_writes() {
            return cpu.run_steps(mem, cache, limit);
        }
        let Some(mut ctx) = self.ctx.take() else {
            return cpu.run_steps(mem, cache, limit);
        };
        let memory: *mut AddressSpace = mem;
        if ctx.mem != memory {
            // Another memory than last time: nothing made for that one holds.
            self.clear_with(&mut ctx);
            ctx.mem = memory;
        }
        let result = self.run(cpu, mem, cache, limit, &mut ctx);
        self.ctx = Some(ctx);
        result
    }

    fn run(
        &mut self,
        cpu: &mut Cpu,
        mem: &mut AddressSpace,
        cache: &mut DecodeCache,
        limit: u64,
        ctx: &mut Ctx,
    ) -> (u64, Result<Option<u32>>) {
        let mut done = 0;
        while done < limit {
            let epoch = mem.code_epoch().unwrap_or(0);
            if epoch != self.epoch {
                // Code somewhere may have changed, which is rare once a game is running.
                // Blocks jump to each other, so they go together; what still runs is
                // translated again as it is reached.
                self.clear_with(ctx);
                self.epoch = epoch;
            }
            let block = if cpu.thumb {
                None
            } else {
                self.block(cpu.regs[15], mem)
            };
            let slice = (limit - done).min(1 << 30) as u32;
            let why = match block {
                Some(number) => {
                    ctx.epoch = epoch;
                    let why = self.enter(cpu, ctx, self.blocks[number].code, slice);
                    let ran = u64::from(slice - ctx.left_in_slice);
                    done += ran;
                    self.stats.translated += ran;
                    self.stats.helped += std::mem::take(&mut ctx.helped);
                    why
                }
                None => SHORT,
            };
            match why & 0xFF {
                DONE | LEFT => {}
                LINK => {
                    // The way out it took always leads to the same address: from now on it
                    // jumps to that block itself.
                    let (at, to) = self.links[(why >> 8) as usize];
                    if !cpu.thumb
                        && mem.code_epoch() == Some(epoch)
                        && let Some(number) = self.block(to, mem)
                    {
                        // (Translating may have started the arena over; the way out is
                        // then gone.)
                        if self.links.get((why >> 8) as usize) == Some(&(at, to)) {
                            let words = self.blocks[number].code as i64 - at as i64;
                            self.arena.patch(at, asm::jump(words));
                        }
                    }
                }
                SHORT => {
                    // Thumb code, no block here, or one longer than what is left of the
                    // slice: the interpreter takes one step, or the rest of the slice.
                    let steps = if block.is_some() { limit - done } else { 1 };
                    let (n, result) = cpu.run_steps(mem, cache, steps);
                    done += n;
                    self.stats.interpreted += n;
                    match result {
                        Ok(None) => {}
                        other => return (done, other),
                    }
                }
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
