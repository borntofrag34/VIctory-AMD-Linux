//! Diagnostics (issue #138, step 2): the title's streamed chunks, kept from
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
//! Here nothing changes in what is copied, asked or guarded. With
//! `VICTORY_STREAMED_COUNT=1` (diagnostics builds; off by default: no hook
//! is placed) the chunks are kept and the counts by reservation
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
//! A map is `{virtual chunks: u8, physical chunks: u8, pages: u16, ..}` and,
//! from +16, chunks of 24 bytes `{source, destination, size}`, the physical
//! ones after the virtual ones. A physical chunk's destination is in the
//! pager's window A (the CPU's); the card is given the same pages in window
//! B. Chunks are kept by their offset in the windows.

use std::collections::BTreeMap;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use crate::byheap::{WHATS, What};

/// The blocks the guards protect.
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
    copied: AtomicU64,
}

/// The placed chunks by the offset they start at; they lie apart.
static PLACED: RwLock<BTreeMap<usize, Chunk>> = RwLock::new(BTreeMap::new());

/// What the hooks told, since the last line.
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
}
const TOLD: usize = 11;
static TOLD_N: [AtomicU64; TOLD] = [const { AtomicU64::new(0) }; TOLD];

fn told(what: Told, n: u64) {
    TOLD_N[what as usize].fetch_add(n, Relaxed);
}

/// The counts by reservation again, per window: all, and in placed chunks.
static ALL: [[AtomicU64; WHATS]; 2] = [const { [const { AtomicU64::new(0) }; WHATS] }; 2];
static IN: [[AtomicU64; WHATS]; 2] = [const { [const { AtomicU64::new(0) }; WHATS] }; 2];
/// The same for what starts in no placed chunk, in a page that had one.
static GIVEN_BACK: [[AtomicU64; WHATS]; 2] = [const { [const { AtomicU64::new(0) }; WHATS] }; 2];
/// Bytes copied per window: a placed chunk's first since its placement, a
/// placed chunk's again, outside placed chunks, and of the last those from
/// pages a chunk was placed in before.
static COPIED: [[AtomicU64; 4]; 2] = [const { [const { AtomicU64::new(0) }; 4] }; 2];

/// The 4 KiB pages of the count below.
const SMALL: usize = 4096;

/// Set in a page's count below once a chunk was placed in it.
const EVER: u32 = 1 << 31;

/// The sizes the named refreshes are counted by: under each, and the rest.
const SIZES: [usize; 5] = [64 << 10, 256 << 10, 1 << 20, 4 << 20, 16 << 20];
/// Refreshes named per window and size: how many, their bytes, their bytes
/// in placed chunks.
static NAMED: [[[AtomicU64; 3]; SIZES.len() + 1]; 2] = [const { [const { [const { AtomicU64::new(0) }; 3] }; SIZES.len() + 1] }; 2];

/// Bytes copied outside placed chunks, by 4 KiB page of the windows (both
/// windows show the same pages), since the page was last in a placement
/// (the low 31 bits; [`EVER`] above them).
fn before() -> &'static [std::sync::atomic::AtomicU32] {
    static BEFORE: std::sync::OnceLock<Vec<std::sync::atomic::AtomicU32>> = std::sync::OnceLock::new();
    BEFORE.get_or_init(|| (0..WINDOWS[1].load(Relaxed).div_ceil(SMALL)).map(|_| std::sync::atomic::AtomicU32::new(0)).collect())
}

/// `VICTORY_STREAMED_COUNT=1`: the hooks are placed and the chunks counted.
#[inline]
pub fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_STREAMED_COUNT").is_ok_and(|v| v.trim() == "1"))
}

fn note(w: Windows) {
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

/// The physical chunks `(destination, size)` of a map whose first bytes are
/// `bytes`, and whether its page count is not 0; `None` if `bytes` is
/// shorter than the map says it is.
fn physical_chunks(bytes: &[u8]) -> Option<(bool, Vec<(usize, usize)>)> {
    let (virtuals, physicals) = (usize::from(*bytes.first()?), usize::from(*bytes.get(1)?));
    let whole = u16::from_le_bytes(bytes.get(2..4)?.try_into().ok()?) != 0;
    let word = |at: usize| Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?) as usize);
    let chunks = (virtuals..virtuals + physicals).map(|i| Some((word(16 + 24 * i + 8)?, word(16 + 24 * i + 16)?))).collect::<Option<Vec<_>>>()?;
    Some((whole, chunks))
}

/// The map at `map` in title memory, read without faulting.
fn read_map(map: usize) -> Option<(bool, Vec<(usize, usize)>)> {
    let mut bytes = vec![0u8; 16];
    if map == 0 || !crate::host::read_into(map as *const u8, &mut bytes) {
        return None;
    }
    let chunks = usize::from(bytes[0]) + usize::from(bytes[1]);
    bytes.resize(16 + 24 * chunks, 0);
    if chunks != 0 && !crate::host::read_into((map + 16) as *const u8, &mut bytes[16..]) {
        return None;
    }
    physical_chunks(&bytes)
}

/// The title placed the resource whose map is at `map`: its physical chunks
/// are final from now on. From the hook at the entry of the function every
/// place function ends with, on the thread that placed.
pub fn placed(windows: Windows, map: usize) {
    note(windows);
    // (Read before the table is held: nothing of the title's is touched
    // under its lock.)
    let Some((_, chunks)) = read_map(map) else {
        told(Told::Unreadable, 1);
        return;
    };
    told(Told::Placements, 1);
    let mut placed = PLACED.write().unwrap_or_else(|e| e.into_inner());
    for (at, size) in chunks {
        if at == 0 || size == 0 {
            continue;
        }
        let Some((_, start)) = place(at) else {
            told(Told::Outside, 1);
            continue;
        };
        let end = start.saturating_add(size);
        let mut over = Vec::new();
        inside(&placed, start, end, |at, _, _| over.push(at));
        for at in over {
            placed.remove(&at);
            told(Told::Replaced, 1);
        }
        placed.insert(start, Chunk { end, copied: AtomicU64::new(0) });
        told(Told::Chunks, 1);
        told(Told::ChunkBytes, size as u64);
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

/// The chunks in `[at, at + size)` (title memory) are placed no more.
fn release(at: usize, size: usize) {
    told(Told::Releases, 1);
    let Some((_, start)) = place(at) else {
        told(Told::Unknown, 1);
        return;
    };
    let mut placed = PLACED.write().unwrap_or_else(|e| e.into_inner());
    let mut gone = Vec::new();
    inside(&placed, start, start.saturating_add(size.max(1)), |at, c, _| gone.push((at, c.end - at)));
    if gone.is_empty() {
        told(Told::Unknown, 1);
    }
    for (at, bytes) in gone {
        placed.remove(&at);
        told(Told::ReleasedBytes, bytes as u64);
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
        told(Told::Unreadable, 1);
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
pub(crate) fn count(what: What, at: usize, n: u64) {
    if !on() {
        return;
    }
    let Some((window, start)) = place(at) else { return };
    ALL[window][what as usize].fetch_add(n, Relaxed);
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
            for (count, more) in NAMED[window][size].iter().zip([1, n, falls]) {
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
    if within(start, 1) == 0 && before().get(start / SMALL).is_some_and(|page| page.load(Relaxed) & EVER != 0) {
        GIVEN_BACK[window][what as usize].fetch_add(n, Relaxed);
    }
}

/// A host copy took title memory `[from, to)`.
pub(crate) fn copied(from: usize, to: usize) {
    if !on() || from >= to {
        return;
    }
    let Some((window, start)) = place(from) else { return };
    let placed = PLACED.read().unwrap_or_else(|e| e.into_inner());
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
    let mut at = start;
    while at < end {
        let next = ((at / SMALL + 1) * SMALL).min(end);
        let mut within = 0;
        inside(&placed, at, next, |_, _, n| within += n);
        if let Some(page) = before.get(at / SMALL).filter(|_| next - at > within)
            && page.fetch_add((next - at - within) as u32, Relaxed) & EVER != 0
        {
            counts[3].fetch_add((next - at - within) as u64, Relaxed);
        }
        at = next;
    }
}

/// With the frame lines: what the hooks told, and a line per window.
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
    for (window, name) in ["window A (the CPU's)", "window B (the GPU's)"].into_iter().enumerate() {
        let all: [f64; WHATS] = std::array::from_fn(|w| ALL[window][w].swap(0, Relaxed) as f64 / frames);
        let within: [f64; WHATS] = std::array::from_fn(|w| IN[window][w].swap(0, Relaxed) as f64 / frames);
        let copied: [f64; 4] = std::array::from_fn(|i| COPIED[window][i].swap(0, Relaxed) as f64 / frames / 1e6);
        let named: Vec<String> = NAMED[window]
            .iter()
            .zip(["under 64 KiB", "under 256 KiB", "under 1 MB", "under 4 MB", "under 16 MB", "16 MB and more"])
            .map(|(n, size)| {
                let [count, bytes, falls] = [0, 1, 2].map(|i| n[i].swap(0, Relaxed) as f64 / frames);
                format!("{size} {count:.1} ({:.1} MB, {:.1} of them in placed chunks)", bytes / 1e6, falls / 1e6)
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
    }
}

#[cfg(test)]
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
    fn the_bytes_of_a_range_in_placed_chunks_are_found_from_either_side() {
        let mut placed = BTreeMap::new();
        for (start, end) in [(0x1000, 0x3000), (0x3000, 0x3800), (0x8000, 0x9000)] {
            placed.insert(start, Chunk { end, copied: AtomicU64::new(0) });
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
