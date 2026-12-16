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

/// The heap slot a program translated without list words reads for entry `entry` of the table
/// whose user-data dword is `dword`: the dword plus the entry's bytes, over 32 (the console code's
/// `>> 5`). A list word ([`State::word_values`]) of a table read in place, or of a slot with no
/// table (`State::user_value` gives such a table's dword as 0), is that slot.
pub(super) fn read_index(dword: u32, entry: u32) -> u32 {
    dword.wrapping_add(entry.wrapping_mul(32)) >> 5
}

/// How [`State::word_values`] found a list word (`VICTORY_LIST_WORDS=1`), for the shadow's
/// counts (`VICTORY_LIST_WORDS_SHADOW=1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WordKind {
    /// No table in the entry's slot: the slot [`read_index`] gives from dword 0.
    Unbound,
    /// A table outside the bound heaps: likewise.
    Outside,
    /// A table read in place: the title's slot.
    InPlace,
    /// A table made afresh, the entry's view met again in the recording: its dynamic slot.
    Found,
    /// A table made afresh, the entry's view made now in a dynamic slot of its own.
    Made,
}

/// Words of a table read in place whose first slot is `first`, of a heap of `count` title
/// slots, `n` the entries the shader names: at least [`DIRECT_WORDS`], the title's slots only,
/// one at least.
pub(super) fn direct_len(n: u32, first: u32, count: u32) -> u32 {
    n.max(DIRECT_WORDS).min(count.saturating_sub(first)).max(1)
}

/// Whether `n` words from word `place` of a scratch chunk lie in the words the shader reads
/// of a chunk from its start (`victory_shader::emit::LIST_WORDS`, a whole chunk).
pub(super) fn in_chunk(place: u32, n: u32) -> bool {
    place.checked_add(n).is_some_and(|end| end <= victory_shader::emit::LIST_WORDS)
}

/// What a stage's list words are bound as ([`State::index_tables`]).
pub(super) enum Bound {
    /// A table of one view of the chunk they lie in.
    Table(D3D12_GPU_DESCRIPTOR_HANDLE),
    /// A root view at the start of the whole chunk they lie in
    /// (`crate::pipeline::host::lists_root`).
    Root(u64),
}

/// What a list keeps for its list words ([`State::index_tables`]).
#[derive(Default)]
pub(super) struct Lists {
    /// The scratch chunks whose views are bound so far: the chunk (its interface pointer)
    /// and the dynamic slot of its raw view, given back with the list's others.
    views: Vec<(usize, u32)>,
    /// `VICTORY_LIST_WORDS=1` ([`State::word_tables`]).
    words: Words,
    /// `VICTORY_LIST_WORDS_SHADOW=1` ([`State::word_shadow`]).
    #[cfg(feature = "diagnostics")]
    shadow: ShadowReads,
}

/// `VICTORY_LIST_WORDS_SHADOW=1` ([`State::word_shadow`]), while a bind is compared: the title's
/// record of each entry the words name as [`State::tables`] read it ([`Lists::note_read`]) and as
/// [`State::word_values`] reads it again, and the root parameters whose table `State::tables`
/// found made already ([`Lists::note_reused`]).
#[cfg(feature = "diagnostics")]
#[derive(Default)]
struct ShadowReads {
    on: bool,
    want: [(u8, u32); 16],
    wanted: usize,
    read: [Option<[u32; 3]>; 16],
    reread: [Option<[u32; 3]>; 16],
    reused: [u64; 4],
}

#[cfg(feature = "diagnostics")]
impl Lists {
    /// See [`ShadowReads`]: the record `State::tables` read for the entry `k` of the table at
    /// root parameter `slot`.
    pub(super) fn note_read(&mut self, slot: u8, k: u32, record: [u32; 3]) {
        let s = &mut self.shadow;
        if s.on {
            for i in 0..s.wanted {
                if s.want[i] == (slot, k) {
                    s.read[i] = Some(record);
                }
            }
        }
    }

    /// See [`ShadowReads`]: the table at root parameter `slot` was made before, `State::tables`
    /// binds it again.
    pub(super) fn note_reused(&mut self, slot: u8) {
        if self.shadow.on {
            self.shadow.reused[usize::from(slot / 64)] |= 1u64 << (slot % 64);
        }
    }

    /// See [`ShadowReads`]: from now on, note the records of these entries.
    fn shadow_begin(&mut self, entries: &[(u8, u32)]) {
        let wanted = entries.len().min(16);
        self.shadow = ShadowReads { on: true, wanted, ..ShadowReads::default() };
        self.shadow.want[..wanted].copy_from_slice(&entries[..wanted]);
    }
}

/// See [`ShadowReads`]: a word that is not what the shader reads, by its record's two reads.
#[cfg(feature = "diagnostics")]
fn shadow_reads(read: Option<[u32; 3]>, reread: Option<[u32; 3]>) -> count::Reads {
    match (read, reread) {
        (Some(a), Some(b)) if a == b => count::Reads::Same,
        (Some(_), Some(_)) => count::Reads::Changed,
        _ => count::Reads::Unseen,
    }
}

/// Dynamic slots [`State::word_slot`] takes at a time.
const WORD_SLOTS: u32 = 64;

/// The key of a table entry's view made for list words in a recording ([`Words`]): the title
/// slot it is read at, its record, and whether it is shown as its 16-bit unsigned form
/// (`HostShader::half_views`).
type WordKey = (u64, [u32; 3], bool);

/// What a recording keeps for list words (`VICTORY_LIST_WORDS=1`, [`State::word_tables`]): the
/// dynamic slot each entry's view was made in, once a recording, and the part of the list it
/// was made in; dynamic slots taken and not handed out yet. Cleared with the recording
/// (`State::tables_done`, which gives the slots back).
#[derive(Default)]
pub(super) struct Words {
    recording: u64,
    slots: std::collections::HashMap<WordKey, (u32, u16), std::hash::BuildHasherDefault<crate::host::AddressHash>>,
    /// (Heap, next slot, end).
    free: (usize, u32, u32),
}

/// A recording's number for [`crate::descriptor::host::HostHeap::make_listed`] when list
/// words begin it: apart from `State::tables`' own numbers.
fn word_recording() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1 << 62);
    NEXT.fetch_add(1, Ordering::Relaxed)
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
        if let Some(param) = stage.list_words {
            #[cfg(feature = "diagnostics")]
            let began = crate::shader_cache::lists_sizes().then(crate::clock::Instant::now);
            let made = self.word_tables(list, t, compute, param);
            #[cfg(feature = "diagnostics")]
            if let Some(began) = began {
                count::program_words(&stage.shader.hash, t.host.list_words.len() as u64, began.elapsed().as_nanos() as u64);
            }
            return made;
        }
        #[cfg(feature = "diagnostics")]
        let began = crate::shader_cache::lists_sizes().then(crate::clock::Instant::now);
        #[cfg(feature = "diagnostics")]
        if stage.shadow_words
            && let Some(worded) = stage.shader.translated()
        {
            self.lists.shadow_begin(&worded.host.list_words);
        }
        let made = self.tables(list, &t.tables, &t.host.half_views, compute);
        #[cfg(feature = "diagnostics")]
        if stage.shadow_words {
            if made.iter().all(|m| m.1 != u32::MAX) {
                self.word_shadow(list, stage, t, compute, &made);
            }
            self.lists.shadow.on = false;
        }
        #[cfg(feature = "diagnostics")]
        if let Some(began) = began {
            let ns = began.elapsed().as_nanos() as u64;
            // The slots of each table made afresh, as `State::tables` counts them.
            let entries: u64 = made
                .iter()
                .map(|&(slot, _)| {
                    t.tables.groups.iter().find(|g| g.slot == slot).map_or(0, |g| u64::from(g.max_dword / 8 + 1))
                })
                .sum();
            count::program(&stage.shader.hash, made.len() as u64, entries, ns);
        }
        if let Some(p) = stage.list_consts {
            // `VICTORY_LISTS_SIGNATURE=K`: the K root constants the shader adds, at 0.
            const ZEROS: [u32; 32] = [0; 32];
            let k = (victory_shader::emit::lists_consts() as usize).min(ZEROS.len());
            self.set_root_constants(list, compute, p, &ZEROS[..k]);
        }
        let Some(param) = stage.lists else {
            return made;
        };
        if made.iter().any(|m| m.1 == u32::MAX) {
            return made;
        }
        if victory_shader::emit::lists_probe() {
            // `VICTORY_LISTS_PROBE`: the view of words that stay 0, the dwords the heap's.
            return match self.probe_view(list) {
                Some(Bound::Table(handle)) => {
                    self.set_root_table(list, compute, param, handle);
                    made
                }
                Some(Bound::Root(gpu)) => {
                    self.set_root_srv(list, compute, param, gpu);
                    made
                }
                None => {
                    let mut dropped = made;
                    dropped.push((0, u32::MAX));
                    dropped
                }
            };
        }
        #[cfg(feature = "diagnostics")]
        let began = crate::clock::Instant::now();
        let words = self.list_words(list, t, &made, compute);
        #[cfg(feature = "diagnostics")]
        count::bound(began, words.as_ref().map(|w| w.1.len()));
        // `VICTORY_LISTS_SIGNATURE`: the words written and their view bound as for a stage
        // that reads them, the dwords left the heap's (the shader reads its tables there).
        let unread = stage.lists_unread;
        match words {
            Some((Bound::Table(handle), listed)) => {
                self.set_root_table(list, compute, param, handle);
                if unread { made } else { listed }
            }
            Some((Bound::Root(gpu), listed)) => {
                self.set_root_srv(list, compute, param, gpu);
                if unread { made } else { listed }
            }
            None if unread => made,
            None => {
                let mut dropped = made;
                dropped.push((0, u32::MAX));
                dropped
            }
        }
    }

    /// The words of every table of views the stage reads, written into the list's scratch:
    /// what to bind ([`Bound`]) and each table's user-data dword. None: no view heap, a
    /// table unset or outside it, or no room.
    fn list_words(
        &mut self,
        list: &HostList,
        t: &Translated,
        made: &Few<(u8, u32), 16>,
        compute: bool,
    ) -> Option<(Bound, Few<(u8, u32), 16>)> {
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
        let bytes = u64::from(total.max(1)) * 4;
        let root = crate::pipeline::host::lists_root();
        // Through a root view: in a whole chunk, from whose start the shader's clamp keeps
        // the reads in it.
        let (buffer, gpu, data) = if root {
            let (buffer, at, data) = list.scratch_in_whole_chunk(bytes)?;
            // SAFETY: a live buffer.
            let gpu = unsafe { buffer.GetGPUVirtualAddress() } + at;
            (buffer, gpu, data)
        } else {
            list.scratch_held(bytes)?
        };
        // SAFETY: a live buffer.
        let base = unsafe { buffer.GetGPUVirtualAddress() };
        let mut place = u32::try_from((gpu - base) / 4).ok()?;
        if root && !in_chunk(place, total) {
            once!("list words past their chunk: the dispatch is dropped");
            return None;
        }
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
        if root {
            // (The list holds its scratch chunks until it is reset.)
            return Some((Bound::Root(base), listed));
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
        Some((Bound::Table(host.gpu_handle(index)), listed))
    }

    /// `VICTORY_LISTS_PROBE` (`victory_shader::emit::lists_probe`): what to bind for the
    /// shader's read of word 0, a buffer of zeros made once and never written again (so the
    /// card's caches keep its words), its view one a list and heap as the list views.
    fn probe_view(&mut self, list: &HostList) -> Option<Bound> {
        const BYTES: u64 = 256;
        static ZEROS: std::sync::OnceLock<Option<ID3D12Resource>> = std::sync::OnceLock::new();
        let buffer = ZEROS
            .get_or_init(|| {
                let (buffer, data) = crate::host::host()?.upload_buffer(BYTES)?;
                // SAFETY: `BYTES` bytes of mapped upload memory.
                unsafe { std::ptr::write_bytes(data, 0, BYTES as usize) };
                Some(buffer)
            })
            .clone()?;
        if crate::pipeline::host::lists_root() {
            // SAFETY: a live buffer.
            return Some(Bound::Root(unsafe { buffer.GetGPUVirtualAddress() }));
        }
        if self.tables_gone {
            self.lists.views.clear();
        }
        let heap = match self.heaps[0] {
            0 => return None,
            h => crate::descriptor::heap(h as This),
        };
        let host = heap.host()?;
        let key = buffer.as_raw() as usize;
        let index = match self.lists.views.iter().find(|v| v.0 == key) {
            Some(&(_, index)) => index,
            None => {
                let index = host.dynamic(1)?;
                self.dynamic.push((std::ptr::from_ref(heap) as usize, index, 1));
                host.raw_at_unkept(index, &buffer, 0, BYTES);
                self.kept_dynamic.push(buffer.clone());
                self.lists.views.push((key, index));
                index
            }
        };
        let _ = list;
        Some(Bound::Table(host.gpu_handle(index)))
    }

    /// `VICTORY_LIST_WORDS=1` (form (b) step 1, P1; issue #148): the stage's list words, the
    /// slot of the view of each table entry its shader reads (`HostShader::list_words`), set as
    /// its root constants in `param`; no table is made for it.
    ///
    /// A table [`State::tables`] would read in place (no constant buffer in it, within the
    /// title's slots, no halves): its entries are brought up to date as there, and a word is the
    /// slot the shader would read without words. A table it would make afresh: each entry's
    /// view is made once a recording in a dynamic slot of its own ([`Words`]), as that makes a
    /// table's entry, and a word names that slot; an entry met again is gone through as a walk
    /// of a known table goes through it. The tables' dwords stay the title's (the shader reads
    /// none); an entry `u32::MAX`: no dynamic slot was free, the bind is dropped.
    fn word_tables(&mut self, list: &HostList, t: &Translated, compute: bool, param: u32) -> Few<(u8, u32), 16> {
        let mut made: Few<(u8, u32), 16> = Few::default();
        let mut kinds = [WordKind::Unbound; 16];
        let Some(words) = self.word_values(list, &t.tables, &t.host.half_views, &t.host.list_words, compute, &mut kinds) else {
            made.push((0, u32::MAX));
            return made;
        };
        let n = (victory_shader::emit::list_words_dwords(t.host.list_words.len()) as usize).min(words.len());
        self.set_root_constants(list, compute, param, &words[..n]);
        #[cfg(feature = "diagnostics")]
        count::add_words(count::W_BINDS, 1);
        made
    }

    /// The words of [`State::word_tables`] for the entries `entries` ((table slot, entry) each, as
    /// `HostShader::list_words` gives them) of a program whose tables `plan` plans (its halves
    /// `half`, `HostShader::half_views`), and how each was found (`kinds`). None: no dynamic slot
    /// was free.
    pub(super) fn word_values(
        &mut self,
        list: &HostList,
        plan: &TablePlan,
        half: &[(u8, u32)],
        entries: &[(u8, u32)],
        compute: bool,
        kinds: &mut [WordKind; 16],
    ) -> Option<[u32; 16]> {
        // Which tables `State::tables` would make afresh.
        let mut fresh = [0u64; 4];
        let is_fresh = |fresh: &[u64; 4], slot: u8| fresh[usize::from(slot / 64)] & (1u64 << (slot % 64)) != 0;
        for group in &plan.groups {
            let needs = group.has_cbv
                || match self.roots_ref(compute).get(usize::from(group.slot)) {
                    Some(&Root::Table(table)) => self.heap_of(table).is_some_and(|heap| {
                        heap.host().is_some_and(|host| group.needs_snapshot(heap, host.count(), table))
                    }),
                    _ => false,
                };
            if needs {
                fresh[usize::from(group.slot / 64)] |= 1u64 << (group.slot % 64);
            }
        }
        for &(slot, at) in half {
            let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
                continue;
            };
            let Some(view) = crate::descriptor::view(table + u64::from(at) * 4) else {
                continue;
            };
            if crate::descriptor::host::half_view(&view).is_some() {
                fresh[usize::from(slot / 64)] |= 1u64 << (slot % 64);
            }
        }
        for u in plan.direct.iter() {
            if !is_fresh(&fresh, u.slot) {
                self.table_entry(list, u, compute);
            }
        }
        if self.recording == 0 {
            self.recording = word_recording();
        }
        if self.lists.words.recording != self.recording {
            self.lists.words.recording = self.recording;
            self.lists.words.slots.clear();
            self.lists.words.free = (0, 0, 0);
        }
        let mut batch: Option<crate::descriptor::host::TableBatchGuard> = None;
        let mut words = [0u32; 16];
        // The fresh tables that had an entry made in this bind: their title slots are a
        // table's, as `State::tables` marks them when it makes one.
        let mut stamped: Few<u8, 8> = Few::default();
        for (i, &(slot, entry)) in entries.iter().enumerate() {
            let Some(w) = words.get_mut(i) else {
                break;
            };
            // What the shader reads without words: the table's dword plus the entry's bytes, over
            // 32; the dword `State::user_value` gives a slot without a table, or with one outside
            // the bound heaps, is 0.
            let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
                (*w, kinds[i]) = (read_index(0, entry), WordKind::Unbound);
                continue;
            };
            let Some(heap) = self.heap_of(table) else {
                (*w, kinds[i]) = (read_index(0, entry), WordKind::Outside);
                continue;
            };
            let dword = (table - heap.start) as u32;
            let handle = table + u64::from(entry) * 32;
            let host = match heap.host() {
                Some(host) if is_fresh(&fresh, slot) && !heap.samplers() && dword.is_multiple_of(32) && heap.index(handle).is_some() => host,
                _ => {
                    (*w, kinds[i]) = (read_index(dword, entry), WordKind::InPlace);
                    continue;
                }
            };
            #[cfg(feature = "diagnostics")]
            count::add_words(count::W_FRESH, 1);
            let group = plan.groups.iter().find(|g| g.slot == slot);
            let kind = group.and_then(|g| g.entry(entry)).map(|u| u.kind);
            let halved = half.contains(&(slot, entry * 8));
            // SAFETY: a descriptor slot of a heap in title memory.
            let record = unsafe { (handle as *const [u32; 3]).read_unaligned() };
            #[cfg(feature = "diagnostics")]
            if self.lists.shadow.on {
                self.lists.shadow.reread[i] = Some(record);
            }
            let key: WordKey = (handle, record, halved);
            let part = self.part;
            if record[0] == crate::descriptor::VIEW_TAG
                && let Some(&(index, made_in)) = self.lists.words.slots.get(&key)
                && (made_in == part || !made_before_a_cut(crate::toggled!("VICTORY_CUT_TABLES")))
            {
                #[cfg(feature = "diagnostics")]
                count::add_words(count::W_FOUND, 1);
                if let Some(kind) = kind {
                    self.word_walked(list, record, kind);
                }
                (*w, kinds[i]) = (index, WordKind::Found);
                continue;
            }
            let Some(index) = self.word_slot(heap, host) else {
                once!("no free dynamic slot for a list word: the bind is dropped");
                if let Some(batch) = batch {
                    batch.finish_into(&mut self.kept_dynamic);
                }
                return None;
            };
            // The title's slot of the entry, when its whole table lies in the title's slots.
            let n = group.map_or(0, |g| g.max_dword / 8).max(half.iter().filter(|h| h.0 == slot).map(|h| h.1 / 8).max().unwrap_or(0)) + 1;
            let title = heap.index(table).filter(|first| first + n <= host.count()).map(|first| first + entry);
            if let Some(g) = group
                && let Some(first) = heap.index(table).filter(|first| first + n <= host.count())
                && !stamped.contains(&slot)
            {
                stamped.push(slot);
                if n <= 64 {
                    host.slot_tabled_range(first, n);
                } else {
                    for &(k, _) in &g.by_descriptor {
                        if k < n {
                            host.slot_tabled(first + k);
                        }
                    }
                }
            }
            if batch.is_none() {
                batch = Some(crate::descriptor::host::copies_begin(self.recording));
            }
            let keep = self.word_made(list, heap, host, index, record, handle, slot, kind, halved, title);
            #[cfg(feature = "diagnostics")]
            count::add_words(count::W_MADE, 1);
            if keep {
                self.lists.words.slots.insert(key, (index, part));
            }
            (*w, kinds[i]) = (index, WordKind::Made);
        }
        if let Some(batch) = batch {
            batch.finish_into(&mut self.kept_dynamic);
        }
        Some(words)
    }

    /// `VICTORY_LIST_WORDS_SHADOW=1` (`crate::shader_cache::list_words_shadow`): the words
    /// [`State::word_values`] makes for the entries the stage's translation with list words names,
    /// each compared with the slot the shader reads now, its table's dword (`made`'s for a table
    /// [`State::tables`] made afresh, else `State::user_value`'s) plus the entry's bytes, over 32:
    /// the same slot, or the same descriptor bytes there (and in the raw twins), or a difference,
    /// counted by how the word was found and logged (`count::shadow`). The shader reads no word.
    #[cfg(feature = "diagnostics")]
    fn word_shadow(&mut self, list: &HostList, stage: &Stage, t: &Translated, compute: bool, made: &Few<(u8, u32), 16>) {
        let Some(worded) = stage.shader.translated() else {
            return;
        };
        let entries = &worded.host.list_words[..worded.host.list_words.len().min(16)];
        let mut kinds = [WordKind::Unbound; 16];
        let Some(words) = self.word_values(list, &t.tables, &t.host.half_views, entries, compute, &mut kinds) else {
            count::shadow_dropped();
            return;
        };
        // The view heap the shader reads its slots in.
        let host = match self.heaps[0] {
            0 => None,
            h => crate::descriptor::heap(h as This).host(),
        };
        for (i, &(slot, entry)) in entries.iter().enumerate() {
            // The entry against the title's own list of what the program reads (`TablePlan`,
            // from the program's metadata, apart from the translator's reading of its loads).
            let group = t.tables.groups.iter().find(|g| g.slot == slot);
            if !group.is_some_and(|g| g.entry(entry).is_some()) {
                let past = group.is_none_or(|g| entry > g.max_dword / 8);
                count::shadow_unnamed(past, (&stage.shader.hash, slot, entry), || {
                    format!(
                        "{} stage {:?} slot {slot} entry {entry}: {}; the title's list names {:?}",
                        stage.shader.hash,
                        t.host.stage,
                        if past { "PAST the table's span" } else { "inside the table's span" },
                        group.map(|g| g.by_descriptor.iter().map(|d| d.0).collect::<Vec<_>>()),
                    )
                });
            }
            let fresh = made.iter().find(|m| m.0 == slot).map(|m| m.1);
            let dword = fresh.unwrap_or_else(|| self.user_value(compute, slot, RootType::Table, 0));
            let read = read_index(dword, entry);
            let word = words[i];
            let seen = if word == read {
                count::Seen::Slot
            } else {
                match host {
                    Some(host) => {
                        let view = host.descriptor_bytes(word);
                        let twin = host.twin_bytes(word) == host.twin_bytes(read);
                        match (view.is_some() && view == host.descriptor_bytes(read), twin) {
                            (true, true) => count::Seen::Bytes,
                            (true, false) => count::Seen::Twin,
                            (false, _) => count::Seen::Differs,
                        }
                    }
                    None => count::Seen::Differs,
                }
            };
            count::shadow(kinds[i], compute, seen, !dword.is_multiple_of(32));
            if seen != count::Seen::Slot && seen != count::Seen::Bytes {
                // Whether the title's record changed between `State::tables`' read and this one,
                // and what each slot holds.
                let (was, now) = (self.lists.shadow.read[i], self.lists.shadow.reread[i]);
                let reads = shadow_reads(was, now);
                count::shadow_reads(seen, reads);
                let reused = self.lists.shadow.reused[usize::from(slot / 64)] & (1u64 << (slot % 64)) != 0;
                let recording = self.recording;
                let hex = |b: Option<Vec<u8>>| {
                    b.map_or_else(|| "none".to_string(), |b| b.iter().map(|x| format!("{x:02x}")).collect::<String>())
                };
                count::shadow_differs(|| {
                    format!(
                        "{} stage {:?} slot {slot} entry {entry}: word {word} ({:?}), the shader reads {read} (dword {dword}{}{}), {seen:?}, {reads:?}; \
                         recording {recording} frame {}; record as tables read it {was:08x?}, read again {now:08x?}; \
                         word's descriptor {} twin {}; read slot's descriptor {} twin {}",
                        stage.shader.hash,
                        t.host.stage,
                        kinds[i],
                        if fresh.is_some() { ", a table made afresh" } else { "" },
                        if reused { ", made before and bound again" } else { "" },
                        crate::frame::current(),
                        hex(host.and_then(|h| h.descriptor_bytes(word))),
                        hex(host.and_then(|h| h.twin_bytes(word))),
                        hex(host.and_then(|h| h.descriptor_bytes(read))),
                        hex(host.and_then(|h| h.twin_bytes(read))),
                    )
                });
            }
        }
    }

    /// A dynamic slot for a list word's view ([`State::word_tables`]): of the ones taken
    /// [`WORD_SLOTS`] at a time, given back with the list's others. None: none free.
    fn word_slot(&mut self, heap: &'static crate::descriptor::Heap, host: &crate::descriptor::host::HostHeap) -> Option<u32> {
        let key = std::ptr::from_ref(heap) as usize;
        let free = &mut self.lists.words.free;
        if free.0 == key && free.1 < free.2 {
            free.1 += 1;
            return Some(free.1 - 1);
        }
        let (first, n) = match host.dynamic(WORD_SLOTS) {
            Some(first) => (first, WORD_SLOTS),
            None => (host.dynamic(1)?, 1),
        };
        self.dynamic.push((key, first, n));
        self.lists.words.free = (key, first + 1, first + n);
        Some(first)
    }

    /// An entry met again in the recording ([`State::word_tables`]): what a walk of a known
    /// table does for it in `State::tables` (`readable`, but for a shader view made readable at
    /// this epoch with this tested depth already).
    fn word_walked(&mut self, list: &HostList, record: [u32; 3], kind: ResourceType) {
        if kind == ResourceType::Cbv {
            return;
        }
        let recording = self.recording;
        if walk_entry_ready() {
            let tested = TESTED_DEPTH.get();
            let found = crate::descriptor::host::with_listed_by_words(recording, record, |entry_idx, mut listed, view| {
                if entry_left(kind, &listed, list.epoch(), tested.0) {
                    if listed.ready.2 {
                        TESTED_DEPTH.set((tested.0, true));
                    }
                    return None;
                }
                TESTED_DEPTH.set((tested.0, false));
                readable(list, kind, view);
                let depth = TESTED_DEPTH.get().1;
                TESTED_DEPTH.set((tested.0, tested.1 || depth));
                (kind == ResourceType::Srv).then(|| {
                    listed.ready = (list.epoch(), tested.0, depth);
                    (entry_idx, listed)
                })
            });
            if let Some(noted) = found {
                if let Some((entry_idx, listed)) = noted {
                    crate::descriptor::host::note_listed_at(recording, entry_idx, listed);
                }
                return;
            }
        } else if crate::descriptor::host::with_listed_view_by_words(recording, record, |view| readable(list, kind, view)).is_some() {
            return;
        }
        if let Some(view) = crate::descriptor::view_at(record[1], record[2]) {
            readable(list, kind, &view);
        }
    }

    /// Makes dynamic slot `index` the view of the table entry whose record is `record` (at
    /// `handle`, title slot `title`), as `State::tables` makes a table's entry, for a list word
    /// ([`State::word_tables`]): whether the slot may be named again in this recording (not an
    /// entry without a view, nor a constant buffer that could not be copied).
    #[allow(clippy::too_many_arguments)]
    fn word_made(
        &mut self,
        list: &HostList,
        heap: &'static crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
        index: u32,
        record: [u32; 3],
        handle: u64,
        slot: u8,
        kind: Option<ResourceType>,
        halved: bool,
        title: Option<u32>,
    ) -> bool {
        let recording = self.recording;
        if record[0] != crate::descriptor::VIEW_TAG {
            host.make_null(index);
            if kind.is_some() {
                once!(slot, "a table entry without a view");
            }
            return false;
        }
        let view = if crate::descriptor::host::list_views() && !halved {
            match host.make_listed(recording, record, index) {
                crate::descriptor::host::MakeListed::Cached(entry_idx, mut listed) => {
                    if crate::toggled!("VICTORY_DYNAMIC_VIEW_FAST") {
                        host.dynamic_word_raw(index, listed.word);
                    } else {
                        crate::descriptor::host::with_listed_view(recording, entry_idx, |v| {
                            host.dynamic_word(index, Some(v));
                        });
                    }
                    let was = (listed.ready, listed.tabled);
                    if let Some(kind) = kind {
                        let tested = TESTED_DEPTH.get();
                        if entry_left(kind, &listed, list.epoch(), tested.0) {
                            if listed.ready.2 {
                                TESTED_DEPTH.set((tested.0, true));
                            }
                        } else {
                            let ran = crate::descriptor::host::with_listed_view(recording, entry_idx, |view| {
                                TESTED_DEPTH.set((tested.0, false));
                                readable(list, kind, view);
                                TESTED_DEPTH.get().1
                            });
                            if let Some(depth) = ran {
                                TESTED_DEPTH.set((tested.0, tested.1 || depth));
                                if kind == ResourceType::Srv {
                                    listed.ready = (list.epoch(), tested.0, depth);
                                }
                            }
                        }
                    }
                    if let Some(title) = title
                        && listed.texture
                        && listed.tabled != Some((title, kind.is_some()))
                    {
                        listed.tabled = Some((title, kind.is_some()));
                        host.texture_slot_tabled(title, kind.is_some());
                        if kind.is_some() {
                            host.mirror_after(list, title, handle);
                        }
                    }
                    if was != (listed.ready, listed.tabled) {
                        crate::descriptor::host::note_listed_at(recording, entry_idx, listed);
                    }
                    return true;
                }
                crate::descriptor::host::MakeListed::NotCached(v) => Some(v),
                crate::descriptor::host::MakeListed::Empty => None,
            }
        } else {
            crate::descriptor::view_at(record[1], record[2])
        };
        match view {
            Some(View::Constant(address, size)) if address == 0 || size == 0 => {
                host.make_at(index, &View::Constant(0, 0));
                true
            }
            Some(View::Constant(address, size)) => {
                // As `State::tables`: in place with renderer port 5, behind a copy at its place,
                // else copied when the list is submitted.
                if crate::port_cbv::in_place_on() {
                    if let Some(ok) = crate::shadow::with_in_place(address, u64::from(size), |buf, base, width, gpu, _| {
                        host.constant_raw_at_known(index, buf, base, width, gpu, size)
                    }) {
                        if ok {
                            crate::port_cbv::in_place(size);
                            return true;
                        }
                        crate::port_cbv::copied(false);
                    } else {
                        match crate::shadow::find(address, u64::from(size)).filter(|s| s.in_place()) {
                            Some(shadow) => {
                                if host.constant_raw_at(index, &shadow.buffer, shadow.gpu(address), size) {
                                    crate::port_cbv::in_place(size);
                                    return true;
                                }
                                crate::port_cbv::copied(false);
                            }
                            None => crate::port_cbv::copied(true),
                        }
                    }
                }
                if let Some(shadow) = list.constants_from_copy(address as usize, size as usize)
                    && host.constant_raw_at(index, &shadow.buffer, shadow.gpu(address), size)
                {
                    crate::port_cbv::from_copy();
                    return true;
                }
                let at = (std::ptr::from_ref(heap) as usize, index);
                let Some((buffer, gpu)) = list.constants(address as *const u8, size as usize, at) else {
                    host.make_null(index);
                    return false;
                };
                host.constant_at(index, &buffer, gpu, size);
                true
            }
            Some(view) => {
                host.dynamic_word(index, Some(&view));
                match halved.then(|| crate::descriptor::host::half_view(&view)).flatten() {
                    Some(shown) => host.make_at(index, &shown),
                    None => host.make_at(index, &view),
                }
                if let Some(kind) = kind {
                    readable(list, kind, &view);
                }
                if let Some(title) = title
                    && crate::descriptor::host::is_texture_view(&view)
                {
                    host.texture_slot_tabled(title, kind.is_some());
                    if kind.is_some() {
                        host.mirror_after(list, title, handle);
                    }
                }
                true
            }
            None => {
                host.make_null(index);
                if kind.is_some() {
                    once!(slot, "a table entry without a view");
                }
                false
            }
        }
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

    /// Binds of each program by hash and by the kind of the title's call they are in
    /// (`crate::copystat::outer_kind`, with `VICTORY_CALL_KINDS=1`: `d` draws, `c` dispatches,
    /// `i` indirect executions, `x` unknown), with the tables made afresh for them, those
    /// tables' slots and the nanoseconds `State::tables` took (`VICTORY_LISTS_SIZES=1`,
    /// `crate::shader_cache::lists_sizes`): a line every [`PROGRAM_FRAMES`] frames with the
    /// counts of those frames.
    type Programs = std::collections::HashMap<(String, u8), [u64; 4]>;
    static PROGRAMS: std::sync::Mutex<Option<(u64, Programs)>> = std::sync::Mutex::new(None);
    const PROGRAM_FRAMES: u64 = 60;

    pub(super) fn program(hash: &str, made: u64, entries: u64, ns: u64) {
        record(hash, kind_letter(), [1, made, entries, ns]);
    }

    /// A bind through list words (`VICTORY_LIST_WORDS=1`, `State::word_tables`): counted with
    /// [`program`]'s, its call kind's letter in capitals, the words in place of the tables made
    /// and no slots, and the nanoseconds the whole of it took (the words' constants set too).
    pub(super) fn program_words(hash: &str, words: u64, ns: u64) {
        record(hash, kind_letter().to_ascii_uppercase(), [1, words, 0, ns]);
    }

    fn kind_letter() -> u8 {
        match crate::copystat::outer_kind() {
            crate::copystat::kind::DRAW => b'd',
            crate::copystat::kind::DISPATCH => b'c',
            crate::copystat::kind::INDIRECT => b'i',
            _ => b'x',
        }
    }

    fn record(hash: &str, kind: u8, add: [u64; 4]) {
        let now = crate::frame::current();
        let mut g = PROGRAMS.lock().unwrap_or_else(|e| e.into_inner());
        let (from, map) = g.get_or_insert_with(|| (now, Programs::new()));
        match map.get_mut(&(hash.to_owned(), kind)) {
            Some(e) => {
                for (e, a) in e.iter_mut().zip(add) {
                    *e += a;
                }
            }
            None => {
                map.insert((hash.to_owned(), kind), add);
            }
        }
        if now < *from + PROGRAM_FRAMES {
            return;
        }
        let frames = now - *from;
        *from = now;
        let mut all: Vec<_> = map.drain().collect();
        drop(g);
        all.sort_unstable_by(|a, b| b.1[0].cmp(&a.1[0]).then(a.0.cmp(&b.0)));
        let list: Vec<String> = all
            .iter()
            .map(|((h, k), [n, m, e, ns])| format!("{h}{}:{n}:{m}:{e}:{ns}", char::from(*k)))
            .collect();
        tracing::info!(
            "binds of programs through the lists' path (VICTORY_LISTS_SIZES; hash and call kind:binds:tables made afresh:their slots:ns in State::tables), {frames} frames, {} programs: {}",
            all.len(),
            list.join(" ")
        );
    }

    pub(super) fn add(what: usize, n: u64) {
        if on() {
            N[what].fetch_add(n, Relaxed);
        }
    }

    /// List words (`VICTORY_LIST_WORDS=1`, `State::word_tables`), with `VICTORY_CALL_KINDS=1`:
    /// binds, words of tables made afresh without them, of those met again in the recording and
    /// made (a dynamic slot each).
    pub(super) const W_BINDS: usize = 0;
    pub(super) const W_FRESH: usize = 1;
    pub(super) const W_FOUND: usize = 2;
    pub(super) const W_MADE: usize = 3;
    static W: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
    static W_FROM: AtomicU64 = AtomicU64::new(0);

    /// See [`W_BINDS`]: a line every [`FRAMES`] frames, counted at the binds.
    pub(super) fn add_words(what: usize, n: u64) {
        if !on() {
            return;
        }
        W[what].fetch_add(n, Relaxed);
        if what != W_BINDS {
            return;
        }
        let now = crate::frame::current();
        let from = W_FROM.load(Relaxed);
        if from == 0 {
            let _ = W_FROM.compare_exchange(0, now.max(1), Relaxed, Relaxed);
            return;
        }
        if now < from + FRAMES || W_FROM.compare_exchange(from, now, Relaxed, Relaxed).is_err() {
            return;
        }
        let frames = (now - from) as f64;
        let v = [0, 1, 2, 3].map(|i| W[i].swap(0, Relaxed) as f64 / frames);
        tracing::info!(
            "list words per frame (VICTORY_LIST_WORDS, VICTORY_CALL_KINDS, all threads, {frames:.0} frames): {:.0} binds, \
             {:.0} words of tables made afresh without them, {:.0} met again in the recording, {:.0} made (a dynamic slot each)",
            v[W_BINDS],
            v[W_FRESH],
            v[W_FOUND],
            v[W_MADE],
        );
    }

    /// `VICTORY_LIST_WORDS_SHADOW=1` (`State::word_shadow`): how a word compares with the slot
    /// the shader reads.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Seen {
        /// The same slot.
        Slot,
        /// Another slot with the same descriptor bytes, and the same raw twin.
        Bytes,
        /// The same descriptor bytes, another raw twin.
        Twin,
        /// Other descriptor bytes.
        Differs,
    }

    /// A word [`Seen::Twin`] or [`Seen::Differs`], by the title's record of its entry
    /// (`super::ShadowReads`): changed between `State::tables`' read and `State::word_values`'
    /// (a race of the two reads, which the shadow alone makes), the same in both (the views made
    /// from it differ: a defect), or not read by both.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Reads {
        Changed,
        Same,
        Unseen,
    }

    /// Words whose entry the title's list does not name (`State::word_shadow`): inside the
    /// table's span, past it; the ones logged (program, slot, entry).
    static S_UNNAMED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    static S_UNNAMED_LOGGED: std::sync::Mutex<Vec<(String, u8, u32)>> = std::sync::Mutex::new(Vec::new());

    /// See [`S_UNNAMED`]: the first 64 entries (program, slot, entry) logged once each.
    pub(super) fn shadow_unnamed(past: bool, which: (&str, u8, u32), what: impl FnOnce() -> String) {
        S_UNNAMED[usize::from(past)].fetch_add(1, Relaxed);
        let Ok(mut logged) = S_UNNAMED_LOGGED.lock() else {
            return;
        };
        if logged.len() < 64 && !logged.iter().any(|w| (w.0.as_str(), w.1, w.2) == which) {
            logged.push((which.0.to_string(), which.1, which.2));
            tracing::warn!("list words' shadow: an entry the title's list does not name: {}", what());
        }
    }

    /// See [`Reads`]: (twin differs, differs) by changed, same, unseen.
    static S_READS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

    /// See [`Reads`].
    pub(super) fn shadow_reads(seen: Seen, reads: Reads) {
        let at = usize::from(seen == Seen::Differs) * 3 + reads as usize;
        S_READS[at].fetch_add(1, Relaxed);
    }

    /// Words by how they were found (5), compute or graphics (2), and seen (4); then words of a
    /// table whose dword is off 32 bytes, binds dropped (no dynamic slot), differences logged.
    static S: [AtomicU64; 40] = [const { AtomicU64::new(0) }; 40];
    static S_OFF: AtomicU64 = AtomicU64::new(0);
    static S_DROPPED: AtomicU64 = AtomicU64::new(0);
    static S_LOGGED: AtomicU64 = AtomicU64::new(0);
    static S_FROM: AtomicU64 = AtomicU64::new(0);
    static S_ALL: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

    /// See [`Seen`]: a line every [`FRAMES`] frames (whatever `VICTORY_CALL_KINDS`), and the
    /// whole run's sums in it.
    pub(super) fn shadow(kind: super::WordKind, compute: bool, seen: Seen, off: bool) {
        let at = (kind as usize * 2 + usize::from(compute)) * 4 + seen as usize;
        S[at].fetch_add(1, Relaxed);
        S_ALL[seen as usize].fetch_add(1, Relaxed);
        if off {
            S_OFF.fetch_add(1, Relaxed);
        }
        let now = crate::frame::current();
        let from = S_FROM.load(Relaxed);
        if from == 0 {
            let _ = S_FROM.compare_exchange(0, now.max(1), Relaxed, Relaxed);
            return;
        }
        if now < from + FRAMES || S_FROM.compare_exchange(from, now, Relaxed, Relaxed).is_err() {
            return;
        }
        let v: Vec<u64> = S.iter().map(|n| n.swap(0, Relaxed)).collect();
        let names = ["unbound", "outside", "in place", "found", "made"];
        let mut parts = Vec::new();
        for (k, name) in names.iter().enumerate() {
            for (d, domain) in ["graphics", "compute"].iter().enumerate() {
                let c = &v[(k * 2 + d) * 4..][..4];
                if c.iter().any(|&n| n > 0) {
                    parts.push(format!("{name} {domain} {}/{}/{}/{}", c[0], c[1], c[2], c[3]));
                }
            }
        }
        let all = [0, 1, 2, 3].map(|i| S_ALL[i].load(Relaxed));
        let r = [0, 1, 2, 3, 4, 5].map(|i| S_READS[i].load(Relaxed));
        tracing::info!(
            "list words' shadow (VICTORY_LIST_WORDS_SHADOW), {} frames (how found, domain: same slot/same bytes/twin differs/differs): {}; \
             off 32 bytes {}, binds dropped {}; whole run: {} same slot, {} same bytes, {} twin differs, {} DIFFER; \
             by the record's two reads (changed/same/unseen): twin differs {}/{}/{}, differs {}/{}/{}; \
             entries the title's list does not name: {} inside the table's span, {} past it",
            now - from,
            parts.join(", "),
            S_OFF.swap(0, Relaxed),
            S_DROPPED.swap(0, Relaxed),
            all[0],
            all[1],
            all[2],
            all[3],
            r[0],
            r[1],
            r[2],
            r[3],
            r[4],
            r[5],
            S_UNNAMED[0].load(Relaxed),
            S_UNNAMED[1].load(Relaxed),
        );
    }

    /// See [`shadow`]: a bind whose words found no dynamic slot.
    pub(super) fn shadow_dropped() {
        S_DROPPED.fetch_add(1, Relaxed);
    }

    /// See [`shadow`]: the first 200 words that are not the slot or the bytes the shader reads.
    pub(super) fn shadow_differs(what: impl FnOnce() -> String) {
        if S_LOGGED.fetch_add(1, Relaxed) < 200 {
            tracing::warn!("list words' shadow: a word differs: {}", what());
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
    use super::{direct_len, in_chunk, list_dword, word};

    #[test]
    fn list_words_through_a_root_view_stay_in_the_words_the_shader_reads() {
        let words = victory_shader::emit::LIST_WORDS;
        assert_eq!(u64::from(words) * 4, crate::host::SCRATCH_CHUNK);
        assert!(in_chunk(0, 1));
        assert!(in_chunk(0, words));
        assert!(in_chunk(words - 64, 64));
        assert!(!in_chunk(words - 63, 64));
        assert!(!in_chunk(u32::MAX, 1));
    }

    /// The root view of list words is set at the start of a chunk of the size the shader
    /// clamps to, even when the list's first chunk is a small one: the words lie there,
    /// from its start. In a process of its own: it makes the host device.
    #[test]
    fn list_words_through_a_root_view_lie_in_a_whole_chunk() {
        const CHILD: &str = "VICTORY_TEST_LISTS_ROOT_CHUNK";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let Some(host) = crate::host::host() else {
            eprintln!("list chunk test skipped: no D3D12 device");
            return;
        };
        let list = host.new_list().expect("a host list");
        // A few bytes first: with shared chunks, a small one.
        let (small, _) = list.scratch(64).expect("scratch");
        let whole = crate::host::SCRATCH_CHUNK;
        for len in [256u64, 64 << 10, whole] {
            let (buffer, at, data) = list.scratch_in_whole_chunk(len).expect("a whole chunk");
            assert!(!data.is_null());
            // SAFETY: a live buffer.
            let (width, base) = unsafe { (buffer.GetDesc().Width, buffer.GetGPUVirtualAddress()) };
            assert_eq!(width, whole, "len {len}");
            assert!(at + len <= whole, "len {len} at {at}");
            assert!(in_chunk((at / 4) as u32, (len / 4) as u32));
            assert!(small < base || small >= base + whole, "not the small first chunk");
        }
        assert!(list.scratch_in_whole_chunk(whole + 1).is_none());
    }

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

/// List words (`VICTORY_LIST_WORDS=1`, [`State::word_values`]) against the slots a shader reads
/// without them (issue #148, after run pbe1-cnt hung the card).
#[cfg(all(test, windows))]
mod word_tests {
    use super::*;
    use victory_shader::{ResourceType, RootType, UsedResource};

    fn entry(kind: ResourceType, offset: u32) -> UsedResource {
        UsedResource {
            kind,
            root: RootType::Table,
            table_offset_dwords: offset,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 0,
            slot: 1,
        }
    }

    fn release(h: This) {
        crate::object::slot::<extern "system" fn(This) -> u32>(h, 0x10)(h);
    }

    /// A slot with no table, or with one outside the bound heaps: the word is the slot a shader
    /// without words reads, from the dword 0 `State::user_value` gives; a table read in place:
    /// the title's slot it reads, its dword plus the entry's bytes, over 32.
    #[test]
    fn a_word_of_a_table_in_place_or_of_none_is_the_slot_read_without_words() {
        let Some(device) = crate::host::host() else {
            return; // no host GPU
        };
        let list = device.new_list().expect("a host list");
        let h = crate::descriptor::test_view_heap(8).expect("a view heap");
        let title = crate::descriptor::heap(h);
        let plan = TablePlan::new(&[entry(ResourceType::Srv, 0), entry(ResourceType::Srv, 16)], &[]);
        let entries = [(1u8, 0u32), (1, 2)];
        let mut state = State::default();
        state.set_heaps(&[h]);
        let mut seen = Vec::new();
        for table in [None, Some(0x1000), title.handle(1)] {
            if let Some(table) = table {
                state.set_table(true, 1, table);
            }
            let mut kinds = [WordKind::Made; 16];
            let words = state.word_values(&list, &plan, &[], &entries, true, &mut kinds).expect("words");
            let dword = state.user_value(true, 1, RootType::Table, 0);
            assert_eq!(words[..2], [read_index(dword, 0), read_index(dword, 2)], "{table:?}");
            seen.push((dword, [words[0], words[1]], [kinds[0], kinds[1]]));
        }
        drop(state);
        release(h);
        assert_eq!(
            seen,
            [
                (0, [0, 2], [WordKind::Unbound; 2]),
                (0, [0, 2], [WordKind::Outside; 2]),
                (32, [1, 3], [WordKind::InPlace; 2]),
            ]
        );
    }

    /// A table `State::tables` makes afresh (a constant buffer in it): each entry's word is a
    /// dynamic slot of its own whose descriptor, and raw twin, are those of the table's slot the
    /// shader reads without words; met again in the recording, the same slots.
    #[test]
    fn a_fresh_tables_words_hold_its_views_and_their_raw_twins() {
        let Some(device) = crate::host::host() else {
            return; // no host GPU
        };
        let list = device.new_list().expect("a host list");
        let h = crate::descriptor::test_view_heap(4).expect("a view heap");
        let title = crate::descriptor::heap(h);
        let (s0, s1) = (title.handle(0).unwrap(), title.handle(1).unwrap());
        // A constant buffer view in the first slot and a raw view of a placed buffer in the
        // second, over memory the host copies.
        let memory = [0u64; 64];
        let address = memory.as_ptr() as u64;
        let key = memory.as_ptr() as usize;
        crate::shadow::register(key, address, 512);
        crate::descriptor::create_cbv(std::ptr::null(), &[address as u32, (address >> 32) as u32, 256, 0], s0);
        let resource = [1, 0, 0, 0, 512, 0, 1, 0x1_0001, 0, 1, 0, 1, 0, 0];
        let mut words = [0u32; 16];
        words[..10].copy_from_slice(&[10, 1, 5768, 0, 0, 0, 64, 0, 0, 0]);
        (words[10], words[11]) = (address as u32, (address >> 32) as u32);
        crate::descriptor::create_placed_srv(std::ptr::null(), &resource, &words, s1);
        let plan = TablePlan::new(&[entry(ResourceType::Cbv, 0), entry(ResourceType::Srv, 8)], &[]);
        let entries = [(1u8, 0u32), (1, 1)];
        let mut state = State::default();
        state.set_heaps(&[h]);
        state.set_table(true, 1, s0);
        let made = state.tables(&list, &plan, &[], true);
        let [(1, dword)] = made[..] else {
            panic!("one fresh table for root parameter 1, not {:?}", &made[..]);
        };
        assert_ne!(dword, u32::MAX, "the table found no dynamic slots");
        let host = title.host().expect("a host view heap");
        let mut found = Vec::new();
        for _ in 0..2 {
            let mut kinds = [WordKind::Unbound; 16];
            let words = state.word_values(&list, &plan, &[], &entries, true, &mut kinds).expect("words");
            let mut each = Vec::new();
            for (i, &(_, k)) in entries.iter().enumerate() {
                let read = read_index(dword, k);
                assert_ne!(words[i], read, "entry {k}: a slot of its own");
                let view = host.descriptor_bytes(words[i]);
                assert!(view.is_some(), "entry {k}: its bytes");
                assert_eq!(view, host.descriptor_bytes(read), "entry {k}: the table's descriptor");
                assert_eq!(host.twin_bytes(words[i]), host.twin_bytes(read), "entry {k}: the table's raw twin");
                each.push((words[i], kinds[i]));
            }
            found.push(each);
        }
        drop(state);
        release(h);
        crate::shadow::unregister(key, address);
        assert_eq!(found[0].iter().map(|f| f.1).collect::<Vec<_>>(), [WordKind::Made; 2]);
        assert_eq!(found[1].iter().map(|f| f.1).collect::<Vec<_>>(), [WordKind::Found; 2]);
        assert_eq!(
            found[0].iter().map(|f| f.0).collect::<Vec<_>>(),
            found[1].iter().map(|f| f.0).collect::<Vec<_>>(),
            "met again: the same slots"
        );
    }

    /// The shadow's two reads of a record (`ShadowReads`): the title rewrites an entry between
    /// `State::tables` and `State::word_values`, and that entry's word holds other bytes than
    /// the table's slot, its reads `Changed`; the entry left alone, the same bytes, its reads
    /// `Same`.
    #[cfg(feature = "diagnostics")]
    #[test]
    fn the_shadow_tells_a_record_rewritten_between_its_two_reads() {
        let Some(device) = crate::host::host() else {
            return; // no host GPU
        };
        let list = device.new_list().expect("a host list");
        let h = crate::descriptor::test_view_heap(4).expect("a view heap");
        let title = crate::descriptor::heap(h);
        let (s0, s1) = (title.handle(0).unwrap(), title.handle(1).unwrap());
        let memory = [0u64; 64];
        let address = memory.as_ptr() as u64;
        let key = memory.as_ptr() as usize;
        crate::shadow::register(key, address, 512);
        let resource = [1, 0, 0, 0, 512, 0, 1, 0x1_0001, 0, 1, 0, 1, 0, 0];
        let placed = |elements: u32, at: u64| {
            let mut words = [0u32; 16];
            words[..10].copy_from_slice(&[10, 1, 5768, 0, 0, 0, elements, 0, 0, 0]);
            (words[10], words[11]) = (address as u32, (address >> 32) as u32);
            crate::descriptor::create_placed_srv(std::ptr::null(), &resource, &words, at);
        };
        // A constant buffer view (the table is made afresh) and a raw view of a placed buffer.
        crate::descriptor::create_cbv(std::ptr::null(), &[address as u32, (address >> 32) as u32, 256, 0], s0);
        placed(64, s1);
        let plan = TablePlan::new(&[entry(ResourceType::Cbv, 0), entry(ResourceType::Srv, 8)], &[]);
        let entries = [(1u8, 0u32), (1, 1)];
        let mut state = State::default();
        state.set_heaps(&[h]);
        state.set_table(true, 1, s0);
        state.lists.shadow_begin(&entries);
        let made = state.tables(&list, &plan, &[], true);
        let [(1, dword)] = made[..] else {
            panic!("one fresh table for root parameter 1, not {:?}", &made[..]);
        };
        assert_ne!(dword, u32::MAX, "the table found no dynamic slots");
        let read = state.lists.shadow.read;
        assert!(read[0].is_some() && read[1].is_some(), "tables' reads noted: {read:?}");
        // The title writes the second entry again, another size.
        placed(16, s1);
        let mut kinds = [WordKind::Unbound; 16];
        let words = state.word_values(&list, &plan, &[], &entries, true, &mut kinds).expect("words");
        let reread = state.lists.shadow.reread;
        let host = title.host().expect("a host view heap");
        let seen: Vec<_> = (0..2)
            .map(|i| {
                let k = entries[i].1;
                let same = host.descriptor_bytes(words[i]) == host.descriptor_bytes(read_index(dword, k));
                (kinds[i], same, shadow_reads(read[i], reread[i]))
            })
            .collect();
        drop(state);
        release(h);
        crate::shadow::unregister(key, address);
        assert_eq!(
            seen,
            [(WordKind::Made, true, count::Reads::Same), (WordKind::Made, false, count::Reads::Changed)]
        );
        assert_eq!(shadow_reads(None, reread[0]), count::Reads::Unseen);
    }
}
