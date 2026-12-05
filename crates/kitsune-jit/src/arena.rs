//! Memory the host can execute, filled with translated code.
//!
//! One anonymous mapping, asked for readable, writable and executable. On Apple's systems such a
//! mapping is writable or executable for a thread, never both, and the thread switches it; on
//! Linux and Android it is both at once. After writing, the processor's instruction cache is told
//! to forget what it held for those addresses.

use std::ffi::c_void;

#[cfg(unix)]
unsafe extern "C" {
    fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
}

#[cfg(target_vendor = "apple")]
unsafe extern "C" {
    fn pthread_jit_write_protect_np(enabled: i32);
    fn sys_icache_invalidate(start: *mut c_void, len: usize);
}

const PROT_READ_WRITE_EXEC: i32 = 1 | 2 | 4;
#[cfg(target_vendor = "apple")]
const MAP_FLAGS: i32 = 0x0002 | 0x1000 | 0x0800; // private, anonymous, for translated code
#[cfg(not(target_vendor = "apple"))]
const MAP_FLAGS: i32 = 0x02 | 0x20; // private, anonymous

/// An executable mapping and how much of it is used.
pub struct Arena {
    base: *mut u32,
    /// Capacity in instructions.
    words: usize,
    /// Instructions written.
    used: usize,
}

impl Arena {
    /// Maps room for `words` instructions, or `None` if the system refuses.
    pub fn new(words: usize) -> Option<Self> {
        #[cfg(all(unix, target_arch = "aarch64"))]
        {
            // SAFETY: a fresh anonymous mapping at an address the system chooses; nothing else
            // refers to it, and the result is checked before use.
            let base = unsafe {
                mmap(
                    std::ptr::null_mut(),
                    words * 4,
                    PROT_READ_WRITE_EXEC,
                    MAP_FLAGS,
                    -1,
                    0,
                )
            };
            if base as isize == -1 || base.is_null() {
                return None;
            }
            Some(Self {
                base: base.cast(),
                words,
                used: 0,
            })
        }
        #[cfg(not(all(unix, target_arch = "aarch64")))]
        {
            let _ = (words, PROT_READ_WRITE_EXEC, MAP_FLAGS);
            None
        }
    }

    /// Instructions written so far: where the next piece of code will start.
    pub fn used(&self) -> usize {
        self.used
    }

    /// Whether `words` more instructions fit.
    pub fn fits(&self, words: usize) -> bool {
        self.used + words <= self.words
    }

    /// Forgets everything written after the first `keep` instructions.
    pub fn truncate(&mut self, keep: usize) {
        self.used = self.used.min(keep);
    }

    /// Appends `code` and returns the index of its first instruction, or `None` if it does not
    /// fit.
    pub fn push(&mut self, code: &[u32]) -> Option<usize> {
        if !self.fits(code.len()) {
            return None;
        }
        let at = self.used;
        // SAFETY: `at + code.len()` is within the mapping (checked above), which is ours alone
        // and writable for this thread between the two switches; `code` is a separate slice.
        // No translated code runs on this thread while it writes, and no other thread uses the
        // mapping.
        unsafe {
            #[cfg(target_vendor = "apple")]
            pthread_jit_write_protect_np(0);
            std::ptr::copy_nonoverlapping(code.as_ptr(), self.base.add(at), code.len());
            #[cfg(target_vendor = "apple")]
            pthread_jit_write_protect_np(1);
        }
        self.flush(at, code.len());
        self.used += code.len();
        Some(at)
    }

    /// Replaces the instruction at `at`, which was written before.
    pub fn patch(&mut self, at: usize, word: u32) {
        assert!(at < self.used);
        // SAFETY: `at` is inside the written part of the mapping; as for `push`, the mapping
        // is ours alone and no translated code runs while this writes.
        unsafe {
            #[cfg(target_vendor = "apple")]
            pthread_jit_write_protect_np(0);
            self.base.add(at).write(word);
            #[cfg(target_vendor = "apple")]
            pthread_jit_write_protect_np(1);
        }
        self.flush(at, 1);
    }

    /// Tells the processor that `len` instructions from `at` are new.
    fn flush(&self, at: usize, len: usize) {
        #[cfg(target_vendor = "apple")]
        // SAFETY: the range is inside the mapping; the call only drops cached instructions.
        unsafe {
            sys_icache_invalidate(self.base.add(at).cast(), len * 4);
        }
        #[cfg(all(target_arch = "aarch64", not(target_vendor = "apple")))]
        {
            // The cache line sizes are in CTR_EL0, which user code may read; cleaning the data
            // cache to the point of unification and invalidating the instruction cache are
            // allowed to user code on Linux and Android.
            let (start, end) = (
                self.base as usize + at * 4,
                self.base as usize + (at + len) * 4,
            );
            let ctr: u64;
            // SAFETY: reading a system register that user code is allowed to read; it touches
            // no memory and no flags.
            unsafe {
                std::arch::asm!("mrs {c}, ctr_el0", c = out(reg) ctr, options(nomem, nostack, preserves_flags));
            }
            let data_line = 4usize << ((ctr >> 16) & 0xF);
            let code_line = 4usize << (ctr & 0xF);
            let mut p = start & !(data_line - 1);
            while p < end {
                // SAFETY: `p` is an address inside the mapping (rounded down to a cache line,
                // which a page-aligned mapping contains); the instruction changes no memory.
                unsafe {
                    std::arch::asm!("dc cvau, {p}", p = in(reg) p, options(nostack, preserves_flags));
                }
                p += data_line;
            }
            // SAFETY: a barrier; no memory or register changes.
            unsafe {
                std::arch::asm!("dsb ish", options(nostack, preserves_flags));
            }
            let mut p = start & !(code_line - 1);
            while p < end {
                // SAFETY: as for the data cache above.
                unsafe {
                    std::arch::asm!("ic ivau, {p}", p = in(reg) p, options(nostack, preserves_flags));
                }
                p += code_line;
            }
            // SAFETY: barriers; no memory or register changes.
            unsafe {
                std::arch::asm!("dsb ish", "isb", options(nostack, preserves_flags));
            }
        }
        #[cfg(not(target_arch = "aarch64"))]
        let _ = (at, len);
    }

    /// The address of instruction `at`.
    pub fn address(&self, at: usize) -> *const u32 {
        debug_assert!(at <= self.used);
        // SAFETY: `at` is within the mapping, so the result is too.
        unsafe { self.base.add(at) }
    }
}

impl Drop for Arena {
    fn drop(&mut self) {
        #[cfg(unix)]
        // SAFETY: the mapping was made by `mmap` with this size and nothing uses it any more:
        // code in it only runs during a call that borrows the arena.
        unsafe {
            munmap(self.base.cast(), self.words * 4);
        }
    }
}
