//! A host list's D3D12 list, with barrier calls joined
//! (`VICTORY_JOIN_BARRIERS=1`; off by default; A/B-able with
//! `VICTORY_AB=<s>,VICTORY_JOIN_BARRIERS`).
//!
//! The state changes the host asks for (`crate::list::ensure_state`, the
//! aliasing before a texture's first upload) and the title's own barriers
//! wait here instead of going to the list at once; they go, in the order
//! they were asked for, in one call, at the next use of the list for
//! anything else. Every use goes through [`Rec`]'s `Deref`, so nothing is
//! recorded before a barrier asked for earlier. In a replay of capture
//! replay5 joining the calls that had no work between them saved 2.4 ms of
//! 79.5 (2,490 calls joined, 1,619 of them a texture's state change after
//! its upload followed by the next texture's aliasing).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

/// Whether barriers are held now (`VICTORY_JOIN_BARRIERS=1`, or its phase
/// of `VICTORY_AB`).
/// Diagnostics: whether the barriers are told for `VICTORY_OP_LOG`.
#[cfg(feature = "diagnostics")]
fn told_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_OP_LOG").is_some_and(|v| !v.is_empty()))
}

pub(crate) fn on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_JOIN_BARRIERS") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_JOIN_BARRIERS").is_some_and(|v| v == "1"))
}

/// Barriers held. Their resources are borrowed: the list's states hold the
/// textures (`HostList::transition`), and the title's barriers name what
/// the title keeps alive until the list has run.
struct Held(Vec<D3D12_RESOURCE_BARRIER>);

// SAFETY: borrowed interface pointers of free-threaded objects.
unsafe impl Send for Held {}

/// Since the last frame-rate line: barrier calls asked for while held, and
/// calls made of them.
pub(crate) static STATS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

pub(crate) struct Rec {
    list: ID3D12GraphicsCommandList,
    /// Cached `ID3D12GraphicsCommandList7` for enhanced barriers so hot-path
    /// clamps do not `QueryInterface` thousands of times per frame.
    list7: Option<ID3D12GraphicsCommandList7>,
    any: AtomicBool,
    held: Mutex<Held>,
    /// Since the list was opened: a barrier was recorded into it (or asked
    /// for), or something else that orders or counts with no work of its
    /// own ([`Rec::must_run`]): the list goes to the card even when it holds
    /// no work (`host::skip_empty_lists`).
    ordered: AtomicBool,
    /// Diagnostics (`VICTORY_OP_LOG`): since [`Rec::take_since`] last
    /// asked, the barrier calls that went to the list, the barriers in them,
    /// and the uses of the newer list (its barriers).
    #[cfg(feature = "diagnostics")]
    since: [std::sync::atomic::AtomicU32; 3],
    /// Diagnostics (`VICTORY_OP_LOG`): the barriers of those calls, told.
    #[cfg(feature = "diagnostics")]
    told: Mutex<Vec<String>>,
}

impl Rec {
    pub(crate) fn new(list: ID3D12GraphicsCommandList) -> Self {
        let list7 = windows::core::Interface::cast::<ID3D12GraphicsCommandList7>(&list).ok();
        Self {
            list,
            list7,
            any: AtomicBool::new(false),
            held: Mutex::new(Held(Vec::new())),
            ordered: AtomicBool::new(false),
            #[cfg(feature = "diagnostics")]
            since: [const { std::sync::atomic::AtomicU32::new(0) }; 3],
            #[cfg(feature = "diagnostics")]
            told: Mutex::new(Vec::new()),
        }
    }

    /// The cached `ID3D12GraphicsCommandList7`, with held barriers flushed first.
    pub(crate) fn list7(&self) -> Option<&ID3D12GraphicsCommandList7> {
        // (Its uses are the newer kind of barrier and the depth bounds: the
        // list runs.)
        self.must_run();
        if self.any.load(Relaxed) {
            self.flush();
        }
        #[cfg(feature = "diagnostics")]
        self.since[2].fetch_add(1, Relaxed);
        self.list7.as_ref()
    }

    /// Records `barriers` now, or holds them for the next use of the list.
    ///
    /// # Safety
    /// As `ResourceBarrier`'s: an open list, live resources.
    pub(crate) unsafe fn barriers(&self, barriers: &[D3D12_RESOURCE_BARRIER]) {
        if barriers.is_empty() {
            return;
        }
        self.must_run();
        if !on() {
            // (What was held while it was on goes first.)
            if self.any.load(Relaxed) {
                self.flush();
            }
            // SAFETY: the caller's.
            unsafe { self.list.ResourceBarrier(barriers) };
            #[cfg(feature = "diagnostics")]
            self.counted(barriers);
            return;
        }
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        // A resource whose state changes again: what is held goes first, so
        // that no call holds two changes of one resource.
        if barriers.iter().filter_map(named).any(|r| held.0.iter().filter_map(named).any(|h| h == r)) {
            // SAFETY: as in `flush`.
            unsafe { self.list.ResourceBarrier(&held.0) };
            #[cfg(feature = "diagnostics")]
            self.counted(&held.0);
            held.0.clear();
            STATS[1].fetch_add(1, Relaxed);
        }
        // SAFETY: a plain copy of the descriptions; nothing is released
        // through them (their pointers are borrowed, `ManuallyDrop`).
        held.0.extend(barriers.iter().map(|b| unsafe { std::ptr::read(b) }));
        STATS[0].fetch_add(1, Relaxed);
        self.any.store(true, Relaxed);
    }

    /// Something that orders or counts was recorded: the list goes to the
    /// card even when it holds no work.
    pub(crate) fn must_run(&self) {
        if !self.ordered.load(Relaxed) {
            self.ordered.store(true, Relaxed);
        }
    }

    /// See [`Rec::must_run`].
    pub(crate) fn ordered(&self) -> bool {
        self.ordered.load(Relaxed)
    }

    /// Diagnostics: a barrier call of `n` barriers went to the list.
    #[cfg(feature = "diagnostics")]
    fn counted(&self, barriers: &[D3D12_RESOURCE_BARRIER]) {
        self.since[0].fetch_add(1, Relaxed);
        self.since[1].fetch_add(barriers.len() as u32, Relaxed);
        census::add(barriers);
        if !told_on() {
            return;
        }
        let mut told = self.told.lock().unwrap_or_else(|e| e.into_inner());
        if told.len() >= 16 {
            return;
        }
        for b in barriers {
            // SAFETY: the union's member that the type names; the resource
            // pointers are borrowed and live (the caller's).
            let text = unsafe {
                let desc = |r: &Option<ID3D12Resource>| {
                    r.as_ref().map_or_else(
                        || "none".to_owned(),
                        |r| {
                            let d = r.GetDesc();
                            format!("{:p} {}x{} f{}", windows::core::Interface::as_raw(r), d.Width, d.Height, d.Format.0)
                        },
                    )
                };
                match b.Type {
                    D3D12_RESOURCE_BARRIER_TYPE_TRANSITION => {
                        let t = &b.Anonymous.Transition;
                        format!(
                            "transition {} sub {:#x} {:#x} -> {:#x} flags {:#x}",
                            desc(&t.pResource),
                            t.Subresource,
                            t.StateBefore.0,
                            t.StateAfter.0,
                            b.Flags.0
                        )
                    }
                    D3D12_RESOURCE_BARRIER_TYPE_UAV => format!("uav {}", desc(&b.Anonymous.UAV.pResource)),
                    _ => format!("aliasing {}", desc(&b.Anonymous.Aliasing.pResourceAfter)),
                }
            };
            told.push(text);
        }
    }

    /// Diagnostics: the barriers told since the last ask ([`Rec::counted`]).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn take_told(&self) -> Vec<String> {
        std::mem::take(&mut *self.told.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Diagnostics: [`Rec::since`]'s counts, and from now on again.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn take_since(&self) -> [u32; 3] {
        [0, 1, 2].map(|i| self.since[i].swap(0, Relaxed))
    }

    /// The list was reset: nothing is recorded in it.
    pub(crate) fn opened(&self) {
        self.ordered.store(false, Relaxed);
    }

    /// What is held goes to the list, in one call.
    fn flush(&self) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        self.any.store(false, Relaxed);
        if held.0.is_empty() {
            return;
        }
        // SAFETY: the barriers were asked for on this open list, in order;
        // their resources are alive (`Held`).
        unsafe { self.list.ResourceBarrier(&held.0) };
        #[cfg(feature = "diagnostics")]
        self.counted(&held.0);
        held.0.clear();
        STATS[1].fetch_add(1, Relaxed);
    }
}

/// The resource a state change or aliasing names (its interface pointer).
fn named(b: &D3D12_RESOURCE_BARRIER) -> Option<usize> {
    // SAFETY: the union's member is the one `Type` says; a pointer read.
    unsafe {
        let p: Option<&ID3D12Resource> = match b.Type {
            D3D12_RESOURCE_BARRIER_TYPE_TRANSITION => b.Anonymous.Transition.pResource.as_ref(),
            D3D12_RESOURCE_BARRIER_TYPE_ALIASING => b.Anonymous.Aliasing.pResourceAfter.as_ref(),
            _ => None,
        };
        p.map(|r| windows::core::Interface::as_raw(r) as usize)
    }
}

impl std::ops::Deref for Rec {
    type Target = ID3D12GraphicsCommandList;

    /// The list, with what is held recorded first.
    fn deref(&self) -> &ID3D12GraphicsCommandList {
        if self.any.load(Relaxed) {
            self.flush();
        }
        &self.list
    }
}

/// For the frame-rate line.
pub(crate) fn line(frames: f64) {
    let [asked, made] = [0, 1].map(|i| STATS[i].swap(0, Relaxed) as f64 / frames);
    if asked > 0.0 {
        tracing::info!(
            "barrier calls per frame (VICTORY_JOIN_BARRIERS): {asked:.0} asked for, {made:.0} made of them"
        );
    }
}

/// Diagnostics, `VICTORY_BARRIER_CENSUS=1`: the barriers that went to the
/// lists through [`Rec`], counted by resource and state change, the most
/// frequent told a frame with the ray tracing lines (issue #148: one depth
/// texture moved to the shaders' read state and back at every draw of one
/// pipeline, 374 barriers a frame).
#[cfg(feature = "diagnostics")]
pub(crate) mod census {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use windows::Win32::Graphics::Direct3D12::*;

    type Key = (usize, i32, i32, u32);
    static SUMS: Mutex<Option<(HashMap<Key, (u64, String)>, u64, u64)>> = Mutex::new(None);

    pub(crate) fn on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var("VICTORY_BARRIER_CENSUS").is_ok_and(|v| v == "1"))
    }

    pub(super) fn add(barriers: &[D3D12_RESOURCE_BARRIER]) {
        if !on() {
            return;
        }
        let mut guard = SUMS.lock().unwrap_or_else(|e| e.into_inner());
        let (sums, calls, all) = guard.get_or_insert_with(|| (HashMap::new(), 0, 0));
        *calls += 1;
        for b in barriers {
            *all += 1;
            // SAFETY: the union's member the type names; borrowed live
            // resources (the caller's).
            let (resource, before, after, sub) = unsafe {
                match b.Type {
                    D3D12_RESOURCE_BARRIER_TYPE_TRANSITION => {
                        let t = &b.Anonymous.Transition;
                        (t.pResource.as_ref(), t.StateBefore.0, t.StateAfter.0, t.Subresource)
                    }
                    D3D12_RESOURCE_BARRIER_TYPE_UAV => (b.Anonymous.UAV.pResource.as_ref(), -1, -1, 0),
                    _ => (b.Anonymous.Aliasing.pResourceAfter.as_ref(), -2, -2, 0),
                }
            };
            let raw = resource.map_or(0, |r| windows::core::Interface::as_raw(r) as usize);
            let e = sums.entry((raw, before, after, sub)).or_insert_with(|| {
                let what = resource.map_or_else(
                    || "all".to_owned(),
                    |r| {
                        // SAFETY: a live resource.
                        let d = unsafe { r.GetDesc() };
                        format!("{raw:#x} {}x{} f{} flags {:#x}", d.Width, d.Height, d.Format.0, d.Flags.0)
                    },
                );
                let kind = match before {
                    -1 => "uav".to_owned(),
                    -2 => "aliasing".to_owned(),
                    _ => format!("{before:#x} -> {after:#x}{}", if sub == u32::MAX { String::new() } else { format!(" sub {sub}") }),
                };
                (0, format!("{what} {kind}"))
            });
            e.0 += 1;
        }
    }

    /// The census over `frames` frames, then from zero again.
    pub(crate) fn line(frames: f64) {
        if !on() || frames <= 0.0 {
            return;
        }
        let Some((sums, calls, all)) = SUMS.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return;
        };
        let after = crate::draw::UNCLAMPED_AFTER
            .each_ref()
            .map(|a| a.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames);
        tracing::info!(
            "waits in place of a batch's pass (VICTORY_UNCLAMPED), per frame: {:.1} after a \
             dispatch on their list, {:.1} after a draw that may store and no dispatch, {:.1} \
             after neither",
            after[0],
            after[1],
            after[2]
        );
        let since = crate::draw::STATE_SINCE
            .each_ref()
            .map(|row| row.each_ref().map(|a| a.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames));
        for (what, row) in ["mesh pipelines", "other pipelines"].iter().zip(since) {
            tracing::info!(
                "draws of {what} per frame: {:.1}; of them after, since the draw before on their \
                 thread, render targets set {:.1}, heaps {:.1}, a root signature {:.1}, a pipeline \
                 {:.1}, viewports {:.1}, scissors {:.1}, other fixed-function state {:.1}; \
                 since the draw before on their list, barrier calls {:.1}, uses of the newer list \
                 {:.1} (VICTORY_BARRIER_CENSUS=1)",
                row[0],
                row[1],
                row[2],
                row[3],
                row[4],
                row[5],
                row[6],
                row[7],
                row[8],
                row[9]
            );
        }
        let mut v: Vec<_> = sums.into_values().collect();
        v.sort_by_key(|a| std::cmp::Reverse(a.0));
        let top: Vec<String> = v.iter().take(24).map(|(n, what)| format!("{what} {:.1}", *n as f64 / frames)).collect();
        tracing::info!(
            "barriers through the lists (VICTORY_BARRIER_CENSUS=1), per frame: {:.1} calls of {:.1} barriers; the most frequent, a frame: {}",
            calls as f64 / frames,
            all as f64 / frames,
            top.join("; ")
        );
    }
}
