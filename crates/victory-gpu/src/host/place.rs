//! The title's buffer copies, done on the card at their place in the list
//! (`VICTORY_COPIES_IN_PLACE`, on by default; `0`: all at submission, on the
//! CPU, as before).
//!
//! A buffer copy was done in title memory when its list was submitted, before
//! any draw of the submission ran, and the host copies refreshed after it.
//! That is another order than the list's: draws ahead of the copy read what
//! it put; of two copies to the same bytes with a draw behind each, both
//! draws read the second; a source that a dispatch of the same submission
//! writes first was read as it was before it; and a destination the
//! submissions in the air still read changed under them (where its host copy
//! has one side only, `crate::shadow::card_all`).
//!
//! Now the list copies, in the destination's host copy: out of the source's
//! host copy where shaders write that one, else out of upload memory of the
//! list that takes the source's bytes when the list is submitted (a source
//! shaders never wrote is the title's CPU's, or a copy's put there earlier in
//! the submission). What is written there is a shader's write from then on:
//! the bytes are declared, and what the card made of them is put into title
//! memory before the title is told of the submission.
//!
//! Title memory takes the copy at submission as well, as it did: fills of
//! upload memory, textures and host copies that lie over the same bytes read
//! it there. The reference of the destination's host copy takes the same
//! bytes ([`Shadow::placed_copy`]), so what the landing finds is what the card
//! made of them afterwards (a counter copied to zero and counted up; a source
//! that a shader wrote in between), and nothing is sent up over it. Where
//! flights in the air may write the source or the destination this is left to
//! the landing: what they wrote is not in title memory yet, and what they
//! will put there must not stand over this copy's bytes. If a step of the
//! submission reads the destination on the CPU, it waits for them instead
//! ([`Placed::waits`]).
//!
//! Copies to memory that has no host copy yet are done as before: nothing on
//! the card has read or written it. So are those of more than 8 MiB out of
//! memory shaders do not write (streaming).

use super::*;
use crate::shadow::Shadow;

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_COPIES_IN_PLACE").is_none_or(|v| v != "0"))
}

/// The most bytes copied out of memory shaders do not write.
const MOST: usize = 8 << 20;

/// Whether a fill of upload memory behind a copy at its place out of upload
/// memory, in the same list, that holds all of the fill's bytes reads them at
/// the copy's source ([`HostList::forward_fill`], as `VICTORY_PORT_RT=1` does
/// already): `VICTORY_FILL_PLACED_SOURCE`, on; `0`: only with the port, as
/// before. A/B-able as `VICTORY_AB=<s>,VICTORY_FILL_PLACED_SOURCE` in
/// diagnostics builds.
///
/// Flights in the air declare the copy's destination written (the same copy
/// of earlier frames), so [`Placed::prepare`] leaves title memory there
/// alone, the card's path refuses the submission ([`card_steps`],
/// `BEHIND_PLACED`), and the fill waited for the flights: 1.2-1.4 ms a frame
/// in town (runs 350, 352, "a fill of upload memory"); 8.1 of 9.6 s of flight
/// waits in MJ26gaming/victory-rdna4-linux-rt-MJ26 ea241db3 (Linux, RDNA4).
/// The copy's list takes its source's bytes at submission; the fill takes the
/// same bytes there, as nothing between them writes either.
pub(crate) fn fill_placed_source() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_FILL_PLACED_SOURCE") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FILL_PLACED_SOURCE").is_none_or(|v| v != "0"))
}

/// Whether a table's constant buffer behind a copy at its place, in the same
/// list, that holds all of its bytes and copies a host copy shaders write is
/// read by the card out of the destination's host copy, where the copy has
/// just put the bytes ([`HostList::constants_from_copy`]):
/// `VICTORY_CONSTANTS_FROM_COPY`. On with `VICTORY_PLACED_ORDER=1` (or
/// `VICTORY_PORT_RT=1`), which it was measured with and which needs it to act
/// (below), and with renderer port 5 (the shaders read constants as raw
/// bytes, `crate::port_cbv`); `=1`: without the order too; `=0`: filled on
/// the CPU at submission, as before.
///
/// The fill reads title memory at the copy's destination when the list is
/// submitted. Flights in the air declare those bytes written (the same copy
/// of earlier frames), and the copy's source is what shaders wrote, which is
/// on the card alone until its flight lands: so the submission stood until
/// every flight had landed, the copy was then done in title memory too
/// ([`Placed::prepare`]) and the fill read it there. The card could not bring
/// the bytes in front of the lists either: the copy is in the fill's own list
/// (`card_steps`, `BEHIND_PLACED`; with the order "left to wait").
///
/// The card has the bytes where the draw reads them, in the list's order:
/// the copy wrote them into the destination's host copy just ahead, and no
/// step of the list since writes them (`crate::port_rt::behind`). They are
/// what the CPU's copy and fill gave after the wait where nothing else of
/// the submission writes the source between the flights and the copy, and
/// what the console reads there otherwise.
///
/// Why the order needs it. A frame of the boat save is one submission of 18
/// lists; a list in its middle copies two to six stretches at their place
/// (0x30 to 0x1002 bytes, out of title memory in place), and constant
/// buffers of the same list and of lists ahead of and behind it read two of
/// the destinations (runs cmp-i131-d2/d3, `VICTORY_BEHIND_LOG`). Without the
/// order every such submission is refused and waits for all flights: at a 4K
/// output the submitting thread's largest wait in every scene, 6.7 to 19 ms
/// a frame in 0.3 to 0.9 waits ("a fill of upload memory", runs
/// cmp-k1/k3/k4-nokeep, issue #131). With the order the readers ahead of the
/// copy are let through and the submission is cut behind the copy's list for
/// those in later lists, but a reader in the copy's own list left it to wait
/// all the same (0.60 of 0.63 submissions a frame at the boat, runs 544 and
/// 545, issue #81). With this those readers are no step any more: 0.00 left
/// to wait, 0.92 cut a frame, no wait for a fill left (run cmp-i131-d3).
pub(crate) fn constants_from_copy() -> bool {
    if !crate::port_cbv::on() {
        return false;
    }
    static ASKED: OnceLock<Option<bool>> = OnceLock::new();
    match *ASKED.get_or_init(|| std::env::var_os("VICTORY_CONSTANTS_FROM_COPY").map(|v| v != "0")) {
        Some(on) => on,
        None => card_steps::placed_order(),
    }
}

/// The steps a fill looks back at for [`fill_placed_source`] without the
/// port (MJ26's bound): a list's fills come by the thousand.
pub(super) const LOOK_BACK: usize = 512;

/// Since the last frame-rate line: copies at their place, their bytes, those
/// out of a host copy, and texture copies out of one.
pub(super) static STATS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// What the CPU does at submission for a copy at its place in a list.
pub(super) struct Placed {
    pub(super) dst: usize,
    pub(super) src: usize,
    pub(super) len: usize,
    /// The destination's host copy.
    pub(super) shadow: std::sync::Arc<Shadow>,
    /// Upload memory the list copies from, to be given the source's bytes.
    from: Option<usize>,
}

impl Placed {
    /// Whether the card copies the bytes the CPU takes out of the source at
    /// submission (out of the list's upload memory), not a host copy that
    /// shaders write.
    pub(super) fn copies_upload(&self) -> bool {
        self.from.is_some()
    }

    /// Whether flights that write `written` are waited for.
    pub(super) fn waits(&self, written: &[(usize, usize)]) -> Waits {
        let source = touches(written, self.src, self.src + self.len);
        if source && self.from.is_some() {
            return Waits::Yes;
        }
        match source || touches(written, self.dst, self.dst + self.len) {
            true => Waits::ForReaders,
            false => Waits::No,
        }
    }

    /// At submission, in the order of the steps: the list's upload memory
    /// takes the source's bytes and, if `free` (no flight in the air may write
    /// source or destination), title memory at the destination does. Gives
    /// the bytes if it took them.
    pub(super) fn prepare(&self, free: bool) -> Option<Vec<u8>> {
        if !free && self.from.is_none() {
            return None;
        }
        let mut bytes = vec![0u8; self.len];
        // (What is not there reads as zeros, as any copy's source.)
        copy_mapped(bytes.as_mut_ptr(), self.src as *const u8, self.len, false);
        if let Some(to) = self.from {
            // SAFETY: the list's own upload memory of that many bytes.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), to as *mut u8, self.len) };
        }
        if !free {
            return None;
        }
        card_steps::copied_late(self.dst, self.len);
        copy_mapped(self.dst as *mut u8, bytes.as_ptr(), self.len, true);
        crate::watch::wrote(self.dst, self.len);
        // Title memory that is not all there was left alone.
        let mut there = vec![0u8; self.len];
        (read_into(self.dst as *const u8, &mut there) && there == bytes).then_some(bytes)
    }
}

/// Whether a copy waits for flights before its submission is prepared: not;
/// yes, as it takes a source on the CPU that they may write; or only if
/// another step of the submission reads its destination on the CPU.
pub(super) enum Waits {
    No,
    ForReaders,
    Yes,
}

/// Whether a step of `runs` reads on the CPU what one of their copies at its
/// place, ahead of it, waits for its readers ([`Waits::ForReaders`]) with. (A
/// reader ahead of the copy wants what was there before it, and the steps are
/// done in this order: `VICTORY_PLACED_READERS=0` counts those as well, as
/// before.)
pub(super) fn read_by(runs: &[&HostList], written: &[(usize, usize)]) -> bool {
    static ALL: OnceLock<bool> = OnceLock::new();
    let all = *ALL.get_or_init(|| std::env::var_os("VICTORY_PLACED_READERS").is_some_and(|v| v == "0"));
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let waits = |p: &Placed| matches!(p.waits(written), Waits::ForReaders);
    if all {
        for list in runs {
            let steps = &list.deferred().copies;
            let placed = steps.iter().filter_map(|s| if let Step::Placed(p) = s { Some(p) } else { None });
            let placed: Vec<_> = placed.filter(|p| waits(p)).map(|p| (p.dst, p.dst + p.len)).collect();
            join_ranges(&mut ranges, placed);
        }
    }
    runs.iter().any(|list| {
        list.deferred().copies.iter().any(|step| {
            // What reads, by kind ([`READERS`]).
            let (read, kind) = match step {
                Step::Placed(p) => {
                    let read = p.from.is_some() && touches(&ranges, p.src, p.src + p.len);
                    if !all && waits(p) {
                        join_ranges(&mut ranges, [(p.dst, p.dst + p.len)]);
                    }
                    (read, 0)
                }
                _ if ranges.is_empty() => (false, 0),
                &Step::Copy(_, src, len) => (touches(&ranges, src, src + len), 1),
                &Step::Fill(_, src, len, _) => (touches(&ranges, src, src + len), 2),
                Step::Texture(staging) => {
                    let (at, len) = staging.memory();
                    (touches(&ranges, at, at + len), 3)
                }
                Step::Host(_, (from, to)) => (touches(&ranges, *from, *to), 4),
                _ => (false, 0),
            };
            #[cfg(feature = "diagnostics")]
            if read {
                READERS[kind].fetch_add(1, Ordering::Relaxed);
            }
            let _ = kind;
            read
        })
    })
}

/// Diagnostics: the steps found reading what a copy at its place writes
/// ([`read_by`]) since the last frame line: another such copy, a buffer copy,
/// a fill, a texture, a step of ours.
#[cfg(feature = "diagnostics")]
pub(super) static READERS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// Which waits are narrowed (`VICTORY_NARROW_BARRIERS`, read here; on by
/// default since 2026-12-13; `=0`: all as before; A/B-able as `VICTORY_AB=<s>,VICTORY_NARROW_BARRIERS`
/// in diagnostics builds, between the parts asked for and none). After
/// trustno1-coder/VIctory-NVIDIA #799 and 5cd5faff (issue #58).
///
/// - `place` ([`HostList::place_copy`], [`HostList::place_source`]): the
///   waits around a copy at its place were for every earlier piece of work
///   and before every later one, three times for a copy out of the
///   destination's own buffer. Now: everything earlier before the copy,
///   the copy before everything later (and the first copy before the second
///   one, through the buffer between); earlier work is no longer waited for
///   twice, and no work after the copy waits for more than it.
/// - `groups` (`crate::list::barrier_groups`): a call of the title's barriers
///   of the newer kind was one wait for every earlier shader write. Now: none
///   where each of its barriers is from reads to reads, or from nothing
///   (`SYNC_NONE` before); else one wait for the work the title names before
///   them, and compute passes besides (our clamps), before all work after.
/// - `buffers` (`crate::list::barrier`): a state change of a title buffer
///   between reading states, or the first half of a split one, is no longer a
///   wait for every earlier shader write.
///
/// `1` (or unset): all three; `place,groups` and so on: those alone. The
/// title's pipeline syncs are not touched: the flags it passes (0xc280,
/// 0xc380, 0xc3c0 in town, run 375) flush the card's caches, which #799's
/// list of flags takes for none.
const NARROW_PLACE: u8 = 1;
const NARROW_GROUPS: u8 = 2;
const NARROW_BUFFERS: u8 = 4;
const NARROW_ALL: u8 = NARROW_PLACE | NARROW_GROUPS | NARROW_BUFFERS;

/// The parts `VICTORY_NARROW_BARRIERS` asks for ([`narrow`]).
fn narrow_asked(raw: Option<&str>) -> u8 {
    // On by default since 2026-12-13 (off since 2026-12-04, issue #58): it
    // acts (743 group calls narrowed a frame) and costs nothing measurable
    // here, where the card paces; it may pay where the card waits less.
    let Some(raw) = raw.map(str::trim).filter(|r| !r.is_empty()) else {
        return NARROW_ALL;
    };
    match raw.to_ascii_lowercase().as_str() {
        "0" | "off" | "false" | "none" => return 0,
        "1" | "on" | "true" | "all" => return NARROW_ALL,
        _ => {}
    }
    raw.split([',', '+']).fold(0, |mask, part| {
        mask | match part.trim().to_ascii_lowercase().as_str() {
            "place" => NARROW_PLACE,
            "groups" => NARROW_GROUPS,
            "buffers" | "legacy" => NARROW_BUFFERS,
            _ => 0,
        }
    })
}

/// The parts of [`NARROW_ALL`] narrowed now.
fn narrow() -> u8 {
    static ASKED: OnceLock<u8> = OnceLock::new();
    let asked = *ASKED.get_or_init(|| narrow_asked(std::env::var("VICTORY_NARROW_BARRIERS").ok().as_deref()));
    #[cfg(feature = "diagnostics")]
    {
        static BIT: OnceLock<Option<u32>> = OnceLock::new();
        if let Some(bit) = *BIT.get_or_init(|| crate::ab::bit("VICTORY_NARROW_BARRIERS")) {
            return match crate::ab::on(bit) {
                true if asked == 0 => NARROW_ALL,
                true => asked,
                false => 0,
            };
        }
    }
    asked
}

/// Whether the waits around copies at their place are narrowed ([`narrow`]).
fn narrow_place() -> bool {
    narrow() & NARROW_PLACE != 0
}

/// Whether calls of the title's barrier groups are narrowed ([`narrow`]).
pub(crate) fn narrow_groups() -> bool {
    narrow() & NARROW_GROUPS != 0
}

/// Whether the title's state changes of buffers between reads are left out
/// ([`narrow`]).
pub(crate) fn narrow_buffers() -> bool {
    narrow() & NARROW_BUFFERS != 0
}

/// Since the last frame-rate line: narrowed waits around copies at their
/// place; calls of barrier groups left out, narrowed, and waiting for every
/// shader write as before (what they named was not read); title buffer
/// barriers left out.
pub(crate) static NARROW_STATS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// For the frame-rate line.
pub(super) fn log_narrow(frames: f64) {
    let mask = narrow();
    if mask == 0 {
        return;
    }
    let s: Vec<f64> = NARROW_STATS.iter().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames).collect();
    tracing::info!(
        "narrow barriers per frame (VICTORY_NARROW_BARRIERS, parts {mask:#x}): {:.1} waits around copies at their place; \
         the title's barrier groups {:.1} left out, {:.1} narrowed, {:.1} whole; {:.1} of its buffer barriers left out",
        s[0],
        s[1],
        s[2],
        s[3],
        s[4],
    );
}

/// Whether the device takes barriers of the newer kind.
pub(crate) fn enhanced(host: &Host) -> bool {
    static ENHANCED: OnceLock<bool> = OnceLock::new();
    *ENHANCED.get_or_init(|| {
        let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
        // SAFETY: a feature structure of its size.
        let known = unsafe {
            host.device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS12,
                (&raw mut o).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>() as u32,
            )
        };
        known.is_ok() && o.EnhancedBarriersSupported.as_bool()
    })
}

/// The work `before` names is done, and what it wrote seen, before the work
/// `after` names begins, whatever the resource: one global barrier of the
/// newer kind. `false`, with nothing recorded, where the device or the list
/// takes none.
///
/// A global barrier, not one on the buffers the copy names, as #799 has
/// it: vkd3d-proton and RADV wait for stages, not resources, so it costs
/// the same there, and it also covers title memory in place, where other
/// buffers over the same bytes (windows) may have been written.
///
/// # Safety
/// An open list.
pub(crate) unsafe fn wait_scoped(host: &Host, list: &rec::Rec, before: D3D12_BARRIER_SYNC, after: D3D12_BARRIER_SYNC) -> bool {
    if !enhanced(host) {
        return false;
    }
    let Some(list) = list.list7() else {
        return false;
    };
    let one = [D3D12_GLOBAL_BARRIER {
        SyncBefore: before,
        SyncAfter: after,
        AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
        AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
    }];
    // SAFETY: the caller's; the barrier names no resource.
    unsafe {
        list.Barrier(&[D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: one.as_ptr() },
        }]);
    }
    true
}

/// [`wait_for_all`], or with `narrow` what `before` names before what
/// `after` names ([`wait_scoped`]) where the device takes that.
///
/// # Safety
/// An open list.
unsafe fn wait_for(host: &Host, list: &rec::Rec, narrow: bool, before: D3D12_BARRIER_SYNC, after: D3D12_BARRIER_SYNC) {
    // SAFETY (both): the caller's.
    if narrow && unsafe { wait_scoped(host, list, before, after) } {
        NARROW_STATS[0].fetch_add(1, Ordering::Relaxed);
        return;
    }
    unsafe { wait_for_all(host, list) };
}

/// Everything recorded so far is done, and seen, before what follows.
///
/// # Safety
/// An open list.
pub(super) unsafe fn wait_for_all(host: &Host, list: &ID3D12GraphicsCommandList) {
    let enhanced = enhanced(host);
    // SAFETY: the caller's.
    unsafe {
        if enhanced && let Ok(list) = list.cast::<ID3D12GraphicsCommandList7>() {
            let all = [D3D12_GLOBAL_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_ALL,
                SyncAfter: D3D12_BARRIER_SYNC_ALL,
                AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
                AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
            }];
            list.Barrier(&[D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_GLOBAL,
                NumBarriers: 1,
                Anonymous: D3D12_BARRIER_GROUP_0 {
                    pGlobalBarriers: all.as_ptr(),
                },
            }]);
            return;
        }
        let alias = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Aliasing: std::mem::ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                    pResourceBefore: std::mem::ManuallyDrop::new(None),
                    pResourceAfter: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        let uav = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        list.ResourceBarrier(&[alias, uav]);
    }
}

/// Whether a copy out of title memory the card reads and writes in place
/// (renderer port 1, `crate::port`) is made by the card out of that memory,
/// at the copy's place in the list (`VICTORY_COPIES_FROM_PLACE`; `=0`: out of
/// upload memory that takes the source's bytes when the list is submitted,
/// as before; A/B-able). On under Wine, where it was looked at; on Windows
/// only where it is set to 1.
///
/// Memory in place is what shaders wrote, with no host copy to say so: taken
/// at submission, a source that a dispatch of the same submission (or one
/// still in the air) writes is read as it was before. The title copies 25
/// stretches a frame out of what its passes have just written (some 90 KB:
/// what its culling leaves for the draws), and with the port on 24 of them
/// were taken at submission: the boat mission's trees and palms came and
/// went from one frame to the next, and bare trees stood where green ones
/// do, whatever the order of the clamps (runs 300 to 305); with the port off
/// they stood (run 306). With this all 25 are the card's, and the trees
/// stand but for one to ten frames at one point of one shot (runs 307 and
/// 308; docs/linux-wine.md).
///
/// What it changes besides: a source in place that the title's CPU writes is
/// read when the card runs the copy, not when the list is submitted (as on
/// the console).
fn from_place() -> bool {
    static ASKED: OnceLock<bool> = OnceLock::new();
    crate::toggled!("VICTORY_COPIES_FROM_PLACE")
        && (crate::pipeline::on_wine() || *ASKED.get_or_init(|| std::env::var_os("VICTORY_COPIES_FROM_PLACE").is_some_and(|v| v == "1")))
}

/// The host copy of `[src, src + len)` if shaders write it, or the title
/// memory itself where the card has it in place ([`from_place`]): what it
/// holds at a place in a list is not what title memory holds at submission.
fn shaders_own(src: usize, len: usize) -> Option<std::sync::Arc<Shadow>> {
    crate::shadow::peek(src as u64, len as u64).filter(|s| if s.in_place() { from_place() } else { s.written() })
}

impl HostList {
    /// Copies `len` bytes of title memory at `src` to `dst`, at this place of
    /// the list (see the file). `false` if it is to be done at submission.
    pub(crate) fn place_copy(&self, dst: usize, src: usize, len: usize) -> bool {
        if !on() {
            return false;
        }
        let Some(host) = host() else {
            return false;
        };
        let Some(to) = crate::shadow::peek(dst as u64, len as u64).filter(|s| !s.in_place()) else {
            return false;
        };
        let own = shaders_own(src, len);
        let scratch = match &own {
            Some(_) => None,
            None if len <= MOST => match self.scratch_at(len as u64) {
                Some(scratch) => Some(scratch),
                None => return false,
            },
            None => return false,
        };
        let at = to.offset(dst as u64);
        // What the title's CPU wrote around and under it so far goes first.
        to.refresh(self, dst as u64, len as u64);
        let narrow = narrow_place();
        // SAFETY (all): an open list; live buffers (the list holds the
        // copies and its scratch memory), ranges inside them.
        unsafe { wait_for(host, &self.list, narrow, D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_SYNC_COPY) };
        match (&own, &scratch) {
            (Some(from), _) => {
                from.refresh(self, src as u64, len as u64);
                let offset = from.offset(src as u64);
                if from.buffer.as_raw() == to.buffer.as_raw() {
                    let Some(between) = self.between(host, len as u64) else {
                        return false;
                    };
                    unsafe {
                        self.list.CopyBufferRegion(&between, 0, &from.buffer, offset, len as u64);
                        self.list.ResourceBarrier(&[transition(&between, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                        // (The first copy has read the buffer before the second writes it.)
                        wait_for(host, &self.list, narrow, D3D12_BARRIER_SYNC_COPY, D3D12_BARRIER_SYNC_COPY);
                        self.list.CopyBufferRegion(&to.buffer, at, &between, 0, len as u64);
                    }
                } else {
                    unsafe { self.list.CopyBufferRegion(&to.buffer, at, &from.buffer, offset, len as u64) };
                }
                STATS[2].fetch_add(1, Ordering::Relaxed);
            }
            (None, Some((from, offset, _))) => unsafe {
                self.list.CopyBufferRegion(&to.buffer, at, from, *offset, len as u64);
            },
            (None, None) => return false,
        }
        unsafe { wait_for(host, &self.list, narrow, D3D12_BARRIER_SYNC_COPY, D3D12_BARRIER_SYNC_ALL) };
        STATS[0].fetch_add(1, Ordering::Relaxed);
        STATS[1].fetch_add(len as u64, Ordering::Relaxed);
        to.gpu_writes(self, dst as u64, len as u64);
        let mut deferred = self.deferred();
        if deferred.placed_first.is_none() {
            deferred.placed_first = Some(deferred.copies.len());
        }
        deferred.copies.push(Step::Placed(Placed {
            dst,
            src,
            len,
            shadow: to,
            from: scratch.map(|s| s.2 as usize),
        }));
        deferred.title_written();
        self.changed_something();
        true
    }

    /// For a copy of `[src, src + len)` into a texture: a buffer (readable by
    /// copies) that holds what shaders wrote there, at this place of the list.
    /// `None` where shaders do not write it.
    pub(crate) fn place_source(&self, src: usize, len: usize) -> Option<ID3D12Resource> {
        if !on() {
            return None;
        }
        let host = host()?;
        let from = shaders_own(src, len)?;
        let between = self.between(host, len as u64)?;
        from.refresh(self, src as u64, len as u64);
        STATS[3].fetch_add(1, Ordering::Relaxed);
        let narrow = narrow_place();
        // SAFETY: an open list; live buffers, ranges inside them.
        unsafe {
            wait_for(host, &self.list, narrow, D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_SYNC_COPY);
            self.list.CopyBufferRegion(&between, 0, &from.buffer, from.offset(src as u64), len as u64);
            self.list.ResourceBarrier(&[transition(&between, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            // (What follows is the copy into the texture, and writes of the
            // source after the copy's read.)
            wait_for(host, &self.list, narrow, D3D12_BARRIER_SYNC_COPY, D3D12_BARRIER_SYNC_ALL);
        }
        Some(between)
    }

    /// A buffer on the card for this recording alone.
    fn between(&self, host: &Host, len: u64) -> Option<ID3D12Resource> {
        let buffer = host.uav_buffer(len.next_multiple_of(1 << 16))?;
        name(&buffer, || "bytes between copies".into());
        self.keep(&buffer);
        Some(buffer)
    }
}

#[cfg(test)]
mod tests {
    /// The parts `VICTORY_NARROW_BARRIERS` asks for: all unless `0`.
    #[test]
    fn narrow_parts() {
        use super::{NARROW_ALL, NARROW_BUFFERS, NARROW_GROUPS, NARROW_PLACE, narrow_asked};
        assert_eq!(narrow_asked(None), NARROW_ALL);
        assert_eq!(narrow_asked(Some(" ")), NARROW_ALL);
        assert_eq!(narrow_asked(Some("1")), NARROW_ALL);
        assert_eq!(narrow_asked(Some("0")), 0);
        assert_eq!(narrow_asked(Some("off")), 0);
        assert_eq!(narrow_asked(Some("place")), NARROW_PLACE);
        assert_eq!(narrow_asked(Some("place, groups")), NARROW_PLACE | NARROW_GROUPS);
        assert_eq!(narrow_asked(Some("GROUPS+legacy")), NARROW_GROUPS | NARROW_BUFFERS);
        assert_eq!(narrow_asked(Some("sync")), 0);
    }

    /// What copies with two sides cost to make (ignored: a measurement for
    /// `VICTORY_CARD_ALL`): buffers of 64 KiB on the card and in the PC's
    /// memory.
    #[test]
    #[ignore]
    fn small_buffers_cost() {
        let Some(host) = super::host() else {
            return;
        };
        const N: usize = 1000;
        let used = || host.video_memory().map_or(0, |m| m[1] >> 20);
        let before = used();
        let t = crate::clock::Instant::now();
        let card: Vec<_> = (0..N).map(|_| host.uav_buffer(1 << 16)).collect();
        let card_us = t.elapsed().as_micros() as f64 / N as f64;
        let after = used();
        let t = crate::clock::Instant::now();
        let pc: Vec<_> = (0..N).map(|_| host.shared_buffer(1 << 16)).collect();
        let pc_us = t.elapsed().as_micros() as f64 / N as f64;
        println!(
            "{N} buffers of 64 KiB: on the card {card_us:.0} us each, {} MB of its memory; in the PC's memory {pc_us:.0} us each",
            after.saturating_sub(before)
        );
        drop((card, pc));
    }
}
