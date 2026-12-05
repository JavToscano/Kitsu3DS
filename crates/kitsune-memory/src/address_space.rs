use crate::{Memory, PAGE_SIZE};
use kitsune_errors::{ErrorKind, KitsuneError, Result};
use std::ops::BitOr;

const PAGE_COUNT: usize = 1 << 20;
const PAGE: usize = PAGE_SIZE as usize;

/// Page permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Perm(u8);

impl Perm {
    /// No access.
    pub const NONE: Perm = Perm(0);
    /// Readable.
    pub const R: Perm = Perm(1);
    /// Writable.
    pub const W: Perm = Perm(2);
    /// Executable.
    pub const X: Perm = Perm(4);
    /// Read and write.
    pub const RW: Perm = Perm(3);
    /// Read and execute.
    pub const RX: Perm = Perm(5);

    /// Whether every permission in `other` is granted.
    pub fn contains(self, other: Perm) -> bool {
        self.0 & other.0 == other.0
    }
}

impl BitOr for Perm {
    type Output = Perm;
    fn bitor(self, rhs: Perm) -> Perm {
        Perm(self.0 | rhs.0)
    }
}

impl std::fmt::Display for Perm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let c = |p: Perm, ch: char| if self.contains(p) { ch } else { '-' };
        write!(
            f,
            "{}{}{}",
            c(Perm::R, 'r'),
            c(Perm::W, 'w'),
            c(Perm::X, 'x')
        )
    }
}

/// A run of mapped pages with identical permissions, for diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    /// First address.
    pub start: u32,
    /// Size in bytes.
    pub size: u64,
    /// Permissions.
    pub perm: Perm,
}

struct Page {
    data: Box<[u8; PAGE]>,
    perm: Perm,
}

/// A 32-bit paged address space with per-page permissions.
pub struct AddressSpace {
    pages: Vec<Option<Page>>,
    watched: Vec<u32>,
    watch_log: Vec<WatchHit>,
    code_epoch: u64,
    /// Addresses whose reads are logged (debugging aid), and the log.
    read_watched: Vec<u32>,
    read_log: std::cell::RefCell<Vec<WatchHit>>,
    /// Guest program counter, link register and stack pointer of the instruction that is about to
    /// execute, so a watch hit can be attributed to it without single-stepping.
    current_pc: u32,
    current_lr: u32,
    current_sp: u32,
    /// While set, every guest write first records the bytes it replaces (address, old value),
    /// so a caller can tell whether a stretch of execution left memory as it found it.
    journal: Option<Vec<(u32, u8)>>,
    /// Whether guest writes have anything to report: a watched address or the journal.
    observing: bool,
}

/// Most bytes the write journal holds; past it the journal reports memory as changed.
const JOURNAL_LIMIT: usize = 1 << 16;

/// A write that touched a watched address (a debugging aid).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchHit {
    /// The watched address that was written.
    pub watched: u32,
    /// Address of the write.
    pub address: u32,
    /// The bytes written.
    pub bytes: Vec<u8>,
    /// Program counter of the instruction that made the access.
    pub pc: u32,
    /// Link register when it made the access.
    pub lr: u32,
    /// Stack pointer when it made the access.
    pub sp: u32,
}

impl Default for AddressSpace {
    fn default() -> Self {
        Self::new()
    }
}

fn api_error(msg: &str) -> KitsuneError {
    KitsuneError::new(ErrorKind::InternalError, msg.to_string())
}

fn fault(what: &str, address: u32) -> KitsuneError {
    KitsuneError::new(ErrorKind::InvalidMemoryAccess, what.to_string())
        .with_context("address", format!("{address:#010x}"))
}

#[cold]
#[inline(never)]
fn page_error(perm: Option<Perm>, address: u32, what: &str) -> KitsuneError {
    match perm {
        None => fault(&format!("{what} of unmapped memory"), address),
        Some(perm) => fault(
            &format!("{what} denied by page permissions ({perm})"),
            address,
        ),
    }
}

impl AddressSpace {
    /// Creates an empty address space.
    pub fn new() -> Self {
        let mut pages = Vec::new();
        pages.resize_with(PAGE_COUNT, || None);
        Self {
            pages,
            watched: Vec::new(),
            watch_log: Vec::new(),
            code_epoch: 0,
            read_watched: Vec::new(),
            journal: None,
            observing: false,
            read_log: std::cell::RefCell::new(Vec::new()),
            current_pc: 0,
            current_lr: 0,
            current_sp: 0,
        }
    }

    /// Writes every mapped page (index, permissions and content) to a snapshot. Pages that are
    /// entirely zero are stored without their content.
    pub fn save_state(&self, w: &mut crate::state::Writer) {
        let mapped = self.pages.iter().filter(|p| p.is_some()).count();
        w.put(&(mapped as u64));
        for (index, page) in self.pages.iter().enumerate() {
            let Some(page) = page else { continue };
            w.put(&(index as u32));
            w.put(&page.perm.0);
            let zero = page.data.iter().all(|&b| b == 0);
            w.put(&zero);
            if !zero {
                w.bytes(&page.data[..]);
            }
        }
    }

    /// Replaces every mapping with the ones in a snapshot written by
    /// [`save_state`](Self::save_state). Watches are kept.
    pub fn load_state(&mut self, r: &mut crate::state::Reader<'_>) -> Result<()> {
        let mapped: u64 = r.get()?;
        let mut pages = Vec::new();
        pages.resize_with(PAGE_COUNT, || None);
        for _ in 0..mapped {
            let index = r.get::<u32>()? as usize;
            let perm = Perm(r.get::<u8>()? & 7);
            let mut data = Box::new([0u8; PAGE]);
            if !r.get::<bool>()? {
                data.copy_from_slice(r.bytes(PAGE)?);
            }
            *pages
                .get_mut(index)
                .ok_or_else(|| crate::state::invalid("page index"))? = Some(Page { data, perm });
        }
        self.pages = pages;
        self.code_epoch += 1;
        Ok(())
    }

    /// Starts recording guest writes that overlap `address` (a debugging aid; see
    /// [`take_watch_hits`](Self::take_watch_hits)).
    pub fn watch(&mut self, address: u32) {
        self.watched.push(address);
        self.observing = true;
    }

    /// Starts (or restarts) the write journal: from now on every guest write records the bytes
    /// it replaces, until [`end_journal`](Self::end_journal).
    pub fn begin_journal(&mut self) {
        let mut journal = self.journal.take().unwrap_or_default();
        journal.clear();
        self.journal = Some(journal);
        self.observing = true;
    }

    /// Stops the write journal.
    pub fn end_journal(&mut self) {
        self.journal = None;
        self.observing = !self.watched.is_empty();
    }

    /// Whether every byte written since [`begin_journal`](Self::begin_journal) holds the value it
    /// had then. `false` when the journal is off or overflowed.
    pub fn journal_restored(&mut self) -> bool {
        let Some(mut journal) = self.journal.take() else {
            return false;
        };
        // The first entry of an address is its value when the journal started; the sort is
        // stable, so that entry stays first among its equals.
        let mut sorted = journal.clone();
        sorted.sort_by_key(|&(address, _)| address);
        let mut restored = journal.len() < JOURNAL_LIMIT;
        let mut last = None;
        for &(address, old) in &sorted {
            if !restored {
                break;
            }
            if last != Some(address) {
                last = Some(address);
                restored = self.pages[(address / PAGE_SIZE) as usize]
                    .as_ref()
                    .is_some_and(|p| p.data[(address % PAGE_SIZE) as usize] == old);
            }
        }
        journal.truncate(JOURNAL_LIMIT);
        self.journal = Some(journal);
        restored
    }

    /// Logs every guest read that covers `address` (debugging aid); the hits come out through
    /// [`take_watch_hits`](Self::take_watch_hits) with empty `bytes`.
    pub fn watch_reads(&mut self, address: u32) {
        self.read_watched.push(address);
    }

    /// Whether any address is being watched.
    pub fn is_watching(&self) -> bool {
        !self.watched.is_empty() || !self.read_watched.is_empty()
    }

    /// Whether any write to a watched address is waiting to be collected.
    pub fn has_watch_hits(&self) -> bool {
        !self.watch_log.is_empty() || !self.read_log.borrow().is_empty()
    }

    /// Takes the recorded writes to watched addresses.
    pub fn take_watch_hits(&mut self) -> Vec<WatchHit> {
        let mut hits = std::mem::take(&mut self.watch_log);
        hits.append(&mut self.read_log.borrow_mut());
        hits
    }

    #[cold]
    #[inline(never)]
    fn note_write(&mut self, address: u32, bytes: &[u8]) {
        if let Some(mut journal) = self.journal.take() {
            if journal.len() < JOURNAL_LIMIT {
                for i in 0..bytes.len() as u32 {
                    let a = address.wrapping_add(i);
                    if let Some(p) = &self.pages[(a / PAGE_SIZE) as usize] {
                        journal.push((a, p.data[(a % PAGE_SIZE) as usize]));
                    }
                }
            }
            self.journal = Some(journal);
        }
        let end = address.wrapping_add(bytes.len() as u32);
        for &w in &self.watched {
            if w >= address && w < end {
                self.watch_log.push(WatchHit {
                    watched: w,
                    address,
                    bytes: bytes.to_vec(),
                    pc: self.current_pc,
                    lr: self.current_lr,
                    sp: self.current_sp,
                });
            }
        }
    }

    fn check_range(address: u32, size: u32) -> Result<(usize, usize)> {
        if !address.is_multiple_of(PAGE_SIZE) || !size.is_multiple_of(PAGE_SIZE) || size == 0 {
            return Err(api_error("mappings must be non-empty and page-aligned"));
        }
        let end = u64::from(address) + u64::from(size);
        if end > 1 << 32 {
            return Err(api_error("mapping exceeds the 32-bit address space"));
        }
        Ok((
            (address / PAGE_SIZE) as usize,
            (end / u64::from(PAGE_SIZE)) as usize,
        ))
    }

    /// Maps `size` zero-filled bytes at `address`.
    pub fn map_zeroed(&mut self, address: u32, size: u32, perm: Perm) -> Result<()> {
        self.code_epoch += 1;
        let (first, end) = Self::check_range(address, size)?;
        if self.pages[first..end].iter().any(Option::is_some) {
            return Err(api_error("mapping overlaps an existing mapping")
                .with_context("address", format!("{address:#010x}")));
        }
        for p in &mut self.pages[first..end] {
            *p = Some(Page {
                data: Box::new([0; PAGE]),
                perm,
            });
        }
        Ok(())
    }

    /// Maps `size` bytes at `address`, initialised from `bytes` and zero-padded.
    pub fn map_bytes(&mut self, address: u32, size: u32, bytes: &[u8], perm: Perm) -> Result<()> {
        self.code_epoch += 1;
        if bytes.len() as u64 > u64::from(size) {
            return Err(api_error("initial data is larger than the mapping"));
        }
        self.map_zeroed(address, size, perm)?;
        let (first, _) = Self::check_range(address, size)?;
        for (i, chunk) in bytes.chunks(PAGE).enumerate() {
            if let Some(p) = &mut self.pages[first + i] {
                p.data[..chunk.len()].copy_from_slice(chunk);
            }
        }
        Ok(())
    }

    /// Unmaps a range (pages that are not mapped are ignored).
    pub fn unmap(&mut self, address: u32, size: u32) -> Result<()> {
        self.code_epoch += 1;
        let (first, end) = Self::check_range(address, size)?;
        for p in &mut self.pages[first..end] {
            *p = None;
        }
        Ok(())
    }

    /// Moves the fully mapped range at `from` to the unmapped range at `to`, giving it `perm`.
    /// The source range is left unmapped. Nothing changes on error.
    pub fn move_range(&mut self, from: u32, to: u32, size: u32, perm: Perm) -> Result<()> {
        let (src, src_end) = Self::check_range(from, size)?;
        let (dst, dst_end) = Self::check_range(to, size)?;
        if src < dst_end && dst < src_end {
            return Err(api_error("source and destination ranges overlap"));
        }
        if self.pages[src..src_end].iter().any(Option::is_none) {
            return Err(api_error("source range is not fully mapped"));
        }
        if self.pages[dst..dst_end].iter().any(Option::is_some) {
            return Err(api_error("destination range overlaps an existing mapping"));
        }
        self.code_epoch += 1;
        for i in 0..src_end - src {
            let mut page = self.pages[src + i].take();
            if let Some(p) = &mut page {
                p.perm = perm;
            }
            self.pages[dst + i] = page;
        }
        Ok(())
    }

    /// Changes permissions on a fully mapped range.
    pub fn protect(&mut self, address: u32, size: u32, perm: Perm) -> Result<()> {
        self.code_epoch += 1;
        let (first, end) = Self::check_range(address, size)?;
        if self.pages[first..end].iter().any(Option::is_none) {
            return Err(api_error("protect range is not fully mapped"));
        }
        for p in self.pages[first..end].iter_mut().flatten() {
            p.perm = perm;
        }
        Ok(())
    }

    /// Mapped regions in address order, adjacent pages with equal permissions merged.
    pub fn regions(&self) -> Vec<Region> {
        let mut out: Vec<Region> = Vec::new();
        for (i, p) in self.pages.iter().enumerate() {
            let Some(p) = p else { continue };
            let start = (i * PAGE) as u32;
            match out.last_mut() {
                Some(r) if r.perm == p.perm && u64::from(r.start) + r.size == u64::from(start) => {
                    r.size += PAGE as u64
                }
                _ => out.push(Region {
                    start,
                    size: PAGE as u64,
                    perm: p.perm,
                }),
            }
        }
        out
    }

    #[inline(always)]
    fn page(&self, address: u32, need: Perm, what: &str) -> Result<&Page> {
        match &self.pages[(address / PAGE_SIZE) as usize] {
            Some(p) if p.perm.contains(need) => Ok(p),
            other => Err(page_error(other.as_ref().map(|p| p.perm), address, what)),
        }
    }

    #[inline(always)]
    fn page_mut(&mut self, address: u32) -> Result<&mut Page> {
        let index = (address / PAGE_SIZE) as usize;
        let perm = self.pages[index].as_ref().map(|p| p.perm);
        match (perm, self.pages[index].as_mut()) {
            (Some(perm), Some(p)) if perm.contains(Perm::W) => Ok(p),
            _ => Err(page_error(perm, address, "write")),
        }
    }

    /// Where the host keeps the bytes of the page that holds `address`, for a caller that
    /// reads them (or, with `write`, writes them) itself instead of through this type, as
    /// translated code does. `None` if the page is not mapped with that permission, and also
    /// when an access must not go unseen: a watch or the write journal is on, or the write
    /// would be to a page that holds code. The answer holds until the code epoch changes or
    /// a watch or the journal starts.
    pub fn host_page(&mut self, address: u32, write: bool) -> Option<*mut u8> {
        if self.observing || !self.read_watched.is_empty() {
            return None;
        }
        let page = self.pages[(address / PAGE_SIZE) as usize].as_mut()?;
        let allowed = if write {
            page.perm.contains(Perm::W) && !page.perm.contains(Perm::X)
        } else {
            page.perm.contains(Perm::R)
        };
        allowed.then_some(page.data.as_mut_ptr())
    }

    /// Whether writes are being recorded (a watched address or the journal).
    pub fn observes_writes(&self) -> bool {
        self.observing
    }

    /// Reads `len` bytes (read permission required on every page touched).
    pub fn read_bytes(&self, address: u32, len: usize) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.read_into(address, len, &mut out)?;
        Ok(out)
    }

    /// Hands `f` the `len` bytes at `address` where they are, a page's worth at a time and in
    /// order, for a caller that only looks at them. After an error `f` has had what came
    /// before it.
    pub fn read_with(&self, address: u32, len: usize, mut f: impl FnMut(&[u8])) -> Result<()> {
        let (mut a, mut left) = (address, len);
        while left > 0 {
            let off = (a % PAGE_SIZE) as usize;
            let n = (PAGE - off).min(left);
            f(&self.page(a, Perm::R, "read")?.data[off..off + n]);
            a = a.wrapping_add(n as u32);
            left -= n;
        }
        Ok(())
    }

    /// Reads `len` bytes into `out` in place of what it held, so that a caller that reads
    /// often can keep one allocation. After an error `out` holds what was read up to it.
    pub fn read_into(&self, address: u32, len: usize, out: &mut Vec<u8>) -> Result<()> {
        out.clear();
        out.reserve(len);
        let mut a = address;
        while out.len() < len {
            let off = (a % PAGE_SIZE) as usize;
            let n = (PAGE - off).min(len - out.len());
            out.extend_from_slice(&self.page(a, Perm::R, "read")?.data[off..off + n]);
            a = a.wrapping_add(n as u32);
        }
        Ok(())
    }

    /// Writes bytes (write permission required on every page touched).
    pub fn write_bytes(&mut self, address: u32, data: &[u8]) -> Result<()> {
        for (i, b) in data.iter().enumerate() {
            self.write_u8(address.wrapping_add(i as u32), *b)?;
        }
        Ok(())
    }

    /// Writes bytes ignoring page permissions (kernel-side writes into read-only pages). Every
    /// page must be mapped; nothing is written if one is not.
    pub fn kernel_write(&mut self, address: u32, data: &[u8]) -> Result<()> {
        // Check every page first so a fault writes nothing.
        let mut a = address;
        let mut left = data.len();
        while left > 0 {
            if self.pages[(a / PAGE_SIZE) as usize].is_none() {
                return Err(fault("kernel write of unmapped memory", a));
            }
            let n = (PAGE - (a % PAGE_SIZE) as usize).min(left);
            a = a.wrapping_add(n as u32);
            left -= n;
        }
        let (mut a, mut done) = (address, 0usize);
        while done < data.len() {
            let off = (a % PAGE_SIZE) as usize;
            let n = (PAGE - off).min(data.len() - done);
            if let Some(p) = &mut self.pages[(a / PAGE_SIZE) as usize] {
                if p.perm.contains(Perm::X) {
                    self.code_epoch += 1;
                }
                p.data[off..off + n].copy_from_slice(&data[done..done + n]);
            }
            a = a.wrapping_add(n as u32);
            done += n;
        }
        Ok(())
    }

    /// Describes the mapping state at `address`: `Some((base, size, perm))` for the run of
    /// equally-permissioned mapped pages containing it, or the free gap as `None` with its bounds.
    pub fn query(&self, address: u32) -> (u32, u64, Option<Perm>) {
        let page = (address / PAGE_SIZE) as usize;
        match &self.pages[page] {
            Some(p) => {
                let mut lo = page;
                while lo > 0
                    && self.pages[lo - 1]
                        .as_ref()
                        .is_some_and(|q| q.perm == p.perm)
                {
                    lo -= 1;
                }
                let mut hi = page + 1;
                while hi < PAGE_COUNT && self.pages[hi].as_ref().is_some_and(|q| q.perm == p.perm) {
                    hi += 1;
                }
                ((lo * PAGE) as u32, ((hi - lo) * PAGE) as u64, Some(p.perm))
            }
            None => {
                let mut lo = page;
                while lo > 0 && self.pages[lo - 1].is_none() {
                    lo -= 1;
                }
                let mut hi = page + 1;
                while hi < PAGE_COUNT && self.pages[hi].is_none() {
                    hi += 1;
                }
                ((lo * PAGE) as u32, ((hi - lo) * PAGE) as u64, None)
            }
        }
    }

    #[inline(always)]
    fn read_n<const N: usize>(&self, address: u32, need: Perm, what: &str) -> Result<[u8; N]> {
        if !self.read_watched.is_empty() && need == Perm::R {
            let end = address.wrapping_add(N as u32);
            for &w in &self.read_watched {
                if w >= address && w < end {
                    self.read_log.borrow_mut().push(WatchHit {
                        watched: w,
                        address,
                        bytes: Vec::new(),
                        pc: self.current_pc,
                        lr: self.current_lr,
                        sp: self.current_sp,
                    });
                }
            }
        }
        let off = (address % PAGE_SIZE) as usize;
        let mut out = [0u8; N];
        if off + N <= PAGE {
            out.copy_from_slice(&self.page(address, need, what)?.data[off..off + N]);
        } else {
            for (i, b) in out.iter_mut().enumerate() {
                let a = address.wrapping_add(i as u32);
                *b = self.page(a, need, what)?.data[(a % PAGE_SIZE) as usize];
            }
        }
        Ok(out)
    }

    #[inline(always)]
    fn write_n<const N: usize>(&mut self, address: u32, value: [u8; N]) -> Result<()> {
        if self.pages[(address / PAGE_SIZE) as usize]
            .as_ref()
            .is_some_and(|p| p.perm.contains(Perm::X))
        {
            self.code_epoch += 1;
        }
        if self.observing {
            self.note_write(address, &value);
        }
        let off = (address % PAGE_SIZE) as usize;
        if off + N <= PAGE {
            self.page_mut(address)?.data[off..off + N].copy_from_slice(&value);
            return Ok(());
        }
        // Check every page first so a faulting access writes nothing.
        for i in 0..N {
            let a = address.wrapping_add(i as u32);
            self.page(a, Perm::W, "write")?;
        }
        for (i, b) in value.iter().enumerate() {
            let a = address.wrapping_add(i as u32);
            self.page_mut(a)?.data[(a % PAGE_SIZE) as usize] = *b;
        }
        Ok(())
    }
}

impl Memory for AddressSpace {
    #[inline]
    fn code_epoch(&self) -> Option<u64> {
        Some(self.code_epoch)
    }
    #[inline]
    fn wants_cpu_state(&self) -> bool {
        !self.watched.is_empty() || !self.read_watched.is_empty()
    }
    #[inline]
    fn note_cpu_state(&mut self, pc: u32, lr: u32, sp: u32) {
        if !self.watched.is_empty() || !self.read_watched.is_empty() {
            self.current_pc = pc;
            self.current_lr = lr;
            self.current_sp = sp;
        }
    }
    #[inline]
    fn read_u8(&self, a: u32) -> Result<u8> {
        Ok(self.read_n::<1>(a, Perm::R, "read")?[0])
    }
    #[inline]
    fn read_u16(&self, a: u32) -> Result<u16> {
        Ok(u16::from_le_bytes(self.read_n(a, Perm::R, "read")?))
    }
    #[inline(always)]
    fn read_u32(&self, a: u32) -> Result<u32> {
        Ok(u32::from_le_bytes(self.read_n(a, Perm::R, "read")?))
    }
    #[inline]
    fn write_u8(&mut self, a: u32, v: u8) -> Result<()> {
        self.write_n(a, [v])
    }
    #[inline]
    fn write_u16(&mut self, a: u32, v: u16) -> Result<()> {
        self.write_n(a, v.to_le_bytes())
    }
    #[inline(always)]
    fn write_u32(&mut self, a: u32, v: u32) -> Result<()> {
        self.write_n(a, v.to_le_bytes())
    }
    #[inline]
    fn fetch_u16(&self, a: u32) -> Result<u16> {
        Ok(u16::from_le_bytes(self.read_n(
            a,
            Perm::X,
            "instruction fetch",
        )?))
    }
    #[inline]
    fn fetch_u32(&self, a: u32) -> Result<u32> {
        Ok(u32::from_le_bytes(self.read_n(
            a,
            Perm::X,
            "instruction fetch",
        )?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(r: Result<impl std::fmt::Debug>) -> ErrorKind {
        r.unwrap_err().kind()
    }

    #[test]
    fn maps_reads_and_writes() {
        let mut m = AddressSpace::new();
        m.map_bytes(0x10_0000, 0x2000, &[1, 2, 3, 4], Perm::RW)
            .unwrap();
        assert_eq!(m.read_u32(0x10_0000).unwrap(), 0x0403_0201);
        assert_eq!(m.read_u8(0x10_0001).unwrap(), 2);
        m.write_u16(0x10_0ffe, 0xBEEF).unwrap();
        assert_eq!(m.read_u16(0x10_0ffe).unwrap(), 0xBEEF);
        assert_eq!(m.read_u8(0x10_1fff).unwrap(), 0);
    }

    #[test]
    fn accesses_can_cross_pages() {
        let mut m = AddressSpace::new();
        m.map_zeroed(0x1000, 0x2000, Perm::RW).unwrap();
        m.write_u32(0x1ffe, 0xAABB_CCDD).unwrap();
        assert_eq!(m.read_u32(0x1ffe).unwrap(), 0xAABB_CCDD);
        assert_eq!(m.read_u8(0x2000).unwrap(), 0xBB);
    }

    #[test]
    fn faults_are_reported_with_the_address() {
        let mut m = AddressSpace::new();
        m.map_zeroed(0x1000, 0x1000, Perm::R).unwrap();
        assert_eq!(kind(m.read_u8(0x5000)), ErrorKind::InvalidMemoryAccess);
        assert_eq!(
            kind(m.write_u8(0x1000, 1)),
            ErrorKind::InvalidMemoryAccess,
            "read-only page"
        );
        let e = m.fetch_u32(0x1000).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidMemoryAccess);
        assert!(e.to_string().contains("0x00001000"));
    }

    #[test]
    fn a_faulting_cross_page_write_changes_nothing() {
        let mut m = AddressSpace::new();
        m.map_zeroed(0x1000, 0x1000, Perm::RW).unwrap();
        m.map_zeroed(0x2000, 0x1000, Perm::R).unwrap();
        assert!(m.write_u32(0x1ffe, 0xFFFF_FFFF).is_err());
        assert_eq!(m.read_u16(0x1ffe).unwrap(), 0);
    }

    #[test]
    fn execute_permission_is_enforced_for_fetches() {
        let mut m = AddressSpace::new();
        m.map_bytes(0x1000, 0x1000, &[0x78, 0x56, 0x34, 0x12], Perm::RX)
            .unwrap();
        assert_eq!(m.fetch_u32(0x1000).unwrap(), 0x1234_5678);
        m.protect(0x1000, 0x1000, Perm::RW).unwrap();
        assert!(m.fetch_u32(0x1000).is_err());
    }

    #[test]
    fn thumb_fetches_need_execute_permission_too() {
        let mut m = AddressSpace::new();
        m.map_bytes(0x1000, 0x1000, &[0x34, 0x12], Perm::RX)
            .unwrap();
        assert_eq!(m.fetch_u16(0x1000).unwrap(), 0x1234);
        m.protect(0x1000, 0x1000, Perm::R).unwrap();
        assert!(m.fetch_u16(0x1000).is_err());
    }

    #[test]
    fn mapping_misuse_is_rejected() {
        let mut m = AddressSpace::new();
        m.map_zeroed(0x1000, 0x1000, Perm::RW).unwrap();
        assert_eq!(
            kind(m.map_zeroed(0x1000, 0x1000, Perm::RW)),
            ErrorKind::InternalError,
            "overlap"
        );
        assert!(m.map_zeroed(0x1001, 0x1000, Perm::RW).is_err(), "unaligned");
        assert!(m.map_zeroed(0x1000, 0, Perm::RW).is_err(), "empty");
        assert!(
            m.map_zeroed(0xFFFF_F000, 0x2000, Perm::RW).is_err(),
            "past 4 GiB"
        );
        assert!(
            m.map_bytes(0x8000, 0x1000, &[0; 0x1001], Perm::RW).is_err(),
            "data too large"
        );
        assert!(
            m.protect(0x1000, 0x2000, Perm::R).is_err(),
            "partially unmapped"
        );
        m.unmap(0x1000, 0x1000).unwrap();
        assert!(m.read_u8(0x1000).is_err());
    }

    #[test]
    fn regions_merge_adjacent_pages() {
        let mut m = AddressSpace::new();
        m.map_zeroed(0x1000, 0x2000, Perm::RX).unwrap();
        m.map_zeroed(0x3000, 0x1000, Perm::RW).unwrap();
        m.map_zeroed(0x9000, 0x1000, Perm::RW).unwrap();
        let r = m.regions();
        assert_eq!(r.len(), 3);
        assert_eq!(
            (r[0].start, r[0].size, r[0].perm),
            (0x1000, 0x2000, Perm::RX)
        );
        assert_eq!(r[0].perm.to_string(), "r-x");
    }

    #[test]
    fn kernel_writes_bypass_permissions_but_need_mappings() {
        let mut m = AddressSpace::new();
        m.map_zeroed(0x1000, 0x1000, Perm::R).unwrap();
        m.kernel_write(0x1000, &[9, 8]).unwrap();
        assert_eq!(m.read_u16(0x1000).unwrap(), 0x0809);
        assert!(
            m.kernel_write(0x1ffe, &[1, 2, 3, 4]).is_err(),
            "runs into unmapped memory"
        );
        assert_eq!(m.read_u16(0x1ffe).unwrap(), 0, "nothing was written");
    }

    #[test]
    fn query_reports_mapped_runs_and_free_gaps() {
        let mut m = AddressSpace::new();
        m.map_zeroed(0x2000, 0x2000, Perm::RW).unwrap();
        assert_eq!(m.query(0x3000), (0x2000, 0x2000, Some(Perm::RW)));
        assert_eq!(m.query(0x1000), (0, 0x2000, None));
        assert_eq!(m.query(0x4000).2, None);
    }

    #[test]
    fn the_journal_tells_whether_writes_were_undone() {
        let mut m = AddressSpace::new();
        m.map_zeroed(0x1000, 0x2000, Perm::RW).unwrap();
        m.write_u32(0x1FFE, 0x1122_3344).unwrap();
        assert!(!m.journal_restored(), "no journal, no claim");
        m.begin_journal();
        assert!(m.journal_restored(), "nothing written yet");
        m.write_u32(0x1FFE, 5).unwrap(); // spans two pages
        m.write_u8(0x1800, 9).unwrap();
        assert!(!m.journal_restored());
        m.write_u8(0x1800, 0).unwrap();
        assert!(!m.journal_restored(), "the word still differs");
        m.write_u16(0x1FFE, 0x3344).unwrap();
        m.write_u16(0x2000, 0x1122).unwrap();
        assert!(
            m.journal_restored(),
            "every byte is back to its first value"
        );
        // Restarting forgets earlier writes; ending it stops the bookkeeping.
        m.write_u8(0x1800, 1).unwrap();
        m.begin_journal();
        assert!(m.journal_restored());
        m.end_journal();
        assert!(!m.journal_restored());
    }

    #[test]
    fn watched_addresses_record_overlapping_writes_only() {
        let mut m = AddressSpace::new();
        m.map_zeroed(0x1000, 0x1000, Perm::RW).unwrap();
        m.watch(0x1010);
        m.write_u32(0x1000, 1).unwrap(); // does not reach 0x1010
        m.write_u8(0x1011, 2).unwrap(); // does not include 0x1010
        assert!(!m.has_watch_hits());
        m.write_u32(0x100E, 0xAABB_CCDD).unwrap(); // covers 0x100E..0x1012
        m.write_u8(0x1010, 7).unwrap();
        let hits = m.take_watch_hits();
        assert_eq!(hits.len(), 2);
        assert_eq!(
            (hits[0].watched, hits[0].address, hits[0].bytes.clone()),
            (0x1010, 0x100E, vec![0xDD, 0xCC, 0xBB, 0xAA])
        );
        assert_eq!(hits[1].bytes, vec![7]);
        assert!(!m.has_watch_hits(), "taking the hits clears the log");
    }

    #[test]
    fn watch_hits_carry_the_cpu_state_of_the_access() {
        let mut m = AddressSpace::new();
        m.map_zeroed(0x1000, 0x1000, Perm::RW).unwrap();
        m.watch(0x1000);
        m.note_cpu_state(0x0012_3456, 0x0078_9ABC, 0x00DE_F000);
        m.write_u32(0x1000, 1).unwrap();
        let hits = m.take_watch_hits();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            (hits[0].pc, hits[0].lr, hits[0].sp),
            (0x0012_3456, 0x0078_9ABC, 0x00DE_F000)
        );
    }

    #[test]
    fn top_of_address_space_is_usable() {
        let mut m = AddressSpace::new();
        m.map_zeroed(0xFFFF_F000, 0x1000, Perm::RW).unwrap();
        m.write_u32(0xFFFF_FFFC, 7).unwrap();
        assert_eq!(m.read_u32(0xFFFF_FFFC).unwrap(), 7);
        assert!(
            m.read_u32(0xFFFF_FFFE).is_err(),
            "wraps into unmapped page 0"
        );
    }
}
