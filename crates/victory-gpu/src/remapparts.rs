//! Diagnostics: what our handling of the title's page-mapping copies is made
//! of, part by part (issue #148).
//!
//! The title's streaming maps pool pages into its windows with the queue's
//! `CopyPageMappingsBatchX` (`crate::queue` `copy_page_mappings`), on a
//! thread of its own that the frame waits for after a shot cut at the boat
//! save's pool: 1.4 to 2.1 ms of a slow frame's chain (timelines tx1-tlb and
//! tx1-tlc). All of that call is our code: the runtime's page mapper
//! (`victory_hle` `xmem::map_alias`), which has the host take views away and
//! show pages, and what the GPU side forgets and opens for each of them
//! (`crate::watch` `title_memory_unmapping` and `title_memory_remapped`,
//! `crate::inplace` `title_memory_view`).
//!
//! Each part is timed where it runs ([`timed`], [`part`]) and its work is
//! counted ([`count`]), on a thread that is inside such a call ([`call`])
//! and only while something reads it: a timeline being recorded
//! (`VICTORY_TIMELINE`), or `VICTORY_REMAP_PARTS=1` (off), which says them
//! per frame with the lines of each second. With neither a call is two
//! loads, and a part or a count one read of its thread's flag; a build
//! without `diagnostics` has nothing of it.
//!
//! The parts do not lie in each other, so their times add up, and what is
//! left of a call is the code between them. They are timed with
//! `crate::clock` (the processor's counter under Wine): the timeline's own
//! clock is a system call there, and a call has some twenty parts a page.
//! In a timeline a part of 5 us or more is a span of its name inside the
//! call's, and when the call ends a note (`"cat":"note"`) for each part
//! gives how often it ran (`a`) and its nanoseconds whole (`b`), one for
//! each count its number (`a`), and `remap: a call` the call's nanoseconds
//! (`b`).

/// A part of the handling of a page-mapping copy.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    /// `crate::host::land_before_remap`: flights whose shaders may write
    /// the pages land first.
    Landing,
    /// The runtime's lock of its pages' books is taken.
    PagesLock,
    /// The pages a range is mapped from are looked up.
    Sources,
    /// `crate::watch::title_memory_remapping`: the reads of title memory in
    /// place that are under way end first.
    Readers,
    /// The runtime's lists of the addresses that show a page.
    Shown,
    /// The host takes a view away.
    Hide,
    /// The host shows a page.
    Show,
    /// The host's calls of a group of pages, side by side
    /// (`VICTORY_MAP_THREADS` more than 1).
    SideBySide,
    /// `crate::watch::title_memory_splitting`: a view of which a part stays.
    Splitting,
    /// Blocks made read-only without Wine are forgotten.
    Direct,
    /// The cache of the reservations' bounds.
    Reservations,
    /// The tickets of the textures read back for the title (`crate::texback`).
    ReadBacks,
    /// The bits of the blocks that are views, and the ranges being changed.
    ViewBits,
    /// The range is kept for the texture pass
    /// (`crate::descriptor::host::remapped`).
    Placed,
    /// The views told for memory used in place are forgotten
    /// (`crate::inplace::views_gone`).
    InPlaceViews,
    /// What stood in place there is let go
    /// (`crate::inplace::title_memory_freeing`).
    InPlace,
    /// The guards: what is noted of the blocks goes, and those made
    /// read-only are opened.
    Guards,
    /// The new view is noted (`crate::inplace::title_memory_view`).
    ViewNoted,
    /// The guards at the page's other views (`crate::watch::views_mapped`).
    OtherViews,
    /// The change of mapping ends (`crate::watch::Remapping` dropped).
    Ending,
}

/// How many [`Part`]s there are.
pub const PARTS: usize = 20;

impl Part {
    /// All of them, in the order of a page's way.
    pub const ALL: [Part; PARTS] = [
        Part::Landing,
        Part::PagesLock,
        Part::Sources,
        Part::Readers,
        Part::Shown,
        Part::Hide,
        Part::Show,
        Part::SideBySide,
        Part::Splitting,
        Part::Direct,
        Part::Reservations,
        Part::ReadBacks,
        Part::ViewBits,
        Part::Placed,
        Part::InPlaceViews,
        Part::InPlace,
        Part::Guards,
        Part::ViewNoted,
        Part::OtherViews,
        Part::Ending,
    ];

    /// Its name: the span's in a timeline, and the line's.
    pub fn name(self) -> &'static str {
        match self {
            Part::Landing => "remap: flights land first",
            Part::PagesLock => "remap: the runtime's lock of its pages",
            Part::Sources => "remap: source pages looked up",
            Part::Readers => "remap: readers in place end first",
            Part::Shown => "remap: the lists of a page's addresses",
            Part::Hide => "remap: the host takes a view away",
            Part::Show => "remap: the host shows a page",
            Part::SideBySide => "remap: the host's calls side by side",
            Part::Splitting => "remap: a cut view's other views opened",
            Part::Direct => "remap: direct protections forgotten",
            Part::Reservations => "remap: the reservations' cache",
            Part::ReadBacks => "remap: the read-back tickets",
            Part::ViewBits => "remap: the views' bits",
            Part::Placed => "remap: placed textures told",
            Part::InPlaceViews => "remap: the views told for in place forgotten",
            Part::InPlace => "remap: what stood in place let go",
            Part::Guards => "remap: the guards",
            Part::ViewNoted => "remap: the new view noted",
            Part::OtherViews => "remap: guards at the page's other views",
            Part::Ending => "remap: the change ends",
        }
    }
}

/// Work of a page-mapping copy that is counted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Count {
    /// Ranges of the call by kind: pool pages in a row, one pool page shown
    /// by each of its pages, unmapped, left as they are.
    RangesPool,
    RangesEach,
    RangesUnmapped,
    RangesLeft,
    /// Pages of the ranges that map or unmap.
    PagesAsked,
    /// Views taken away, and those of them of which a part stayed (mapped
    /// again).
    Views,
    ViewsCut,
    /// Pages shown.
    PagesShown,
    /// Pages left as they were, showing already what was asked for.
    PagesKept,
    /// Entries of the reservations' cache dropped.
    Reservations,
    /// Read-back tickets looked at, and those of them ended; and, while the
    /// tickets are asked by address: the addresses tickets start at, summed
    /// over the pages (what there was to look at), and the pages that lie in
    /// the span of addresses the tickets hold.
    Tickets,
    TicketsEnded,
    TicketStarts,
    TicketSpan,
    /// Ranges kept for the texture pass (inside what its slots span).
    PlacedRanges,
    /// Pages whose lists of in-place views were searched.
    InPlacePages,
    /// How the guards were dealt with: nothing guarded there (the lock
    /// shared), blocks claimed one by one (shared), the lock taken alone;
    /// and the blocks opened or forgotten.
    GuardsNone,
    GuardsClaimed,
    GuardsAlone,
    GuardedBlocks,
}

/// How many [`Count`]s there are.
pub const COUNTS: usize = 20;

impl Count {
    /// All of them.
    pub const ALL: [Count; COUNTS] = [
        Count::RangesPool,
        Count::RangesEach,
        Count::RangesUnmapped,
        Count::RangesLeft,
        Count::PagesAsked,
        Count::Views,
        Count::ViewsCut,
        Count::PagesShown,
        Count::PagesKept,
        Count::Reservations,
        Count::Tickets,
        Count::TicketsEnded,
        Count::TicketStarts,
        Count::TicketSpan,
        Count::PlacedRanges,
        Count::InPlacePages,
        Count::GuardsNone,
        Count::GuardsClaimed,
        Count::GuardsAlone,
        Count::GuardedBlocks,
    ];

    /// Its name: the note's in a timeline, and the line's.
    pub fn name(self) -> &'static str {
        match self {
            Count::RangesPool => "remap count: ranges of pool pages in a row",
            Count::RangesEach => "remap count: ranges of one pool page",
            Count::RangesUnmapped => "remap count: ranges unmapped",
            Count::RangesLeft => "remap count: ranges left as they are",
            Count::PagesAsked => "remap count: pages asked for",
            Count::Views => "remap count: views taken away",
            Count::ViewsCut => "remap count: views cut",
            Count::PagesShown => "remap count: pages shown",
            Count::PagesKept => "remap count: pages left showing it already",
            Count::Reservations => "remap count: reservations dropped from the cache",
            Count::Tickets => "remap count: read-back tickets looked at",
            Count::TicketsEnded => "remap count: read-back tickets ended",
            Count::TicketStarts => "remap count: addresses read-back tickets start at, for each page",
            Count::TicketSpan => "remap count: pages inside the read-back tickets' span of addresses",
            Count::PlacedRanges => "remap count: ranges kept for the texture pass",
            Count::InPlacePages => "remap count: pages' lists of in-place views searched",
            Count::GuardsNone => "remap count: guards with nothing guarded there",
            Count::GuardsClaimed => "remap count: guards by claimed blocks",
            Count::GuardsAlone => "remap count: guards with the lock alone",
            Count::GuardedBlocks => "remap count: guarded blocks opened or forgotten",
        }
    }
}

#[cfg(all(windows, feature = "diagnostics"))]
mod kept {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use super::{COUNTS, Count, PARTS, Part};

    thread_local! {
        /// This thread is inside a call whose parts are timed.
        static INSIDE: Cell<bool> = const { Cell::new(false) };
        /// Of that call so far: each part's nanoseconds and how often it
        /// ran, and each count.
        static NS: [Cell<u64>; PARTS] = const { [const { Cell::new(0) }; PARTS] };
        static TIMES: [Cell<u64>; PARTS] = const { [const { Cell::new(0) }; PARTS] };
        static COUNTED: [Cell<u64>; COUNTS] = const { [const { Cell::new(0) }; COUNTS] };
    }

    /// Of the calls since the line was last written: how many and their
    /// nanoseconds; the parts' nanoseconds, how often they ran; the counts.
    static CALLS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    static PART_NS: [AtomicU64; PARTS] = [const { AtomicU64::new(0) }; PARTS];
    static PART_TIMES: [AtomicU64; PARTS] = [const { AtomicU64::new(0) }; PARTS];
    static COUNTS_SUM: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

    /// `VICTORY_REMAP_PARTS=1`: the line of each second.
    fn line_on() -> bool {
        crate::titlewrite::asked_for!("VICTORY_REMAP_PARTS")
    }

    /// A call being handled, from where it is made until it is dropped.
    #[must_use]
    pub struct Call {
        began: Option<crate::clock::Instant>,
        line: bool,
    }

    /// A page-mapping copy of the title's begins on this thread.
    pub fn call() -> Call {
        begin(line_on())
    }

    /// As [`call`], kept for the line whatever the switch says: for tests.
    pub fn call_kept() -> Call {
        begin(true)
    }

    fn begin(line: bool) -> Call {
        if INSIDE.get() || !(line || crate::timeline::on()) {
            return Call { began: None, line: false };
        }
        INSIDE.set(true);
        Call { began: Some(crate::clock::Instant::now()), line }
    }

    impl Drop for Call {
        fn drop(&mut self) {
            let Some(began) = self.began.take() else {
                return;
            };
            let took = began.elapsed().as_nanos() as u64;
            INSIDE.set(false);
            crate::timeline::noted("remap: a call", 1, took);
            if self.line {
                CALLS[0].fetch_add(1, Relaxed);
                CALLS[1].fetch_add(took, Relaxed);
            }
            for part in Part::ALL {
                let i = part as usize;
                let (ns, times) = (NS.with(|ns| ns[i].take()), TIMES.with(|times| times[i].take()));
                if times == 0 {
                    continue;
                }
                crate::timeline::noted(part.name(), times, ns);
                if self.line {
                    PART_NS[i].fetch_add(ns, Relaxed);
                    PART_TIMES[i].fetch_add(times, Relaxed);
                }
            }
            for count in Count::ALL {
                let i = count as usize;
                let n = COUNTED.with(|counted| counted[i].take());
                if n == 0 {
                    continue;
                }
                crate::timeline::noted(count.name(), n, 0);
                if self.line {
                    COUNTS_SUM[i].fetch_add(n, Relaxed);
                }
            }
        }
    }

    /// A part under way, from where it is made until it is dropped.
    #[must_use]
    pub struct Timed(Option<(Part, crate::clock::Instant)>);

    /// `part` begins here, if this thread is inside a call that is timed.
    #[inline]
    pub fn part(part: Part) -> Timed {
        Timed(INSIDE.get().then(|| (part, crate::clock::Instant::now())))
    }

    impl Drop for Timed {
        #[inline]
        fn drop(&mut self) {
            let Some((part, began)) = self.0.take() else {
                return;
            };
            let took = began.elapsed();
            let i = part as usize;
            NS.with(|ns| ns[i].set(ns[i].get() + took.as_nanos() as u64));
            TIMES.with(|times| times[i].set(times[i].get() + 1));
            crate::timeline::lasted(part.name(), took);
        }
    }

    /// Runs `f` as `part`.
    #[inline]
    pub fn timed<T>(p: Part, f: impl FnOnce() -> T) -> T {
        let _part = part(p);
        f()
    }

    /// `n` more of `count`, if this thread is inside a call that is timed.
    #[inline]
    pub fn count(count: Count, n: u64) {
        if INSIDE.get() {
            COUNTED.with(|counted| counted[count as usize].set(counted[count as usize].get() + n));
        }
    }

    /// What the calls kept for the line made since it was last taken.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Taken {
        /// The calls, and their nanoseconds.
        pub calls: u64,
        pub ns: u64,
        /// Each [`Part`]'s nanoseconds, and how often it ran.
        pub parts: [(u64, u64); PARTS],
        /// Each [`Count`].
        pub counts: [u64; COUNTS],
    }

    impl Taken {
        /// A part's nanoseconds and how often it ran.
        pub fn part(&self, part: Part) -> (u64, u64) {
            self.parts[part as usize]
        }

        /// A count.
        pub fn count(&self, count: Count) -> u64 {
            self.counts[count as usize]
        }
    }

    /// Takes what the line would say; it starts from nothing again.
    pub fn taken() -> Taken {
        Taken {
            calls: CALLS[0].swap(0, Relaxed),
            ns: CALLS[1].swap(0, Relaxed),
            parts: std::array::from_fn(|i| (PART_NS[i].swap(0, Relaxed), PART_TIMES[i].swap(0, Relaxed))),
            counts: std::array::from_fn(|i| COUNTS_SUM[i].swap(0, Relaxed)),
        }
    }

    /// The line's text for `frames` frames: per frame the calls, their
    /// milliseconds, each part that ran with its milliseconds and how often
    /// it ran, what is left, and the counts that are not 0.
    pub fn text(t: &Taken, frames: f64) -> String {
        let frames = frames.max(1.0);
        let ms = |ns: u64| ns as f64 / 1e6 / frames;
        let short = |name: &'static str| name.split_once(": ").map_or(name, |(_, rest)| rest);
        let parts: Vec<String> = Part::ALL
            .iter()
            .filter(|p| t.part(**p).1 != 0)
            .map(|p| format!("{} {:.3} ({:.1})", short(p.name()), ms(t.part(*p).0), t.part(*p).1 as f64 / frames))
            .collect();
        let counts: Vec<String> = Count::ALL
            .iter()
            .filter(|c| t.count(**c) != 0)
            .map(|c| format!("{} {:.1}", short(c.name()), t.count(*c) as f64 / frames))
            .collect();
        let inside: u64 = t.parts.iter().map(|p| p.0).sum();
        format!(
            "the title's page-mapping copies per frame (VICTORY_REMAP_PARTS=1): {:.2} calls, {:.3} ms on its thread; by part, ms \
             (times): {}; between the parts {:.3}; counts: {}",
            t.calls as f64 / frames,
            ms(t.ns),
            parts.join(", "),
            ms(t.ns.saturating_sub(inside)),
            counts.join(", ")
        )
    }

    /// The line, with those of each second: nothing without the switch, or
    /// without a call.
    pub(crate) fn line(frames: f64) {
        if !line_on() {
            return;
        }
        let t = taken();
        if t.calls != 0 {
            tracing::info!("{}", text(&t, frames));
        }
    }
}

#[cfg(not(all(windows, feature = "diagnostics")))]
mod kept {
    use super::{Count, Part};

    /// A call being handled: nothing here.
    #[must_use]
    pub struct Call(());

    /// A part under way: nothing here.
    #[must_use]
    pub struct Timed(());

    /// A page-mapping copy of the title's begins on this thread.
    #[inline(always)]
    pub fn call() -> Call {
        Call(())
    }

    /// `part` begins here.
    #[inline(always)]
    pub fn part(_part: Part) -> Timed {
        Timed(())
    }

    /// Runs `f` as `part`.
    #[inline(always)]
    pub fn timed<T>(_part: Part, f: impl FnOnce() -> T) -> T {
        f()
    }

    /// `n` more of `count`.
    #[inline(always)]
    pub fn count(_count: Count, _n: u64) {}
}

pub use kept::*;

#[cfg(all(test, windows, feature = "diagnostics"))]
mod tests {
    use super::*;

    /// One test at a time takes what the calls made.
    pub(crate) static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn busy(us: u64) {
        let began = crate::clock::Instant::now();
        while began.elapsed().as_micros() < u128::from(us) {
            std::hint::spin_loop();
        }
    }

    /// Outside a call a part and a count keep nothing; inside one each
    /// part's time and how often it ran are kept, and the counts, and the
    /// call's own time holds the parts'.
    #[test]
    fn parts_and_counts_are_kept_inside_a_call_alone() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let _ = taken();
        timed(Part::Hide, || busy(200));
        count(Count::Views, 7);
        {
            let _call = call_kept();
            timed(Part::Hide, || busy(300));
            timed(Part::Hide, || busy(300));
            {
                let _show = part(Part::Show);
                busy(500);
            }
            count(Count::Views, 2);
            count(Count::PagesShown, 1);
            busy(200);
        }
        // After the call: nothing again.
        timed(Part::Show, || busy(200));
        count(Count::PagesShown, 5);
        let t = taken();
        assert_eq!(t.calls, 1);
        assert_eq!(t.part(Part::Hide).1, 2);
        assert_eq!(t.part(Part::Show).1, 1);
        assert!(t.part(Part::Hide).0 >= 600_000, "{t:?}");
        assert!(t.part(Part::Show).0 >= 500_000, "{t:?}");
        assert_eq!((t.count(Count::Views), t.count(Count::PagesShown)), (2, 1));
        let inside: u64 = t.parts.iter().map(|p| p.0).sum();
        assert!(t.ns >= inside + 200_000, "{t:?}");
        assert!(Part::ALL.iter().filter(|p| !matches!(p, Part::Hide | Part::Show)).all(|p| t.part(*p) == (0, 0)));
        assert_eq!(taken().calls, 0, "taken once");
    }

    /// Every part and count has its place and a name of its own.
    #[test]
    fn every_part_and_count_has_its_place_and_its_name() {
        assert!(Part::ALL.iter().enumerate().all(|(i, p)| *p as usize == i));
        assert!(Count::ALL.iter().enumerate().all(|(i, c)| *c as usize == i));
        let names: std::collections::BTreeSet<&str> =
            Part::ALL.iter().map(|p| p.name()).chain(Count::ALL.iter().map(|c| c.name())).collect();
        assert_eq!(names.len(), PARTS + COUNTS);
    }

    /// The line says per frame what was taken, and leaves out what did not
    /// run.
    #[test]
    fn the_line_says_per_frame_what_ran() {
        let mut t = Taken { calls: 4, ns: 8_000_000, parts: [(0, 0); PARTS], counts: [0; COUNTS] };
        t.parts[Part::Hide as usize] = (3_000_000, 40);
        t.parts[Part::ReadBacks as usize] = (1_000_000, 80);
        t.counts[Count::PagesShown as usize] = 20;
        assert_eq!(
            text(&t, 2.0),
            "the title's page-mapping copies per frame (VICTORY_REMAP_PARTS=1): 2.00 calls, 4.000 ms on its thread; by part, ms \
             (times): the host takes a view away 1.500 (20.0), the read-back tickets 0.500 (40.0); between the parts 2.000; \
             counts: pages shown 10.0"
        );
    }

    /// A page-mapping copy through the queue's own method, with a page
    /// mapper that tells the GPU side what the runtime's does: the call, its
    /// ranges and pages, and the parts of the GPU side are kept.
    #[test]
    fn a_page_mapping_copy_keeps_its_parts_and_counts() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        const PAGE: usize = 64 << 10;
        fn mapper(to: u64, from: u64, len: u64) -> bool {
            let _changing = crate::watch::title_memory_remapping();
            crate::watch::title_memory_unmapping(to as usize, len as usize);
            if from != 0 {
                crate::watch::title_memory_remapped(to as usize, len as usize);
            }
            true
        }
        fn many(ranges: &[(u64, u64, u64)]) -> bool {
            ranges.iter().all(|&(to, from, len)| mapper(to, from, len))
        }
        crate::resource::use_page_mapper(mapper);
        crate::resource::use_many_page_mapper(many);
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: memory of our own, which the calls below only keep books of.
        let at = unsafe { VirtualAlloc(std::ptr::null(), 8 * PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as usize;
        assert_ne!(at, 0);
        let ranges = [(0u32, 0u32, 2u32), (2, 0, 1), (3, 0, 1)].map(|(kind, start, count)| crate::queue::PageRange::new(kind, start, count));
        let batch = crate::queue::PageBatch::new(at as u64, &ranges);
        let _ = taken();
        let done = crate::queue::copy_page_mappings_kept(&[batch], (at + 4 * PAGE) as u64, 4);
        assert_eq!(done, crate::object::S_OK);
        let t = taken();
        // SAFETY: ours, from above.
        unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) };
        assert_eq!(t.calls, 1, "{t:?}");
        assert!(t.ns > 0);
        assert_eq!(
            [Count::RangesPool, Count::RangesUnmapped, Count::RangesLeft, Count::PagesAsked].map(|c| t.count(c)),
            [1, 1, 1, 3]
        );
        // Two ranges reach the mapper: both unmapped first, one mapped.
        assert_eq!(t.part(Part::Readers).1, 2);
        assert_eq!(t.part(Part::Ending).1, 2);
        for part in [Part::Direct, Part::Reservations, Part::ReadBacks, Part::Placed, Part::InPlaceViews, Part::InPlace, Part::Guards] {
            assert_eq!(t.part(part).1, 3, "{part:?} {t:?}");
        }
        assert_eq!(t.part(Part::ViewBits).1, 2, "at the unmappings");
        let guards = [Count::GuardsNone, Count::GuardsClaimed, Count::GuardsAlone].map(|c| t.count(c));
        assert_eq!(guards.iter().sum::<u64>(), 3, "{t:?}");
    }

    /// With a timeline recording, a part of some length is a span of its
    /// name, and the call's end leaves the notes of its parts and counts.
    #[test]
    fn a_timeline_gets_the_parts_as_spans_and_notes() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let found = crate::timeline::recorded_in_test(|| {
            let _call = call();
            timed(Part::Hide, || busy(400));
            timed(Part::Hide, || busy(1));
            count(Count::Views, 3);
        });
        let hides: Vec<&(String, &'static str, u64, u64, u64)> =
            found.iter().filter(|e| e.1 == Part::Hide.name()).collect();
        let span = hides.iter().find(|e| e.0 == "Span").expect("the long part is a span");
        assert!(span.2 >= 400, "{span:?}");
        assert_eq!(hides.iter().filter(|e| e.0 == "Span").count(), 1, "the short one is none");
        let note = hides.iter().find(|e| e.0 == "Note").expect("the part's note");
        assert_eq!(note.3, 2, "it ran twice");
        assert!(note.4 >= 400_000, "{note:?}");
        let views = found.iter().find(|e| e.1 == Count::Views.name()).expect("the count's note");
        assert_eq!((views.0.as_str(), views.3), ("Note", 3));
        assert!(found.iter().any(|e| e.0 == "Note" && e.1 == "remap: a call" && e.4 >= 400_000));
    }
}
