//! Issue #138, step 2: the title's streamed chunks, kept from
//! their placement to their release, and how much of the write detection's
//! and the refreshes' work in the physical pages' two windows falls in them.
//!
//! Every streamed resource's place function of the title ends by naming the
//! resource's map to one function, and its chunks go back through two
//! others (`victory_hle::streamed_chunks` hooks the three). Between the two
//! the title says a chunk's bytes are final. gamingwithhomie/larp builds on
//! that statement (`crates/larp-gpu/src/streamed.rs`, the detours of
//! `apps/larp/src/hooks.rs`; the functions, the map's layout and the
//! windows' globals are read from there, for this same executable): a
//! placed chunk is copied once and neither watched nor asked about again.
//!
//! The counts change nothing in what is copied, asked or guarded. With
//! `VICTORY_STREAMED_COUNT=1` (diagnostics builds; off by default) the
//! chunks are kept and the counts by reservation
//! (`crate::byheap`, which this switch turns on too) are counted a second
//! time for the two windows: all of them, and those that fall in a chunk
//! placed at that moment, which is what holding the title to its statement
//! could take away at most. The bytes copied are told apart further: a
//! placed chunk's first bytes since its placement (the one copy that is
//! needed), its bytes again (by another host copy over the same memory, or
//! after a write the title made in spite of its statement: the write faults
//! counted in placed chunks say which), and bytes outside placed chunks.
//! Of the last, those copied from memory a chunk is placed in afterwards
//! are counted at that placement, by 4 KiB page: bytes the title was still
//! loading when they were copied; and those copied from pages a chunk was
//! placed in before (memory given back and handed out again) are told from
//! those of pages no chunk was ever placed in. The refreshes the lists name
//! are counted by their size too, with the bytes of each size in placed
//! chunks: a refresh much longer than a chunk takes the chunk's neighbours.
//! A third count of each kind is of what starts in no placed chunk but in a
//! 4 KiB page a chunk was placed in before: memory the title gave back and
//! has not placed again, which is what its release says nothing reads.
//!
//! The pager's own hand-outs are kept too (its allocation of a map's chunks
//! and its release of them, hooked likewise): what starts outside placed
//! chunks is counted by its owner at that moment, a physical chunk handed
//! out and not placed yet (the title is loading it), a virtual chunk (the
//! CPU's side of a resource, which the title writes as it likes), or memory
//! the pager has handed to no one. A chunk under 61442 bytes is handed 4 KiB
//! slots, a larger one 64 KiB pages (larp's `crates/larp-gpu/src/pager.rs`
//! describes the title's pager so).
//!
//! **What those counts gave, in every build** (`VICTORY_ROOT_VIEW_CHUNK`, on
//! by default; `=0`: as before, and then no hook is placed unless the
//! counts are asked for). A root view has no length, so the copy
//! it reads is refreshed from its address to the end of its 4 MiB window: at
//! the pool of the boat save 10,035 such refreshes a frame start in a placed
//! chunk and name 13.7 GB, where the chunks they start in hold 1.0 GB from
//! those addresses on, and the rest is other chunks' memory, the CPU's side
//! of resources among it, copied and guarded for nothing that names it.
//! With the switch a view that starts in a placed chunk is refreshed to that
//! chunk's end ([`view_len`]); one that starts in none is refreshed as
//! before, which is every view when the hooks could not be placed. It holds
//! only if no view reads past the chunk it starts in: what lies past it in
//! the copy is then as old as its last refresh by another view. The view
//! itself keeps its extent. Boat save, 1080p: the pool 39.8 -> 40.9 fps
//! without ray tracing (3 runs a side by turns) and the same with it within
//! the runs' spread, café and interview the same, the picture judged good
//! by the owner; 1,700 to 6,900 views a frame are cut at the pool and 5 to
//! 21 GB a frame of their windows left out.
//!
//! A map is `{virtual chunks: u8, physical chunks: u8, pages: u16, ..}` and,
//! from +16, chunks of 24 bytes `{source, destination, size}`, the physical
//! ones after the virtual ones. A physical chunk's destination is in the
//! pager's window A (the CPU's); the card is given the same pages in window
//! B. Chunks are kept by their offset in the windows.

use std::collections::BTreeMap;
use std::sync::RwLock;
#[cfg(feature = "diagnostics")]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

#[cfg(feature = "diagnostics")]
use crate::byheap::{WHATS, What};

/// The blocks the guards protect.
#[cfg(feature = "diagnostics")]
const BLOCK: usize = 64 << 10;

/// The pager's windows as the title's globals hold them: window A's base,
/// the windows' size, window B's base.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Windows {
    pub cpu: usize,
    pub size: usize,
    pub gpu: usize,
}

/// The windows last told.
static WINDOWS: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];

/// A placed chunk: where it ends (offset in the windows) and the bytes of it
/// host copies took since its placement.
struct Chunk {
    end: usize,
    #[cfg(feature = "diagnostics")]
    copied: AtomicU64,
}

impl Chunk {
    fn new(end: usize) -> Self {
        Chunk {
            end,
            #[cfg(feature = "diagnostics")]
            copied: AtomicU64::new(0),
        }
    }
}

/// The placed chunks by the offset they start at; they lie apart.
static PLACED: RwLock<BTreeMap<usize, Chunk>> = RwLock::new(BTreeMap::new());

/// The chunks the pager handed out and has not taken back, by the offset
/// they start at: where they end, and whether physical.
#[cfg(feature = "diagnostics")]
static HANDED: RwLock<BTreeMap<usize, (usize, bool)>> = RwLock::new(BTreeMap::new());

/// The owners of memory outside placed chunks.
#[cfg(feature = "diagnostics")]
const OWNERS: [&str; 3] =
    ["physical chunks handed out and not placed", "virtual chunks handed out", "memory the pager has handed to no one"];
/// The counts by reservation of what starts outside placed chunks, per
/// window and owner, and the bytes copied there.
#[cfg(feature = "diagnostics")]
static OWNED: [[[AtomicU64; WHATS]; 3]; 2] = [const { [const { [const { AtomicU64::new(0) }; WHATS] }; 3] }; 2];
#[cfg(feature = "diagnostics")]
static OWNED_COPIED: [[AtomicU64; 3]; 2] = [const { [const { AtomicU64::new(0) }; 3] }; 2];

/// The owner ([`OWNERS`]) of the windows' offset `at`, which is in no
/// placed chunk.
#[cfg(feature = "diagnostics")]
fn owner(handed: &BTreeMap<usize, (usize, bool)>, at: usize) -> usize {
    match handed.range(..=at).next_back() {
        Some((_, &(end, physical))) if end > at => usize::from(!physical),
        _ => 2,
    }
}

/// The bytes the pager hands a chunk of `size` bytes: 4 KiB slots under
/// 61442 bytes (one at least), 64 KiB pages from there.
#[cfg(feature = "diagnostics")]
fn handed_bytes(size: usize) -> usize {
    if size < 61442 { size.max(1).next_multiple_of(SMALL) } else { size.next_multiple_of(BLOCK) }
}

/// What the hooks told, since the last line.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy)]
#[repr(usize)]
enum Told {
    Placements,
    Chunks,
    ChunkBytes,
    Releases,
    ReleasedBytes,
    /// Releases of memory with no placed chunk in it.
    Unknown,
    /// Placed chunks a placement lay over.
    Replaced,
    /// Physical chunks outside the windows.
    Outside,
    /// Maps that could not be read.
    Unreadable,
    /// Bytes copied outside placed chunks from the pages of a chunk placed
    /// since, and the bytes of such chunks in pages that had any.
    CopiedBefore,
    PlacedCopiedBefore,
    /// The pager's hand-outs: maps, chunks, bytes; chunks handed out over
    /// one not taken back.
    HandedMaps,
    HandedChunks,
    HandedBytes,
    HandedOver,
    /// What it took back: chunks, bytes, and chunks it had not handed out.
    TakenChunks,
    TakenBytes,
    TakenUnknown,
}
#[cfg(feature = "diagnostics")]
const TOLD: usize = 18;
#[cfg(feature = "diagnostics")]
static TOLD_N: [AtomicU64; TOLD] = [const { AtomicU64::new(0) }; TOLD];

#[cfg(feature = "diagnostics")]
fn told(what: Told, n: u64) {
    TOLD_N[what as usize].fetch_add(n, Relaxed);
}

/// [`told`] where every build goes; nothing without the diagnostics.
#[cfg(feature = "diagnostics")]
macro_rules! told {
    ($what:ident, $n:expr) => {
        told(Told::$what, $n)
    };
}
#[cfg(not(feature = "diagnostics"))]
macro_rules! told {
    ($what:ident, $n:expr) => {{
        let _ = $n;
    }};
}

/// The counts by reservation again, per window: all, and in placed chunks.
#[cfg(feature = "diagnostics")]
static ALL: [[AtomicU64; WHATS]; 2] = [const { [const { AtomicU64::new(0) }; WHATS] }; 2];
#[cfg(feature = "diagnostics")]
static IN: [[AtomicU64; WHATS]; 2] = [const { [const { AtomicU64::new(0) }; WHATS] }; 2];
/// The same for what starts in no placed chunk, in a page that had one.
#[cfg(feature = "diagnostics")]
static GIVEN_BACK: [[AtomicU64; WHATS]; 2] = [const { [const { AtomicU64::new(0) }; WHATS] }; 2];
/// Bytes copied per window: a placed chunk's first since its placement, a
/// placed chunk's again, outside placed chunks, and of the last those from
/// pages a chunk was placed in before.
#[cfg(feature = "diagnostics")]
static COPIED: [[AtomicU64; 4]; 2] = [const { [const { AtomicU64::new(0) }; 4] }; 2];

/// The 4 KiB pages of the count below.
#[cfg(feature = "diagnostics")]
const SMALL: usize = 4096;

/// Set in a page's count below once a chunk was placed in it.
#[cfg(feature = "diagnostics")]
const EVER: u32 = 1 << 31;

/// The sizes the named refreshes are counted by: under each, and the rest.
#[cfg(feature = "diagnostics")]
const SIZES: [usize; 5] = [64 << 10, 256 << 10, 1 << 20, 4 << 20, 16 << 20];
/// Refreshes named per window and size: how many, their bytes, their bytes
/// in placed chunks, how many start in a placed chunk, and the bytes those
/// would be if they ended where that chunk does (what a view of a placed
/// resource can read, if no view reads past its resource's chunk).
#[cfg(feature = "diagnostics")]
static NAMED: [[[AtomicU64; 5]; SIZES.len() + 1]; 2] = [const { [const { [const { AtomicU64::new(0) }; 5] }; SIZES.len() + 1] }; 2];

/// Bytes copied outside placed chunks, by 4 KiB page of the windows (both
/// windows show the same pages), since the page was last in a placement
/// (the low 31 bits; [`EVER`] above them).
#[cfg(feature = "diagnostics")]
fn before() -> &'static [std::sync::atomic::AtomicU32] {
    static BEFORE: std::sync::OnceLock<Vec<std::sync::atomic::AtomicU32>> = std::sync::OnceLock::new();
    BEFORE.get_or_init(|| (0..WINDOWS[1].load(Relaxed).div_ceil(SMALL)).map(|_| std::sync::atomic::AtomicU32::new(0)).collect())
}

/// `VICTORY_ROOT_VIEW_CHUNK` (on; `=0`: as before): a view without a length
/// that starts in a placed chunk is refreshed to that chunk's end (see the
/// module).
#[inline]
pub fn cut_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ROOT_VIEW_CHUNK").is_none_or(|v| v != "0"))
}

/// Whether the counts are on (diagnostics builds with
/// `VICTORY_STREAMED_COUNT=1`): the pager's own two hooks are wanted too.
/// Not with `VICTORY_STREAMED_COUNT=placed`, which counts what falls in
/// placed chunks without them, so with the pager arena on (issue #148).
pub fn counting() -> bool {
    #[cfg(feature = "diagnostics")]
    if on() && !placed_only() {
        return true;
    }
    false
}

/// `VICTORY_STREAMED_COUNT=placed` (diagnostics builds).
#[cfg(feature = "diagnostics")]
fn placed_only() -> bool {
    std::env::var("VICTORY_STREAMED_COUNT").is_ok_and(|v| v.trim() == "placed")
}

/// Set when a hook could not be placed: nothing told is kept or used.
static DISTRUSTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A hook is missing (the launcher's word): the chunks told by the others
/// are dropped and every view is refreshed as before.
pub fn distrust() {
    DISTRUSTED.store(true, Relaxed);
    WINDOWS[1].store(0, Relaxed);
    PLACED.write().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Whether the hooks are wanted: the chunks are kept for the root views or
/// for the counts.
pub fn tracking() -> bool {
    cut_on() || counting()
}

/// Views cut, the bytes left out of their refreshes, and views that start
/// in no placed chunk (in the windows), since the last line.
#[cfg(feature = "diagnostics")]
static CUT: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// The bytes to refresh for a view without a length at title address `at`
/// whose copy has `left` bytes from there on: with the experiment on and the
/// address in a placed chunk, to that chunk's end; `left` otherwise.
pub(crate) fn view_len(at: u64, left: u64) -> u64 {
    if !cut_on() {
        return left;
    }
    let Some((_, start)) = place(at as usize) else { return left };
    let placed = PLACED.read().unwrap_or_else(|e| e.into_inner());
    match to_chunk_end(&placed, start) {
        Some(in_chunk) => {
            let len = left.min(in_chunk);
            #[cfg(feature = "diagnostics")]
            {
                CUT[0].fetch_add(1, Relaxed);
                CUT[1].fetch_add(left - len, Relaxed);
            }
            len
        }
        None => {
            #[cfg(feature = "diagnostics")]
            CUT[2].fetch_add(1, Relaxed);
            left
        }
    }
}

/// The bytes from the windows' offset `at` to the end of the placed chunk
/// it lies in; `None` if it lies in none.
fn to_chunk_end(placed: &BTreeMap<usize, Chunk>, at: usize) -> Option<u64> {
    placed.range(..=at).next_back().filter(|(_, chunk)| chunk.end > at).map(|(_, chunk)| (chunk.end - at) as u64)
}

/// With the frame lines: what the experiment did.
#[cfg(feature = "diagnostics")]
pub(crate) fn cut_line(frames: f64) {
    if !cut_on() {
        return;
    }
    let [cut, bytes, whole] = [0, 1, 2].map(|i| CUT[i].swap(0, Relaxed) as f64 / frames.max(1.0));
    let now = PLACED.read().unwrap_or_else(|e| e.into_inner()).len();
    tracing::info!(
        "root views by their chunk (VICTORY_ROOT_VIEW_CHUNK=1, issue #138): per frame {cut:.0} views' refreshes end at their \
         placed chunk's end, {:.0} MB of their windows left out; {whole:.0} views in the pager's windows start in no placed \
         chunk and are refreshed as before; {now} chunks placed now",
        bytes / 1e6
    );
}

/// `VICTORY_STREAMED_COUNT=1` (or `placed`): the hooks are placed and the
/// chunks counted.
#[cfg(feature = "diagnostics")]
#[inline]
pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_STREAMED_COUNT").is_ok_and(|v| matches!(v.trim(), "1" | "placed")))
}

fn note(w: Windows) {
    if DISTRUSTED.load(Relaxed) {
        return;
    }
    let mut changed = false;
    for (slot, v) in WINDOWS.iter().zip([w.cpu, w.size, w.gpu]) {
        changed |= slot.swap(v, Relaxed) != v;
    }
    if changed {
        tracing::info!(
            "streamed chunks: the pager's windows are A (the CPU's) at {:#x} and B (the GPU's) at {:#x}, {} MB each",
            w.cpu,
            w.gpu,
            w.size >> 20
        );
    }
}

/// The window title address `at` lies in (0: A, 1: B) and its offset there.
fn place(at: usize) -> Option<(usize, usize)> {
    let [cpu, size, gpu] = [0, 1, 2].map(|i| WINDOWS[i].load(Relaxed));
    if at.wrapping_sub(cpu) < size {
        Some((0, at - cpu))
    } else if at.wrapping_sub(gpu) < size {
        Some((1, at - gpu))
    } else {
        None
    }
}

/// Calls `each` with every placed chunk that has bytes in `[from, to)`
/// (offsets): where it starts, the chunk, and how many of those bytes.
fn inside(placed: &BTreeMap<usize, Chunk>, from: usize, to: usize, mut each: impl FnMut(usize, &Chunk, usize)) {
    if from >= to {
        return;
    }
    let first = placed.range(..=from).next_back().filter(|(_, c)| c.end > from).map_or(from, |(&start, _)| start);
    for (&start, chunk) in placed.range(first..to) {
        each(start, chunk, chunk.end.min(to) - start.max(from));
    }
}

/// A map whose first bytes are `bytes`: how many of its chunks are virtual,
/// its page count, and every chunk's `(destination, size)`, the virtual ones
/// first; `None` if `bytes` is shorter than the map says it is.
fn map_chunks(bytes: &[u8]) -> Option<(usize, u16, Vec<(usize, usize)>)> {
    let (virtuals, physicals) = (usize::from(*bytes.first()?), usize::from(*bytes.get(1)?));
    let pages = u16::from_le_bytes(bytes.get(2..4)?.try_into().ok()?);
    let word = |at: usize| Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?) as usize);
    let chunks = (0..virtuals + physicals).map(|i| Some((word(16 + 24 * i + 8)?, word(16 + 24 * i + 16)?))).collect::<Option<Vec<_>>>()?;
    Some((virtuals, pages, chunks))
}

/// The physical chunks `(destination, size)` of a map whose first bytes are
/// `bytes`, and whether its page count is not 0; `None` if `bytes` is
/// shorter than the map says it is.
fn physical_chunks(bytes: &[u8]) -> Option<(bool, Vec<(usize, usize)>)> {
    let (virtuals, pages, mut chunks) = map_chunks(bytes)?;
    Some((pages != 0, chunks.split_off(virtuals)))
}

/// The first bytes of the map at `map` in title memory, as long as it says
/// it is, read without faulting.
fn map_bytes(map: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0u8; 16];
    if map == 0 || !crate::host::read_into(map as *const u8, &mut bytes) {
        return None;
    }
    let chunks = usize::from(bytes[0]) + usize::from(bytes[1]);
    bytes.resize(16 + 24 * chunks, 0);
    if chunks != 0 && !crate::host::read_into((map + 16) as *const u8, &mut bytes[16..]) {
        return None;
    }
    Some(bytes)
}

/// The physical chunks of the map at `map` in title memory.
fn read_map(map: usize) -> Option<(bool, Vec<(usize, usize)>)> {
    physical_chunks(&map_bytes(map)?)
}

/// The chunks of `handed` with bytes in `[from, to)` leave it; how many.
#[cfg(feature = "diagnostics")]
fn take_back(handed: &mut BTreeMap<usize, (usize, bool)>, from: usize, to: usize) -> (u64, u64) {
    let first = handed.range(..=from).next_back().filter(|(_, c)| c.0 > from).map_or(from, |(&start, _)| start);
    let gone: Vec<usize> = handed.range(first..to).map(|(&start, _)| start).collect();
    let mut bytes = 0;
    for start in &gone {
        if let Some((end, _)) = handed.remove(start) {
            bytes += (end - start) as u64;
        }
    }
    (gone.len() as u64, bytes)
}

/// The title's pager handed the chunks of the map at `map` their memory
/// (its allocation of a map returned true): from the hook after that
/// function, on the thread that asked.
#[cfg(feature = "diagnostics")]
pub fn handed_out(windows: Windows, map: usize) {
    if !on() {
        return;
    }
    note(windows);
    let Some((virtuals, _, chunks)) = map_bytes(map).as_deref().and_then(map_chunks) else {
        told(Told::Unreadable, 1);
        return;
    };
    told(Told::HandedMaps, 1);
    let mut handed = HANDED.write().unwrap_or_else(|e| e.into_inner());
    for (i, (at, size)) in chunks.into_iter().enumerate() {
        let Some((_, start)) = place(at) else {
            told(Told::Outside, 1);
            continue;
        };
        let end = start + handed_bytes(size);
        told(Told::HandedOver, take_back(&mut handed, start, end).0);
        handed.insert(start, (end, i >= virtuals));
        told(Told::HandedChunks, 1);
        told(Told::HandedBytes, (end - start) as u64);
    }
}

/// The title's pager takes the chunks of the map at `map` back (with a page
/// count, all of its last virtual chunk but its first slots, that many).
/// From the hook at the entry of the pager's release of a map.
#[cfg(feature = "diagnostics")]
pub fn taken_back(windows: Windows, map: usize) {
    if !on() {
        return;
    }
    note(windows);
    let Some((virtuals, pages, chunks)) = map_bytes(map).as_deref().and_then(map_chunks) else {
        told(Told::Unreadable, 1);
        return;
    };
    let mut handed = HANDED.write().unwrap_or_else(|e| e.into_inner());
    for (i, (at, size)) in chunks.into_iter().enumerate() {
        let Some((_, start)) = place(at) else { continue };
        let (n, bytes) = take_back(&mut handed, start, start + handed_bytes(size));
        told(if n == 0 { Told::TakenUnknown } else { Told::TakenChunks }, n.max(1));
        told(Told::TakenBytes, bytes);
        if pages != 0 && i + 1 == virtuals {
            handed.insert(start, (start + usize::from(pages) * SMALL, false));
        }
    }
}

/// The title placed the resource whose map is at `map`: its physical chunks
/// are final from now on. From the hook at the entry of the function every
/// place function ends with, on the thread that placed.
pub fn placed(windows: Windows, map: usize) {
    note(windows);
    // (Read before the table is held: nothing of the title's is touched
    // under its lock.)
    let Some((_, chunks)) = read_map(map) else {
        told!(Unreadable, 1);
        return;
    };
    told!(Placements, 1);
    let mut placed = PLACED.write().unwrap_or_else(|e| e.into_inner());
    for (at, size) in chunks {
        if at == 0 || size == 0 {
            continue;
        }
        let Some((_, start)) = place(at) else {
            told!(Outside, 1);
            continue;
        };
        let end = start.saturating_add(size);
        let mut over = Vec::new();
        inside(&placed, start, end, |at, _, _| over.push(at));
        for at in over {
            placed.remove(&at);
            told!(Replaced, 1);
        }
        placed.insert(start, Chunk::new(end));
        told!(Chunks, 1);
        told!(ChunkBytes, size as u64);
        #[cfg(feature = "diagnostics")]
        if on() {
            let before = before();
            for page in start / SMALL..end.div_ceil(SMALL).min(before.len()) {
                let copied = before[page].swap(EVER, Relaxed) & !EVER;
                if copied != 0 {
                    told(Told::CopiedBefore, u64::from(copied));
                    told(Told::PlacedCopiedBefore, (end.min((page + 1) * SMALL) - start.max(page * SMALL)) as u64);
                }
            }
        }
    }
}

/// The chunks in `[at, at + size)` (title memory) are placed no more.
fn release(at: usize, size: usize) {
    told!(Releases, 1);
    let Some((_, start)) = place(at) else {
        told!(Unknown, 1);
        return;
    };
    let mut placed = PLACED.write().unwrap_or_else(|e| e.into_inner());
    let mut gone = Vec::new();
    inside(&placed, start, start.saturating_add(size.max(1)), |at, c, _| gone.push((at, c.end - at)));
    if gone.is_empty() {
        told!(Unknown, 1);
    }
    for (at, bytes) in gone {
        placed.remove(&at);
        told!(ReleasedBytes, bytes as u64);
    }
}

/// The title gives the physical chunk of `size` bytes at `at` back to its
/// pager. From the hook at the entry of the title's release of one chunk,
/// so before the memory can be handed out again.
pub fn released(windows: Windows, at: usize, size: usize) {
    note(windows);
    release(at, size);
}

/// The title releases the map at `map`: its physical chunks that do not go
/// back through the release of one chunk (those under 0x801 bytes, and all
/// of a map with a page count) are placed no more. From the hook at the
/// entry of the title's release of a map.
pub fn map_released(windows: Windows, map: usize) {
    note(windows);
    let Some((whole, chunks)) = read_map(map) else {
        told!(Unreadable, 1);
        return;
    };
    for (at, size) in chunks {
        if at != 0 && (whole || size < 0x801) {
            release(at, size);
        }
    }
}

/// `n` more of `what` at title address `at` (`crate::byheap::count`): for
/// the windows, counted here too, and again if it falls in a placed chunk.
/// Counts of bytes by the bytes that do; blocks one by one; the rest by
/// their address.
#[cfg(feature = "diagnostics")]
pub(crate) fn count(what: What, at: usize, n: u64) {
    if !on() {
        return;
    }
    if matches!(what, What::Faults)
        && let Some(block) = crate::arena::block_of(at)
    {
        FAULTED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).insert(block);
        FAULTED_BLOCKS[6][0].fetch_add(n, Relaxed);
    }
    let Some((window, start)) = place(at) else { return };
    ALL[window][what as usize].fetch_add(n, Relaxed);
    let slot = match what {
        What::Spans if window == 1 => Some(2),
        What::SpanNs if window == 1 => Some(3),
        What::TextureNs if window == 1 => Some(4),
        What::Faults => Some(5),
        What::FaultNs => Some(6),
        _ => None,
    };
    if let Some(slot) = slot {
        BY_THREAD[thread_kind()][slot].fetch_add(n, Relaxed);
    }
    let placed = PLACED.read().unwrap_or_else(|e| e.into_inner());
    let within = |from: usize, len: usize| {
        let mut bytes = 0;
        inside(&placed, from, from.saturating_add(len), |_, _, n| bytes += n);
        bytes as u64
    };
    let falls = match what {
        // (By the runs copied: `copied`.)
        What::Copied => return,
        What::StepBytes => {
            let falls = within(start, n as usize);
            let size = SIZES.iter().position(|&s| (n as usize) < s).unwrap_or(SIZES.len());
            let chunk_left = placed.range(..=start).next_back().filter(|(_, c)| c.end > start).map(|(_, c)| (c.end - start) as u64);
            let cut = chunk_left.map_or(0, |left| left.min(n));
            for (count, more) in NAMED[window][size].iter().zip([1, n, falls, u64::from(chunk_left.is_some()), cut]) {
                count.fetch_add(more, Relaxed);
            }
            falls
        }
        What::SpanBytes | What::TextureBytes => within(start, n as usize),
        What::AskedKib => within(start, (n as usize) << 10) >> 10,
        What::Protected => (0..n as usize).filter(|i| within((start / BLOCK + i) * BLOCK, BLOCK) != 0).count() as u64,
        _ if within(start, 1) != 0 => n,
        _ => 0,
    };
    IN[window][what as usize].fetch_add(falls, Relaxed);
    if within(start, 1) != 0 {
        return;
    }
    if before().get(start / SMALL).is_some_and(|page| page.load(Relaxed) & EVER != 0) {
        GIVEN_BACK[window][what as usize].fetch_add(n, Relaxed);
    }
    let handed = HANDED.read().unwrap_or_else(|e| e.into_inner());
    OWNED[window][owner(&handed, start)][what as usize].fetch_add(n, Relaxed);
}

/// The pager arena's window B copies (issue #148), by the readers that named
/// their 64 KiB pages since their hand-out (a bit each,
/// `crate::arena::READER_NAMES`; 0: none), 4 KiB piece by piece, in placed
/// chunks (the whole piece) or not: bytes copied, and bytes found as they
/// were at the last copy of the same piece (by a hash of the title's bytes).
#[cfg(feature = "diagnostics")]
static BY_READER: [[[AtomicU64; 2]; 2]; 32] = [const { [const { [const { AtomicU64::new(0) }; 2] }; 2] }; 32];

/// The hash of each piece's bytes at its last copy, for [`BY_READER`].
#[cfg(feature = "diagnostics")]
static HASHES: std::sync::Mutex<Option<std::collections::HashMap<(usize, u32), u64>>> = std::sync::Mutex::new(None);

/// The kinds of thread the counts below are split by.
#[cfg(feature = "diagnostics")]
const THREADS: [&str; 6] = [
    "the submitting thread",
    "the thread beside (heap pass)",
    "list threads",
    "wide helpers",
    "other threads of ours",
    "the title's threads",
];

/// This thread's kind ([`THREADS`]), by its name.
#[cfg(feature = "diagnostics")]
fn thread_kind() -> usize {
    thread_local! {
        static KIND: usize = match std::thread::current().name() {
            Some("victory-submit") => 0,
            Some(n) if n.starts_with("victory-aside") => 1,
            Some(n) if n.starts_with("victory-list") => 2,
            Some(n) if n.starts_with("victory-wide") => 3,
            Some(n) if n.starts_with("victory-") => 4,
            _ => 5,
        };
    }
    KIND.with(|k| *k)
}

/// Window B of the pager arena, by [`thread_kind`] (issue #148): bytes
/// copied, of them found as they were, spans and their nanoseconds, texture
/// refreshes' nanoseconds, the title's write faults and their nanoseconds
/// (anywhere in the windows: the faults fall on window A), and the
/// nanoseconds of this count itself ([`by_reader`]), inside the spans'.
#[cfg(feature = "diagnostics")]
static BY_THREAD: [[AtomicU64; 8]; 6] = [const { [const { AtomicU64::new(0) }; 8] }; 6];

/// The arena's 64 KiB blocks (`crate::arena::block_of`) a guard fault opened
/// since their last copy over window B.
#[cfg(feature = "diagnostics")]
static FAULTED: std::sync::Mutex<Option<std::collections::HashSet<usize>>> = std::sync::Mutex::new(None);

/// Of the blocks in [`FAULTED`], at their next copy over window B, by how
/// many of their 4 KiB pieces copied changed since their last copy (as
/// [`BLOCKS_BY_CHANGED`]): blocks, pieces copied, pieces changed; `[6][0]`:
/// guard faults in the arena.
#[cfg(feature = "diagnostics")]
static FAULTED_BLOCKS: [[AtomicU64; 3]; 7] = [const { [const { AtomicU64::new(0) }; 3] }; 7];

/// The 64 KiB blocks copied over window B, by how many of their 4 KiB pieces
/// copied changed since their last copy: none, 1, 2, 3-4, 5-8, 9-16; and
/// the pieces copied in each.
#[cfg(feature = "diagnostics")]
static BLOCKS_BY_CHANGED: [[AtomicU64; 2]; 6] = [const { [const { AtomicU64::new(0) }; 2] }; 6];

#[cfg(feature = "diagnostics")]
fn hash(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for c in bytes.chunks(8) {
        let mut w = [0u8; 8];
        w[..c.len()].copy_from_slice(c);
        h = (h ^ u64::from_le_bytes(w)).wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// [`BY_READER`] for a copy of `[from, to)`, in window B at offset `start`.
#[cfg(feature = "diagnostics")]
fn by_reader(placed: &BTreeMap<usize, Chunk>, from: usize, to: usize, start: usize) {
    let mut pieces = Vec::new();
    let mut buf = vec![0u8; SMALL];
    let mut at = from;
    while at < to {
        let next = ((at / SMALL + 1) * SMALL).min(to);
        let n = next - at;
        if let Some((bits, _, true)) = crate::arena::read_by(at) {
            let off = start + (at - from);
            let mut within = 0;
            inside(placed, off, off + n, |_, _, k| within += k);
            let h = crate::host::read_into(at as *const u8, &mut buf[..n]).then(|| hash(&buf[..n]));
            pieces.push(((at, n as u32), h, bits, within < n));
        }
        at = next;
    }
    let mut map = HASHES.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(Default::default);
    let t = &BY_THREAD[thread_kind()];
    let mut faulted = FAULTED.lock().unwrap_or_else(|e| e.into_inner());
    let faulted = faulted.get_or_insert_with(Default::default);
    // (arena block, pieces copied, pieces changed)
    let mut block: Option<(usize, u64, u64)> = None;
    let mut close = |b: (usize, u64, u64)| {
        let bucket = match b.2 {
            0 => 0,
            1 => 1,
            2 => 2,
            3..=4 => 3,
            5..=8 => 4,
            _ => 5,
        };
        BLOCKS_BY_CHANGED[bucket][0].fetch_add(1, Relaxed);
        BLOCKS_BY_CHANGED[bucket][1].fetch_add(b.1, Relaxed);
        if faulted.remove(&b.0) {
            let f = &FAULTED_BLOCKS[bucket];
            f[0].fetch_add(1, Relaxed);
            f[1].fetch_add(b.1, Relaxed);
            f[2].fetch_add(b.2, Relaxed);
        }
    };
    for (key, h, bits, outside) in pieces {
        let same = h.is_some_and(|h| map.insert(key, h) == Some(h));
        let c = &BY_READER[usize::from(bits) & 31][usize::from(outside)];
        c[0].fetch_add(u64::from(key.1), Relaxed);
        t[0].fetch_add(u64::from(key.1), Relaxed);
        if same {
            c[1].fetch_add(u64::from(key.1), Relaxed);
            t[1].fetch_add(u64::from(key.1), Relaxed);
        }
        let at = crate::arena::block_of(key.0).unwrap_or(usize::MAX);
        match block.as_mut() {
            Some(b) if b.0 == at => {
                b.1 += 1;
                b.2 += u64::from(!same);
            }
            _ => {
                if let Some(b) = block.take() {
                    close(b);
                }
                block = Some((at, 1, u64::from(!same)));
            }
        }
    }
    if let Some(b) = block {
        close(b);
    }
}

/// A host copy took title memory `[from, to)`.
#[cfg(feature = "diagnostics")]
pub(crate) fn copied(from: usize, to: usize) {
    if !on() || from >= to {
        return;
    }
    let Some((window, start)) = place(from) else { return };
    let placed = PLACED.read().unwrap_or_else(|e| e.into_inner());
    if window == 1 {
        let began = crate::clock::Instant::now();
        by_reader(&placed, from, to, start);
        BY_THREAD[thread_kind()][7].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    }
    let (mut first, mut again) = (0u64, 0u64);
    inside(&placed, start, start + (to - from), |at, chunk, n| {
        let (size, n) = ((chunk.end - at) as u64, n as u64);
        let had = chunk.copied.fetch_add(n, Relaxed).min(size);
        let new = n.min(size - had);
        first += new;
        again += n - new;
    });
    let counts = &COPIED[window];
    counts[0].fetch_add(first, Relaxed);
    counts[1].fetch_add(again, Relaxed);
    counts[2].fetch_add((to - from) as u64 - first - again, Relaxed);
    if (to - from) as u64 == first + again {
        return;
    }
    let (before, end) = (before(), start + (to - from));
    let handed = HANDED.read().unwrap_or_else(|e| e.into_inner());
    let mut at = start;
    while at < end {
        let next = ((at / SMALL + 1) * SMALL).min(end);
        let mut within = 0;
        inside(&placed, at, next, |_, _, n| within += n);
        if next - at > within {
            // (By the page's first byte outside a placed chunk, nearly.)
            OWNED_COPIED[window][owner(&handed, at)].fetch_add((next - at - within) as u64, Relaxed);
        }
        if let Some(page) = before.get(at / SMALL).filter(|_| next - at > within)
            && page.fetch_add((next - at - within) as u32, Relaxed) & EVER != 0
        {
            counts[3].fetch_add((next - at - within) as u64, Relaxed);
        }
        at = next;
    }
}

/// With the frame lines: what the hooks told, and a line per window.
#[cfg(feature = "diagnostics")]
pub(crate) fn lines(frames: f64) {
    if !on() {
        return;
    }
    let frames = frames.max(1.0);
    let t: [f64; TOLD] = std::array::from_fn(|i| TOLD_N[i].swap(0, Relaxed) as f64 / frames);
    let of = |what: Told| t[what as usize];
    let (now, bytes) = {
        let placed = PLACED.read().unwrap_or_else(|e| e.into_inner());
        (placed.len(), placed.iter().map(|(&at, c)| (c.end - at) as u64).sum::<u64>())
    };
    tracing::info!(
        "streamed chunks (issue #138): now {now} placed, {:.0} MB; per frame {:.2} placements of {:.2} chunks ({:.2} MB), \
         {:.2} releases ({:.2} MB); {:.2} placed chunks a placement lay over, {:.2} releases of memory with no placed chunk, \
         {:.2} chunks outside the pager's windows, {:.2} maps not readable; copied before their placement, outside placed \
         chunks, from the 4 KiB pages of the chunks placed: {:.2} MB ({:.2} MB of those chunks lie in such pages)",
        bytes as f64 / 1e6,
        of(Told::Placements),
        of(Told::Chunks),
        of(Told::ChunkBytes) / 1e6,
        of(Told::Releases),
        of(Told::ReleasedBytes) / 1e6,
        of(Told::Replaced),
        of(Told::Unknown),
        of(Told::Outside),
        of(Told::Unreadable),
        of(Told::CopiedBefore) / 1e6,
        of(Told::PlacedCopiedBefore) / 1e6,
    );
    let (handed, handed_mb, physical_mb) = {
        let handed = HANDED.read().unwrap_or_else(|e| e.into_inner());
        let bytes = |physical: bool| handed.iter().filter(|(_, c)| c.1 == physical).map(|(&at, c)| (c.0 - at) as f64).sum::<f64>() / 1e6;
        (handed.len(), bytes(false) + bytes(true), bytes(true))
    };
    tracing::info!(
        "streamed chunks (issue #138), the pager: now {handed} chunks handed out, {handed_mb:.0} MB ({physical_mb:.0} MB of them \
         physical chunks'); per frame {:.2} maps handed their {:.2} chunks ({:.2} MB), {:.2} chunks taken back ({:.2} MB); \
         {:.2} chunks handed out over one not taken back, {:.2} taken back that were not handed out",
        of(Told::HandedMaps),
        of(Told::HandedChunks),
        of(Told::HandedBytes) / 1e6,
        of(Told::TakenChunks),
        of(Told::TakenBytes) / 1e6,
        of(Told::HandedOver),
        of(Told::TakenUnknown),
    );
    for (window, name) in ["window A (the CPU's)", "window B (the GPU's)"].into_iter().enumerate() {
        let all: [f64; WHATS] = std::array::from_fn(|w| ALL[window][w].swap(0, Relaxed) as f64 / frames);
        let within: [f64; WHATS] = std::array::from_fn(|w| IN[window][w].swap(0, Relaxed) as f64 / frames);
        let copied: [f64; 4] = std::array::from_fn(|i| COPIED[window][i].swap(0, Relaxed) as f64 / frames / 1e6);
        let named: Vec<String> = NAMED[window]
            .iter()
            .zip(["under 64 KiB", "under 256 KiB", "under 1 MB", "under 4 MB", "under 16 MB", "16 MB and more"])
            .map(|(n, size)| {
                let [count, bytes, falls, starts, cut] = [0, 1, 2, 3, 4].map(|i| n[i].swap(0, Relaxed) as f64 / frames);
                format!(
                    "{size} {count:.1} ({:.1} MB, {:.1} of them in placed chunks; {starts:.1} start in a placed chunk and are {:.1} MB \
                     to that chunk's end)",
                    bytes / 1e6,
                    falls / 1e6,
                    cut / 1e6
                )
            })
            .collect();
        if all.iter().chain(&copied).all(|&v| v == 0.0) {
            continue;
        }
        let pair = |what: What, by: f64| (within[what as usize] / by, all[what as usize] / by);
        let (steps, step_mb) = (pair(What::Steps, 1.0), pair(What::StepBytes, 1e6));
        let (spans, span_mb, span_ms) = (pair(What::Spans, 1.0), pair(What::SpanBytes, 1e6), pair(What::SpanNs, 1e6));
        let (questions, askings, asking_ms) = (pair(What::Questions, 1.0), pair(What::Askings, 1.0), pair(What::AskingNs, 1e6));
        let (protected, protect_ms) = (pair(What::Protected, 1.0), pair(What::ProtectNs, 1e6));
        let (faults, fault_ms) = (pair(What::Faults, 1.0), pair(What::FaultNs, 1e6));
        let (textures, texture_ms, texture_mb) = (pair(What::Textures, 1.0), pair(What::TextureNs, 1e6), pair(What::TextureBytes, 1e6));
        tracing::info!(
            "streamed chunks per frame (issue #138), physical pages' {name}, in placed chunks of all: refreshes named {:.0} of \
             {:.0} ({:.0} of {:.0} MB); spans brought up to date {:.0} of {:.0} ({:.1} of {:.1} MB looked at, {:.2} of {:.2} ms on \
             all threads); copied {:.2} MB a placed chunk's first since its placement, {:.2} MB a placed chunk's again, {:.2} MB \
             outside placed chunks; questions to the write watch {:.0} of {:.0}; kernel askings {:.0} of {:.0} ({:.2} of {:.2} \
             ms); guards: {:.0} of {:.0} blocks' protection changed ({:.2} of {:.2} ms), {:.1} of {:.1} write faults ({:.2} of \
             {:.2} ms); textures: {:.0} of {:.0} refreshes ({:.2} of {:.2} ms, {:.1} of {:.1} MB read)",
            steps.0,
            steps.1,
            step_mb.0,
            step_mb.1,
            spans.0,
            spans.1,
            span_mb.0,
            span_mb.1,
            span_ms.0,
            span_ms.1,
            copied[0],
            copied[1],
            copied[2],
            questions.0,
            questions.1,
            askings.0,
            askings.1,
            asking_ms.0,
            asking_ms.1,
            protected.0,
            protected.1,
            protect_ms.0,
            protect_ms.1,
            faults.0,
            faults.1,
            fault_ms.0,
            fault_ms.1,
            textures.0,
            textures.1,
            texture_ms.0,
            texture_ms.1,
            texture_mb.0,
            texture_mb.1,
        );
        tracing::info!(
            "streamed chunks per frame (issue #138), physical pages' {name}: of the bytes copied outside placed chunks {:.2} MB \
             are from 4 KiB pages a chunk was placed in before; refreshes named by size: {}",
            copied[3],
            named.join(", ")
        );
        let back: [f64; WHATS] = std::array::from_fn(|w| GIVEN_BACK[window][w].swap(0, Relaxed) as f64 / frames);
        let of = |what: What, by: f64| back[what as usize] / by;
        tracing::info!(
            "streamed chunks per frame (issue #138), physical pages' {name}, starting in no placed chunk but in a 4 KiB page \
             a chunk was placed in before: refreshes named {:.0}; spans brought up to date {:.0} ({:.2} ms on all threads); \
             kernel askings {:.0} ({:.2} ms); guards: {:.0} blocks' protection changed ({:.2} ms), {:.1} write faults ({:.2} ms); \
             textures: {:.0} refreshes ({:.2} ms, {:.1} MB read)",
            of(What::Steps, 1.0),
            of(What::Spans, 1.0),
            of(What::SpanNs, 1e6),
            of(What::Askings, 1.0),
            of(What::AskingNs, 1e6),
            of(What::Protected, 1.0),
            of(What::ProtectNs, 1e6),
            of(What::Faults, 1.0),
            of(What::FaultNs, 1e6),
            of(What::Textures, 1.0),
            of(What::TextureNs, 1e6),
            of(What::TextureBytes, 1e6),
        );
        for (owner, who) in OWNERS.into_iter().enumerate() {
            let c: [f64; WHATS] = std::array::from_fn(|w| OWNED[window][owner][w].swap(0, Relaxed) as f64 / frames);
            let copied = OWNED_COPIED[window][owner].swap(0, Relaxed) as f64 / frames / 1e6;
            let of = |what: What, by: f64| c[what as usize] / by;
            tracing::info!(
                "streamed chunks per frame (issue #138), physical pages' {name}, outside placed chunks, in {who}: copied \
                 {copied:.2} MB; refreshes named {:.0}; spans brought up to date {:.0} ({:.2} ms on all threads); guards: {:.0} \
                 blocks' protection changed ({:.2} ms), {:.1} write faults ({:.2} ms); textures: {:.0} refreshes ({:.2} ms, {:.1} \
                 MB read)",
                of(What::Steps, 1.0),
                of(What::Spans, 1.0),
                of(What::SpanNs, 1e6),
                of(What::Protected, 1.0),
                of(What::ProtectNs, 1e6),
                of(What::Faults, 1.0),
                of(What::FaultNs, 1e6),
                of(What::Textures, 1.0),
                of(What::TextureNs, 1e6),
                of(What::TextureBytes, 1e6),
            );
        }
    }
    // The arena's window B copies by who named their pages (issue #148).
    let mut parts = Vec::new();
    let mut all = [0.0f64; 4];
    for (bits, c) in BY_READER.iter().enumerate() {
        let v: [f64; 4] = std::array::from_fn(|i| c[i / 2][i % 2].swap(0, Relaxed) as f64 / frames / 1e6);
        if v.iter().all(|x| *x == 0.0) {
            continue;
        }
        for (a, x) in all.iter_mut().zip(v) {
            *a += x;
        }
        let who: Vec<&str> = crate::arena::READER_NAMES.iter().enumerate().filter(|(n, _)| bits >> n & 1 != 0).map(|(_, s)| *s).collect();
        let who = if who.is_empty() { "nothing".to_string() } else { who.join(" + ") };
        parts.push(format!(
            "named by {who}: {:.2} MB in placed chunks ({:.2} MB as they were), {:.2} MB outside ({:.2} MB as they were)",
            v[0], v[1], v[2], v[3]
        ));
    }
    let mut threads = Vec::new();
    for (kind, c) in THREADS.iter().zip(BY_THREAD.iter()) {
        let v: [f64; 8] = std::array::from_fn(|i| c[i].swap(0, Relaxed) as f64 / frames);
        if v.iter().any(|x| *x != 0.0) {
            threads.push(format!(
                "{kind}: copied {:.2} MB ({:.2} MB as they were), {:.1} spans in {:.2} ms ({:.2} ms of it this count), textures \
                 {:.2} ms, write faults {:.1} in {:.2} ms",
                v[0] / 1e6,
                v[1] / 1e6,
                v[2],
                v[3] / 1e6,
                v[7] / 1e6,
                v[4] / 1e6,
                v[5],
                v[6] / 1e6
            ));
        }
    }
    let blocks: Vec<String> = ["none", "1", "2", "3-4", "5-8", "9-16"]
        .iter()
        .zip(BLOCKS_BY_CHANGED.iter())
        .map(|(name, c)| {
            let (n, pieces) = (c[0].swap(0, Relaxed) as f64 / frames, c[1].swap(0, Relaxed) as f64 / frames);
            format!("{name}: {n:.1} blocks ({pieces:.1} pieces copied)")
        })
        .collect();
    let faults = FAULTED_BLOCKS[6][0].swap(0, Relaxed) as f64 / frames;
    let faulted: Vec<String> = ["none", "1", "2", "3-4", "5-8", "9-16"]
        .iter()
        .zip(FAULTED_BLOCKS.iter())
        .map(|(name, c)| {
            let [n, pieces, changed] = [0, 1, 2].map(|i| c[i].swap(0, Relaxed) as f64 / frames);
            format!("{name}: {n:.1} blocks ({pieces:.1} pieces copied, {changed:.1} changed)")
        })
        .collect();
    if faults != 0.0 {
        tracing::info!(
            "pager arena guard faults per frame (issue #148): {faults:.1} in the arena; the blocks they opened, at their next \
             copy over window B, by their 4 KiB pieces changed since their last copy: {}",
            faulted.join(", ")
        );
    }
    if !threads.is_empty() {
        tracing::info!(
            "pager arena window B per frame by thread (issue #148): {}; 64 KiB blocks copied by their 4 KiB pieces changed since \
             their last copy: {}",
            threads.join("; "),
            blocks.join(", ")
        );
    }
    if !parts.is_empty() {
        tracing::info!(
            "pager arena copies over window B per frame (issue #148), 4 KiB pieces by the readers that named their pages since \
             their hand-out: all {:.2} MB in placed chunks ({:.2} MB as they were at their last copy), {:.2} MB outside ({:.2} \
             MB as they were); {}",
            all[0],
            all[1],
            all[2],
            all[3],
            parts.join("; ")
        );
    }
}

#[cfg(all(test, feature = "diagnostics"))]
mod tests {
    use super::*;

    /// A map of `virtuals` then `physicals` chunks `(destination, size)`.
    fn map(pages: u16, virtuals: &[(u64, u64)], physicals: &[(u64, u64)]) -> Vec<u8> {
        let mut bytes = vec![virtuals.len() as u8, physicals.len() as u8];
        bytes.extend(pages.to_le_bytes());
        bytes.resize(16, 0xEE);
        for &(to, size) in virtuals.iter().chain(physicals) {
            bytes.extend(0x5555u64.to_le_bytes());
            bytes.extend(to.to_le_bytes());
            bytes.extend(size.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn a_map_s_physical_chunks_come_after_its_virtual_ones() {
        let bytes = map(0, &[(0x10, 0x20)], &[(0x1_4174_0000, 0x3000), (0x1_4175_0000, 0x800)]);
        assert_eq!(physical_chunks(&bytes), Some((false, vec![(0x1_4174_0000, 0x3000), (0x1_4175_0000, 0x800)])));
        assert_eq!(physical_chunks(&map(3, &[], &[])), Some((true, vec![])));
        // Shorter than its counts say: not read.
        assert_eq!(physical_chunks(&bytes[..bytes.len() - 1]), None);
        assert_eq!(physical_chunks(&[1]), None);
    }

    #[test]
    fn a_view_s_bytes_end_with_the_placed_chunk_it_starts_in() {
        let mut placed = BTreeMap::new();
        for (start, end) in [(0x1000, 0x3000), (0x3000, 0x3800)] {
            placed.insert(start, Chunk::new(end));
        }
        assert_eq!(to_chunk_end(&placed, 0x1000), Some(0x2000));
        assert_eq!(to_chunk_end(&placed, 0x2fff), Some(1));
        // The next chunk's first byte is that chunk's, not the one before.
        assert_eq!(to_chunk_end(&placed, 0x3000), Some(0x800));
        assert_eq!(to_chunk_end(&placed, 0x3800), None);
        assert_eq!(to_chunk_end(&placed, 0xfff), None);
    }

    #[test]
    fn memory_outside_placed_chunks_has_the_owner_the_pager_gave_it() {
        let mut handed = BTreeMap::new();
        handed.insert(0x1_0000, (0x1_0000 + handed_bytes(61442), true));
        handed.insert(0x4_0000, (0x4_0000 + handed_bytes(1), false));
        handed.insert(0x4_1000, (0x4_1000 + handed_bytes(61441), false));
        // A chunk of 61442 bytes has a 64 KiB page, a smaller one 4 KiB slots.
        assert_eq!((owner(&handed, 0x1_0000), owner(&handed, 0x1_ffff), owner(&handed, 0x2_0000)), (0, 0, 2));
        assert_eq!((owner(&handed, 0x4_0fff), owner(&handed, 0x4_1000), owner(&handed, 0x5_0000), owner(&handed, 0x5_1000)), (1, 1, 1, 2));
        assert_eq!(owner(&handed, 0), 2);
        // Taken back by any of its bytes.
        assert_eq!(take_back(&mut handed, 0x4_0800, 0x4_1001), (2, 0x1000 + 0x1_0000));
        assert_eq!(owner(&handed, 0x4_0000), 2);
        assert_eq!(take_back(&mut handed, 0x2_0000, 0x4_0000), (0, 0));
    }

    #[test]
    fn the_bytes_of_a_range_in_placed_chunks_are_found_from_either_side() {
        let mut placed = BTreeMap::new();
        for (start, end) in [(0x1000, 0x3000), (0x3000, 0x3800), (0x8000, 0x9000)] {
            placed.insert(start, Chunk::new(end));
        }
        let bytes = |from, to| {
            let mut found = Vec::new();
            inside(&placed, from, to, |at, _, n| found.push((at, n)));
            found
        };
        assert!(bytes(0, 0x1000).is_empty());
        assert_eq!(bytes(0x2000, 0x2001), [(0x1000, 1)]);
        assert_eq!(bytes(0x2800, 0x8800), [(0x1000, 0x800), (0x3000, 0x800), (0x8000, 0x800)]);
        assert!(bytes(0x3800, 0x8000).is_empty());
        assert!(bytes(0x9000, 0x9000).is_empty());
        assert!(bytes(0x9000, 0x8000).is_empty());
    }
}
