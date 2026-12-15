//! The streaming pager's resource maps served from an arena by
//! gamingwithhomie/larp's allocator (`crates/larp-gpu/src/pager.rs`, ported)
//! in place of the title's pager (`VICTORY_PAGER_ARENA`, on by default;
//! `=0`: the title's pager as it is). Issue #138, step 2.
//!
//! **What it changes.** The title's pager gives a streamed resource's
//! chunks address ranges in two windows of 24 GiB (A, the CPU's; B, the
//! GPU's), takes pages of its pool (6.1 GiB) for them and maps those under
//! the ranges with page-mapping operations, then unmaps them at the release.
//! At the pool of the boat save that is some 122 pages a frame for the
//! resource maps, and the runtime does it with system calls
//! (`modules::xmem`). The mip levels' mappings are another path, some 105
//! pages a frame more (`VICTORY_MAP_SOURCES=1` counts both).
//!
//! Here larp's allocator serves every resource map from an arena. The arena
//! is a block of window A, taken once from the title's own block allocator
//! right after the pager's init, so its pages never reach the title's hands.
//! Pages of our own are mapped at the block once for good, and at the same
//! place in window B. A hand-out or a release maps nothing. At a hand-out
//! the GPU side is told what a mapping anew would have told it
//! (`victory_gpu::title_memory_remapped`, then `title_memory_view`): a
//! physical (GPU) chunk in both windows, a virtual (CPU) one in A, as the
//! title maps them. A release tells it nothing ([`tell`]).
//!
//! larp makes its whole arena both windows and also replaces the mip
//! levels' path (some ten thousand lines tied to its GPU layer). Here the
//! title's pager stays as it is for the mip levels, with the rest of its
//! windows and all of its pool.
//!
//! **The allocator** is larp's, as it hands out:
//! - A chunk of over 61441 bytes gets a block of its own: 64 KiB pages, a
//!   power of two of them, aligned to the block's size, from a buddy
//!   allocator over the arena's pages. The lowest free address that fits is
//!   taken.
//! - A smaller chunk gets 4 KiB slots in a small page (one 64 KiB page of 16
//!   slots). A CPU chunk and a GPU chunk never share a page.
//! - A map with a page count at +2 gives back all of its last virtual chunk
//!   but its first slots.
//!
//! The title's used count and peak are kept as its pager keeps them, under
//! its own lock. A map whose estimate does not fit under the budget is
//! refused and sets the starved flag, as the title's pager does.
//!
//! A block or an emptied small page that a storage read still writes rests
//! until the read is done (`modules::dstorage::destination_in_flight`),
//! because the title's pager holds a block from the read's enqueue to its
//! batch's poll. Every hand-out comes from free space only, so two live ones
//! cannot overlap. Every release is checked against what is live there. A
//! release that does not match is refused and said loudly.
//!
//! **The title's entries**, replaced whole
//! (`victory_loader::callhook::replace`, larp's `StreamPager` table for
//! this executable). Each keeps the title's own as it was:
//! - the pager's init (+0x1e6c110) runs, then the arena is opened;
//! - a map's hand-out (+0x14c640) comes from the arena, or goes the title's
//!   way when the arena has no room;
//! - a map's release (+0x4f8ed40) gives a map whose chunks are in the arena
//!   back to it, and any other goes the title's way;
//! - a span's encoding (+0x4ffd920) is 0 for the arena (no span of pool
//!   pages: a storage read names its destination by address), and the
//!   title's for any other address;
//! - so is the span gate (+0x4ffd8c0) at its three calls, which are
//!   retargeted rather than replaced (its first instruction reads relative
//!   to itself).
//!
//! This applies to the retail build only. Nothing is written unless every
//! entry's bytes are as expected. If the arena cannot be opened, every
//! entry goes the title's way.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use victory_loader::callhook;

use crate::modules::xmem;

/// The pager's page and a small page's slot.
const PAGE: usize = 64 << 10;
const SLOT: usize = 4 << 10;
/// The smallest chunk that gets a block of its own (the title's hand-out: a
/// chunk of 0 to 61441 bytes gets slots).
const BIG: u64 = 61442;
/// Orders of the buddy allocator: blocks of 1 to 2^MAX_ORDER pages.
const MAX_ORDER: usize = 20;

/// The title's entries replaced (larp's table for this executable): offset
/// and first bytes (pushes only, position independent).
const INIT: (usize, &[u8]) = (0x1e6_c110, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54]);
const ALLOC_MAP: (usize, &[u8]) = (0x14_c640, &[0x41, 0x56, 0x56, 0x57, 0x53]);
const FREE_MAP: (usize, &[u8]) = (0x4f8_ed40, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55]);
const SPAN_ENCODE: (usize, &[u8]) = (0x4ff_d920, &[0x41, 0x56, 0x56, 0x57, 0x53]);
/// The span gate, `fn(address) -> &page_list[page] or 0`: an address of
/// window B whose page the block allocator marked handed out (bit 63 of its
/// page-frame entry, which every page of the arena has) is named by its pool
/// page; and its three callers, one of which builds a storage request whose
/// destination is then that pool page (option 0x200000) and not the address.
const GATE: usize = 0x4ff_d8c0;
const GATE_CALLS: [usize; 3] = [0x28c_96b8, 0x28c_9760, 0x4ff_d6a1];
/// The title's block allocator, `fn(bytes) -> address in window A, or 0`
/// (`push rsi; push rdi; sub rsp, 0x28`), and its sum of the bytes asked.
const BLOCK_ALLOC: (usize, &[u8]) = (0x221_b9e0, &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28]);
const BLOCK_ASKED: usize = 0x71b_faf8;
/// The pager's lock (recursive) and the functions that take and give it.
const LOCK: usize = 0x71b_fad8;
const LOCK_FN: usize = 0x4b40;
const UNLOCK_FN: usize = 0x4d9_dab0;
/// The resource maps' used count, the pool budget (eight bytes each), the
/// starved flag (a byte) and the used count's peak.
const USED: usize = 0x98d_26d8;
const BUDGET: usize = 0x9c3_e060;
const STARVED: usize = 0x98d_26d0;
const PEAK: usize = 0x75d_db98;
/// Window A's base, the windows' size, window B's base.
const WINDOWS: [usize; 3] = [0x9e1_dac0, 0x9e1_dac8, 0x9e1_dad0];
/// The pointer to the pager's page-frame table, eight bytes a window page
/// (bit 63: a pool page is mapped there).
const PAGE_FRAMES: usize = 0x71b_fb08;

/// The arena sizes tried, the largest first: twice the pool budget rounded
/// up to a power of two, then halves, within these.
const ARENA_MAX: usize = 8 << 30;
const ARENA_MIN: usize = 1 << 30;

/// `VICTORY_PAGER_ARENA`: on unless `=0`.
fn asked() -> bool {
    !std::env::var("VICTORY_PAGER_ARENA").is_ok_and(|v| v.trim() == "0")
}

/// `VICTORY_PAGER_PENDING_BUDGET`: on unless `=0`, read once. On, a new
/// small page needs room for itself and the map's blocks not yet counted
/// ([`State::slots`]); `=0`, it is refused only with the used count at the
/// budget exactly, as before.
fn pending_budget() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("VICTORY_PAGER_PENDING_BUDGET").is_ok_and(|v| v.trim() == "0"))
}

/// The image's base once the entries are replaced.
static BASE: AtomicUsize = AtomicUsize::new(0);
/// The title's entries as they were (their prologues, then a jump back):
/// init, a map's hand-out, a map's release, a span's encoding.
static ORIGINAL: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];

/// The arena: its block of window A, the same place in window B, its length,
/// and the section and byte offset its pages are shown from.
#[derive(Clone, Copy, Debug)]
struct Arena {
    a: usize,
    b: usize,
    len: usize,
    handle: usize,
    offset: u64,
}

static ARENA: OnceLock<Arena> = OnceLock::new();

/// The A address of `[at, at + len)` if it lies in the arena, in window A or
/// window B (none before the arena is open).
pub fn arena_address(at: usize, len: usize) -> Option<usize> {
    let ar = ARENA.get()?;
    let end = at.checked_add(len)?;
    if at >= ar.a && end <= ar.a + ar.len {
        Some(at)
    } else if at >= ar.b && end <= ar.b + ar.len {
        Some(at - ar.b + ar.a)
    } else {
        None
    }
}

fn at(rva: usize) -> usize {
    BASE.load(Relaxed) + rva
}

/// The title's eight-byte global at `rva`.
fn read(rva: usize) -> u64 {
    // SAFETY: a global in the title's mapped image.
    unsafe { (at(rva) as *const u64).read_volatile() }
}

fn write(rva: usize, v: u64) {
    // SAFETY: as above, written under the title's lock where the title's
    // pager writes it so.
    unsafe { (at(rva) as *mut u64).write_volatile(v) }
}

/// The title's counts as the allocator reads and writes them: the title's
/// own globals under its lock ([`Locked`]), or a test's.
trait Title {
    fn used(&self) -> u64;
    fn set_used(&self, v: u64);
    fn budget(&self) -> u64;
    fn starve(&self);
    fn peak(&self);
}

/// The title's pager lock, held while this lives.
struct Locked;

impl Locked {
    fn take() -> Locked {
        // SAFETY: the title's lock function on its lock, as its pager calls
        // it.
        let lock: extern "system" fn(usize) = unsafe { std::mem::transmute(at(LOCK_FN)) };
        lock(at(LOCK));
        Locked
    }
}

impl Title for Locked {
    fn used(&self) -> u64 {
        read(USED)
    }
    fn set_used(&self, v: u64) {
        write(USED, v);
    }
    fn budget(&self) -> u64 {
        read(BUDGET)
    }
    fn starve(&self) {
        // SAFETY: the title's flag, a byte in its image.
        unsafe { (at(STARVED) as *mut u8).write_volatile(1) }
    }
    fn peak(&self) {
        let used = self.used();
        if read(PEAK) < used {
            write(PEAK, used);
        }
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        // SAFETY: as above.
        let unlock: extern "system" fn(usize) = unsafe { std::mem::transmute(at(UNLOCK_FN)) };
        unlock(at(LOCK));
    }
}

/// What a block was handed out for: a virtual chunk (the CPU's, mapped in
/// window A) or a physical one (the GPU's, in both windows).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Cpu,
    Gpu,
}

#[derive(Clone, Copy, Debug)]
struct Block {
    order: u8,
    kind: Kind,
}

/// A small page: whether it holds GPU chunks, and which of its 16 slots are
/// handed out.
#[derive(Clone, Copy, Debug)]
struct Small {
    gpu: bool,
    used: u16,
}

/// The longest run of free slots in a small page's bitmap: its start and
/// length.
fn longest_free(used: u16) -> (u32, u32) {
    let (mut best, mut at, mut run) = ((0, 0), 0, 0);
    for slot in 0..16 {
        if used >> slot & 1 == 0 {
            if run == 0 {
                at = slot;
            }
            run += 1;
            if run > best.1 {
                best = (at, run);
            }
        } else {
            run = 0;
        }
    }
    best
}

/// The first run of `n` free slots in a small page's bitmap.
fn first_fit(used: u16, n: u32) -> Option<u32> {
    let mask = ((1u32 << n) - 1) as u16;
    (0..=16 - n).find(|&slot| used & (mask << slot) == 0)
}

/// The buddy allocator over the arena's pages: free blocks by order, each at
/// a page aligned to its size.
struct Buddy {
    free: Vec<BTreeSet<u32>>,
}

impl Buddy {
    fn new(pages: u32) -> Buddy {
        let mut free = vec![BTreeSet::new(); MAX_ORDER + 1];
        let mut at = 0u32;
        while at < pages {
            let order = (0..=MAX_ORDER as u32)
                .rev()
                .find(|&k| at.is_multiple_of(1 << k) && at as u64 + (1u64 << k) <= pages as u64)
                .unwrap_or(0);
            free[order as usize].insert(at);
            at += 1 << order;
        }
        Buddy { free }
    }

    /// A block of 2^`order` pages: the lowest free one that fits.
    fn take(&mut self, order: usize) -> Option<u32> {
        if order > MAX_ORDER {
            return None;
        }
        let (mut k, at) =
            (order..=MAX_ORDER).filter_map(|k| Some((k, *self.free[k].first()?))).min_by_key(|&(_, at)| at)?;
        self.free[k].remove(&at);
        while k > order {
            k -= 1;
            self.free[k].insert(at + (1 << k));
        }
        Some(at)
    }

    fn give(&mut self, mut at: u32, mut order: usize) {
        if order > MAX_ORDER {
            return;
        }
        while order < MAX_ORDER {
            let buddy = at ^ (1 << order);
            if !self.free[order].remove(&buddy) {
                break;
            }
            at = at.min(buddy);
            order += 1;
        }
        self.free[order].insert(at);
    }
}

/// The order of the block for `bytes`: the power of two of pages that holds
/// them (`MAX_ORDER + 1`, which no block has, past `MAX_ORDER`).
fn order_for(bytes: u64) -> usize {
    let pages = bytes.div_ceil(PAGE as u64).max(1);
    pages
        .checked_next_power_of_two()
        .map_or(MAX_ORDER + 1, |p| (p.trailing_zeros() as usize).min(MAX_ORDER + 1))
}

/// `bytes` rounded up to 64 KiB, or None past `u64`.
fn round64k_checked(bytes: u64) -> Option<u64> {
    bytes.checked_add(0xFFFF).map(|n| n & !0xFFFF)
}

/// `bytes` rounded up to 64 KiB, the largest multiple past `u64` (never 0
/// for a size that is not).
fn round64k(bytes: u64) -> u64 {
    round64k_checked(bytes).unwrap_or(!0xFFFF)
}

/// The slots of a small chunk of `size` bytes; a chunk of no bytes takes
/// one, so that its address is its own.
fn slots_for(size: u64) -> u32 {
    size.checked_add(4095).map_or(16, |n| (n >> 12).clamp(1, 16) as u32)
}

/// Counts since the start, for the line said every few seconds.
#[derive(Clone, Copy)]
#[repr(usize)]
enum Count {
    Maps,
    Blocks,
    Slots,
    SmallPages,
    Freed,
    SmallEmptied,
    Rested,
    RefusedBudget,
    TitleWay,
    TitleFreed,
    Trims,
    Breaches,
    Len,
}

static COUNTS: [AtomicU64; Count::Len as usize] = [const { AtomicU64::new(0) }; Count::Len as usize];

fn add(c: Count, n: u64) {
    COUNTS[c as usize].fetch_add(n, Relaxed);
}

/// Something the allocator was asked that does not match what it holds:
/// said loudly (the first 64), counted.
fn breach(what: std::fmt::Arguments) {
    let n = COUNTS[Count::Breaches as usize].fetch_add(1, Relaxed);
    if n < 64 {
        tracing::error!("pager arena: {what} (an invariant of the allocator broken; {} so far)", n + 1);
    }
}

struct State {
    ar: Arena,
    pages: u32,
    buddy: Buddy,
    /// Live blocks by first page.
    blocks: BTreeMap<u32, Block>,
    /// Small pages by page, and per class (CPU 0, GPU 1) and longest free
    /// run (1 to 16) the pages that have it.
    small: BTreeMap<u32, Small>,
    runs: [[BTreeSet<u32>; 17]; 2],
    /// Blocks given back while a storage read still wrote them (first page
    /// and order): free again once it does not ([`State::settle`]).
    resting: Vec<(u32, usize)>,
    /// Ranges handed out since the GPU side was last told ([`tell`]).
    told: Vec<(usize, usize)>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    fn new(ar: Arena) -> State {
        let pages = (ar.len / PAGE) as u32;
        State {
            ar,
            pages,
            buddy: Buddy::new(pages),
            blocks: BTreeMap::new(),
            small: BTreeMap::new(),
            runs: std::array::from_fn(|_| std::array::from_fn(|_| BTreeSet::new())),
            resting: Vec::new(),
            told: Vec::new(),
        }
    }

    fn address(&self, page: u32) -> usize {
        self.ar.a.saturating_add((page as usize).saturating_mul(PAGE))
    }

    /// The arena page of `address`, if it lies in the arena (window A).
    fn page_of(&self, address: usize) -> Option<u32> {
        let off = address.checked_sub(self.ar.a)?;
        let page = u32::try_from(off / PAGE).ok()?;
        (page < self.pages).then_some(page)
    }

    /// `pages` pages from `page` hold a new chunk: noted for the GPU side
    /// ([`tell`]), in window A, and in window B for a GPU chunk.
    fn shown(&mut self, page: u32, pages: u32, gpu: bool) {
        let off = page as usize * PAGE;
        let len = pages as usize * PAGE;
        self.told.push((self.ar.a + off, len));
        if gpu {
            self.told.push((self.ar.b + off, len));
        }
    }

    /// Whether a storage read still writes the block of 2^`order` pages at
    /// `page`.
    fn written(&self, page: u32, order: usize) -> bool {
        crate::modules::dstorage::destination_in_flight(self.address(page), PAGE << order)
    }

    /// A block nothing holds any more goes back to the free ones, unless a
    /// storage read still writes it: then it rests.
    fn give(&mut self, page: u32, order: usize) {
        victory_gpu::arena_holds(self.address(page), PAGE << order, victory_gpu::ArenaHolds::Nothing);
        if self.written(page, order) {
            self.resting.push((page, order));
            add(Count::Rested, 1);
        } else {
            self.buddy.give(page, order);
        }
    }

    /// The resting blocks whose reads are done go back to the free ones.
    fn settle(&mut self) {
        let mut i = 0;
        while i < self.resting.len() {
            let (page, order) = self.resting[i];
            if self.written(page, order) {
                i += 1;
            } else {
                self.resting.swap_remove(i);
                self.buddy.give(page, order);
            }
        }
    }

    /// A block that holds `bytes`, handed out as `kind`.
    fn block(&mut self, bytes: u64, kind: Kind) -> Option<usize> {
        let order = order_for(bytes);
        let rounded = round64k_checked(bytes).filter(|&n| n != 0);
        let shown = rounded.filter(|_| order <= MAX_ORDER).and_then(|n| u32::try_from(n / PAGE as u64).ok())?;
        self.settle();
        let page = self.buddy.take(order)?;
        self.blocks.insert(page, Block { order: order as u8, kind });
        victory_gpu::arena_holds(
            self.address(page),
            PAGE << order,
            if kind == Kind::Gpu { victory_gpu::ArenaHolds::Gpu } else { victory_gpu::ArenaHolds::Cpu },
        );
        self.shown(page, shown, kind == Kind::Gpu);
        Some(self.address(page))
    }

    /// Gives back the block at `address` that was handed out as `kind` for
    /// `bytes`, or None (said) if no such block is live.
    fn unblock(&mut self, address: usize, bytes: u64, kind: Kind, what: &str) -> Option<Block> {
        let page = self.page_of(address).filter(|&p| self.address(p) == address);
        let Some((page, b)) = page.and_then(|p| Some((p, *self.blocks.get(&p)?))) else {
            breach(format_args!("{what}: {address:#x}+{bytes:#x} is no block handed out; nothing is given back"));
            return None;
        };
        if b.kind != kind || round64k_checked(bytes).is_none_or(|n| n == 0 || ((PAGE as u64) << b.order) < n) {
            breach(format_args!(
                "{what}: {address:#x}+{bytes:#x} does not match the block handed out there ({:?}, {:#x} bytes); \
                 nothing is given back",
                b.kind,
                PAGE << b.order
            ));
            return None;
        }
        self.blocks.remove(&page);
        self.give(page, b.order as usize);
        Some(b)
    }

    fn index(&mut self, page: u32, s: Small, on: bool) {
        let run = if s.used == u16::MAX { 0 } else { longest_free(s.used).1 } as usize;
        if run == 0 {
            return;
        }
        let set = &mut self.runs[usize::from(s.gpu)][run];
        if on {
            set.insert(page);
        } else {
            set.remove(&page);
        }
    }

    fn set_small(&mut self, page: u32, s: Small) {
        if let Some(old) = self.small.insert(page, s) {
            self.index(page, old, false);
        }
        self.index(page, s, true);
    }

    /// `n` slots (1 to 16) in a small page of the class, from a page that
    /// has them if any; a new page adds 64 KiB to the title's count. With
    /// `pending` (the map's blocks not yet counted), a new page only if the
    /// count, those blocks and the page fit the budget; without, unless the
    /// count stands at the budget exactly (as before).
    fn slots(&mut self, t: &impl Title, n: u32, gpu: bool, pending: Option<u64>) -> Option<Result<usize, ()>> {
        if n <= 15 {
            let found = (n as usize..=16).filter_map(|run| self.runs[usize::from(gpu)][run].first().copied()).min();
            if let Some(page) = found {
                let mut s = self.small[&page];
                let slot = first_fit(s.used, n).expect("a page indexed by its longest free run has it");
                s.used |= (((1u32 << n) - 1) as u16) << slot;
                self.set_small(page, s);
                return Some(Ok(self.address(page) + slot as usize * SLOT));
            }
        }
        // The map's estimate can share a page between its CPU and GPU slots;
        // real pages cannot, so the count could pass the budget (larp
        // 252bb4ff, #6584).
        let fits = match pending {
            Some(blocks) => blocks
                .checked_add(PAGE as u64)
                .and_then(|charge| t.used().checked_add(charge))
                .is_some_and(|next| next <= t.budget()),
            None => t.used() != t.budget(),
        };
        if !fits {
            add(Count::RefusedBudget, 1);
            return Some(Err(()));
        }
        self.settle();
        let page = self.buddy.take(0)?;
        t.set_used(t.used().saturating_add(PAGE as u64));
        self.set_small(page, Small { gpu, used: ((1u32 << n) - 1) as u16 });
        victory_gpu::arena_holds(
            self.address(page),
            PAGE,
            if gpu { victory_gpu::ArenaHolds::Gpu } else { victory_gpu::ArenaHolds::Cpu },
        );
        // The title's small pages are mapped in both windows.
        self.shown(page, 1, true);
        add(Count::SmallPages, 1);
        Some(Ok(self.address(page)))
    }

    /// Gives back `n` slots from `address`: a page handed out as a one-page
    /// block becomes a small page first, all of its slots handed out; a small
    /// page emptied goes back, and takes 64 KiB from the title's count.
    fn unslot(&mut self, t: &impl Title, address: usize, n: u32, what: &str) {
        let Some(page) = self.page_of(address) else {
            breach(format_args!("{what}: {address:#x} is outside the arena; nothing is given back"));
            return;
        };
        let slot = address.checked_sub(self.address(page)).and_then(|off| u32::try_from(off / SLOT).ok());
        let Some(slot) = slot.filter(|&s| n != 0 && address.is_multiple_of(SLOT) && s.checked_add(n).is_some_and(|e| e <= 16))
        else {
            breach(format_args!("{what}: {n} slots from {address:#x} do not lie in one small page; nothing is given back"));
            return;
        };
        if !self.small.contains_key(&page) {
            match self.blocks.get(&page) {
                Some(b) if b.order == 0 => {
                    let gpu = b.kind == Kind::Gpu;
                    self.blocks.remove(&page);
                    // Its 64 KiB stay counted, as the small page's.
                    self.set_small(page, Small { gpu, used: u16::MAX });
                }
                _ => {
                    breach(format_args!(
                        "{what}: {n} slots from {address:#x}, a page that is no small page; nothing is given back"
                    ));
                    return;
                }
            }
        }
        let mut s = self.small[&page];
        let mask = (((1u32 << n) - 1) as u16) << slot;
        if s.used & mask != mask {
            breach(format_args!(
                "{what}: {n} slots from {address:#x}, of which some were not handed out (page {:#06x}); nothing is \
                 given back",
                s.used
            ));
            return;
        }
        s.used &= !mask;
        if s.used != 0 {
            self.set_small(page, s);
            return;
        }
        self.index(page, self.small[&page], false);
        self.small.remove(&page);
        self.give(page, 0);
        t.set_used(t.used().saturating_sub(PAGE as u64));
        add(Count::SmallEmptied, 1);
    }
}

/// A chunk of a resource map, 24 bytes from +16: `{source, destination,
/// size}`; the virtual chunks first.
///
/// # Safety
/// `map` is a live resource map with at least `i + 1` chunks.
unsafe fn chunk(map: *mut u8, i: usize) -> *mut u64 {
    // SAFETY: by the contract.
    unsafe { map.add(16 + 24 * i).cast::<u64>() }
}

/// What the arena did with a map's hand-out.
enum HandOut {
    Done,
    /// Over the budget: refused, the starved flag set (as the title's pager).
    Refused,
    /// No room in the arena: the map goes the title's way.
    NoRoom,
    /// The map's sizes overflow the estimate: refused, said, nothing counted.
    Breach,
}

/// The title's estimate of a map before any hand-out: blocks by their 64
/// KiB, the slots of the small chunks (4 KiB each, summed in 32 bits) by the
/// 64 KiB pages they would fill together. None (said) when a size or a sum
/// overflows, where the title's own arithmetic would wrap.
fn estimate(sizes: impl Iterator<Item = u64>) -> Option<u64> {
    let (mut slots, mut blocks) = (0u32, 0u64);
    for s in sizes {
        match s.checked_add(4095) {
            Some(n) if n < 0x10000 => {
                let Some(next) = slots.checked_add((n & 0xF000) as u32) else {
                    breach(format_args!("a resource map's small-chunk estimate overflows; it is refused"));
                    return None;
                };
                slots = next;
            }
            _ => {
                let Some(next) = round64k_checked(s).and_then(|n| blocks.checked_add(n)) else {
                    breach(format_args!("a resource map's chunk of {s:#x} bytes overflows its estimate; it is refused"));
                    return None;
                };
                blocks = next;
            }
        }
    }
    let total = slots.checked_add(0xFFFF).and_then(|n| blocks.checked_add(u64::from(n & 0xFFFF_0000)));
    if total.is_none() {
        breach(format_args!("a resource map's total estimate overflows; it is refused"));
    }
    total
}

/// A map's hand-out from the arena: every chunk gets its memory (the
/// destination of each written in the map, the map's base the first
/// chunk's), or none does.
///
/// # Safety
/// `map` is the title's resource map (`virtual_count` at +0,
/// `physical_count` at +1, the base at +8, the chunks from +16), alive and
/// the caller's for the call.
unsafe fn alloc_map(map: *mut u8) -> HandOut {
    let t = Locked::take();
    // SAFETY: the caller's.
    let (r, told) = unsafe { hand_out(&t, map, pending_budget()) };
    drop(t);
    if let Some((ar, told)) = told {
        tell(&ar, &told);
    }
    r
}

/// [`alloc_map`] with the title's counts `t` held: what it did, and the
/// ranges to tell the GPU side once the locks are given back. `pending`:
/// `VICTORY_PAGER_PENDING_BUDGET`.
///
/// # Safety
/// As [`alloc_map`].
#[allow(clippy::type_complexity)]
unsafe fn hand_out(t: &impl Title, map: *mut u8, pending: bool) -> (HandOut, Option<(Arena, Vec<(usize, usize)>)>) {
    // SAFETY: the map's header and chunks, by the contract.
    let (virtuals, physicals) = unsafe { (usize::from(map.read()), usize::from(map.add(1).read())) };
    let count = virtuals + physicals;
    // SAFETY: as above.
    let size = |i: usize| unsafe { chunk(map, i).add(2).read_unaligned() };
    let Some(total) = estimate((0..count).map(size)) else {
        return (HandOut::Breach, None);
    };
    if t.used().checked_add(total).is_none_or(|n| n > t.budget()) {
        t.starve();
        add(Count::RefusedBudget, 1);
        return (HandOut::Refused, None);
    }
    let mut g = state();
    let Some(st) = g.as_mut() else {
        return (HandOut::NoRoom, None);
    };
    // The blocks this map will add to the count once all is handed out (the
    // estimate above bounds them).
    let blocks = (0..count).map(size).filter(|&s| s >= BIG).fold(0u64, |n, s| n.saturating_add(round64k(s)));
    let pending = pending.then_some(blocks);
    let r = 'handing: {
        let mut done = 0;
        let mut refused = false;
        for i in 0..count {
            let s = size(i);
            let gpu = i >= virtuals;
            let at = if s < BIG {
                match st.slots(t, slots_for(s), gpu, pending) {
                    Some(Ok(at)) => Some(at),
                    Some(Err(())) => {
                        refused = true;
                        None
                    }
                    None => None,
                }
            } else {
                st.block(round64k(s), if gpu { Kind::Gpu } else { Kind::Cpu })
            };
            let Some(at) = at else { break };
            // SAFETY: as above.
            unsafe { chunk(map, i).add(1).write_unaligned(at as u64) };
            done += 1;
        }
        if done < count {
            // What was handed out goes back, the last first; the title's count
            // keeps only what its small pages did.
            for i in (0..done).rev() {
                let s = size(i);
                // SAFETY: as above.
                let at = unsafe { chunk(map, i).add(1).read_unaligned() } as usize;
                if s < BIG {
                    st.unslot(t, at, slots_for(s), "a refused map's hand-out back");
                } else {
                    let kind = if i >= virtuals { Kind::Gpu } else { Kind::Cpu };
                    let _ = st.unblock(at, round64k(s), kind, "a refused map's hand-out back");
                }
            }
            break 'handing if refused { HandOut::Refused } else { HandOut::NoRoom };
        }
        for i in 0..count {
            let s = size(i);
            if s >= BIG {
                t.set_used(t.used().saturating_add(round64k(s)));
                add(Count::Blocks, 1);
            } else {
                add(Count::Slots, 1);
            }
        }
        add(Count::Maps, 1);
        t.peak();
        // SAFETY: as above; the title's map takes its first chunk's address as
        // its base (whatever +24 holds when the map is empty).
        unsafe { map.add(8).cast::<u64>().write_unaligned(map.add(24).cast::<u64>().read_unaligned()) };
        HandOut::Done
    };
    let told = std::mem::take(&mut st.told);
    (r, Some((st.ar, told)))
}

/// The GPU side is told that the ranges hold new chunks, as a mapping of
/// them anew tells it (`xmem`'s `map`): what it kept of what was there goes,
/// blocks it guarded there are read-write again, and the range is a view of
/// the arena's section again. That last part matters: what it forgot takes
/// with it the view it knew there (a whole window's, the first time), and
/// with it the knowledge that windows A and B show the same pages. Without
/// it, what the CPU wrote at A never reached the copies the GPU read at B:
/// the meshes and the rooms of the boat save were missing. With none of the
/// locks held.
///
/// A release tells it nothing: the pages stay mapped, and the guards it
/// holds there are what the next hand-out opens. (Told the range was
/// unmapped, it forgot those guards while the pages stayed read-only, and
/// the next storage read into them failed with error 998, which ended the
/// title's streaming.)
fn tell(ar: &Arena, ranges: &[(usize, usize)]) {
    for &(at, len) in ranges {
        let off = if at >= ar.b { at - ar.b } else { at - ar.a };
        victory_gpu::title_memory_remapped(at, len);
        victory_gpu::title_memory_view(at, len, ar.handle, ar.offset + off as u64);
    }
}

/// A map's release to the arena: its chunks go back, but with a page count
/// at +2 the last virtual chunk keeps its first slots (as a small page), and
/// the title's loop then walks one chunk fewer from the first.
///
/// # Safety
/// As [`alloc_map`].
unsafe fn free_map(map: *mut u8) {
    let t = Locked::take();
    // SAFETY: the caller's.
    unsafe { give_back(&t, map) }
}

/// [`free_map`] with the title's counts `t` held.
///
/// # Safety
/// As [`alloc_map`].
unsafe fn give_back(t: &impl Title, map: *mut u8) {
    // SAFETY: the map's header, by the contract.
    let (mut virtuals, physicals, kept) =
        unsafe { (usize::from(map.read()), usize::from(map.add(1).read()), map.add(2).cast::<u16>().read_unaligned()) };
    // SAFETY: the map's chunks.
    let field = |i: usize, f: usize| unsafe { chunk(map, i).add(f).read_unaligned() };
    let mut g = state();
    let Some(st) = g.as_mut() else {
        breach(format_args!("a map's release to the arena before it was opened; nothing is given back"));
        return;
    };
    let first_physical = virtuals;
    if kept != 0 && virtuals != 0 {
        let i = virtuals - 1;
        trim(st, t, field(i, 1) as usize, field(i, 2), kept);
        virtuals -= 1;
    } else if kept != 0 {
        breach(format_args!("a map with a page count and no virtual chunk; the count is not read"));
    }
    for i in 0..virtuals + physicals {
        let (at, size) = (field(i, 1) as usize, field(i, 2));
        let gpu = i >= first_physical;
        if size < BIG {
            st.unslot(t, at, slots_for(size), "a map's small chunk");
            add(Count::Freed, 1);
            continue;
        }
        let Some(bytes) = round64k_checked(size) else {
            breach(format_args!("a map's chunk {at:#x}+{size:#x} has an overflowing size; nothing is given back"));
            continue;
        };
        if st.unblock(at, bytes, if gpu { Kind::Gpu } else { Kind::Cpu }, "a map's chunk").is_none() {
            continue;
        }
        t.set_used(t.used().saturating_sub(bytes));
        add(Count::Freed, 1);
    }
}

/// The trim of the chunk at `at`, `size` bytes, to its first `kept` slots:
/// the 64 KiB pages past the kept slots' go back (and leave the title's
/// count), and the kept slots' last page becomes a small page whose slots
/// past them go back.
fn trim(st: &mut State, t: &impl Title, at: usize, size: u64, kept: u16) {
    add(Count::Trims, 1);
    let keep = (u64::from(kept) << 12).wrapping_add(0xFFFF) & 0x1FFF_0000;
    // None when the size overflows or keeps more than it has.
    let gone = size.checked_add(4095).and_then(|n| (n & !0xFFFF).checked_sub(keep));
    if size >= BIG {
        let Some(page) = st.page_of(at).filter(|&p| st.address(p) == at) else {
            breach(format_args!("a trim of {at:#x}+{size:#x}, which is no block; nothing is given back"));
            return;
        };
        let Some(b) = st.blocks.get(&page).copied() else {
            breach(format_args!("a trim of {at:#x}+{size:#x}, which is no block; nothing is given back"));
            return;
        };
        if b.order != 0 || gone != Some(0) {
            // The title's trim writer trims chunks of at most 64 KiB, which
            // are one page.
            breach(format_args!(
                "a trim of {at:#x}+{size:#x} to {kept} slots, a block of {} pages: not a shape the title makes; the \
                 chunk is kept whole",
                1u32 << b.order
            ));
            return;
        }
        if kept & 0xF != 0 {
            let Some(from) = at.checked_add(usize::from(kept) << 12) else {
                breach(format_args!("a trim of {at:#x} to {kept} slots overflows the address; nothing is given back"));
                return;
            };
            st.unslot(t, from, 16 - u32::from(kept & 0xF), "a trim");
        }
        return;
    }
    // A chunk of slots: the slots past the kept ones go back.
    if gone != Some(0) {
        breach(format_args!(
            "a trim of the small chunk {at:#x}+{size:#x} to {kept} slots, which the title's release would mishandle; \
             its slots past those go back"
        ));
    }
    let n = slots_for(size);
    if u32::from(kept) < n {
        let Some(from) = at.checked_add(usize::from(kept) << 12) else {
            breach(format_args!("a trim of the small chunk {at:#x} to {kept} slots overflows the address; nothing is given back"));
            return;
        };
        st.unslot(t, from, n - u32::from(kept), "a trim of a small chunk");
    }
}

/// Whether the map's chunks lie in the arena (its first chunk's, which a
/// map handed out from it shares with all of them).
///
/// # Safety
/// As [`alloc_map`].
unsafe fn map_in_arena(map: *mut u8) -> bool {
    // SAFETY: the map's header and first chunk, by the contract.
    let (count, first) = unsafe { (usize::from(map.read()) + usize::from(map.add(1).read()), chunk(map, 0).add(1).read_unaligned()) };
    count != 0 && ARENA.get().is_some_and(|ar| (first as usize) >= ar.a && (first as usize) < ar.a + ar.len)
}

fn original(i: usize) -> usize {
    ORIGINAL[i].load(Relaxed)
}

/// In place of the pager's init: the title's runs, then the arena opens.
extern "system" fn init(a: u64, b: u64, c: u64, d: u64) -> u64 {
    // SAFETY: the title's init as it was, with the registers it was given.
    let title: extern "system" fn(u64, u64, u64, u64) -> u64 = unsafe { std::mem::transmute(original(0)) };
    let r = title(a, b, c, d);
    open();
    r
}

/// In place of the pager's `fn(cmds, map) -> bool`.
extern "system" fn alloc_map_entry(cmds: usize, map: *mut u8) -> u64 {
    if ARENA.get().is_some() {
        // SAFETY: the title's map, alive for the call.
        match unsafe { alloc_map(map) } {
            HandOut::Done => return 1,
            HandOut::Refused | HandOut::Breach => return 0,
            HandOut::NoRoom => add(Count::TitleWay, 1),
        }
    }
    // SAFETY: the title's hand-out as it was.
    let title: extern "system" fn(usize, *mut u8) -> u8 = unsafe { std::mem::transmute(original(1)) };
    u64::from(title(cmds, map))
}

/// In place of the pager's `fn(cmds, map)`.
extern "system" fn free_map_entry(cmds: usize, map: *mut u8) {
    // SAFETY: the title's map, alive for the call.
    if unsafe { map_in_arena(map) } {
        // SAFETY: as above.
        unsafe { free_map(map) };
        return;
    }
    if ARENA.get().is_some() {
        add(Count::TitleFreed, 1);
    }
    // SAFETY: the title's release as it was.
    let title: extern "system" fn(usize, *mut u8) = unsafe { std::mem::transmute(original(2)) };
    title(cmds, map);
}

/// In place of the pager's `fn(address, size) -> span`.
extern "system" fn span_encode_entry(address: u64, size: u64) -> u64 {
    if arena_address(address as usize, size as usize).is_some() {
        return 0;
    }
    // SAFETY: the title's encoding as it was.
    let title: extern "system" fn(u64, u64) -> u64 = unsafe { std::mem::transmute(original(3)) };
    title(address, size)
}

/// In place of the span gate at its three calls: 0 for the arena, whose
/// pages are no pool pages; the title's otherwise.
extern "system" fn span_gate_entry(address: u64) -> u64 {
    if arena_address(address as usize, 1).is_some() {
        return 0;
    }
    // SAFETY: the title's gate, a leaf function of one argument.
    let title: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(at(GATE)) };
    title(address)
}

/// Opens the arena after the pager's init: a block of window A from the
/// title's block allocator, our pages mapped at it and at the same place in
/// window B, then told unmapped to the GPU side until handed out. Said
/// either way; if anything fails, the arena stays closed and every entry goes
/// the title's way.
fn open() {
    if ARENA.get().is_some() {
        return;
    }
    let [a, size, b] = WINDOWS.map(read);
    let (a, size, b) = (a as usize, size as usize, b as usize);
    if a == 0 || b == 0 || a == b {
        tracing::warn!(
            a = format_args!("{a:#x}"),
            b = format_args!("{b:#x}"),
            "pager arena: the pager's windows are not two, the title's pager serves the resource maps (as with VICTORY_PAGER_ARENA=0)"
        );
        return;
    }
    let budget = read(BUDGET) as usize;
    let want = budget.saturating_mul(2).next_power_of_two().clamp(ARENA_MIN, ARENA_MAX).min(size / 2);
    // SAFETY: the title's block allocator, which takes the pager's lock.
    let block_alloc: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(at(BLOCK_ALLOC.0)) };
    let mut len = want;
    let mut got = 0;
    while len >= ARENA_MIN {
        got = block_alloc(len as u64) as usize;
        if got != 0 {
            break;
        }
        len /= 2;
    }
    if got == 0 {
        tracing::warn!(want_mb = want >> 20, "pager arena: the title's block allocator gave no block; the title's pager serves the resource maps");
        return;
    }
    // Its count of bytes asked leaves the arena out, as if never asked.
    write(BLOCK_ASKED, read(BLOCK_ASKED).wrapping_sub(len as u64));
    let page_frames = read(PAGE_FRAMES) as usize;
    let mapped_there = if page_frames == 0 {
        0
    } else {
        let first = (got - a) / PAGE;
        // SAFETY: the title's page-frame table, eight bytes for each page of
        // its windows.
        (first..first + len / PAGE).filter(|&p| unsafe { ((page_frames + p * 8) as *const u64).read_volatile() } >> 63 != 0).count()
    };
    let mut n = len / PAGE;
    let mut pages = vec![0usize; n];
    if xmem::XMemAllocatePhysicalPages(0x380, &mut n, pages.as_mut_ptr()) == 0 || n != len / PAGE {
        tracing::error!(len_mb = len >> 20, "pager arena: no pages for the arena; the title's pager serves the resource maps");
        return;
    }
    let gb = got - a + b;
    for at in [got, gb] {
        if xmem::XMemMapPhysicalPages(at as *mut _, n, pages.as_ptr()).is_null() {
            tracing::error!(
                at = format_args!("{at:#x}"),
                len_mb = len >> 20,
                "pager arena: the arena's pages could not be mapped; the title's pager serves the resource maps"
            );
            return;
        }
    }
    let Some((handle, offset)) = xmem::section_of(pages[0]) else {
        tracing::error!("pager arena: the arena's pages have no section; the title's pager serves the resource maps");
        return;
    };
    let ar = Arena { a: got, b: gb, len, handle, offset };
    // What each page holds, for the GPU side (issue #148).
    victory_gpu::arena_opened(got, gb, len);
    *state() = Some(State::new(ar));
    let _ = ARENA.set(ar);
    tracing::info!(
        "pager arena (VICTORY_PAGER_ARENA=1, issue #138): the resource maps are served by larp's allocator from {} MB of \
         window A at {got:#x} (and of window B at {gb:#x}), our pages mapped there once; the title's pager keeps the \
         rest of its windows and its pool for the mip levels; pool budget {} MB; {mapped_there} of its pages marked handed \
         out in the title's page-frame table (bit 63, which the span gate reads: it answers 0 for the arena); a new small \
         page {} (VICTORY_PAGER_PENDING_BUDGET={})",
        len >> 20,
        budget >> 20,
        if pending_budget() {
            "needs room for the map's blocks not yet counted"
        } else {
            "refused only at the budget exactly, as before"
        },
        u8::from(pending_budget())
    );
    std::thread::Builder::new()
        .name("pager arena".into())
        .spawn(say_counts)
        .ok();
}

/// Says the counts every 10 s while they move.
fn say_counts() {
    let mut last = [0u64; Count::Len as usize];
    loop {
        std::thread::sleep(std::time::Duration::from_secs(10));
        let now: [u64; Count::Len as usize] = std::array::from_fn(|i| COUNTS[i].load(Relaxed));
        if now == last {
            continue;
        }
        last = now;
        let (blocks, small, resting) = {
            let g = state();
            g.as_ref().map_or((0, 0, 0), |st| (st.blocks.len(), st.small.len(), st.resting.len()))
        };
        let c = |k: Count| now[k as usize];
        tracing::info!(
            "pager arena (since the start): {} maps handed out ({} blocks, {} small chunks, {} small pages made), {} chunks \
             given back ({} small pages emptied, {} rested for a read, {} trims); {} refused for the budget; {} maps the title's \
             way for want of room, {} released the title's way; {} broken invariants; live now {blocks} blocks, {small} small \
             pages, {resting} resting; used {} MB of {} MB; {} blocks the guards left as they were (VICTORY_ARENA_GPU_ONLY)",
            c(Count::Maps),
            c(Count::Blocks),
            c(Count::Slots),
            c(Count::SmallPages),
            c(Count::Freed),
            c(Count::SmallEmptied),
            c(Count::Rested),
            c(Count::Trims),
            c(Count::RefusedBudget),
            c(Count::TitleWay),
            c(Count::TitleFreed),
            c(Count::Breaches),
            read(USED) >> 20,
            read(BUDGET) >> 20,
            victory_gpu::arena_left_out()
        );
    }
}

/// Replaces the pager's four entries unless `VICTORY_PAGER_ARENA=0`, on the
/// retail build only, when every entry's bytes are as expected (nothing is
/// written otherwise) and the pager's windows are not made one
/// (`VICTORY_PAGER_ONE_WINDOW=1`, which this cannot go with).
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn install_asked(base: usize, size: usize, retail: bool) {
    const WITHOUT: &str = "the title's pager serves the resource maps, as with VICTORY_PAGER_ARENA=0";
    if !asked() {
        tracing::info!("pager arena: off (VICTORY_PAGER_ARENA=0); the title's pager as it is");
        return;
    }
    if !retail {
        tracing::warn!("pager arena: not the build these places are for; {WITHOUT}");
        return;
    }
    if std::env::var("VICTORY_PAGER_ONE_WINDOW").is_ok_and(|v| v.trim() == "1") {
        tracing::warn!("pager arena: the pager's windows are made one (VICTORY_PAGER_ONE_WINDOW=1); {WITHOUT}");
        return;
    }
    let entries = [INIT, ALLOC_MAP, FREE_MAP, SPAN_ENCODE, BLOCK_ALLOC];
    let mut bad = Vec::new();
    for (rva, want) in entries {
        if rva + want.len() > size {
            bad.push(format!("+{rva:#x}: past the image"));
            continue;
        }
        // SAFETY: inside the caller's mapped image.
        let got = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, want.len()) };
        if got != want {
            bad.push(format!("+{rva:#x}: {got:02x?}"));
        }
    }
    for site in GATE_CALLS {
        if site + 5 > size {
            bad.push(format!("+{site:#x}: past the image"));
            continue;
        }
        // SAFETY: inside the caller's mapped image.
        let got = unsafe { std::slice::from_raw_parts((base + site) as *const u8, 5) };
        if !callhook::is_call_to(got, base + site, base + GATE) {
            bad.push(format!("+{site:#x}: {got:02x?}"));
        }
    }
    if !bad.is_empty() || WINDOWS[2] + 8 > size {
        tracing::warn!(differs = bad.join("; "), "pager arena: nothing replaced, the image differs; {WITHOUT}");
        return;
    }
    BASE.store(base, Relaxed);
    let ours: [usize; 4] = [
        init as *const () as usize,
        alloc_map_entry as *const () as usize,
        free_map_entry as *const () as usize,
        span_encode_entry as *const () as usize,
    ];
    for (i, ((rva, prologue), to)) in [INIT, ALLOC_MAP, FREE_MAP, SPAN_ENCODE].into_iter().zip(ours).enumerate() {
        // SAFETY: the caller's promise; the entries were compared above and
        // their prologues are pushes, which no jump lands inside.
        match unsafe { callhook::replace(base + rva, prologue, to) } {
            Ok(was) => ORIGINAL[i].store(was, Relaxed),
            // With some replaced and not all, hand-outs and releases would go
            // to two allocators.
            Err(e) => panic!("pager arena: title+{rva:#x} not replaced after its entry was compared: {e}"),
        }
    }
    for site in GATE_CALLS {
        // SAFETY: as above; the call was compared above.
        if let Err(e) = unsafe { callhook::retarget_call(base + site, base + GATE, span_gate_entry as *const () as usize) } {
            panic!("pager arena: the span gate's call at title+{site:#x} not retargeted after it was compared: {e}");
        }
    }
    tracing::info!(
        "pager arena: the pager's init (+{:#x}), a map's hand-out (+{:#x}) and release (+{:#x}) and a span's encoding (+{:#x}) \
         replaced, and the span gate's three calls (+0x28c96b8, +0x28c9760, +0x4ffd6a1) retargeted (VICTORY_PAGER_ARENA=1, =0: the \
         title's pager as it is); the arena opens after the pager's init",
        INIT.0,
        ALLOC_MAP.0,
        FREE_MAP.0,
        SPAN_ENCODE.0
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// The title's counts, a test's.
    struct Fake {
        used: Cell<u64>,
        budget: Cell<u64>,
        starved: Cell<bool>,
    }

    impl Title for Fake {
        fn used(&self) -> u64 {
            self.used.get()
        }
        fn set_used(&self, v: u64) {
            self.used.set(v);
        }
        fn budget(&self) -> u64 {
            self.budget.get()
        }
        fn starve(&self) {
            self.starved.set(true);
        }
        fn peak(&self) {}
    }

    fn fake(budget: u64) -> Fake {
        Fake { used: Cell::new(0), budget: Cell::new(budget), starved: Cell::new(false) }
    }

    /// The tests that open the (one) arena state take turns.
    static SERIAL: Mutex<()> = Mutex::new(());

    /// An arena of `pages` pages at a made-up address: nothing is read or
    /// written there, only counted.
    fn open_test(pages: usize) -> std::sync::MutexGuard<'static, ()> {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let ar = Arena { a: 0x10_0000_0000, b: 0x20_0000_0000, len: pages * PAGE, handle: 0, offset: 0 };
        *state() = Some(State::new(ar));
        serial
    }

    /// A resource map of these virtual then physical chunk sizes.
    fn map_of(virtuals: &[u64], physicals: &[u64]) -> Vec<u8> {
        let mut map = vec![0u8; 16 + 24 * (virtuals.len() + physicals.len())];
        map[0] = virtuals.len() as u8;
        map[1] = physicals.len() as u8;
        for (i, &s) in virtuals.iter().chain(physicals).enumerate() {
            map[16 + 24 * i + 16..16 + 24 * i + 24].copy_from_slice(&s.to_le_bytes());
        }
        map
    }

    fn breaches() -> u64 {
        COUNTS[Count::Breaches as usize].load(Relaxed)
    }

    fn live() -> (usize, usize) {
        state().as_ref().map_or((0, 0), |st| (st.blocks.len(), st.small.len()))
    }

    #[test]
    fn rounding_orders_and_slots_do_not_wrap() {
        assert_eq!(round64k_checked(0), Some(0));
        assert_eq!(round64k_checked(1), Some(PAGE as u64));
        assert_eq!(round64k_checked(u64::MAX - 0xFFFF), Some(u64::MAX - 0xFFFF));
        assert_eq!(round64k_checked(u64::MAX - 0xFFFE), None);
        assert_eq!(round64k(u64::MAX), !0xFFFF);
        assert_eq!(order_for((PAGE as u64) << MAX_ORDER), MAX_ORDER);
        assert_eq!(order_for(((PAGE as u64) << MAX_ORDER) + 1), MAX_ORDER + 1);
        assert_eq!(order_for(u64::MAX), MAX_ORDER + 1);
        assert_eq!(slots_for(61441), 16);
        assert_eq!(slots_for(u64::MAX), 16);
        let mut b = Buddy::new(8);
        assert_eq!(b.take(MAX_ORDER + 1), None);
        b.give(0, MAX_ORDER + 1);
        assert_eq!(b.take(3), Some(0));
    }

    #[test]
    fn an_overflowing_estimate_is_refused_and_counts_nothing() {
        let _serial = open_test(4);
        let t = fake(2 * PAGE as u64);
        let before = breaches();
        for mut map in [
            map_of(&[u64::MAX], &[]),
            map_of(&[0x8000_0000_0001_0000, 0x8000_0000_0000_0000], &[]),
            map_of(&[0xFFFF_FFFF_FFFF_0000], &[SLOT as u64]),
        ] {
            // SAFETY: a map of ours, alive for the call.
            let (r, told) = unsafe { hand_out(&t, map.as_mut_ptr(), true) };
            assert!(matches!(r, HandOut::Breach) && told.is_none());
        }
        assert_eq!(breaches(), before + 3);
        assert_eq!((t.used(), t.starved.get(), live()), (0, false, (0, 0)));

        // A size that fits the arithmetic but not `used + total`: refused for
        // the budget (starved), not wrapped under it.
        t.used.set(PAGE as u64);
        let mut huge = map_of(&[0xFFFF_FFFF_FFFF_0000], &[]);
        // SAFETY: as above.
        assert!(matches!(unsafe { hand_out(&t, huge.as_mut_ptr(), true) }.0, HandOut::Refused));
        assert_eq!((t.used(), t.starved.get(), live(), breaches()), (PAGE as u64, true, (0, 0), before + 3));

        // A map that fits is handed out.
        t.used.set(0);
        let mut ok = map_of(&[PAGE as u64], &[]);
        // SAFETY: as above.
        assert!(matches!(unsafe { hand_out(&t, ok.as_mut_ptr(), true) }.0, HandOut::Done));
        assert_eq!((t.used(), live()), (PAGE as u64, (1, 0)));
        // SAFETY: as above, handed out.
        unsafe { give_back(&t, ok.as_mut_ptr()) };
        assert_eq!((t.used(), live(), breaches()), (0, (0, 0), before + 3));
    }

    #[test]
    fn a_new_small_page_counts_the_maps_pending_blocks() {
        let _serial = open_test(4);
        let before = breaches();
        // One block and a CPU and a GPU small chunk: the estimate is 128 KiB
        // (the two chunks' slots fit one page together), but they take a
        // page each, 192 KiB in all.
        let mixed = || map_of(&[PAGE as u64, SLOT as u64], &[SLOT as u64]);

        // A budget of 2 pages: the GPU chunk's page is refused (block 64 KiB
        // pending + CPU page + this page), and the map's hand-out goes back.
        let t = fake(2 * PAGE as u64);
        let mut map = mixed();
        // SAFETY: a map of ours, alive for the call.
        assert!(matches!(unsafe { hand_out(&t, map.as_mut_ptr(), true) }.0, HandOut::Refused));
        assert_eq!((t.used(), t.starved.get(), live(), breaches()), (0, false, (0, 0), before));

        // `=0`, as before: handed out, and the count passes the budget.
        let mut map = mixed();
        // SAFETY: as above.
        assert!(matches!(unsafe { hand_out(&t, map.as_mut_ptr(), false) }.0, HandOut::Done));
        assert_eq!((t.used(), live()), (3 * PAGE as u64, (1, 2)));
        // SAFETY: as above, handed out.
        unsafe { give_back(&t, map.as_mut_ptr()) };
        assert_eq!((t.used(), live()), (0, (0, 0)));

        // A budget of 3 pages holds it with the rule on.
        let t = fake(3 * PAGE as u64);
        let mut map = mixed();
        // SAFETY: as above.
        assert!(matches!(unsafe { hand_out(&t, map.as_mut_ptr(), true) }.0, HandOut::Done));
        assert_eq!(t.used(), 3 * PAGE as u64);
        // SAFETY: as above, handed out.
        unsafe { give_back(&t, map.as_mut_ptr()) };

        // Exactly 64 KiB left: a lone small chunk gets its page.
        let t = fake(2 * PAGE as u64);
        t.used.set(PAGE as u64);
        let mut small = map_of(&[], &[SLOT as u64]);
        // SAFETY: as above.
        assert!(matches!(unsafe { hand_out(&t, small.as_mut_ptr(), true) }.0, HandOut::Done));
        assert_eq!(t.used(), 2 * PAGE as u64);
        // SAFETY: as above, handed out.
        unsafe { give_back(&t, small.as_mut_ptr()) };
        assert_eq!((t.used(), live(), breaches()), (PAGE as u64, (0, 0), before));
    }

    #[test]
    fn used_never_wraps_and_a_trim_address_is_checked() {
        let _serial = open_test(4);
        let t = fake(4 * PAGE as u64);
        let before = breaches();
        let mut block = map_of(&[PAGE as u64], &[]);
        let mut small = map_of(&[], &[SLOT as u64]);
        // SAFETY: maps of ours, alive for the calls.
        unsafe {
            assert!(matches!(hand_out(&t, block.as_mut_ptr(), true).0, HandOut::Done));
            assert!(matches!(hand_out(&t, small.as_mut_ptr(), true).0, HandOut::Done));
        }
        assert_eq!(t.used(), 2 * PAGE as u64);
        // Counted under what is given back: 0, not a wrap to near 2^64.
        t.used.set(PAGE as u64 / 2);
        // SAFETY: as above, handed out.
        unsafe { give_back(&t, block.as_mut_ptr()) };
        assert_eq!(t.used(), 0);
        // SAFETY: as above.
        unsafe { give_back(&t, small.as_mut_ptr()) };
        assert_eq!((t.used(), live(), breaches()), (0, (0, 0), before));

        // A trim at the top of the address space is said, not wrapped (and
        // does not panic).
        let mut g = state();
        let st = g.as_mut().expect("the test's arena");
        trim(st, &t, usize::MAX - 100, 2 * SLOT as u64, 1);
        assert_eq!(breaches(), before + 2);
        let mut bad = map_of(&[u64::MAX], &[]);
        bad[16 + 8..16 + 16].copy_from_slice(&(st.ar.a as u64).to_le_bytes());
        drop(g);
        // SAFETY: as above.
        unsafe { give_back(&t, bad.as_mut_ptr()) };
        assert_eq!((t.used(), live(), breaches()), (0, (0, 0), before + 3));
    }

    #[test]
    fn the_buddy_takes_the_lowest_block_and_merges_back() {
        let mut b = Buddy::new(16);
        assert_eq!(b.take(0), Some(0));
        assert_eq!(b.take(1), Some(2));
        assert_eq!(b.take(0), Some(1));
        b.give(0, 0);
        b.give(1, 0);
        b.give(2, 1);
        assert_eq!(b.take(4), Some(0));
        assert_eq!(b.take(0), None);
    }

    #[test]
    fn small_slots_fit_where_free() {
        assert_eq!(longest_free(0), (0, 16));
        assert_eq!(longest_free(0b0000_0000_1111_0011), (8, 8));
        assert_eq!(first_fit(0b0111, 2), Some(3));
        assert_eq!(first_fit(u16::MAX, 1), None);
        assert_eq!(slots_for(0), 1);
        assert_eq!(slots_for(4097), 2);
        assert_eq!(order_for(61442), 0);
        assert_eq!(order_for(65537), 1);
    }
}
