//! Draws on the host GPU (decision 0007, step 3). A list keeps the state
//! the title sets for its draws (pipeline, descriptor heaps, root
//! arguments, vertex and index buffers, targets); each draw then brings the
//! host list up to date: the host pipeline and our root signature, the
//! user data the translated shaders read, the host copies of the buffers
//! and descriptors they read, and the states of the textures involved.
//! State the host keeps across draws (viewports, scissors, blend factor,
//! stencil reference, topology, targets) is set on the host list as the
//! title sets it.

use std::sync::atomic::{AtomicU64, Ordering};

use victory_shader::resource::RootIndexedView;
use victory_shader::{ResourceType, RootType, UsedResource};

use crate::descriptor::View;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::core::Interface;

use crate::host::HostList;
use crate::object::This;
use crate::pipeline::host::HostPipeline;

/// The parts of a call begin: timed with `VICTORY_CALL_KINDS=1`
/// (`crate::copystat::parts`, issue #148; diagnostics only).
macro_rules! parts {
    ($parts:ident) => {
        #[cfg(feature = "diagnostics")]
        let mut $parts = crate::copystat::parts();
    };
}

/// A part of the call ends here (`crate::copystat::part`).
macro_rules! part {
    ($parts:ident, $part:ident) => {
        #[cfg(feature = "diagnostics")]
        $parts.mark(crate::copystat::part::$part);
    };
}

/// The part a variable names ends here; `let`: the variable is made;
/// `=`: it names another part from here on.
macro_rules! part_of {
    ($parts:ident, $var:ident) => {
        #[cfg(feature = "diagnostics")]
        $parts.mark($var);
    };
    (let $var:ident = $part:ident) => {
        #[cfg(feature = "diagnostics")]
        let mut $var = crate::copystat::part::$part;
    };
    ($var:ident = $part:ident) => {
        #[cfg(feature = "diagnostics")]
        {
            $var = crate::copystat::part::$part;
        }
    };
}

/// Shader interface metadata shared by every pipeline variant and draw.
pub(crate) struct TablePlan {
    groups: Vec<TableGroup>,
    // Entries outside constant-buffer groups can be direct. Keep them in
    // declaration order for resource reads, writes, and transitions.
    direct: Box<[UsedResource]>,
    // Total table declarations, part of the fresh-table reader key.
    #[cfg_attr(not(test), allow(dead_code))]
    declaration_count: usize,
}

struct TableGroup {
    slot: u8,
    has_cbv: bool,
    has_uav: bool,
    max_dword: u32,
    entries: Vec<UsedResource>,
    /// Pre-filtered non-CBV entries for `fresh_tables` hits (avoids scanning
    /// CBVs on every repeated draw bind).
    non_cbv_entries: Vec<UsedResource>,
    indexed: Vec<RootIndexedView>,
    // Descriptor number -> first declaration, matching the bind-time search.
    by_descriptor: Vec<(u32, usize)>,
}

impl TablePlan {
    pub(crate) fn new(used: &[UsedResource], indexed: &[RootIndexedView]) -> Self {
        let mut slots: Vec<_> = used
            .iter()
            .filter(|u| u.root == RootType::Table)
            .map(|u| u.slot)
            .collect();
        let declaration_count = slots.len();
        slots.sort_unstable();
        slots.dedup();
        let mut groups: Vec<_> = slots
            .iter()
            .map(|&slot| TableGroup {
                slot,
                has_cbv: false,
                has_uav: false,
                max_dword: 0,
                entries: Vec::new(),
                non_cbv_entries: Vec::new(),
                by_descriptor: Vec::new(),
                indexed: indexed.iter().filter(|v| v.table_slot == slot).copied().collect(),
            })
            .collect();
        for &u in used.iter().filter(|u| u.root == RootType::Table) {
            let i = slots
                .binary_search(&u.slot)
                .expect("table slot collected from these declarations");
            let group = &mut groups[i];
            group.has_cbv |= u.kind == ResourceType::Cbv;
            group.has_uav |= u.kind == ResourceType::Uav;
            group.max_dword = group.max_dword.max(u.table_offset_dwords);
            group
                .by_descriptor
                .push((u.table_offset_dwords / 8, group.entries.len()));
            group.entries.push(u);
            if u.kind != ResourceType::Cbv {
                group.non_cbv_entries.push(u);
            }
        }
        let mut has_cbv = [false; 256];
        for group in &mut groups {
            has_cbv[usize::from(group.slot)] = group.has_cbv;
            group.by_descriptor.sort_unstable();
            group.by_descriptor.dedup_by_key(|item| item.0);
        }
        let direct = used
            .iter()
            .copied()
            .filter(|u| u.root == RootType::Table && !has_cbv[usize::from(u.slot)])
            .collect();
        Self {
            groups,
            direct,
            declaration_count,
        }
    }
}

impl TableGroup {
    fn entry(&self, descriptor: u32) -> Option<&UsedResource> {
        let i = self
            .by_descriptor
            .binary_search_by_key(&descriptor, |item| item.0)
            .ok()?;
        Some(&self.entries[self.by_descriptor[i].1])
    }

    /// Walk the whole snapshot, including holes a shader may address dynamically.
    fn snapshot_slots(&self, count: u32) -> impl Iterator<Item = (u32, Option<&UsedResource>)> {
        let mut declared = self.by_descriptor.iter().copied().peekable();
        (0..count).map(move |slot| {
            let entry = declared.next_if(|&(k, _)| k == slot).map(|(_, i)| &self.entries[i]);
            (slot, entry)
        })
    }

    fn needs_snapshot(&self, heap: &crate::descriptor::Heap, host_count: u32, table: u64) -> bool {
        let index_at = |dword: u32| {
            table
                .checked_add(u64::from(dword) * 4)
                .and_then(|end| heap.index(end))
        };
        match index_at(self.max_dword) {
            Some(i) => i >= host_count,
            None => self
                .entries
                .iter()
                .any(|u| index_at(u.table_offset_dwords).is_some_and(|i| i >= host_count)),
        }
    }
}

/// A root argument as the title set it.
#[derive(Debug, Clone, Default)]
enum Root {
    #[default]
    None,
    /// A descriptor table's first descriptor (an address in a heap).
    Table(u64),
    Constants(Vec<u32>),
    /// A root view's GPU address.
    View(u64),
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VertexView {
    address: u64,
    size: u32,
    stride: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct IndexView {
    address: u64,
    size: u32,
    format: u32,
}

/// Host states of a depth target, and of a texture shaders read.
const DEPTH_WRITE: u32 = 0x10;
const DEPTH_READ: u32 = 0x20;
const SHADER_RESOURCE: u32 = 0x40 | 0x80;

thread_local! {
    /// While a draw is prepared (`State::bind`, then its targets' states):
    /// the depth target the draw only tests (0: none, or one it writes),
    /// and whether a view its shaders read is of that same texture.
    static TESTED_DEPTH: std::cell::Cell<(usize, bool)> =
        const { std::cell::Cell::new((0, false)) };
    /// While a stage's tables are walked (`State::tables`): whether that
    /// stage's shader can store to buffers (`Translated::stores`).
    static STORES: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// While `State::early_textures` runs the texture pass: the
    /// milliseconds and the bytes that run may take, in place of the
    /// pass's own per frame.
    static PASS_BUDGET: std::cell::Cell<Option<(u64, u64, bool)>> = const { std::cell::Cell::new(None) };
}

/// The milliseconds of every frame the pass that uploads textures picked
/// by index takes before a shader that picks by index has asked for it
/// (`VICTORY_EARLY_TEXTURES_MS`, 12; 0: never, as before), and the
/// milliseconds it may take just before a draw of the title's decoration
/// bake (`VICTORY_BAKE_TEXTURES_MS`, 1500; 0: nothing special).
///
/// The pass ran only from the first world frame on, where it met some
/// 24,000 slots at once and needed 60-80 frames for them. The title bakes
/// its characters' skin and decorations into textures of its own while it
/// loads, 159-1,165 frames before that (runs 156-174), with a pixel shader
/// that picks its sources by index: whatever was not on the card then was
/// baked as nothing, once, for the run. On the console a texture is there
/// when its bytes are.
fn early_budgets() -> (u64, u64) {
    static MS: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
    *MS.get_or_init(|| {
        let ms = |name: &str, default: u64| {
            std::env::var(name).ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(default)
        };
        (ms("VICTORY_EARLY_TEXTURES_MS", 12), ms("VICTORY_BAKE_TEXTURES_MS", 1500))
    })
}

/// Whether a draw of the title's bake finds the textures it picks by index
/// as title memory has them at that moment (`VICTORY_BAKE_EXACT=0`: as the
/// pass leaves them, as before). The pass looks at a slot whose memory was
/// written or mapped a frame or two later, by when the rest of it has
/// landed, and at one uploaded whole a few frames later again, for a title
/// that fills memory unnoticed: a bake in between took the bytes from before
/// (another texture's), and what it bakes stays: coloured specks all over
/// the waitress's face for the whole diner scene (run n01), none in other
/// runs. So the pass ahead of a bake takes those slots too, and its uploads
/// wait for title memory that is being remapped (`crate::texture` `BAKING`).
fn bake_exact() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_BAKE_EXACT").is_none_or(|v| v != "0"))
}

/// The programs of the title's culling chain whose views name textures by
/// index ([`cull_textures`]), by the start of their hash.
const CULLING: [&str; 5] = ["55679a05", "89d08e56", "17af15c4", "fdd56d97", "9209777e"];

/// Whether the textures a culling dispatch's views name by index are brought
/// up to date before it (`VICTORY_CULL_TEXTURES=0`: left to the looks of the
/// pass for textures picked by index, as before). The title's culling chain
/// on the compute queue (55679a05, 89d08e56, 17af15c4, fdd56d97, 9209777e)
/// reads, by an index its view holds at +924 (and +928), a 128x72 texture
/// the title rasterises on the processor just before it records the
/// dispatch: one of three in turn for each view. Nothing tells of those
/// writes, so the host copies were brought up to date only by the looks 4
/// to 400 frames apart: each of the three held whatever its last look had
/// found, and the sun shadow's near cascade lost its trees and palms in the
/// frames of the two that held the wrong thing (runs 1418-1445).
fn cull_textures() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CULL_TEXTURES").is_none_or(|v| v != "0"))
}

/// Whether [`State::cull_textures`] reads the title's records with one copy
/// each that fails instead of faulting (`crate::host::read_into`), and stops
/// at the sixteenth view (`VICTORY_CULL_SCAN_READ=0`: each record asked of
/// the kernel first with `crate::texture::committed`, every record walked,
/// as before; read once).
///
/// Why (issue #148): the scan read up to 4,096 records of the culling
/// list, each after a `QueryWorkingSetEx` for its 8 bytes, and two more for
/// each view it found, even past the sixteen views it keeps. At the pool's
/// shot cuts the threads that translate lists spent 2.7-3.0 ms a frame in
/// it against 0.25-0.4 after them, nearly all of that in the kernel's
/// answer (profiles tx2-pa and tx2-pb, all eight threads), in the burst
/// in which all eight are busy and the title waits for them (its upscaler
/// pass and its present). A copy that fails where a page is not there gives
/// the same answer with no system call.
fn cull_scan_read() -> bool {
    crate::toggled!("VICTORY_CULL_SCAN_READ")
}

/// Since the last frame-rate line ([`cull_scan_line`]): culling dispatches
/// whose records were scanned, the records read by a copy, and those asked
/// of the kernel first ([`cull_scan_read`] off).
static CULL_SCAN: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Most views the scan keeps ([`State::cull_textures`]).
const CULL_VIEWS: usize = 16;

/// Most records of the culling list the scan looks at.
const CULL_RECORDS: u64 = 4096;

/// The texture slots the culling views name ([`State::cull_textures`]): the
/// list at `list_at` (`list_len` bytes) holds 4-byte offsets into the ring
/// at `ring`, each to a record whose two words are views' offsets into the
/// ring; a view holds two heap indices at +924. Read by copies that fail
/// where title memory is not there ([`cull_scan_read`]): the list's words in
/// one (none found if it fails, as the old scan refused a list not all
/// there), then each record and view; the scan stops at [`CULL_VIEWS`]
/// views, after which nothing more was taken before either. Also how many
/// records were read.
fn cull_slots_read(list_at: u64, list_len: u64, ring: u64) -> (Vec<u32>, u64) {
    cull_slots_with(list_at, list_len, ring, |at, out| crate::host::read_into(at as *const u8, out))
}

/// [`cull_slots_read`] as before: each record asked of the kernel first
/// (`crate::texture::committed`), and every record walked; the caller asked
/// for the whole list.
fn cull_slots_asked(list_at: u64, list_len: u64, ring: u64) -> (Vec<u32>, u64) {
    let mut views: Vec<u32> = Vec::new();
    let mut slots: Vec<u32> = Vec::new();
    let mut asked = 0u64;
    for n in 0..(list_len / 4).min(CULL_RECORDS) {
        // SAFETY: committed title memory (the caller asked).
        let off = u64::from(unsafe { ((list_at + n * 4) as *const u32).read_unaligned() });
        asked += 1;
        if !crate::texture::committed((ring + off) as *const u8, 8) {
            continue;
        }
        // SAFETY: 8 committed bytes of title memory.
        let pair = unsafe { ((ring + off) as *const [u32; 2]).read_unaligned() };
        for v in pair {
            if views.contains(&v) || views.len() >= CULL_VIEWS {
                continue;
            }
            views.push(v);
            if !crate::texture::committed((ring + u64::from(v) + 924) as *const u8, 8) {
                continue;
            }
            // SAFETY: 8 committed bytes of title memory.
            let named = unsafe { ((ring + u64::from(v) + 924) as *const [u32; 2]).read_unaligned() };
            for idx in named {
                let idx = idx & 0x1f_ffff;
                if idx != 0 && !slots.contains(&idx) {
                    slots.push(idx);
                }
            }
        }
    }
    (slots, asked)
}

/// [`cull_slots_read`] with `read(at, bytes)`: whether all of `bytes.len()`
/// bytes at `at` could be read into `bytes`.
fn cull_slots_with(list_at: u64, list_len: u64, ring: u64, read: impl Fn(u64, &mut [u8]) -> bool) -> (Vec<u32>, u64) {
    let word = |at: u64| -> Option<[u32; 2]> {
        let mut b = [0u8; 8];
        read(at, &mut b).then(|| [u32::from_le_bytes([b[0], b[1], b[2], b[3]]), u32::from_le_bytes([b[4], b[5], b[6], b[7]])])
    };
    let mut list = vec![0u8; (list_len / 4).min(CULL_RECORDS) as usize * 4];
    if !read(list_at, &mut list) {
        return (Vec::new(), 0);
    }
    let mut views: Vec<u32> = Vec::new();
    let mut slots: Vec<u32> = Vec::new();
    let mut asked = 0u64;
    for b in list.chunks_exact(4) {
        if views.len() >= CULL_VIEWS {
            break;
        }
        asked += 1;
        let off = u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let Some(pair) = word(ring + off) else {
            continue;
        };
        for v in pair {
            if views.contains(&v) || views.len() >= CULL_VIEWS {
                continue;
            }
            views.push(v);
            let Some(named) = word(ring + u64::from(v) + 924) else {
                continue;
            };
            for idx in named {
                let idx = idx & 0x1f_ffff;
                if idx != 0 && !slots.contains(&idx) {
                    slots.push(idx);
                }
            }
        }
    }
    (slots, asked)
}

/// The frame-rate report's line of the culling scan ([`cull_scan_read`]).
pub(crate) fn cull_scan_line(frames: f64) {
    let [scans, read, asked] = CULL_SCAN.each_ref().map(|a| a.swap(0, Ordering::Relaxed) as f64 / frames.max(1.0));
    if scans == 0.0 {
        return;
    }
    tracing::info!(
        "culling dispatches per frame whose views' textures were looked for: {scans:.1}, records read by a copy {read:.0}, records asked of the kernel first {asked:.0} (VICTORY_CULL_SCAN_READ={}; issue #148)",
        u8::from(cull_scan_read())
    );
}

/// Whether a texture found changed with nothing to tell of it is looked at
/// again in the next frame (`VICTORY_RECHECK_SOON=0`: after four, as
/// before).
fn recheck_soon() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_RECHECK_SOON").is_none_or(|v| v != "0"))
}

/// Frames ahead the pass before a bake takes slots from that are due only
/// then ([`bake_exact`]): those of notices (1 and 2), and the first looks
/// again ([`RECHECK_FRAMES`]), these at the frame's first bake alone (a
/// look reads 48 KiB, and a frame bakes up to sixteen times).
const BAKE_AHEAD: [u64; 2] = [12, 2];

/// What [`crate::descriptor::host::HostHeap::texture_news`] said when the
/// pass before a bake last served all there was, plus one (0: it did not):
/// until something is new, the next bakes of the frame need no pass.
static BAKE_SERVED: AtomicU64 = AtomicU64::new(0);

/// The pixel shaders of the title's decoration bake (the title:
/// `PS_BakeDecorations_*`), by the first 16 hex digits of their hash as the
/// frame listings print it. They draw into a 256x256 corner of 2048x2048
/// targets and name no texture in a table.
pub(crate) const BAKE_PIXEL_SHADERS: [&str; 4] =
    ["c0a7fe77b1862e10", "0d1575a396dfe513", "b7cfd8dda91ebb6b", "280967ad158cee0b"];

/// Whether the decoration bake's programs are also known by their names
/// (`crate::pipeline` `bake_name`: all 51, the four hashes miss the one
/// the cutscenes' faces are baked with), and whether lists written down
/// (`crate::list::thin`) translate the calls of a bake at the title's call
/// (`VICTORY_THIN_BAKE=0`: neither, as before).
pub(crate) fn thin_bake() -> bool {
    crate::toggled!("VICTORY_THIN_BAKE")
}

/// Whether `shader` is a program of the title's decoration bake.
fn bake_shader(shader: &crate::pipeline::Shader) -> bool {
    (shader.bakes && thin_bake()) || BAKE_PIXEL_SHADERS.contains(&shader.hash.as_str())
}

/// Whether a draw with the title pipeline `pipeline` bound gets the pass of
/// its own ahead of a bake ([`State::early_textures`]): written-down lists
/// (`crate::list::thin`) translate such draws at the title's call.
pub(crate) fn bake_pipeline(pipeline: crate::object::This) -> bool {
    early_budgets().1 > 0 && crate::pipeline::shaders_any(pipeline, bake_shader)
}

/// Since the start: early runs of the texture pass, and those of them
/// made for a bake draw.
pub(crate) static EARLY_TEXTURE_PASSES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// Whether a buffer range a shader names through an unordered access view
/// is given to shaders as written (snapshot before the submission, compare
/// and write back after) only if that shader's code can store to buffers.
/// The title binds buffers its shaders only read through such views, and
/// every range declared costs a snapshot and a compare of its bytes: 3.97
/// GB a frame in 31 submissions, 0.49 s of snapshots and 0.28 s of
/// comparing (run 28). On by default; `VICTORY_WRITE_SKIP=0` declares
/// every such range, as before.
fn write_skip() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_WRITE_SKIP").is_none_or(|v| v != "0"))
}

/// A run of indirect records clamped in one pass ([`windows`]): the host
/// copy they came from (its number), their kind and stride, the offset of
/// the first in that copy, how many, and the list's scratch buffer that
/// holds them clamped, record `i` at `i * step`.
#[derive(Clone)]
struct Window {
    copy: u64,
    kind: u32,
    stride: u32,
    /// How far apart the records are in the copy, and in the scratch
    /// buffer: what the title walks them by ([`windows`]).
    step: u32,
    base: u64,
    records: u32,
    scratch: ID3D12Resource,
}

/// The most records clamped in one pass ([`windows`]).
const WINDOW_MOST: u64 = 64;

/// Whether indirect draws that read record after record of one argument
/// buffer are clamped a window at a time (`VICTORY_INDIRECT_WINDOW=1`; off
/// by default).
///
/// The title issues its mesh draws one record per call, each from the next
/// slot of the same argument buffer: 3,460 a frame in gameplay, and before
/// each our clamp ran as a compute dispatch of its own between two waits,
/// so the card went from drawing to compute and back for every record. In
/// the timing run of the lit scene (run 79) a shadow draw of next to
/// nothing cost 14-16 microseconds, 4,126 records a frame.
///
/// With the switch, when a draw asks for a record a short step after the
/// one drawn before, the clamp takes that record and the ones that step
/// apart after it (16, then twice as many each time, [`WINDOW_MOST`] at
/// most, never past the buffer) into
/// the list's scratch buffer in one pass, and the draws that follow read
/// their record there with no pass of ours and no barrier (the scratch
/// buffer stays readable as arguments until the next clamp), until one of
/// these: a compute
/// dispatch, a direct draw, an indirect call with a count buffer or more
/// than one record, a draw whose shaders can store to buffers, a record
/// outside the window, another host list.
///
/// The step is the one the title is seen to take, not the stride its
/// command signature names: it draws one record a call, for which the
/// stride means nothing, and the title names 12 bytes (the three
/// words of a mesh dispatch) for records it keeps 32 bytes apart (2,173 of
/// a frame's 3,349 mesh records in run 87's listed frame; 283 are 16
/// apart, which ends a window). Walked by the named stride the window
/// never opened: run 87, with the switch, still clamped 5,068 records a
/// frame one at a time.
///
/// What it costs the guard against garbage records: nothing against a
/// hang (every record is bounded as before and charged to the list's
/// budget as before), but the budget is charged when a window is clamped,
/// so also for records of the window's tail that are never drawn. Those
/// hold garbage in this title (slots of all ones: run 93 spent lists'
/// budgets on them and emptied the draws after), so in a window a record
/// that asks for more than can run is left empty and charges nothing
/// (`crate::indirect::bound_ahead`); a tail record that looks real is
/// charged what it asks, a few thousand of 2^27. And arguments the title's CPU side changes are seen as
/// before, at the next submission.
fn windows() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_INDIRECT_WINDOW").is_some_and(|v| v == "1"))
}

/// Whether indirect executions whose arguments or count lie in title memory
/// the card reads in place (renderer port 1, `VICTORY_PORT_CONSTANTS=1`) are
/// clamped alone, right before they run (`VICTORY_PORT_CONSTANTS_ORDER`; `=0`:
/// in batches and windows as any other).
///
/// A batch or a window clamps records ahead: in the pass recorded where it
/// was opened, before the commands between it and the execution that reads
/// the record. For a host copy that is fine, its bytes are the title's of
/// the submission. Where the card reads the title's memory in place, the
/// records the title's culling passes write between the two are read before
/// they are written: the execution draws the records of an earlier frame,
/// or none. With port 1 on, palms and trees in the boat mission's cutscene
/// were missing for runs of frames while the camera moved (runs pop-5,
/// pop-11 to pop-13), and with ports 1 and 5 off they were not (pop-10;
/// POPIN.md).
fn in_place_order() -> bool {
    crate::toggled!("VICTORY_PORT_CONSTANTS_ORDER")
}

/// With [`in_place_order`]: such executions never in a batch (unset or
/// `VICTORY_PORT_CONSTANTS_ORDER_ALONE=1`: the palms stayed in every frame,
/// run pop-14). `=0`: in a batch opened after the last shader that may
/// write buffers; not enough, the palms still came and went (run pop-15).
fn in_place_alone() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PORT_CONSTANTS_ORDER_ALONE").is_none_or(|v| v != "0"))
}

/// With [`in_place_order`]: such executions of one record without a count
/// share a clamp pass while nothing recorded since that pass can have
/// written arguments or waited for what did (`VICTORY_ORDER_EPOCHS`; `=0`:
/// each alone, as before; A/B-able). On under Wine; on Windows only where
/// it is set to 1 (run pop-15 there, with less to end a pass at, still had
/// palms that came and went).
///
/// The title's records in place lie in its ring of constants, one for each
/// mesh draw, and the draws follow one another by the hundred with nothing
/// between them but pipelines, constants and tables (a frame of town, run
/// 298's capture: 2,413 such clamps alone, each a dispatch of ours between
/// two waits). The record an execution reads is still clamped after
/// everything before it that can have changed it: a pass is not used by an
/// execution in place once any of these was recorded after it: a dispatch
/// (direct or indirect), a draw whose shaders store to buffers, a copy into
/// a buffer, a barrier, a barrier group or a pipeline sync of the title's,
/// a wait for a value or a value written at the bottom of the pipe, or
/// another host list. What is left between the pass and the execution is
/// state and draws that store to no buffer. In town some 2,180 clamps
/// alone a frame become 129 passes, and the frame 29.1 ms where it was
/// 33.1 (run 303, by turns in one run; docs/linux-wine.md).
///
/// `VICTORY_ORDER_EPOCHS_CHECK=1` (diagnostics) has the card compare, right
/// before each such execution, the record its pass clamped with the one in
/// the title's memory at that moment; the frame line counts those that
/// differ: none in 480 s of the boat mission (run 300).
fn order_epochs() -> bool {
    static ASKED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::toggled!("VICTORY_ORDER_EPOCHS")
        && (crate::pipeline::on_wine() || *ASKED.get_or_init(|| std::env::var_os("VICTORY_ORDER_EPOCHS").is_some_and(|v| v == "1")))
}

/// `VICTORY_ORDER_EPOCHS_CHECK=1` ([`order_epochs`]).
#[cfg(feature = "diagnostics")]
fn order_check() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ORDER_EPOCHS_CHECK").is_some_and(|v| v == "1"))
}

/// `VICTORY_ORDER_EPOCHS_CHECK_ALL=1`: [`order_check`] for every record
/// read from a pass for several, host copies' too.
#[cfg(feature = "diagnostics")]
fn order_check_all() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ORDER_EPOCHS_CHECK_ALL").is_some_and(|v| v == "1"))
}

/// Since the last line: indirect executions with arguments in place, those
/// clamped alone for it, the passes opened for the others of them
/// ([`order_epochs`]), and the 1 MiB ranges they came from (diagnostics).
static IN_PLACE_INDIRECT: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
#[cfg(feature = "diagnostics")]
static IN_PLACE_RANGES: std::sync::Mutex<std::collections::BTreeMap<u64, [u64; 3]>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// An indirect execution of `kind` with its arguments at `arguments` in place.
#[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))]
fn in_place_indirect(arguments: u64, kind: u32) {
    IN_PLACE_INDIRECT[0].fetch_add(1, Ordering::Relaxed);
    #[cfg(feature = "diagnostics")]
    {
        let slot = match kind {
            2 => 1,
            10 => 2,
            _ => 0,
        };
        let mut ranges = IN_PLACE_RANGES.lock().unwrap_or_else(|e| e.into_inner());
        ranges.entry(arguments >> 20).or_default()[slot] += 1;
    }
}

/// With the frame line: indirect executions with arguments in place per
/// frame over `frames`, and the ranges most of them came from.
pub(crate) fn in_place_indirect_line(frames: f64) {
    let [all, alone, passes] = [0, 1, 2].map(|i| IN_PLACE_INDIRECT[i].swap(0, Ordering::Relaxed));
    if all == 0 {
        return;
    }
    // The card's own check of the passes ([`order_epochs`]), if it ran.
    let [checked, differ, empty, last_at, last_asked, last_clamped] = crate::host::order_checked();
    if checked > 0 {
        tracing::info!(
            "renderer port 1: records clamped in a pass for several (VICTORY_ORDER_EPOCHS) compared on the card with the title's memory right before their execution: {:.0} a frame, {} differ ({} of them clamped to nothing), the last one at {:#x} of its buffer: {:#x} there, {:#x} clamped",
            checked as f64 / frames,
            differ,
            empty,
            last_at,
            last_asked,
            last_clamped,
        );
    }
    #[cfg(feature = "diagnostics")]
    {
        let ranges = std::mem::take(&mut *IN_PLACE_RANGES.lock().unwrap_or_else(|e| e.into_inner()));
        let mut by: Vec<(u64, [u64; 3])> = ranges.into_iter().collect();
        by.sort_by_key(|(_, n)| std::cmp::Reverse(n.iter().sum::<u64>()));
        let top: Vec<String> = by
            .iter()
            .take(6)
            .map(|(mb, n)| format!("{:#x}+1MiB: {:.0} draws {:.0} dispatches {:.0} mesh", mb << 20, n[0] as f64 / frames, n[1] as f64 / frames, n[2] as f64 / frames))
            .collect();
        tracing::info!(
            "renderer port 1: indirect executions with arguments or count in place per frame: {:.0}, of them {:.0} clamped after every shader write before them (VICTORY_PORT_CONSTANTS_ORDER) and {:.0} passes for the others in order (VICTORY_ORDER_EPOCHS); from {} ranges of 1 MiB, the busiest: {}",
            all as f64 / frames,
            alone as f64 / frames,
            passes as f64 / frames,
            by.len(),
            top.join("; ")
        );
    }
    #[cfg(not(feature = "diagnostics"))]
    tracing::info!(
        "renderer port 1: indirect executions with arguments or count in place per frame: {:.0}, of them {:.0} clamped after every shader write before them (VICTORY_PORT_CONSTANTS_ORDER) and {:.0} passes for the others in order (VICTORY_ORDER_EPOCHS)",
        all as f64 / frames,
        alone as f64 / frames,
        passes as f64 / frames,
    );
}

/// Whether indirect executions of one record are clamped in batches
/// (`crate::indirect::batch`; `VICTORY_INDIRECT_BATCH=0`: each on its own,
/// or in windows ([`windows`])).
///
/// A frame of gameplay has 4,809 indirect executions (a capture: 3,523 mesh
/// draws, 948 dispatches, 338 draws), and with the windows still 2,355
/// clamps: each a dispatch between two full waits, with the scratch buffer
/// moved twice. The replayed frame's 84.6 ms are 75.3 ms with the clamps in
/// 133 passes, and 77.7 ms in the 980 of this.
///
/// A batch is opened by the first execution after a point where arguments
/// may have changed, and all executions up to the next such point read
/// theirs from it, each exactly the record it asks for (windows guess which
/// are next, and clamp what they do not know). Arguments in buffers change
/// by dispatches and by draws whose shaders store to buffers; those end the
/// batch, so the record an execution reads is clamped after all that was
/// recorded before it, and the pass waits for all of it, exactly as the
/// clamp of its own did. Between two executions of a batch is no wait of
/// ours: there is nothing between them to wait for but draws that store to
/// no buffer.
///
/// `VICTORY_INDIRECT_BATCH=2`: a dispatch does not end the batch before the
/// title waits for it (a barrier, or a pipeline sync) or draws: what a
/// dispatch writes is not there for a later command without a wait, and
/// dispatches the title runs side by side (its tile classes, up to 92 at a
/// time) are not held up by waits of ours. Off: whether the title has ways
/// to wait that do not pass through its lists' methods is not known.
fn batches() -> u8 {
    static ON: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match std::env::var("VICTORY_INDIRECT_BATCH").as_deref() {
        Ok("0") => 0,
        Ok("2") => 2,
        _ => 1,
    })
}

/// The records clamped by the pass opened last ([`batches`]).
struct Batch {
    /// None: no pass was recorded, the executions read the title's own
    /// records (`crate::indirect::unclamped`).
    table: Option<crate::indirect::batch::Table>,
    scratch: ID3D12Resource,
    /// Dispatches since, which may have written arguments
    /// (`VICTORY_INDIRECT_BATCH=2`).
    wrote: bool,
    /// The title waited for earlier work since, or wrote a value: no
    /// execution with arguments in place reads from this pass any more
    /// ([`order_epochs`]).
    waited: bool,
}

/// The host copies arguments were read from last: what a batch opens with,
/// as the executions after the first may read theirs from another one.
static ARGUMENT_COPIES: std::sync::Mutex<Vec<std::sync::Weak<crate::shadow::Shadow>>> = std::sync::Mutex::new(Vec::new());

/// [`ARGUMENT_COPIES`] that live, and `first` put in front of them.
fn argument_copies(first: &std::sync::Arc<crate::shadow::Shadow>) -> Vec<(u64, ID3D12Resource)> {
    let mut copies = ARGUMENT_COPIES.lock().unwrap_or_else(|e| e.into_inner());
    let live: Vec<_> = copies.iter().filter_map(std::sync::Weak::upgrade).filter(|s| s.id() != first.id()).collect();
    *copies = std::iter::once(first)
        .chain(&live)
        .take(crate::indirect::batch::SOURCES)
        .map(std::sync::Arc::downgrade)
        .collect();
    live.iter().map(|s| (s.id(), s.buffer.clone())).collect()
}

/// Whether redundant host state binds (render targets, vertex/index buffers,
/// root views/tables, root 32-bit constants) are skipped on the same host list
/// (`VICTORY_BIND_CACHE=0` sets them every time; on by default).
/// `VICTORY_DEPTH_READ_PSO` (on; `=0`: as before): a draw whose pipeline
/// writes neither depth nor stencil and whose shaders read the depth texture
/// it tests gets the title's depth view made read-only, and the texture both
/// read states, as a read-only view of the title's own would; the draws after
/// it that write no depth keep that view. Without it such a draw moves the
/// texture to the shaders' read state and back to the depth write state, two
/// barriers a draw: at the boat save's pool one pipeline's 187 draws a frame
/// (vertex ea1100d0f8564245, pixel fef8be53b868d7db) took 1.63 ms of card,
/// 0.19 with it (larp: 0.11); pool 38.9 -> 40.5 fps, issue #148.
fn depth_read_pso() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_DEPTH_READ_PSO").map_or(true, |v| v != "0"))
}

fn bind_cache() -> bool {
    static CACHE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| std::env::var("VICTORY_BIND_CACHE").map_or(true, |v| v != "0"))
}

/// Cached root 32-bit constant block for one root parameter on a host list.
#[derive(Clone, Copy)]
struct HostConstants {
    param: u32,
    len: u32,
    values: [u32; 64],
}

impl Default for HostConstants {
    fn default() -> Self {
        Self {
            param: u32::MAX,
            len: 0,
            values: [0; 64],
        }
    }
}

/// How [`State::prepare`] ended: ready to record; not recorded, the draw's
/// quad sample mask enabling no pixel and nothing stored ([`quad_mask`]:
/// neither drawn nor dropped); or dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prepare {
    Ready,
    MaskedOut,
    Dropped,
}

/// What one title list has set, and what its host list was last given.
#[derive(Default)]
pub(crate) struct State {
    pipeline: usize,
    /// View heap, sampler heap.
    heaps: [usize; 2],
    graphics: Vec<Root>,
    compute: Vec<Root>,
    vertex: [VertexView; 32],
    index: IndexView,
    /// Bound render target and depth resources, for their host states.
    targets: Vec<usize>,
    depth: usize,
    /// The host state the bound depth view needs ([`depth_state`]).
    depth_state: u32,
    /// The state the title's depth view needs, before
    /// [`depth_read_pso`] made it read-only.
    depth_title_state: u32,
    /// The draws from here on are to get the title's depth view read-only
    /// ([`depth_read_pso`]), and whether the bound host view is.
    depth_read_only: bool,
    depth_made_read_only: bool,
    /// The title's primitive topology (the host's may differ).
    topology: u32,
    /// What the title set that goes straight onto the host list, kept for
    /// the host list that continues this one after a cut ([`State::replay`]):
    /// whether a topology was set, the render target and depth handles, the
    /// viewports, the scissors, the blend factor and the stencil reference.
    topology_set: bool,
    target_handles: Vec<u64>,
    depth_handle: u64,
    targets_set: bool,
    /// The render target views and the depth view the host list has, once
    /// it has any ([`State::set_targets`]): per view the host texture (0:
    /// a null view) and what its descriptor says.
    host_targets: Option<(Vec<TargetKey>, Option<TargetKey>)>,
    viewports: Vec<D3D12_VIEWPORT>,
    scissors: Vec<RECT>,
    blend: Option<[f32; 4]>,
    stencil: Option<u32>,
    depth_bounds: Option<[f32; 2]>,
    /// The indirect records clamped last, if later draws may still read
    /// them ([`windows`]).
    window: Option<Window>,
    /// The records clamped in a batch, if later executions may still read
    /// them ([`batches`]).
    batch: Option<Batch>,
    /// Since the last wait recorded in place of a batch's pass on this list
    /// (`crate::indirect::open_unclamped`): a dispatch was recorded, a
    /// draw that may store (`VICTORY_BARRIER_CENSUS=1`'s count of those
    /// waits, [`UNCLAMPED_AFTER`]).
    #[cfg(feature = "diagnostics")]
    since_wait: [bool; 2],
    /// The quad sample mask the title set since it last set a pipeline
    /// ([`State::set_quad_mask`], [`quad_mask`]); none: the pipeline's own
    /// sample mask on all four pixels of the quad. A host list that continues
    /// this one after a cut needs nothing of it: every draw picks its
    /// pipeline and sets the mask's dword ([`State::quad_pipeline`]).
    quad_mask: Option<u64>,
    /// What the mask does to a draw with the host pipeline at this address
    /// ([`State::quad_class`]), until the title sets a mask or a pipeline.
    quad_classed: Option<(usize, quad_mask::Quad)>,
    /// The pixels of the quad the draw being bound enables, for its pixel
    /// stage's dword (`victory_shader::emit::USER_QUAD_MASK`).
    quad_bits: u32,
    /// The user data bound last, of the last stage that has some (for the
    /// report of a removed device, `crate::host::indirects`).
    #[cfg(feature = "diagnostics")]
    user: Vec<u32>,
    /// The tables the last bind made afresh for a program the stand-in for
    /// the indirect light follows (`crate::ambient`): root parameter, bytes
    /// into the view heap.
    ambient_tables: Vec<(u8, u32)>,
    /// What the host list has: pipeline, root signature, heaps.
    host_pipeline: usize,
    /// Graphics, compute.
    host_roots: [usize; 2],
    /// Root views/tables last bound per domain: `(tag, value)`.
    /// Tag: 0=unset, 1=CBV, 2=SRV, 3=UAV, 4=Table.
    host_root_views: [[(u8, u64); 32]; 2],
    /// Root 32-bit constant blocks last bound per domain.
    host_constants: [[HostConstants; 4]; 2],
    /// Vertex/index buffer binding cache on the host list (cleared on state/epoch changes).
    host_vb_mask: u32,
    host_vb_valid: bool,
    host_vb_epoch: u64,
    host_ib_valid: bool,
    host_ib_epoch: u64,
    host_heaps: [usize; 2],
    host_heaps_set: bool,
    /// Tables made afresh in this list: (table, slot count, contents) → first
    /// dynamic slot.
    fresh_tables: std::collections::HashMap<(u64, u32, u64), FreshTable, std::hash::BuildHasherDefault<crate::host::AddressHash>>,
    /// Which of the parts the list is cut into at its waits
    /// ([`State::replay`]) records now.
    part: u16,
    /// The dynamic slots the list holds: title heap, first, count; given
    /// back when the list has run, is reset or released.
    dynamic: Vec<(usize, u32, u32)>,
    /// Host resources referenced by dynamic descriptor slots of this list,
    /// kept alive until GPU completion (`tables_done`) without locking per-slot
    /// `HostHeap::kept` or the global `RETIRED` queue.
    kept_dynamic: Vec<ID3D12Resource>,
    /// Root SRVs bound as one-view tables in this list: (title heap, title
    /// address; 0 for none) → dynamic slot, and the host copy the slot
    /// shows: later draws of the list bring that one up to date, whatever
    /// copy the address would find by then (`shadow.rs` `tails`).
    root_srv_slots: std::collections::HashMap<(usize, u64), RootSlot, std::hash::BuildHasherDefault<crate::host::AddressHash>>,
    /// Root UAVs bound as one-view tables in this list, likewise.
    root_uav_slots: std::collections::HashMap<(usize, u64), RootSlot, std::hash::BuildHasherDefault<crate::host::AddressHash>>,
    /// The list ran and its dynamic slots were given back.
    tables_gone: bool,
    /// This recording, for [`crate::descriptor::host::HostHeap::make_listed`]
    /// (0: it has none yet).
    recording: u64,
    /// [`State::bind`] binds again from the start, after a pass of ours
    /// recorded in the middle of it took the title's state.
    rebinding: bool,
}

impl Drop for State {
    fn drop(&mut self) {
        if !self.dynamic.is_empty() {
            crate::descriptor::null_dynamic_many(&self.dynamic);
        }
        if !self.tables_gone && !self.kept_dynamic.is_empty() {
            crate::host::retire_resource_vec(std::mem::take(&mut self.kept_dynamic));
        }
        crate::descriptor::release_dynamic_many(&self.dynamic);
    }
}

impl State {
    /// What this recording's cache of list views knows of the view whose
    /// record is `words`: the epoch it was made readable at, the depth target
    /// tested then, and whether it was that target (tests).
    #[cfg(test)]
    pub(crate) fn listed_ready(&self, words: [u32; 3]) -> Option<(u64, usize, bool)> {
        crate::descriptor::host::with_listed_by_words(self.recording, words, |_, listed, _| listed.ready)
    }

    /// The list's submission has run (submissions are waited for): the
    /// dynamic slots its tables were made in are given back, not kept
    /// until the title resets the list. A frame of the opening cutscene
    /// asks for 12,500 tables; held until the resets they ran the 131,072
    /// slots out, and up to 4,900 draws a frame went without their tables.
    /// shortcut: a list the title runs a second time without a reset then
    /// reads slots others may have taken (logged once).
    pub(crate) fn tables_done(&mut self) {
        if self.tables_gone && self.dynamic.is_empty() {
            return;
        }
        if self.tables_gone {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!("a list ran again after its descriptor tables were given back"));
        }
        // Null dynamic slots while they are still reserved and `kept_dynamic`
        // holds their resources alive, then retire `kept_dynamic` (so any
        // already-in-flight shader completes before COM refs drop), then return
        // the nulled slots to `DynamicSlots`.
        crate::descriptor::null_dynamic_many(&self.dynamic);
        if !self.kept_dynamic.is_empty() {
            crate::host::retire_resource_vec(std::mem::take(&mut self.kept_dynamic));
        }
        // (One hold of each heap's lock for the list's runs, not one for
        // every table made: the frame asks for 12,500 of them. leotux 26c0cbf.)
        crate::descriptor::release_dynamic_many(&self.dynamic);
        self.dynamic.clear();
        self.fresh_tables.clear();
        self.recording = 0;
        self.root_srv_slots.clear();
        self.root_uav_slots.clear();
        self.tables_gone = true;
    }

    /// Detaches this list's dynamic slot runs and kept resources into caller
    /// batch buffers so a multi-flight landing can null, retire, and release
    /// every list's slots in one `CopyDescriptors` call and one lock hold.
    pub(crate) fn take_tables_done(
        &mut self,
        dynamic_out: &mut Vec<(usize, u32, u32)>,
        kept_out: &mut Vec<ID3D12Resource>,
    ) {
        if self.tables_gone && self.dynamic.is_empty() {
            return;
        }
        if self.tables_gone {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!("a list ran again after its descriptor tables were given back"));
        }
        dynamic_out.append(&mut self.dynamic);
        kept_out.append(&mut self.kept_dynamic);
        self.fresh_tables.clear();
        self.recording = 0;
        self.root_srv_slots.clear();
        self.root_uav_slots.clear();
        self.tables_gone = true;
    }
}

/// An experiment on the title's scissor rectangles (`VICTORY_SCISSOR_TEST=full`):
/// they are all widened to the whole target. The title's room at
/// the start of the prologue lost its walls in five runs of seven, and in
/// those runs the player's body and the world outside were cut by one
/// rectangle around the window (run 85, frame 2046): one run with this on
/// says whether the walls are drawn and cut away by such a rectangle, or
/// not drawn at all. Off by default: a rectangle the title sets is part of
/// its picture.
fn scissor_test() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_SCISSOR_TEST").as_deref() == Ok("full"))
}

/// An experiment on mesh draws (`VICTORY_MESH_TEST`): 1 for `skip` (none
/// is issued), 2 for `scissor` (each runs its shaders but rasterises one
/// pixel), 0 otherwise. It tells a card hung by a mesh shader from one hung
/// by what the shader's triangles cover.
fn mesh_test() -> u8 {
    static ON: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match std::env::var("VICTORY_MESH_TEST").as_deref() {
        Ok("skip") => 1,
        Ok("scissor") => 2,
        _ => 0,
    })
}

/// `VICTORY_MESH_TEST=keep:<hex digits>[:<hex digits>]`: only the mesh
/// draws whose mesh shader's hash ends in one of the first digits (and
/// whose digit before it is one of the second, if given) are issued: a
/// search for the shaders that stop the card.
fn mesh_kept(pipeline: usize) -> bool {
    static KEEP: std::sync::OnceLock<Option<(String, String)>> = std::sync::OnceLock::new();
    let Some((last, before)) = KEEP.get_or_init(|| {
        let value = std::env::var("VICTORY_MESH_TEST").ok()?;
        let mut parts = value.strip_prefix("keep:")?.split(':');
        Some((parts.next()?.to_owned(), parts.next().unwrap_or("").to_owned()))
    }) else {
        return true;
    };
    let Some(p) = crate::pipeline::host_pipeline(pipeline as This) else {
        return true;
    };
    let Some(at) = p.name.find("mesh ") else {
        return true;
    };
    let hash = p.name[at + 5..].as_bytes();
    if hash.len() < 16 {
        return true;
    }
    last.as_bytes().contains(&hash[15]) && (before.is_empty() || before.as_bytes().contains(&hash[14]))
}

/// Draws run on the host so far, from the lists closed so far
/// (`crate::drawcount::ListDrawCounts`; with `VICTORY_DRAW_COUNTS_PER_LIST=0`,
/// at each draw).
pub(crate) fn drawn() -> u64 {
    crate::drawcount::TOTALS.drawn.load(Ordering::Relaxed)
}

/// The draws traced since the last present (diagnostics builds, with
/// debug logging for this module): logged when the frame comes out black.
#[cfg(feature = "diagnostics")]
static FRAME: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The draws traced since the last call.
#[cfg(feature = "diagnostics")]
pub(crate) fn take_frame() -> Vec<String> {
    std::mem::take(&mut *FRAME.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The draws dropped since [`take_dropped`].
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) fn dropped_now() -> u64 {
    crate::drawcount::TOTALS.dropped.load(Ordering::Relaxed)
}

/// Draws, mesh dispatches and dispatches recorded but not run on the host
/// (no host pipeline) since the last call.
pub(crate) fn take_dropped() -> u64 {
    crate::drawcount::TOTALS.dropped.swap(0, Ordering::Relaxed)
}
/// A root SRV's dynamic slot in a list, and the host copy it shows.
type RootSlot = (u32, Option<std::sync::Arc<crate::shadow::Shadow>>);

/// Buffer views of the heap whose slot showed another host buffer than
/// the copy the pass brought up to date for them, since the start
/// (diagnostics; for the memory line). It stays 0 while the pass and the
/// slots agree; with `VICTORY_VIEW_EXTENT=0` it counts the views that were
/// read stale.
#[cfg(feature = "diagnostics")]
pub(crate) static HEAP_VIEWS_ELSEWHERE: AtomicU64 = AtomicU64::new(0);
/// Passes over the view heap's buffer views for shaders that pick them by
/// index ([`State::heap_buffers`]), and the microseconds they took.
pub(crate) static HEAP_BUFFER_PASSES: AtomicU64 = AtomicU64::new(0);
pub(crate) static HEAP_BUFFER_MICROS: AtomicU64 = AtomicU64::new(0);
/// Of the passes, nanoseconds since the last frame line: looking at slots,
/// the spans and refreshes of their copies, the texture side.
#[cfg(feature = "diagnostics")]
pub(crate) static HEAP_SPLIT: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Of the buffer passes, slot counts since the last frame line (issue #148):
/// written since the last pass, looked at again by the round for no write,
/// looked at after dedup, skipped as a draw's table's, found showing a copy.
#[cfg(feature = "diagnostics")]
pub(crate) static HEAP_SLOTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Passes after which every buffer slot of the heap was looked at again.
const HEAP_ROUND: u64 = 16;

/// Passes from one part of the round to the next (`VICTORY_HEAP_ROUND_EVERY`,
/// 4 by default: a slot written by nothing is looked at again every 64 passes
/// instead of 16; 1: a part at every pass, as before). Issue #148: at the pool
/// of the boat save the round was 6,800-10,800 of the 8,000-11,000 slots a pass
/// looked at, the slots written since the last pass 800-1,200; at 4 the round
/// is 2,700-4,400 and the pass lighter, with the same fps here (39.3 vs 39.4).
fn heap_round_every() -> u64 {
    static EVERY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *EVERY.get_or_init(|| std::env::var("VICTORY_HEAP_ROUND_EVERY").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(4u64).clamp(1, 64))
}

/// Whether the slots looked at again for no write are a part of them at
/// every pass, each slot at every sixteenth (`VICTORY_HEAP_SPREAD=0`: all of
/// them at every sixteenth pass, as before).
///
/// All at once was some 115 ms on a thread that records the frame, every
/// sixteenth frame (72,000 slots; run record-1: 11 ms a pass in the lines
/// without such a pass, 22 in those of ten frames with one). A slot is
/// looked at as often as before.
fn heap_spread() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_SPREAD").is_none_or(|v| v != "0"))
}

/// The host copy and range the buffer view of each of a heap's slots reads
/// ([`State::heap_buffers`]), stored as a compact sparse-set partitioned by
/// `slot % HEAP_ROUND` so iterating active ranges touches only populated slots
/// (~1.6 MB instead of scanning a 29+ MB sparse table of 1.2M slots every frame)
/// and `forget_part` clears one bucket directly.
struct HeapRanges<T> {
    /// For each slot index: index into `by_part[slot % HEAP_ROUND]`, or `u32::MAX` when absent.
    pos: Vec<u32>,
    /// Populated `(slot, range)` entries partitioned by `slot as usize % HEAP_ROUND`.
    by_part: [Vec<(u32, (T, u64, u64))>; HEAP_ROUND as usize],
}

impl<T> Default for HeapRanges<T> {
    fn default() -> Self {
        Self {
            pos: Vec::new(),
            by_part: std::array::from_fn(|_| Vec::new()),
        }
    }
}

/// Whether the heap buffer pass runs once a frame for each view heap a list
/// binds, not once for all of them, and a list holds each heap's table of
/// strides by its own key (`VICTORY_SWEEP_PER_HEAP=1`, from codec-d/cool_fox
/// c64fc9b4; off by default).
fn sweep_per_heap() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SWEEP_PER_HEAP").is_some_and(|v| v == "1"))
}

/// What the heap buffer pass keeps of a view heap, on the heap
/// ([`crate::descriptor::host::HostHeap`]), so that a heap made where one was
/// let go starts afresh (codec-d/cool_fox c64fc9b4).
#[derive(Default)]
pub(crate) struct BufferSweep {
    passes: u64,
    ranges: HeapRanges<std::sync::Arc<crate::shadow::Shadow>>,
    // Reused per-copy span map (avoids reallocating a 4096-entry map every frame).
    spans: crate::host::ByCopy<(std::sync::Arc<crate::shadow::Shadow>, u64, u64)>,
    // Last refresh frame and covered interval for throttled, unwatched copies.
    unwatched: std::collections::HashMap<u64, (u64, u64, u64)>,
}

impl<T> HeapRanges<T> {
    fn clear(&mut self) {
        for bucket in &mut self.by_part {
            for (slot, _) in bucket.drain(..) {
                if let Some(p) = self.pos.get_mut(slot as usize) {
                    *p = u32::MAX;
                }
            }
        }
    }

    #[cfg(test)]
    fn contains(&self, slot: u32) -> bool {
        self.pos.get(slot as usize).is_some_and(|&p| p != u32::MAX)
    }

    fn set(&mut self, slot: u32, range: Option<(T, u64, u64)>) {
        let idx = slot as usize;
        let bucket = &mut self.by_part[idx % (HEAP_ROUND as usize)];
        match range {
            None => {
                let Some(pos) = self.pos.get_mut(idx) else {
                    return;
                };
                if *pos == u32::MAX {
                    return;
                }
                let remove_at = *pos as usize;
                *pos = u32::MAX;
                bucket.swap_remove(remove_at);
                if let Some((moved_slot, _)) = bucket.get(remove_at) {
                    self.pos[*moved_slot as usize] = remove_at as u32;
                }
            }
            Some(val) => {
                if idx >= self.pos.len() {
                    self.pos.resize(idx + 1, u32::MAX);
                }
                let existing = self.pos[idx];
                if existing != u32::MAX {
                    bucket[existing as usize].1 = val;
                } else {
                    let at = bucket.len() as u32;
                    bucket.push((slot, val));
                    self.pos[idx] = at;
                }
            }
        }
    }

    /// Forgets the slots of one of `parts` parts
    /// (`HostHeap::buffer_slots_of`).
    fn forget_part(&mut self, part: u32, parts: u32) {
        if parts == HEAP_ROUND as u32 {
            let bucket = &mut self.by_part[part as usize];
            for (slot, _) in bucket.drain(..) {
                self.pos[slot as usize] = u32::MAX;
            }
            return;
        }
        for bucket in &mut self.by_part {
            let mut i = 0;
            while i < bucket.len() {
                let slot = bucket[i].0;
                if slot % parts == part {
                    self.pos[slot as usize] = u32::MAX;
                    bucket.swap_remove(i);
                    if let Some((moved_slot, _)) = bucket.get(i) {
                        self.pos[*moved_slot as usize] = i as u32;
                    }
                } else {
                    i += 1;
                }
            }
        }
    }

    fn ranges(&self) -> impl Iterator<Item = &(T, u64, u64)> {
        self.by_part.iter().flat_map(|b| b.iter().map(|(_, r)| r))
    }
}

#[cfg(test)]
mod heap_range_tests {
    use super::{HEAP_ROUND, HeapRanges};

    /// Round by round every slot is looked at again once, whatever was
    /// written between, and what a slot holds is what was found last.
    #[test]
    fn every_slot_is_looked_at_again_in_a_round() {
        const SLOTS: u32 = 1000;
        let mut ranges = HeapRanges::default();
        ranges.set(7, None);
        assert_eq!(ranges.ranges().count(), 0);
        for slot in (0..SLOTS).step_by(3) {
            ranges.set(slot, Some(((), 0, 1)));
        }
        let parts = HEAP_ROUND as u32;
        for pass in 1..=HEAP_ROUND {
            let part = (pass % HEAP_ROUND) as u32;
            ranges.forget_part(part, parts);
            for slot in (0..SLOTS).step_by(3).filter(|slot| slot % parts == part) {
                assert!(!ranges.contains(slot), "slot {slot} not forgotten");
                ranges.set(slot, Some(((), pass, pass)));
            }
            assert_eq!(ranges.ranges().count(), SLOTS.div_ceil(3) as usize);
        }
        assert!(ranges.ranges().all(|r| r.1 != 0), "a slot not looked at in a round");
        ranges.set(3, None);
        assert_eq!(ranges.ranges().count(), SLOTS.div_ceil(3) as usize - 1);
    }

    /// The spans of 4,400 copies from the ranges of 72,000 slots, as a pass
    /// makes them, by slot and from the table they were in. Run with
    /// `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn spans_of_a_pass() {
        use std::collections::HashMap;
        use std::sync::Arc;
        let copies: Vec<Arc<u64>> = (0..4400).map(Arc::new).collect();
        let (mut table, mut slots) = (HashMap::new(), HeapRanges::default());
        for slot in 0..72_000u32 {
            let copy = &copies[slot as usize * 7919 % 4400];
            table.insert(slot, (copy.clone(), u64::from(slot), u64::from(slot) + 64));
            slots.set(slot, Some((copy.clone(), u64::from(slot), u64::from(slot) + 64)));
        }
        fn join<S: std::hash::BuildHasher + Default>(ranges: &mut dyn Iterator<Item = &(Arc<u64>, u64, u64)>) -> usize {
            let mut spans: HashMap<usize, (Arc<u64>, u64, u64), S> = HashMap::default();
            for (copy, from, to) in ranges {
                let span = spans.entry(Arc::as_ptr(copy) as usize).or_insert_with(|| (copy.clone(), *from, *to));
                span.1 = span.1.min(*from);
                span.2 = span.2.max(*to);
            }
            spans.len()
        }
        let best = |f: &mut dyn FnMut() -> usize| {
            (0..30)
                .map(|_| {
                    let t = crate::clock::Instant::now();
                    assert_eq!(f(), 4400);
                    t.elapsed().as_secs_f64() * 1e3
                })
                .fold(f64::MAX, f64::min)
        };
        println!(
            "{:.2} ms from the table, {:.2} ms by slot",
            best(&mut || join::<std::hash::RandomState>(&mut table.values())),
            best(&mut || join::<std::hash::BuildHasherDefault<crate::host::AddressHash>>(&mut slots.ranges())),
        );
    }
}

/// Textures brought up to date for shaders that pick them by index
/// ([`State::heap_textures`]), the bytes of their memory, and the slots
/// still waiting.
pub(crate) static HEAP_TEXTURES: AtomicU64 = AtomicU64::new(0);
pub(crate) static HEAP_TEXTURE_BYTES: AtomicU64 = AtomicU64::new(0);
pub(crate) static HEAP_TEXTURES_WAITING: AtomicU64 = AtomicU64::new(0);
/// Passes that made no texture because the card had no room
/// (`crate::resource::room`), for the memory line.
pub(crate) static HEAP_TEXTURES_FULL: AtomicU64 = AtomicU64::new(0);

/// Frames after a whole upload of a texture picked by index at which its
/// memory is looked at again, each counted from the look before.
const RECHECK_FRAMES: [u64; 5] = [4, 12, 40, 120, 400];

/// Looks at uploaded textures picked by index that found the memory as it
/// was, and that found it changed (uploaded again), since the start.
pub(crate) static HEAP_TEXTURES_RECHECKED: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// Uploads of textures already on the card made while it had no room for
/// new ones, since the start.
pub(crate) static HEAP_TEXTURES_REUPLOADED_FULL: AtomicU64 = AtomicU64::new(0);

/// Whether a pass over the textures picked by index on a full card holds
/// back the slots that need a new host copy (`VICTORY_FULL_CARD_PASS=0`:
/// no, as before: they stay due, each pass looks at the same ones again
/// and stops at the 257th). Held back, such a slot is looked at again
/// after about four seconds or as soon as the card has room, and the pass
/// goes on to the slots behind it: the ones whose host copy exists and
/// only wants bringing up to date, and the ones whose memory went (letting
/// their host copies go is what makes room). What is uploaded while the
/// card has room is the same either way.
fn full_card_pass() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FULL_CARD_PASS").is_none_or(|v| v != "0"))
}

/// Whether a texture that has its host copy is still brought up to date
/// while the card has no room for new ones (`VICTORY_REUPLOAD_WHEN_FULL=0`:
/// no).
fn reupload_when_full() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_REUPLOAD_WHEN_FULL").is_none_or(|v| v != "0"))
}

/// Whether textures picked by index are looked at again after their upload
/// (`VICTORY_HEAP_RECHECK=0`: no).
fn heap_recheck() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_RECHECK").is_none_or(|v| v != "0"))
}
/// Times a placed texture's slot was passed over because its memory is not
/// mapped.
pub(crate) static HEAP_TEXTURES_SAME: AtomicU64 = AtomicU64::new(0);
pub(crate) static HEAP_TEXTURES_AWAY: AtomicU64 = AtomicU64::new(0);
/// Slots the pass found up to date already: their texture is uploaded by
/// the draws that read it through a table (it has a staging buffer).
pub(crate) static HEAP_TEXTURES_TABLED: AtomicU64 = AtomicU64::new(0);
/// The queue of textures picked by index at the last pass
/// (`TextureQueue::census`): slots in it, due, waiting for their memory,
/// uploaded in part, and the frames the oldest due one has waited.
pub(crate) static HEAP_TEXTURES_QUEUE: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// Since the start: looks at a slot uploaded in part that found no more of
/// its memory mapped; uploads of textures not all mapped; and of those,
/// the ones whose first page was not there (asked by the first page alone,
/// as before, they counted as not there at all).
pub(crate) static HEAP_TEXTURES_PARTLY: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Marks the last traced draw as not run on the host.
#[cfg(feature = "diagnostics")]
fn dropped(pipeline: usize) {
    crate::pipeline::note_drop(pipeline as This);
    if let Some(last) = FRAME.lock().unwrap_or_else(|e| e.into_inner()).last_mut() {
        last.push_str(" DROPPED");
    }
}

/// Dispatches run on the host so far, from the lists closed so far
/// (`crate::drawcount::ListDrawCounts`).
pub(crate) fn dispatched() -> u64 {
    crate::drawcount::TOTALS.dispatched.load(Ordering::Relaxed)
}

/// What a render target or depth view of the host is made from: the host
/// texture, and [`crate::descriptor::RtvRecord::key`].
type TargetKey = (usize, (usize, [u32; 7]));

/// The host address of a root view: its buffer's host copy, or for a
/// constant buffer not 256-byte aligned there (the console needs 16) a
/// copy in upload memory.
/// shortcut: a root view has no size; constant buffers are taken as 64 KiB
/// (cut at their buffer's end), other views as all that is left of their
/// buffer. (They were taken as 1 MiB: 1,452 of the 2,021 mesh vertex
/// streams of a cutscene frame reach further, and what lay past the first
/// megabyte was never brought up to date - meshes without bodies, exploded
/// triangles. `VICTORY_ROOT_VIEW_MB` sets a limit again.)
/// The bytes of `shadow` to bring up to date for a view without a length at
/// `address`: what is left of the streamed chunk the title placed there
/// (`crate::streamed::view_len`, issue #138; `VICTORY_ROOT_VIEW_CHUNK=0`,
/// or an address in no placed chunk: all that is left of the copy).
fn view_left(shadow: &crate::shadow::Shadow, address: u64) -> u64 {
    crate::streamed::view_len(address, shadow.left(address))
}

fn root_view(list: &HostList, address: u64, srv: bool) -> Option<u64> {
    static LIMIT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let limit = *LIMIT.get_or_init(|| {
        std::env::var("VICTORY_ROOT_VIEW_MB")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(u64::MAX, |mb| mb << 20)
    });
    let shadow = crate::shadow::find_root(address)?;
    let len = if srv { view_left(&shadow, address).min(limit) } else { shadow.left(address).min(1 << 16) };
    let gpu = shadow.gpu(address);
    if srv || gpu % 256 == 0 {
        shadow.refresh(list, address, len);
        #[cfg(feature = "diagnostics")]
        crate::book::root(gpu, len);
        return Some(gpu);
    }
    list.fill_scratch(address as *const u8, len)
}

macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

fn set(roots: &mut Vec<Root>, slot: u32, root: Root) {
    let slot = slot as usize;
    if roots.len() <= slot {
        roots.resize(slot + 1, Root::None);
    }
    roots[slot] = root;
}

/// The pass over the buffer views of `heap` that shaders pick by index
/// ([`State::heap_buffers`]): their host slots are made, and the host copies
/// they show are to be refreshed.
fn heap_buffer_pass(heap: &crate::descriptor::Heap, host: &crate::descriptor::host::HostHeap, frame: u64) -> Vec<crate::host::aside::Refresh> {
    let started = crate::clock::Instant::now();
    // Per host heap: the host copy and range each slot's buffer view
    // reads, kept from pass to pass. Only the slots written since the
    // last pass are looked at again (83,000 slots a pass otherwise, 0.1 s
    // at best); all of them every 16 passes, because a view of a
    // released resource goes stale without a write, and a slot written
    // before its memory had a host copy is only made then.
    let mut kept = host.buffer_sweep.lock().unwrap_or_else(|e| e.into_inner());
    let BufferSweep { passes, ranges, spans, unwatched } = &mut *kept;
    let changed = host.buffer_changes();
    let all = *passes == 0 || (*passes % HEAP_ROUND == 0 && !heap_spread());
    let mut slots = if all {
        ranges.clear();
        host.buffer_slots()
    } else if heap_spread() && *passes % heap_round_every() != 0 {
        // A pass without a part of the round (`VICTORY_HEAP_ROUND_EVERY`).
        #[cfg(feature = "diagnostics")]
        HEAP_SLOTS[0].fetch_add(changed.len() as u64, Ordering::Relaxed);
        changed
    } else if heap_spread() {
        // The written ones, and this pass's part of the others.
        let (part, parts) = (((*passes / heap_round_every()) % HEAP_ROUND) as u32, HEAP_ROUND as u32);
        ranges.forget_part(part, parts);
        let mut slots = host.buffer_slots_of::<{ HEAP_ROUND as u32 }>(part);
        #[cfg(feature = "diagnostics")]
        {
            HEAP_SLOTS[0].fetch_add(changed.len() as u64, Ordering::Relaxed);
            HEAP_SLOTS[1].fetch_add(slots.len() as u64, Ordering::Relaxed);
        }
        slots.extend(changed);
        slots
    } else {
        #[cfg(feature = "diagnostics")]
        HEAP_SLOTS[0].fetch_add(changed.len() as u64, Ordering::Relaxed);
        changed
    };
    // A slot at most once a pass (maren-halv/VIctory-Fast `79a92c7`).
    slots.sort_unstable();
    slots.dedup();
    #[cfg(feature = "diagnostics")]
    HEAP_SLOTS[2].fetch_add(slots.len() as u64, Ordering::Relaxed);
    *passes += 1;
    // Whether the device was there before the pass: a view that removes
    // it is named below.
    static GONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let alive = !GONE.load(Ordering::Relaxed) && crate::descriptor::host::device_removed().is_none();
    let mut unordered = Vec::new();
    /// The title's heap, for the threads that look.
    struct Shared<'a>(&'a crate::descriptor::Heap);
    // SAFETY: a heap is free-threaded (its methods are called by any thread of
    // the title's), and it lives until all of them have looked.
    unsafe impl Sync for Shared<'_> {}
    impl Shared<'_> {
        fn handle(&self, index: u32) -> Option<u64> {
            self.0.handle(index)
        }
    }
    let heap = Shared(heap);
    // What a slot of the title's shows: its copy and range, and whether it is
    // an unordered view.
    let look = |index: u32| {
        // A draw's table's: the draw brings what it reads up to date.
        if host.copied_tabled(index, frame) {
            #[cfg(feature = "diagnostics")]
            HEAP_SLOTS[3].fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let view = host.mirror_heap_pass(index, heap.handle(index)?)?;
        #[cfg(feature = "diagnostics")]
        HEAP_SLOTS[4].fetch_add(1, Ordering::Relaxed);
        // The copy the slot shows (`buffer_copy`), not the one the
        // view's range alone would find.
        let (shadow, address, len) = crate::descriptor::host::buffer_copy(&view)?;
        #[cfg(feature = "diagnostics")]
        if host.shows(index, &shadow.buffer) == Some(false) {
            HEAP_VIEWS_ELSEWHERE.fetch_add(1, Ordering::Relaxed);
        }
        let written = crate::picked::on() && view_kind(&view) == Some(ResourceType::Uav);
        Some(((shadow, address, address + len), written))
    };
    // Some slots at a time, on several threads.
    const AT_A_TIME: usize = 256;
    let parts: Vec<&[u32]> = slots.chunks(AT_A_TIME).collect();
    let found: Vec<std::sync::OnceLock<Vec<_>>> = parts.iter().map(|_| Default::default()).collect();
    crate::land::each_view(false, parts.len(), &|n| {
        let looked: Vec<_> = parts[n].iter().map(|&index| (index, look(index))).collect();
        // (After each piece while the device lives: a cheap query.)
        if alive
            && let Some(why) = crate::descriptor::host::device_removed()
            && !GONE.swap(true, Ordering::Relaxed)
        {
            let last: Vec<String> = parts[n]
                .iter()
                .filter_map(|&i| crate::descriptor::view(heap.handle(i)?).map(|v| format!("{i}: {v:?}")))
                .map(|s| s.chars().take(200).collect())
                .collect();
            tracing::error!(why, "the host device went while buffer views of the heap were made; perhaps one of: {last:#?}");
            crate::host::log_removal_context();
        }
        let _ = found[n].set(looked);
    });
    for (index, shows) in found.into_iter().filter_map(std::sync::OnceLock::into_inner).flatten() {
        let range = shows.map(|(range, written)| {
            if written {
                unordered.push(range.clone());
            }
            range
        });
        ranges.set(index, range);
    }
    if crate::picked::on() {
        crate::picked::shown(unordered, all);
    }
    #[cfg(feature = "diagnostics")]
    let looked = crate::clock::Instant::now();
    // Per host copy, the span its picked views cover.
    spans.clear();
    if spans.capacity() < 4096 {
        spans.reserve(4096 - spans.capacity());
    }
    let mut views = 0u32;
    let mut in_place_kept: Vec<(usize, std::sync::Arc<crate::shadow::Shadow>)> = Vec::new();
    // With `VICTORY_ARENA_GPU_ONLY` (issue #148) each view's own range is
    // named for the pager arena's guards: what the card may read, not the
    // span below, which also takes in what lies between the views. What is
    // refreshed is the same span either way.
    let name_views = crate::arena::gpu_only();
    for (shadow, from, to) in ranges.ranges() {
        views += 1;
        let key = std::sync::Arc::as_ptr(shadow) as usize;
        if shadow.in_place() {
            if !in_place_kept.iter().any(|(k, _)| *k == key) {
                in_place_kept.push((key, shadow.clone()));
            }
            continue;
        }
        if name_views {
            crate::arena::named(*from as usize, (*to - *from) as usize, crate::arena::Reader::HeapView);
        }
        let span = spans.entry(key).or_insert_with(|| (shadow.clone(), *from, *to));
        span.1 = span.1.min(*from);
        span.2 = span.2.max(*to);
    }
    let bytes: u64 = spans.values().map(|s| s.2 - s.1).sum();
    // Memory that is not write-watched is copied whole by every refresh.
    // It was once refreshed only every 120 frames (unmapped pages read
    // one by one cost 14 GB a frame in run 11, before they were
    // remembered): streamed geometry then drew from stale buffers, and
    // the garbage ended runs (the card stopped answering 14-90 frames
    // into the opening cutscene; with every frame it ran on). The pass
    // costs some 30 ms a frame this way.
    static EVERY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let every = *EVERY.get_or_init(|| {
        std::env::var("VICTORY_UNWATCHED_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(1)
    });
    let span_count = spans.len();
    let mut found = Vec::with_capacity(span_count + in_place_kept.len());
    if every > 1 {
        let mut next_unwatched = std::collections::HashMap::new();
        for (_, (shadow, from, to)) in spans.drain() {
            if shadow.unwatched() {
                let id = shadow.id();
                if let Some(&(last, low, high)) = unwatched.get(&id)
                    && frame >= last && frame - last < every && low <= from && to <= high
                {
                    next_unwatched.insert(id, (last, low, high));
                    continue;
                }
                next_unwatched.insert(id, (frame, from, to));
            }
            let end = to.min(from + shadow.left(from));
            found.push((shadow, from, end));
        }
        *unwatched = next_unwatched;
    } else {
        for (_, (shadow, from, to)) in spans.drain() {
            let end = to.min(from + shadow.left(from));
            found.push((shadow, from, end));
        }
    }
    for (_, shadow) in in_place_kept {
        found.push((shadow, 0, 0));
    }
    drop(kept);
    #[cfg(feature = "diagnostics")]
    let refreshed = crate::clock::Instant::now();
    crate::watch::look_at_holes();
    #[cfg(feature = "diagnostics")]
    for (sum, time) in HEAP_SPLIT.iter().zip([looked - started, refreshed - looked]) {
        sum.fetch_add(time.as_nanos() as u64, Ordering::Relaxed);
    }
    static LOGGED: AtomicU64 = AtomicU64::new(0);
    // The first pass and every growth of the set by half.
    let seen = LOGGED.load(Ordering::Relaxed);
    if u64::from(views) > seen + seen / 2 {
        LOGGED.store(u64::from(views), Ordering::Relaxed);
        tracing::info!(
            slots = slots.len(),
            views,
            copies = span_count,
            mb = bytes >> 20,
            ms = started.elapsed().as_millis(),
            "buffer views of the heap made ready for shaders that pick them by index"
        );
    }
    found
}

impl State {
    pub(crate) fn reset(&mut self, pipeline: This) {
        *self = State::default();
        self.pipeline = pipeline as usize;
    }

    /// The title's topology; console-only ones become host lists (see
    /// [`crate::primitive`]).
    pub(crate) fn set_topology(&mut self, list: &HostList, topology: u32) {
        self.topology = topology;
        self.topology_set = true;
        let host = match topology {
            RECTANGLES => 4,
            TRIANGLE_FAN | LINE_LOOP | QUADS | QUAD_STRIP => {
                once!(topology, "console topology drawn as a triangle list");
                4
            }
            t => t,
        };
        // SAFETY: an open list.
        unsafe {
            list.list
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY(host as i32))
        };
    }

    pub(crate) fn set_pipeline(&mut self, pipeline: This) {
        self.pipeline = pipeline as usize;
        // A pipeline set puts its own sample mask back on the four pixels of
        // the quad (larp-gpu's `State::set_pipeline`).
        self.quad_mask = None;
        self.quad_classed = None;
    }

    /// The title's quad sample mask ([`quad_mask`]): in place of the
    /// pipeline's sample mask until the next pipeline set. Kept only when it
    /// is honoured (`VICTORY_QUAD_MASK`); counted when asked.
    pub(crate) fn set_quad_mask(&mut self, mask: u64) {
        if quad_mask::on() {
            quad_mask::count(quad_mask::N::Set);
            if mask != u64::MAX {
                quad_mask::count(quad_mask::N::SetOther);
            }
        }
        if quad_mask::honoured() || quad_mask::on() {
            self.quad_mask = Some(mask);
            self.quad_classed = None;
        }
    }

    /// What the quad sample mask does to a draw with `p` ([`quad_mask::class`]).
    fn quad_class(&mut self, p: &HostPipeline) -> quad_mask::Quad {
        self.quad_class_by(std::ptr::from_ref(p) as usize, p.samples, p.sample_mask)
    }

    /// [`State::quad_class`] for the host pipeline at `key`, of `samples`
    /// samples and sample mask `sample_mask`.
    fn quad_class_by(&mut self, key: usize, samples: u32, sample_mask: u32) -> quad_mask::Quad {
        let Some(mask) = self.quad_mask else {
            return quad_mask::Quad::Whole;
        };
        // The mask and the pipeline's samples and sample mask say it all:
        // kept until the title sets either.
        if let Some((k, class)) = self.quad_classed
            && k == key
        {
            return class;
        }
        let class = quad_mask::class(mask, samples, sample_mask);
        self.quad_classed = Some((key, class));
        class
    }

    /// Whether a draw with the host pipeline `p` is not recorded: its quad
    /// sample mask enables no pixel and its first stage stores nothing
    /// (larp-gpu's `is_masked_out`). Neither a drop nor a draw.
    fn masked_out(&mut self, p: &HostPipeline) -> bool {
        if self.quad_mask.is_none() || !quad_mask::honoured() {
            return false;
        }
        let class = self.quad_class(p);
        let out = quad_mask::skipped(
            class,
            p.stages.first().is_some_and(|s| {
                let t = s.translated();
                t.stores || t.stores_images
            }),
        );
        if out && quad_mask::on() {
            quad_mask::count_pixels(0);
            quad_mask::count(quad_mask::N::Skipped);
        }
        out
    }

    /// The host pipeline a draw with `p`, the bound pipeline's, runs with:
    /// its quad mask variant (`crate::pipeline::quad_pipeline`) when the quad
    /// sample mask leaves out pixels of the quad, with their bits for its
    /// pixel stage ([`State::quad_bits`]); `p` itself otherwise, and while
    /// the variant is being made or when it cannot be (drawn whole, as
    /// without the mask). (larp-gpu's `State::quad_pipeline`.)
    fn quad_pipeline<'p>(&mut self, p: &'p HostPipeline) -> &'p HostPipeline {
        if self.quad_mask.is_none() {
            return p;
        }
        let quad_mask::Quad::Pixels(pixels, partial) = self.quad_class(p) else {
            return p;
        };
        let counted = quad_mask::on();
        if counted {
            quad_mask::count_pixels(pixels);
            if partial {
                quad_mask::count(quad_mask::N::Partial);
            }
        }
        let variant = if quad_mask::honoured() { crate::pipeline::quad_pipeline(self.pipeline as This) } else { None };
        match variant {
            // (the same geometry stage, or none, and kind as the draw was
            // checked for)
            Some(v) if v.rects == p.rects && v.mesh == p.mesh => {
                if counted {
                    quad_mask::count(quad_mask::N::Variant);
                }
                self.quad_bits = pixels;
                v
            }
            _ => {
                if counted {
                    quad_mask::count(quad_mask::N::Whole);
                }
                p
            }
        }
    }

    /// A host compute library bound its own pipeline, root signature and heaps.
    pub(crate) fn external_compute(&mut self) {
        self.host_pipeline = 0;
        self.clear_all_host_roots();
        self.host_heaps = [usize::MAX; 2];
        self.host_heaps_set = false;
    }

    /// A pass of ours in the middle of the list (hardware ray tracing's instance
    /// remap) set its own compute root signature and pipeline on the host list.
    pub(crate) fn clobber_compute(&mut self) {
        self.host_pipeline = 0;
        self.clear_host_roots(1);
    }

    #[inline]
    fn clear_host_roots(&mut self, domain: usize) {
        self.host_roots[domain] = 0;
        self.host_root_views[domain] = [(0, 0); 32];
        self.host_constants[domain] = [HostConstants::default(); 4];
    }

    #[inline]
    fn clear_all_host_roots(&mut self) {
        self.clear_host_roots(0);
        self.clear_host_roots(1);
    }

    #[inline]
    fn set_root_constants(&mut self, list: &HostList, compute: bool, param: u32, values: &[u32]) {
        let d = usize::from(compute);
        if values.len() <= 64 && bind_cache() {
            let slots = &mut self.host_constants[d];
            if let Some(entry) = slots.iter_mut().find(|e| e.param == param) {
                if entry.len as usize == values.len() && &entry.values[..values.len()] == values {
                    return;
                }
                entry.len = values.len() as u32;
                entry.values[..values.len()].copy_from_slice(values);
            } else {
                let slot = slots
                    .iter()
                    .position(|e| e.param == u32::MAX)
                    .unwrap_or((param as usize) & 3);
                slots[slot].param = param;
                slots[slot].len = values.len() as u32;
                slots[slot].values[..values.len()].copy_from_slice(values);
            }
        }
        // SAFETY: an open list; `values` covers the parameter.
        unsafe {
            if compute {
                list.list
                    .SetComputeRoot32BitConstants(param, values.len() as u32, values.as_ptr().cast(), 0);
            } else {
                list.list
                    .SetGraphicsRoot32BitConstants(param, values.len() as u32, values.as_ptr().cast(), 0);
            }
        }
    }

    #[inline]
    fn root_view_cached(&mut self, compute: bool, param: u32, tag: u8, val: u64) -> bool {
        if !bind_cache() || param >= 32 {
            return false;
        }
        let slot = &mut self.host_root_views[usize::from(compute)][param as usize];
        if *slot == (tag, val) {
            return true;
        }
        *slot = (tag, val);
        false
    }

    #[inline]
    fn set_root_cbv(&mut self, list: &HostList, compute: bool, param: u32, gpu: u64) {
        if self.root_view_cached(compute, param, 1, gpu) {
            return;
        }
        // SAFETY: an open list; the address is in live memory.
        unsafe {
            if compute {
                list.list.SetComputeRootConstantBufferView(param, gpu);
            } else {
                list.list.SetGraphicsRootConstantBufferView(param, gpu);
            }
        }
    }

    #[inline]
    fn set_root_srv(&mut self, list: &HostList, compute: bool, param: u32, gpu: u64) {
        if self.root_view_cached(compute, param, 2, gpu) {
            return;
        }
        // SAFETY: an open list; the address is in live memory.
        unsafe {
            if compute {
                list.list.SetComputeRootShaderResourceView(param, gpu);
            } else {
                list.list.SetGraphicsRootShaderResourceView(param, gpu);
            }
        }
    }

    #[inline]
    fn set_root_uav(&mut self, list: &HostList, compute: bool, param: u32, gpu: u64) {
        if self.root_view_cached(compute, param, 3, gpu) {
            return;
        }
        // SAFETY: an open list; the address is in a live buffer.
        unsafe {
            if compute {
                list.list.SetComputeRootUnorderedAccessView(param, gpu);
            } else {
                list.list.SetGraphicsRootUnorderedAccessView(param, gpu);
            }
        }
    }

    #[inline]
    fn set_root_table(&mut self, list: &HostList, compute: bool, param: u32, handle: D3D12_GPU_DESCRIPTOR_HANDLE) {
        if self.root_view_cached(compute, param, 4, handle.ptr) {
            return;
        }
        // SAFETY: an open list; the slot is in the bound view heap.
        unsafe {
            if compute {
                list.list.SetComputeRootDescriptorTable(param, handle);
            } else {
                list.list.SetGraphicsRootDescriptorTable(param, handle);
            }
        }
    }

    pub(crate) fn set_heaps(&mut self, heaps: &[This]) {
        self.heaps = [0; 2];
        for &h in heaps {
            if !h.is_null() {
                let samplers = crate::descriptor::heap(h).samplers();
                self.heaps[usize::from(samplers)] = h as usize;
            }
        }
    }

    fn roots(&mut self, compute: bool) -> &mut Vec<Root> {
        if compute {
            &mut self.compute
        } else {
            &mut self.graphics
        }
    }

    pub(crate) fn set_table(&mut self, compute: bool, slot: u32, handle: u64) {
        set(self.roots(compute), slot, Root::Table(handle));
    }

    pub(crate) fn set_view(&mut self, compute: bool, slot: u32, address: u64) {
        set(self.roots(compute), slot, Root::View(address));
    }

    pub(crate) fn set_constants(&mut self, compute: bool, slot: u32, values: &[u32], offset: u32) {
        let roots = self.roots(compute);
        let s = slot as usize;
        if !matches!(roots.get(s), Some(Root::Constants(_))) {
            set(roots, slot, Root::Constants(Vec::new()));
        }
        if let Root::Constants(c) = &mut roots[s] {
            let end = offset as usize + values.len();
            if c.len() < end {
                c.resize(end, 0);
            }
            c[offset as usize..end].copy_from_slice(values);
        }
    }

    pub(crate) fn set_vertex_buffers(&mut self, start: u32, views: &[VertexView]) {
        self.host_vb_valid = false;
        for (i, v) in views.iter().enumerate() {
            if let Some(slot) = self.vertex.get_mut(start as usize + i) {
                *slot = *v;
            }
        }
    }

    pub(crate) fn clear_vertex_buffers(&mut self, start: u32, count: u32) {
        self.host_vb_valid = false;
        for slot in self.vertex.iter_mut().skip(start as usize).take(count as usize) {
            *slot = VertexView::default();
        }
    }

    pub(crate) fn set_index_buffer(&mut self, view: Option<&IndexView>) {
        self.host_ib_valid = false;
        self.index = view.copied().unwrap_or_default();
    }

    /// Render targets and depth, set on the host list at once, unless it has
    /// the same ones already: the title sets the same targets again and
    /// again, each time a host view per target and a call of the driver
    /// (25,662 times in a frame of another fork). `VICTORY_BIND_CACHE=0`
    /// sets them every time.
    pub(crate) fn set_targets(&mut self, list: &HostList, handles: &[u64], depth: u64) {
        let Some(host) = crate::host::host() else {
            return;
        };
        self.target_handles.clear();
        self.target_handles.extend_from_slice(handles);
        // Another depth view: the draws decide again whether it is made
        // read-only ([`depth_read_pso`]).
        if depth != self.depth_handle {
            self.depth_read_only = false;
        }
        self.depth_handle = depth;
        self.targets_set = true;
        self.targets.clear();
        let mut views = Vec::with_capacity(handles.len());
        let mut keys = Vec::with_capacity(handles.len());
        for &h in handles {
            let Some(record) = crate::descriptor::rtv_record(h) else {
                once!(
                    handle = format_args!("{h:#x}"),
                    "render target without a recorded view"
                );
                continue;
            };
            let Some(texture) = crate::resource::host_resource(record.resource) else {
                // A typed null view (or a target without a host copy) still
                // takes its slot: left out, the next live target would move
                // into it and the pixel shader's outputs reach the wrong
                // targets.
                // shortcut: a view without a description or a format has no
                // null view to stand for it and is left out, as before.
                let null = record
                    .desc()
                    .filter(|d| d.Format.0 != 0 && d.ViewDimension.0 != 0);
                if let Some(desc) = null {
                    views.push((None, Some(desc)));
                    keys.push((0, record.key()));
                }
                continue;
            };
            self.targets.push(record.resource as usize);
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(record.resource);
            views.push((Some(texture), record.desc()));
            keys.push((texture.as_raw() as usize, record.key()));
        }
        self.depth = 0;
        self.depth_state = DEPTH_WRITE;
        self.depth_title_state = DEPTH_WRITE;
        self.depth_made_read_only = false;
        let dsv = crate::descriptor::dsv_record(depth).and_then(|record| {
            let texture = crate::resource::host_resource(record.resource)?;
            self.depth = record.resource as usize;
            let desc = record.depth_desc();
            self.depth_title_state = depth_state(texture, desc.as_ref());
            self.depth_made_read_only = self.depth_read_only && self.depth_title_state == DEPTH_WRITE && desc.is_some();
            self.depth_state = if self.depth_made_read_only { DEPTH_READ } else { self.depth_title_state };
            if crate::resource::depth_and_unordered(record.resource) {
                crate::resource::DEPTH_UNORDERED[1].fetch_add(1, Ordering::Relaxed);
            }
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(record.resource);
            Some((texture, record))
        });
        // (A read-only view of ours tells itself apart by the pointer's low
        // bit, which a texture's never has.)
        let read_only = self.depth_made_read_only;
        let now = (
            keys,
            dsv.as_ref()
                .map(|(texture, record)| (texture.as_raw() as usize | usize::from(read_only), record.key())),
        );
        if bind_cache() && self.host_targets.as_ref() == Some(&now) {
            return;
        }
        self.host_targets = Some(now);
        // The list names the bound textures from here on, drawn into or not:
        // a target the title binds, then replaces and releases before the
        // list is submitted would otherwise go with its last reference while
        // the list still names it (`prepare_for` keeps them only when a draw
        // comes). Kept until the list is reset (trustno1-coder PR #2542).
        for texture in views.iter().filter_map(|(texture, _)| *texture) {
            list.keep(texture);
        }
        if let Some((texture, _)) = &dsv {
            list.keep(*texture);
        }
        let rtvs: Vec<_> = views.iter().map(|(texture, desc)| host.rtv(*texture, desc.as_ref())).collect();
        let dsv = dsv.map(|(texture, record)| {
            let desc = record.depth_desc();
            let desc = if read_only { desc.map(|d| read_only_view(texture, d)) } else { desc };
            host.dsv(texture, desc.as_ref())
        });
        #[cfg(feature = "diagnostics")]
        state_call(0);
        // SAFETY: an open list; the views were just made.
        unsafe {
            list.list.OMSetRenderTargets(
                rtvs.len() as u32,
                (!rtvs.is_empty()).then_some(rtvs.as_ptr()),
                false,
                dsv.as_ref().map(std::ptr::from_ref),
            )
        };
    }

    /// Viewports, scissors, the blend factor and the stencil reference: set
    /// on the host list at once, and kept for [`State::replay`].
    pub(crate) fn set_viewports(&mut self, list: &HostList, viewports: &[D3D12_VIEWPORT]) {
        #[cfg(feature = "diagnostics")]
        if let Some(v) = viewports.first() {
            crate::host::spans::viewport(v.Width as u32, v.Height as u32);
        }
        self.viewports.clear();
        self.viewports.extend_from_slice(viewports);
        crate::draw::viewports(list, viewports);
    }

    pub(crate) fn set_scissors(&mut self, list: &HostList, rects: &[RECT]) {
        self.scissors.clear();
        self.scissors.extend_from_slice(rects);
        if scissor_test() {
            // The experiment: every rectangle the title sets is widened to
            // the largest target there is, so nothing is cut by one. What
            // the listing shows (`op_text`) stays the title's own.
            let full = RECT {
                left: 0,
                top: 0,
                right: 16384,
                bottom: 16384,
            };
            crate::draw::scissors(list, &vec![full; rects.len()]);
            return;
        }
        crate::draw::scissors(list, rects);
    }

    pub(crate) fn set_blend_factor(&mut self, list: &HostList, factor: Option<&[f32; 4]>) {
        self.blend = factor.copied();
        crate::draw::blend_factor(list, factor);
    }

    pub(crate) fn set_stencil_ref(&mut self, list: &HostList, reference: u32) {
        self.stencil = Some(reference);
        crate::draw::stencil_ref(list, reference);
    }

    pub(crate) fn set_depth_bounds(&mut self, list: &HostList, min: f32, max: f32) {
        self.depth_bounds = Some([min, max]);
        crate::draw::depth_bounds(list, min, max);
    }

    /// `list` is a new host list that continues the title's list (it was
    /// cut at a wait for a memory value, `crate::list::cut`): a new host
    /// list has nothing set, so what the title set so far is set again.
    /// The pipeline, the root signatures and the heaps are set by the next
    /// draw or dispatch (`bind`, which is told here that the host list has
    /// none); root arguments, vertex and index buffers are set by every
    /// draw anyway. The dynamic descriptor slots and the tables made in
    /// them stay: the parts before the cut have not run yet, and they are
    /// given back when the title's list is reset.
    /// shortcut: the render target views are made again from the handles'
    /// descriptors as they are now, not as they were when the title set
    /// the targets (a descriptor rewritten in between names another view).
    pub(crate) fn replay(&mut self, list: &HostList) {
        self.part = self.part.wrapping_add(1);
        self.host_pipeline = 0;
        self.clear_all_host_roots();
        self.host_vb_valid = false;
        self.host_ib_valid = false;
        self.host_heaps = [0; 2];
        self.host_heaps_set = false;
        if self.topology_set {
            self.set_topology(list, self.topology);
        }
        self.host_targets = None;
        if self.targets_set {
            let handles = std::mem::take(&mut self.target_handles);
            self.set_targets(list, &handles, self.depth_handle);
        }
        if !self.viewports.is_empty() {
            crate::draw::viewports(list, &self.viewports);
        }
        if !self.scissors.is_empty() {
            let rects = std::mem::take(&mut self.scissors);
            self.set_scissors(list, &rects);
        }
        if let Some(factor) = self.blend {
            crate::draw::blend_factor(list, Some(&factor));
        }
        if let Some(reference) = self.stencil {
            crate::draw::stencil_ref(list, reference);
        }
        if let Some([min, max]) = self.depth_bounds {
            crate::draw::depth_bounds(list, min, max);
        }
    }

    /// The user-data value of a root argument, as translated shaders read
    /// it: a table's byte offset in its heap, a constant's value.
    fn user_value(&self, compute: bool, slot: u8, root: RootType, dword: u32) -> u32 {
        match (self.roots_ref(compute).get(usize::from(slot)), root) {
            (Some(Root::Table(handle)), RootType::Table) => match self.heap_of(*handle) {
                Some(heap) => (handle - heap.start) as u32,
                None => {
                    once!(
                        handle = format_args!("{handle:#x}"),
                        "descriptor table outside the bound heaps"
                    );
                    0
                }
            },
            (Some(Root::Constants(c)), RootType::Constants) => {
                c.get(dword as usize).copied().unwrap_or(0)
            }
            // The host's own ([`Self::host_word`]): no root argument.
            (_, RootType::Other(_)) => 0,
            _ => {
                once!(
                    slot,
                    ?root,
                    "a shader reads a root argument the title did not set"
                );
                0
            }
        }
    }

    /// A user-data dword the host computes for a translated shader
    /// (`victory_shader::emit::USER_MEMORY_BASE`, `USER_VIEW_ADDRESS`).
    fn host_word(
        &self,
        compute: bool,
        kind: u32,
        slot: u8,
        dword: u32,
        memory: Option<&crate::memory::Ready>,
    ) -> u32 {
        use victory_shader::emit::{USER_MEMORY_BASE, USER_ROOT_ADDRESS, USER_VIEW_ADDRESS, USER_VIEW_BIAS};
        if kind == USER_MEMORY_BASE {
            return memory.map_or(0, |m| m.base);
        }
        // The pixels of the quad the draw's quad sample mask enables, for a
        // quad mask variant's pixel stage ([`State::quad_pipeline`]).
        if kind == victory_shader::emit::USER_QUAD_MASK {
            return self.quad_bits;
        }
        // All of every group, unless the dispatch says otherwise.
        if kind == victory_shader::emit::USER_DISPATCH_THREADS_X {
            return 0;
        }
        if kind == USER_ROOT_ADDRESS || kind == USER_ROOT_ADDRESS + 1 {
            return match self.roots_ref(compute).get(usize::from(slot)) {
                Some(&Root::View(address)) if kind == USER_ROOT_ADDRESS => address as u32,
                Some(&Root::View(address)) => (address >> 32) as u32,
                _ => 0,
            };
        }
        if kind == USER_VIEW_BIAS {
            // The view begins on 16 bytes of the copy the address finds
            // (`root_uav`, `root_srv_table`).
            // shortcut: found again here, not taken from the list's slot.
            return match self.roots_ref(compute).get(usize::from(slot)) {
                Some(&Root::View(address)) => crate::shadow::find(address, 1).map_or(0, |s| {
                    // SAFETY: a live buffer.
                    let base = unsafe { s.buffer.GetGPUVirtualAddress() };
                    ((s.gpu(address) - base) & 15) as u32
                }),
                _ => 0,
            };
        }
        if kind != USER_VIEW_ADDRESS && kind != USER_VIEW_ADDRESS + 1 {
            once!(kind, "a shader reads a host value this build does not know");
            return 0;
        }
        let address = self.view_address(compute, slot, dword);
        if address == 0 {
            // The first few say what lies there instead.
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
                let view = match self.roots_ref(compute).get(usize::from(slot)) {
                    Some(&Root::Table(table)) => crate::descriptor::view(table + u64::from(dword) * 4),
                    _ => None,
                };
                tracing::warn!(slot, dword, ?view, "a shader takes the address of a buffer view that is not there: it reads 0");
            }
        }
        if kind == USER_VIEW_ADDRESS {
            address as u32
        } else {
            (address >> 32) as u32
        }
    }

    /// The title address the view at dword `dword` of the table in root
    /// slot `slot` starts at, 0 without one.
    fn view_address(&self, compute: bool, slot: u8, dword: u32) -> u64 {
        match self.roots_ref(compute).get(usize::from(slot)) {
            Some(&Root::Table(table)) => crate::descriptor::view(table + u64::from(dword) * 4)
                .and_then(|view| crate::descriptor::host::view_address(&view))
                .unwrap_or(0),
            _ => 0,
        }
    }

    /// For a shader that reads title memory by address
    /// ([`crate::memory`]): its directory, fault notes and view slots,
    /// with the pages made ready of the root views the list has set and of
    /// the views whose addresses it takes (`t`: the ray-tracing structures
    /// it walks).
    fn memory_ready(
        &self,
        list: &HostList,
        t: &crate::pipeline::Translated,
        compute: bool,
        use_: crate::memory::Use,
    ) -> Option<crate::memory::Ready> {
        let heap = match self.heaps[0] {
            0 => None,
            h => crate::descriptor::heap(h as This).host(),
        }?;
        let (mut addresses, mut constants) = (Vec::new(), Vec::new());
        // (What it may write: its root views of unordered access.)
        let written: Vec<u64> = t
            .used
            .iter()
            .filter(|u| u.kind == ResourceType::Uav && u.root == RootType::Descriptor)
            .filter_map(|u| match self.roots_ref(compute).get(usize::from(u.slot)) {
                Some(&Root::View(address)) => Some(address),
                _ => None,
            })
            .collect();
        for root in self.roots_ref(compute) {
            match root {
                // (Of a program that only walks structures, the structures'
                // views below: its root views are constants and tables.)
                Root::View(address) if use_ != crate::memory::Use::Reads => addresses.push(*address),
                Root::Constants(values) => constants.extend_from_slice(values),
                _ => {}
            }
        }
        for u in &t.host.user_data {
            if u.root == RootType::Other(victory_shader::emit::USER_VIEW_ADDRESS) {
                addresses.push(self.view_address(compute, u.slot, u.dword));
            }
        }
        crate::memory::ready(list, heap, &addresses, &written, &constants, use_, t.threads)
    }

    /// Where `p` is the title's hair resolve, the tables of the hair's
    /// colours it is about to read (`crate::hairtables`).
    fn note_hair_tables(&self, p: &HostPipeline) {
        if !p.stages.first().is_some_and(|s| crate::hairtables::resolves(&s.shader.hash)) {
            return;
        }
        if let Some(&Root::Table(first)) = self.compute.first() {
            crate::hairtables::note(crate::hairtables::VIEWS_AT.map(|at| {
                self.heap_of(first + at).and_then(|_| crate::descriptor::view(first + at))
            }));
        }
    }

    /// The bound heap holding `handle`.
    fn heap_of(&self, handle: u64) -> Option<&'static crate::descriptor::Heap> {
        self.heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| h.index(handle).is_some())
    }

    /// Brings the host list up to date for a draw ([`Prepare`]).
    fn prepare(&mut self, list: &HostList, indexed: bool) -> Prepare {
        self.prepare_for(list, indexed, false)
    }

    /// As [`State::prepare`], for draws (`mesh` false) or mesh dispatches.
    fn prepare_for(&mut self, list: &HostList, indexed: bool, mesh: bool) -> Prepare {
        match self.prepare_with(list, indexed, mesh) {
            Some(true) => Prepare::Ready,
            Some(false) => Prepare::Dropped,
            None => Prepare::MaskedOut,
        }
    }

    /// [`State::prepare_for`]: whether ready, or `None` if not recorded
    /// ([`Prepare::MaskedOut`]).
    fn prepare_with(&mut self, list: &HostList, indexed: bool, mesh: bool) -> Option<bool> {
        #[cfg(feature = "diagnostics")]
        if crate::pipeline::is_skipped(self.pipeline as This) {
            return Some(false);
        }
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return Some(false);
        };
        if self.masked_out(p) {
            return None;
        }
        if p.compute || p.mesh != mesh {
            once!(mesh, "a draw or mesh dispatch with another kind of pipeline");
            return Some(false);
        }
        if p.rects && self.topology != RECTANGLES {
            // Its geometry stage would turn each triangle into a rectangle.
            once!("a rectangle pipeline drawn with another topology");
        }
        // Skin reads probe images only rays fill: the stand-in's light goes
        // there first, with our heap, root signature and pipeline set
        // (`crate::ambient::skin_draw`), which the bind sets back.
        if p.stages.iter().any(|s| s.shader.skin)
            && crate::ambient::skin_fill()
            && crate::ambient::on()
            && self.skin(list, p)
        {
            self.external_compute();
        }
        // Its quad mask variant where the title's quad sample mask leaves out
        // pixels ([`quad_mask`]).
        let p = self.quad_pipeline(p);
        if !self.bind(list, p, false) {
            return Some(false);
        }
        // A draw that writes no depth and reads the texture it tests: the
        // title's depth view made read-only, kept so until a draw writes.
        if depth_read_pso() && self.depth != 0 {
            let candidate = self.depth_title_state == DEPTH_WRITE && !p.writes_depth;
            let read = TESTED_DEPTH.get().1;
            let want = candidate && (read || self.depth_read_only);
            if want != self.depth_read_only {
                self.depth_read_only = want;
                let handles = std::mem::take(&mut self.target_handles);
                self.set_targets(list, &handles, self.depth_handle);
            }
        }
        let l = &list.list;
        let epoch = list.epoch();
        let cache = bind_cache();
        // Vertex buffers the input layout reads.
        if p.slots != 0 && !(cache && self.host_vb_valid && self.host_vb_mask == p.slots && self.host_vb_epoch == epoch) {
            let mut views = [D3D12_VERTEX_BUFFER_VIEW::default(); 32];
            let count = (u32::BITS - p.slots.leading_zeros()) as usize;
            let mut slots = p.slots;
            while slots != 0 {
                let slot = slots.trailing_zeros() as usize;
                slots &= slots - 1;
                let v = self.vertex[slot];
                if v.address == 0 || v.size == 0 {
                    continue;
                }
                if let Some((gpu, left)) =
                    crate::shadow::with_in_place(v.address, u64::from(v.size), |_, _, _, gpu, left| (gpu, left))
                {
                    views[slot] = D3D12_VERTEX_BUFFER_VIEW {
                        BufferLocation: gpu,
                        SizeInBytes: v.size.min(u32::try_from(left).unwrap_or(u32::MAX)),
                        StrideInBytes: v.stride,
                    };
                    continue;
                }
                let Some(shadow) = crate::shadow::find_any(v.address, u64::from(v.size)) else {
                    continue;
                };
                shadow.refresh(list, v.address, u64::from(v.size));
                views[slot] = D3D12_VERTEX_BUFFER_VIEW {
                    BufferLocation: shadow.gpu(v.address),
                    SizeInBytes: v.size.min(u32::try_from(shadow.left(v.address)).unwrap_or(u32::MAX)),
                    StrideInBytes: v.stride,
                };
            }
            // SAFETY: an open list; the views name live host buffers.
            unsafe {
                l.IASetVertexBuffers(0, Some(&views[..count]));
            }
            self.host_vb_valid = true;
            self.host_vb_mask = p.slots;
            self.host_vb_epoch = epoch;
        }
        if indexed && !(cache && self.host_ib_valid && self.host_ib_epoch == epoch) {
            let v = self.index;
            let (gpu, left) = if let Some(hit) =
                crate::shadow::with_in_place(v.address, u64::from(v.size), |_, _, _, gpu, left| (gpu, left))
            {
                hit
            } else {
                let Some(shadow) = crate::shadow::find_any(v.address, u64::from(v.size)) else {
                    return Some(false);
                };
                shadow.refresh(list, v.address, u64::from(v.size));
                (shadow.gpu(v.address), shadow.left(v.address))
            };
            let view = D3D12_INDEX_BUFFER_VIEW {
                BufferLocation: gpu,
                SizeInBytes: v.size.min(u32::try_from(left).unwrap_or(u32::MAX)),
                Format: DXGI_FORMAT(v.format as i32),
            };
            // SAFETY: an open list; the view names a live host buffer.
            unsafe { l.IASetIndexBuffer(Some(&view)) };
            self.host_ib_valid = true;
            self.host_ib_epoch = epoch;
        }
        const RENDER_TARGET: u32 = 0x4;
        for &t in &self.targets {
            list.target_written(t as This);
            crate::list::ensure_state(list, t as This, RENDER_TARGET);
        }
        if self.depth != 0 {
            // A depth texture shaders also write: what they wrote, first.
            list.twin_use(self.depth as This, false, true);
            // A view that writes neither plane keeps the texture readable:
            // the depth read state, together with the shader read states
            // if this draw's shaders read the same texture (the write state
            // put it out of the state those views need, and a move to it
            // and back for every such draw).
            let state = if self.depth_state == DEPTH_READ {
                let (tested, read) = TESTED_DEPTH.get();
                // (A view made read-only for draws that read the texture
                // keeps both states for those between that do not.)
                if (read && tested == self.depth) || self.depth_made_read_only {
                    DEPTH_READ | SHADER_RESOURCE
                } else {
                    DEPTH_READ
                }
            } else {
                DEPTH_WRITE
            };
            crate::list::ensure_state(list, self.depth as This, state);
        }
        Some(true)
    }

    /// A descriptor a shader reads through a table: its host slot made if
    /// it changed, constant data copied, textures made readable.
    /// What draws and dispatches share: heaps, our root signature, the
    /// pipeline, and per stage the user data, root views and the
    /// descriptors its tables hold.
    /// False if the draw or dispatch must not run: a root SRV it reads
    /// could not be given a view.
    pub(crate) fn bind(&mut self, list: &HostList, p: &HostPipeline, compute: bool) -> bool {
        parts!(parts);
        // A pass of ours since the last draw (a depth plane drawn for a
        // copy's use): the title's targets, viewports and the rest again.
        if list.take_title_state_lost() {
            self.replay(list);
        }
        let l = &list.list;
        // Textures picked by index, before anything asks for them.
        self.early_textures(list, p, compute);
        if crate::host::walls_trace() {
            self.walls_census(p, compute);
        }
        // A list without a view heap: one of the title's for the views the
        // host itself puts into heap slots.
        if self.heaps[0] == 0
            && p.stages.iter().any(|s| !s.root_uavs.is_empty() || !s.root_srvs.is_empty())
            && let Some(heap) = crate::descriptor::lent_heap()
        {
            once!("a dispatch without a view heap that needs one gets the title's");
            self.heaps[0] = heap;
        }
        // Heaps first: a root signature with directly indexed heaps must be
        // set after them, with both a view heap and a sampler heap bound.
        // (`VICTORY_FALLBACK_HEAPS=1`, codec-d/cool_fox 641835a4: a host
        // heap of one slot for one the title did not set; else only those it
        // set, as before.)
        let fallback = crate::host::fallback_heaps();
        if (fallback && !self.host_heaps_set) || self.host_heaps != self.heaps {
            let mut view_heap: Option<ID3D12DescriptorHeap> = None;
            let mut sampler_heap: Option<ID3D12DescriptorHeap> = None;
            for &h in &self.heaps {
                if h == 0 {
                    continue;
                }
                let title_heap = crate::descriptor::heap(h as This);
                if let Some(host_heap) = title_heap.host() {
                    if title_heap.samplers() {
                        sampler_heap = Some(host_heap.heap.clone());
                    } else {
                        view_heap = Some(host_heap.heap.clone());
                    }
                }
            }
            if fallback && view_heap.is_none() {
                view_heap = crate::host::host().and_then(|h| h.fallback_view_heap().cloned());
            }
            if fallback && sampler_heap.is_none() {
                sampler_heap = crate::host::host().and_then(|h| h.fallback_sampler_heap().cloned());
            }
            let mut heaps = [None, None];
            let mut count = 0;
            for heap in [view_heap, sampler_heap].into_iter().flatten() {
                list.keep(&heap);
                heaps[count] = Some(heap);
                count += 1;
            }
            if count != 0 {
                #[cfg(feature = "diagnostics")]
                state_call(1);
                // SAFETY: an open list and shader-visible heaps.
                unsafe { l.SetDescriptorHeaps(&heaps[..count]) };
            }
            self.host_heaps = self.heaps;
            self.host_heaps_set = true;
            self.clear_all_host_roots();
        }
        // The depth target a draw only tests, for the views of it that the
        // draw's shaders read (`readable`).
        let tested = if !compute
            && (self.depth_state == DEPTH_READ
                || (depth_read_pso() && self.depth_title_state == DEPTH_WRITE && !p.writes_depth))
        {
            self.depth
        } else {
            0
        };
        TESTED_DEPTH.set((tested, false));
        let root = p.root.as_raw() as usize;
        let domain = usize::from(compute);
        if self.host_roots[domain] != root {
            #[cfg(feature = "diagnostics")]
            state_call(2);
            // SAFETY: an open list and a live root signature.
            unsafe {
                if compute {
                    l.SetComputeRootSignature(&p.root);
                } else {
                    l.SetGraphicsRootSignature(&p.root);
                }
            }
            self.clear_host_roots(domain);
            self.host_roots[domain] = root;
        }
        // By host object: a title pipeline released and another made at its
        // address is another host pipeline (the list keeps the old one).
        if self.host_pipeline != p.pso.as_raw() as usize {
            #[cfg(feature = "diagnostics")]
            state_call(3);
            // SAFETY: an open list and a live pipeline.
            unsafe { l.SetPipelineState(&p.pso) };
            self.host_pipeline = p.pso.as_raw() as usize;
            // The title may release the pipeline before it submits the list.
            list.bind_pipeline(&p.name, &p.pso, &p.root);
        }
        part!(parts, BIND_SETUP);
        for stage in &p.stages {
            let t = stage.translated();
            STORES.set(t.stores);
            if t.stores && crate::picked::on() && crate::picked::picks(&stage.shader, &t.picks) {
                crate::picked::runs_in(list);
            }
            let made = self.tables(list, &t.tables, &t.host.half_views, compute);
            part!(parts, BIND_TABLES);
            STORES.set(true);
            // A depth plane this draw reads was drawn just now
            // (`HostList::twin_use`): our pass took the pipeline, root
            // signature, targets and the rest that were set above. The
            // title's again, and bound from the start (the plane is up to
            // date then, and nothing draws it again).
            if list.take_title_state_lost() && !self.rebinding {
                self.replay(list);
                self.rebinding = true;
                let bound = self.bind(list, p, compute);
                self.rebinding = false;
                return bound;
            }
            if made.iter().any(|m| m.1 == u32::MAX) {
                once!("a draw whose descriptor table found no free slots is dropped");
                return false;
            }
            if stage.shader.ambient.is_some() || stage.shader.probe.is_some() {
                self.ambient_tables.clear();
                self.ambient_tables.extend(made.iter().copied());
            }
            // What the shader stores through root views and raw addresses is
            // copied back into title memory afterwards.
            let writes = (t.stores || !write_skip())
                && !crate::pipeline::builder_quarantined(self.pipeline as This);
            // Title memory by address: what the shader finds it by.
            let memory = if t.host.root_srvs.contains(&victory_shader::emit::SLOT_MEMORY) {
                // Only through a store by address: what it stores through
                // views is declared with them.
                let use_ = if crate::pipeline::is_builder(self.pipeline as This) || writes && t.stores_by_address {
                    crate::memory::Use::Builds { back: writes }
                } else {
                    crate::memory::Use::Reads
                };
                let Some(ready) = self.memory_ready(list, t, compute, use_) else {
                    once!("a shader that reads title memory by address without a view heap to hold its views: the draw is dropped");
                    return false;
                };
                Some(ready)
            } else {
                None
            };
            part!(parts, BIND_MEMORY);
            if let Some((param, dwords)) = stage.user_data {
                // (A root signature holds 64 dwords.)
                let mut room = [0u32; 64];
                let mut more = Vec::new();
                let values: &mut [u32] = match room.get_mut(..dwords as usize) {
                    Some(values) => values,
                    None => {
                        more.resize(dwords as usize, 0);
                        &mut more
                    }
                };
                for u in &t.host.user_data {
                    if let RootType::Other(kind) = u.root {
                        values[u.index as usize] =
                            self.host_word(compute, kind, u.slot, u.dword, memory.as_ref());
                        continue;
                    }
                    let fresh = made
                        .iter()
                        .find(|m| m.0 == u.slot && u.root == RootType::Table);
                    values[u.index as usize] = match fresh {
                        Some(&(_, offset)) => offset,
                        None => self.user_value(compute, u.slot, u.root, u.dword),
                    };
                }
                #[cfg(feature = "diagnostics")]
                {
                    self.user.clear();
                    self.user.extend_from_slice(values);
                }
                self.set_root_constants(list, compute, param, values);
            }
            part!(parts, BIND_CONSTANTS);
            for (views, srv) in [(&stage.root_cbvs, false), (&stage.root_srvs, true)] {
                for &(slot, param) in views {
                    if srv && slot == victory_shader::emit::SLOT_MEMORY {
                        // Ours: the directory of title memory by address.
                        if let Some(m) = &memory {
                            self.set_root_srv(list, compute, param, m.directory);
                        }
                        continue;
                    }
                    if srv && slot == victory_shader::emit::SLOT_STRIDES {
                        // Ours, not the title's: the shader picks buffers
                        // from the view heap by an index it computes.
                        match self.heap_buffers(list) {
                            Some(gpu) => self.set_root_srv(list, compute, param, gpu),
                            None => {
                                once!("a shader picks buffers from a view heap that is not set");
                                #[cfg(feature = "diagnostics")]
                                crate::rootgap::count(crate::rootgap::Gap::StridesNoHeap, slot, &stage.shader.hash);
                            }
                        }
                        continue;
                    }
                    if srv && (victory_shader::emit::SLOT_TLAS_BASE..=victory_shader::emit::SLOT_TLAS_MAX).contains(&slot)
                    {
                        // Ours: the host top level of a lifted ray query, built
                        // at the title address that the table's entry names.
                        let console_va = t
                            .host
                            .tlas_srvs
                            .iter()
                            .find(|&&(s, _, _)| s == slot)
                            .map_or(0, |&(_, table_slot, table_dword)| self.view_address(compute, table_slot, table_dword));
                        // (Kept alive on the list; an empty structure of ours when none is built there.)
                        let gpu = crate::hwrt::tlas_gpu_va(list, console_va);
                        if gpu != 0 {
                            self.set_root_srv(list, compute, param, gpu);
                        } else {
                            once!(slot, "a program with a lifted ray query runs without the host's ray-tracing structures");
                        }
                        continue;
                    }
                    let tabled = srv && crate::pipeline::host::bounded_root_srvs();
                    let Some(&Root::View(address)) = self.roots_ref(compute).get(usize::from(slot))
                    else {
                        once!(slot, "a shader reads a root view the title did not set");
                        #[cfg(feature = "diagnostics")]
                        if !srv {
                            crate::rootgap::count(crate::rootgap::Gap::CbvUnset, slot, &stage.shader.hash);
                        }
                        // A table left unset is undefined: a null view.
                        if tabled && !self.root_srv_table(list, None, param, compute, false) {
                            return false;
                        }
                        continue;
                    };
                    // The shader adds the bytes a raw view begins early by.
                    let biased = srv
                        && t.host.user_data.iter().any(|u| {
                            u.slot == slot
                                && u.root == RootType::Other(victory_shader::emit::USER_VIEW_BIAS)
                        });
                    if tabled {
                        if !self.root_srv_table(list, Some(address), param, compute, biased) {
                            return false;
                        }
                        continue;
                    }
                    let Some(mut gpu) = root_view(list, address, srv) else {
                        #[cfg(feature = "diagnostics")]
                        if !srv {
                            crate::rootgap::count(crate::rootgap::Gap::CbvNoCopy, slot, &stage.shader.hash);
                        }
                        continue;
                    };
                    if biased {
                        gpu -= u64::from(self.host_word(
                            compute,
                            victory_shader::emit::USER_VIEW_BIAS,
                            slot,
                            0,
                            None,
                        ));
                    }
                    if srv {
                        self.set_root_srv(list, compute, param, gpu);
                    } else {
                        self.set_root_cbv(list, compute, param, gpu);
                    }
                }
            }
            part!(parts, BIND_VIEWS);
            for &(slot, param) in &stage.root_uavs {
                if slot == victory_shader::emit::SLOT_FAULTS {
                    // Ours: where shaders note the pages they found empty.
                    if let Some(m) = &memory {
                        self.set_root_uav(list, compute, param, m.faults);
                    }
                    continue;
                }
                let address = match self.roots_ref(compute).get(usize::from(slot)) {
                    Some(&Root::View(address)) => Some(address),
                    _ => {
                        once!(slot, "a shader writes through a root view the title did not set");
                        None
                    }
                };
                if !self.root_uav(list, address, param, compute, writes) {
                    return false;
                }
            }
            part!(parts, BIND_UAVS);
        }
        // Depth textures it writes through unordered access: their colour
        // twins hold what they lack from here on.
        list.twins_written();
        part!(parts, BIND_END);
        true
    }

    /// Binds a root UAV: a raw unordered access view of the title buffer's
    /// host copy from `address` on, as a one-view table (a null view
    /// without an address, without a host copy shaders can write, or at an
    /// address not on 16 bytes), or as a root descriptor with
    /// `VICTORY_ROOT_SRV_DIRECT=1` (the dispatch is dropped then if there
    /// is nothing to bind). With `writes`, what the shader stored is copied
    /// back into title memory when the list has run. False if the draw
    /// must be dropped.
    /// shortcut: a root view has no size: the view, the refresh and the
    /// copy back cover all that is left of the title's buffer
    /// (`VICTORY_ROOT_UAV_MB` sets a limit for all three).
    fn root_uav(
        &mut self,
        list: &HostList,
        address: Option<u64>,
        param: u32,
        compute: bool,
        writes: bool,
    ) -> bool {
        const UNORDERED: i32 = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0;
        static LIMIT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        let limit = *LIMIT.get_or_init(|| {
            std::env::var("VICTORY_ROOT_UAV_MB")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .map_or(u64::MAX, |mb| mb << 20)
        });
        let find = |a: u64| {
            let s = crate::shadow::find(a, 1)?;
            // SAFETY: a live buffer.
            let flags = unsafe { s.buffer.GetDesc() }.Flags;
            if flags.0 & UNORDERED == 0 {
                once!("a root UAV of a buffer whose host copy shaders cannot write");
                return None;
            }
            Some(s)
        };
        let ready = |a: u64, s: &std::sync::Arc<crate::shadow::Shadow>| {
            let len = s.left(a).min(limit);
            s.refresh(list, a, len);
            if writes {
                #[cfg(feature = "diagnostics")]
                crate::host::wide_write(a, len, self.pipeline);
                s.gpu_writes(list, a, len);
            }
        };
        if !crate::pipeline::host::bounded_root_srvs() {
            let Some((a, s)) = address.and_then(|a| Some((a, find(a)?))) else {
                once!("a root UAV with nothing to bind: the draw is dropped");
                return false;
            };
            ready(a, &s);
            // From the 16 bytes below: the shader adds the rest.
            // SAFETY: a live buffer.
            let base = unsafe { s.buffer.GetGPUVirtualAddress() };
            let gpu = base + ((s.gpu(a) - base) & !15);
            self.set_root_uav(list, compute, param, gpu);
            return true;
        }
        let heap = match self.heaps[0] {
            0 => None,
            h => Some(crate::descriptor::heap(h as This)),
        };
        let Some((heap, host)) = heap.and_then(|h| Some((h, h.host()?))) else {
            once!("a root UAV without a bound view heap: the draw is dropped");
            return false;
        };
        let key = (std::ptr::from_ref(heap) as usize, address.unwrap_or(0));
        let index = if let Some((index, shadow)) = self.root_uav_slots.get(&key) {
            if let (Some(a), Some(s)) = (address, shadow.as_ref()) {
                ready(a, s);
            }
            *index
        } else {
            let shadow = address.and_then(|a| find(a).map(|s| (a, s)));
            let Some(index) = host.dynamic(1) else {
                return false;
            };
            self.dynamic.push((key.0, index, 1));
            if let Some((a, s)) = &shadow {
                // SAFETY: a live buffer.
                let base = unsafe { s.buffer.GetGPUVirtualAddress() };
                let offset = s.gpu(*a) - base;
                // Raw views start on 16 bytes: from the 16 bytes
                // below, and the shader adds the rest to its offsets
                // (`victory_shader::emit::USER_VIEW_BIAS`). (An address
                // not on 16 bytes got a null view at first: the
                // builder's counters are at such addresses.)
                let bias = offset & 15;
                host.raw_uav_at_unkept(index, &s.buffer, offset - bias, s.left(*a).min(limit) + bias);
                self.kept_dynamic.push(s.buffer.clone());
                ready(*a, s);
            } else {
                host.null_raw_uav_at_unkept(index);
            }
            self.root_uav_slots
                .insert(key, (index, shadow.map(|(_, s)| s)));
            index
        };
        let handle = host.gpu_handle(index);
        self.set_root_table(list, compute, param, handle);
        true
    }

    /// Binds a root SRV as a one-view table
    /// ([`crate::pipeline::host::bounded_root_srvs`]): a raw view of the
    /// title buffer's host copy from `address` to the copy's end, or a null
    /// view (no address, no host copy, or an address not on 16 bytes). One
    /// dynamic slot per address per list, given back with the list's
    /// others. False if no slot could be had or no view heap is bound.
    fn root_srv_table(
        &mut self,
        list: &HostList,
        address: Option<u64>,
        param: u32,
        compute: bool,
        biased: bool,
    ) -> bool {
        let heap = match self.heaps[0] {
            0 => None,
            h => Some(crate::descriptor::heap(h as This)),
        };
        let Some((heap, host)) = heap.and_then(|h| Some((h, h.host()?))) else {
            once!("a root SRV without a bound view heap: the draw is dropped");
            return false;
        };
        // A view that begins early is another view than one that does not
        // (title addresses stay below bit 63).
        let key = (
            std::ptr::from_ref(heap) as usize,
            address.unwrap_or(0) | u64::from(biased) << 63,
        );
        let index = if let Some((index, shadow)) = self.root_srv_slots.get(&key) {
            // As for root descriptors (`root_view`): all that is left of the
            // buffer is brought up to date. The first 1 MiB only left what lay
            // past it stale (most mesh vertex streams reach further).
            if let (Some(a), Some(s)) = (address, shadow.as_ref()) {
                s.refresh(list, a, view_left(s, a));
            }
            *index
        } else {
            let shadow = address.and_then(|a| crate::shadow::find_root(a).map(|s| (a, s)));
            let Some(index) = host.dynamic(1) else {
                return false;
            };
            self.dynamic.push((key.0, index, 1));
            match &shadow {
                Some((a, s)) => {
                    // SAFETY: a live buffer.
                    let base = unsafe { s.buffer.GetGPUVirtualAddress() };
                    let offset = s.gpu(*a) - base;
                    if biased {
                        // From the 16 bytes below; the shader adds the
                        // rest (`victory_shader::emit::USER_VIEW_BIAS`).
                        let bias = offset & 15;
                        host.raw_at_unkept(index, &s.buffer, offset - bias, s.left(*a) + bias);
                        self.kept_dynamic.push(s.buffer.clone());
                    } else if offset.is_multiple_of(16) {
                        host.raw_at_unkept(index, &s.buffer, offset, s.left(*a));
                        self.kept_dynamic.push(s.buffer.clone());
                    } else {
                        // Raw views start on 16 bytes; one from the
                        // aligned start would shift every read.
                        once!(
                            address = format_args!("{a:#x}"),
                            "a root SRV not on 16 bytes reads zeros"
                        );
                        host.null_raw_at_unkept(index);
                    }
                    s.refresh(list, *a, view_left(s, *a));
                }
                None => host.null_raw_at_unkept(index),
            }
            self.root_srv_slots
                .insert(key, (index, shadow.map(|(_, s)| s)));
            index
        };
        let handle = host.gpu_handle(index);
        self.set_root_table(list, compute, param, handle);
        true
    }

    /// For a shader that picks buffers from the view heap by an index it
    /// computes (SM 6.6 dynamic resources): the GPU address of the heap's
    /// table of element strides, with every buffer view of the heap given
    /// its host slot and its memory brought up to date when `list` is
    /// submitted. Tables tell us which views a draw reads; nothing tells
    /// us which of the heap's a computed index names, so all of them are
    /// made ready, once per list.
    /// shortcut: the buffers are read, not written: what such a shader
    /// writes through a picked unordered access view stays in the host
    /// copy. A list refreshes them where it first runs such a shader;
    /// title writes recorded later in the same list are not seen.
    fn heap_buffers(&self, list: &HostList) -> Option<u64> {
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        let host = heap.host()?;
        let gpu = host.strides_gpu()?;
        // The list may outlive the title's heap object, which owns the table:
        // every table bound is kept, once per list, a second heap's bound
        // after the list's first pass too (from the RDNA2 fork larp-amd's
        // 05e4140; tagged 2 so the key is no title resource's nor a table's
        // GPU address).
        if let Some(buffer) = host.strides_buffer()
            && list.first_use(buffer.as_raw() as usize | 2)
        {
            list.keep(buffer);
        }
        // One key per list, as textures have: no title resource is there.
        // (`VICTORY_SWEEP_PER_HEAP=1`, codec-d/cool_fox c64fc9b4: one per
        // heap's table of strides, whose GPU address is aligned; tagged so it
        // is not a title resource's.)
        const ONCE: usize = usize::MAX - 0x5e;
        let per_heap = sweep_per_heap();
        if !list.first_use(if per_heap { gpu as usize | 1 } else { ONCE }) {
            return Some(gpu);
        }
        // The pass itself once per frame: per list it ran up to 51 times a
        // frame over 81,000 views and 4,100 host copies, 18 s of every
        // frame (2026-11-24, run 11).
        // shortcut: what the title writes into such buffers between lists
        // of one frame is seen a frame late.
        static FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
        let frame = crate::frame::current();
        let last = if per_heap { &host.buffer_frame } else { &FRAME };
        if last.swap(frame, Ordering::Relaxed) == frame {
            return Some(gpu);
        }
        let started = crate::clock::Instant::now();
        let mut stage = crate::timeline::span("the heap pass: begun, or done here");
        if crate::host::aside::on() {
            let at = std::ptr::from_ref(heap) as usize;
            list.refreshes_coming(move || {
                crate::descriptor::with_heap(at, |heap| {
                    // The list retains the original stride buffer. A newly
                    // allocated heap at the same CPU address has another one.
                    heap.host()
                        .filter(|h| !per_heap || h.strides_gpu() == Some(gpu))
                        .map(|h| heap_buffer_pass(heap, h, frame))
                })
                    .flatten()
                    .unwrap_or_default()
            });
        } else {
            for (shadow, from, to) in heap_buffer_pass(heap, host, frame) {
                shadow.refresh(list, from, to - from);
            }
        }
        #[cfg(feature = "diagnostics")]
        let refreshed = crate::clock::Instant::now();
        stage.next("the heap pass: textures");
        // (Beside the lists, `crate::texlist`: asked for here.)
        if !crate::texlist::ask(heap) {
            self.heap_textures(list, heap, host);
        }
        stage.end();
        #[cfg(feature = "diagnostics")]
        HEAP_SPLIT[2].fetch_add(refreshed.elapsed().as_nanos() as u64, Ordering::Relaxed);
        HEAP_BUFFER_PASSES.fetch_add(1, Ordering::Relaxed);
        HEAP_BUFFER_MICROS.fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        Some(gpu)
    }

    /// Runs the pass that uploads textures picked by index
    /// ([`State::heap_textures`]) where nothing has asked for it yet
    /// ([`early_budgets`]): once a frame for a few milliseconds, at the
    /// frame's first draw with a view heap set, and with a larger budget
    /// of its own before every draw whose pixel shader is one of the
    /// title's bake programs. The uploads are recorded into `list` ahead
    /// of the draw being bound, as the world's pass records them.
    fn early_textures(&self, list: &HostList, p: &HostPipeline, compute: bool) {
        let (early_ms, bake_ms) = early_budgets();
        if compute || (early_ms == 0 && bake_ms == 0) {
            return;
        }
        let bake = bake_ms > 0 && p.stages.iter().any(|s| bake_shader(&s.shader));
        static FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
        // The milliseconds this frame's bake draws have taken so far: a
        // frame has several, and together they get `bake_ms`.
        static BAKED_MS: AtomicU64 = AtomicU64::new(0);
        let frame = crate::frame::current();
        let first = FRAME.swap(frame, Ordering::Relaxed) != frame;
        if first {
            BAKED_MS.store(0, Ordering::Relaxed);
        }
        let left = bake_ms.saturating_sub(BAKED_MS.load(Ordering::Relaxed));
        let budget = if bake && left > 0 {
            // What a bake may read must be there now: up to 2 GiB.
            (left, 2 << 30)
        } else if first && early_ms > 0 {
            (early_ms, 64 << 20)
        } else {
            return;
        };
        let Some(heap) = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())
        else {
            return;
        };
        let Some(host) = heap.host() else {
            return;
        };
        let bake = bake && left > 0;
        // Beside the lists (`crate::texlist`): asked for here, at the frame's
        // first draw. A bake's pass stays in its list, and what a pass that
        // runs there has staged goes to the card in front of the bake.
        if bake {
            crate::texlist::bake();
        } else if crate::texlist::ask(heap) {
            return;
        }
        if bake && !first && bake_exact() {
            let (writes, noted) = host.texture_news();
            if !noted && BAKE_SERVED.load(Ordering::Relaxed) == writes + 1 {
                return;
            }
        }
        let n = EARLY_TEXTURE_PASSES[usize::from(bake)].fetch_add(1, Ordering::Relaxed) + 1;
        if bake && n.is_power_of_two() {
            let [slots, due, ..] = HEAP_TEXTURES_QUEUE.each_ref().map(|c| c.load(Ordering::Relaxed));
            tracing::info!(
                frame,
                bakes = n,
                queued_at_the_last_pass = slots,
                due_at_the_last_pass = due,
                uploaded_so_far = HEAP_TEXTURES.load(Ordering::Relaxed),
                "a draw of the title's decoration bake: textures picked by index are uploaded first (VICTORY_BAKE_TEXTURES_MS=0: not)"
            );
        }
        let began = crate::clock::Instant::now();
        PASS_BUDGET.set(Some((budget.0, budget.1, bake)));
        crate::texture::BAKING.set(bake && bake_exact());
        self.heap_textures(list, heap, host);
        crate::texture::BAKING.set(false);
        PASS_BUDGET.set(None);
        if bake {
            // (One begun while this one ran, too.)
            crate::texlist::bake();
        }
        if bake {
            BAKED_MS.fetch_add(began.elapsed().as_millis() as u64, Ordering::Relaxed);
        }
    }

    /// [`State::heap_textures`] into a list of ours, on a thread of ours
    /// ([`crate::texlist`]): the pass reads nothing a title's list has set.
    pub(crate) fn texture_pass(
        list: &HostList,
        heap: &crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
    ) {
        Self::default().heap_textures(list, heap, host);
    }

    /// The queue's side of the card accounting line
    /// (`crate::resource::card_accounting`, which says what the line
    /// holds): the slots that are due, by what their texture has on the
    /// card. Off unless `VICTORY_CARD_ACCOUNTING=1`; then at the first pass
    /// that finds the card without room, and every five seconds after it.
    /// Nothing is made, uploaded or counted as used here. For 18,000 due
    /// slots: 18,000 looks at a title slot and at the texture it views, a
    /// lock each, some milliseconds of the thread that records the frame.
    fn card_accounting(
        heap: &crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
        frame: u64,
        room: bool,
    ) {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ON.get_or_init(|| std::env::var_os("VICTORY_CARD_ACCOUNTING").is_some_and(|v| v == "1")) {
            return;
        }
        // When the next line is due (0: none yet, the card has had room).
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let now = crate::host::now_ms().max(1);
        let next = NEXT.load(Ordering::Relaxed);
        // (With levels on demand the card may never be without room: the
        // lines then start with the first texture made that way.)
        let by_level = crate::tiles::STATS[4].load(Ordering::Relaxed) > 0;
        let due_now = if next == 0 { !room || by_level } else { now >= next };
        if !due_now || NEXT.compare_exchange(next, now + 5000, Ordering::Relaxed, Ordering::Relaxed).is_err() {
            return;
        }
        // Due slots; of them uploaded before; of them viewing nothing the
        // title fills; and the textures (each once) whose host copy is
        // alive, with their bytes on the card.
        let mut due = [0u64; 5];
        // Textures (each once) that never had a host copy, and ones whose
        // host copy was let go: where their memory is, and its bytes.
        let (mut never, mut gone) = (Vec::new(), Vec::new());
        let mut seen = std::collections::BTreeSet::new();
        for (index, uploaded) in host.texture_slots_all_due(frame) {
            due[0] += 1;
            due[1] += u64::from(uploaded);
            let state = match heap.handle(index).and_then(crate::descriptor::view) {
                Some(View::Placed(false, resource, desc)) if resource[0] != 1 => {
                    let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                    match crate::resource::placed_known(address, &resource) {
                        Some(texture) => crate::resource::copy_state(texture),
                        // No title texture was made for it: the pass never
                        // got as far as making one.
                        None => Some((0, crate::resource::placed_bytes(&resource).unwrap_or(0), address)),
                    }
                }
                Some(View::Shader(object, _)) if crate::resource::title_fills(object as This) => {
                    crate::resource::copy_state(object as This)
                }
                _ => None,
            };
            let Some((state, bytes, memory)) = state else {
                due[2] += 1;
                continue;
            };
            if !seen.insert(memory) {
                continue;
            }
            match state {
                2 => {
                    due[3] += 1;
                    due[4] += bytes;
                }
                1 => gone.push((memory, bytes)),
                _ => never.push((memory, bytes)),
            }
        }
        crate::resource::card_accounting(room, due, never, gone);
    }

    /// The texture side of [`State::heap_buffers`]: textures the title fills
    /// itself (streamed pages, layout-library copies) whose views sit in the
    /// view heap are created (placed textures have no host texture until
    /// something reads them) and uploaded, as a table read would do, for
    /// shaders that pick them by a computed index. Within a budget of bytes
    /// per frame and in all; the rest waits for later lists and frames.
    /// The most recently written slots first (`TextureQueue::due`); slots
    /// draws read through tables are not in the queue.
    /// shortcut: uploaded once, and again only when the title rewrites the
    /// slot. A placed texture not all mapped yet is uploaded with what is
    /// there and looked at again (1, 2, 4, ... frames later, at most about
    /// a second): uploaded again when more of it is mapped. Pages mapped
    /// in place of others, and contents changed with no descriptor write,
    /// are missed (hook the page-mapping events for those).
    /// `VICTORY_HEAP_TEXTURES=0` turns it off.
    fn heap_textures(
        &self,
        list: &HostList,
        heap: &crate::descriptor::Heap,
        host: &crate::descriptor::host::HostHeap,
    ) {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_TEXTURES").is_none_or(|v| v != "0")) {
            return;
        }
        let memory = crate::host::host().and_then(|h| h.video_memory());
        // `VICTORY_TEXTURE_STAGE_MB` sets it: a backlog of tens of thousands of
        // textures (a scene's first minutes) then drains in fewer frames.
        static PER_FRAME_MB: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
        let asked = *PER_FRAME_MB.get_or_init(|| {
            std::env::var("VICTORY_TEXTURE_STAGE_MB").ok().and_then(|v| v.trim().parse::<u64>().ok())
        });
        let per_frame = match asked {
            Some(mb) => mb << 20,
            None => {
                let base = staging_budget_per_frame(memory.map(|[budget, ..]| budget));
                // (`VICTORY_RESIDENCY=1` with 32 GiB of RAM or less: 128 MiB.)
                if crate::residency::limited_host_ram() { base.min(128 << 20) } else { base }
            }
        };
        static FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
        static SPENT: AtomicU64 = AtomicU64::new(0);
        let frame = crate::frame::current();
        if FRAME.swap(frame, Ordering::Relaxed) != frame {
            SPENT.store(0, Ordering::Relaxed);
        }
        // No more of them are made while the card has no room
        // (`resource::room`): by what is alive now, not by what was ever
        // staged (4 GB in all, after which later textures stayed empty for
        // the run). The ones nothing names any more are let go, which
        // makes room again: so the slots are still looked at (the pass
        // returned here, and a slot whose texture had been streamed out
        // kept its host copy for as long as the card was full).
        let mut room = crate::resource::room(memory);
        // Bytes uploaded by this pass since the card was last asked
        // whether it has room: asked again every 32 MiB (a pass may upload
        // 192 MB and more, and one asking a pass let the queue run some
        // 400 MB past its line while the world loaded: run 193).
        let mut since_asked = 0u64;
        if !room {
            HEAP_TEXTURES_FULL.fetch_add(1, Ordering::Relaxed);
            once!("textures picked by index: the card has no room for more; they wait");
        }
        let mut refused = 0;
        // Room again: the slots held back while the card was full are due
        // now (`full_card_pass`).
        if room {
            host.texture_slots_room(frame);
        }
        // Slots whose texture's memory the runtime mapped, unmapped or
        // wrote since the last pass are due again.
        host.texture_slots_remapped(frame);
        host.texture_slots_short(frame);
        // The slots of textures whose first level with memory (levels on
        // demand), or whose host copy for one with more levels, changed since
        // the last pass are made again from it; those whose new view's upload
        // has run are made from that.
        host.texture_views_remade();
        host.texture_slots_flip();
        // And with room, the textures whose upload left a held level
        // without the card's memory are uploaded again.
        if room {
            host.texture_slots_waiting(frame);
        }
        let baking = crate::texture::BAKING.get();
        let (mut due, census) = host.texture_slots_due(frame, if baking { 1 << 16 } else { 4096 });
        // (Those that are due later after all that are due.)
        let on_time = due.len();
        if baking {
            let known: std::collections::HashSet<u32> = due.iter().map(|&(index, _)| index).collect();
            static AHEAD: AtomicU64 = AtomicU64::new(u64::MAX);
            let again = AHEAD.swap(frame, Ordering::Relaxed) == frame;
            let (ahead, _) = host.texture_slots_due(frame + BAKE_AHEAD[usize::from(again)], 1 << 16);
            due.extend(ahead.into_iter().filter(|(index, _)| !known.contains(index)));
        }
        HEAP_TEXTURES_WAITING.store(census[0], Ordering::Relaxed);
        for (count, now) in HEAP_TEXTURES_QUEUE.iter().zip(census) {
            count.store(now, Ordering::Relaxed);
        }
        // Where the card's memory is, and what the due slots would need
        // (`VICTORY_CARD_ACCOUNTING=1`; a line when the card first has no
        // room, and every five seconds after it).
        Self::card_accounting(heap, host, frame, room);
        // The frames in about four seconds, between 16 and 256: how long a
        // slot with nothing to upload waits at most for its next look. In
        // frames alone it was 120: four minutes at the opening cutscene's
        // half a frame per second, while the title streams by the clock.
        // (About a second before the runtime told of the memory it maps:
        // the looks are now only for what that does not tell.)
        static PASSED: AtomicU64 = AtomicU64::new(0);
        let now = crate::host::now_ms();
        let took = now.saturating_sub(PASSED.swap(now, Ordering::Relaxed)).max(1);
        // (`took` is since the last pass, of any heap and list: several a
        // frame, so this was often 256 frames, 13-18 s at 14-20 frames a
        // second; `VICTORY_TEXTURE_LOOK_MS` counts by the frame's time.)
        let most = match look_ms() {
            Some(ms) => (ms / frame_ms(frame, now)).clamp(1, 256),
            None => (4000 / took).clamp(16, 256),
        };
        // What a table entry of a texture a shader samples says.
        let sampled = UsedResource {
            kind: ResourceType::Srv,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 8,
            user_data: 0,
            slot: 0,
        };
        // Also within a time per pass: the pass runs on a thread that
        // records the frame, and making and staging 192 MB of textures took
        // 1.6-2.2 s of each of the world's first twenty frames (run 20).
        // The rest waits for the next frames, as it does past the bytes.
        static SPAN_MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        let span = std::time::Duration::from_millis(*SPAN_MS.get_or_init(|| {
            std::env::var("VICTORY_TEXTURE_STAGE_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(250)
        }));
        // A backlog (a scene's first minutes: 22,000 slots due, 2-3 minutes of black
        // surfaces at 192 MB a frame) gets three times the bytes and the time until it
        // drains; `VICTORY_TEXTURE_CATCHUP=0` keeps the plain budget.
        static CATCHUP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let catchup = *CATCHUP.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_CATCHUP").is_none_or(|v| v != "0"));
        let (per_frame, span) = if catchup && on_time >= 1024 { (per_frame * 3, span * 3) } else { (per_frame, span) };
        // A run made early (`State::early_textures`) has a budget of its
        // own: its bytes on top of what the frame has spent so far.
        // (Not `most`: that is the longest wait between looks, used below.)
        let (span, bytes_at_most) = match PASS_BUDGET.get() {
            Some((ms, bytes, _)) => {
                (std::time::Duration::from_millis(ms), SPENT.load(Ordering::Relaxed).saturating_add(bytes))
            }
            None => (span, per_frame),
        };
        // (`VICTORY_RESIDENCY=1`, codec-d/cool_fox: the frame's ceiling while
        // the system is short of memory, after the catch-up and early budgets;
        // not for a bake, which samples its textures at once.)
        let required = PASS_BUDGET.get().is_some_and(|(_, _, bake)| bake);
        let bytes_at_most = if required || asked.is_some() {
            bytes_at_most
        } else {
            crate::residency::prefetch_limit(
                bytes_at_most,
                crate::residency::pressured(),
                crate::residency::critical_commit(),
                crate::residency::limited_host_ram(),
                crate::texture::live_staging_bytes(),
            )
        };
        let began = crate::clock::Instant::now();
        BAKE_SERVED.store(0, Ordering::Relaxed);
        let mut served = true;
        for (index, write) in due {
            if SPENT.load(Ordering::Relaxed) >= bytes_at_most || began.elapsed() > span {
                served = false;
                break;
            }
            // A placed texture whose memory is not mapped (not streamed in
            // yet, or streamed out again: the heap keeps tens of thousands
            // of such views) gets no host texture; looked at again soon (a
            // title writes a texture's view before its pages are mapped,
            // and the pass runs early in a frame). One of which some is
            // mapped (a texture streaming in: its smaller mips lie at the
            // start of its memory and arrive first) is uploaded with what
            // is there, and again when more is. (It was uploaded again
            // every 120 frames, changed or not; and asked by its first
            // page alone, one whose first page is the one missing counted
            // as not there.)
            // A slot uploaded whole is looked at again a few times
            // (`RECHECK_FRAMES`): the title writes a texture's view, and
            // may fill the texture's memory itself only afterwards, with
            // no descriptor write and nothing from the runtime to tell of
            // it. The host copy then kept what the memory held at the
            // first look for the rest of the run. The look reads 48 KiB;
            // only a changed texture is uploaded again.
            // `VICTORY_HEAP_RECHECK=0`: uploaded once, as before.
            // One found changed by such a look is looked at in the next frame
            // again: the textures left that change unnoticed are ones the
            // title paints all the time through another view of their pages
            // (all their blocks are shown at other addresses too), and each
            // was shown four frames late, over and over.
            let mut again_in = RECHECK_FRAMES[0];
            if let Some((at, len, print, looks, uploaded)) = host.texture_slot_checked(index) {
                if crate::texture::fingerprint(at, len) == print {
                    HEAP_TEXTURES_RECHECKED[0].fetch_add(1, Ordering::Relaxed);
                    match RECHECK_FRAMES.get(usize::from(looks) + 1) {
                        Some(wait) => {
                            host.texture_slot_recheck(index, write, frame + wait, (at, len), print, looks + 1, uploaded)
                        }
                        None => host.texture_slot_done(index, write, None),
                    }
                    continue;
                }
                if recheck_soon() {
                    again_in = 1;
                }
                let n = HEAP_TEXTURES_RECHECKED[1].fetch_add(1, Ordering::Relaxed);
                if n < 200 || n.is_multiple_of(1000) {
                    // Whether its pages are the title's at other addresses
                    // too: what is written there is told of there alone.
                    let elsewhere = crate::inplace::shown_elsewhere(at as usize & !0xffff, (at + len) as usize);
                    let first = heap.handle(index).and_then(crate::descriptor::view).map_or(0, |view| match view {
                        View::Placed(false, _, desc) => crate::resource::first_mip(&desc),
                        _ => 0,
                    });
                    tracing::warn!(
                        first_level = first,
                        blocks_shown_elsewhere = elsewhere.len(),
                        slot = index,
                        address = format_args!("{at:#x}"),
                        bytes = len,
                        frames_after_upload = frame.saturating_sub(uploaded),
                        looks,
                        changed = n + 1,
                        "a texture picked by index changed after its upload with nothing to tell of it: uploaded again"
                    );
                }
            }
            let mut partly = None;
            let mut there = None;
            if let Some(View::Placed(false, resource, desc)) = heap.handle(index).and_then(crate::descriptor::view) {
                let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                let first = crate::resource::first_mip(&desc);
                let len = crate::resource::placed_bytes_from(&resource, first).unwrap_or(1);
                let mapped = crate::texture::mapped_bytes(address as *const u8, len as usize);
                if mapped == 0 {
                    HEAP_TEXTURES_AWAY.fetch_add(1, Ordering::Relaxed);
                    // Streamed out: what the slot showed is let go.
                    host.texture_slot_gone(index);
                    host.texture_slot_later(index, write, frame, most);
                    continue;
                }
                host.texture_slot_here(index);
                there = Some(mapped);
                if mapped < len {
                    if mapped <= host.texture_slot_mapped(index) {
                        HEAP_TEXTURES_PARTLY[0].fetch_add(1, Ordering::Relaxed);
                        host.texture_slot_later(index, write, frame, most);
                        continue;
                    }
                    if !crate::texture::committed(address as *const u8, 1) {
                        HEAP_TEXTURES_PARTLY[2].fetch_add(1, Ordering::Relaxed);
                    }
                    partly = Some(mapped);
                }
            }
            // A texture object the host renders to or writes holds the
            // host's own contents: nothing to bring up to date, and this
            // pass is no use of it (its host copy is made when something
            // uses it, and its slots then: `descriptor::make_waiting`).
            if let Some(View::Shader(object, _)) = heap.handle(index).and_then(crate::descriptor::view)
                && crate::resource::buffer_bytes(object as This).is_none()
                && !crate::resource::title_fills(object as This)
            {
                host.texture_slot_done(index, write, None);
                continue;
            }
            // From here on a host texture is made: not without room. The
            // slot stays due.
            // Not so a slot already made from this very view: its host
            // texture exists, and uploading it again takes none of the
            // card's memory. It was refused all the same, so a texture the
            // title filled after its first upload kept its empty host copy
            // from the moment the card reached the line, which is the first
            // world frame in eight launches of nine: the same slots were
            // found changed again at every pass and never uploaded (run
            // 179: 33,000 such findings), and the main character's face
            // had its colour only in the launches that entered the world
            // under the line. `VICTORY_REUPLOAD_WHEN_FULL=0`: refused, as
            // before.
            if !room {
                let has_its_texture = reupload_when_full()
                    && heap.handle(index).is_some_and(|handle| host.texture_slot_made_from(index, handle));
                if !has_its_texture {
                    refused += 1;
                    if full_card_pass() {
                        // Held back for the frames of about four seconds
                        // (`most`), or until the card has room; the pass
                        // goes on, within a count that bounds one pass.
                        host.texture_slot_held(index, write, frame + most);
                        if refused > 1024 {
                            break;
                        }
                    } else if refused > 256 {
                        break;
                    }
                    continue;
                }
                let n = HEAP_TEXTURES_REUPLOADED_FULL.fetch_add(1, Ordering::Relaxed) + 1;
                if n == 1 || n.is_multiple_of(500) {
                    tracing::info!(
                        so_far = n,
                        slot = index,
                        "a texture already on the card is brought up to date although the card has no room for new ones"
                    );
                }
            }
            // (`VICTORY_RESIDENCY=1`: no new host texture or staging while
            // commit is short; after the unmapped slots above were let go.)
            if !crate::residency::admit_texture_pass(required) {
                served = false;
                break;
            }
            // A slot that shows the texture by an earlier view of it (one
            // from another level) goes on doing so until the upload of what
            // the new one shows has run.
            let shows_other = !baking
                && crate::resource::held_only()
                && heap.handle(index).is_some_and(|handle| host.texture_slot_shows_other(index, handle));
            // A slot that shows nothing of it yet, or something else, shows it
            // when the upload has run too.
            let late = !shows_other
                && !baking
                && crate::descriptor::host::show_after()
                && heap.handle(index).is_some_and(|handle| !host.texture_slot_made_from(index, handle));
            let view = heap.handle(index).and_then(|handle| {
                if shows_other || late { crate::descriptor::view(handle) } else { host.mirror(index, handle, true) }
            });
            let at_once = || {
                if late && let Some(handle) = heap.handle(index) {
                    let _ = host.mirror(index, handle, true);
                }
            };
            let placed = view.as_ref().and_then(crate::descriptor::host::placed_texture);
            let resource = match placed.as_ref().or(view.as_ref()) {
                Some(&View::Shader(resource, _)) => resource as This,
                _ => {
                    at_once();
                    host.texture_slot_done(index, write, None);
                    continue;
                }
            };
            let texture = crate::resource::host_resource(resource);
            let title_fills = texture.is_some_and(crate::texture::title_written);
            if !title_fills {
                at_once();
                // a render target, a depth or unordered access texture: the host's own
                host.texture_slot_done(index, write, None);
                continue;
            }
            // A texture that has a staging buffer now is one draws read
            // through a table: they upload it, and check it at every
            // submission that samples it.
            let staged = crate::texture::is_staged(resource);
            let first = match (&placed, &view) {
                (Some(_), Some(View::Placed(_, _, desc))) => crate::resource::first_mip(desc),
                _ => 0,
            };
            // But only if that buffer holds the levels THIS slot shows, of
            // the copy the texture has now: a table draw stages from its own
            // view's first level, and a slot that shows larger levels of a
            // copy grown since was taken as uploaded with those levels never
            // filled (MTrv0/VIctory-AMD-UM 0074263a; noise on faces here).
            // `VICTORY_TABLED_LEVELS=0`: as before.
            let tabled = staged && (crate::texture::staged_covers(resource, first) || !tabled_levels());
            // The host copy holds these very bytes: nothing to upload.
            let same = !tabled && crate::texture::unchanged(resource, first);
            if same {
                HEAP_TEXTURES_SAME.fetch_add(1, Ordering::Relaxed);
                if shows_other && let Some(handle) = heap.handle(index) {
                    let _ = host.mirror(index, handle, true);
                }
                // Its bytes are in, or on the way there in a list before.
                if late && texture.is_some_and(crate::pool::fresh) && !crate::texture::ahead::there(resource) {
                    if let Some(handle) = heap.handle(index) {
                        host.texture_slot_show_after(list, index, handle);
                    }
                } else {
                    at_once();
                }
                let again = partly.map(|mapped| (frame + 1, mapped));
                let memory = if again.is_none() && heap_recheck() { crate::texture::title_span(resource, first) } else { None };
                match memory {
                    Some((at, len)) => {
                        let print = crate::texture::fingerprint(at, len);
                        host.texture_slot_recheck(index, write, frame + again_in, (at, len), print, 0, frame);
                    }
                    None => host.texture_slot_done(index, write, again),
                }
                continue;
            }
            // The first upload of a texture no list has used: on a queue of
            // its own, and the slot shows it as soon as that has run.
            let ahead = if late && !tabled && texture.is_some_and(crate::pool::fresh) {
                crate::texture::ahead::take(resource, first, there.filter(|_| partly.is_none()).unwrap_or(u64::MAX))
            } else {
                None
            };
            if let Some(ahead) = &ahead {
                use crate::texture::ahead::Taken;
                let (Taken::New(job) | Taken::Known(job)) = ahead;
                if let Some(handle) = heap.handle(index) {
                    host.texture_slot_show_ahead(job, index, handle);
                }
                if let Taken::New(job) = ahead {
                    crate::texture::ahead::send(job);
                }
            }
            let late = late && ahead.is_none();
            if let Some(view) = &view
                && ahead.is_none()
            {
                // (What was found mapped of it a moment ago is not asked
                // again, unless the host copy may need more.)
                crate::texture::PICKING.set(Some(there.filter(|_| partly.is_none()).unwrap_or(u64::MAX)));
                let _ = crate::residency::take_staging_deferred();
                readable(list, sampled.kind, view);
                crate::texture::PICKING.set(None);
            }
            // A staging buffer refused or put off (`crate::residency`) leaves
            // the slot due: marking it served would lose its only retry.
            if ahead.is_none()
                && (crate::residency::take_staging_deferred() || crate::residency::upload_refused())
            {
                served = false;
                break;
            }
            if let Some((since, waited, away)) = host.texture_slot_since(index) {
                use crate::texlate::{Kind, note};
                note(if waited { Kind::Waited } else { Kind::Ready }, since);
                note(Kind::Noticed, away);
            }
            if shows_other && let Some(handle) = heap.handle(index) {
                host.texture_slot_flip(list, index, handle);
            }
            if late && let Some(handle) = heap.handle(index) {
                host.texture_slot_show_after(list, index, handle);
            }
            #[cfg(feature = "diagnostics")]
            if crate::book::on()
                && let Some(texture) = texture.filter(|t| crate::pool::fresh(t))
            {
                use windows::core::Interface;
                let raw = texture.as_raw() as usize;
                let asked = crate::host::submissions();
                list.defer_host(move || {
                    let (started, finished) = crate::host::submissions();
                    crate::book::note(raw, || {
                        format!(
                            "; upload for slot {index} recorded at submissions {asked:?}, sent as submission {started} (finished {finished}) at {:.3} s",
                            crate::host::now_ms() as f64 / 1e3
                        )
                    });
                });
            }
            // A texture view the host refuses removes the device: name it.
            static GONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !GONE.load(Ordering::Relaxed)
                && let Some(why) = crate::descriptor::host::device_removed()
            {
                GONE.store(true, Ordering::Relaxed);
                let text: String = format!("{view:?}").chars().take(300).collect();
                tracing::error!(why, slot = index, "the host device went while textures picked by index were made ready; last: {text}");
                crate::host::log_removal_context();
                return;
            }
            let (bytes, whole) = crate::texture::staged(resource, there.is_none()).unwrap_or((0, true));
            // Not all of it there: looked at again next frame, and from
            // then on as a slot with nothing new (a placed texture: until
            // more of it is mapped; a texture object at an address the
            // title mapped: again in 120 frames, as before).
            let again = match partly {
                Some(mapped) => Some((frame + 1, mapped)),
                None => (!whole).then_some((frame + 120, 0)),
            };
            if again.is_some() {
                HEAP_TEXTURES_PARTLY[1].fetch_add(1, Ordering::Relaxed);
            }
            if tabled {
                // Nothing was staged here, so nothing is counted or spent,
                // and the staging buffer stays: taking it away made the
                // next draw that reads the texture through a table stage,
                // detile and upload all of it once more.
                HEAP_TEXTURES_TABLED.fetch_add(1, Ordering::Relaxed);
                host.texture_slot_done(index, write, again);
                continue;
            }
            // Uploaded: the list holds the staging buffer until it has run;
            // a table read, or the next look at a texture not all mapped
            // yet, makes it anew. (Kept for those until now: every partly
            // streamed texture of the heap held a staging buffer of its full
            // size for good.)
            let memory = if again.is_none() && heap_recheck() {
                crate::texture::staged_memory(resource)
            } else {
                None
            };
            crate::texture::unstage(resource);
            SPENT.fetch_add(bytes, Ordering::Relaxed);
            since_asked += bytes;
            if room && since_asked >= 32 << 20 {
                since_asked = 0;
                room = crate::resource::room(crate::host::host().and_then(|h| h.video_memory()));
            }
            HEAP_TEXTURE_BYTES.fetch_add(bytes, Ordering::Relaxed);
            HEAP_TEXTURES.fetch_add(1, Ordering::Relaxed);
            match memory {
                // Whole and uploaded: looked at again (see above).
                Some((at, len)) => {
                    let print = crate::texture::fingerprint(at, len);
                    host.texture_slot_recheck(index, write, frame + again_in, (at, len), print, 0, frame);
                }
                None => host.texture_slot_done(index, write, again),
            }
        }
        if baking && served {
            BAKE_SERVED.store(host.texture_news().0 + 1, Ordering::Relaxed);
        }
    }

    /// Before a culling dispatch: the textures its views name by index (the
    /// words at +924 and +928 of each view the list's records name), brought
    /// up to date as the textures of a table are.
    fn cull_textures(&self, list: &HostList) {
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return;
        };
        let (mut list_at, mut list_len, mut ring) = (0u64, 0u64, 0u64);
        for stage in &p.stages {
            for u in &stage.translated().used {
                let (RootType::Table, Some(Root::Table(table))) = (u.root, self.roots_ref(true).get(usize::from(u.slot))) else {
                    continue;
                };
                let range = match crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) {
                    Some(View::Placed(_, r, d)) if r[0] == 1 => {
                        Some((u64::from(d[10]) | u64::from(d[11]) << 32, u64::from(r[4]) | u64::from(r[5]) << 32))
                    }
                    Some(v @ (View::Shader(..) | View::Unordered(..))) => crate::descriptor::host::buffer_range(&v),
                    _ => None,
                };
                if let Some((at, len)) = range {
                    if u.slot == 1 && u.table_offset_dwords == 0 {
                        (list_at, list_len) = (at, len);
                    }
                    if u.slot == 0 && u.table_offset_dwords == 688 {
                        ring = at;
                    }
                }
            }
        }
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers());
        let (Some(heap), true) = (heap, ring != 0 && list_len >= 4) else {
            return;
        };
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            if cull_scan_read() {
                tracing::info!("culling: its records are read by copies that fail where memory is not there, up to its sixteenth view (VICTORY_CULL_SCAN_READ=1; =0: each asked of the kernel first, all walked)");
            } else {
                tracing::info!("culling: each of its records is asked of the kernel first and all are walked, as before (VICTORY_CULL_SCAN_READ=0)");
            }
        });
        let slots = if cull_scan_read() {
            let (slots, asked) = cull_slots_read(list_at, list_len, ring);
            CULL_SCAN[0].fetch_add(1, Ordering::Relaxed);
            CULL_SCAN[1].fetch_add(asked, Ordering::Relaxed);
            slots
        } else {
            if !crate::texture::committed(list_at as *const u8, list_len as usize) {
                return;
            }
            let (slots, asked) = cull_slots_asked(list_at, list_len, ring);
            CULL_SCAN[0].fetch_add(1, Ordering::Relaxed);
            CULL_SCAN[2].fetch_add(asked, Ordering::Relaxed);
            slots
        };
        let mut read = 0u64;
        for idx in slots {
            let Some(view) = heap.handle(idx).and_then(crate::descriptor::view) else {
                continue;
            };
            // Only a texture the title placed and fills itself.
            if !matches!(&view, View::Placed(false, r, _) if r[0] != 1) {
                continue;
            }
            readable(list, ResourceType::Srv, &view);
            read += 1;
        }
        static TOLD: AtomicU64 = AtomicU64::new(0);
        if read > 0 && TOLD.fetch_add(1, Ordering::Relaxed) == 0 {
            tracing::warn!(textures = read, "culling: the textures its views name by index are brought up to date before each dispatch (VICTORY_CULL_TEXTURES=0: as before)");
        }
    }

    /// For the frame listing, after a dropped dispatch's line: its group
    /// counts and the compute root arguments it was recorded with (root
    /// constants as hex dwords, root views with the title buffer they
    /// point into). A program that does not translate has no bindings to
    /// list; these say which memory it would have read and written (the
    /// ray-tracing structure builder passes its buffers this way).
    #[cfg(feature = "diagnostics")]
    fn list_dropped_roots(&self, groups: [u32; 3]) {
        crate::capture::op(0, || {
            use std::fmt::Write;
            let [x, y, z] = groups;
            let mut text = format!("  its roots ({x}x{y}x{z}):");
            for (slot, root) in self.compute.iter().enumerate() {
                match root {
                    Root::None => {}
                    Root::Table(a) => {
                        let _ = write!(text, " {slot}=table {a:#x}");
                    }
                    Root::Constants(v) => {
                        let _ = write!(text, " {slot}=constants {:x?}", &v[..v.len().min(48)]);
                    }
                    Root::View(a) => {
                        let _ = write!(text, " {slot}=view {a:#x}");
                        match crate::shadow::extent(*a) {
                            Some((start, len)) => {
                                let _ = write!(text, " in buffer {start:#x}+{len:#x}");
                            }
                            None => text.push_str(" in no buffer"),
                        }
                    }
                }
            }
            text
        });
    }

    /// Diagnostics: `VICTORY_OP_LOG=<text>` logs the first 80 draws whose
    /// text (`op_text`: pipeline, targets, state, scissor, viewport, what the
    /// shaders are given) holds `<text>`, with the barrier calls that went to
    /// the list since the draw before.
    #[cfg(feature = "diagnostics")]
    fn log_op(&self, list: &HostList, compute: bool, kind: impl FnOnce() -> String) {
        static FILTER: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let filter = FILTER.get_or_init(|| std::env::var("VICTORY_OP_LOG").ok().filter(|v| !v.is_empty()));
        let census = !compute && crate::host::rec::census::on();
        if filter.is_none() && !census {
            return;
        }
        let since = list.list.take_since();
        if census {
            let mesh = crate::pipeline::host_pipeline(self.pipeline as This).is_some_and(|p| p.mesh);
            let calls = STATE_CALLS.with(|c| c.replace(0));
            let row = &STATE_SINCE[usize::from(!mesh)];
            row[0].fetch_add(1, Ordering::Relaxed);
            for bit in 0..7 {
                if calls & (1 << bit) != 0 {
                    row[1 + bit].fetch_add(1, Ordering::Relaxed);
                }
            }
            if since[0] > 0 {
                row[8].fetch_add(1, Ordering::Relaxed);
            }
            if since[2] > 0 {
                row[9].fetch_add(1, Ordering::Relaxed);
            }
        }
        let Some(filter) = filter else {
            return;
        };
        let told = list.list.take_told();
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return;
        };
        if !filter.split(',').any(|f| p.name.contains(f)) || LOGGED.load(Ordering::Relaxed) >= 240 {
            return;
        }
        LOGGED.fetch_add(1, Ordering::Relaxed);
        tracing::info!(
            "op (VICTORY_OP_LOG): {} | since the draw before on this list: {} barrier calls of {} barriers, {} uses of the newer list: {}",
            self.op_text(kind(), compute),
            since[0],
            since[1],
            since[2],
            told.join("; ")
        );
    }

    /// Diagnostics: with `VICTORY_CARD_MARKS`, the work recorded from here
    /// on is the draws of the bound pipeline.
    #[cfg(feature = "diagnostics")]
    fn mark_drawn(&self, list: &HostList) {
        if crate::host::rtstamps::marks_on()
            && let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This)
        {
            list.mark_work(p.pso.as_raw() as usize, &p.name);
        }
    }

    /// Diagnostics: what kind of dispatch `p` is, for the stamps around it.
    #[cfg(feature = "diagnostics")]
    fn stamp_kind(&self, p: &HostPipeline) -> crate::host::rtstamps::Kind {
        use crate::host::rtstamps::Kind;
        if crate::pipeline::is_builder(self.pipeline as This) {
            Kind::Builder
        } else if p.stages.iter().any(|s| s.translated().host.root_srvs.contains(&victory_shader::emit::SLOT_MEMORY)) {
            Kind::Walks
        } else {
            Kind::Other
        }
    }

    /// Runs a dispatch on the host.
    pub(crate) fn dispatch(&mut self, list: &HostList, x: u32, y: u32, z: u32, flags: u32) {
        // It may write the arguments a window holds clamped.
        self.window = None;
        let _dispatching = crate::hwrt::dispatching(self.pipeline);
        #[cfg(feature = "diagnostics")]
        if crate::pipeline::is_skipped(self.pipeline as This) {
            list.draw_counts.dropped();
            crate::pipeline::note_drop(self.pipeline as This);
            return;
        }
        // The ray-tracing structure builder's stages run all or none.
        if crate::pipeline::is_builder(self.pipeline as This) && !crate::pipeline::builder_runs() {
            list.draw_counts.dropped();
            #[cfg(feature = "diagnostics")]
            {
                crate::pipeline::note_why("a stage of the ray-tracing structure builder, which is off".to_owned());
                self.list_dropped_roots([x, y, z]);
            }
            return;
        }
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            once!(
                pipeline = format_args!("{:#x}", self.pipeline),
                "a dispatch without a host pipeline dropped"
            );
            list.draw_counts.dropped();
            #[cfg(feature = "diagnostics")]
            {
                crate::pipeline::note_drop(self.pipeline as This);
                self.list_dropped_roots([x, y, z]);
            }
            return;
        };
        if !p.compute {
            once!("a dispatch with a graphics pipeline");
            return;
        }
        let clear_miss = self.sky_miss_left_out(p);
        if clear_miss && !crate::ambient::miss_clear_on() {
            return;
        }
        self.note_hair_tables(p);
        if !self.bind(list, p, true) {
            list.draw_counts.dropped();
            // A stage of the structure builder that cannot be bound is a
            // dropped stage: the others stop too.
            if crate::pipeline::is_builder(self.pipeline as This) {
                crate::pipeline::builder_rests("one of its dispatches could not be bound");
            }
            return;
        }
        if clear_miss {
            self.clear_sky_miss(list, p);
            return;
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| self.op_text(format!("dispatch {x}x{y}x{z}"), true));
        #[cfg(feature = "diagnostics")]
        if crate::pipeline::is_builder(self.pipeline as This) {
            crate::capture::op(list as *const _ as usize, || format!("builder {}", p.name));
            self.list_dropped_roots([x, y, z]);
        }
        // Counted in threads: whole groups of them, and the program is told
        // how many of the last one run, where it asks (its `bind` set that to
        // all of them).
        let size = (flags & THREAD_DIMENSIONS != 0 && thread_dimensions())
            .then(|| p.stages.first().and_then(|s| s.translated().threads))
            .flatten();
        let threads = [x, y, z];
        let [x, y, z] = size.map_or(threads, |size| dispatch_groups(threads, size));
        if size.is_some() {
            if !crate::pipeline::is_builder(self.pipeline as This) {
                once!(pipeline = p.name, "a dispatch counted in threads that is not the structure builder's");
            }
            if let Some((param, word)) = compute_word(p, victory_shader::emit::USER_DISPATCH_THREADS_X) {
                // SAFETY: an open list; the root signature has the word.
                unsafe { list.list.SetComputeRoot32BitConstant(param, threads[0], word) };
                for e in &mut self.host_constants[1] {
                    if e.param == param {
                        e.param = u32::MAX;
                    }
                }
            }
        }
        if cull_textures() && CULLING.iter().any(|h| p.name.contains(h)) {
            self.cull_textures(list);
        }
        #[cfg(feature = "diagnostics")]
        let stamp = crate::host::rtstamps::before(&list.list);
        #[cfg(feature = "diagnostics")]
        list.mark_work(p.pso.as_raw() as usize, &p.name);
        #[cfg(feature = "diagnostics")]
        self.log_op(list, true, || format!("dispatch {x}x{y}x{z}"));
        // SAFETY: an open list with everything set.
        unsafe { list.list.Dispatch(x, y, z) };
        #[cfg(feature = "diagnostics")]
        if crate::host::rtstamps::compute_on() {
            let groups = x.saturating_mul(y).saturating_mul(z);
            crate::host::rtstamps::mesh_direct(p.pso.as_raw() as usize, &p.name, groups);
        }
        #[cfg(feature = "diagnostics")]
        if stamp.is_some() {
            crate::host::rtstamps::after(&list.list, stamp, self.stamp_kind(p), p.pso.as_raw() as usize, &p.name);
        }
        self.buffers_written();
        list.draw_counts.dispatched();
        if let Some(role) = p.stages.first().and_then(|s| s.shader.ambient)
            && crate::ambient::on()
            && self.ambient(list, p, role)
        {
            self.host_pipeline = 0;
            self.clear_host_roots(1);
        }
        if p.stages.first().is_some_and(|s| s.shader.probe.is_some()) {
            self.light_probe(list, p, true);
        }
    }

    /// Which surfaces a dispatch of the reflections' miss program (`CS_RayMiss`) is of: its first
    /// root constant (`crate::ambient::MISS_OPAQUE`, `MISS_ALPHA`, then water's); `u32::MAX` if
    /// unknown.
    fn miss_layer(&self, p: &HostPipeline) -> u32 {
        p.stages
            .first()
            .map(|s| s.translated())
            .and_then(|t| t.used.iter().find(|u| u.root == RootType::Constants))
            .and_then(|u| match self.roots_ref(true).get(usize::from(u.slot)) {
                Some(Root::Constants(c)) => c.first().copied(),
                _ => None,
            })
            .unwrap_or(u32::MAX)
    }

    /// Whether this dispatch of `p` is the reflections' miss program for opaque or transparent
    /// surfaces, which is left out (after trustno1-coder/VIctory-NVIDIA e2d7854e, issue #140;
    /// `VICTORY_RAYMISS_KEEP=1`: run, as before, with the stand-in of `crate::ambient` after it).
    /// Without the ray-tracing structures nearly every ray the screen-space march does not
    /// resolve reaches it, and it gives each the sky's light: floors, a bed, doors and an
    /// aquarium's glass frosted white-blue indoors where the sun comes in (Jason's house,
    /// 2026-12-09 and 12-10). Left out, those rays keep what the screen-space passes found.
    /// Water's are kept: without them its reflections hold earlier frames' bytes. Under
    /// `VICTORY_AB` naming `VICTORY_RAYMISS_KEEP`, run in the phases that have it on.
    ///
    /// The texels of rays the screen-space passes resolve nothing for are the miss program's
    /// alone, so left out they kept what the memory held (another target's bytes where targets
    /// share memory: square blocks of sky on glass and car paint, Carlos's screenshot of
    /// 2026-12-10); its image is cleared in its place instead ([`Self::clear_sky_miss`], from
    /// trustno1-coder/VIctory-NVIDIA ab37f19a; `VICTORY_RAYMISS_CLEAR=0`: not).
    fn sky_miss_left_out(&self, p: &HostPipeline) -> bool {
        p.stages.first().and_then(|s| s.shader.ambient) == Some(crate::ambient::Role::Miss)
            // (With the host's ray tracing the rays that reach it found nothing indeed.)
            && !crate::hwrt::active()
            && (raymiss_all()
                || !raymiss_keep()
                    && matches!(self.miss_layer(p), crate::ambient::MISS_OPAQUE | crate::ambient::MISS_ALPHA))
    }

    /// In place of a dispatch of the miss program that is left out, once it is bound: its image
    /// cleared (`crate::ambient::clear_miss`), no reflected light where the screen-space passes
    /// find none. Whether it was.
    fn clear_sky_miss(&mut self, list: &HostList, p: &HostPipeline) -> bool {
        let cleared = self.miss_image(p).is_some_and(|(desc, image)| crate::ambient::clear_miss(list, &desc, image));
        if cleared {
            once!("reflections' miss program left out: its image cleared instead (VICTORY_RAYMISS_CLEAR=0: left as it was)");
            // Our root signature and pipeline are on the list now, not the title's.
            self.host_pipeline = 0;
            self.clear_host_roots(1);
        } else {
            once!("reflections' miss program left out, its image not found: left as it was");
        }
        cleared
    }

    /// The reflections' image a bound dispatch of the miss program writes, as the stand-in finds
    /// it ([`Self::ambient`]): the view at `crate::ambient::MISS_LIGHT`, else the first 2D
    /// R11G11B10 image among its tables' views. Its description, and its view in the heap the
    /// list has set.
    fn miss_image(&self, p: &HostPipeline) -> Option<(D3D12_RESOURCE_DESC, D3D12_GPU_DESCRIPTOR_HANDLE)> {
        let t = p.stages.first()?.translated();
        let heap = (self.heaps[0] != 0).then(|| crate::descriptor::heap(self.heaps[0] as This).host()).flatten()?;
        let view_at = |(slot, offset): (u8, u32)| {
            let Some(Root::Table(table)) = self.roots_ref(true).get(usize::from(slot)) else {
                return None;
            };
            let view = crate::descriptor::view(table + u64::from(offset) * 4)?;
            let View::Unordered(resource, ..) = crate::descriptor::host::placed_texture(&view).unwrap_or(view) else {
                return None;
            };
            let start = match self.ambient_tables.iter().find(|m| m.0 == slot) {
                Some(m) => m.1,
                None => self.user_value(true, slot, RootType::Table, 0),
            };
            let host = crate::resource::host_resource(resource as This)?;
            // SAFETY: a live resource.
            let desc = unsafe { host.GetDesc() };
            Some((desc, heap.gpu_handle((start + offset * 4) / 32)))
        };
        let images = || t.used.iter().filter(|u| u.kind == ResourceType::Uav && u.root == RootType::Table);
        let usual = crate::ambient::MISS_LIGHT;
        images()
            .find(|u| (u.slot, u.table_offset_dwords) == usual)
            .and_then(|_| view_at(usual))
            .or_else(|| {
                images()
                    .filter_map(|u| view_at((u.slot, u.table_offset_dwords)))
                    .find(|(d, _)| d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && d.Format.0 == 26)
            })
    }

    /// The stand-in for the indirect light after a dispatch of `p`
    /// (`crate::ambient`). Whether it recorded anything.
    fn ambient(&self, list: &HostList, p: &HostPipeline, role: crate::ambient::Role) -> bool {
        use crate::ambient::{AIR, ALPHA, DEPTH, LIGHT, MISS_DEPTH, MISS_LIGHT, MissNote, RADIANCE, Role, Views};
        // The particles' light volume only when it is bounded.
        if role == Role::Alpha && crate::ambient::alpha() == 0.0 {
            return false;
        }
        let Some(t) = p.stages.first().map(|s| s.translated()) else {
            return false;
        };
        // Which surfaces the miss program's rays are of (its first root
        // constant): water's reflections are left as they are (the depth
        // here is of what lies under it).
        let layer = match role {
            Role::Miss => self.miss_layer(p),
            _ => 0,
        };
        // The alpha layer only with VICTORY_AMBIENT_SPECULAR_ALPHA=1 (after
        // VIctory-NVIDIA 9f6fb77): its pixels are of transparent surfaces
        // (glass, foam, wakes on water) and the depth read is the opaque one
        // behind them; on water that is the bottom, the reflected direction is
        // wrong and the estimate dark (dark patches around a boat).
        let alpha_too = crate::ambient::alpha_asked();
        if role == Role::Miss
            && !(layer == crate::ambient::MISS_OPAQUE || (alpha_too && layer == crate::ambient::MISS_ALPHA))
        {
            crate::ambient::note_miss(MissNote::Water);
            return false;
        }
        let entry = |kind: ResourceType, at: (u8, u32)| self.table_view(t, true, kind, at);
        // The checkerboard variant of the resolve never ran in issue #134's
        // runs (boat save and car park, 2026-12-09); should it run, a line
        // says what its tables hold where xmem #864 puts its light (1, 184).
        if role == Role::ResolveCheckerboard {
            let shader = p.stages.first().map(|s| s.shader.hash.as_str()).unwrap_or("");
            once!(
                shader,
                light = %self.uav_note(t, LIGHT),
                light_cb = %self.uav_note(t, crate::ambient::LIGHT_CB),
                "the indirect light's resolve: checkerboard variant (_CB) runs, treated as the plain one; views at \
                 (1, 176) and (1, 184) (issue #134)"
            );
        }
        let at = match role {
            Role::Resolve | Role::ResolveCheckerboard => LIGHT,
            Role::Radiance => RADIANCE,
            Role::Air => AIR,
            Role::Alpha => ALPHA,
            Role::Miss => MISS_LIGHT,
        };
        let image = entry(ResourceType::Uav, at);
        let depth = match role {
            Role::Resolve | Role::ResolveCheckerboard => {
                use crate::ambient::{DEPTH_FORMATS, STENCIL};
                let format = |at| self.table_view_format(t, at);
                once!(
                    stencil_slot = ?format(STENCIL),
                    depth_slot = ?format(DEPTH),
                    "the indirect light's resolve: view formats at (0, 464) and (0, 688)"
                );
                if crate::toggled!("VICTORY_AMBIENT_DEPTH_PLANE") {
                    // Only a view of the depth plane: another view (the
                    // stencil's) read as depth places every point wrong.
                    let found = format(DEPTH);
                    if found.is_some_and(|f| !DEPTH_FORMATS.contains(&f)) {
                        once!(format = ?found, "no stand-in for the indirect light: the depth slot holds another view");
                        return false;
                    }
                    entry(ResourceType::Srv, DEPTH)
                } else {
                    entry(ResourceType::Srv, STENCIL)
                }
            }
            Role::Miss => entry(ResourceType::Srv, MISS_DEPTH),
            Role::Radiance | Role::Air | Role::Alpha => image,
        };
        // The rays' image alone, for a miss program whose tables hold no depth
        // of the picture (`crate::ambient::without_depth`; VIctory-NVIDIA
        // 88e34a4 by 1mosce).
        let without_depth = |of: &D3D12_RESOURCE_DESC, image: D3D12_GPU_DESCRIPTOR_HANDLE| {
            role == Role::Miss
                && of.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
                && of.Format.0 == 26
                && crate::ambient::without_depth(list, &Views {
                    image,
                    depth: image,
                    size: [of.Width as u32, of.Height],
                    slices: 1,
                    depth_size: [of.Width as u32, of.Height],
                })
        };
        let (Some((of, image)), Some((seen, depth))) = (image, depth) else {
            once!(?role, "no stand-in for the indirect light: other tables");
            // With the image and no depth: the light around, without a
            // direction, if that is asked for.
            let bound = image.is_some_and(|(of, image)| without_depth(&of, image));
            if role == Role::Miss {
                crate::ambient::note_miss(if bound { MissNote::Bound } else { MissNote::NotReady });
            }
            return bound;
        };
        // (R32_UINT holding R9G9B9E5; R11G11B10_FLOAT.)
        let format = if matches!(role, Role::Resolve | Role::ResolveCheckerboard) { 42 } else { 26 };
        let volume = of.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        // The miss program's image is of half the picture's size, its depth
        // (32-bit) of the whole.
        let sizes = match role {
            Role::Miss => {
                use windows::Win32::Graphics::Dxgi::Common::{
                    DXGI_FORMAT_D32_FLOAT, DXGI_FORMAT_D32_FLOAT_S8X24_UINT, DXGI_FORMAT_R32_FLOAT,
                    DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_R32G8X24_TYPELESS,
                };
                matches!(
                    seen.Format,
                    DXGI_FORMAT_R32_TYPELESS
                        | DXGI_FORMAT_R32_FLOAT
                        | DXGI_FORMAT_D32_FLOAT
                        | DXGI_FORMAT_R32G8X24_TYPELESS
                        | DXGI_FORMAT_D32_FLOAT_S8X24_UINT
                ) && seen.Width >= of.Width
                    && seen.Height >= of.Height
                    && seen.Width <= of.Width * 4
            }
            _ => (seen.Width, seen.Height) == (of.Width, of.Height),
        };
        if of.Format.0 != format || !sizes || volume != matches!(role, Role::Air | Role::Alpha) {
            once!(?role, format = of.Format.0, "no stand-in for the indirect light: another image");
            // The image is the rays', the depth found is not the picture's.
            if without_depth(&of, image) {
                crate::ambient::note_miss(MissNote::Bound);
                return true;
            }
            if role == Role::Miss {
                crate::ambient::note_miss(MissNote::NotReady);
            }
            return false;
        }
        let ran = crate::ambient::after(list, role, &Views {
            image,
            depth,
            size: [of.Width as u32, of.Height],
            slices: u32::from(of.DepthOrArraySize),
            depth_size: [seen.Width as u32, seen.Height],
        });
        if ran && role == Role::Miss {
            crate::ambient::note_miss(MissNote::Ran(layer));
        }
        ran
    }

    /// The probe images a skin draw of `p` reads (`crate::ambient::SKIN_ATLAS`,
    /// `SKIN_LAYERS`), given the stand-in's light at the frame's first such
    /// draw (`crate::ambient::skin_draw`). Whether it recorded anything.
    fn skin(&self, list: &HostList, p: &HostPipeline) -> bool {
        use crate::ambient::{SKIN_ATLAS, SKIN_LAYERS};
        // The texture a stage reads at a place of a table.
        let read = |s: &crate::pipeline::host::Stage, (slot, offset): (u8, u32)| -> Option<usize> {
            s.translated().used.iter().find(|u| {
                u.kind == ResourceType::Srv && u.root == RootType::Table && (u.slot, u.table_offset_dwords) == (slot, offset)
            })?;
            let Some(Root::Table(table)) = self.roots_ref(false).get(usize::from(slot)) else {
                return None;
            };
            match crate::descriptor::view(table + u64::from(offset) * 4)? {
                View::Shader(r, _) if r != 0 => Some(r),
                _ => None,
            }
        };
        // A stage named for skin that reads both: its screen-space passes
        // (named for it too) do not.
        let both = p
            .stages
            .iter()
            .filter(|s| s.shader.skin)
            .find_map(|s| Some((read(s, SKIN_ATLAS)?, read(s, SKIN_LAYERS)?)));
        crate::ambient::skin_draw(list, both)
    }

    /// What the bound compute pipeline's table holds at (root parameter,
    /// dwords into the table) for an unordered-access view, for a log line:
    /// whether the shader uses it, the resource's format, dimension, size,
    /// levels and layers, and the view's format, dimension and level.
    fn uav_note(&self, t: &crate::pipeline::Translated, (slot, offset): (u8, u32)) -> String {
        let used = t.used.iter().find(|u| u.root == RootType::Table && (u.slot, u.table_offset_dwords) == (slot, offset));
        let Some(used) = used else {
            return "not used".into();
        };
        let Some(Root::Table(table)) = self.roots_ref(true).get(usize::from(slot)) else {
            return format!("{:?}, no table", used.kind);
        };
        let Some(view) = crate::descriptor::view(table + u64::from(offset) * 4) else {
            return format!("{:?}, no view", used.kind);
        };
        let (resource, words, uav) = match &view {
            View::Unordered(r, _, w) => (*r, *w, true),
            View::Shader(r, w) => (*r, *w, false),
            other => return format!("{:?}, {}", used.kind, format!("{other:?}").chars().take(40).collect::<String>()),
        };
        let Some(host) = crate::resource::host_resource(resource as This) else {
            return format!("{:?}, no host resource", used.kind);
        };
        // SAFETY: a live resource.
        let d = unsafe { host.GetDesc() };
        let of_view = match (words, uav) {
            (None, _) => "own".to_owned(),
            (Some(w), true) => {
                let v = crate::descriptor::host::uav_desc(&w);
                // SAFETY: the union's first fields, as written by the title.
                let mip = unsafe { v.Anonymous.Texture2D.MipSlice };
                format!("{} dim {} mip {mip}", v.Format.0, v.ViewDimension.0)
            }
            (Some(w), false) => format!("{} (title)", w[0]),
        };
        format!(
            "{:?} resource {} dim {} {}x{}x{} mips {} view {}",
            used.kind, d.Format.0, d.Dimension.0, d.Width, d.Height, d.DepthOrArraySize, d.MipLevels, of_view
        )
    }

    /// The view a shader of the bound pipeline reads through a table, at
    /// (root parameter, dwords into the table): its texture's or buffer's
    /// description and its place in the bound view heap. Tables made afresh
    /// for the draw are found where they were made (`ambient_tables`).
    /// The format of the shader-resource view a compute shader of the bound
    /// pipeline reads through a table at (root parameter, dwords into the
    /// table), if the title gave it a description of its own.
    fn table_view_format(&self, t: &crate::pipeline::Translated, (slot, offset): (u8, u32)) -> Option<u32> {
        t.used.iter().find(|u| {
            u.kind == ResourceType::Srv && u.root == RootType::Table && (u.slot, u.table_offset_dwords) == (slot, offset)
        })?;
        let Some(Root::Table(table)) = self.roots_ref(true).get(usize::from(slot)) else {
            return None;
        };
        match crate::descriptor::view(table + u64::from(offset) * 4)? {
            View::Shader(_, Some(desc)) => Some(desc[0]),
            _ => None,
        }
    }

    fn table_view(
        &self,
        t: &crate::pipeline::Translated,
        compute: bool,
        kind: ResourceType,
        (slot, offset): (u8, u32),
    ) -> Option<(D3D12_RESOURCE_DESC, D3D12_GPU_DESCRIPTOR_HANDLE)> {
        let heap = (self.heaps[0] != 0).then(|| crate::descriptor::heap(self.heaps[0] as This).host()).flatten()?;
        t.used.iter().find(|u| {
            u.kind == kind && u.root == RootType::Table && (u.slot, u.table_offset_dwords) == (slot, offset)
        })?;
        let Some(Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
            return None;
        };
        let resource = match crate::descriptor::view(table + u64::from(offset) * 4)? {
            View::Shader(r, _) | View::Unordered(r, ..) => r,
            _ => return None,
        };
        let start = match self.ambient_tables.iter().find(|m| m.0 == slot) {
            Some(m) => m.1,
            None => self.user_value(compute, slot, RootType::Table, 0),
        };
        let host = crate::resource::host_resource(resource as This)?;
        // SAFETY: a live resource.
        let desc = unsafe { host.GetDesc() };
        Some((desc, heap.gpu_handle((start + offset * 4) / 32)))
    }

    /// The place in the bound view heap of the view a shader of the bound
    /// pipeline reads through a table at (root parameter, dwords into the
    /// table), whatever it views (buffers too).
    fn table_handle(
        &self,
        t: &crate::pipeline::Translated,
        compute: bool,
        kind: ResourceType,
        (slot, offset): (u8, u32),
    ) -> Option<D3D12_GPU_DESCRIPTOR_HANDLE> {
        let heap = (self.heaps[0] != 0).then(|| crate::descriptor::heap(self.heaps[0] as This).host()).flatten()?;
        t.used.iter().find(|u| {
            u.kind == kind && u.root == RootType::Table && (u.slot, u.table_offset_dwords) == (slot, offset)
        })?;
        let start = match self.ambient_tables.iter().find(|m| m.0 == slot) {
            Some(m) => m.1,
            None => self.user_value(compute, slot, RootType::Table, 0),
        };
        Some(heap.gpu_handle((start + offset * 4) / 32))
    }

    /// The light probe after a draw or dispatch (`crate::lightprobe`).
    fn light_probe(&mut self, list: &HostList, p: &HostPipeline, compute: bool) {
        use crate::lightprobe::{AVERAGE, BEFORE, LUX_IN, LUX_OUT, Role};
        let Some(stage) = p.stages.iter().find(|s| s.shader.probe.is_some()) else {
            return;
        };
        let t = stage.translated();
        let done = match (stage.shader.probe, compute) {
            (Some(Role::Exposure), false) => match (
                self.table_handle(t, false, ResourceType::Srv, AVERAGE),
                self.table_handle(t, false, ResourceType::Srv, BEFORE),
            ) {
                (Some(a), Some(b)) => crate::lightprobe::after_exposure(list, a, b),
                _ => {
                    once!("light probe: the exposure program's inputs are not where they were");
                    false
                }
            },
            (Some(Role::Lux), true) => match (
                self.table_handle(t, true, ResourceType::Srv, LUX_IN),
                self.table_handle(t, true, ResourceType::Uav, LUX_OUT),
            ) {
                (Some(a), Some(b)) => crate::lightprobe::after_lux(list, a, b),
                _ => {
                    once!("light probe: the lux program's views are not where they were");
                    false
                }
            },
            _ => false,
        };
        if done {
            self.host_pipeline = 0;
            self.clear_host_roots(1);
        }
    }

    /// What a draw or dispatch runs, for the device-removed report
    /// (diagnostics): the pipeline, then per stage the user data it gets
    /// (with the view at that heap index, if one is), the host addresses
    /// of its root views and the views its tables name.
    #[cfg(feature = "diagnostics")]
    fn op_text(&self, kind: String, compute: bool) -> String {
        use std::fmt::Write;
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return kind;
        };
        let mut text = format!("{kind} {}", p.name);
        // What it draws into (a dispatch writes through its views below).
        if !compute {
            let described = |t: usize| {
                crate::resource::host_made(t as This).map(|r| {
                    // SAFETY: a live resource.
                    let d = unsafe { r.GetDesc() };
                    format!("{t:#x} {}x{} f{}", d.Width, d.Height, d.Format.0)
                })
            };
            let targets: Vec<String> = self.targets.iter().filter_map(|&t| described(t)).collect();
            let _ = write!(text, " targets {targets:?} depth {:?} state [{}]", described(self.depth), p.state);
            // The title's scissor and viewport at this draw (the first of
            // each): the title draws what it sees through a
            // portal (a window, from inside a room) under the portal's
            // rectangle, and the listing did not say which draws those are.
            if let Some(r) = self.scissors.first() {
                let _ = write!(text, " scissor [{} {} {} {}]", r.left, r.top, r.right, r.bottom);
            }
            if let Some(v) = self.viewports.first() {
                let _ = write!(
                    text,
                    " viewport [{} {} {} {} depth {}..{}]",
                    v.TopLeftX, v.TopLeftY, v.Width, v.Height, v.MinDepth, v.MaxDepth
                );
            }
        }
        let views = (self.heaps[0] != 0)
            .then(|| crate::descriptor::heap(self.heaps[0] as This).host())
            .flatten();
        for stage in &p.stages {
            let t = stage.translated();
            let _ = write!(text, " | {}:", stage.shader.hash);
            for u in &t.host.user_data {
                let v = match u.root {
                    RootType::Other(kind) => self.host_word(compute, kind, u.slot, u.dword, None),
                    _ => self.user_value(compute, u.slot, u.root, u.dword),
                };
                let _ = write!(text, " u{}={v:#x}", u.index);
                let index = if u.root == RootType::Table { v / 32 } else { v };
                if let Some(slot) = views.and_then(|h| h.describe_slot(index)) {
                    let _ = write!(text, " [heap {index}: {slot}]");
                }
            }
            for &(slot, _) in stage.root_cbvs.iter().chain(&stage.root_srvs).chain(&stage.root_uavs) {
                if let Some(Root::View(address)) = self.roots_ref(compute).get(usize::from(slot)) {
                    let host = crate::shadow::find(*address, 1)
                        .map(|s| (s.gpu(*address), s.left(*address)));
                    let _ = write!(text, " root{slot}={address:#x} host {host:#x?}");
                }
            }
        }
        let _ = write!(text, " tables {:?}", self.reads(compute));
        if !compute && !list_slots().is_empty() {
            text.push_str(&self.slots_text());
        }
        text
    }

    /// For the frame listing, after a draw whose shader `VICTORY_LIST_SLOTS`
    /// names: the heap slots it will pick textures from by index, and what
    /// the title and the host hold there (one `~slot` line each), with the
    /// words they were read from (`~raw` lines, to decode offline what is
    /// not decoded here).
    ///
    /// Where the slots are, for the title's character shaders
    /// (`PS_DeferredPedTexturedNC`, from their native code): in the small
    /// buffers and constants of the draw's own table (every word of those
    /// that names a texture view gets a line); in the material record, at
    /// the byte offset the draw's constants (table 1, dword 56) hold at
    /// 0x1c, of the buffer at table 0, dword 160; and in the record at the
    /// byte offset the second root constant holds of the buffer at table 0,
    /// dword 688. A word that is a small number by chance and names a
    /// texture gets a line too.
    #[cfg(feature = "diagnostics")]
    fn slots_text(&self) -> String {
        use std::fmt::Write;
        const MATERIALS: u32 = 160;
        const GLOBAL: u32 = 688;
        const DRAW_CONSTANTS: u32 = 56;
        let wanted = list_slots();
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return String::new();
        };
        let Some(stage) = p.stages.iter().find(|s| wanted.iter().any(|w| s.shader.hash.starts_with(w.as_str())))
        else {
            return String::new();
        };
        let Some(heap) = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())
        else {
            return String::new();
        };
        let t = stage.translated();
        let mut text = String::new();
        let entry = |slot: u8, dwords: u32| -> Option<View> {
            let Some(Root::Table(table)) = self.roots_ref(false).get(usize::from(slot)) else {
                return None;
            };
            crate::descriptor::view(table + u64::from(dwords) * 4)
        };
        let mut material = None;
        for u in t.used.iter().filter(|u| u.root == RootType::Table && u.kind != ResourceType::Sampler) {
            let label = format!("s{}+{}", u.slot, u.table_offset_dwords);
            let Some(view) = entry(u.slot, u.table_offset_dwords) else {
                let _ = write!(text, "\n    ~table {label} no view");
                continue;
            };
            let range = match &view {
                View::Constant(address, size) => Some((*address, u64::from(*size))),
                other => crate::descriptor::host::buffer_range(other),
            };
            match range {
                // A small buffer or constants: its words.
                Some((address, len)) if len <= 2048 => {
                    Self::slot_words(&mut text, heap, &label, address, len as usize);
                    if u.slot == 1 && u.table_offset_dwords == DRAW_CONSTANTS && len >= 0x20 {
                        let mut word = [0u8; 4];
                        if crate::host::read_into((address + 0x1c) as *const u8, &mut word) {
                            material = Some(u32::from_le_bytes(word));
                        }
                    }
                }
                Some(_) => {}
                // A texture read through the table: the title slot it sits in.
                None => {
                    let Some(Root::Table(table)) = self.roots_ref(false).get(usize::from(u.slot)) else {
                        continue;
                    };
                    match heap.index(table + u64::from(u.table_offset_dwords) * 4) {
                        Some(index) => text.push_str(&Self::slot_line(heap, &format!("table:{label}"), 0, index)),
                        None => {
                            let _ = write!(text, "\n    ~table {label} title=[{}]", view_state(Some(&view)));
                        }
                    }
                }
            }
        }
        let uses = |slot: u8, dwords: u32| {
            t.used.iter().any(|u| u.root == RootType::Table && u.slot == slot && u.table_offset_dwords == dwords)
        };
        if let Some(at) = material
            && uses(0, MATERIALS)
            && let Some((base, len)) = entry(0, MATERIALS).as_ref().and_then(crate::descriptor::host::buffer_range)
        {
            let at = u64::from(at);
            let _ = write!(text, "\n    ~material record at {at:#x} of the buffer at {base:#x} bytes {len}");
            if at + 64 <= len {
                Self::slot_words(&mut text, heap, "M", base + at, 64);
            }
            if at + 1936 + 512 <= len {
                Self::slot_words(&mut text, heap, "M+1936", base + at + 1936, 512);
            }
        }
        if uses(0, GLOBAL)
            && let Some(slot) = t.used.iter().find(|u| u.root == RootType::Constants).map(|u| u.slot)
            && let Some(Root::Constants(words)) = self.roots_ref(false).get(usize::from(slot))
            && let Some(&at) = words.get(1)
            && let Some((base, len)) = entry(0, GLOBAL).as_ref().and_then(crate::descriptor::host::buffer_range)
        {
            let at = u64::from(at);
            let _ = write!(text, "\n    ~root constants {words:08x?}: record at {at:#x} of the buffer at {base:#x} bytes {len}");
            if at + 64 <= len {
                Self::slot_words(&mut text, heap, "G", base + at, 64);
            }
        }
        text
    }

    /// Up to 512 bytes of title memory at `address` as hex words (a `~raw`
    /// line), and a `~slot` line for every word of them that names a
    /// texture view in `heap`.
    #[cfg(feature = "diagnostics")]
    fn slot_words(text: &mut String, heap: &crate::descriptor::Heap, label: &str, address: u64, len: usize) {
        use std::fmt::Write;
        let mut bytes = vec![0u8; len.min(512) & !3];
        if bytes.is_empty() || !crate::host::read_into(address as *const u8, &mut bytes) {
            let _ = write!(text, "\n    ~raw {label} at {address:#x} bytes {len}: unreadable");
            return;
        }
        let words: Vec<u32> =
            bytes.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        let _ = write!(text, "\n    ~raw {label} at {address:#x} bytes {len}:");
        for w in &words {
            let _ = write!(text, " {w:08x}");
        }
        for (i, &index) in words.iter().enumerate() {
            let names = index != 0
                && heap
                    .handle(index)
                    .and_then(crate::descriptor::view)
                    .as_ref()
                    .is_some_and(crate::descriptor::host::is_texture_view);
            if names {
                text.push_str(&Self::slot_line(heap, label, i * 4, index));
            }
        }
    }

    /// One `~slot` line: where the slot number was read (`from`, byte
    /// `at`), what the title's heap holds in slot `index` with the state
    /// of that texture ([`view_state`]), what the host slot was made from,
    /// and what the queue of textures picked by index knows of it.
    #[cfg(feature = "diagnostics")]
    fn slot_line(heap: &crate::descriptor::Heap, from: &str, at: usize, index: u32) -> String {
        let title = heap.handle(index).and_then(crate::descriptor::view);
        let host: String = heap
            .host()
            .and_then(|h| h.describe_slot(index))
            .unwrap_or_else(|| "none".into())
            .chars()
            .take(90)
            .collect();
        let queue = match heap.host() {
            Some(h) => h.texture_slot_state(index, crate::frame::current()),
            None => "no host heap".into(),
        };
        format!(
            "\n    ~slot from={from}+{at:#x} slot={index} title=[{}] host=[{host}] queue=[{queue}]",
            view_state(title.as_ref())
        )
    }

    /// A mesh draw under `VICTORY_MESH_TEST=scissor` rasterises one pixel:
    /// the scissors before it (`on`), the title's after it.
    fn mesh_scissor(&self, list: &HostList, on: bool) {
        if mesh_test() != 2 {
            return;
        }
        if on {
            let one = RECT { left: 0, top: 0, right: 1, bottom: 1 };
            crate::draw::scissors(list, &vec![one; self.scissors.len().max(1)]);
        } else if !self.scissors.is_empty() {
            crate::draw::scissors(list, &self.scissors);
        }
    }

    /// Runs a mesh dispatch of `x` groups on the host (the title's mesh
    /// programs are one-dimensional).
    pub(crate) fn dispatch_mesh(&mut self, list: &HostList, x: u32) {
        self.window = None;
        #[cfg(feature = "diagnostics")]
        self.trace("mesh", x, 0);
        let prepared = if mesh_test() != 1 && mesh_kept(self.pipeline) {
            self.prepare_for(list, false, true)
        } else {
            Prepare::Dropped
        };
        if prepared == Prepare::MaskedOut {
            return;
        }
        let ran = prepared == Prepare::Ready
            && match list.list.cast::<ID3D12GraphicsCommandList6>() {
                Ok(l6) => {
                    #[cfg(feature = "diagnostics")]
                    list.note_op(|| self.op_text(format!("mesh {x}"), false));
                    self.mesh_scissor(list, true);
                    #[cfg(feature = "diagnostics")]
                    if let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) {
                        list.ran_indirect(p.pso.as_raw() as usize, &p.name, crate::host::indirects::DIRECT, x, &self.user);
                    }
                    // (The host takes 65,535 groups in a dimension: more is
                    // undefined there.)
                    if x > 65_535 {
                        once!(x, "a mesh dispatch of more groups than the host takes: cut");
                    }
                    #[cfg(feature = "diagnostics")]
                    self.mark_drawn(list);
                    #[cfg(feature = "diagnostics")]
                    self.log_op(list, false, || format!("mesh {}", x.min(65_535)));
                    // SAFETY: an open list with everything set.
                    unsafe { l6.DispatchMesh(x.min(65_535), 1, 1) };
                    #[cfg(feature = "diagnostics")]
                    if let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) {
                        crate::host::rtstamps::mesh_direct(p.pso.as_raw() as usize, &p.name, x.min(65_535));
                    }
                    self.drew(list, crate::pipeline::host_pipeline(self.pipeline as This));
                    self.mesh_scissor(list, false);
                    list.draw_counts.drew();
                    true
                }
                Err(_) => false,
            };
        if !ran {
            list.draw_counts.dropped();
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }

    /// The walls trace (`crate::host::walls_trace`): one log line per
    /// frame with the draws of its main pass (four or more colour targets)
    /// by scissor rectangle, and how often each of the title's culling
    /// programs was dispatched. The title clips what it draws
    /// through a window or door to that opening's rectangle while it holds
    /// the camera to be in a room (run 182, frame 1529: 1,386 draws under
    /// `531 0 1789 1337`); in a launch without the room's walls the same
    /// shot has no such rectangle (run 187, frame 1414). The line shows
    /// the frame in which that changes.
    fn walls_census(&self, p: &HostPipeline, compute: bool) {
        const CULL: [(&str, &str); 9] = [
            ("55679a0547649d0b", "tree"),
            ("89d08e561897d4e5", "tree_imposter"),
            ("9209777e8face9dd", "grass"),
            ("17af15c4015cb4b6", "prop"),
            ("fdd56d97a806bcca", "prop_nocull"),
            ("42f717f1b4d18e94", "simple"),
            ("1c4b3c0547e3e6fa", "slod"),
            ("9146291b38ea9ce1", "meshlet_args"),
            ("42683eebec081520", "depth_pyramid_cpu_occlusion"),
        ];
        type Census = (u64, std::collections::BTreeMap<[i32; 4], u32>, [u32; 9]);
        static CENSUS: std::sync::Mutex<Census> =
            std::sync::Mutex::new((u64::MAX, std::collections::BTreeMap::new(), [0; 9]));
        let frame = crate::frame::current();
        let mut census = CENSUS.lock().unwrap_or_else(|e| e.into_inner());
        if census.0 != frame {
            let draws: u32 = census.1.values().sum();
            if draws > 0 {
                let mut rects: Vec<([i32; 4], u32)> = census.1.iter().map(|(r, n)| (*r, *n)).collect();
                rects.sort_unstable_by_key(|r| std::cmp::Reverse(r.1));
                let scissors: Vec<String> = rects
                    .iter()
                    .take(5)
                    .map(|(r, n)| format!("{} {} {} {} x{n}", r[0], r[1], r[2], r[3]))
                    .collect();
                let counts = census.2;
                let culling: Vec<String> = CULL
                    .iter()
                    .zip(counts)
                    .filter(|(_, n)| *n > 0)
                    .map(|(c, n)| format!("{}={n}", c.1))
                    .collect();
                tracing::info!(
                    frame = census.0,
                    main_pass_draws = draws,
                    rectangles = rects.len(),
                    scissors = ?scissors,
                    culling = ?culling,
                    "walls trace: the frame's main pass by scissor rectangle, and its culling dispatches"
                );
            }
            census.0 = frame;
            census.1.clear();
            census.2 = [0; 9];
        }
        if compute {
            for (i, c) in CULL.iter().enumerate() {
                if p.stages.iter().any(|s| s.shader.hash.as_str() == c.0) {
                    census.2[i] += 1;
                }
            }
        } else if self.targets.iter().filter(|&&t| t != 0).count() >= 4 {
            let r = self.scissors.first().map_or([0; 4], |r| [r.left, r.top, r.right, r.bottom]);
            *census.1.entry(r).or_insert(0) += 1;
        }
    }

    fn roots_ref(&self, compute: bool) -> &Vec<Root> {
        if compute {
            &self.compute
        } else {
            &self.graphics
        }
    }

    fn table_entry(&self, list: &HostList, u: &UsedResource, compute: bool) {
        let Some(Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
            return;
        };
        let handle = table + u64::from(u.table_offset_dwords) * 4;
        let Some(heap) = self.heap_of(handle) else {
            return;
        };
        let (Some(host), Some(index)) = (heap.host(), heap.index(handle)) else {
            return;
        };
        if let Some(view) = host.mirror(index, handle, true) {
            readable(list, u.kind, &view);
            // Up to date by this draw: not the texture pass's to make.
            if crate::descriptor::host::is_texture_view(&view) {
                host.texture_slot_tabled(index, true);
            } else {
                host.slot_tabled(index);
            }
        }
    }

    /// The descriptors a shader reads through tables. Tables holding a
    /// constant buffer are made afresh for the draw in dynamic slots, with
    /// the constant data copied to upload memory when the list is
    /// submitted: the host wants constant buffers 256-byte aligned, the
    /// console only 16. Returns those tables' new byte offsets by root
    /// parameter; the other tables' slots are made from the title's.
    ///
    /// Within a list, the same table holding the same descriptors is made
    /// once: its constant data is copied at submission either way, and the
    /// big tables the world binds would otherwise take hundreds of slots per
    /// draw, wrapping the dynamic slots onto lists not yet submitted.
    ///
    /// `half`: the table descriptors the shader moves sixteen bits a
    /// channel as unsigned integers (`HostShader::half_views`). A table
    /// with a 16-bit float or signed buffer view at one of them is made
    /// afresh as well, with that view in the unsigned format of the same
    /// layout (`descriptor::host::half_view`): the title's own slot keeps
    /// the title's format for the shaders that read it as floats.
    pub(crate) fn tables(
        &mut self,
        list: &HostList,
        plan: &TablePlan,
        half: &[(u8, u32)],
        compute: bool,
    ) -> Few<(u8, u32), 16> {
        parts!(parts);
        let mut fresh = [0u64; 4];
        let selected_slot = |mask: &[u64; 4], slot: u8| mask[usize::from(slot / 64)] & (1u64 << (slot % 64)) != 0;
        for group in &plan.groups {
            let slot = group.slot;
            let needs_snapshot = group.has_cbv
                || match self.roots_ref(compute).get(usize::from(slot)) {
                    Some(&Root::Table(table)) => self.heap_of(table).is_some_and(|heap| {
                        heap.host()
                            .is_some_and(|host| group.needs_snapshot(heap, host.count(), table))
                    }),
                    _ => false,
                };
            if needs_snapshot {
                fresh[usize::from(slot / 64)] |= 1u64 << (slot % 64);
            }
        }
        // The view shown in place of the title's at dword `at` of the table
        // in root parameter `slot`, if the shader moves halves there and
        // the title's view is a 16-bit float or signed buffer view.
        let halved = |state: &Self, slot: u8, at: u32| -> Option<View> {
            if !half.contains(&(slot, at)) {
                return None;
            }
            let Some(&Root::Table(table)) = state.roots_ref(compute).get(usize::from(slot)) else {
                return None;
            };
            crate::descriptor::host::half_view(&crate::descriptor::view(table + u64::from(at) * 4)?)
        };
        for &(slot, at) in half {
            let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
                continue;
            };
            let Some(view) = crate::descriptor::view(table + u64::from(at) * 4) else {
                continue;
            };
            if crate::descriptor::host::half_view(&view).is_some() {
                fresh[usize::from(slot / 64)] |= 1u64 << (slot % 64);
            } else if let Some(format) = crate::descriptor::host::half_inexact(&view) {
                once!(
                    format,
                    "a shader moves a buffer's 16-bit channels as integers through a view whose values the console converts: they are read and written unconverted"
                );
            }
        }
        part!(parts, TABLES_SETUP);
        for u in &plan.direct {
            if !selected_slot(&fresh, u.slot) {
                self.table_entry(list, u, compute);
            }
        }
        part!(parts, TABLES_DIRECT);
        let mut made = Few::default();
        for group in &plan.groups {
            let slot = group.slot;
            if !selected_slot(&fresh, slot) {
                continue;
            }
            let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
                continue;
            };
            let Some(heap) = self.heap_of(table) else {
                continue;
            };
            if heap.samplers() || (table - heap.start) % 32 != 0 {
                continue;
            }
            let Some(host) = heap.host() else {
                continue;
            };
            let mut selected: Few<u32, 8> = Few::default();
            for index in &group.indexed {
                let constant = self.user_value(
                    compute,
                    index.constant_slot,
                    RootType::Constants,
                    index.constant_dword,
                );
                // The shader adds i32 byte offsets and shifts by 5.
                selected.push(index.byte_offset.wrapping_add(constant << index.shift) / 32);
            }
            // The descriptors the shader moves halves through are made too,
            // and the table reaches them: they may lie past the range starts
            // the entries give (a range of several views names only its
            // first; review on #927).
            let mut has_half = false;
            for &(s, at) in half {
                if s == slot {
                    has_half = true;
                    selected.push(at / 8);
                }
            }
            selected.sort_dedup();
            let n = (group.max_dword / 8).max(selected.last().copied().unwrap_or(0)) + 1;
            let last = table.checked_add(u64::from(n - 1) * 32);
            if n > crate::descriptor::host::DYNAMIC
                || last.and_then(|handle| heap.index(handle)).is_none()
            {
                once!(slot, n, "fresh descriptor table exceeds the available span");
                continue;
            }
            // The table and what its entries hold (record words).
            // Cache the first 64 slots' record words on the stack so the fill
            // loop below avoids a second unaligned read of title memory.
            let mut cached_words = [[0u32; 3]; 64];
            let key = {
                let mut h = RecordHash::default();
                for k in 0..n {
                    let at = table + u64::from(k) * 32;
                    // SAFETY: a descriptor slot in title memory.
                    let words = unsafe { (at as *const [u32; 3]).read_unaligned() };
                    if (k as usize) < cached_words.len() {
                        cached_words[k as usize] = words;
                    }
                    h.add(words);
                    // (Another table than the same slots made for a shader
                    // that reads them in the title's formats.)
                    if has_half && half.contains(&(slot, k * 8)) {
                        h.add([0x6861_6c66, k, 1]);
                    }
                }
                (table, n, h.0)
            };
            // Who reads of it, and as what, as far as [`readable`] goes by it.
            // `plan` is a unique `&TablePlan` whose alignment >= 2 lets bit 0 pack `STORES`.
            const { assert!(std::mem::align_of::<TablePlan>() >= 2) };
            let tested_depth = TESTED_DEPTH.get().0;
            let reader = (std::ptr::from_ref(plan) as usize | usize::from(STORES.get()), tested_depth);
            let part = self.part;
            part!(parts, TG_KEY);
            if let Some(known) =
                self.fresh_tables.get_mut(&key).filter(|known| known.part == part || !made_before_a_cut(crate::toggled!("VICTORY_CUT_TABLES")))
            {
                let first = known.first;
                // This reader had it brought up to date, and nothing in the
                // list changed since: nothing to do again.
                let once = ready_once() && selected.is_empty() && !group.has_uav;
                if once
                    && known.epoch == list.epoch()
                    && let Some(pos) = known.ready[..usize::from(known.ready_len)]
                        .iter()
                        .position(|r| *r == reader)
                {
                    if known.ready_depth & (1u8 << pos) != 0 {
                        TESTED_DEPTH.set((tested_depth, true));
                    }
                    made.push((slot, first * 32));
                    part!(parts, TG_READY);
                    continue;
                }
                #[cfg(feature = "diagnostics")]
                let walk = crate::copystat::table_walk(once, known.epoch, list.epoch());
                let depth_before = TESTED_DEPTH.get();
                TESTED_DEPTH.set((depth_before.0, false));
                let recording = self.recording;
                // (Its own marks: the walk's whole time stays in `TG_WALK`.)
                parts!(walk_parts);
                let entry_ready = walk_entry_ready();
                for u in &group.non_cbv_entries {
                    let k = u.table_offset_dwords / 8;
                    if (k as usize) < cached_words.len() && u.table_offset_dwords % 8 == 0 {
                        let w = cached_words[k as usize];
                        if w[0] != crate::descriptor::VIEW_TAG {
                            continue;
                        }
                        if entry_ready {
                            // As a making does (`MakeListed::Cached` below): a
                            // shader view this recording made readable at this
                            // epoch with this tested depth needs nothing more;
                            // the depth bit is all it adds.
                            let tested = TESTED_DEPTH.get();
                            let found = crate::descriptor::host::with_listed_by_words(recording, w, |entry_idx, mut listed, view| {
                                part!(walk_parts, WK_LOOKUP);
                                if entry_left(u.kind, &listed, list.epoch(), tested.0) {
                                    if listed.ready.2 {
                                        TESTED_DEPTH.set((tested.0, true));
                                    }
                                    part!(walk_parts, WK_SKIPPED);
                                    return None;
                                }
                                TESTED_DEPTH.set((tested.0, false));
                                readable(list, u.kind, view);
                                let depth = TESTED_DEPTH.get().1;
                                TESTED_DEPTH.set((tested.0, tested.1 || depth));
                                part!(walk_parts, WK_READABLE);
                                (u.kind == ResourceType::Srv).then(|| {
                                    listed.ready = (list.epoch(), tested.0, depth);
                                    (entry_idx, listed)
                                })
                            });
                            if let Some(noted) = found {
                                // (Noted once the cache is no longer borrowed.)
                                if let Some((entry_idx, listed)) = noted {
                                    crate::descriptor::host::note_listed_at(recording, entry_idx, listed);
                                }
                                continue;
                            }
                        } else if crate::descriptor::host::with_listed_view_by_words(recording, w, |view| {
                            part!(walk_parts, WK_LOOKUP);
                            readable(list, u.kind, view);
                            part!(walk_parts, WK_READABLE);
                        })
                        .is_some()
                        {
                            continue;
                        }
                        if let Some(view) = crate::descriptor::view_at(w[1], w[2]) {
                            part!(walk_parts, WK_LOOKUP);
                            readable(list, u.kind, &view);
                            part!(walk_parts, WK_READABLE);
                        }
                        continue;
                    }
                    let handle = table + u64::from(u.table_offset_dwords) * 4;
                    if let Some(view) = crate::descriptor::view(handle) {
                        part!(walk_parts, WK_LOOKUP);
                        readable(list, u.kind, &view);
                        part!(walk_parts, WK_READABLE);
                    }
                }
                for &k in selected.iter() {
                    if group.entry(k).is_some() {
                        continue;
                    }
                    let handle = table + u64::from(k) * 32;
                    if let Some(view) = crate::descriptor::view(handle)
                        && let Some(kind) = view_kind(&view)
                    {
                        readable(list, kind, &view);
                    }
                }
                let depth = TESTED_DEPTH.get().1;
                TESTED_DEPTH.set((depth_before.0, depth_before.1 || depth));
                if once {
                    // (The epoch as it is now: what this changed itself it
                    // need not do again.)
                    let epoch = list.epoch();
                    if known.epoch != epoch {
                        known.epoch = epoch;
                        known.ready_len = 0;
                        known.ready_depth = 0;
                    }
                    let len = usize::from(known.ready_len);
                    if len < known.ready.len() {
                        known.ready[len] = reader;
                        if depth {
                            known.ready_depth |= 1u8 << len;
                        }
                        known.ready_len += 1;
                    }
                }
                made.push((slot, first * 32));
                #[cfg(feature = "diagnostics")]
                crate::copystat::table_walked(walk, list.epoch());
                part!(walk_parts, WK_END);
                part!(parts, TG_WALK);
                continue;
            }
            let Some(first) = host.dynamic(n) else {
                // No room: the draw must not run with the title's own
                // offsets (slots never made for it); `bind` drops it.
                made.push((slot, u32::MAX));
                continue;
            };
            #[cfg(feature = "diagnostics")]
            let at = crate::copystat::sub_since(crate::copystat::finer::SLOTS_TAKEN, &parts, 0);
            self.fresh_tables.insert(key, FreshTable::new(first, part));
            #[cfg(feature = "diagnostics")]
            let at = crate::copystat::sub_since(crate::copystat::finer::SLOTS_NOTED, &parts, at);
            #[cfg(feature = "diagnostics")]
            crate::copystat::table_made(key.0 ^ (u64::from(key.1) << 52) ^ key.2.rotate_left(29), group.has_cbv);
            #[cfg(feature = "diagnostics")]
            let at = crate::copystat::sub_since(crate::copystat::finer::SLOTS_COUNTED, &parts, at);
            self.dynamic
                .push((std::ptr::from_ref(heap) as usize, first, n));
            // The title's own slots of this table: what the draw reads of
            // them it brings up to date here, in the dynamic slots.
            let title_first = heap.index(table).filter(|first| first + n <= host.count());
            // They are such a table's, whatever they hold. (Of a big one,
            // which may lie over slots shaders pick by index, only the ones
            // the shader names.)
            if let Some(title) = title_first {
                if n <= 64 {
                    host.slot_tabled_range(title, n);
                } else {
                    for &(k, _) in &group.by_descriptor {
                        if k < n {
                            host.slot_tabled(title + k);
                        }
                    }
                }
            }
            #[cfg(feature = "diagnostics")]
            let at = crate::copystat::sub_since(crate::copystat::finer::SLOTS_TITLE, &parts, at);
            let list_views = crate::descriptor::host::list_views();
            let dynamic_view_fast = crate::toggled!("VICTORY_DYNAMIC_VIEW_FAST");
            if self.recording == 0 {
                static NEXT: AtomicU64 = AtomicU64::new(1);
                self.recording = NEXT.fetch_add(1, Ordering::Relaxed);
            }
            let recording = self.recording;
            // Batch descriptor copies (`copy_from` / static null copies) and keep
            // dynamic-slot resources directly on this list's `kept_dynamic`.
            let table_batch = crate::descriptor::host::copies_begin(recording);
            let mut list_epoch = list.epoch();
            // A record the draw reads that is not written yet, or is being
            // rewritten (a streaming burst mid-table): the table is not kept
            // as made, so the next draw makes its entries again from the
            // records as they are then (KaynVI 45f70fb0, a 0xc0000005 after
            // this warning; VICTORY_FORGET_VIEWLESS=0 keeps it).
            let mut forget = false;
            #[cfg(feature = "diagnostics")]
            crate::copystat::sub_since(crate::copystat::finer::SLOTS_BEGIN, &parts, at);
            part!(parts, MK_SLOTS);
            part_of!(let entry = MK_OTHER);
            // The whole range: a shader may index past the entries its
            // used-resource list names (descriptor arrays).
            for (k, used) in group.snapshot_slots(n) {
                part_of!(parts, entry);
                part_of!(entry = MK_OTHER);
                let index = first + k;
                let handle = table + u64::from(k) * 32;
                let words = if (k as usize) < cached_words.len() {
                    cached_words[k as usize]
                } else {
                    // SAFETY: a descriptor slot in title memory.
                    unsafe { (handle as *const [u32; 3]).read_unaligned() }
                };
                if words[0] != crate::descriptor::VIEW_TAG {
                    host.make_null(index);
                    if used.is_some() {
                        once!(slot, "a table entry without a view");
                        forget = true;
                    }
                    continue;
                }
                // A view this list has made before: its descriptor copied,
                // and nothing more if nothing changed in the list since.
                // The cache uses the title's format. Half moves need the
                // unsigned view made in the table path below.
                let view = if list_views && !(has_half && half.contains(&(slot, k * 8))) {
                    match host.make_listed(recording, words, index) {
                        crate::descriptor::host::MakeListed::Cached(entry_idx, mut listed) => {
                            part!(parts, MK_LOOKUP);
                            if dynamic_view_fast {
                                host.dynamic_word_raw(index, listed.word);
                            } else {
                                crate::descriptor::host::with_listed_view(recording, entry_idx, |v| {
                                    host.dynamic_word(index, Some(v));
                                });
                            }
                            #[cfg(feature = "diagnostics")]
                            crate::copystat::sub_since(crate::copystat::finer::WRITE_CACHED, &parts, 0);
                            part!(parts, MK_DESCRIPTORS);
                            let kind = used
                                .map(|u| u.kind)
                                .or_else(|| selected.binary_search(&k).ok().and(listed.kind));
                            let was = (listed.ready, listed.tabled);
                            if let Some(kind) = kind {
                                let tested = TESTED_DEPTH.get();
                                if entry_left(kind, &listed, list_epoch, tested.0) {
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
                                        list_epoch = list.epoch();
                                        if kind == ResourceType::Srv {
                                            listed.ready = (list_epoch, tested.0, depth);
                                        }
                                    }
                                }
                            }
                            part!(parts, MK_READABLE);
                            #[cfg(feature = "diagnostics")]
                            let mut class = crate::copystat::finer::CACHED_NONE;
                            if let Some(title) = title_first
                                && listed.texture
                                && listed.tabled != Some((title + k, kind.is_some()))
                            {
                                listed.tabled = Some((title + k, kind.is_some()));
                                #[cfg(feature = "diagnostics")]
                                let at = parts.since();
                                host.texture_slot_tabled(title + k, kind.is_some());
                                #[cfg(feature = "diagnostics")]
                                let at = crate::copystat::sub_since(crate::copystat::finer::TABLED_ALONE, &parts, at);
                                if kind.is_some() {
                                    #[cfg(feature = "diagnostics")]
                                    let shown = host.shows_record(title + k, handle);
                                    host.mirror_after(list, title + k, handle);
                                    #[cfg(feature = "diagnostics")]
                                    crate::copystat::sub_since(
                                        if shown { crate::copystat::finer::MIRROR_SHOWN } else { crate::copystat::finer::MIRROR_MADE },
                                        &parts,
                                        at,
                                    );
                                }
                                #[cfg(feature = "diagnostics")]
                                {
                                    class = crate::copystat::finer::CACHED_TABLED;
                                }
                            } else if title_first.is_some() && listed.texture {
                                #[cfg(feature = "diagnostics")]
                                {
                                    class = crate::copystat::finer::CACHED_KNOWN;
                                }
                            }
                            if was != (listed.ready, listed.tabled) {
                                crate::descriptor::host::note_listed_at(recording, entry_idx, listed);
                                #[cfg(feature = "diagnostics")]
                                if class != crate::copystat::finer::CACHED_TABLED {
                                    class = crate::copystat::finer::CACHED_NOTED;
                                }
                            }
                            #[cfg(feature = "diagnostics")]
                            crate::copystat::sub_since(class, &parts, 0);
                            part!(parts, MK_TITLE);
                            continue;
                        }
                        crate::descriptor::host::MakeListed::NotCached(v) => {
                            part!(parts, MK_LOOKUP);
                            Some(v)
                        }
                        crate::descriptor::host::MakeListed::Empty => {
                            part!(parts, MK_LOOKUP);
                            None
                        }
                    }
                } else {
                    crate::descriptor::view_at(words[1], words[2])
                };
                match view {
                    Some(View::Constant(address, size)) if address == 0 || size == 0 => {
                        // A null view (`create_cbv` without a description):
                        // a null constant buffer view, nothing to copy.
                        host.make_at(index, &View::Constant(0, 0));
                        part_of!(entry = MK_DESCRIPTORS);
                    }
                    Some(View::Constant(address, size)) => {
                        part_of!(entry = MK_CB);
                        // Fresh dynamic slots start with zero stride/kind word
                        // (cleared in `null_dynamic_many` before release).
                        // Renderer port 5: title memory in place is the
                        // card's to read where it is; nothing is copied.
                        if crate::port_cbv::in_place_on() {
                            if let Some(ok) = crate::shadow::with_in_place(address, u64::from(size), |buf, base, width, gpu, _| {
                                host.constant_raw_at_known(index, buf, base, width, gpu, size)
                            }) {
                                if ok {
                                    crate::port_cbv::in_place(size);
                                    continue;
                                }
                                crate::port_cbv::copied(false);
                            } else {
                                match crate::shadow::find(address, u64::from(size)).filter(|s| s.in_place()) {
                                    Some(shadow) => {
                                        if host.constant_raw_at(index, &shadow.buffer, shadow.gpu(address), size) {
                                            crate::port_cbv::in_place(size);
                                            continue;
                                        }
                                        crate::port_cbv::copied(false);
                                    }
                                    None => crate::port_cbv::copied(true),
                                }
                            }
                        }
                        // Behind a copy at its place of what shaders wrote,
                        // in this list: the card reads the bytes where that
                        // copy put them (`VICTORY_CONSTANTS_FROM_COPY`).
                        if let Some(shadow) = list.constants_from_copy(address as usize, size as usize)
                            && host.constant_raw_at(index, &shadow.buffer, shadow.gpu(address), size)
                        {
                            crate::port_cbv::from_copy();
                            continue;
                        }
                        let slot = (std::ptr::from_ref(heap) as usize, index);
                        let Some((buffer, gpu)) = list.constants(address as *const u8, size as usize, slot) else {
                            host.make_null(index);
                            continue;
                        };
                        part!(parts, MK_CB);
                        part_of!(entry = MK_DESCRIPTORS);
                        host.constant_at(index, &buffer, gpu, size);
                    }
                    Some(view) => {
                        host.dynamic_word(index, Some(&view));
                        match halved(self, slot, k * 8) {
                            Some(shown) => host.make_at(index, &shown),
                            None => host.make_at(index, &view),
                        }
                        #[cfg(feature = "diagnostics")]
                        crate::copystat::sub_since(crate::copystat::finer::WRITE_MADE, &parts, 0);
                        part!(parts, MK_DESCRIPTORS);
                        let kind = used.map(|u| u.kind).or_else(|| {
                            selected.binary_search(&k).ok().and_then(|_| view_kind(&view))
                        });
                        if let Some(kind) = kind {
                            readable(list, kind, &view);
                            list_epoch = list.epoch();
                        }
                        part!(parts, MK_READABLE);
                        // The title's slot is a table's: out of the queue
                        // of textures picked by index if the draw read it
                        // (its texture is up to date now), and made in
                        // place as the texture pass would have made it,
                        // for a shader that picks it by index all the same.
                        #[cfg(feature = "diagnostics")]
                        let mut class = crate::copystat::finer::MADE_NONE;
                        if let Some(title) = title_first
                            && crate::descriptor::host::is_texture_view(&view)
                        {
                            host.texture_slot_tabled(title + k, kind.is_some());
                            if kind.is_some() {
                                host.mirror_after(list, title + k, table + u64::from(k) * 32);
                            }
                            #[cfg(feature = "diagnostics")]
                            {
                                class = crate::copystat::finer::MADE_TABLED;
                            }
                        }
                        #[cfg(feature = "diagnostics")]
                        crate::copystat::sub_since(class, &parts, 0);
                        part!(parts, MK_TITLE);
                    }
                    None => {
                        host.make_null(index);
                        part_of!(entry = MK_DESCRIPTORS);
                        if used.is_some() {
                            once!(slot, "a table entry without a view");
                            forget = true;
                        }
                    }
                }
            }
            part_of!(parts, entry);
            table_batch.finish_into(&mut self.kept_dynamic);
            #[cfg(feature = "diagnostics")]
            let at = crate::copystat::sub_since(crate::copystat::finer::END_FLUSH, &parts, 0);
            if forget && crate::toggled!("VICTORY_FORGET_VIEWLESS") {
                self.fresh_tables.remove(&key);
            }
            made.push((slot, first * 32));
            #[cfg(feature = "diagnostics")]
            crate::copystat::sub_since(crate::copystat::finer::END_REST, &parts, at);
            part!(parts, TG_NEW);
        }
        part!(parts, TABLES_GROUPS);
        made
    }

    /// The first draws, at debug level: what they bind and read
    /// (diagnostics builds).
    #[cfg(feature = "diagnostics")]
    fn trace(&self, kind: &str, count: u32, first: u32) {
        static TRACED: AtomicU64 = AtomicU64::new(0);
        if !tracing::enabled!(tracing::Level::DEBUG) {
            return;
        }
        let listed = crate::capture::listed(crate::queue::presented() + 1);
        let logged = listed || TRACED.fetch_add(1, Ordering::Relaxed) < 64;
        let targets: Vec<String> = self
            .targets
            .iter()
            .filter_map(|&t| crate::resource::host_made(t as This))
            .map(|t| {
                // SAFETY: a live resource.
                let d = unsafe { t.GetDesc() };
                format!("{}x{} f{}", d.Width, d.Height, d.Format.0)
            })
            .collect();
        let v = self.vertex[0];
        let line = format!(
            "{kind} {count} from {first} topology {} pipeline {:#x} targets {targets:?} vb {:#x}+{} stride {} reads {:?}",
            self.topology,
            self.pipeline,
            v.address,
            v.size,
            v.stride,
            self.reads(false)
        );
        if logged {
            tracing::debug!("draw {line}");
        }
        let mut frame = FRAME.lock().unwrap_or_else(|e| e.into_inner());
        if frame.len() < 256 {
            frame.push(line);
        }
    }

    /// What a draw's shaders read, one line per used resource (diagnostics
    /// builds).
    #[cfg(feature = "diagnostics")]
    fn reads(&self, compute: bool) -> Vec<String> {
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return vec!["no host pipeline".into()];
        };
        let mut out = Vec::new();
        for stage in &p.stages {
            let t = stage.translated();
            for u in &t.used {
                let what = match (u.root, self.roots_ref(compute).get(usize::from(u.slot))) {
                    (RootType::Table, Some(Root::Table(table))) => {
                        let handle = table + u64::from(u.table_offset_dwords) * 4;
                        describe(crate::descriptor::view(handle).as_ref())
                    }
                    (root, _) => format!("{root:?}"),
                };
                out.push(format!(
                    "{} {:?} s{}+{}: {what}",
                    stage.shader.hash, u.kind, u.slot, u.table_offset_dwords
                ));
            }
        }
        out
    }

    pub(crate) fn draw(
        &mut self,
        list: &HostList,
        vertices: u32,
        instances: u32,
        first: u32,
        first_instance: u32,
    ) {
        self.window = None;
        #[cfg(feature = "diagnostics")]
        self.trace("draw", vertices, first);
        let ready = match self.prepare(list, false) {
            Prepare::MaskedOut => return,
            prepared => prepared == Prepare::Ready,
        };
        // A pipeline with the rectangle geometry stage draws the title's
        // vertices as they are; any other gets its rectangles expanded.
        let rects = self.topology == RECTANGLES && !self.completes_rects();
        let ran = ready && (!rects || self.rectangles(list, vertices, first));
        if ran {
            // Rectangles were expanded into their own vertex buffers.
            let (count, from) = if rects {
                (vertices / 3 * 6, 0)
            } else {
                (vertices, first)
            };
            #[cfg(feature = "diagnostics")]
            list.note_op(|| self.op_text(format!("draw {count}x{instances}"), false));
            #[cfg(feature = "diagnostics")]
            self.mark_drawn(list);
            #[cfg(feature = "diagnostics")]
            self.log_op(list, false, || format!("draw {count}x{instances} from {from} instance {first_instance}"));
            // SAFETY: an open list with everything set.
            unsafe {
                list.list
                    .DrawInstanced(count, instances, from, first_instance)
            };
            self.drew(list, crate::pipeline::host_pipeline(self.pipeline as This));
            list.draw_counts.drew();
        }
        if !ran {
            list.draw_counts.dropped();
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }

    /// Whether the bound pipeline completes rectangles itself, in the
    /// geometry stage rectangle pipelines get (`HostPipeline::rects`).
    fn completes_rects(&self) -> bool {
        crate::pipeline::host_pipeline(self.pipeline as This).is_some_and(|p| p.rects)
    }

    /// Binds vertex buffers holding the rectangles of vertices `first..first
    /// + count` as triangles, made when the list is submitted.
    fn rectangles(&mut self, list: &HostList, count: u32, first: u32) -> bool {
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return false;
        };
        let rects = u64::from(count / 3);
        for slot in 0..32 {
            let elements: Vec<(u32, u32)> = p
                .inputs
                .iter()
                .filter(|e| e.slot == slot && !e.per_instance)
                .map(|e| (e.offset, e.format))
                .collect();
            if elements.is_empty() {
                continue;
            }
            let v = self.vertex[slot as usize];
            let stride = u64::from(v.stride);
            let from = v.address + u64::from(first) * stride;
            if v.address == 0
                || stride == 0
                || u64::from(first + count) * stride > u64::from(v.size)
                || crate::shadow::find(from, rects * 3 * stride).is_none()
            {
                once!(slot, "rectangle vertices outside their buffer");
                return false;
            }
            let Some((gpu, to)) = list.scratch(rects * 6 * stride) else {
                return false;
            };
            let (from, to, stride) = (from as usize, to as usize, stride as usize);
            let n = rects as usize;
            list.defer_host_read(from, n * 3 * stride, move || {
                // The vertices are read through the kernel, at submission; in
                // place only if that fails, with no change of mapping under
                // the read (see `crate::watch::title_memory_reading`): while
                // the world streams a change is under way most of the time,
                // and this is the thread that submits.
                let mut read = vec![0u8; n * 3 * stride];
                let held = (!crate::host::read_into(from as *const u8, &mut read)).then(crate::watch::title_memory_reading);
                // SAFETY: the vertices lie in a title buffer (checked when
                // recorded) and the scratch memory is the list's.
                let (src, dst) = unsafe {
                    (
                        if held.is_some() { std::slice::from_raw_parts(from as *const u8, n * 3 * stride) } else { &read[..] },
                        std::slice::from_raw_parts_mut(to as *mut u8, n * 6 * stride),
                    )
                };
                crate::primitive::expand_rects(src, dst, stride, &elements);
            });
            let view = D3D12_VERTEX_BUFFER_VIEW {
                BufferLocation: gpu,
                SizeInBytes: (rects * 6 * stride as u64) as u32,
                StrideInBytes: v.stride,
            };
            // SAFETY: an open list; the view names live scratch memory.
            unsafe { list.list.IASetVertexBuffers(slot, Some(&[view])) };
            self.host_vb_valid = false;
        }
        true
    }

    pub(crate) fn draw_indexed(
        &mut self,
        list: &HostList,
        indices: u32,
        instances: u32,
        first: u32,
        base: i32,
        first_instance: u32,
    ) {
        self.window = None;
        #[cfg(feature = "diagnostics")]
        self.trace("indexed", indices, first);
        // Indexed rectangles are drawn by the rectangle geometry stage
        // alone (nothing expands them on the CPU).
        let lost = self.topology == RECTANGLES && !self.completes_rects();
        if lost {
            once!("indexed rectangles not drawn");
        }
        let ran = !lost
            && match self.prepare(list, true) {
                Prepare::MaskedOut => return,
                prepared => prepared == Prepare::Ready,
            };
        if ran {
            #[cfg(feature = "diagnostics")]
            list.note_op(|| self.op_text(format!("indexed {indices}x{instances}"), false));
            #[cfg(feature = "diagnostics")]
            self.mark_drawn(list);
            #[cfg(feature = "diagnostics")]
            self.log_op(list, false, || format!("indexed {indices}x{instances} from {first} base {base}"));
            // SAFETY: an open list with everything set.
            unsafe {
                list.list
                    .DrawIndexedInstanced(indices, instances, first, base, first_instance)
            };
            self.drew(list, crate::pipeline::host_pipeline(self.pipeline as This));
            list.draw_counts.drew();
        }
        if !ran {
            list.draw_counts.dropped();
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }
}

#[cfg(feature = "diagnostics")]
thread_local! {
    /// Diagnostics (`VICTORY_BARRIER_CENSUS=1`): the state calls this thread
    /// sent to its host list since its last draw: render targets, heaps,
    /// root signature, pipeline, viewports, scissors, other fixed-function
    /// state.
    static STATE_CALLS: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Diagnostics: a state call of kind `bit` ([`STATE_CALLS`]) was sent.
#[cfg(feature = "diagnostics")]
fn state_call(bit: u8) {
    if crate::host::rec::census::on() {
        STATE_CALLS.with(|c| c.set(c.get() | (1 << bit)));
    }
}

/// The title's quad sample mask (issue #148; newer lists' slot 142,
/// vt+0x470, `crate::list`'s `quad_mask`), honoured as larp-gpu does
/// (`draw.rs`: `State::set_quad_mask`, `quad_class_of`, `is_masked_out`,
/// `quad_pipeline`). Sixteen bits of sample enables for each pixel of a 2 x 2
/// quad, from the low bits up the pixels at (x even, y even), (x odd, y
/// even), (x even, y odd), (x odd, y odd) of the window (larp's inference
/// from the hardware's layout, not read in code), in place of the pipeline's
/// sample mask until the next pipeline set. The title's cross-fade between
/// levels of detail draws both levels under complementary masks (0x6 and
/// 0x9, 0x2 and 0xd, ...: qm1 to qm3 runs, ~130 such draws a frame at the
/// pool): drawn whole, both cover every pixel, the checkerboard.
///
/// A draw whose mask leaves out pixels is drawn with its pipeline's quad mask
/// variant (`crate::pipeline::quad_pipeline`), whose pixel stage kills the
/// pixels whose bit of the dword `victory_shader::emit::USER_QUAD_MASK` is
/// clear; whole while the variant is being made (it is never waited for) or
/// if it cannot be made, as without the switch. One whose mask enables no
/// pixel and whose first stage stores nothing is not recorded. A pixel with
/// some of its samples but not all is drawn as if all were.
/// `VICTORY_QUAD_MASK=0`: every draw drawn whole, as before.
/// `VICTORY_QUAD_MASK_COUNT=1` (diagnostics builds): the line of what the
/// title does with it and what was drawn how, per frame.
pub(crate) mod quad_mask {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    /// Whether the title's quad sample mask is honoured
    /// (`VICTORY_QUAD_MASK`, on unless `0`).
    pub(crate) fn honoured() -> bool {
        crate::toggled!("VICTORY_QUAD_MASK")
    }

    /// Says once, in every build, whether the mask is honoured (at the host's
    /// start): what tells an arm of a measurement of `VICTORY_QUAD_MASK` in
    /// its log. (Under `VICTORY_AB` the value said is the one at the start.)
    pub(crate) fn say_once() {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            if honoured() {
                tracing::info!("quad sample mask: honoured (VICTORY_QUAD_MASK on; =0 draws every draw whole)");
            } else {
                tracing::info!("quad sample mask: not honoured (VICTORY_QUAD_MASK=0): every draw drawn whole");
            }
        });
    }

    /// Whether the line is asked for (`VICTORY_QUAD_MASK_COUNT=1`).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("VICTORY_QUAD_MASK_COUNT").is_some_and(|v| v == "1"))
    }
    #[cfg(not(feature = "diagnostics"))]
    pub(crate) fn on() -> bool {
        false
    }

    /// What the mask does to a draw ([`class`]).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Quad {
        /// Every pixel of the quad as the pipeline's own sample mask has it:
        /// drawn with the pipeline.
        Whole,
        /// Bit `(x & 1) | (y & 1) << 1` set: the pixel at window position
        /// (x, y) has a sample enabled; and whether a pixel has some of its
        /// samples but not all (drawn as if all were: the variant kills whole
        /// pixels).
        Pixels(u32, bool),
    }

    /// Whether a draw the mask does `class` to is not recorded: it enables
    /// no pixel, and its first stage (`first_stores`) stores nothing.
    pub(crate) fn skipped(class: Quad, first_stores: bool) -> bool {
        matches!(class, Quad::Pixels(0, _)) && !first_stores
    }

    /// What `mask` does to a draw with a pipeline of `samples` samples and
    /// sample mask `sample_mask`. Only the target's samples count: bit 0 of
    /// each field alone for one sample.
    pub(crate) fn class(mask: u64, samples: u32, sample_mask: u32) -> Quad {
        let all = if samples >= 16 { 0xffff } else { (1u32 << samples.max(1)) - 1 };
        let fields = [0, 1, 2, 3].map(|i| (mask >> (16 * i)) as u32 & all);
        if fields.iter().all(|&f| f == sample_mask & all) {
            return Quad::Whole;
        }
        let pixels = fields.iter().enumerate().fold(0, |b, (i, &f)| b | u32::from(f != 0) << i);
        Quad::Pixels(pixels, fields.iter().any(|&f| f != 0 && f != all))
    }

    /// Counts, per frame: masks set, of them not all enabled; draws under a
    /// mask other than their pipeline's by the pixels it enables (none, 1 to
    /// 4); of those drawn with the variant, drawn whole (its variant not made
    /// yet, or none), with a pixel of only some of its samples, not recorded
    /// (no pixel, nothing stored). Since the start: pixel programs' variants
    /// translated, not translated; variant pipelines made (of them given a
    /// pixel stage), refused.
    #[derive(Clone, Copy)]
    // (the pixel counts are named only by the line, of diagnostics builds)
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    pub(crate) enum N {
        Set,
        SetOther,
        Pixels0,
        Pixels1,
        Pixels2,
        Pixels3,
        Pixels4,
        Variant,
        Whole,
        Partial,
        Skipped,
        Translated,
        NotTranslated,
        Made,
        MadeStage,
        Refused,
    }

    static COUNTS: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];

    pub(crate) fn count(n: N) {
        COUNTS[n as usize].fetch_add(1, Relaxed);
    }

    /// A draw under a mask other than its pipeline's that enables `pixels`.
    pub(crate) fn count_pixels(pixels: u32) {
        COUNTS[N::Pixels0 as usize + pixels.count_ones().min(4) as usize].fetch_add(1, Relaxed);
    }

    /// A pixel program's variant was translated, or did not translate.
    pub(crate) fn translated(ok: bool) {
        count(if ok { N::Translated } else { N::NotTranslated });
    }

    /// A variant pipeline was made (`stage`: given a pixel stage), or refused.
    pub(crate) fn made(ok: bool, stage: bool) {
        match (ok, stage) {
            (true, true) => {
                count(N::Made);
                count(N::MadeStage);
            }
            (true, false) => count(N::Made),
            (false, _) => count(N::Refused),
        }
    }

    /// The counts now ([`COUNTS`]; tests).
    #[cfg(test)]
    pub(crate) fn counts() -> [u64; 16] {
        COUNTS.each_ref().map(|a| a.load(Relaxed))
    }

    /// The line over `frames` frames (`VICTORY_QUAD_MASK_COUNT=1`), then the
    /// per-frame counts from zero again.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn line(frames: f64) {
        use N::*;
        if !on() || frames <= 0.0 {
            return;
        }
        let take = |n: N| COUNTS[n as usize].swap(0, Relaxed) as f64 / frames;
        let total = |n: N| COUNTS[n as usize].load(Relaxed);
        let [set, other] = [Set, SetOther].map(take);
        let [p0, p1, p2, p3, p4] = [Pixels0, Pixels1, Pixels2, Pixels3, Pixels4].map(take);
        let [variant, whole, partial, skipped] = [Variant, Whole, Partial, Skipped].map(take);
        tracing::info!(
            "quad sample mask (VICTORY_QUAD_MASK_COUNT=1, honoured {}), per frame: {set:.1} set ({other:.1} not all \
             enabled); draws under a mask other than their pipeline's: {:.1}, by the pixels of the quad enabled: \
             none {p0:.1}, 1 {p1:.1}, 2 {p2:.1}, 3 {p3:.1}, 4 (fewer samples) {p4:.1}; {variant:.1} drawn with the \
             variant, {whole:.1} drawn whole (variant not made yet, or none), {partial:.1} with a pixel of only some \
             of its samples (drawn as all), {skipped:.1} not recorded (no pixel, nothing stored); since the start: \
             {} pixel programs' variants translated ({} did not), {} variant pipelines made ({} given a pixel stage), \
             {} refused",
            honoured(),
            p0 + p1 + p2 + p3 + p4,
            total(Translated),
            total(NotTranslated),
            total(Made),
            total(MadeStage),
            total(Refused),
        );
    }

    #[cfg(test)]
    mod tests {
        use super::{N, Quad, class, counts, made, skipped, translated};
        use crate::draw::State;

        /// The draw state keeps the title's mask until a pipeline set, and a
        /// second mask or another pipeline is classed anew, not from what the
        /// first was classed as.
        #[test]
        fn the_mask_holds_until_a_pipeline_is_set() {
            let mut s = State::default();
            assert_eq!(s.quad_class_by(1, 1, u32::MAX), Quad::Whole, "none set");
            s.set_quad_mask(0x0000_ffff_ffff_0000);
            assert_eq!(s.quad_class_by(1, 1, u32::MAX), Quad::Pixels(0x6, false));
            // The same pipeline again: from the cache, the same.
            assert_eq!(s.quad_class_by(1, 1, u32::MAX), Quad::Pixels(0x6, false));
            // Another host pipeline (here of four samples, sample mask 0x3):
            // pixels 1 and 2 with all four samples, not its two.
            assert_eq!(s.quad_class_by(2, 4, 0x3), Quad::Pixels(0x6, false));
            // A second mask, then the first pipeline: classed anew.
            s.set_quad_mask(0xffff_0000_0000_ffff);
            assert_eq!(s.quad_class_by(1, 1, u32::MAX), Quad::Pixels(0x9, false));
            // A pipeline set puts the pipeline's own sample mask back.
            s.set_pipeline(std::ptr::null_mut());
            assert_eq!(s.quad_mask, None);
            assert_eq!(s.quad_class_by(1, 1, u32::MAX), Quad::Whole);
            // And a mask after it holds again.
            s.set_quad_mask(0);
            assert_eq!(s.quad_class_by(1, 1, u32::MAX), Quad::Pixels(0, false));
        }

        /// Only a draw that enables no pixel and stores nothing is skipped;
        /// one that stores is drawn with the variant (its pixels all killed),
        /// so that its first stage's stores happen.
        #[test]
        fn a_draw_is_skipped_only_when_it_stores_nothing() {
            assert!(skipped(Quad::Pixels(0, false), false));
            assert!(!skipped(Quad::Pixels(0, false), true));
            assert!(!skipped(Quad::Pixels(0x6, false), false));
            assert!(!skipped(Quad::Whole, false));
        }

        /// The variant's pixel stage reads the pixels the mask enables.
        #[test]
        fn the_pixel_stage_is_given_the_quads_bits() {
            let mut s = State::default();
            s.quad_bits = 0x9;
            assert_eq!(s.host_word(false, victory_shader::emit::USER_QUAD_MASK, 0, 0, None), 0x9);
        }

        /// What is counted since the start (the line's last part).
        #[test]
        fn variants_are_counted() {
            let before = counts();
            translated(true);
            translated(false);
            made(true, true);
            made(true, false);
            made(false, true);
            let after = counts();
            let delta = |n: N| after[n as usize] - before[n as usize];
            assert_eq!(delta(N::Translated), 1);
            assert_eq!(delta(N::NotTranslated), 1);
            assert_eq!(delta(N::Made), 2);
            assert_eq!(delta(N::MadeStage), 1);
            assert_eq!(delta(N::Refused), 1);
        }

        /// One sample: bit 0 of each field of sixteen bits, from the low bits
        /// up the pixels (x even, y even), (x odd, y even), (x even, y odd),
        /// (x odd, y odd).
        #[test]
        fn one_sample_takes_bit_0_of_each_field() {
            assert_eq!(class(u64::MAX, 1, u32::MAX), Quad::Whole);
            assert_eq!(class(0, 1, u32::MAX), Quad::Pixels(0, false));
            assert_eq!(class(0x0000_0000_0000_ffff, 1, u32::MAX), Quad::Pixels(0x1, false));
            assert_eq!(class(0x0000_0000_ffff_0000, 1, u32::MAX), Quad::Pixels(0x2, false));
            assert_eq!(class(0x0000_ffff_0000_0000, 1, u32::MAX), Quad::Pixels(0x4, false));
            assert_eq!(class(0xffff_0000_0000_0000, 1, u32::MAX), Quad::Pixels(0x8, false));
            // The cross-fade's pairs (qm runs): 0x6 and 0x9 together cover the quad.
            assert_eq!(class(0x0000_ffff_ffff_0000, 1, u32::MAX), Quad::Pixels(0x6, false));
            assert_eq!(class(0xffff_0000_0000_ffff, 1, u32::MAX), Quad::Pixels(0x9, false));
            // Bits past the target's samples do not count.
            assert_eq!(class(0xfffe_fffe_fffe_fffe, 1, u32::MAX), Quad::Pixels(0, false));
            assert_eq!(class(0x0001_0001_0001_0001, 1, u32::MAX), Quad::Whole);
        }

        /// The pipeline's own sample mask is what "whole" means.
        #[test]
        fn whole_is_the_pipelines_own_sample_mask() {
            assert_eq!(class(0x0003_0003_0003_0003, 4, 0x3), Quad::Whole);
            // All four samples of every pixel where the pipeline has two:
            // not whole, and no pixel partial (all its samples).
            assert_eq!(class(u64::MAX, 4, 0x3), Quad::Pixels(0xf, false));
            // With one sample, a pipeline mask that leaves out sample 0 draws
            // nothing: so does a quad mask of none, "whole" for it.
            assert_eq!(class(0, 1, 0xfffe), Quad::Whole);
        }

        /// Several samples: a pixel with some but not all is partial.
        #[test]
        fn some_samples_of_a_pixel_are_partial() {
            assert_eq!(class(0x000f_000f_000f_000f, 4, u32::MAX), Quad::Whole);
            assert_eq!(class(0x0000_000f_0000_000f, 4, u32::MAX), Quad::Pixels(0x5, false));
            assert_eq!(class(0x0000_000f_0000_0003, 4, u32::MAX), Quad::Pixels(0x5, true));
            assert_eq!(class(0xffff_ffff_ffff_ffff, 16, u32::MAX), Quad::Whole);
            assert_eq!(class(0x7fff_ffff_ffff_ffff, 16, u32::MAX), Quad::Pixels(0xf, true));
        }
    }
}

/// Since the last census line: draws of mesh pipelines, then of others, and
/// of each those after which kind of state call since the draw before on
/// their thread ([`STATE_CALLS`]), then after barrier calls and after uses of
/// the newer list (its barriers) since the draw before on their list.
#[cfg(feature = "diagnostics")]
pub(crate) static STATE_SINCE: [[AtomicU64; 10]; 2] = [const { [const { AtomicU64::new(0) }; 10] }; 2];

/// Since the last census line (`crate::host::rec`): the waits recorded in
/// place of a batch's pass (`crate::indirect::open_unclamped`) after a
/// dispatch on their list (or its first one), after a draw that may store
/// but no dispatch, and after neither (a copy, or the title's sync after
/// the last wait's dispatches).
#[cfg(feature = "diagnostics")]
pub(crate) static UNCLAMPED_AFTER: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

impl State {
    /// Shaders that can write buffers were recorded: arguments may be others
    /// from here on.
    fn buffers_written(&mut self) {
        #[cfg(feature = "diagnostics")]
        {
            self.since_wait[0] = true;
        }
        match &mut self.batch {
            Some(batch) if batches() == 2 => batch.wrote = true,
            batch => *batch = None,
        }
    }

    /// A draw with the pipeline `p` was recorded (as [`State::buffers_written`]
    /// if its shaders can store to buffers).
    fn drew(&mut self, list: &HostList, p: Option<&HostPipeline>) {
        if p.is_none_or(|p| p.stages.iter().any(|stage| stage.translated().stores)) {
            self.batch = None;
            #[cfg(feature = "diagnostics")]
            {
                self.since_wait[1] = true;
            }
        }
        if let Some(p) = p
            && p.stages.iter().any(|s| s.shader.probe.is_some())
        {
            self.light_probe(list, p, false);
        }
    }

    /// A buffer was copied to: what was clamped of it ahead is clamped anew.
    pub(crate) fn copied(&mut self) {
        self.window = None;
        self.batch = None;
    }

    /// The title waits for earlier work (a barrier or a pipeline sync).
    pub(crate) fn synced(&mut self) {
        match &mut self.batch {
            Some(b) if b.wrote => self.batch = None,
            Some(b) => b.waited = true,
            None => {}
        }
    }

    /// Where the clamped record of `kind` at `arguments` of the copy `args`
    /// is, from the open batch or a new one ([`batches`]). `None` if it
    /// cannot be clamped in one.
    fn batched(
        &mut self,
        list: &HostList,
        args: &std::sync::Arc<crate::shadow::Shadow>,
        arguments: u64,
        kind: u32,
        in_place: bool,
    ) -> Option<(ID3D12Resource, u64)> {
        const BATCH_USE: usize = usize::MAX - 0x78;
        const DISPATCH: u32 = 2;
        // Another host list, or this one after its reset ([`windows`]).
        if list.first_use(BATCH_USE) {
            self.batch = None;
            #[cfg(feature = "diagnostics")]
            {
                self.since_wait = [true, false];
            }
        }
        // A draw after dispatches waits for them.
        if kind != DISPATCH && self.batch.as_ref().is_some_and(|b| b.wrote) {
            self.batch = None;
        }
        let (id, offset) = (args.id(), args.offset(arguments));
        let plain = crate::indirect::unclamped();
        if plain && !offset.is_multiple_of(4) {
            return None;
        }
        if let Some(b) = &mut self.batch {
            match &mut b.table {
                None if plain => return Some((args.buffer.clone(), offset)),
                Some(table) if !plain => {
                    if let Some(at) = table.place(id, offset, kind) {
                        return Some((b.scratch.clone(), at));
                    }
                }
                // The switch changed since (`VICTORY_AB`): opened again.
                _ => {}
            }
        }
        self.batch = None;
        if plain {
            #[cfg(feature = "diagnostics")]
            {
                let after = match self.since_wait {
                    [true, _] => 0,
                    [false, true] => 1,
                    [false, false] => 2,
                };
                UNCLAMPED_AFTER[after].fetch_add(1, Ordering::Relaxed);
                self.since_wait = [false; 2];
            }
            crate::indirect::open_unclamped(list);
            self.batch = Some(Batch { table: None, scratch: args.buffer.clone(), wrote: false, waited: false });
            IN_PLACE_INDIRECT[2].fetch_add(u64::from(in_place), Ordering::Relaxed);
            return Some((args.buffer.clone(), offset));
        }
        let (mut table, scratch) = crate::indirect::open_batch(list, (id, &args.buffer), &argument_copies(args))?;
        self.host_pipeline = 0;
        self.clear_host_roots(1);
        let at = table.place(id, offset, kind)?;
        self.batch = Some(Batch { table: Some(table), scratch: scratch.clone(), wrote: false, waited: false });
        IN_PLACE_INDIRECT[2].fetch_add(u64::from(in_place), Ordering::Relaxed);
        Some((scratch, at))
    }

    /// Indirect execution of a one-argument signature of `kind` (PC
    /// numbering: 0 draw, 1 indexed draw, 2 dispatch, 10 mesh dispatch) with
    /// records `stride` bytes apart at title address `arguments`, and the
    /// record count at `count` if the title gives one: the GPU reads them
    /// from the buffer's host copy, where earlier dispatches may have
    /// written them. False if it cannot run on the host.
    pub(crate) fn execute_indirect(
        &mut self,
        list: &HostList,
        (kind, stride, max): (u32, u32, u32),
        arguments: u64,
        count: Option<u64>,
    ) -> bool {
        parts!(parts);
        // Skip before the argument clamp can mutate the indirect buffer.
        #[cfg(feature = "diagnostics")]
        if crate::pipeline::is_skipped(self.pipeline as This) {
            crate::pipeline::note_drop(self.pipeline as This);
            return false;
        }
        if crate::pipeline::is_builder(self.pipeline as This) && !crate::pipeline::builder_runs() {
            return false;
        }
        const DRAW: u32 = 0;
        const INDEXED: u32 = 1;
        const DISPATCH: u32 = 2;
        const MESH: u32 = 10;
        #[cfg(feature = "diagnostics")]
        let why = |what: &str| crate::pipeline::note_why(format!("indirect kind {kind}: {what}"));
        #[cfg(not(feature = "diagnostics"))]
        let why = |_: &str| {};
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_drop(self.pipeline as This);
            return false;
        };
        // A draw whose quad sample mask enables no pixel and that stores
        // nothing: not recorded, before its arguments are clamped (not a
        // drop either).
        if kind != DISPATCH && self.masked_out(p) {
            return true;
        }
        if kind == DISPATCH && self.sky_miss_left_out(p) {
            if !crate::ambient::miss_clear_on() {
                return false;
            }
            return self.bind(list, p, true) && self.clear_sky_miss(list, p);
        }
        // Indirect rectangles (the title's tiled lighting, 256
        // indirect draws a frame, makes their corners from the vertex
        // number) are completed by the pipeline's geometry stage: the
        // arguments stay the title's, three vertices a rectangle. They
        // cannot be expanded on the CPU, which does not know their count.
        // shortcut: in a pipeline without that stage, a rectangle with no
        // per-vertex inputs is drawn as its first triangle (three vertices,
        // half of it), and one with vertex buffers is not drawn.
        let made_rects = !p.rects
            && kind == DRAW
            && self.topology == RECTANGLES
            && !p.inputs.iter().any(|e| !e.per_instance);
        if made_rects {
            once!("indirect rectangles without vertex inputs drawn as their first triangle");
        }
        let matches_kind = match kind {
            DRAW | INDEXED => {
                (self.topology != RECTANGLES || made_rects || p.rects) && !p.compute && !p.mesh
            }
            MESH => !p.compute && p.mesh,
            DISPATCH => p.compute,
            _ => false,
        };
        if !matches_kind {
            why(&format!(
                "pipeline mismatch (compute {}, mesh {}, topology {})",
                p.compute, p.mesh, self.topology
            ));
            return false;
        }
        if kind == DISPATCH {
            self.note_hair_tables(p);
        }
        part!(parts, EI_LOOKUP);
        let len = u64::from(stride) * u64::from(max.max(1));
        let Some(args) = crate::shadow::find_any(arguments, len) else {
            why("arguments outside title buffers");
            return false;
        };
        let counter = match count {
            Some(at) => match crate::shadow::find_any(at, 4) {
                Some(s) => Some((s, at)),
                None => {
                    why("count outside title buffers");
                    return false;
                }
            },
            None => None,
        };
        let Some(signature) = matches!(kind, DRAW | INDEXED | DISPATCH | MESH)
            .then(|| host_signature(kind, stride))
            .flatten()
        else {
            why("no host signature");
            return false;
        };
        if kind == MESH && (mesh_test() == 1 || !mesh_kept(self.pipeline)) {
            why("mesh draws are switched off (VICTORY_MESH_TEST=skip)");
            return false;
        }
        part!(parts, EI_FIND);
        // Renderer port 1: arguments (or their count) in the title's memory
        // read in place ([`in_place_order`]): clamped alone, right before
        // their execution, after a wait for every earlier shader write.
        let in_place = args.in_place() || counter.as_ref().is_some_and(|(s, _)| s.in_place());
        if in_place {
            in_place_indirect(arguments, kind);
        }
        let ordered = in_place && in_place_order();
        // In a pass with the others in place around it ([`order_epochs`]),
        // unless something was recorded since the pass that can have
        // written arguments or waited for what did.
        let epochs = ordered && batches() > 0 && max == 1 && count.is_none() && order_epochs();
        // Alone (`VICTORY_PORT_CONSTANTS_ORDER_ALONE=1`): no batch at all.
        // Else a batch that a shader writing buffers was recorded after is
        // not used: a new one is opened here, after it (what
        // `VICTORY_INDIRECT_BATCH=1` does for every batch).
        let alone = ordered && !epochs && in_place_alone();
        if ordered {
            if alone || self.batch.as_ref().is_some_and(|b| b.wrote || (epochs && b.waited)) {
                self.batch = None;
            }
            self.window = None;
        }
        IN_PLACE_INDIRECT[1].fetch_add(u64::from(alone), Ordering::Relaxed);
        // One record without a count: clamped in a batch (`batches`).
        let batch = if !alone && batches() > 0 && max == 1 && count.is_none() {
            args.refresh(list, arguments, len);
            part!(parts, EI_REFRESH);
            self.batched(list, &args, arguments, kind, in_place)
        } else {
            None
        };
        part!(parts, EI_CLAMP);
        // Diagnostics: the card says whether that record is the one a
        // clamp recorded here would read.
        #[cfg(feature = "diagnostics")]
        if (epochs || order_check_all())
            && order_check()
            && let Some((scratch, at)) = &batch
            && crate::indirect::check(list, (&args.buffer, args.offset(arguments)), (scratch, *at), kind)
        {
            self.host_pipeline = 0;
            self.host_roots[1] = 0;
        }
        if batch.is_some() {
            self.window = None;
        }
        // A window of records clamped in one pass (`windows`): for single
        // records without a count buffer, drawn by shaders that store to no
        // buffer. Anything else ends the window: it uses the scratch buffer
        // or may write the arguments.
        const WINDOW_USE: usize = usize::MAX - 0x77;
        let offset = args.offset(arguments);
        let windowed = windows()
            && !ordered
            && kind != DISPATCH
            && max == 1
            && count.is_none()
            && !p.stages.iter().any(|stage| stage.translated().stores);
        // Another host list (a new one after a cut, or this one after its
        // reset) has another scratch buffer, or this one's with old bytes.
        if !windowed || list.first_use(WINDOW_USE) {
            self.window = None;
        }
        let same = |w: &Window| w.copy == args.id() && w.kind == kind && w.stride == stride;
        let hit = self
            .window
            .as_ref()
            .filter(|w| same(w) && offset >= w.base)
            .filter(|w| (offset - w.base) % u64::from(w.step) == 0 && (offset - w.base) / u64::from(w.step) < u64::from(w.records))
            .map(|w| (w.scratch.clone(), offset - w.base));
        let (bounded, at) = match batch.or(hit) {
            Some(hit) => hit,
            None => {
                // A record a short step after the last window's last one
                // (the same step as that window's, if it had one): the
                // title walks the buffer, so the ones that step apart
                // after it are clamped with it.
                let (step, records) = match &self.window {
                    Some(w) if windowed && same(w) => {
                        let last = w.base + u64::from(w.records - 1) * u64::from(w.step);
                        let step = offset.saturating_sub(last);
                        let walks = step >= u64::from(stride)
                            && step <= 256
                            && step % 4 == 0
                            && (w.records == 1 || step == u64::from(w.step));
                        if walks {
                            let fit = (args.left(arguments) / step).min(WINDOW_MOST) as u32;
                            // No whole record left before the arguments end: a window of one
                            // would read past them (#190), so the plain stride is kept.
                            if fit > 0 {
                                (step as u32, (if w.records == 1 { 16 } else { w.records * 2 }).min(fit))
                            } else {
                                (stride, max)
                            }
                        } else {
                            (stride, max)
                        }
                    }
                    _ => (stride, max),
                };
                args.refresh(list, arguments, len.max(u64::from(step) * u64::from(records)));
                if let Some((s, at)) = &counter {
                    s.refresh(list, *at, 4);
                }
                part!(parts, EI_REFRESH);
                // Bounded first: the clamp binds a compute pipeline of its
                // own and copies clamped active records into a scratch
                // buffer at offset 0.
                let count_arg = counter.as_ref().map(|(s, at)| (&s.buffer, s.offset(*at)));
                // More than the record asked for: a window clamped ahead,
                // whose unfilled slots must not spend the list's budget.
                let bounded = if windowed && records > 1 {
                    crate::indirect::bound_ahead(list, (&args.buffer, offset), (kind, step, records))
                } else {
                    crate::indirect::bound(list, (&args.buffer, offset), count_arg, (kind, step, records))
                };
                let Some(bounded) = bounded else {
                    self.window = None;
                    why("not bounded (no clamp, or arguments not 4-byte aligned)");
                    return false;
                };
                part!(parts, EI_CLAMP);
                self.host_pipeline = 0;
                self.clear_host_roots(1);
                self.window = windowed.then(|| Window {
                    copy: args.id(),
                    kind,
                    stride,
                    step,
                    base: offset,
                    records,
                    scratch: bounded.clone(),
                });
                (bounded, 0)
            }
        };
        // (Not masked out here: that was asked above with the same state.)
        let ran = match kind {
            DRAW | INDEXED => self.prepare(list, kind == INDEXED) == Prepare::Ready,
            MESH => self.prepare_for(list, false, true) == Prepare::Ready,
            DISPATCH => self.bind(list, p, true),
            _ => false,
        };
        part!(parts, EI_BIND);
        if !ran {
            why("prepare failed");
            return false;
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| {
            self.op_text(format!("indirect kind {kind} max {max} at {arguments:#x}"), kind == DISPATCH)
        });
        #[cfg(feature = "diagnostics")]
        list.ran_indirect(p.pso.as_raw() as usize, &p.name, kind, max, &self.user);
        if kind == MESH {
            self.mesh_scissor(list, true);
        }
        // SAFETY: an open list with everything set; the scratch buffer and
        // host copies are kept alive by the list, and the signature is cached.
        #[cfg(feature = "diagnostics")]
        let stamp = if kind == DISPATCH { crate::host::rtstamps::before(&list.list) } else { None };
        #[cfg(feature = "diagnostics")]
        list.mark_work(p.pso.as_raw() as usize, &p.name);
        #[cfg(feature = "diagnostics")]
        self.log_op(list, kind == DISPATCH, || format!("indirect kind {kind} max {max}"));
        part!(parts, EI_DIAG);
        unsafe {
            list.list.ExecuteIndirect(
                signature,
                max,
                &bounded,
                at,
                counter.as_ref().map(|(s, _)| &s.buffer),
                counter.as_ref().map_or(0, |(s, at)| s.offset(*at)),
            )
        };
        part!(parts, EI_CALL);
        #[cfg(feature = "diagnostics")]
        if kind == MESH {
            let key = p.pso.as_raw() as usize;
            crate::host::rtstamps::mesh_args(&list.list, key, &p.name, (&bounded, at), max, counter.is_some());
        }
        if kind == MESH {
            self.mesh_scissor(list, false);
        }
        #[cfg(feature = "diagnostics")]
        if stamp.is_some() {
            crate::host::rtstamps::after(&list.list, stamp, self.stamp_kind(p), p.pso.as_raw() as usize, &p.name);
        }
        if kind == DISPATCH {
            self.buffers_written();
        } else {
            self.drew(list, Some(p));
        }
        // The scratch buffer stays readable as arguments: the next draw of
        // the window reads it with no barrier, and the next clamp moves it
        // back (`crate::indirect`).
        if kind == DISPATCH {
            list.draw_counts.dispatched();
        } else {
            list.draw_counts.drew();
        }
        // The stand-in for reflections after the program that gives rays
        // that found nothing the sky (`crate::ambient`, `Role::Miss`), which
        // the title dispatches indirectly.
        if kind == DISPATCH
            && let Some(role @ crate::ambient::Role::Miss) = p.stages.first().and_then(|s| s.shader.ambient)
            && crate::ambient::on()
            && self.ambient(list, p, role)
        {
            self.host_pipeline = 0;
            self.clear_host_roots(1);
        }
        part!(parts, EI_AFTER);
        true
    }
}

/// `DispatchX`: the counts are threads (the console's dispatch initiator bit
/// "use thread dimensions"; DexNom/VIctory bc3cd4b0). Taken for groups, a
/// rehydration stage of the structure builder ran up to 64 times its threads
/// and stored over the structures after its own (runs light-1 to light-9).
const THREAD_DIMENSIONS: u32 = 0x20;

/// `VICTORY_THREAD_DIMENSIONS=0`: such counts are taken for groups, as before.
fn thread_dimensions() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_THREAD_DIMENSIONS").is_none_or(|v| v != "0"))
}

/// The groups of `size` threads that hold `threads`.
fn dispatch_groups(threads: [u32; 3], size: [u32; 3]) -> [u32; 3] {
    std::array::from_fn(|i| threads[i].div_ceil(size[i]))
}

/// Where a compute pipeline's user data has a word the host computes: the
/// root parameter and the dword in it.
fn compute_word(p: &HostPipeline, kind: u32) -> Option<(u32, u32)> {
    let stage = p.stages.first().filter(|_| p.compute)?;
    let (param, _) = stage.user_data?;
    let word = stage.translated().host.user_data.iter().find(|u| u.root == RootType::Other(kind))?;
    Some((param, word.index))
}

#[cfg(test)]
mod thread_tests {
    use super::*;

    #[test]
    fn threads_are_counted_in_the_programs_groups() {
        assert_eq!(dispatch_groups([8847, 1, 1], [64, 1, 1]), [139, 1, 1]);
        assert_eq!(dispatch_groups([74, 1, 1], [64, 1, 1]), [2, 1, 1]);
        assert_eq!(dispatch_groups([32, 1, 1], [32, 1, 1]), [1, 1, 1]);
        assert_eq!(dispatch_groups([0, 12, 9], [64, 4, 4]), [0, 3, 3]);
    }
}

/// The host command signature for one argument of `kind` with records
/// `stride` bytes apart (no root arguments, so no root signature), made
/// once and cached per thread to avoid global lock and COM refcount traffic.
fn host_signature(kind: u32, stride: u32) -> Option<&'static ID3D12CommandSignature> {
    thread_local! {
        static LOCAL: std::cell::RefCell<Vec<((u32, u32), &'static ID3D12CommandSignature)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    if let Some(sig) = LOCAL.with(|c| {
        c.borrow()
            .iter()
            .find(|(k, _)| *k == (kind, stride))
            .map(|(_, s)| *s)
    }) {
        return Some(sig);
    }
    static MADE: std::sync::Mutex<Vec<((u32, u32), &'static ID3D12CommandSignature)>> =
        std::sync::Mutex::new(Vec::new());
    let sig = {
        let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, s)) = made.iter().find(|(k, _)| *k == (kind, stride)) {
            *s
        } else {
            let argument = D3D12_INDIRECT_ARGUMENT_DESC {
                Type: D3D12_INDIRECT_ARGUMENT_TYPE(kind as i32),
                ..Default::default()
            };
            let desc = D3D12_COMMAND_SIGNATURE_DESC {
                ByteStride: stride,
                NumArgumentDescs: 1,
                pArgumentDescs: &argument,
                NodeMask: 0,
            };
            let mut signature: Option<ID3D12CommandSignature> = None;
            // SAFETY: a description of one argument; no root arguments.
            let result = unsafe {
                crate::host::host()?.device.CreateCommandSignature(
                    &desc,
                    None::<&ID3D12RootSignature>,
                    &mut signature,
                )
            };
            if let Err(e) = result {
                once!(error = %e, kind, stride, "host command signature refused");
                return None;
            }
            let signature: &'static ID3D12CommandSignature = Box::leak(Box::new(signature?));
            made.push(((kind, stride), signature));
            signature
        }
    };
    LOCAL.with(|c| c.borrow_mut().push(((kind, stride), sig)));
    Some(sig)
}

/// Gets what a shader reads or writes through a view ready: buffer data
/// copied, textures moved to the state they need.
pub(crate) fn view_kind(view: &View) -> Option<ResourceType> {
    match view {
        View::Shader(..) | View::Placed(false, ..) => Some(ResourceType::Srv),
        View::Unordered(..) | View::Placed(true, ..) => Some(ResourceType::Uav),
        _ => None,
    }
}

/// The host state a depth view needs of its texture: the read state if the
/// view writes no plane the format has (the title's read-only flags), else
/// the write state.
/// shortcut: whole textures have one state, so a view that writes one of
/// two planes counts as writing.
fn depth_state(texture: &ID3D12Resource, desc: Option<&D3D12_DEPTH_STENCIL_VIEW_DESC>) -> u32 {
    // D16_UNORM and D32_FLOAT: depth formats without a stencil plane.
    const ONE_PLANE: [i32; 2] = [55, 40];
    let Some(desc) = desc else {
        return DEPTH_WRITE;
    };
    let format = if desc.Format.0 == 0 {
        // SAFETY: a live texture; a view without a format has its own.
        unsafe { texture.GetDesc() }.Format.0
    } else {
        desc.Format.0
    };
    let mut needed = D3D12_DSV_FLAG_READ_ONLY_DEPTH.0;
    if !ONE_PLANE.contains(&format) {
        needed |= D3D12_DSV_FLAG_READ_ONLY_STENCIL.0;
    }
    if desc.Flags.0 & needed == needed {
        DEPTH_READ
    } else {
        DEPTH_WRITE
    }
}

/// The title's depth view `desc` of `texture`, read-only in every plane the
/// format has ([`depth_read_pso`]).
fn read_only_view(texture: &ID3D12Resource, desc: D3D12_DEPTH_STENCIL_VIEW_DESC) -> D3D12_DEPTH_STENCIL_VIEW_DESC {
    // D16_UNORM and D32_FLOAT: depth formats without a stencil plane.
    const ONE_PLANE: [i32; 2] = [55, 40];
    let format = if desc.Format.0 == 0 {
        // SAFETY: a live texture; a view without a format has its own.
        unsafe { texture.GetDesc() }.Format.0
    } else {
        desc.Format.0
    };
    let mut flags = desc.Flags.0 | D3D12_DSV_FLAG_READ_ONLY_DEPTH.0;
    if !ONE_PLANE.contains(&format) {
        flags |= D3D12_DSV_FLAG_READ_ONLY_STENCIL.0;
    }
    D3D12_DEPTH_STENCIL_VIEW_DESC { Flags: D3D12_DSV_FLAGS(flags), ..desc }
}

/// A few things, up to `N` of them without memory of the heap: what a draw's
/// tables are gone through with, some six lists a stage.
pub(crate) struct Few<T, const N: usize> {
    few: [T; N],
    len: usize,
    /// All of them, if they are more.
    many: Vec<T>,
}

impl<T: Copy + Default, const N: usize> Default for Few<T, N> {
    fn default() -> Self {
        Few { few: [T::default(); N], len: 0, many: Vec::new() }
    }
}

impl<T: Copy, const N: usize> Few<T, N> {
    fn push(&mut self, what: T) {
        if self.many.is_empty() && self.len < N {
            self.few[self.len] = what;
            self.len += 1;
        } else {
            if self.many.is_empty() {
                self.many.extend_from_slice(&self.few);
            }
            self.many.push(what);
        }
    }
}

impl<T: Copy + Ord, const N: usize> Few<T, N> {
    fn sort_dedup(&mut self) {
        if self.many.is_empty() {
            if self.len > 1 {
                let slice = &mut self.few[..self.len];
                slice.sort_unstable();
                let mut w = 1usize;
                for r in 1..self.len {
                    if slice[r] != slice[w - 1] {
                        slice[w] = slice[r];
                        w += 1;
                    }
                }
                self.len = w;
            }
        } else {
            self.many.sort_unstable();
            self.many.dedup();
        }
    }
}

impl<T, const N: usize> std::ops::Deref for Few<T, N> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        if self.many.is_empty() { &self.few[..self.len] } else { &self.many }
    }
}

impl<T, const N: usize> std::ops::DerefMut for Few<T, N> {
    fn deref_mut(&mut self) -> &mut [T] {
        if self.many.is_empty() { &mut self.few[..self.len] } else { &mut self.many }
    }
}

/// A table made afresh in dynamic slots, in a list ([`State::tables`]).
/// Inline zero-drop storage avoids heap-allocating a `Vec` per fresh table.
#[derive(Clone, Copy)]
/// A table snapshot made afresh in a list (`State::fresh_tables`).
/// Kept compact (80 bytes instead of 280 bytes) so table caches stay hot in L1/L2.
struct FreshTable {
    first: u32,
    /// The part of the list it was made in ([`State::part`]; 16 bits, in
    /// what was padding).
    part: u16,
    ready_len: u8,
    /// Bitmask over `0..ready_len`: whether that reader read the tested depth target.
    ready_depth: u8,
    /// The list's epoch ([`HostList::epoch`]) at which all its entries that
    /// these readers (a stage's `TablePlan` pointer with `stores` in bit 0,
    /// and the tested depth target) read were brought up to date.
    epoch: u64,
    ready: [(usize, usize); 4],
}

impl FreshTable {
    #[inline]
    fn new(first: u32, part: u16) -> Self {
        Self {
            first,
            part,
            ready_len: 0,
            ready_depth: 0,
            epoch: 0,
            ready: [(0, 0); 4],
        }
    }
}

/// Since the last frame-rate line: draws and dispatches whose table was made
/// in a part of their list ahead of a cut.
pub(crate) static CUT_TABLES: AtomicU64 = AtomicU64::new(0);

/// A draw's table was made by a part of its list ahead of a cut: whether it is
/// made again (`VICTORY_CUT_TABLES`, on; `0`: used as it is, as before).
///
/// A list is cut at its waits for memory values into host lists that are
/// submitted, land and are reset each on its own (`crate::list`). Their dynamic
/// slots are kept until the last has run, but the constant buffers those show
/// are in scratch memory of the host list that recorded them, which is another
/// list's as soon as that one has run and was reset: the pool gives the chunk
/// given back last, so the next list recorded takes it, and writes its own
/// constants there when it is submitted. A part behind the cut stands at its
/// wait meanwhile, or is on the card: its draws read that list's constants.
/// (ReTerryDavis/ReVIctory c32a38df; [`CUT_TABLES`] counts them.)
fn made_before_a_cut(again: bool) -> bool {
    CUT_TABLES.fetch_add(1, Ordering::Relaxed);
    again
}

/// Whether a table a list reads again, with nothing changed in the list
/// since, is left as it is (`VICTORY_READY_ONCE=0`: every entry is gone
/// through again at every draw).
fn ready_once() -> bool {
    crate::toggled!("VICTORY_READY_ONCE")
}

/// Whether a walk of a known table leaves an entry its recording made
/// readable at this epoch already, as the making of a table does
/// (`VICTORY_WALK_ENTRY_READY`, on; `0`: every entry made readable again at
/// every walk, as before). Most walks at the pool of the boat save are a
/// table's first reuse by another stage's plan, at the epoch it was made in
/// (issue #148).
fn walk_entry_ready() -> bool {
    crate::toggled!("VICTORY_WALK_ENTRY_READY")
}

/// Whether an entry of a table needs nothing more from `readable`: a shader
/// view its recording made readable at this list's epoch with this tested
/// depth. One rule for the making of a table (`MakeListed::Cached`) and for a
/// walk of a known one: whatever the list does to a resource's state moves its
/// epoch, so the same epoch means the same states.
fn entry_left(kind: ResourceType, listed: &crate::descriptor::host::Listed, epoch: u64, tested: usize) -> bool {
    kind == ResourceType::Srv && listed.ready.0 == epoch && listed.ready.1 == tested
}

/// A hash of records' words: 64 bits, two multiplications a record. (The
/// standard library's took 3 % of the recording threads' time.)
#[derive(Default)]
struct RecordHash(u64);

impl RecordHash {
    fn add(&mut self, [a, b, c]: [u32; 3]) {
        let fold = |x: u64, y: u64| {
            let p = u128::from(x) * u128::from(y);
            p as u64 ^ (p >> 64) as u64
        };
        let words = u64::from(a) << 32 | u64::from(b);
        let first = fold(self.0 ^ words ^ 0x2d35_8dcc_aa6c_78a5, 0x8bb8_4b93_962e_acc9 ^ u64::from(c));
        self.0 = fold(first ^ 0x4b33_a62e_d433_d4a3, 0x4d5a_2da5_1de1_aa47 ^ self.0.rotate_left(23)) ^ first;
    }
}

fn readable(list: &HostList, kind: ResourceType, view: &View) {
    const UNORDERED_ACCESS: u32 = 0x8;
    let placed = crate::descriptor::host::placed_texture(view);
    let view = placed.as_ref().unwrap_or(view);
    // Buffer views read title memory: their range is copied at submission;
    // what shaders write through unordered access goes back to it after.
    if let Some((shadow, address, len)) = crate::descriptor::host::buffer_copy(view) {
        shadow.refresh(list, address, len);
        if kind == ResourceType::Uav {
            // A shader that cannot store to buffers leaves the range as
            // the title has it: nothing to find afterwards.
            if STORES.get() || !write_skip() {
                #[cfg(feature = "diagnostics")]
                crate::host::wide_write(address, len, 0);
                shadow.gpu_writes(list, address, len);
            } else {
                #[cfg(feature = "diagnostics")]
                {
                    crate::copystat::add(crate::copystat::C::GpuWritesLeftOut, 1);
                    crate::copystat::add(crate::copystat::C::GpuWritesLeftOutBytes, len);
                }
            }
        }
        // Buffer views never have texture aliases, host texture copies, depth twins,
        // or host texture state transitions: skip the texture match below.
        return;
    }
    match (view, kind) {
        (View::Shader(resource, _), ResourceType::Srv) => {
            // A view the title placed, in another format, in the memory of
            // a texture the host writes: that texture's texels, copied on
            // the host (title memory does not have them).
            let aliased = crate::resource::alias_of(*resource as This)
                .is_some_and(|source| crate::texture::alias(list, *resource as This, source.get()));
            if !aliased && crate::resource::is_title_written_texture(*resource as This) {
                // (A texture the title writes: no target, depth or unordered
                // access, `crate::texture::title_written`.)
                // Of a texture the title placed, the levels the view shows.
                let first = match (&placed, view) {
                    (Some(_), View::Shader(_, Some(desc))) => crate::resource::first_mip(desc),
                    _ => 0,
                };
                crate::texture::upload_from(list, *resource as This, first);
            }
            // A depth texture shaders also write: what they wrote, first.
            list.twin_use(*resource as This, false, false);
            // The depth target the draw only tests is read in both ways at
            // once: both read states, which its preparation asks for too.
            let (tested, _) = TESTED_DEPTH.get();
            let state = if tested != 0 && tested == *resource {
                TESTED_DEPTH.set((tested, true));
                DEPTH_READ | SHADER_RESOURCE
            } else {
                SHADER_RESOURCE
            };
            crate::list::ensure_state(list, *resource as This, state);
            #[cfg(feature = "diagnostics")]
            if tracing::enabled!(tracing::Level::DEBUG)
                && let Some(t) = crate::resource::host_resource(*resource as This)
            {
                // SAFETY: a live resource.
                let d = unsafe { t.GetDesc() };
                if d.Flags.0 & 7 == 0 {
                    tracing::debug!(
                        resource = format_args!("{resource:#x}"),
                        ?d,
                        "a shader reads a texture the title fills"
                    );
                }
            }
        }
        (View::Unordered(resource, _, desc), ResourceType::Uav) => {
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(*resource as This);
            // Some compute-written textures are also read by the title CPU.
            list.texture_written(*resource as This, desc.as_ref());
            // Unordered access to a depth texture is its colour twin's.
            if !list.twin_use(*resource as This, true, true) {
                crate::list::ensure_state(list, *resource as This, UNORDERED_ACCESS);
            }
        }
        _ => {}
    }
}

/// The pixel shaders whose draws get their slots listed
/// ([`State::slots_text`]): `VICTORY_LIST_SLOTS`, hash prefixes separated
/// by commas. None by default.
#[cfg(feature = "diagnostics")]
fn list_slots() -> &'static [String] {
    static LIST: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    LIST.get_or_init(|| {
        std::env::var("VICTORY_LIST_SLOTS")
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    })
}

/// A fingerprint of the 4 KiB of title memory at `at` (FNV-1a, 64 bits; of
/// 4 KiB of zeros it is always the same value, which `slots.py` knows), or
/// "unreadable".
#[cfg(feature = "diagnostics")]
fn print_4k(at: u64) -> String {
    let mut bytes = [0u8; 4096];
    if at == 0 || !crate::host::read_into(at as *const u8, &mut bytes) {
        return "unreadable".into();
    }
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for b in bytes {
        hash = (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// The `bytes` of title memory at `at`: how many are mapped, and the
/// fingerprints of the first and the last 4 KiB (a texture's smallest
/// levels lie first, its largest last).
#[cfg(feature = "diagnostics")]
fn memory_state(at: u64, bytes: u64) -> String {
    let mapped = crate::texture::mapped_bytes(at as *const u8, bytes as usize);
    let last = at + bytes.saturating_sub(4096);
    format!("memory={at:#x} mapped={mapped}/{bytes} first4k={} last4k={}", print_4k(at), print_4k(last))
}

/// Title texture `this` for the frame listing: its size, whether it has a
/// host copy (not made here), its staging buffer's state, whether the host
/// copied into it, and its memory ([`memory_state`]).
#[cfg(feature = "diagnostics")]
fn texture_state(this: This) -> String {
    let Some((at, desc)) = crate::resource::texture_memory(this) else {
        return "not a texture".into();
    };
    // SAFETY: 56 bytes in the description's layout.
    let words = unsafe { std::ptr::from_ref(&desc).cast::<[u32; 14]>().read_unaligned() };
    let bytes = crate::resource::placed_bytes(&words).unwrap_or(0);
    let staged = match crate::texture::staged_state(this) {
        Some((uploaded, dirty)) => format!("staged=yes uploaded={uploaded} dirty={dirty}"),
        None => "staged=no".into(),
    };
    format!(
        "{}x{} f{} levels={} host_copy={} {staged} host_written={} title_fills={} {}",
        u64::from(words[4]) | u64::from(words[5]) << 32,
        words[6],
        words[8],
        words[7] >> 16,
        crate::resource::host_made(this).is_some(),
        crate::texture::host_wrote(this as usize),
        crate::resource::title_fills(this),
        memory_state(at as u64, bytes)
    )
}

/// A view of the title's heap for the frame listing: a texture with its
/// state ([`texture_state`]; a placed one that has no resource yet with
/// its memory alone), anything else in a few words.
#[cfg(feature = "diagnostics")]
fn view_state(view: Option<&View>) -> String {
    match view {
        None => "no view".into(),
        Some(View::Placed(false, r, d)) if r[0] != 1 => {
            let address = u64::from(d[10]) | u64::from(d[11]) << 32;
            let state = match crate::resource::texture_at_made(address, r) {
                Some(this) => texture_state(this),
                None => format!(
                    "{}x{} f{} levels={} resource=none {}",
                    u64::from(r[4]) | u64::from(r[5]) << 32,
                    r[6],
                    r[8],
                    r[7] >> 16,
                    memory_state(address, crate::resource::placed_bytes(r).unwrap_or(0))
                ),
            };
            // (Last, so that readers of the older lines still find
            // theirs: the level the view starts at, and how many it shows.)
            format!("placed texture view_format={} {state} view_levels={}+{}", d[0], d[4], d[5] as i32)
        }
        Some(View::Shader(r, d)) if crate::resource::texture_memory(*r as This).is_some() => {
            format!(
                "texture object {r:#x} view_format={} {} view_levels={}",
                d.as_ref().map_or(0, |d| d[0]),
                texture_state(*r as This),
                d.as_ref().map_or("all".to_owned(), |d| format!("{}+{}", d[4], d[5] as i32))
            )
        }
        Some(v) => format!("{v:?}").chars().take(80).collect(),
    }
}

/// A view in a few words (diagnostics builds).
#[cfg(feature = "diagnostics")]
fn describe(view: Option<&View>) -> String {
    let texture = |r: This| {
        crate::resource::host_made(r).map(|t| {
            // SAFETY: a live resource.
            let d = unsafe { t.GetDesc() };
            format!("{}x{} f{} flags {:#x} of {r:?}", d.Width, d.Height, d.Format.0, d.Flags.0)
        })
    };
    match view {
        None => "no view".into(),
        Some(v @ View::Shader(r, _)) => texture(*r as This)
            .unwrap_or_else(|| format!("buffer {:?}", crate::descriptor::host::buffer_range(v))),
        Some(v @ View::Unordered(r, ..)) => match texture(*r as This) {
            Some(t) => format!("uav texture {t}"),
            None => format!(
                "uav resource {r:#x} buffer {:?}",
                crate::descriptor::host::buffer_range(v)
            ),
        },
        Some(View::Placed(u, r, d)) => format!(
            "placed uav={u} dim {} {}x{} f{} layout {:#x} at {:#x}",
            r[0],
            u64::from(r[4]) | u64::from(r[5]) << 32,
            r[6],
            r[8],
            r[11],
            u64::from(d[10]) | u64::from(d[11]) << 32
        ),
        // The first four values, as a colour rectangle's constants are.
        Some(View::Constant(address, size))
            if *size >= 16 && crate::texture::committed(*address as *const u8, 16) =>
        {
            // SAFETY: 16 committed bytes of title memory.
            let v = unsafe { (*address as *const [f32; 4]).read_unaligned() };
            format!("Constant({address:#x}, {size}) {v:?}")
        }
        Some(v) => format!("{v:?}").chars().take(60).collect(),
    }
}

/// The console's own primitive topologies.
const TRIANGLE_FAN: u32 = 6;
const RECTANGLES: u32 = 17;
const LINE_LOOP: u32 = 18;
const QUADS: u32 = 19;
const QUAD_STRIP: u32 = 20;

/// Fixed-function state, straight onto the host list.
pub(crate) fn viewports(list: &HostList, viewports: &[D3D12_VIEWPORT]) {
    #[cfg(feature = "diagnostics")]
    state_call(4);
    // SAFETY: an open list.
    unsafe { list.list.RSSetViewports(viewports) };
}

pub(crate) fn scissors(list: &HostList, rects: &[RECT]) {
    #[cfg(feature = "diagnostics")]
    state_call(5);
    // SAFETY: an open list.
    unsafe { list.list.RSSetScissorRects(rects) };
}

pub(crate) fn blend_factor(list: &HostList, factor: Option<&[f32; 4]>) {
    #[cfg(feature = "diagnostics")]
    state_call(6);
    // SAFETY: an open list.
    unsafe { list.list.OMSetBlendFactor(factor) };
}

pub(crate) fn stencil_ref(list: &HostList, reference: u32) {
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || format!("STENCIL REF {reference:#x}"));
    #[cfg(feature = "diagnostics")]
    state_call(6);
    // SAFETY: an open list.
    unsafe { list.list.OMSetStencilRef(reference) };
}

pub(crate) fn depth_bounds(list: &HostList, min: f32, max: f32) {
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || {
        format!("DEPTH BOUNDS {min}..{max}")
    });
    if crate::host::host().is_some_and(|h| h.depth_bounds())
        && let Ok(l1) = list.list.cast::<ID3D12GraphicsCommandList1>()
    {
        #[cfg(feature = "diagnostics")]
        state_call(6);
        // SAFETY: an open list on a device that supports depth bounds.
        unsafe { l1.OMSetDepthBounds(min, max) };
    }
}

/// The longest wait, in milliseconds, between two looks at a texture slot
/// whose memory is not there yet (`VICTORY_TEXTURE_LOOK_MS`; unset: about
/// four seconds counted in passes, as before). The looks back off 1, 2, 4,
/// ... frames up to it. Measured (run light-22, `crate::texlate`): from
/// the last look that found a slot's memory away to its upload, half under
/// 0.5 s but nine in ten under 32 s: the memory had come long before.
fn look_ms() -> Option<u64> {
    static MS: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *MS.get_or_init(|| {
        let ms = std::env::var("VICTORY_TEXTURE_LOOK_MS").ok()?.trim().parse::<u64>().ok().filter(|&ms| ms > 0)?;
        tracing::info!(ms, "texture slots waiting for their memory are looked at at least this often (VICTORY_TEXTURE_LOOK_MS)");
        Some(ms)
    })
}

/// The milliseconds of a frame lately (a mean over the last frames), from
/// the pass's frame number and clock.
fn frame_ms(frame: u64, now: u64) -> u64 {
    use std::sync::Mutex;
    static LAST: Mutex<(u64, u64, f64)> = Mutex::new((0, 0, 50.0));
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let (was_frame, was_ms, mean) = *last;
    if frame > was_frame {
        if was_frame != 0 {
            let each = now.saturating_sub(was_ms) as f64 / (frame - was_frame) as f64;
            last.2 = mean * 0.9 + each.clamp(1.0, 2000.0) * 0.1;
        }
        last.0 = frame;
        last.1 = now;
    }
    (last.2 as u64).max(1)
}

/// Per-frame texture staging byte budget scaled from the adapter's local VRAM
/// budget (`None` keeps the 192 MiB 12 GiB baseline).
fn staging_budget_per_frame(vram_budget: Option<u64>) -> u64 {
    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;
    match vram_budget {
        Some(budget) if budget <= 6 * GIB => 96 * MIB,
        Some(budget) if budget >= 20 * GIB => 384 * MIB,
        Some(budget) if budget > 12 * GIB => 256 * MIB,
        _ => 192 * MIB,
    }
}

/// The culling scan read by copies (`VICTORY_CULL_SCAN_READ`) against the
/// scan that asked the kernel first, over a list, ring and views laid out in
/// memory of our own as the title lays them (offsets into the ring, two view
/// offsets a record, two heap indices at +924 of a view), with a page of the
/// ring that is not there.
#[cfg(all(test, windows))]
mod cull_scan_tests {
    use super::{CULL_VIEWS, cull_slots_asked, cull_slots_read};
    use windows_sys::Win32::System::Memory::*;

    const PAGE: usize = 4096;
    /// The ring: 64 pages, the 40th never committed.
    const RING_PAGES: usize = 64;
    const HOLE: u32 = 40;
    /// Records in the list.
    const RECORDS: u32 = 24;

    struct Title {
        base: *mut u8,
        list: u64,
        ring: u64,
    }

    impl Drop for Title {
        fn drop(&mut self) {
            // SAFETY: our own reservation, released once.
            unsafe { VirtualFree(self.base.cast(), 0, MEM_RELEASE) };
        }
    }

    impl Title {
        /// A list page, then the ring (its page `HOLE` reserved only).
        fn new() -> Title {
            // SAFETY: a private reservation; only committed pages are written.
            unsafe {
                let base = VirtualAlloc(std::ptr::null(), (1 + RING_PAGES) * PAGE, MEM_RESERVE, PAGE_NOACCESS).cast::<u8>();
                assert!(!base.is_null());
                for page in (0..=RING_PAGES).filter(|&p| p != 1 + HOLE as usize) {
                    let at = base.add(page * PAGE);
                    assert_eq!(VirtualAlloc(at.cast(), PAGE, MEM_COMMIT, PAGE_READWRITE), at.cast());
                }
                Title { base, list: base as u64, ring: base.add(PAGE) as u64 }
            }
        }

        fn put(&self, at: u64, words: &[u32]) {
            // SAFETY: committed pages of our own (the tests write only those).
            unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), at as *mut u32, words.len()) };
        }

        /// Takes page `page` of the ring away.
        fn take_away(&self, page: u32) {
            // SAFETY: a committed page of our own reservation.
            let at = unsafe { (self.ring as *mut u8).add(page as usize * PAGE) };
            assert_ne!(unsafe { VirtualFree(at.cast(), PAGE, MEM_DECOMMIT) }, 0);
        }
    }

    /// Ring offset of record `r`'s views: two on page `2 + 2r`.
    fn views_of(r: u32) -> [u32; 2] {
        let a = (2 + 2 * r) * PAGE as u32;
        // Record 2's second view lies in the hole, and record 5 names a view
        // of record 1 again.
        match r {
            2 => [a, HOLE * PAGE as u32 + 0x100],
            5 => [a, views_of(1)[0]],
            _ => [a, a + 0x800],
        }
    }

    /// The slots view `v` names: two, or one (the other 0).
    fn slots_of(v: u32) -> [u32; 2] {
        let i = 1000 + v / 0x400;
        [i, if v.is_multiple_of(0x1000) { 0 } else { 5000 + v / 0x400 }]
    }

    /// The list of [`RECORDS`] records; record 3 lies in the hole.
    fn laid_out() -> (Title, u64) {
        let t = Title::new();
        for r in 0..RECORDS {
            let record = if r == 3 { HOLE * PAGE as u32 + 0x40 } else { 0x100 + r * 16 };
            t.put(t.list + u64::from(r) * 4, &[record]);
            if r == 3 {
                continue;
            }
            let views = views_of(r);
            t.put(t.ring + u64::from(record), &views);
            for v in views.into_iter().filter(|&v| v / PAGE as u32 != HOLE) {
                // (A high bit above the index's 21, which the scan leaves out.)
                let [i, j] = slots_of(v);
                t.put(t.ring + u64::from(v) + 924, &[i | 0x8000_0000, j]);
            }
        }
        (t, u64::from(RECORDS) * 4)
    }

    #[test]
    fn the_read_scan_finds_the_slots_the_asking_scan_finds_with_fewer_records() {
        let (t, len) = laid_out();
        let (asked_slots, asked) = cull_slots_asked(t.list, len, t.ring);
        let (read_slots, read) = cull_slots_read(t.list, len, t.ring);
        // What the layout says: the views of records 0-9 but 3 (in the hole)
        // and the second of record 2 (in the hole too, but kept as a view),
        // record 5's second naming record 1's first again, until sixteen.
        let mut want: Vec<u32> = Vec::new();
        let mut views: Vec<u32> = Vec::new();
        for r in (0..RECORDS).filter(|&r| r != 3) {
            for v in views_of(r) {
                if views.contains(&v) || views.len() >= CULL_VIEWS {
                    continue;
                }
                views.push(v);
                if v / PAGE as u32 == HOLE {
                    continue;
                }
                for s in slots_of(v).into_iter().filter(|&s| s != 0) {
                    if !want.contains(&s) {
                        want.push(s);
                    }
                }
            }
        }
        assert_eq!(asked_slots, want, "the old scan");
        assert_eq!(read_slots, want, "the new one: the same slots, in the same order");
        assert_eq!(asked, len / 4, "the old scan walks every record");
        assert!(read < asked, "the new one stops at its sixteenth view: {read} records of {asked}");
    }

    #[test]
    fn a_list_not_all_there_gives_nothing() {
        let (t, _) = laid_out();
        // A list that runs into the ring's hole.
        let at = t.ring + u64::from(HOLE) * PAGE as u64 - 8;
        t.put(at, &[0x100, 0x110]);
        assert!(!crate::texture::committed(at as *const u8, 16), "the old scan's caller refuses it");
        assert_eq!(cull_slots_read(at, 16, t.ring), (Vec::new(), 0));
    }

    /// A second scan after the title took away a page of the ring the first
    /// read from: both scans leave out what is gone alike, and nothing of
    /// what the first found there stays.
    #[test]
    fn a_page_taken_away_after_a_scan_is_left_out_of_the_next() {
        let (t, len) = laid_out();
        let first = cull_slots_read(t.list, len, t.ring).0;
        let gone = views_of(0)[0];
        assert!(first.contains(&slots_of(gone)[0]));
        t.take_away(gone / PAGE as u32);
        let (asked_slots, _) = cull_slots_asked(t.list, len, t.ring);
        let (read_slots, _) = cull_slots_read(t.list, len, t.ring);
        assert_eq!(read_slots, asked_slots);
        assert!(!read_slots.contains(&slots_of(gone)[0]), "a view on that page is not read any more");
        assert!(!read_slots.contains(&slots_of(views_of(0)[1])[0]));
        assert_eq!(read_slots.len(), first.len() - 3, "record 0's two views named three slots");
    }
}

#[cfg(test)]
mod tests {
    use super::staging_budget_per_frame;

    #[test]
    fn snapshot_slots_preserve_holes_and_the_first_declaration() {
        use super::{ResourceType, RootType, TablePlan, UsedResource};
        let resource = |slot: u32, kind| UsedResource {
            kind,
            root: RootType::Table,
            table_offset_dwords: slot * 8,
            lower_bound: 0,
            stride: 0,
            dwords: 8,
            user_data: 0,
            slot: 0,
        };
        let used = [
            resource(64, ResourceType::Srv),
            resource(2, ResourceType::Cbv),
            resource(64, ResourceType::Uav),
            resource(0, ResourceType::Uav),
        ];
        let plan = TablePlan::new(&used, &[]);
        let group = &plan.groups[0];
        for count in [0, 1, 64, 65, 100] {
            let expected: Vec<_> = (0..count).map(|k| (k, group.entry(k))).collect();
            assert_eq!(group.snapshot_slots(count).collect::<Vec<_>>(), expected);
        }
        assert_eq!(group.entry(64), Some(&used[0]));
    }

    #[test]
    fn direct_plan_preserves_interleaved_declarations_and_skips_whole_cbv_groups() {
        use super::{ResourceType, RootType, TablePlan, UsedResource};
        let entry = |slot, kind, offset| UsedResource {
            kind,
            slot,
            root: RootType::Table,
            table_offset_dwords: offset,
            lower_bound: 0,
            stride: 0,
            dwords: 8,
            user_data: 0,
        };
        let a = entry(255, ResourceType::Srv, 0);
        let b = entry(64, ResourceType::Uav, 8);
        let later_cbv = entry(255, ResourceType::Cbv, 8);
        let c = entry(0, ResourceType::Srv, 0);
        let root_view = UsedResource {
            root: RootType::Descriptor,
            ..b
        };
        let plan = TablePlan::new(&[a, b, c, later_cbv, root_view, b], &[]);
        assert_eq!(&*plan.direct, &[b, c, b]);
        assert_eq!(plan.declaration_count, 5);
    }

    #[test]
    fn staging_budget_scales_with_vram_budget() {
        const GIB: u64 = 1 << 30;
        const MIB: u64 = 1 << 20;
        assert_eq!(staging_budget_per_frame(None), 192 * MIB);
        assert_eq!(staging_budget_per_frame(Some(4 * GIB)), 96 * MIB);
        assert_eq!(staging_budget_per_frame(Some(6 * GIB)), 96 * MIB);
        assert_eq!(staging_budget_per_frame(Some(8 * GIB)), 192 * MIB);
        assert_eq!(staging_budget_per_frame(Some(12 * GIB)), 192 * MIB);
        assert_eq!(staging_budget_per_frame(Some(13 * GIB)), 256 * MIB);
        assert_eq!(staging_budget_per_frame(Some(14 * GIB)), 256 * MIB);
        assert_eq!(staging_budget_per_frame(Some(16 * GIB)), 256 * MIB);
        assert_eq!(staging_budget_per_frame(Some(20 * GIB)), 384 * MIB);
        assert_eq!(staging_budget_per_frame(Some(24 * GIB)), 384 * MIB);
        assert_eq!(staging_budget_per_frame(Some(32 * GIB)), 384 * MIB);
    }

    /// One rule leaves an entry for the making of a table and for a walk of
    /// a known one (`entry_left`): a shader view made readable at this epoch
    /// with this depth target tested; never an unordered view, whose
    /// preparation notes a write each time.
    #[test]
    fn an_entry_is_left_only_as_a_shader_view_ready_at_this_epoch_and_depth() {
        use super::{ResourceType, entry_left};
        use crate::descriptor::host::Listed;
        let listed = |ready| Listed { kind: Some(ResourceType::Srv), texture: true, word: 0, ready, tabled: None };
        let (epoch, depth) = (41, 0x5000);
        for read_depth in [false, true] {
            let ready = listed((epoch, depth, read_depth));
            assert!(entry_left(ResourceType::Srv, &ready, epoch, depth), "ready, reads the target: {read_depth}");
            assert!(!entry_left(ResourceType::Uav, &ready, epoch, depth), "unordered: prepared each time");
            assert!(!entry_left(ResourceType::Cbv, &ready, epoch, depth));
            assert!(!entry_left(ResourceType::Srv, &ready, epoch + 1, depth), "the epoch moved since");
            assert!(!entry_left(ResourceType::Srv, &ready, epoch, 0), "another depth target tested");
        }
        // Never made readable in this recording (the cache's first use of it).
        assert!(!entry_left(ResourceType::Srv, &listed((0, 0, false)), epoch, 0));
    }
}

#[cfg(test)]
mod record_hash_tests {
    use super::{Few, RecordHash};

    #[test]
    fn a_few_things_are_kept_in_order_however_many() {
        for n in 0..10u32 {
            let mut few: Few<u32, 4> = Few::default();
            (0..n).for_each(|i| few.push(n - i));
            assert_eq!(few.to_vec(), (0..n).map(|i| n - i).collect::<Vec<_>>());
            few.sort_unstable();
            assert_eq!(few.to_vec(), (1..=n).collect::<Vec<_>>());
        }
    }

    #[test]
    fn records_that_differ_hash_apart() {
        let of = |records: &[[u32; 3]]| {
            let mut h = RecordHash::default();
            records.iter().for_each(|r| h.add(*r));
            h.0
        };
        let mut seen = std::collections::HashSet::new();
        // One record, one word or two of it different; runs of zeros; order.
        for a in 0..64u32 {
            for b in 0..64u32 {
                for c in [0, 1, 0x8000_0000, u32::MAX] {
                    assert!(seen.insert(of(&[[a, b, c]])));
                    assert!(seen.insert(of(&[[1, 2, 3], [a, b, c]])));
                    assert!(seen.insert(of(&[[a, b, c], [1, 2, 3], [0, 0, 0]])));
                }
            }
        }
        assert!(seen.insert(of(&[])));
        // (One record of zeros is among the above.)
        let zeros: Vec<u64> = (2..100).map(|n| of(&vec![[0; 3]; n])).collect();
        assert!(zeros.iter().all(|h| seen.insert(*h)));
    }
}

#[cfg(all(test, feature = "diagnostics"))]
#[path = "draw/texback_test.rs"]
mod texback_test;

/// `VICTORY_TABLED_LEVELS=0`: a slot picked by index counts as uploaded by
/// table draws whenever its texture has a staging buffer, whatever levels
/// that holds (as before MTrv0/VIctory-AMD-UM 0074263a).
fn tabled_levels() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TABLED_LEVELS").is_none_or(|v| v != "0"))
}

/// `VICTORY_RAYMISS_KEEP=1`: the reflections' miss program runs for opaque and transparent
/// surfaces too, as before issue #140 (see `State::sky_miss_left_out`). Off by default.
fn raymiss_keep() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_RAYMISS_KEEP") {
        return on;
    }
    static KEEP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let keep = *KEEP.get_or_init(|| crate::switch::on("VICTORY_RAYMISS_KEEP"));
    if !keep {
        once!("the reflections' miss program left out for opaque and transparent surfaces (VICTORY_RAYMISS_KEEP=1 runs it)");
    }
    keep
}

/// Diagnostics only, issue #140: `VICTORY_AB=<s>,VICTORY_RAYMISS_ALL` leaves the miss program out
/// for every surface, water's too, in the phases that have it on.
fn raymiss_all() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_RAYMISS_ALL") {
        return on;
    }
    false
}
