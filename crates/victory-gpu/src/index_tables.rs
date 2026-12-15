//! Tables of views read as lists (issue #148, `VICTORY_INDEX_TABLES=compute`, off by
//! default until validated): the form of larp's tables (larp 86f734ef4f, `SLOT_TABLES`
//! t252), on the compute programs that are not the ambient or light-probe stand-ins
//! (`shader_cache::kept_from_lists`).
//!
//! A program translated so reads entry `k` of the table whose user-data dword is `d` at
//! the slot that word `d / 32 + k` of its list view holds
//! (`victory_shader::emit::SLOT_TABLES`), not at slot `d / 32 + k`. Here the host writes
//! those words into the list's scratch and binds the view of the scratch chunk they lie
//! in; the dword of each table becomes the place of its first word times 32.
//!
//! P1a (this step): the words name the very slots the tables' path makes and reads now
//! ([`State::tables`]): the dynamic slots of a table made afresh, the title's own slots of
//! one read in place. Nothing is made fewer times yet; the picture must stay the same,
//! and the step shows the shader's side and its guards at work and what the indirection
//! costs. P1b makes an entry's view once per list instead of once per table.
//!
//! Out of the heap, never: the list view is a table of one raw view (a read past it gives
//! 0, slot 0), every word is a slot clamped to the null slot ([`word`]), and the shader
//! clamps each word as it clamps a slot (`view_heap_limit`, the raw twins', the strides').
//! A table that cannot be listed drops the dispatch, as a table without free slots does.

use super::*;
use crate::pipeline::Translated;
use crate::pipeline::host::Stage;

/// Words a table read in place gets at least: the shader may index past the entries its
/// used-resource list names (descriptor arrays), which in place read the title's next slots.
const DIRECT_WORDS: u32 = 64;

/// The user-data dword of a table whose first word is word `place` of the list view: the
/// place times 32, which the console code's `>> 5` turns into the place again. None past
/// what 32 bits hold.
pub(super) fn list_dword(place: u32) -> Option<u32> {
    (place <= u32::MAX >> 5).then_some(place << 5)
}

/// The word of heap slot `slot`: the slot, or the null slot at the heap's end past it (`null`
/// 0: the heap has no null slot, the slot as it is).
pub(super) fn word(slot: u32, null: u32) -> u32 {
    if null == 0 { slot } else { slot.min(null) }
}

/// Words of a table read in place whose first slot is `first`, of a heap of `count` title
/// slots, `n` the entries the shader names: at least [`DIRECT_WORDS`], the title's slots only,
/// one at least.
pub(super) fn direct_len(n: u32, first: u32, count: u32) -> u32 {
    n.max(DIRECT_WORDS).min(count.saturating_sub(first)).max(1)
}

/// What a list keeps for its list words ([`State::index_tables`]).
#[derive(Default)]
pub(super) struct Lists {
    /// The scratch chunks whose views are bound so far: the chunk (its interface pointer)
    /// and the dynamic slot of its raw view, given back with the list's others.
    views: Vec<(usize, u32)>,
}

impl State {
    /// [`State::tables`] for a stage whose tables of views are read as lists
    /// ([`Stage::lists`]): the tables as that makes them, then each one's words, and the
    /// list view bound. The tables' user-data dwords as `tables` gives them (an entry
    /// `u32::MAX`: the dispatch is dropped).
    pub(super) fn index_tables(
        &mut self,
        list: &HostList,
        stage: &Stage,
        t: &Translated,
        compute: bool,
    ) -> Few<(u8, u32), 16> {
        let made = self.tables(list, &t.tables, &t.host.half_views, compute);
        let Some(param) = stage.lists else {
            return made;
        };
        if made.iter().any(|m| m.1 == u32::MAX) {
            return made;
        }
        #[cfg(feature = "diagnostics")]
        let began = crate::clock::Instant::now();
        let words = self.list_words(list, t, &made, compute);
        #[cfg(feature = "diagnostics")]
        count::bound(began, words.as_ref().map(|w| w.1.len()));
        match words {
            Some((handle, listed)) => {
                self.set_root_table(list, compute, param, handle);
                listed
            }
            None => {
                let mut dropped = made;
                dropped.push((0, u32::MAX));
                dropped
            }
        }
    }

    /// The words of every table of views the stage reads, written into the list's scratch:
    /// the handle of the list view and each table's user-data dword. None: no view heap, a
    /// table unset or outside it, or no room.
    fn list_words(
        &mut self,
        list: &HostList,
        t: &Translated,
        made: &Few<(u8, u32), 16>,
        compute: bool,
    ) -> Option<(D3D12_GPU_DESCRIPTOR_HANDLE, Few<(u8, u32), 16>)> {
        if self.tables_gone {
            // (A list that ran and records again: its views were given back.)
            self.lists.views.clear();
        }
        let heap = match self.heaps[0] {
            0 => {
                once!("a program reads its tables as lists without a view heap: the dispatch is dropped");
                return None;
            }
            h => crate::descriptor::heap(h as This),
        };
        let host = heap.host()?;
        let null = victory_shader::emit::view_heap_limit();
        // (Root slot, first slot, words.)
        let mut tables: Few<(u8, u32, u32), 16> = Few::default();
        let mut total = 0u32;
        for u in &t.host.user_data {
            if u.root != RootType::Table || tables.iter().any(|x| x.0 == u.slot) {
                continue;
            }
            let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
                once!(slot = u.slot, "a program reads as a list a table the title did not set: the dispatch is dropped");
                return None;
            };
            let Some(of) = self.heap_of(table) else {
                once!(slot = u.slot, "a table read as a list outside the bound heaps: the dispatch is dropped");
                return None;
            };
            if of.samplers() {
                // A table of samplers: read from the sampler heap as before.
                continue;
            }
            if !std::ptr::eq(of, heap) || (table - of.start) % 32 != 0 {
                once!(slot = u.slot, "a table read as a list not on a slot of the bound view heap: the dispatch is dropped");
                return None;
            }
            let n = self.list_len(&t.tables, &t.host.half_views, u.slot, compute);
            let (first, len) = match made.iter().find(|m| m.0 == u.slot) {
                // Made afresh: its dynamic slots, as many as were made.
                Some(&(_, offset)) => (offset / 32, n),
                None => {
                    let first = ((table - of.start) / 32) as u32;
                    (first, direct_len(n, first, host.count()))
                }
            };
            tables.push((u.slot, first, len));
            total = total.checked_add(len)?;
        }
        if tables.is_empty() {
            once!("a program reads tables as lists and none of them is a table of views");
        }
        #[cfg(feature = "diagnostics")]
        count::add(count::WORDS, u64::from(total));
        let (buffer, gpu, data) = list.scratch_held(u64::from(total.max(1)) * 4)?;
        // SAFETY: a live buffer.
        let base = unsafe { buffer.GetGPUVirtualAddress() };
        let mut place = u32::try_from((gpu - base) / 4).ok()?;
        // SAFETY: `total` words of upload memory the list holds, aligned on 256 bytes.
        let words = unsafe { std::slice::from_raw_parts_mut(data.cast::<u32>(), total as usize) };
        let mut listed = Few::default();
        let mut at = 0usize;
        for &(slot, first, len) in tables.iter() {
            for (k, w) in words[at..at + len as usize].iter_mut().enumerate() {
                *w = word(first.saturating_add(k as u32), null);
            }
            at += len as usize;
            listed.push((slot, list_dword(place)?));
            place = place.checked_add(len)?;
        }
        // The chunk's view: one a chunk and list.
        let chunk = buffer.as_raw() as usize;
        let index = match self.lists.views.iter().find(|v| v.0 == chunk) {
            Some(&(_, index)) => index,
            None => {
                let Some(index) = host.dynamic(1) else {
                    once!("no free slot for a list view: the dispatch is dropped");
                    return None;
                };
                self.dynamic.push((std::ptr::from_ref(heap) as usize, index, 1));
                // SAFETY: a live buffer.
                let width = unsafe { buffer.GetDesc() }.Width;
                host.raw_at_unkept(index, &buffer, 0, width);
                self.kept_dynamic.push(buffer.clone());
                self.lists.views.push((chunk, index));
                #[cfg(feature = "diagnostics")]
                count::add(count::VIEWS, 1);
                index
            }
        };
        Some((host.gpu_handle(index), listed))
    }

    /// Entries of the table in root parameter `slot` that the shader reads, as
    /// [`State::tables`] counts them for a table it makes: the last one its used-resource
    /// list names, picks by root constants, or moves halves through, plus one. 1 for a table
    /// without a declaration.
    fn list_len(&self, plan: &TablePlan, half: &[(u8, u32)], slot: u8, compute: bool) -> u32 {
        let Some(group) = plan.groups.iter().find(|g| g.slot == slot) else {
            return 1;
        };
        let mut last = group.max_dword / 8;
        for index in &group.indexed {
            let constant = self.user_value(compute, index.constant_slot, RootType::Constants, index.constant_dword);
            last = last.max(index.byte_offset.wrapping_add(constant << index.shift) / 32);
        }
        for &(s, at) in half {
            if s == slot {
                last = last.max(at / 8);
            }
        }
        last.saturating_add(1)
    }
}

/// What the lists cost, under `VICTORY_CALL_KINDS=1` (diagnostics builds): a line every
/// [`count::FRAMES`] frames, per frame on all threads: the binds of stages read as lists,
/// the tables listed and their words, the list views made, the time spent writing the
/// lists (after `State::tables`, which the binds' table part times as before), the binds
/// dropped for a table that could not be listed.
#[cfg(feature = "diagnostics")]
mod count {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    pub(super) const BINDS: usize = 0;
    pub(super) const TABLES: usize = 1;
    pub(super) const WORDS: usize = 2;
    pub(super) const VIEWS: usize = 3;
    const NS: usize = 4;
    const DROPPED: usize = 5;
    /// Frames a line covers.
    pub(super) const FRAMES: u64 = 60;
    static N: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
    /// The frame the counts run from (0: not begun).
    static FROM: AtomicU64 = AtomicU64::new(0);

    fn on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var("VICTORY_CALL_KINDS").is_ok_and(|v| v.trim() == "1"))
    }

    pub(super) fn add(what: usize, n: u64) {
        if on() {
            N[what].fetch_add(n, Relaxed);
        }
    }

    /// A bind's lists written from `began` on: so many tables, or none could be (dropped).
    pub(super) fn bound(began: crate::clock::Instant, tables: Option<usize>) {
        if !on() {
            return;
        }
        N[NS].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
        N[BINDS].fetch_add(1, Relaxed);
        match tables {
            Some(n) => N[TABLES].fetch_add(n as u64, Relaxed),
            None => N[DROPPED].fetch_add(1, Relaxed),
        };
        let now = crate::frame::current();
        let from = FROM.load(Relaxed);
        if from == 0 {
            let _ = FROM.compare_exchange(0, now.max(1), Relaxed, Relaxed);
            return;
        }
        if now < from + FRAMES || FROM.compare_exchange(from, now, Relaxed, Relaxed).is_err() {
            return;
        }
        let frames = (now - from) as f64;
        let v = [0, 1, 2, 3, 4, 5].map(|i| N[i].swap(0, Relaxed) as f64);
        tracing::info!(
            "tables read as lists per frame (VICTORY_INDEX_TABLES, VICTORY_CALL_KINDS, all threads, {frames:.0} frames): \
             {:.0} binds, {:.0} tables listed, {:.0} words, {:.2} list views made, {:.3} ms writing the lists \
             ({:.2} us a bind), {:.1} dropped",
            v[BINDS] / frames,
            v[TABLES] / frames,
            v[WORDS] / frames,
            v[VIEWS] / frames,
            v[NS] / 1e6 / frames,
            if v[BINDS] > 0.0 { v[NS] / 1e3 / v[BINDS] } else { 0.0 },
            v[DROPPED] / frames,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{direct_len, list_dword, word};

    #[test]
    fn a_tables_dword_is_its_first_words_place_times_32() {
        assert_eq!(list_dword(0), Some(0));
        assert_eq!(list_dword(3), Some(96));
        // The console code adds the entry's bytes and shifts by 5: word place + k.
        for (place, k) in [(0u32, 0u32), (7, 2), (1 << 20, 63)] {
            let dword = list_dword(place).unwrap();
            assert_eq!((dword + 32 * k) >> 5, place + k);
            // And a dword of a descriptor's own (the fourth of a buffer's).
            assert_eq!((dword + 32 * k + 16) >> 5, place + k);
        }
        assert_eq!(list_dword(u32::MAX >> 5), Some((u32::MAX >> 5) << 5));
        assert_eq!(list_dword((u32::MAX >> 5) + 1), None);
    }

    #[test]
    fn a_word_never_names_a_slot_past_the_null_one() {
        let null = (1 << 21) - 1;
        assert_eq!(word(5, null), 5);
        assert_eq!(word(null, null), null);
        assert_eq!(word(null + 1, null), null);
        assert_eq!(word(u32::MAX, null), null);
        // No null slot: the shader's clamp is off too.
        assert_eq!(word(u32::MAX, 0), u32::MAX);
    }

    #[test]
    fn a_table_read_in_place_lists_the_title_slots_only() {
        // At least 64 words, more if the shader names more.
        assert_eq!(direct_len(3, 0, 1000), 64);
        assert_eq!(direct_len(100, 0, 1000), 100);
        // Never past the title's slots (the dynamic ones follow).
        assert_eq!(direct_len(3, 990, 1000), 10);
        assert_eq!(direct_len(100, 950, 1000), 50);
        // One at least, even at the end.
        assert_eq!(direct_len(3, 1000, 1000), 1);
        assert_eq!(direct_len(3, 2000, 1000), 1);
    }
}
