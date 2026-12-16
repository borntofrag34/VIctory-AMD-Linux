//! Host descriptor heaps behind the title's shader-visible heaps (decision
//! 0007, step 3). Translated shaders index the heaps directly at the
//! title's descriptor positions, so each host heap keeps the title heap's
//! order: slot `i` is made from what the title wrote at slot `i`, when it
//! writes it (view creation and descriptor copies) and again when a draw
//! reads it through a table and finds the slot changed.

use std::sync::Mutex;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::{VIEW_TAG, View, view_at};
use crate::host::host;

/// A set of a heap's slots, a bit for each: no lock (a pass that went through
/// a set of 70,000 under its lock kept everyone who writes slots waiting for
/// 5 ms of a frame, timeline thin-6).
struct Slots(Vec<std::sync::atomic::AtomicU64>);

impl Slots {
    fn new(count: usize) -> Self {
        let mut bits = Vec::new();
        bits.resize_with(count.div_ceil(64), Default::default);
        Slots(bits)
    }

    fn put(&self, slot: u32) {
        if let Some(bits) = self.0.get(slot as usize / 64) {
            bits.fetch_or(1 << (slot % 64), std::sync::atomic::Ordering::AcqRel);
        }
    }

    /// Whether it was there.
    fn remove(&self, slot: u32) -> bool {
        use std::sync::atomic::Ordering::{AcqRel, Acquire};
        let bit = 1 << (slot % 64);
        self.0.get(slot as usize / 64).is_some_and(|bits| {
            bits.load(Acquire) & bit != 0 && bits.fetch_and(!bit, AcqRel) & bit != 0
        })
    }

    fn of(n: usize, mut bits: u64, out: &mut Vec<u32>) {
        while bits != 0 {
            out.push(n as u32 * 64 + bits.trailing_zeros());
            bits &= bits - 1;
        }
    }

    /// The set slots selected by the same mask in each 64-slot word, in order.
    fn all(&self, mask: u64) -> Vec<u32> {
        let mut out = Vec::new();
        for (n, bits) in self.0.iter().enumerate() {
            Self::of(n, bits.load(std::sync::atomic::Ordering::Acquire) & mask, &mut out);
        }
        out
    }

    /// One part of a round-robin scan. The pattern repeats at every word boundary.
    fn part<const PARTS: u32>(&self, part: u32) -> Vec<u32> {
        const { assert!(PARTS > 0 && u64::BITS % PARTS == 0) };
        if part >= PARTS {
            return Vec::new();
        }
        let mask = (part..u64::BITS)
            .step_by(PARTS as usize)
            .fold(0, |mask, bit| mask | (1 << bit));
        self.all(mask)
    }

    /// All of them, and none is left.
    fn take(&self) -> Vec<u32> {
        use std::sync::atomic::Ordering::{AcqRel, Acquire};
        let mut out = Vec::new();
        for (n, bits) in self.0.iter().enumerate() {
            if bits.load(Acquire) != 0 {
                Self::of(n, bits.swap(0, AcqRel), &mut out);
            }
        }
        out
    }
}

/// The record each slot of a heap was last made from, and a lock for every
/// few thousandth of the slots: whoever makes a slot holds its lock, and no
/// other.
///
/// One lock for the heap was what everything of a frame waited for once the
/// lists were translated by threads of ours: half of what those did, two
/// thirds of the heaps' records and half of the pass over the buffer views
/// (profile thin-2).
struct Made {
    keys: Vec<std::sync::atomic::AtomicU64>,
    locks: Box<[Mutex<()>]>,
}

impl Made {
    const LOCKS: usize = 1 << 14;

    fn new(count: usize) -> Self {
        let mut keys = Vec::new();
        keys.resize_with(count, Default::default);
        Made { keys, locks: (0..Self::LOCKS).map(|_| Mutex::new(())).collect() }
    }

    /// The lock slot `index` is made under. Neighbours have different ones,
    /// and so have the slots that threads which go through parts of a heap in
    /// step are at (with one of 512 by the slot's lowest bits, they stood 2 to
    /// 4 ms a frame of each in each other's way, run b5-small).
    fn lock(&self, index: u32) -> std::sync::MutexGuard<'_, ()> {
        let lock = index.wrapping_mul(0x9E37_79B1) as usize >> (32 - 14);
        self.locks[lock].lock().unwrap_or_else(|e| e.into_inner())
    }

    fn get(&self, index: u32) -> Option<u64> {
        Some(self.keys.get(index as usize)?.load(std::sync::atomic::Ordering::Acquire))
    }

    /// Under the slot's lock.
    fn set(&self, index: u32, key: u64) {
        if let Some(k) = self.keys.get(index as usize) {
            k.store(key, std::sync::atomic::Ordering::Release);
        }
    }
}

enum TexInboxOp {
    TakeOut(u32),
    Written(u32, u64, u64, bool),
    Remove(u32),
}

pub(crate) struct HostHeap {
    pub(crate) buffer_sweep: Mutex<crate::draw::BufferSweep>,
    pub(crate) buffer_frame: std::sync::atomic::AtomicU64,
    pub(crate) heap: ID3D12DescriptorHeap,
    cpu: usize,
    step: u32,
    /// Slots mirroring the title's; view heaps have `dynamic` more.
    count: u32,
    /// Dynamic slots past `count`: [`DYNAMIC`] in view heaps, none in
    /// sampler heaps. (Upstream falls back to 2^16 on a capped host heap;
    /// ours keeps 2^18 there: 2^16 and 2^17 both ran out in this title.)
    dynamic: u32,
    sampler: bool,
    /// Where the raw twins of the title's slots start
    /// (`victory_shader::emit::raw_views`; 0: there are none), and which of
    /// them are not null (1 bit per slot: 128 KiB instead of 1 MiB).
    raw: u32,
    twins_count: u32,
    twins: Vec<std::sync::atomic::AtomicU64>,
    /// When each slot was written last (with `crate::book`; else empty).
    #[cfg(feature = "diagnostics")]
    written: Vec<std::sync::atomic::AtomicU32>,
    /// The record (view index and generation) each slot was last made from.
    made: Made,
    /// The same for a slot whose descriptor is made and stays (else 0): what
    /// [`HostHeap::mirror`] asks first, without the lock. Changed under it.
    quick: Vec<std::sync::atomic::AtomicU64>,
    /// The records of the title's heap as the pass over records copied in
    /// as bytes last saw them ([`Copied::changes`]). Made on first
    /// use.
    copied: Mutex<Vec<u8>>,
    /// New ones of them that wait for a draw ([`HostHeap::copied_wait`]),
    /// by the frame they were found in.
    waiting: Mutex<std::collections::VecDeque<(u64, Vec<u32>)>>,
    /// The slots made from a texture whose memory was found away, with what
    /// they were made from and when that was
    /// ([`HostHeap::texture_slot_gone`]).
    away: Mutex<std::collections::HashMap<u32, (u64, u64)>>,
    /// The host resource each slot views, held while the slot does: shaders
    /// index heaps directly, so a slot the title has not rewritten since it
    /// released the resource may still be read, and a freed host resource
    /// read there is a GPU page fault (the console reads stale memory).
    ///
    /// A lock for each slot: one for the heap was what the recording threads
    /// waited for most (5.6 % of their time, profile waits-1: each descriptor
    /// made for a draw takes it, and lets go of what the slot held under it).
    kept: Box<[Mutex<Option<ID3D12Resource>>]>,
    /// Raw COM interface pointer currently held in each `kept` slot (0 for
    /// `None`), updated with `Release` under the slot's mutex so unchanged
    /// slots skip acquiring the mutex on hot recording paths.
    kept_raw: Box<[std::sync::atomic::AtomicUsize]>,
    /// True only if a dynamic slot (`index >= count`) has ever stored a resource
    /// in `kept`/`kept_raw` outside `TABLE_BATCH`, avoiding 16 MB `kept_raw`
    /// cache-line reads on the hot `TABLE_BATCH` path.
    /// Number of dynamic slots (`index >= count`) currently holding an entry
    /// in `self.kept` (from unbatched fallback calls). When 0, batched dynamic
    /// writes skip probing `self.kept_raw[index]` completely.
    dynamic_kept_count: std::sync::atomic::AtomicUsize,
    /// Where the search for free dynamic slots starts, and which are taken
    /// (by lists not yet reset).
    next: Mutex<DynamicSlots>,
    /// How many dynamic slots are free (changed under `next`'s lock): with
    /// fewer than a table needs, the search is not made. Once the world
    /// had taken them all, every later table of the frame searched every
    /// slot before it was refused.
    free: std::sync::atomic::AtomicU32,
    /// The shortest table that found no run of free slots since slots were
    /// last given back (changed under `next`'s lock; `u32::MAX`: none).
    /// Until something is given back the free runs only shrink, so a table
    /// of that length or longer is refused without the search. Enough
    /// slots were free, but in pieces, and every such table walked the
    /// whole ring before it was refused: 0.33 ms each with 131,072 slots,
    /// 1.0 s of the recording threads in a frame that refused 3,143 (run
    /// 45), under the lock all of them need. (A free run that lies across
    /// the place the search starts from is seen by neither.)
    too_long: std::sync::atomic::AtomicU32,
    /// This heap's number among all made, for the runs of dynamic slots
    /// threads hold of it ([`SLOT_RUNS`]): an address would come again.
    number: u64,
    /// View heaps: the bytes per element of the buffer view at each title
    /// slot, for shaders that pick a buffer by an index they compute
    /// (`victory_shader::emit::SLOT_STRIDES`): an upload buffer of
    /// `SLOT_STRIDES_COUNT` dwords, its GPU address and its mapping.
    strides: Option<(ID3D12Resource, u64, usize)>,
    /// Title slots whose `strides` / `VIEW_ADDRESSES` entry currently holds a
    /// non-zero value; lets CBV and texture writes skip redundant PCIe WC
    /// volatile writes when the slot is already zero.
    strides_nonzero: Slots,
    /// Title slots holding buffer views. Such a view gets its host slot
    /// (and its memory a host copy) only when something reads it: a draw
    /// through a table, or [`HostHeap::buffer_slots`] for shaders that pick
    /// buffers from the whole heap.
    buffers: Slots,
    /// Of those and of the slots that left the set: the ones written since
    /// [`HostHeap::buffer_changes`] last took them.
    changed: Slots,
    /// Title slots holding a view of a texture the title may fill itself (a
    /// placed texture, a texture object), with the frame from which they
    /// are due: such a texture is uploaded when a draw reads it through a
    /// table; one a shader picks by a computed index is brought up to date
    /// from here ([`HostHeap::texture_slots_due`]).
    textures: Mutex<TextureQueue>,
    /// Non-blocking overflow queue for recording threads when `textures` is
    /// contended (e.g. while `victory-heap-worker` scans due slots). Drained
    /// by the next `textures` lock owner.
    tex_inbox: Mutex<Vec<TexInboxOp>>,
    tex_inbox_pending: std::sync::atomic::AtomicBool,
    /// Its slots ([`Queued`]).
    queued: std::sync::Arc<Queued>,
    /// Per title slot, the frame (plus one; 0: never) in which a draw last
    /// read it through a table, or made a table it lies in (with
    /// [`TABLED_READ`] set if the draw read it). The draw that
    /// reads such a slot brings its texture up to date itself and the slot
    /// then leaves `textures`; a write of a slot that was a table's within
    /// the last [`TABLED_FRAMES`] frames is due only [`TABLED_GRACE`]
    /// frames later, by when its draw has read it. A title that builds a
    /// table per draw writes thousands of texture views a frame into slots
    /// only tables read (the title: some 2,500 a frame in its
    /// opening cutscene, a few hundred textures over and over), and every
    /// one of them stood in the queue of textures picked by index, ahead
    /// of or behind the ones shaders do pick by index.
    tabled: Vec<std::sync::atomic::AtomicU32>,
    /// The title memory each placed texture view of this heap describes,
    /// by slot and by address ([`Spans`]): which slots a newer view of
    /// other memory there makes stale, and which to look at again when the
    /// runtime maps, unmaps or writes memory ([`remapped`]).
    placed: std::sync::Arc<Mutex<Spans>>,
    /// Hardware ray tracing (`VICTORY_HWRT=1`): the title slots that hold a view
    /// of a ray-tracing structure, with the title address of the structure, so
    /// that [`HostHeap::refresh_tlas`] makes them again in place when the host
    /// structure of that address is first built or moves.
    has_tlas_slots: std::sync::atomic::AtomicBool,
    tlas_slots: Mutex<std::collections::HashMap<u32, u64>>,
    /// The slots that may be in `placed` (a slot noted there is put here
    /// under its lock, and taken out when it is forgotten there; a slot
    /// another's view made stale stays, which says only "may"): a write of
    /// any other view needs nothing of `placed` ([`spans_quick`]).
    spanned: Slots,
}

/// Whether a slot's write of no placed texture view leaves `placed` alone
/// when the slot is not in it ([`HostHeap::spanned`]; `VICTORY_SPANS_QUICK=0`:
/// its lock is taken for every write, as before).
///
/// Every record the pass over records copied as bytes mirrors went by that
/// one lock of the heap, from six threads, with the title's own threads and
/// the texture passes: 4 of the 16 ms a frame the submitting thread waited
/// for that pass were its threads waiting there (run city4, timeline 113).
/// What is done is the same: forgetting a slot that is not there does
/// nothing.
///
/// Run heapsync-ab3 (A/B in the street): 13,300 of 13,500 such writes a
/// frame left it alone; making views 1.7 ms a frame against 2.4, the pass
/// 11.7-12.0 ms against 13.2-13.8; the picture the same.
/// Since the last frame line: writes that left `placed` alone
/// ([`spans_quick`]), writes that took its lock.
pub(crate) static SPANS_QUICK: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

fn spans_quick() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_SPANS_QUICK") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SPANS_QUICK").is_none_or(|v| v != "0"))
}

/// The spans of every view heap made ([`HostHeap::placed`]), for the
/// texture code, which has no heap at hand ([`next_start`],
/// [`first_viewed`]).
static PLACED_SPANS: Mutex<Vec<std::sync::Weak<Mutex<Spans>>>> = Mutex::new(Vec::new());

/// Where the next texture placed inside `[start, end)` starts, past the
/// first bytes of the one at `start` ([`HEAD`]): what is there of the
/// texture at `start` ends there, whatever its full size. `None`: no view
/// in a slot shaders pick by index describes memory in that range.
pub(crate) fn next_start(start: u64, end: u64) -> Option<u64> {
    let heaps = PLACED_SPANS.lock().unwrap_or_else(|e| e.into_inner());
    heaps
        .iter()
        .filter_map(std::sync::Weak::upgrade)
        .filter_map(|spans| spans.lock().unwrap_or_else(|e| e.into_inner()).next_start(start, end))
        .min()
}

/// The lowest level that a view of the placed texture at `start` shows,
/// over the slots shaders pick by index that hold one now. The title
/// views a texture from the first level it holds. `None`: no such slot.
pub(crate) fn first_viewed(start: u64) -> Option<u32> {
    let heaps = PLACED_SPANS.lock().unwrap_or_else(|e| e.into_inner());
    heaps
        .iter()
        .filter_map(std::sync::Weak::upgrade)
        .filter_map(|spans| spans.lock().unwrap_or_else(|e| e.into_inner()).first_viewed(start))
        .min()
}

/// Levels on demand (`crate::tiles`): where the placed textures start
/// whose first level with memory changed since a texture pass last took
/// them ([`HostHeap::texture_views_remade`]).
static RESHOWN: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// The first level with memory of the placed texture at `start` changed:
/// its slots are made again at the next texture pass.
pub(crate) fn levels_changed(start: u64) {
    RESHOWN.lock().unwrap_or_else(|e| e.into_inner()).push(start);
}

/// [`levels_changed`] once the submissions begun so far (that of the list
/// whose step calls this among them) have run.
pub(crate) fn levels_changed_after(start: u64) {
    let after = crate::host::submissions().0;
    RESHOWN_AFTER.lock().unwrap_or_else(|e| e.into_inner()).push((after, start));
}

static RESHOWN_AFTER: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

/// Slots that show a placed texture from another level than the title's view
/// in them says now, and are made from that view when the upload it needs
/// has run ([`HostHeap::texture_slot_flip`]).
struct Flip {
    /// The submission to wait for.
    after: u64,
    /// The heap (its address), the slot, where its record is and which
    /// record it was.
    heap: usize,
    index: u32,
    handle: u64,
    key: u64,
    /// The frame it was asked in, of a slot that shows nothing of the
    /// texture until then ([`HostHeap::texture_slot_show_after`]).
    late: Option<u64>,
    /// When it was asked (`crate::host::now_ms`), for `crate::texlate`.
    asked: u64,
}

/// Whether a title slot shows a texture that is new to it only once the
/// submission with its upload has finished (`VICTORY_SHOW_AFTER=1`; off).
/// Shown at once, the lists already on the card read it by index while it is
/// made: all three losses whose report had the address book (n08, n11, n15)
/// were page faults in a texture made and shown in the last tenth of a
/// second.
pub(crate) fn show_after() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SHOW_AFTER").is_some_and(|v| v != "0"))
}

/// Whether a title slot that would show a texture made while submissions
/// begun before it may still run shows it only once those have finished
/// (`VICTORY_SHOW_NEW_LATER`, on; 0: at once, as before; A/B-able).
///
/// [`show_after`] left out slots made "at once" from a draw's table, the
/// texture pass's paths that are no upload of theirs, and the heap's own
/// look at buffer views: the device losses of steps-ab2, start-3 and the
/// user's play-1125-2107 (no ray tracing) were all page faults at the first
/// byte of a texture in a block made that millisecond, its slot changed "at
/// once" while lists sent before read that slot by index (its neighbours,
/// shown after their upload, did not fault).
pub(crate) fn show_new_later() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_SHOW_NEW_LATER") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SHOW_NEW_LATER").is_none_or(|v| v != "0"))
}

/// Slots [`show_new_later`] holds back now: heap, slot, record.
static NEW_PENDING: std::sync::LazyLock<Mutex<std::collections::HashSet<(usize, u32, u64)>>> =
    std::sync::LazyLock::new(Default::default);

/// Slots held back by [`show_new_later`] since the start.
pub(crate) static NEW_LATER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The submissions begun when the host texture `view` shows was made, if
/// one begun before that may still run ([`crate::pool::begun_before`]). The
/// host texture is made here if it is not yet, as [`make`] would.
fn begun_before(view: &View) -> Option<u64> {
    // (Resolved first: the texture made here, a moment ago, is the case.)
    let shader = match view {
        View::Placed(false, resource, _) if resource[0] != 1 => placed_texture(view)?,
        View::Shader(..) => view.clone(),
        _ => return None,
    };
    let View::Shader(resource, _) = shader else {
        return None;
    };
    let texture = crate::resource::host_resource(resource as crate::object::This)?;
    crate::pool::begun_before(texture)
}

/// Slots shown late ([`show_after`]), the frames they waited, the longest;
/// those that were given the neutral texture meanwhile; those not shown any
/// more when their time came.
static LATE: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// What a texture slot showed before its last write: its record (0: null or
/// the neutral texture), when (ms), and the submissions begun and finished.
#[cfg(feature = "diagnostics")]
static BEFORE: Mutex<std::collections::BTreeMap<u32, (u64, u64, (u64, u64), &'static str)>> =
    Mutex::new(std::collections::BTreeMap::new());

#[cfg(feature = "diagnostics")]
fn note_before(index: u32, was: u64, by: &'static str) {
    if crate::book::on() {
        let entry = (was, crate::host::now_ms(), crate::host::submissions(), by);
        BEFORE.lock().unwrap_or_else(|e| e.into_inner()).insert(index, entry);
    }
}

/// A 1x1 gray texture, in the place of one that is not there yet.
fn neutral() -> Option<&'static ID3D12Resource> {
    static TEXTURE: std::sync::OnceLock<Option<ID3D12Resource>> = std::sync::OnceLock::new();
    TEXTURE.get_or_init(|| neutral_made(1)).as_ref()
}

/// How many slices the neutral of an array view has ([`neutral_array`]).
const NEUTRAL_SLICES: u16 = 256;

/// A 1x1 gray texture of [`NEUTRAL_SLICES`] slices, in the place of an array
/// that is not there yet: a view of one slice reads black past its first
/// (a load of slice 1 or more is out of the view), and the title's arrays
/// read other slices than the first (ReTerryDavis/ReVIctory 985d218).
/// `VICTORY_NEUTRAL_SLICES=0`: the one-slice texture, as before.
fn neutral_array() -> Option<(&'static ID3D12Resource, u32)> {
    static TEXTURE: std::sync::OnceLock<Option<ID3D12Resource>> = std::sync::OnceLock::new();
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("VICTORY_NEUTRAL_SLICES").map_or(true, |v| v.trim() != "0")) {
        return neutral().map(|t| (t, 1));
    }
    TEXTURE.get_or_init(|| neutral_made(NEUTRAL_SLICES)).as_ref().map(|t| (t, u32::from(NEUTRAL_SLICES)))
}

/// A 1x1 gray texture of `slices` slices, filled and waited for.
fn neutral_made(slices: u16) -> Option<ID3D12Resource> {
            let host = host()?;
            let device = &host.device;
            let (from, data) = host.upload_buffer(256)?;
            // SAFETY: the buffer's mapping; plain creation and recording,
            // waited for before what it names goes.
            unsafe {
                std::ptr::write_bytes(data, 0x80, 256);
                let mut made: Option<ID3D12Resource> = None;
                device
                    .CreateCommittedResource(
                        &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                        D3D12_HEAP_FLAG_NONE,
                        &D3D12_RESOURCE_DESC {
                            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                            Width: 1,
                            Height: 1,
                            DepthOrArraySize: slices,
                            MipLevels: 1,
                            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                            ..Default::default()
                        },
                        D3D12_RESOURCE_STATE_COMMON,
                        None,
                        &mut made,
                    )
                    .ok()?;
                let made = made?;
                let queue: ID3D12CommandQueue = device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COPY, ..Default::default() })
                    .ok()?;
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY).ok()?;
                let list: ID3D12GraphicsCommandList =
                    device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None).ok()?;
                let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        Width: 1,
                        Height: 1,
                        Depth: 1,
                        RowPitch: 256,
                    },
                };
                let source = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&from),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
                };
                // One mip a slice: subresource `slice` is slice `slice`, each
                // a copy of the same gray texel.
                for slice in 0..u32::from(slices) {
                    let to = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(&made),
                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: slice },
                    };
                    list.CopyTextureRegion(&to, 0, 0, 0, &source, None);
                }
                list.Close().ok()?;
                let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
                queue.ExecuteCommandLists(&[Some(windows::core::Interface::cast(&list).ok()?)]);
                queue.Signal(&fence, 1).ok()?;
                // (Without an event: this waits.)
                fence.SetEventOnCompletion(1, windows::Win32::Foundation::HANDLE::default()).ok()?;
                Some(made)
            }
}

/// Makes the descriptor of [`neutral`] for a slot of `view` at `at`, if the
/// view is a 2D texture's or an array's; else a null one of its kind.
fn neutral_for(view: &View, at: D3D12_CPU_DESCRIPTOR_HANDLE) -> Option<ID3D12Resource> {
    const TEXTURE2D: u32 = 4;
    const TEXTURE2D_ARRAY: u32 = 5;
    let dimension = match view {
        View::Shader(_, Some(desc)) => desc[1],
        View::Placed(false, resource, desc) if resource[0] != 1 => desc[1],
        _ => 0,
    };
    let desc = match dimension {
        TEXTURE2D => D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
            },
        },
        TEXTURE2D_ARRAY => D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2DARRAY,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2DArray: D3D12_TEX2D_ARRAY_SRV { MipLevels: 1, ArraySize: 1, ..Default::default() },
            },
        },
        _ => {
            null_for(view, at);
            return None;
        }
    };
    let (texture, desc) = if dimension == TEXTURE2D_ARRAY {
        match neutral_array() {
            Some((texture, slices)) => {
                let mut desc = desc;
                desc.Anonymous.Texture2DArray.ArraySize = slices;
                (Some(texture), desc)
            }
            None => (None, desc),
        }
    } else {
        (neutral(), desc)
    };
    let (Some(texture), Some(host)) = (texture, host()) else {
        null_for(view, at);
        return None;
    };
    // SAFETY: a slot of our heap, a live texture.
    unsafe { host.device.CreateShaderResourceView(texture, Some(&desc), at) };
    Some(texture.clone())
}

static FLIPS: Mutex<Vec<Flip>> = Mutex::new(Vec::new());

/// Shader-visible heaps of ours dropped since the start ([`HostHeap`]'s `Drop`).
pub(crate) static HEAPS_GONE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A heap that goes takes its queued flips ([`FLIPS`]) and held-back slots ([`NEW_PENDING`])
/// with it. Both are keyed by the heap's address and nothing else removed them: a heap made
/// again at that address inherited them, and an entry left there made an insert find it present
/// already, which skipped the slot's move to neutral and the queueing of its flip. After
/// Androtim/MiniVI 3c0d9247 (MiniVI #282), its `FLIPS` and `NEW_PENDING` half.
impl Drop for HostHeap {
    fn drop(&mut self) {
        let heap = std::ptr::from_ref(self) as usize;
        let flips = {
            let mut flips = FLIPS.lock().unwrap_or_else(|e| e.into_inner());
            let before = flips.len();
            flips.retain(|f| f.heap != heap);
            before - flips.len()
        };
        let held = {
            let mut pending = NEW_PENDING.lock().unwrap_or_else(|e| e.into_inner());
            let before = pending.len();
            pending.retain(|&(h, _, _)| h != heap);
            before - pending.len()
        };
        let gone = HEAPS_GONE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if gone <= 8 || gone.is_power_of_two() {
            tracing::info!(gone, flips, held, slots = self.count, "a shader-visible heap of ours is gone: its queued flips and held-back slots go with it");
        }
    }
}

/// Queues the flip of a slot whose texture's upload ahead of the lists has
/// run. Lists sent before this moment read the slot by index, recorded
/// against what it showed (the neutral texture): the flip waits until every
/// submission begun now has finished, so none of them finds the slot changed
/// under it (D3D12 allows a table's descriptors to change only until the
/// list executes). The texture is shown a few frames later, not under a list
/// in the air (anoyarou/VIctory-RDNA4-linux 74b6c8e0).
fn queue_flip_ahead(heap: usize, index: u32, handle: u64, key: u64, late: Option<u64>, asked: u64) {
    let after = crate::host::submissions().0;
    let flip = Flip { after, heap, index, handle, key, late, asked };
    FLIPS.lock().unwrap_or_else(|e| e.into_inner()).push(flip);
}

/// A slot that goes on showing another texture of the same description
/// until its new one is made and uploaded (as the title wrote it,
/// [`HostHeap::mirror`], or as the texture pass took it,
/// [`HostHeap::show_later`]): the title record's handle and key, the frame
/// it was first so, why the swap that was to end it was let go, if one was,
/// and how many times the sweep found it so already.
struct Holding {
    handle: u64,
    key: u64,
    since: u64,
    why: &'static str,
    looks: u32,
}

/// The slots kept so, by heap (its address) and slot, and the same in the
/// order the sweep is to look at them (the frame, heap, slot and record
/// key): each frame's sweep takes only those whose time has come, not the
/// whole set. A swap is made only by a flip
/// ([`HostHeap::texture_slots_flip`]), and a flip is let go when the
/// record was written again, when the texture's memory was unmapped by
/// then, when the host could not make the view, or never comes (a list
/// whose steps never ran, an upload job that did not end). The write was
/// marked done when the upload was recorded: nothing brought the slot back
/// to the queue, and it showed the other texture for the rest of the run.
/// (And while the card has no room, the pass holds back the slot of a
/// texture without its host copy, which goes on showing the other one as
/// long as that lasts.) The prison guard's forearms showed a normal map's
/// flat blue in some runs and the tattooed skin in others (MJ26gaming
/// 7b0084ab).
struct Holdings {
    by_slot: std::collections::HashMap<(usize, u32), Holding>,
    order: std::collections::VecDeque<(u64, usize, u32, u64)>,
}

static HOLDING: Mutex<Option<Holdings>> = Mutex::new(None);

fn with_holding<T>(f: impl FnOnce(&mut Holdings) -> T) -> T {
    let mut holding = HOLDING.lock().unwrap_or_else(|e| e.into_inner());
    f(holding.get_or_insert_with(|| Holdings { by_slot: Default::default(), order: Default::default() }))
}

/// Since the start: slots found still showing the texture they showed
/// before their new one [`kept_sweep`] frames after it was asked for (a
/// lost swap, each slot and record once); of them made from their new
/// view; whose new texture had no host copy yet (due again, left as they
/// were: the card had no room for it; each once); given the neutral
/// texture (the host could not make the view); flips let go because the
/// host could not make the view; the looks again at those without a host
/// copy; of the slots without one at the first look, those that showed
/// their own texture at a later one.
static SWEPT: [std::sync::atomic::AtomicU64; 7] = [const { std::sync::atomic::AtomicU64::new(0) }; 7];

/// The sweep's own clock, since the start: frames it ran in, nanoseconds,
/// the longest, and slots it looked at.
static SWEEP_TIME: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// After how many frames a slot that still shows the texture it showed
/// before its new one, with the title's record unchanged, is taken for a
/// lost swap, and whether it is remade then: from its new view if that
/// texture has its host copy (the neutral texture if the host cannot make
/// the view), its texture due again either way (`VICTORY_KEPT_SWEEP`, on,
/// A/B-able; a number from 2 on: after that many frames, 120 otherwise;
/// `0`: such slots are counted and logged and stay as they are, as before).
fn kept_sweep() -> (u64, bool) {
    const FRAMES: u64 = 120;
    static SWEEP: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let frames = *SWEEP.get_or_init(|| {
        let set = std::env::var("VICTORY_KEPT_SWEEP").ok().and_then(|v| v.trim().parse::<u64>().ok());
        set.filter(|&n| n >= 2).unwrap_or(FRAMES)
    });
    (frames, crate::toggled!("VICTORY_KEPT_SWEEP"))
}

/// Why the flip of a kept slot was let go: noted on its [`Holding`].
fn holding_lost(heap: usize, index: u32, key: u64, why: &'static str) {
    with_holding(|kept| {
        if let Some(h) = kept.by_slot.get_mut(&(heap, index))
            && h.key == key
        {
            h.why = why;
        }
    });
}

/// What the sweep's numbers say, for the statistics line: its time per
/// frame on average and the longest (microseconds), slots it looked at a
/// frame, slots tracked now.
fn sweep_numbers() -> (f64, f64, f64, usize) {
    use std::sync::atomic::Ordering::Relaxed;
    let frames = SWEEP_TIME[0].load(Relaxed).max(1) as f64;
    let tracked = HOLDING.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |k| k.by_slot.len());
    (
        SWEEP_TIME[1].load(Relaxed) as f64 / frames / 1e3,
        SWEEP_TIME[2].load(Relaxed) as f64 / 1e3,
        SWEEP_TIME[3].load(Relaxed) as f64 / frames,
        tracked,
    )
}

/// Makes the slots whose new texture's upload has run
/// ([`HostHeap::texture_slots_flip`]); on any thread. Not if the heap is at
/// something else: the next texture pass does.
pub(crate) fn flip_now() {
    let _ = super::with_view_heap(HostHeap::texture_slots_flip);
}

/// Since the start: slots made from their new view after its upload had run,
/// and those the title had written again by then.
pub(crate) static FLIPPED: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// The key of the record at `handle`, a view's descriptor slot; 0: none.
fn record_key(handle: u64) -> u64 {
    // SAFETY: the handle is a descriptor slot in title memory.
    let [tag, i, generation] = unsafe { (handle as *const [u32; 3]).read_unaligned() };
    if tag == VIEW_TAG { u64::from(generation) << 32 | u64::from(i) } else { 0 }
}

/// Levels on demand (`crate::tiles`): where the placed textures start
/// whose last upload left a held level without tiles (the card had no
/// room, or no heap could be had), and when (`crate::host::moment`). A
/// texture pass makes their slots due again once the card has room
/// ([`HostHeap::texture_slots_waiting`]).
static WAITING: Mutex<std::collections::BTreeMap<u64, u64>> = Mutex::new(std::collections::BTreeMap::new());

/// The last upload of the placed texture at `start` left a held level
/// without tiles. A texture picked by index is uploaded once and then
/// only when its memory is found changed, and its staging buffer goes
/// with the upload: without this the level stayed empty (the texture
/// blurred, or black if no level had tiles) for as long as the title left
/// its memory alone, where a texture refused for want of room is tried
/// again.
pub(crate) fn levels_waiting(start: u64) {
    WAITING.lock().unwrap_or_else(|e| e.into_inner()).insert(start, crate::host::moment());
}

/// Placed textures (by the start of their memory) filled while the runtime
/// was remapping with less than was mapped of them
/// (`crate::texture::fill_unlocked`), whose slots the next texture pass
/// makes due again; and how often in a row that was, which ends it: memory
/// that is shown and cannot be read would be uploaded again every frame.
static SHORT: Mutex<(std::collections::BTreeSet<u64>, std::collections::BTreeMap<u64, u32>)> =
    Mutex::new((std::collections::BTreeSet::new(), std::collections::BTreeMap::new()));

/// Fillings in a row of one texture that got less than was mapped, after
/// which its slots wait for the next notice of its memory.
const SHORT_IN_A_ROW: u32 = 8;

/// The placed texture at `start` was filled with less than was mapped.
pub(crate) fn read_short(start: u64) {
    let mut short = SHORT.lock().unwrap_or_else(|e| e.into_inner());
    let times = short.1.entry(start).or_insert(0);
    *times += 1;
    if *times <= SHORT_IN_A_ROW {
        short.0.insert(start);
    }
}

/// The placed texture at `start` was filled with all that was mapped.
pub(crate) fn read_all(start: u64) {
    let mut short = SHORT.lock().unwrap_or_else(|e| e.into_inner());
    if !short.1.is_empty() {
        short.1.remove(&start);
    }
}

/// Whether [`Rule::Start`] spares the neighbours a view's head does not
/// overlap (`VICTORY_DISJOINT_HEADS`, on unless `0`; `VICTORY_AB` can turn
/// it while the title runs).
fn disjoint_heads() -> bool {
    crate::toggled!("VICTORY_DISJOINT_HEADS")
}

/// Title memory by the placed texture views that describe it: per span of
/// memory (its start, its end at full size) the title slots holding a
/// view of a texture that takes exactly that span. A console title need
/// not clear a descriptor when it streams a texture out, so a newer view
/// that cannot be there together with an older one is all that says the
/// older one is stale ([`Rule`] says when that is). Views of one span with
/// different descriptions (the formats of one family, say) are one
/// texture's.
///
/// Spans may overlap: a texture's smallest levels lie at the start of its
/// memory, and a title that holds only those puts the next texture where
/// the larger ones would be (the title: three 512x256 textures
/// of 0x2c000 bytes each whose starts are 0x2000 and 0x4000 apart, all
/// three read by the same frame's draws, run 188). What is there of a
/// texture ends where the next one starts.
/// No host heap is needed, so it is tested without one.
#[derive(Default)]
pub(crate) struct Spans {
    /// When a newer view makes an older one stale.
    rule: Rule,
    by_start: std::collections::BTreeMap<u64, (u64, std::collections::BTreeSet<u32>)>,
    by_slot: std::collections::HashMap<u32, u64>,
    /// The level each slot's view starts at, and where what it is read from
    /// ends ([`Spans::shows`]).
    first: std::collections::HashMap<u32, (u32, u64)>,
    /// The bytes a placed texture takes, by resource description: worked
    /// out once for each (a title writes the views of a few thousand
    /// descriptions, thousands of times a frame).
    sizes: std::collections::HashMap<[u32; 14], Option<u64>>,
}

/// When a view the title writes makes an older view of other memory stale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Rule {
    /// When it starts where the older one starts: at the same address
    /// with another length, or within the older one's first [`HEAD`]
    /// bytes (or the older within its own). No two textures share the
    /// block of their smallest levels. A view that only reaches into the
    /// address range of an older texture's larger levels says nothing.
    #[default]
    Start,
    /// Whenever their spans at full size overlap (the rule until run
    /// 188, where it made null the slots of textures packed as above:
    /// each view written took its neighbours out of the queue and off the
    /// card, for good). `VICTORY_STALE_TEXTURES=overlap`.
    Overlap,
    /// Never; a view that would be stale under [`Rule::Overlap`] is left
    /// out of the spans instead. `VICTORY_STALE_TEXTURES=0`, as before.
    Never,
}

/// The first bytes of a placed texture that are its own under
/// [`Rule::Start`]: the 4 KiB block its smallest levels share, or all of
/// it if smaller ([`disjoint_heads`]). (Of 129
/// pairs of overlapping neighbours in the listings of runs 188 and 189,
/// none starts closer than 0x2000 to the one before it.)
const HEAD: u64 = 4096;

impl Spans {
    /// The bytes of title memory a placed texture with the resource
    /// description `desc` takes (`crate::resource::placed_bytes`).
    fn bytes(&mut self, desc: &[u32; 14]) -> Option<u64> {
        if let Some(&known) = self.sizes.get(desc) {
            return known;
        }
        let bytes = crate::resource::placed_bytes(desc);
        self.sizes.insert(*desc, bytes);
        bytes
    }

    /// The starts of the spans that overlap `[start, end)`, each taken to
    /// end where the next one starts: the last span that starts before
    /// `start`, if it reaches past it at full size, and every span that
    /// starts inside.
    fn overlapping(&self, start: u64, end: u64) -> Vec<u64> {
        let before = self
            .by_start
            .range(..start)
            .next_back()
            .filter(|(_, span)| span.0 > start)
            .map(|(at, _)| *at);
        before.into_iter().chain(self.by_start.range(start..end).map(|(at, _)| *at)).collect()
    }

    /// Slot `index` holds a view of a texture in `[start, end)`. `newer`:
    /// the title wrote it now, so the slots whose views cannot be there
    /// with it ([`Rule`]) are stale: they are returned, and forgotten.
    /// Otherwise (a draw made the slot from what it held), and under
    /// [`Rule::Never`], a view that clashes with other spans is left out.
    fn note(&mut self, index: u32, start: u64, end: u64, newer: bool) -> Vec<u32> {
        let same = |span: Option<&(u64, std::collections::BTreeSet<u32>)>| span.is_some_and(|s| s.0 == end);
        if self.by_slot.get(&index) == Some(&start) && same(self.by_start.get(&start)) {
            return Vec::new();
        }
        self.forget(index);
        if end <= start {
            return Vec::new();
        }
        let rule = self.rule;
        // Of a view smaller than the block, only its own bytes are its head:
        // small linear material tables lie a few hundred bytes apart in one
        // page, and each made the others stale in turn (AntoninMichelq/
        // VIctory-forkAMD 43ec6223, Xyzstk; issue 66 point 12: over 8,000
        // such clashes by the town's first frame, over 16,000 by the boat
        // mission's sea, runs 474-475).
        // `VICTORY_DISJOINT_HEADS=0`: the whole block, as before.
        let head_end = end.min(start.saturating_add(HEAD));
        let disjoint_heads = disjoint_heads();
        // The spans the view cannot be there with.
        let clashing: Vec<u64> = match rule {
            Rule::Start => self
                .by_start
                .range(start.saturating_sub(HEAD - 1)..start.saturating_add(HEAD))
                .filter(|&(at, span)| !disjoint_heads || (*at < head_end && start < span.0.min(at.saturating_add(HEAD))))
                .map(|(at, _)| *at)
                .collect(),
            Rule::Overlap | Rule::Never => self.overlapping(start, end),
        };
        let mut stale = Vec::new();
        for at in clashing {
            if at == start && same(self.by_start.get(&at)) {
                continue;
            }
            if !newer || rule == Rule::Never {
                return stale;
            }
            if let Some((old_end, slots)) = self.by_start.remove(&at) {
                // The first of them are said with both spans, to tell a
                // replacement from a neighbour in one launch's log.
                static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                if SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 48 {
                    tracing::info!(
                        slot = index,
                        start = format_args!("{start:#x}"),
                        end = format_args!("{end:#x}"),
                        stale_start = format_args!("{at:#x}"),
                        stale_end = format_args!("{old_end:#x}"),
                        stale_slots = slots.len(),
                        rule = ?rule,
                        "a placed texture view makes older views of other memory stale"
                    );
                }
                for slot in slots {
                    self.by_slot.remove(&slot);
                    stale.push(slot);
                }
            }
        }
        self.by_start.entry(start).or_insert_with(|| (end, Default::default())).1.insert(index);
        self.by_slot.insert(index, start);
        stale
    }

    /// The view in slot `index` starts at level `first` of its texture; the
    /// memory of that and the smaller levels ends at `end`.
    fn shows(&mut self, index: u32, first: u32, end: u64) {
        self.first.insert(index, (first, end));
    }

    /// Whether slot `index`'s view is read from memory at or past `start`.
    fn reaches(&self, index: u32, start: u64) -> bool {
        self.first.get(&index).is_none_or(|&(_, end)| end > start)
    }

    /// The lowest level a view of the texture at `start` starts at.
    fn first_viewed(&self, start: u64) -> Option<u32> {
        self.by_start.get(&start)?.1.iter().filter_map(|slot| self.first.get(slot)).map(|&(first, _)| first).min()
    }

    /// The first span that starts inside `[start, end)` past the first
    /// [`HEAD`] bytes of it.
    fn next_start(&self, start: u64, end: u64) -> Option<u64> {
        self.by_start.range(start.saturating_add(HEAD)..end).next().map(|(at, _)| *at)
    }

    /// The slots that hold a view of the texture at `start`.
    fn slots_at(&self, start: u64) -> Vec<u32> {
        self.by_start.get(&start).map(|span| span.1.iter().copied().collect()).unwrap_or_default()
    }

    /// Slot `index` holds no placed texture view any more.
    fn forget(&mut self, index: u32) {
        self.first.remove(&index);
        let Some(start) = self.by_slot.remove(&index) else {
            return;
        };
        if let Some(span) = self.by_start.get_mut(&start) {
            span.1.remove(&index);
            if span.1.is_empty() {
                self.by_start.remove(&start);
            }
        }
    }

    /// The slots whose texture's memory overlaps `[start, end)`.
    fn slots_in(&self, start: u64, end: u64) -> Vec<u32> {
        self.overlapping(start, end)
            .iter()
            .filter_map(|at| self.by_start.get(at))
            .flat_map(|span| span.1.iter().copied())
            .filter(|&slot| self.reaches(slot, start))
            .collect()
    }

    /// The slots of the textures that hold bytes of `[start, end)`, for a
    /// write there: as [`Spans::slots_in`], but when a texture starts at
    /// `start` itself the one before it is left out (it ends where that
    /// one starts, and a request that fills a texture begins at its first
    /// byte: `slots_in` would name its neighbour with every such write).
    fn slots_holding(&self, start: u64, end: u64) -> Vec<u32> {
        if end <= start {
            return Vec::new();
        }
        let before = if self.by_start.contains_key(&start) {
            None
        } else {
            self.by_start.range(..start).next_back().filter(|(_, span)| span.0 > start).map(|(_, span)| span)
        };
        before
            .into_iter()
            .chain(self.by_start.range(start..end).map(|(_, span)| span))
            .flat_map(|span| span.1.iter().copied())
            .filter(|&slot| self.reaches(slot, start))
            .collect()
    }
}

/// Title memory written behind the guards' back whose bytes are there
/// (DirectStorage's reads into physical pages, at the addresses the title
/// has them mapped; `crate::watch::title_memory_written`), since a texture
/// pass last took the ranges ([`page_written`]). Kept apart from
/// [`REMAPPED`] so that what such writes do is counted by itself.
static PAGE_WRITTEN: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

/// Since the start: such ranges kept for a pass; ranges dropped because no
/// pass took them; slots of placed textures that held bytes of them when a
/// pass took them; of those, the slots whose texture had been uploaded
/// before the write (out of the queue, or in it after an upload): they are
/// the ones that kept the bytes from before, and the ones made due when
/// `VICTORY_PAGE_WRITES` asks for it.
pub(crate) static PAGE_WRITES: [std::sync::atomic::AtomicU64; 4] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// Frames from the pass that takes a written range to the look at its
/// slots: the levels of one texture arrive in a few requests, and a look
/// two frames on takes those of the next frame with it.
const PAGE_WRITE_AFTER: u64 = 2;

/// The bytes of a write the guards do not see are in title memory `[at,
/// at + len)`: the placed textures there changed with no descriptor
/// written and nothing mapped. Kept for the next texture pass
/// ([`HostHeap::texture_slots_page_written`]), as [`remapped`] keeps its
/// ranges; locks one mutex and calls nothing.
pub(crate) fn page_written(at: usize, len: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    /// Ranges kept until a pass takes them.
    const MOST: usize = 1 << 15;
    let (start, end) = (at as u64, at.saturating_add(len) as u64);
    if end <= SPANNED[0].load(Relaxed) || start >= SPANNED[1].load(Relaxed) {
        return;
    }
    let mut ranges = PAGE_WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    PAGE_WRITES[0].fetch_add(1, Relaxed);
    if let Some(last) = ranges.last_mut()
        && last.1 == start
    {
        last.1 = end;
        return;
    }
    if ranges.len() >= MOST {
        PAGE_WRITES[1].fetch_add(ranges.len() as u64, Relaxed);
        ranges.clear();
    }
    ranges.push((start, end));
}

/// Title memory the runtime mapped, unmapped or is about to write since a
/// texture pass last took the ranges ([`remapped`]).
static REMAPPED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

/// The lowest start and the highest end of any span of [`Spans`] so far
/// (the start is `u64::MAX` until there is one): what the runtime does to
/// memory outside is none of the texture pass's business.
static SPANNED: [std::sync::atomic::AtomicU64; 2] = [
    std::sync::atomic::AtomicU64::new(u64::MAX),
    std::sync::atomic::AtomicU64::new(0),
];

/// Since the start: slots whose view a newer view of other memory there
/// made stale; ranges of memory noted as mapped, unmapped or written;
/// ranges dropped because no pass took them; slots made due by such
/// ranges; and made slots whose memory was found unmapped (made null).
pub(crate) static STALE: [std::sync::atomic::AtomicU64; 5] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// When a view the title writes makes older views of other memory stale
/// ([`Rule`]): where it starts in the block of their smallest levels, by
/// default; `VICTORY_STALE_TEXTURES=0`: never, as before;
/// `VICTORY_STALE_TEXTURES=overlap`: wherever their spans overlap, the rule
/// until run 188.
fn stale_rule() -> Rule {
    static RULE: std::sync::OnceLock<Rule> = std::sync::OnceLock::new();
    *RULE.get_or_init(|| match std::env::var("VICTORY_STALE_TEXTURES").as_deref() {
        Ok("0") => Rule::Never,
        Ok("overlap") => Rule::Overlap,
        _ => Rule::Start,
    })
}

/// The runtime mapped or unmapped title memory `[at, at + len)`, or is
/// about to write it through the kernel (`crate::watch`): the placed
/// textures there may have arrived, gone, or changed with no descriptor
/// written. The range is kept for the next texture pass
/// ([`HostHeap::texture_slots_remapped`]). Called with the runtime's own
/// locks held: this locks one mutex of its own and calls nothing.
pub(crate) fn remapped(at: usize, len: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    /// Ranges kept until a pass takes them.
    const MOST: usize = 1 << 15;
    let (start, end) = (at as u64, at.saturating_add(len) as u64);
    if end <= SPANNED[0].load(Relaxed) || start >= SPANNED[1].load(Relaxed) {
        return;
    }
    let mut ranges = REMAPPED.lock().unwrap_or_else(|e| e.into_inner());
    STALE[1].fetch_add(1, Relaxed);
    // Pages are mapped one after the other.
    if let Some(last) = ranges.last_mut()
        && last.1 == start
    {
        last.1 = end;
        return;
    }
    if ranges.len() >= MOST {
        // No pass runs (no shader that picks textures by index is bound):
        // the slots there are looked at when they are due, as before.
        STALE[2].fetch_add(ranges.len() as u64, Relaxed);
        ranges.clear();
    }
    ranges.push((start, end));
}

/// Ranges of memory, those that touch made one (DexNom/VIctory 921d8d3b:
/// several threads map and write, some 5,000 ranges a frame, the same
/// textures' over and over, and each was looked up).
fn join(ranges: &mut Vec<(u64, u64)>) {
    ranges.sort_unstable();
    ranges.dedup_by(|next, last| {
        if next.0 > last.1 {
            return false;
        }
        last.1 = last.1.max(next.1);
        true
    });
}

/// Frames for which a slot a draw read through a table counts as a table's
/// slot ([`HostHeap::tabled`]).
const TABLED_FRAMES: u64 = 240;

/// Frames a write of a table's slot waits in the queue for the draw that
/// reads it, before the slot is taken for one shaders pick by index.
/// Frames as `crate::frame::current` counts them: in its opening cutscene
/// The title begins two or three of them per frame it presents
/// (435 begun in the 353 s of run 52's, for some 140 presented).
const TABLED_GRACE: u64 = 8;

/// Frames for which a record copied into a slot a draw read through a
/// table is left to such a draw ([`HostHeap::copied_tabled`]).
const COPIED_FRAMES: u32 = 8;

/// Frames a record copied into any other slot waits for one, before it is
/// taken for one shaders pick by index ([`HostHeap::copied_wait`]).
const COPIED_GRACE: u64 = 4;

/// In [`HostHeap::tabled`]: a draw read the slot in that frame.
const TABLED_READ: u32 = 1 << 31;

/// Since the start: writes of texture views into slots that count as a
/// table's (due later), and slots that left the queue because a draw read
/// them through a table.
pub(crate) static TABLED_WRITES: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Whether slots draws read through tables leave the queue of textures
/// picked by index; `VICTORY_TABLED_TEXTURES=1` keeps them in it as
/// before.
fn tabled_out() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TABLED_TEXTURES").is_none_or(|v| v != "1"))
}

/// What the queue of textures picked by index knows of a title slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Waiting {
    /// The frame from which the slot is due.
    due: u64,
    /// The frame it was written in.
    written: u64,
    /// Which write of the queue put it here: the pass hands it back with
    /// what it did, so a slot written again meanwhile stays as written.
    write: u64,
    /// Looks in a row that found nothing to upload (its memory not mapped,
    /// or no more of it than at the last upload).
    looks: u8,
    /// Bytes of its memory that were mapped when it was last uploaded
    /// without all of it there; 0: not uploaded yet.
    mapped: u64,
    /// For a slot uploaded whole and looked at again
    /// ([`TextureQueue::recheck`]): where its memory is (address, bytes),
    /// the fingerprint it had at the upload, how many looks found it
    /// unchanged, and the frame of the upload. A fingerprint of 0: none.
    checked: (u64, u64, u64, u8, u64),
    /// When the slot first waited for this (`crate::host::now_ms`), for
    /// `crate::texlate`: kept over writes until it is brought up to date;
    /// and whether it waited for its memory meanwhile.
    since: u64,
    waited: bool,
    /// When a look last found its memory away (or no more of it): 0 none.
    away: u64,
}

impl Waiting {
    /// For the census: 0 its memory was away at a look, 1 uploaded in
    /// part, `None` neither.
    fn kind(&self) -> Option<usize> {
        if self.mapped > 0 {
            Some(1)
        } else if self.looks > 0 {
            Some(0)
        } else {
            None
        }
    }
}

/// A slot of a [`TextureQueue`] in its `by_due` index: ordered and found by
/// (due, slot) alone, with what the due walk needs of the slot (its write,
/// the frame it was written in and whether it was looked at before), so
/// that the walk does not look each slot up again (lobomfz/VIctory-xmem
/// #1218, delacor and Tommie Hansen). A written frame too wide for its 31
/// bits is read from the slot.
#[derive(Clone, Copy, Debug)]
struct DueEntry {
    due: u64,
    write: u64,
    slot: u32,
    written_and_fresh: u32,
}

impl DueEntry {
    const FRESH: u32 = 1 << 31;
    const WIDE: u32 = Self::FRESH - 1;

    fn new(slot: u32, w: &Waiting) -> DueEntry {
        let written = w.written.min(u64::from(Self::WIDE)) as u32;
        let fresh = if w.looks == 0 && w.mapped == 0 { Self::FRESH } else { 0 };
        DueEntry { due: w.due, write: w.write, slot, written_and_fresh: written | fresh }
    }

    fn key(due: u64, slot: u32) -> DueEntry {
        DueEntry { due, write: 0, slot, written_and_fresh: 0 }
    }

    fn fresh(&self) -> bool {
        self.written_and_fresh & Self::FRESH != 0
    }

    fn written(&self, slots: &std::collections::BTreeMap<u32, Waiting>) -> u64 {
        match self.written_and_fresh & Self::WIDE {
            Self::WIDE => slots.get(&self.slot).map_or(u64::from(Self::WIDE), |w| w.written),
            written => u64::from(written),
        }
    }
}

impl PartialEq for DueEntry {
    fn eq(&self, other: &Self) -> bool {
        (self.due, self.slot) == (other.due, other.slot)
    }
}
impl Eq for DueEntry {}
impl PartialOrd for DueEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for DueEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.due, self.slot).cmp(&(other.due, other.slot))
    }
}

/// Whether a [`TextureQueue`] keeps its `by_due` index, and whether the
/// pass reads the due slots and the census from it now
/// (`VICTORY_TEXQ_INDEX`, on; `=0`: neither, every queued slot is walked
/// twice at each pass as before; named in `VICTORY_AB`: always kept, read
/// in its phases). The walks took xmem 1.9 ms a frame with 27,000 slots
/// waiting (TreXito, xmem `00e353f7`); our town holds 7,700 on average.
fn texq_index() -> (bool, bool) {
    static ON: std::sync::OnceLock<(bool, bool)> = std::sync::OnceLock::new();
    let (on, ab) = *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_TEXQ_INDEX").is_none_or(|v| v != "0");
        (on, crate::ab_pick("VICTORY_TEXQ_INDEX").is_some())
    });
    if ab { (true, crate::ab_pick("VICTORY_TEXQ_INDEX").unwrap_or(on)) } else { (on, on) }
}

/// The queue of title slots whose texture view waits to be brought up to
/// date for shaders that pick textures by index: which are due, and in
/// which order (no host heap needed, so it is tested without one).
#[derive(Default)]
pub(crate) struct TextureQueue {
    slots: std::collections::BTreeMap<u32, Waiting>,
    writes: u64,
    /// Slots held back because the card had no room for the host copy
    /// they need ([`TextureQueue::hold`]), each with the write it was
    /// held as.
    held: std::collections::BTreeMap<u32, u64>,
    /// Which slots are in `slots`, for those who only want one out
    /// ([`Queued`]).
    queued: std::sync::Arc<Queued>,
    /// Every slot of `slots` by the frame it is due from ([`texq_index`]):
    /// the pass reads the due ones from the front (xmem `00e353f7`).
    by_due: std::collections::BTreeSet<DueEntry>,
    /// Slots of `slots` of each [`Waiting::kind`], for the census.
    kinds: [u64; 2],
}

/// A bit for each slot of a heap's [`TextureQueue`], changed under its lock
/// and read without it: most of the 50,000 descriptors a frame written,
/// looked at and made are not textures, and all of them took that lock to
/// take nothing out of the queue (12 ms a frame of waiting, run city1).
/// Empty: not known.
#[derive(Default)]
pub(crate) struct Queued(Box<[std::sync::atomic::AtomicU64]>);

impl Queued {
    fn new(slots: u32) -> Queued {
        Queued((0..slots.div_ceil(64)).map(|_| std::sync::atomic::AtomicU64::new(0)).collect())
    }

    fn set(&self, slot: u32, there: bool) {
        use std::sync::atomic::Ordering::SeqCst;
        if let Some(word) = self.0.get(slot as usize / 64) {
            let bit = 1 << (slot % 64);
            if there {
                word.fetch_or(bit, SeqCst);
            } else {
                word.fetch_and(!bit, SeqCst);
            }
        }
    }

    /// Whether `slot` may be in the queue.
    fn may(&self, slot: u32) -> bool {
        let word = self.0.get(slot as usize / 64);
        word.is_none_or(|w| w.load(std::sync::atomic::Ordering::SeqCst) >> (slot % 64) & 1 != 0)
    }
}

/// Slots due of a [`TextureQueue`], of those looked at before and of the
/// others: the frame each was written in, the slot and its write's number.
type Due = [Vec<(u64, u32, u64)>; 2];

impl TextureQueue {
    /// Puts `w` of slot `index` into `by_due` and `kinds` (`add`), or takes
    /// it out; nothing without the index ([`texq_index`]).
    fn index(&mut self, index: u32, w: &Waiting, add: bool) {
        if !texq_index().0 {
            return;
        }
        if add {
            self.by_due.insert(DueEntry::new(index, w));
        } else {
            self.by_due.remove(&DueEntry::key(w.due, index));
        }
        if let Some(k) = w.kind() {
            self.kinds[k] = if add { self.kinds[k] + 1 } else { self.kinds[k] - 1 };
        }
    }

    fn insert(&mut self, index: u32, waiting: Waiting) {
        if let Some(old) = self.slots.get(&index).copied() {
            self.index(index, &old, false);
        }
        self.index(index, &waiting, true);
        if self.slots.insert(index, waiting).is_none() {
            self.queued.set(index, true);
        }
    }

    fn take_out(&mut self, index: u32) -> bool {
        let old = self.slots.remove(&index);
        if let Some(old) = &old {
            self.index(index, old, false);
            self.queued.set(index, false);
        }
        old.is_some()
    }

    /// Changes the entry of `index` with `edit` if it is still the write
    /// the pass was handed, keeping the index; whether it was.
    fn edit(&mut self, index: u32, write: u64, edit: impl FnOnce(&mut Waiting)) -> bool {
        let Some(mut w) = self.same(index, write).copied() else {
            return false;
        };
        self.index(index, &w, false);
        edit(&mut w);
        self.index(index, &w, true);
        self.slots.insert(index, w);
        true
    }

    /// A texture view was written into slot `index` in `frame`, due from
    /// frame `due`. `seen`: it was not written, a draw or the pass made
    /// the host slot from a view the queue may hold already, which then
    /// stays as it is.
    fn written(&mut self, index: u32, frame: u64, due: u64, seen: bool) {
        if seen && self.slots.contains_key(&index) {
            return;
        }
        self.writes += 1;
        let write = self.writes;
        let (since, waited, away) = self.kept(index);
        self.insert(index, Waiting { due, written: frame, write, looks: 0, mapped: 0, checked: (0, 0, 0, 0, 0), since, waited, away });
    }

    /// What a slot written again keeps of its wait.
    fn kept(&self, index: u32) -> (u64, bool, u64) {
        self.slots.get(&index).map_or_else(
            || (crate::host::now_ms(), false, 0),
            |w| (w.since, w.waited || w.looks > 0 || w.mapped > 0, w.away),
        )
    }

    /// When slot `index` began to wait, whether it waited for its memory, and
    /// when a look last found that away.
    fn since(&self, index: u32) -> Option<(u64, bool, u64)> {
        self.slots.get(&index).map(|w| (w.since, w.waited || w.looks > 0 || w.mapped > 0, w.away))
    }

    fn remove(&mut self, index: u32) {
        self.take_out(index);
    }

    /// Up to `max` slots due at `frame`, each with its write number, in
    /// the order to serve them:
    /// - first the ones looked at before (their memory was not mapped, or
    ///   only part of it): the look is a query, and memory that has
    ///   arrived since is what the title streamed in last;
    /// - then the others, the newest write first and the oldest next, in
    ///   turns: slot order served the low slots of a backlog of
    ///   25,000-40,000 while the textures of the shot on screen waited
    ///   (run 52: 98% of the drawn pixels had no colour texture in the
    ///   first 3D frames).
    #[cfg(test)]
    fn due(&self, frame: u64, max: usize) -> Vec<(u32, u64)> {
        Self::in_order(self.due_from_index(frame, true).0, max)
    }

    /// The slots due at `frame`, for [`TextureQueue::in_order`]: a walk of
    /// every slot.
    fn all_due(&self, frame: u64) -> Due {
        let mut due = Due::default();
        for (&index, w) in self.slots.iter().filter(|(_, w)| w.due <= frame) {
            due[usize::from(w.looks == 0 && w.mapped == 0)].push((w.written, index, w.write));
        }
        due
    }

    /// What [`TextureQueue::all_due`] (if `want`) and
    /// [`TextureQueue::census`] say, from the front of `by_due` alone (in
    /// the order of their due frame, not of their slot: `in_order` sorts
    /// them by their write's number, each its own).
    fn due_from_index(&self, frame: u64, want: bool) -> (Due, [u64; 5]) {
        let mut due = Due::default();
        let mut c = [self.slots.len() as u64, 0, self.kinds[0], self.kinds[1], 0];
        for entry in self.by_due.range(..=DueEntry::key(frame, u32::MAX)) {
            let written = entry.written(&self.slots);
            c[1] += 1;
            c[4] = c[4].max(frame.saturating_sub(written));
            if want {
                due[usize::from(entry.fresh())].push((written, entry.slot, entry.write));
            }
        }
        (due, c)
    }

    /// What [`TextureQueue::due`] says of `due` (with nothing held: some
    /// ten thousand slots are sorted).
    fn in_order([mut again, mut fresh]: Due, max: usize) -> Vec<(u32, u64)> {
        // By the number of the write, counted over the run.
        let newest_first = |a: &(u64, u32, u64), b: &(u64, u32, u64)| b.2.cmp(&a.2);
        again.sort_unstable_by(newest_first);
        fresh.sort_unstable_by(newest_first);
        let mut order: Vec<(u32, u64)> = again.iter().map(|&(_, index, write)| (index, write)).collect();
        let (mut new, mut old) = (0, fresh.len());
        while new < old && order.len() < max {
            order.push((fresh[new].1, fresh[new].2));
            new += 1;
            if new < old && order.len() < max {
                old -= 1;
                order.push((fresh[old].1, fresh[old].2));
            }
        }
        order.truncate(max);
        order
    }

    /// The entry of `index` if it is still the write the pass was handed.
    fn same(&self, index: u32, write: u64) -> Option<&Waiting> {
        self.slots.get(&index).filter(|w| w.write == write)
    }

    /// Slot `index` is up to date: out of the queue until written again.
    fn done(&mut self, index: u32, write: u64) {
        if self.same(index, write).is_some() {
            self.take_out(index);
        }
    }

    /// Nothing to upload at slot `index` now: looked at again after 1, 2,
    /// 4, ... frames, at most `most`.
    fn later(&mut self, index: u32, write: u64, frame: u64, most: u64) {
        self.edit(index, write, |w| {
            w.due = frame + (1u64 << w.looks.min(16)).min(most.max(1));
            w.looks = w.looks.saturating_add(1);
            w.away = crate::host::now_ms();
        });
    }

    /// The card has no room for the host copy slot `index` needs: it is
    /// not handed out again before frame `due`, or before the card has
    /// room again ([`TextureQueue::room`]). Nothing else of it changes: it
    /// is not a slot "waiting for its memory", and when it is due it has
    /// its old place among the slots never looked at. (It stayed due, so
    /// every pass on a full card looked at the same few hundred slots
    /// again and stopped there, and the slots behind them were never
    /// reached: the ones whose host copy exists and only wants bringing up
    /// to date, and the ones whose memory went, which is what lets host
    /// copies go and makes room.)
    fn hold(&mut self, index: u32, write: u64, due: u64) {
        if self.edit(index, write, |w| w.due = w.due.max(due)) {
            self.held.insert(index, write);
        }
    }

    /// The card has room again at `frame`: the slots held back for lack of
    /// it are due now, as if they had never been held. Returns how many.
    fn room(&mut self, frame: u64) -> usize {
        let held = std::mem::take(&mut self.held);
        let mut back = 0;
        for (index, write) in held {
            if self.edit(index, write, |w| w.due = w.due.min(frame)) {
                back += 1;
            }
        }
        back
    }

    /// Slot `index` was uploaded with `mapped` bytes of its memory there,
    /// not all of it: looked at again from frame `due`.
    fn partly(&mut self, index: u32, write: u64, due: u64, mapped: u64) {
        self.edit(index, write, |w| (w.due, w.looks, w.mapped) = (due, 0, mapped.max(1)));
    }

    /// Slot `index` was uploaded whole from memory `at` (address, bytes)
    /// with fingerprint `print`: looked at again from frame `due`, for a
    /// title that fills a texture's memory after it wrote the view (the
    /// `looks`-th such look; `uploaded` is the upload's frame).
    #[allow(clippy::too_many_arguments)]
    fn recheck(&mut self, index: u32, write: u64, due: u64, at: (u64, u64), print: u64, looks: u8, uploaded: u64) {
        self.edit(index, write, |w| {
            (w.due, w.looks, w.mapped) = (due, 1, 0);
            w.checked = (at.0, at.1, print, looks, uploaded);
        });
    }

    /// What [`TextureQueue::recheck`] noted of slot `index`, if it is
    /// waiting for such a look.
    fn checked(&self, index: u32) -> Option<(u64, u64, u64, u8, u64)> {
        self.slots.get(&index).map(|w| w.checked).filter(|c| c.2 != 0)
    }

    /// The memory slot `index`'s texture lies in was mapped, unmapped or
    /// written in `frame`: the slot is looked at from frame `due` as one
    /// written now, whatever was known of it (a pass at work on it does
    /// not take it out).
    fn changed(&mut self, index: u32, frame: u64, due: u64) {
        self.writes += 1;
        let write = self.writes;
        let due = self.slots.get(&index).map_or(due, |w| w.due.min(due));
        let (since, waited, away) = self.kept(index);
        self.insert(index, Waiting { due, written: frame, write, looks: 0, mapped: 0, checked: (0, 0, 0, 0, 0), since, waited, away });
    }

    /// Bytes of slot `index`'s memory that were mapped at its last upload
    /// (0: not uploaded, or all of it was).
    fn mapped(&self, index: u32) -> u64 {
        self.slots.get(&index).map_or(0, |w| w.mapped)
    }

    /// For the frame line: slots in the queue; of them due at `frame`;
    /// waiting for their memory (looked at, never uploaded); uploaded in
    /// part; and the frames the oldest due one has waited since its write.
    fn census(&self, frame: u64) -> [u64; 5] {
        let mut c = [self.slots.len() as u64, 0, 0, 0, 0];
        for w in self.slots.values() {
            if w.mapped > 0 {
                c[3] += 1;
            } else if w.looks > 0 {
                c[2] += 1;
            }
            if w.due <= frame {
                c[1] += 1;
                c[4] = c[4].max(frame.saturating_sub(w.written));
            }
        }
        c
    }
}

/// Diagnostics (issue #148, `VICTORY_CALL_KINDS=1`): the time of
/// [`HostHeap::texture_slots_due`] by part, all heaps and threads, a line
/// every 5 s.
#[cfg(feature = "diagnostics")]
mod texq_laps {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    /// Calls; ns taking the lock (and the inbox), finding the due slots
    /// (`all_due`, or the index with the census), the census's own walk,
    /// ordering them; slots queued, due; frames; the longest call (ns).
    static SUMS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
    static LAST_FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
    static LINE_MS: AtomicU64 = AtomicU64::new(0);

    fn on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var("VICTORY_CALL_KINDS").is_ok_and(|v| v.trim() == "1"))
    }

    pub(super) struct Laps(Option<(crate::clock::Instant, [u64; 4])>);

    impl Laps {
        pub(super) fn start() -> Laps {
            Laps(on().then(|| (crate::clock::Instant::now(), [0; 4])))
        }

        pub(super) fn lap(&mut self, part: usize) {
            if let Some((at, ns)) = &mut self.0 {
                let now = crate::clock::Instant::now();
                ns[part] += now.duration_since(*at).as_nanos() as u64;
                *at = now;
            }
        }

        pub(super) fn end(mut self, frame: u64, index: bool, census: [u64; 5]) {
            self.lap(3);
            let Some((_, ns)) = self.0 else {
                return;
            };
            SUMS[0].fetch_add(1, Relaxed);
            for (sum, ns) in SUMS[1..5].iter().zip(ns) {
                sum.fetch_add(ns, Relaxed);
            }
            SUMS[5].fetch_add(census[0], Relaxed);
            SUMS[6].fetch_add(census[1], Relaxed);
            if LAST_FRAME.swap(frame, Relaxed) != frame {
                SUMS[7].fetch_add(1, Relaxed);
            }
            SUMS[8].fetch_max(ns.iter().sum(), Relaxed);
            let now = crate::host::now_ms();
            let last = LINE_MS.load(Relaxed);
            if last == 0 {
                LINE_MS.store(now, Relaxed);
                return;
            }
            if now < last + 5000 || LINE_MS.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
                return;
            }
            let s = SUMS.each_ref().map(|v| v.swap(0, Relaxed) as f64);
            let (calls, frames) = (s[0].max(1.0), s[7].max(1.0));
            let ms = |i: usize| s[i] / 1e6 / frames;
            tracing::info!(
                "texture queue's due slots per frame (VICTORY_CALL_KINDS, texture_slots_due, all threads, VICTORY_TEXQ_INDEX {}): {:.1} calls {:.3} ms: lock {:.3}, due slots {:.3}, census walk {:.3}, order {:.3}; {:.0} slots queued and {:.0} due a call; the longest call {:.3} ms; {:.0} frames",
                if index { "on" } else { "off" },
                s[0] / frames,
                (1..5).map(ms).sum::<f64>(),
                ms(1),
                ms(2),
                ms(3),
                ms(4),
                s[5] / calls,
                s[6] / calls,
                s[8] / 1e6,
                s[7]
            );
        }
    }
}

/// Whether `view` is of a texture the title may fill itself: a texture it
/// placed in memory, or a texture object.
pub(crate) fn is_texture_view(view: &View) -> bool {
    match view {
        View::Placed(false, resource, _) => resource[0] != 1,
        View::Shader(r, _) => crate::resource::buffer_bytes(*r as crate::object::This).is_none(),
        _ => false,
    }
}

/// Buffer views left null because the host would refuse them
/// ([`buffer_view_ok`]), since the start.
pub(crate) static REFUSED_VIEWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether the host device is gone, and why (the first time it is asked
/// after that): for passes that make many views, to name the one that did
/// it.
pub(crate) fn device_removed() -> Option<String> {
    let host = host()?;
    // SAFETY: a plain query.
    let reason = unsafe { host.device.GetDeviceRemovedReason() };
    reason.err().map(|e| e.to_string())
}

/// Writes of title view-heap slots with a placed texture view and with a
/// view of a texture object, since the start (diagnostic counts).
pub(crate) static PLACED_TEXTURE_SLOTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(crate) static OBJECT_TEXTURE_SLOTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Bytes per element of a buffer view, as the console's descriptor holds
/// them for indexed reads (structured: the stride; raw: 1, the index is the
/// byte; typed: the format's); `None` if `view` is not a buffer view.
fn view_stride(view: &View) -> Option<u32> {
    let (stride, raw, format) = view_elements(view)?;
    Some(if stride > 0 {
        stride
    } else if raw {
        1
    } else {
        crate::resource::element(format).map_or(0, |(bytes, _)| bytes as u32)
    })
}

/// What else the table of strides says of a typed buffer view of an integer
/// format (`victory_shader::emit::VIEW_INTEGER`); 0 for any other view.
fn view_kind(view: &View) -> u32 {
    use victory_shader::emit::{VIEW_INTEGER, VIEW_SIGNED};
    match view_elements(view) {
        Some((0, false, 3 | 7 | 12 | 17 | 25 | 30 | 36 | 42 | 50 | 57 | 62)) => VIEW_INTEGER,
        Some((0, false, 4 | 8 | 14 | 18 | 32 | 38 | 43 | 52 | 59 | 64)) => VIEW_INTEGER | VIEW_SIGNED,
        _ => 0,
    }
}

/// A buffer view's structure stride, whether it is raw, and its format;
/// `None` if `view` is not a buffer view.
fn view_elements(view: &View) -> Option<(u32, bool, u32)> {
    const BUFFER: u32 = 1;
    let (words, unordered): (&[u32; 10], bool) = match view {
        View::Shader(_, Some(d)) if d[1] == BUFFER => (d, false),
        View::Unordered(_, _, Some(d)) if d[1] == BUFFER => (d, true),
        View::Placed(unordered, resource, d) if resource[0] == BUFFER => {
            (d[..10].try_into().ok()?, *unordered)
        }
        _ => return None,
    };
    // SAFETY: buffer views' union members.
    Some(unsafe {
        if unordered {
            let d = uav_desc(words);
            let b = d.Anonymous.Buffer;
            (b.StructureByteStride, b.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0, d.Format.0 as u32)
        } else {
            let d = srv_desc(words);
            let b = d.Anonymous.Buffer;
            (b.StructureByteStride, b.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0, d.Format.0 as u32)
        }
    })
}

/// Whether a buffer view that begins `offset` bytes into its host copy begins
/// where no host view can: raw views begin on 16 bytes, others on a multiple
/// of their elements (`stride` of a structured one, which is made raw where it
/// can be, `element` of a typed one). The console's begin on any dword, and
/// the title puts parameter blocks at ring positions: a raw view of 128 bytes
/// at 8 (the colour table bakes'), structured ones of elements that are no
/// divisor of their place (the culling's 456-byte constants). Such a view gets
/// a copy of its own bytes ([`crate::shadow::exact`]). With no raw twin,
/// an untyped structured view also needs that copy to be 16-byte aligned.
/// A typed view of 12-byte elements also needs its own copy when its start
/// is a multiple of 16 but not a multiple of 12.
fn off_elements(offset: u64, stride: u32, raw: bool, element: u64, has_raw_twins: bool) -> bool {
    let needs_raw = stride > 0 && stride.is_multiple_of(4) && !has_raw_twins;
    if raw || needs_raw {
        !offset.is_multiple_of(16)
    } else if stride > 0 {
        !offset.is_multiple_of(16) && !offset.is_multiple_of(u64::from(stride))
    } else {
        element > 0 && !offset.is_multiple_of(element)
    }
}

/// Whether `view` has a raw twin when its host slot is made ([`raw_twins`]):
/// a buffer view or a constant buffer's.
fn twinned(view: &View) -> bool {
    matches!(view, View::Constant(..)) || view_elements(view).is_some()
}

/// Whether views off their copy's elements get a copy of their own bytes. On by
/// default; `VICTORY_VIEW_BYTES=0` leaves them null, as before.
fn view_bytes() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_VIEW_BYTES").is_none_or(|v| v != "0"))
}

/// The copy the buffer view of `[start, start + len)` is made on: `shadow`, the one
/// its buffer has, or one of the view's own bytes ([`off_elements`]).
fn view_home(
    shadow: std::sync::Arc<crate::shadow::Shadow>,
    start: u64,
    len: u64,
    (stride, raw, format): (u32, bool, u32),
) -> std::sync::Arc<crate::shadow::Shadow> {
    let Some(offset) = shadow.offset_in(start).map(|_| shadow.offset(start)) else {
        return shadow;
    };
    if !view_bytes() {
        return shadow;
    }
    let element = crate::resource::element(format).map_or(0, |(bytes, _)| bytes);
    // Pick the same copy when creating the descriptor and when refreshing it,
    // even if the latter lookup comes before the title creates its view heap.
    if stride > 0 {
        probe_view_limit();
    }
    let has_raw_twins = victory_shader::emit::raw_views() != 0;
    if !off_elements(offset, stride, raw, element, has_raw_twins) {
        return shadow;
    }
    crate::shadow::exact(start, len).unwrap_or(shadow)
}

/// For device-removed reports: what the slots of the title's view heap that
/// the words of user data may name hold now ([`crate::host::indirects`]).
#[cfg(feature = "diagnostics")]
pub(crate) fn describe_slots(words: &[u32]) -> Vec<(usize, u32, String)> {
    super::with_view_heap(|host| {
        crate::host::indirects::slots(words, host.count, 6)
            .into_iter()
            .take(24)
            .map(|(word, slot)| (word, slot, host.describe_slot(slot).unwrap_or_default()))
            .collect()
    })
    .unwrap_or_default()
}

/// For `crate::book`: the bytes of up to `n` descriptors of the view heap from
/// slot `at` on (from the first twin on, where `at` lies before it and past
/// the others), as the card's heap has them: the first slot, the bytes, and
/// the slot behind the last one worth reading.
#[cfg(feature = "diagnostics")]
pub(crate) fn shown_bytes(at: u32, n: u32) -> Option<(u32, Vec<u8>, u32)> {
    super::with_view_heap(|host| {
        let own = host.count + host.dynamic;
        let end = if host.raw == 0 { own } else { host.raw + own };
        let at = if at >= own && at < host.raw { host.raw } else { at };
        let stop = if at < own { own } else { end };
        let n = n.min(stop.saturating_sub(at));
        if n == 0 || host.step != 32 {
            return None;
        }
        let mut bytes = vec![0u8; n as usize * 32];
        crate::host::read_into(host.cpu(at).ptr as *const u8, &mut bytes).then_some((at, bytes, end))
    })?
}

/// For `crate::book`: what our books say of a slot of the view heap.
#[cfg(feature = "diagnostics")]
pub(crate) fn slot_story(slot: u32) -> String {
    use std::sync::atomic::Ordering::Relaxed;
    use windows::core::Interface;
    super::with_view_heap(|host| {
        let (index, twin) = if host.raw != 0 && slot >= host.raw { (slot - host.raw, true) } else { (slot, false) };
        let mut text = if index < host.count {
            format!("title slot {index}, made from {}", host.describe_slot(index).unwrap_or_default())
        } else {
            let taken = host.next.lock().unwrap_or_else(|e| e.into_inner()).get((index - host.count) as usize);
            format!("dynamic slot {} (taken {taken:?})", index - host.count)
        };
        if twin {
            let made = host.has_twins(index).then(|| host.twin_get(index));
            text.push_str(&format!(", its raw twin (made {made:?})"));
        }
        if let Some(at) = host.written.get(slot as usize) {
            text.push_str(&format!(", written last at {:.1} s", f64::from(at.load(Relaxed)) / 1e3));
        }
        let before = BEFORE.lock().unwrap_or_else(|e| e.into_inner()).get(&index).copied();
        if let Some((was, at, (started, finished), by)) = before {
            let what = match view_at(was as u32, (was >> 32) as u32) {
                _ if was == 0 => "nothing (or the neutral texture)".into(),
                None => "a view that is gone".into(),
                Some(view) => format!("{view:?}").chars().take(160).collect::<String>(),
            };
            text.push_str(&format!(
                ", changed ({by}) at {:.3} s with submissions {started} begun and {finished} finished, showed before: {what}",
                at as f64 / 1e3
            ));
        }
        let kept = host.kept_in(index);
        match kept {
            None => text.push_str(", holds nothing"),
            Some(resource) => {
                // SAFETY: a resource the slot holds.
                let d = unsafe { resource.GetDesc() };
                let gpu = if d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
                    // SAFETY: as above.
                    unsafe { resource.GetGPUVirtualAddress() }
                } else {
                    0
                };
                text.push_str(&format!(
                    ", holds {:#x}: dimension {} {}x{}x{} levels {} f{} at {gpu:#x}, {} references",
                    resource.as_raw() as usize,
                    d.Dimension.0,
                    d.Width,
                    d.Height,
                    d.DepthOrArraySize,
                    d.MipLevels,
                    d.Format.0,
                    crate::host::references(&resource)
                ));
            }
        }
        text
    })
    .unwrap_or_default()
}

/// Host heaps' GPU ranges (start, bytes, bytes per slot, sampler), for
/// device-removed reports: a shader indexing a heap past its end faults.
static GPU_RANGES: Mutex<Vec<(u64, u64, u64, bool)>> = Mutex::new(Vec::new());

/// For device-removed reports: where host GPU address `va` lies against
/// the host descriptor heaps.
pub(crate) fn near_heaps(va: u64) -> String {
    let ranges = GPU_RANGES.lock().unwrap_or_else(|e| e.into_inner());
    let mut text = String::new();
    for &(start, bytes, step, sampler) in ranges.iter() {
        let kind = if sampler { "sampler" } else { "view" };
        let place = if va < start {
            format!("{:#x} below", start - va)
        } else if va < start + bytes {
            format!("inside, slot {}", (va - start) / step)
        } else {
            format!("{:#x} past its end (slot {})", va - start - bytes, (va - start) / step)
        };
        text.push_str(&format!("; {kind} heap {start:#x}+{bytes:#x}: {place}"));
    }
    text
}

/// The host's limit for shader-visible view heaps on resource binding
/// tiers 1 and 2; tier 3 hardware may take more.
const PORTABLE_VIEWS: u32 = 1_000_000;

/// The size of every host view heap on a host that takes more than
/// [`PORTABLE_VIEWS`] (AMD): the title's heap (a little over 1,000,000
/// views in the retail game) plus [`DYNAMIC`] fits with room to spare, and
/// the last slot is the null slot every view index at or past it reads.
const UNCAPPED_VIEWS: u32 = 1 << 21;

/// Where the raw twins of the title's slots start in a heap that has them
/// ([`raw_twins`]): past every slot a title's heap and the dynamic ones take.
const RAW_TWINS: u32 = 1 << 21;

/// Whether view heaps keep a raw twin of every buffer view of the title's
/// slots, which shaders read that pick buffers by an index they compute
/// (`victory_shader::emit::raw_views` says why; `VICTORY_RAW_VIEWS=0`: they
/// read the title's slots themselves, as before). Needs a host that takes
/// heaps of 2^22 views.
fn raw_twins() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_RAW_VIEWS").is_none_or(|v| v != "0"))
}

/// Picks, once, the null slot at the end of every host view heap and tells
/// the translator now (`set_view_heap_limit`) instead of when the title's
/// heap is made: a shader keeps the limit it was translated with, and the
/// title makes 25 pipelines (their shaders translated at once) before it
/// makes its view heap. Called before a shader is translated and before a
/// view heap is made.
///
/// Every host clamps. A host that caps view heaps at [`PORTABLE_VIEWS`]
/// (NVIDIA) hung on a view index past the heap; one that does not (AMD
/// RDNA3, RX 7900 XT) took a page fault and removed the device on entering
/// the world: a compute program read view slot 16,777,088 (0xffff80) of a
/// heap of 1,507,328, past its end. Unclamped, that index is undefined on
/// any host.
pub(crate) fn probe_view_limit() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let Some(host) = host() else { return };
        let fits = |count: u32| {
            // SAFETY: plain heap creation; the heap is released at once.
            let made: windows::core::Result<ID3D12DescriptorHeap> = unsafe {
                host.device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                        NumDescriptors: count,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        NodeMask: 0,
                    })
            };
            made.is_ok()
        };
        let twins = raw_twins() && fits(2 * RAW_TWINS);
        if twins {
            victory_shader::emit::set_raw_views(RAW_TWINS);
        }
        // (The twins lie past the null slot.)
        let views = if twins {
            RAW_TWINS
        } else if fits(UNCAPPED_VIEWS) {
            UNCAPPED_VIEWS
        } else {
            PORTABLE_VIEWS
        };
        tracing::info!(
            views,
            raw_twins = twins,
            "host view heaps hold {views} views; view indices are clamped to the null slot at the end from the first shader on"
        );
        victory_shader::emit::set_view_heap_limit(views - 1);
    });
}

/// Slots past the title's in a view heap, for tables a draw needs made
/// afresh (constant buffers copied per draw). A list holds the slots it
/// took until it is reset (its submissions have run) or released.
/// 2^16 ran out in the world ("no free dynamic descriptor slots", run 11;
/// upstream PR #336 takes 2^18). On a host heap capped at 1,000,000 views
/// (NVIDIA) these come out of the title's slots, whose highest seen is
/// about 720,000: 2^17 left 868,000 of them, and ran out in the opening
/// cutscene (a frame asks for up to 16,000 tables while the frame before
/// still holds its own; a draw refused its table read slots never made
/// for it, and the card stopped within frames). 2^18 leaves 737,000; a
/// table past them is made afresh in these slots like any other.
pub(crate) const DYNAMIC: u32 = 1 << 18;

/// [`DYNAMIC`] for a heap of `count` title slots whose null slot is `null`
/// (0: none): up to four times as many where the host heap has the room (a
/// host that takes more than [`PORTABLE_VIEWS`]; `VICTORY_DYNAMIC_SLOTS`
/// sets the most). 2^18 ran out in the title's bigger places (session
/// play-1125-0127: 27,000 to 35,000 tables a frame, up to 3,285 of them
/// refused, with 2,639 indirect draws and dispatches).
fn dynamic_slots(count: u32, null: u32) -> u32 {
    static MOST: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    let most = *MOST.get_or_init(|| {
        std::env::var("VICTORY_DYNAMIC_SLOTS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(DYNAMIC << 2)
    });
    if null < PORTABLE_VIEWS {
        return DYNAMIC;
    }
    null.saturating_sub(count).min(most).max(DYNAMIC)
}

impl HostHeap {
    pub(crate) fn new(sampler: bool, count: u32) -> Option<Self> {
        let host = host()?;
        let kind = if sampler {
            D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER
        } else {
            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV
        };
        let make = |count: u32| -> windows::core::Result<ID3D12DescriptorHeap> {
            // SAFETY: plain heap creation.
            unsafe {
                host.device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: kind,
                        NumDescriptors: count,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        NodeMask: 0,
                    })
            }
        };
        // A view heap ends at the null slot shaders clamp view indices to
        // (`probe_view_limit`), whatever the title's own count: the title's
        // slots, then the dynamic ones, then null up to and with that slot.
        // Sampler heaps always back the full 2,048 hardware limit and reserve
        // slot 2,047 as a permanent null point sampler so `umin(index, 2047)`
        // in `victory-shader` never reads past smaller title sampler heaps.
        const SAMPLERS: u32 = 2048;
        if !sampler {
            probe_view_limit();
        }
        let null = if sampler {
            SAMPLERS - 1
        } else {
            victory_shader::emit::view_heap_limit()
        };
        let raw = if sampler { 0 } else { victory_shader::emit::raw_views() };
        let extra = if sampler { 0 } else { dynamic_slots(count, null) };
        let (heap, count, size) = if sampler {
            let fitted = count.min(SAMPLERS - 1);
            match make(SAMPLERS) {
                Ok(heap) => (heap, fitted, SAMPLERS),
                Err(e) => {
                    tracing::warn!(error = %e, count, sampler, "no host descriptor heap");
                    return None;
                }
            }
        } else if null == 0 {
            match make(count + extra) {
                Ok(heap) => (heap, count, count + extra),
                Err(e) => {
                    tracing::warn!(error = %e, count, sampler, "no host descriptor heap");
                    return None;
                }
            }
        } else {
            let size = if raw == 0 { null + 1 } else { 2 * raw };
            let fitted = if count + extra <= null {
                count
            } else {
                // shortcut: descriptors past the host's limit are left out; a title that reaches
                // them needs remapping. They read the null slot instead.
                tracing::warn!(count, "host view heap capped at {size}; views past it read a null slot");
                null - extra
            };
            match make(size) {
                Ok(heap) => (heap, fitted, size),
                Err(e) => {
                    tracing::warn!(error = %e, count, size, "no host view heap");
                    return None;
                }
            }
        };
        // SAFETY: a live heap.
        let (cpu, step) = unsafe {
            (
                heap.GetCPUDescriptorHandleForHeapStart().ptr,
                host.device.GetDescriptorHandleIncrementSize(kind),
            )
        };
        tracing::debug!(count, sampler, "host descriptor heap");
        // SAFETY: a live shader-visible heap.
        let gpu = unsafe { heap.GetGPUDescriptorHandleForHeapStart().ptr };
        GPU_RANGES.lock().unwrap_or_else(|e| e.into_inner()).push((
            gpu,
            u64::from(size) * u64::from(step),
            u64::from(step),
            sampler,
        ));
        let strides = (!sampler)
            .then(|| {
                // The strides, then the views' title addresses
                // (`victory_shader::emit::VIEW_ADDRESSES`).
                let bytes = u64::from(victory_shader::emit::SLOT_STRIDES_BYTES);
                let (buffer, data) = host.upload_buffer(bytes)?;
                // SAFETY: the buffer's whole mapping; a live buffer.
                let gpu = unsafe {
                    std::ptr::write_bytes(data, 0, bytes as usize);
                    buffer.GetGPUVirtualAddress()
                };
                crate::host::name(&buffer, || "element strides by view heap slot".to_owned());
                Some((buffer, gpu, data as usize))
            })
            .flatten();
        let queued = std::sync::Arc::new(Queued::new(if sampler { 0 } else { count }));
        let h = HostHeap {
            buffer_sweep: Mutex::default(),
            buffer_frame: std::sync::atomic::AtomicU64::new(u64::MAX),
            heap,
            cpu,
            step,
            count,
            dynamic: extra,
            sampler,
            raw,
            twins_count: if raw == 0 { 0 } else { count + extra },
            twins: (0..if raw == 0 { 0 } else { (count + extra) as usize }.div_ceil(64))
                .map(|_| std::sync::atomic::AtomicU64::new(0))
                .collect(),
            #[cfg(feature = "diagnostics")]
            written: (0..if sampler || !crate::book::on() { 0 } else { size })
                .map(|_| std::sync::atomic::AtomicU32::new(0))
                .collect(),
            made: Made::new(count as usize),
            quick: (0..count).map(|_| std::sync::atomic::AtomicU64::new(0)).collect(),
            copied: Mutex::new(Vec::new()),
            waiting: Mutex::default(),
            away: Mutex::default(),
            kept: (0..count + extra).map(|_| Mutex::new(None)).collect(),
            kept_raw: (0..count + extra)
                .map(|_| std::sync::atomic::AtomicUsize::new(0))
                .collect(),
            dynamic_kept_count: std::sync::atomic::AtomicUsize::new(0),
            next: Mutex::new(DynamicSlots::new(extra as usize)),
            free: std::sync::atomic::AtomicU32::new(extra),
            too_long: std::sync::atomic::AtomicU32::new(u32::MAX),
            number: {
                static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
            strides,
            strides_nonzero: Slots::new(if sampler { 0 } else { (count + extra) as usize }),
            buffers: Slots::new(count as usize),
            changed: Slots::new(count as usize),
            textures: Mutex::new(TextureQueue { queued: queued.clone(), ..Default::default() }),
            tex_inbox: Mutex::new(Vec::new()),
            tex_inbox_pending: std::sync::atomic::AtomicBool::new(false),
            queued,
            tabled: (0..if sampler { 0 } else { count })
                .map(|_| std::sync::atomic::AtomicU32::new(0))
                .collect(),
            placed: {
                let spans = std::sync::Arc::<Mutex<Spans>>::default();
                if !sampler {
                    PLACED_SPANS
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(std::sync::Arc::downgrade(&spans));
                }
                spans
            },
            spanned: Slots::new((count + extra) as usize),
            has_tlas_slots: std::sync::atomic::AtomicBool::new(false),
            tlas_slots: Mutex::default(),
        };
        // A slot never written is undefined: shaders reading one (a slot
        // the title wrote in a way we do not know, or a table entry no
        // used-resource entry names) read a wild address. Every slot starts
        // null instead.
        let started = crate::clock::Instant::now();
        if let Err(e) = h.fill_null(kind, size) {
            tracing::warn!(error = %e, "host descriptor heap not made null");
        }
        tracing::debug!(ms = started.elapsed().as_millis(), "host descriptor heap made null");
        Some(h)
    }

    /// Makes the first `total` slots null: one null slot in a CPU-side heap,
    /// doubled by copies to a block, the block copied over the heap.
    fn fill_null(&self, kind: D3D12_DESCRIPTOR_HEAP_TYPE, total: u32) -> windows::core::Result<()> {
        const BLOCK: u32 = 1 << 16;
        let Some(host) = host() else { return Ok(()) };
        // SAFETY: plain heap creation and copies inside live heaps.
        unsafe {
            let block: ID3D12DescriptorHeap =
                host.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: BLOCK,
                    ..Default::default()
                })?;
            let start = block.GetCPUDescriptorHandleForHeapStart();
            let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: start.ptr + (i * self.step) as usize,
            };
            // (The twins are null buffer views.)
            let ends = if self.raw == 0 { [total, total] } else { [self.raw.min(total), total] };
            let mut done = 0;
            for (twin, end) in ends.into_iter().enumerate() {
                if done == end {
                    continue;
                }
                if self.sampler {
                    null_sampler(start);
                } else if twin == 1 {
                    null_buffer_view(start);
                } else {
                    null_view(start);
                }
                let mut filled = 1;
                while filled < BLOCK {
                    let n = filled.min(BLOCK - filled);
                    host.device.CopyDescriptorsSimple(n, at(filled), start, kind);
                    filled += n;
                }
                while done < end {
                    let n = BLOCK.min(end - done);
                    host.device.CopyDescriptorsSimple(n, self.cpu(done), start, kind);
                    done += n;
                }
            }
        }
        Ok(())
    }

    /// A plain point sampler at slot `index`, for sampler slots without a
    /// view.
    fn null_sampler(&self, index: u32) {
        null_sampler(self.at(index));
        self.put(index);
    }
}

/// A plain point sampler at `at`.
fn null_sampler(at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    let Some(host) = host() else { return };
    let desc = D3D12_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
        ..Default::default()
    };
    // SAFETY: a slot of a sampler heap of ours.
    unsafe { host.device.CreateSampler(&desc, at) };
}

/// Compact `u64` bitset allocator for a view heap's dynamic descriptor slots.
struct DynamicSlots {
    cursor: u32,
    cursors: [u32; 8],
    owners: [u32; 8],
    len: usize,
    /// Bit `i` is 1 when dynamic slot `i` is taken; padding bits `>= len` are
    /// kept set so word-level scans never allocate past `len`.
    bits: Vec<u64>,
}

impl DynamicSlots {
    fn new(len: usize) -> Self {
        let mut bits = vec![0u64; len.div_ceil(64)];
        if !len.is_multiple_of(64) {
            *bits.last_mut().unwrap() = !0u64 << (len & 63);
        }
        let cursors = std::array::from_fn(|i| {
            if len >= 4096 {
                (((i * len) / 8) & !511) as u32
            } else {
                0
            }
        });
        Self { cursor: 0, cursors, owners: [0; 8], len, bits }
    }

    #[cfg(feature = "diagnostics")]
    fn get(&self, i: usize) -> Option<bool> {
        (i < self.len).then(|| (self.bits[i >> 6] >> (i & 63)) & 1 != 0)
    }

    /// Finds the first run of `n` consecutive free slots in `[start, end)`.
    fn find_in(&self, start: usize, end: usize, n: usize) -> Option<usize> {
        let mut run = 0usize;
        let mut pos = start;
        while pos < end {
            let wi = pos >> 6;
            let bi = pos & 63;
            let avail = (64 - bi).min(end - pos);
            let word = self.bits[wi] >> bi;
            if avail == 64 {
                if word == 0 {
                    if run + 64 >= n {
                        return Some(pos - run);
                    }
                    run += 64;
                    pos += 64;
                    continue;
                }
                if word == u64::MAX {
                    run = 0;
                    pos += 64;
                    continue;
                }
            }
            let mask = if avail == 64 { u64::MAX } else { (1u64 << avail) - 1 };
            let mut w = word | !mask;
            let mut off = 0usize;
            while off < avail {
                if w & 1 == 0 {
                    let free = (w.trailing_zeros() as usize).min(avail - off);
                    if run + free >= n {
                        return Some(pos + off - run);
                    }
                    run += free;
                    off += free;
                    if off >= avail {
                        break;
                    }
                    w >>= free;
                } else {
                    let taken = (w.trailing_ones() as usize).min(avail - off);
                    run = 0;
                    off += taken;
                    if off >= avail {
                        break;
                    }
                    w >>= taken;
                }
            }
            pos += avail;
        }
        None
    }

    fn set_range(&mut self, from: usize, to: usize) {
        let mut pos = from;
        while pos < to {
            let wi = pos >> 6;
            let bi = pos & 63;
            let take = (64 - bi).min(to - pos);
            let mask = if take == 64 { u64::MAX } else { ((1u64 << take) - 1) << bi };
            self.bits[wi] |= mask;
            pos += take;
        }
    }

    fn clear_range(&mut self, from: usize, to: usize) -> u32 {
        let mut cleared = 0u32;
        let mut pos = from;
        while pos < to {
            let wi = pos >> 6;
            let bi = pos & 63;
            let take = (64 - bi).min(to - pos);
            let mask = if take == 64 { u64::MAX } else { ((1u64 << take) - 1) << bi };
            cleared += (self.bits[wi] & mask).count_ones();
            self.bits[wi] &= !mask;
            pos += take;
        }
        cleared
    }

    /// Searches from `cursor` to `len`, then `0..min(cursor + n - 1, len)` so
    /// contiguous runs crossing `cursor` are not missed.
    fn take(&mut self, n: usize) -> Option<usize> {
        let cursor = self.cursor as usize;
        let end = self.len;
        let second_end = cursor.saturating_add(n.saturating_sub(1)).min(end);
        let first = self.find_in(cursor, end, n).or_else(|| self.find_in(0, second_end, n))?;
        self.set_range(first, first + n);
        self.cursor = ((first + n) % end) as u32;
        Some(first)
    }

    /// Per-thread sharded allocation: spreads concurrent worker threads across
    /// 8 distant regions of the dynamic ring to prevent cross-thread false
    /// sharing on `twins`, `strides_nonzero`, and `strides` cache lines.
    /// The first thread to allocate on a heap claims shard 0 (cursor 0),
    /// keeping single-threaded allocation contiguous from the start.
    fn take_shard(&mut self, n: usize, tid: u32) -> Option<usize> {
        if self.len < 4096 {
            return self.take(n);
        }
        let s = self
            .owners
            .iter()
            .position(|&o| o == tid)
            .unwrap_or_else(|| {
                if let Some(empty) = self.owners.iter().position(|&o| o == 0) {
                    self.owners[empty] = tid;
                    empty
                } else {
                    (tid as usize) & 7
                }
            });
        let cursor = self.cursors[s] as usize;
        let end = self.len;
        let second_end = cursor.saturating_add(n.saturating_sub(1)).min(end);
        let first = self.find_in(cursor, end, n).or_else(|| self.find_in(0, second_end, n))?;
        self.set_range(first, first + n);
        self.cursors[s] = ((first + n) % end) as u32;
        Some(first)
    }
}

/// How many dynamic slots a thread takes from a heap's map at once
/// ([`slot_runs`]).
const SLOT_RUN: u32 = 512;

thread_local! {
    /// The runs of dynamic slots this thread holds, by heap: the heap's
    /// number, the next slot of the run and its end (dynamic slots, from 0).
    static SLOT_RUNS: std::cell::RefCell<Vec<(u64, u32, u32)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// How many tables this thread takes alone before it looks for a run
    /// again, after a search that found none.
    static SLOT_RUN_WAIT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// `n` slots from the run held of the heap `number`, if it has them.
fn take_held(runs: &mut [(u64, u32, u32)], number: u64, n: u32) -> Option<u32> {
    let run = runs.iter_mut().find(|e| e.0 == number)?;
    (run.2 - run.1 >= n).then(|| {
        let first = run.1;
        run.1 += n;
        first
    })
}

/// Whether a thread takes dynamic slots from a heap's map a run of
/// [`SLOT_RUN`] at a time and serves its tables from that run without the
/// map's lock (`VICTORY_SLOT_RUNS`, on unless 0; A/B-able).
///
/// At the car park the eight threads that translate list calls ask for
/// 17,700 tables a frame, each under the one lock of the heap's map: three
/// quarters of the time they wait for locks is there, 3.3 % of their
/// samples (`VICTORY_PROFILE`, run 955; issue #111). With runs the lock is
/// taken once in some tens of tables. A table longer than a quarter of a
/// run is taken alone, as before, and so is every table when no run of that
/// length is free.
///
/// The slots of a run not yet given out count as taken: a thread that goes
/// on to another run gives the rest back, a thread that ends keeps at most
/// one run of each heap (the threads that record are made once).
fn slot_runs() -> bool {
    // (The tests of the map itself take each table alone.)
    #[cfg(test)]
    {
        RUNS_IN_TEST.with(|r| r.get())
    }
    #[cfg(not(test))]
    {
        crate::toggled!("VICTORY_SLOT_RUNS")
    }
}

#[cfg(test)]
thread_local! {
    static RUNS_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl HostHeap {
    /// `n` consecutive free dynamic slots (view heaps only), taken until
    /// [`HostHeap::release`]: the first's index.
    pub(crate) fn dynamic(&self, n: u32) -> Option<u32> {
        if self.sampler || n == 0 || n > self.dynamic {
            return None;
        }
        #[cfg(feature = "diagnostics")]
        let started = crate::clock::Instant::now();
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::DynamicAsked, 1);
        static NEXT_TID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        thread_local! {
            static TID: u32 = NEXT_TID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        // From the run this thread holds, without the lock.
        let runs = slot_runs() && n <= SLOT_RUN / 4;
        if runs && let Some(first) = SLOT_RUNS.with(|r| take_held(&mut r.borrow_mut(), self.number, n)) {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::DynamicNs, started.elapsed().as_nanos() as u64);
            return Some(self.count + first);
        }
        let mut slots = self.next.lock().unwrap_or_else(|e| e.into_inner());
        if runs {
            // What is left of the run it held goes back; a new run is taken
            // whole, and the table is its beginning.
            let left = SLOT_RUNS.with(|r| {
                let mut r = r.borrow_mut();
                r.iter().position(|e| e.0 == self.number).map(|at| r.swap_remove(at))
            });
            if let Some((_, next, end)) = left
                && next < end
            {
                let given = slots.clear_range(next as usize, end as usize);
                self.free.fetch_add(given, std::sync::atomic::Ordering::Relaxed);
                self.too_long.store(u32::MAX, std::sync::atomic::Ordering::Relaxed);
            }
            // (After a search that found no run of that length, the next
            // tables are taken alone without another: it walks the whole map.)
            let search = SLOT_RUN_WAIT.with(|w| {
                let left = w.get();
                w.set(left.saturating_sub(1));
                left == 0
            });
            let run = if search
                && self.free.load(std::sync::atomic::Ordering::Relaxed) >= SLOT_RUN
                && SLOT_RUN < self.too_long.load(std::sync::atomic::Ordering::Relaxed)
            {
                let run = slots.take_shard(SLOT_RUN as usize, TID.with(|&id| id));
                if run.is_none() {
                    SLOT_RUN_WAIT.with(|w| w.set(256));
                }
                run
            } else {
                None
            };
            if let Some(first) = run {
                self.free.fetch_sub(SLOT_RUN, std::sync::atomic::Ordering::Relaxed);
                let first = first as u32;
                SLOT_RUNS.with(|r| r.borrow_mut().push((self.number, first + n, first + SLOT_RUN)));
                #[cfg(feature = "diagnostics")]
                crate::copystat::add(crate::copystat::C::DynamicNs, started.elapsed().as_nanos() as u64);
                return Some(self.count + first);
            }
            // (No run of that length is free: the table alone, as before.)
        }
        let enough = self.free.load(std::sync::atomic::Ordering::Relaxed) >= n
            && n < self.too_long.load(std::sync::atomic::Ordering::Relaxed);
        let found = if enough { slots.take_shard(n as usize, TID.with(|&id| id)) } else { None };
        let Some(first) = found else {
            if enough {
                self.too_long.fetch_min(n, std::sync::atomic::Ordering::Relaxed);
            }
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!(n, "no free dynamic descriptor slots: a table is not made"));
            #[cfg(feature = "diagnostics")]
            {
                use crate::copystat::{C, add};
                add(C::DynamicRefused, 1);
                add(C::DynamicNs, started.elapsed().as_nanos() as u64);
            }
            return None;
        };
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::DynamicNs, started.elapsed().as_nanos() as u64);
        self.free.fetch_sub(n, std::sync::atomic::Ordering::Relaxed);
        Some(self.count + first as u32)
    }

    /// The title slots this heap has host slots for; fewer than the title's
    /// when the host caps its size.
    pub(crate) fn count(&self) -> u32 {
        self.count
    }

    /// Leave some space for lists that need to finish before the queue can
    /// submit them. Called between thin recording chunks.
    pub(crate) fn dynamic_pressure(&self) -> bool {
        self.free.load(std::sync::atomic::Ordering::Relaxed) < self.dynamic.saturating_mul(5) / 8
    }

    /// Writes the word of the table of element strides for a freshly allocated
    /// dynamic slot `index`, which holds `view` of a table made afresh: shaders
    /// ask it whether a typed view in a table is of an integer format
    /// (`victory_shader::emit::VIEW_INTEGER`).
    pub(crate) fn dynamic_word(&self, index: u32, view: Option<&View>) {
        let word = view.and_then(view_stride).unwrap_or(0) | view.map_or(0, view_kind);
        self.dynamic_word_raw(index, word);
    }

    /// Writes a precomputed stride/kind word for a freshly allocated dynamic
    /// slot `index`. Because [`HostHeap::null_dynamic_many`] clears non-zero
    /// dynamic stride words and their bitmap bits before slots are released,
    /// `word == 0` is a no-op with zero atomic or PCIe WC traffic.
    #[inline]
    pub(crate) fn dynamic_word_raw(&self, index: u32, word: u32) {
        if word == 0 {
            return;
        }
        if let Some((_, _, data)) = &self.strides
            && index >= self.count
            && index < victory_shader::emit::SLOT_STRIDES_COUNT
        {
            // SAFETY: inside the mapping; the slot is this caller's until
            // its flight has landed.
            unsafe { (*data as *mut u32).add(index as usize).write_volatile(word) };
            let w = (index as usize) >> 6;
            if let Some(word_ref) = self.strides_nonzero.0.get(w) {
                let bit = 1u64 << (index & 63);
                let batched = TABLE_BATCH.with(|b| {
                    let mut b = b.borrow_mut();
                    if b.on {
                        b.set_twin(word_ref as *const std::sync::atomic::AtomicU64, bit);
                        true
                    } else {
                        false
                    }
                });
                if !batched {
                    word_ref.fetch_or(bit, std::sync::atomic::Ordering::AcqRel);
                }
            }
        }
    }

    /// The GPU address of the table of element strides by title slot (view
    /// heaps).
    pub(crate) fn strides_gpu(&self) -> Option<u64> {
        self.strides.as_ref().map(|s| s.1)
    }

    /// The table's buffer, for a list to hold.
    pub(crate) fn strides_buffer(&self) -> Option<&ID3D12Resource> {
        self.strides.as_ref().map(|s| &s.0)
    }

    fn push_tex_inbox(&self, op: TexInboxOp) {
        let mut inbox = self.tex_inbox.lock().unwrap_or_else(|e| e.into_inner());
        inbox.push(op);
        self.tex_inbox_pending.store(true, std::sync::atomic::Ordering::Release);
    }

    fn drain_tex_inbox(&self, textures: &mut TextureQueue) {
        use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
        if !self.tex_inbox_pending.load(Acquire) {
            return;
        }
        let ops = {
            let mut inbox = self.tex_inbox.lock().unwrap_or_else(|e| e.into_inner());
            self.tex_inbox_pending.store(false, Release);
            if inbox.is_empty() {
                return;
            }
            std::mem::take(&mut *inbox)
        };
        for op in ops {
            match op {
                TexInboxOp::TakeOut(index) => {
                    if textures.take_out(index) {
                        TABLED_WRITES[1].fetch_add(1, Relaxed);
                    }
                }
                TexInboxOp::Written(index, frame, due, seen) => {
                    textures.written(index, frame, due, seen);
                }
                TexInboxOp::Remove(index) => {
                    textures.remove(index);
                }
            }
        }
    }

    fn lock_textures(&self) -> std::sync::MutexGuard<'_, TextureQueue> {
        let mut textures = self.textures.lock().unwrap_or_else(|e| e.into_inner());
        self.drain_tex_inbox(&mut textures);
        textures
    }

    /// Up to `max` title slots whose texture view is due at `frame`, each
    /// with its write number, in the order to serve them
    /// ([`TextureQueue::due`]), and the queue's counts
    /// ([`TextureQueue::census`]).
    pub(crate) fn texture_slots_due(&self, frame: u64, max: usize) -> (Vec<(u32, u64)>, [u64; 5]) {
        #[cfg(feature = "diagnostics")]
        let mut laps = texq_laps::Laps::start();
        let index = texq_index().1;
        let (due, census) = {
            let textures = self.lock_textures();
            #[cfg(feature = "diagnostics")]
            laps.lap(0);
            if index {
                let found = textures.due_from_index(frame, max > 0);
                #[cfg(feature = "diagnostics")]
                laps.lap(1);
                found
            } else {
                let due = if max == 0 { Due::default() } else { textures.all_due(frame) };
                #[cfg(feature = "diagnostics")]
                laps.lap(1);
                let census = textures.census(frame);
                #[cfg(feature = "diagnostics")]
                laps.lap(2);
                (due, census)
            }
        };
        let order = TextureQueue::in_order(due, max);
        #[cfg(feature = "diagnostics")]
        laps.end(frame, index, census);
        (order, census)
    }

    /// A number that changes when a slot is written or made due anew, and
    /// whether memory was noted since a pass last took the notes.
    pub(crate) fn texture_news(&self) -> (u64, bool) {
        let writes = self.lock_textures().writes;
        let noted = |ranges: &Mutex<Vec<(u64, u64)>>| !ranges.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
        (writes, noted(&REMAPPED) || noted(&PAGE_WRITTEN))
    }

    /// Every title slot of the queue that is due at `frame`, and whether
    /// it was uploaded before (in part, or whole and waiting for another
    /// look): for the card accounting line
    /// (`crate::resource::card_accounting`).
    pub(crate) fn texture_slots_all_due(&self, frame: u64) -> Vec<(u32, bool)> {
        let textures = self.lock_textures();
        textures
            .slots
            .iter()
            .filter(|(_, w)| w.due <= frame)
            .map(|(&index, w)| (index, w.mapped > 0 || w.checked.2 != 0))
            .collect()
    }

    /// The texture view of title slot `index` (as handed out with `write`)
    /// was brought up to date: due again from frame `again` (uploaded with
    /// that many bytes of its memory there, not all), or not until the
    /// slot is written again.
    pub(crate) fn texture_slot_since(&self, index: u32) -> Option<(u64, bool, u64)> {
        self.lock_textures().since(index)
    }

    /// The texture view of title slot `index` (as handed out with `write`)
    /// was brought up to date: see [`HostHeap::texture_slot_done`].
    pub(crate) fn texture_slot_done(&self, index: u32, write: u64, again: Option<(u64, u64)>) {
        let mut textures = self.lock_textures();
        match again {
            Some((frame, mapped)) => textures.partly(index, write, frame, mapped),
            None => textures.done(index, write),
        }
    }

    /// Title slot `index` was uploaded whole: see [`TextureQueue::recheck`].
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn texture_slot_recheck(
        &self,
        index: u32,
        write: u64,
        due: u64,
        at: (u64, u64),
        print: u64,
        looks: u8,
        uploaded: u64,
    ) {
        let mut textures = self.lock_textures();
        textures.recheck(index, write, due, at, print, looks, uploaded);
    }

    /// See [`TextureQueue::checked`].
    pub(crate) fn texture_slot_checked(&self, index: u32) -> Option<(u64, u64, u64, u8, u64)> {
        self.lock_textures().checked(index)
    }

    /// Nothing to upload at title slot `index` now (its memory is not
    /// mapped, or no more of it than before): looked at again after 1, 2,
    /// 4, ... frames, at most `most`.
    pub(crate) fn texture_slot_later(&self, index: u32, write: u64, frame: u64, most: u64) {
        let mut textures = self.lock_textures();
        textures.later(index, write, frame, most);
    }

    /// See [`TextureQueue::hold`].
    pub(crate) fn texture_slot_held(&self, index: u32, write: u64, due: u64) {
        self.lock_textures().hold(index, write, due);
    }

    /// See [`TextureQueue::room`].
    pub(crate) fn texture_slots_room(&self, frame: u64) -> usize {
        self.lock_textures().room(frame)
    }

    /// Bytes of title slot `index`'s memory that were mapped when it was
    /// last uploaded in part (0: not uploaded, or whole).
    pub(crate) fn texture_slot_mapped(&self, index: u32) -> u64 {
        self.lock_textures().mapped(index)
    }

    /// Takes the ranges of title memory the runtime mapped, unmapped or
    /// wrote since the last call ([`remapped`]) and makes the slots whose
    /// placed texture lies there due from the next frame (by when a write
    /// under way has landed): memory that arrived is uploaded, memory that
    /// went makes the slot null ([`HostHeap::texture_slot_gone`]), and a
    /// texture streamed into the place of another of the same description
    /// is uploaded although no descriptor says so. Slots tables read are
    /// left to their draws. Returns how many slots it made due.
    /// shortcut: the ranges are kept in one place for all heaps; the heap
    /// whose pass runs first takes them (a title has one view heap).
    pub(crate) fn texture_slots_remapped(&self, frame: u64) -> usize {
        use std::sync::atomic::Ordering::Relaxed;
        self.texture_slots_page_written(frame);
        let mut ranges = std::mem::take(&mut *REMAPPED.lock().unwrap_or_else(|e| e.into_inner()));
        if ranges.is_empty() {
            return 0;
        }
        join(&mut ranges);
        let mut slots: Vec<u32> = {
            let placed = self.placed.lock().unwrap_or_else(|e| e.into_inner());
            ranges.iter().flat_map(|&(start, end)| placed.slots_in(start, end)).collect()
        };
        slots.sort_unstable();
        slots.dedup();
        slots.retain(|&slot| !self.tabled_lately(slot, frame));
        let mut textures = self.lock_textures();
        for &slot in &slots {
            textures.changed(slot, frame, frame + 1);
        }
        STALE[3].fetch_add(slots.len() as u64, Relaxed);
        slots.len()
    }

    /// Makes the slots of the textures filled with less than was mapped
    /// ([`read_short`]) due from the next frame on. Returns how many.
    pub(crate) fn texture_slots_short(&self, frame: u64) -> usize {
        if self.sampler {
            return 0;
        }
        let starts = std::mem::take(&mut SHORT.lock().unwrap_or_else(|e| e.into_inner()).0);
        if starts.is_empty() {
            return 0;
        }
        let mut slots: Vec<u32> = {
            let placed = self.placed.lock().unwrap_or_else(|e| e.into_inner());
            starts.iter().flat_map(|&start| placed.slots_at(start)).collect()
        };
        slots.sort_unstable();
        slots.dedup();
        slots.retain(|&slot| !self.tabled_lately(slot, frame));
        let mut textures = self.lock_textures();
        for &slot in &slots {
            textures.changed(slot, frame, frame + 1);
        }
        slots.len()
    }

    /// Takes the ranges of title memory written behind the guards' back
    /// since the last call ([`page_written`]) and finds the slots whose
    /// placed texture holds bytes of them ([`Spans::slots_holding`]). A
    /// slot whose texture was uploaded before the write shows the bytes
    /// from before: with `VICTORY_PAGE_WRITES` (`crate::watch::page_writes`,
    /// bit 2) it is due again [`PAGE_WRITE_AFTER`] frames on, as memory
    /// mapped under it would make it ([`HostHeap::texture_slots_remapped`]);
    /// its host copy exists, so the upload needs no room on the card. A
    /// slot still waiting for its first upload is left as it is: that
    /// upload takes the bytes that are there by then. Slots tables read
    /// are left to their draws. Counted either way; returns how many slots
    /// it made due.
    fn texture_slots_page_written(&self, frame: u64) -> usize {
        let ranges = std::mem::take(&mut *PAGE_WRITTEN.lock().unwrap_or_else(|e| e.into_inner()));
        if ranges.is_empty() {
            return 0;
        }
        self.slots_written_under(&ranges, frame, crate::watch::page_writes() & 2 != 0)[2]
    }

    /// [`HostHeap::texture_slots_page_written`] for `ranges` (start, end):
    /// the slots that held bytes of them, those of them uploaded before,
    /// and those made due (the latter, if `due`).
    fn slots_written_under(&self, ranges: &[(u64, u64)], frame: u64, due: bool) -> [usize; 3] {
        use std::sync::atomic::Ordering::Relaxed;
        let mut slots: Vec<u32> = {
            let placed = self.placed.lock().unwrap_or_else(|e| e.into_inner());
            ranges.iter().flat_map(|&(start, end)| placed.slots_holding(start, end)).collect()
        };
        slots.sort_unstable();
        slots.dedup();
        slots.retain(|&slot| !self.tabled_lately(slot, frame));
        let held = slots.len();
        let mut textures = self.lock_textures();
        // Uploaded before: out of the queue, or in it after an upload (in
        // part, or whole and being looked at again).
        slots.retain(|slot| textures.slots.get(slot).is_none_or(|w| w.mapped > 0 || w.checked.2 != 0));
        PAGE_WRITES[2].fetch_add(held as u64, Relaxed);
        PAGE_WRITES[3].fetch_add(slots.len() as u64, Relaxed);
        if !due {
            return [held, slots.len(), 0];
        }
        for &slot in &slots {
            textures.changed(slot, frame, frame + PAGE_WRITE_AFTER);
        }
        [held, slots.len(), slots.len()]
    }

    /// Whether host slot `index` is made from the very record the title
    /// has at `handle` now. Its host texture then exists (a slot keeps what
    /// it views), so bringing that texture up to date takes no memory of
    /// the card.
    pub(crate) fn texture_slot_made_from(&self, index: u32, handle: u64) -> bool {
        if index >= self.count {
            return false;
        }
        // SAFETY: the handle is a descriptor slot in title memory.
        let [tag, i, generation] = unsafe { (handle as *const [u32; 3]).read_unaligned() };
        let key = u64::from(generation) << 32 | u64::from(i);
        if tag != VIEW_TAG {
            return false;
        }
        // And the slot holds a host resource: a slot is also noted as made
        // from a view the host could not make (`make` gave nothing, the
        // slot is null and keeps nothing). The host copy of such a
        // texture is held by no slot, may have been let go, and would be
        // made anew here, with the card full.
        if key == 0 || self.made.get(index) != Some(key) {
            return false;
        }
        let _made = self.made.lock(index);
        self.made.get(index) == Some(key) && self.kept_in(index).is_some()
    }

    /// Levels on demand (`crate::tiles`): makes again the host slots of the
    /// placed textures whose first level with memory changed since the
    /// last call ([`levels_changed`]), each from the view it was made
    /// from, so that it shows the texture from that level ([`make`]). Only
    /// slots that are made; a slot draws read through a table is made by
    /// its draw. Returns how many it made.
    /// shortcut: the starts are kept in one place for all heaps; the heap
    /// whose pass runs first takes them (a title has one view heap).
    /// Levels on demand (`crate::tiles`): the card has room, so the slots
    /// of up to [`Self::WAITING_A_PASS`] placed textures whose upload left
    /// a held level without tiles at least a second ago
    /// ([`levels_waiting`]) are due again from the next frame, as memory
    /// mapped under them would make them
    /// ([`HostHeap::texture_slots_remapped`]): the upload then gives the
    /// level its tiles. To be called only while the card has room: without
    /// it the upload would give nothing again. Slots tables read are left
    /// to their draws (`texture.rs` `upload` asks again for those). Returns
    /// how many slots it made due.
    /// shortcut: kept in one place for all heaps, as the starts below.
    pub(crate) fn texture_slots_waiting(&self, frame: u64) -> usize {
        if self.sampler {
            return 0;
        }
        let starts: Vec<u64> = {
            let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
            if waiting.is_empty() {
                return 0;
            }
            let starts: Vec<u64> = waiting
                .iter()
                .filter(|&(_, &since)| crate::host::long_ago(since, 1000, 2))
                .map(|(&start, _)| start)
                .take(Self::WAITING_A_PASS)
                .collect();
            for start in &starts {
                waiting.remove(start);
            }
            starts
        };
        if starts.is_empty() {
            return 0;
        }
        let mut slots: Vec<u32> = {
            let placed = self.placed.lock().unwrap_or_else(|e| e.into_inner());
            starts.iter().flat_map(|&start| placed.slots_at(start)).collect()
        };
        slots.sort_unstable();
        slots.dedup();
        slots.retain(|&slot| !self.tabled_lately(slot, frame));
        let mut textures = self.lock_textures();
        for &slot in &slots {
            textures.changed(slot, frame, frame + 1);
        }
        crate::tiles::STATS[10].fetch_add(slots.len() as u64, std::sync::atomic::Ordering::Relaxed);
        slots.len()
    }

    /// Textures a pass asks again for their levels
    /// ([`HostHeap::texture_slots_waiting`]): the first ones given tiles
    /// may take the room the others were asked for, and an upload that
    /// gives nothing is a whole texture staged and copied for nothing.
    const WAITING_A_PASS: usize = 128;

    pub(crate) fn texture_views_remade(&self) -> usize {
        if self.sampler {
            return 0;
        }
        {
            let mut after = RESHOWN_AFTER.lock().unwrap_or_else(|e| e.into_inner());
            if !after.is_empty() {
                let finished = crate::host::submissions().1;
                let mut now = RESHOWN.lock().unwrap_or_else(|e| e.into_inner());
                after.retain(|&(at, start)| {
                    if at <= finished {
                        now.push(start);
                    }
                    at > finished
                });
            }
        }
        let starts = std::mem::take(&mut *RESHOWN.lock().unwrap_or_else(|e| e.into_inner()));
        if starts.is_empty() {
            return 0;
        }
        let slots: Vec<u32> = {
            let placed = self.placed.lock().unwrap_or_else(|e| e.into_inner());
            starts.iter().flat_map(|&start| placed.slots_at(start)).collect()
        };
        let mut remade = 0;
        for slot in slots {
            let _made = self.made.lock(slot);
            let Some(key) = self.made.get(slot).filter(|&key| key != 0) else {
                continue;
            };
            let Some(view) = view_at(key as u32, (key >> 32) as u32) else {
                continue;
            };
            if let Some(kept) = make(&view, self.at(slot), self.sampler) {
                self.put(slot);
                self.keep(slot, kept);
                remade += 1;
            }
        }
        remade
    }

    /// The memory of the texture title slot `index` views is not mapped
    /// (any more): a host slot made from it becomes null again, so that
    /// the host copy can be let go (`crate::resource::let_go_idle`; a slot
    /// keeps what it views). True if the slot was made.
    ///
    /// Not at the first look: a title that moves a texture in its streaming
    /// memory unmaps it before it maps it again, and what was shown went
    /// black for the pictures in between (session play-1125-0127: faces,
    /// books, posters and sleeves for 0.3 to 2 s). Only when it is still
    /// away `AWAY_MS` after it was first found away
    /// (`VICTORY_TEXTURE_AWAY_MS`; 0: at once, as before).
    pub(crate) fn texture_slot_gone(&self, index: u32) -> bool {
        const AWAY_MS: u64 = 3000;
        static WAIT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        let wait = *WAIT.get_or_init(|| {
            std::env::var("VICTORY_TEXTURE_AWAY_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(AWAY_MS)
        });
        let _made = self.made.lock(index);
        let Some(key) = self.made.get(index).filter(|&key| key != 0) else {
            return false;
        };
        let now = crate::host::now_ms();
        {
            let mut away = self.away.lock().unwrap_or_else(|e| e.into_inner());
            match away.get(&index) {
                Some(&(was, since)) if was == key && now.saturating_sub(since) < wait => return false,
                Some(&(was, _)) if was == key => {
                    away.remove(&index);
                }
                _ if wait == 0 => {}
                _ => {
                    away.insert(index, (key, now));
                    return false;
                }
            }
        }
        self.unmake(index);
        STALE[4].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        true
    }

    /// Whether host slot `index` shows the placed texture the title's record
    /// at `handle` views, by an earlier view of it.
    pub(crate) fn texture_slot_shows_other(&self, index: u32, handle: u64) -> bool {
        let key = record_key(handle);
        let Some(shown) = self.made.get(index) else {
            return false;
        };
        if key == 0 || shown == 0 || shown == key {
            return false;
        }
        let view = |key: u64| view_at(key as u32, (key >> 32) as u32);
        matches!((view(shown), view(key)), (Some(a), Some(b)) if same_placed_texture(&a, &b))
    }

    /// Slot `index` is made from the record at `handle` (what it is now)
    /// when `list`, which holds the upload of what that view shows, has run:
    /// until then it shows what it showed. (Made at once, the frames on the
    /// card read the new view before its levels were filled.)
    pub(crate) fn texture_slot_flip(&self, list: &crate::host::HostList, index: u32, handle: u64) {
        self.flip(list, index, handle, None);
    }

    /// The same of a slot that shows nothing of the texture the record at
    /// `handle` views, or something else: until then it shows the neutral
    /// texture ([`show_after`]).
    pub(crate) fn texture_slot_show_after(&self, list: &crate::host::HostList, index: u32, handle: u64) {
        if self.show_later(index, handle) {
            self.flip(list, index, handle, Some(crate::frame::current()));
        }
    }

    /// What slot `index` shows until the texture the record at `handle` views
    /// is shown. False: it shows it, or there is none.
    fn show_later(&self, index: u32, handle: u64) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        let key = record_key(handle);
        let view = view_at(key as u32, (key >> 32) as u32);
        let (true, Some(view)) = (key != 0, view) else {
            return false;
        };
        let stale = {
            let _made = self.made.lock(index);
            let Some(shown) = self.made.get(index) else {
                return false;
            };
            if shown == key {
                return false;
            }
            // (As `mirror`.)
            let stale = self.note_buffer(index, Some(&view), true);
            let old = view_at(shown as u32, (shown >> 32) as u32);
            let other = old.as_ref().map(|old| kin(old, &view));
            let kept = old.as_ref().zip(other).is_some_and(|(old, kin)| kin_kept(kin, old, &view));
            if shown == 0 || !kept {
                #[cfg(feature = "diagnostics")]
                note_before(index, shown, "neutral");
                self.quick_is(index, 0);
                self.made.set(index, 0);
                let kept = neutral_for(&view, self.at(index));
                self.put(index);
                self.clear_twin(index);
                LATE[3].fetch_add(u64::from(kept.is_some()), Relaxed);
                self.keep(index, kept);
            } else if matches!(other, Some(Kin::Moved | Kin::Other)) {
                // It goes on showing another texture: until a flip, which
                // may never come ([`HOLDING`]).
                self.hold_kept(index, handle, key);
            }
            stale
        };
        self.unmake_stale(index, stale);
        true
    }

    /// [`HostHeap::texture_slot_show_after`] of a texture whose upload `job`
    /// makes: shown when that has run and the submissions begun by then have
    /// finished ([`queue_flip_ahead`]; lists sent before read the slot by index).
    pub(crate) fn texture_slot_show_ahead(&self, job: &crate::texture::ahead::Job, index: u32, handle: u64) {
        if !self.show_later(index, handle) {
            return;
        }
        let (heap, key) = (std::ptr::from_ref(self) as usize, record_key(handle));
        let late = Some(crate::frame::current());
        let asked = crate::host::now_ms();
        job.then(move || queue_flip_ahead(heap, index, handle, key, late, asked));
    }

    /// [`HostHeap::mirror`] of a slot whose table a draw read: a texture made
    /// a moment ago is shown after the draw's list ([`show_after`]; the draw
    /// reads the table's dynamic slots).
    pub(crate) fn mirror_after(&self, list: &crate::host::HostList, index: u32, handle: u64) {
        if show_after()
            && index < self.count
            && !self.texture_slot_made_from(index, handle)
            && let Some(view) = super::view(handle)
            && let Some(View::Shader(resource, _)) = placed_texture(&view).or(Some(view))
            && crate::resource::buffer_bytes(resource as crate::object::This).is_none()
            && crate::resource::host_resource(resource as crate::object::This).is_some_and(crate::pool::fresh)
            && !crate::texture::ahead::there(resource as crate::object::This)
        {
            return self.texture_slot_show_after(list, index, handle);
        }
        self.mirror(index, handle, true);
    }

    fn flip(&self, list: &crate::host::HostList, index: u32, handle: u64, late: Option<u64>) {
        let (heap, key) = (std::ptr::from_ref(self) as usize, record_key(handle));
        let asked = crate::host::now_ms();
        list.defer_host(move || {
            let after = crate::host::submissions().0;
            let flip = Flip { after, heap, index, handle, key, late, asked };
            FLIPS.lock().unwrap_or_else(|e| e.into_inner()).push(flip);
        });
    }

    /// Makes the slots whose new view's upload has run
    /// ([`HostHeap::texture_slot_flip`]); returns how many.
    pub(crate) fn texture_slots_flip(&self) -> usize {
        use std::sync::atomic::Ordering::Relaxed;
        self.sweep_kept();
        let finished = crate::host::submissions().1;
        let ready: Vec<Flip> = {
            let mut flips = FLIPS.lock().unwrap_or_else(|e| e.into_inner());
            if flips.is_empty() {
                return 0;
            }
            let own = std::ptr::from_ref(self) as usize;
            let (ready, wait): (Vec<Flip>, Vec<Flip>) =
                flips.drain(..).partition(|f| f.after <= finished && f.heap == own);
            *flips = wait;
            ready
        };
        {
            let mut pending = NEW_PENDING.lock().unwrap_or_else(|e| e.into_inner());
            if !pending.is_empty() {
                for f in &ready {
                    pending.remove(&(f.heap, f.index, f.key));
                }
            }
        }
        let mut flipped = 0;
        for f in ready {
            let _made = self.made.lock(f.index);
            let Some(shown) = self.made.get(f.index) else {
                continue;
            };
            if shown == f.key {
                continue;
            }
            // Written again since, or made null: that write is in the queue.
            // (A slot shown late is null until now.)
            let view = view_at(f.key as u32, (f.key >> 32) as u32);
            let there = shown != 0 || f.late.is_some();
            let (true, true, Some(view)) = (f.key != 0 && record_key(f.handle) == f.key, there, view) else {
                FLIPPED[1].fetch_add(1, Relaxed);
                LATE[4].fetch_add(u64::from(f.late.is_some()), Relaxed);
                holding_lost(f.heap, f.index, f.key, "its record was written again or went");
                continue;
            };
            // Its memory went meanwhile: the texture pass finds that.
            if f.late.is_some()
                && let View::Placed(_, resource, desc) = &view
            {
                let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                let len = crate::resource::placed_bytes(resource).unwrap_or(1);
                if crate::texture::mapped_bytes(address as *const u8, len as usize) == 0 {
                    LATE[4].fetch_add(1, Relaxed);
                    holding_lost(f.heap, f.index, f.key, "its memory was unmapped by the swap");
                    continue;
                }
            }
            let made = make(&view, self.at(f.index), self.sampler);
            if made.is_none() {
                SWEPT[3].fetch_add(1, Relaxed);
                holding_lost(f.heap, f.index, f.key, "the host could not make its view at the swap");
            }
            if let Some(kept) = made {
                #[cfg(feature = "diagnostics")]
                note_before(f.index, shown, if f.late.is_some() { "shown after its upload" } else { "flip" });
                self.put(f.index);
                #[cfg(feature = "diagnostics")]
                let was = shown;
                self.quick_is(f.index, 0);
                self.made.set(f.index, f.key);
                self.keep(f.index, kept);
                #[cfg(feature = "diagnostics")]
                if f.late.is_some() && was != 0 {
                    same_bytes(was, f.key);
                }
                crate::texlate::note(
                    if f.late.is_some() { crate::texlate::Kind::New } else { crate::texlate::Kind::Sharper },
                    f.asked,
                );
                if let Some(since) = f.late {
                    let frames = crate::frame::current().saturating_sub(since);
                    let n = LATE[0].fetch_add(1, Relaxed) + 1;
                    let all = LATE[1].fetch_add(frames, Relaxed) + frames;
                    let most = LATE[2].fetch_max(frames, Relaxed).max(frames);
                    if n == 1 || n.is_multiple_of(5000) {
                        tracing::info!(
                            "slots shown after their texture's upload (VICTORY_SHOW_AFTER=1), since the start: {n}, {:.2} frames after they were asked for, the longest {most}; the neutral texture meanwhile in {}; {} not shown any more by then",
                            all as f64 / n as f64,
                            LATE[3].load(Relaxed),
                            LATE[4].load(Relaxed)
                        );
                    }
                } else {
                    flipped += 1;
                }
            }
        }
        FLIPPED[0].fetch_add(flipped as u64, Relaxed);
        flipped
    }

    /// Slot `index` goes on showing another texture than the one the
    /// record at `handle` (key `key`) views, until that one is made
    /// ([`HOLDING`]). Kept from the first time it was so.
    fn hold_kept(&self, index: u32, handle: u64, key: u64) {
        let heap = std::ptr::from_ref(self) as usize;
        let since = crate::frame::current();
        let at = since + kept_sweep().0;
        with_holding(|kept| {
            if kept.by_slot.get(&(heap, index)).is_some_and(|h| h.key == key) {
                return;
            }
            kept.by_slot.insert((heap, index), Holding { handle, key, since, why: "no swap came", looks: 0 });
            kept.order.push_back((at, heap, index, key));
        });
    }

    /// The slots of this heap kept showing another texture ([`HOLDING`])
    /// whose time has come: one whose swap came, or that was written again,
    /// is let go; one still kept [`kept_sweep`] frames after it was so, with
    /// the title's record as it was, is a lost swap. It is made from its new
    /// view if that texture has its host copy (the neutral texture if the
    /// host cannot make the view); without one it is left as it is and
    /// looked at again as many frames later. Either way its texture is due
    /// again, so that the texture pass uploads what it holds. Once a frame,
    /// on the thread whose texture pass runs first in it (or an upload
    /// thread's [`flip_now`]); its time is on the statistics line.
    fn sweep_kept(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
        let frame = crate::frame::current();
        if LAST.swap(frame, Relaxed) == frame {
            return;
        }
        let began = crate::clock::Instant::now();
        let heap = std::ptr::from_ref(self) as usize;
        let (frames, remake) = kept_sweep();
        // (Taken out under the map's lock, looked at under each slot's.)
        let mut lost = Vec::new();
        let looked = with_holding(|kept| {
            let mut looked = 0u64;
            let mut others = Vec::new();
            while let Some(&(at, h, index, key)) = kept.order.front() {
                if at > frame {
                    break;
                }
                kept.order.pop_front();
                looked += 1;
                if h != heap {
                    others.push((at, h, index, key));
                    continue;
                }
                // Replaced by a later one, which has its own place in order.
                let Some(holding) = kept.by_slot.get(&(h, index)).filter(|k| k.key == key) else {
                    continue;
                };
                let holding = (holding.handle, holding.since, holding.why, holding.looks);
                kept.by_slot.remove(&(h, index));
                // Swapped, showing nothing of another texture any more, or
                // written again (that write is in the queue).
                let shown = self.made.get(index);
                if shown == Some(key) || shown == Some(0) || record_key(holding.0) != key {
                    if holding.3 > 0 && shown == Some(key) {
                        SWEPT[6].fetch_add(1, Relaxed);
                    }
                    continue;
                }
                lost.push((index, key, holding));
            }
            // (Another heap's, put back: a title has one view heap.)
            for other in others.into_iter().rev() {
                kept.order.push_front(other);
            }
            looked
        });
        let (mut due, mut again) = (Vec::new(), Vec::new());
        for (index, key, (handle, since, why, looks)) in lost {
            let _made = self.made.lock(index);
            let Some(shown) = self.made.get(index) else {
                continue;
            };
            if shown == key || shown == 0 || record_key(handle) != key {
                continue;
            }
            let view = view_at(key as u32, (key >> 32) as u32);
            // Made from its new view only if that texture has its host copy:
            // none is made here (the card may have no room for it, which is
            // when the pass leaves such slots for later).
            let has_copy = |view: &View| match view {
                View::Placed(false, resource, desc) if resource[0] != 1 => {
                    let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                    crate::resource::texture_at_made(address, resource).and_then(crate::resource::made_copy).is_some()
                }
                View::Shader(r, _) => crate::resource::made_copy(*r as crate::object::This).is_some(),
                _ => false,
            };
            let copy = view.as_ref().is_some_and(has_copy);
            if looks > 0 {
                SWEPT[5].fetch_add(1, Relaxed);
            } else {
                let n = SWEPT[0].fetch_add(1, Relaxed) + 1;
                if n <= 16 || n.is_power_of_two() {
                    let shape = |key: u64| match view_at(key as u32, (key >> 32) as u32) {
                        Some(View::Placed(false, resource, desc)) => format!(
                            "{}x{} f{} levels {} at {:#x}",
                            resource[4],
                            resource[6],
                            resource[8],
                            resource[7] >> 16,
                            u64::from(desc[10]) | u64::from(desc[11]) << 32
                        ),
                        Some(other) => format!("{other:?}").chars().take(80).collect(),
                        None => "nothing".into(),
                    };
                    tracing::warn!(
                        lost = n,
                        slot = index,
                        frames = frame.saturating_sub(since),
                        why,
                        shown = %shape(shown),
                        new = %shape(key),
                        new_has_host_copy = copy,
                        remade = remake && copy,
                        "a slot still showed the texture it showed before its new one: its swap was lost (VICTORY_KEPT_SWEEP)"
                    );
                }
            }
            if !remake {
                continue;
            }
            if !copy {
                // Left as it is, due again, and looked at again later.
                if looks == 0 {
                    SWEPT[2].fetch_add(1, Relaxed);
                }
                again.push((index, handle, key, since, why, looks + 1));
                due.push(index);
                continue;
            }
            let made = view.as_ref().and_then(|view| make(view, self.at(index), self.sampler));
            if let Some(kept) = made {
                #[cfg(feature = "diagnostics")]
                note_before(index, shown, "swept");
                self.put(index);
                self.quick_is(index, 0);
                self.made.set(index, key);
                self.keep(index, kept);
                SWEPT[1].fetch_add(1, Relaxed);
            } else {
                #[cfg(feature = "diagnostics")]
                note_before(index, shown, "swept, neutral");
                self.quick_is(index, 0);
                self.made.set(index, 0);
                let kept = match &view {
                    Some(view) => neutral_for(view, self.at(index)),
                    None => {
                        null_view(self.at(index));
                        None
                    }
                };
                self.put(index);
                self.clear_twin(index);
                self.keep(index, kept);
                SWEPT[4].fetch_add(1, Relaxed);
            }
            due.push(index);
        }
        if !again.is_empty() {
            with_holding(|kept| {
                for (index, handle, key, since, why, looks) in again {
                    if kept.by_slot.contains_key(&(heap, index)) {
                        continue;
                    }
                    kept.by_slot.insert((heap, index), Holding { handle, key, since, why, looks });
                    kept.order.push_back((frame + frames, heap, index, key));
                }
            });
        }
        for index in due {
            self.queue_texture(index, true, false, frame);
        }
        let took = began.elapsed().as_nanos() as u64;
        SWEEP_TIME[0].fetch_add(1, Relaxed);
        SWEEP_TIME[1].fetch_add(took, Relaxed);
        SWEEP_TIME[2].fetch_max(took, Relaxed);
        SWEEP_TIME[3].fetch_add(looked, Relaxed);
    }

    /// The memory of the texture title slot `index` views is there (again):
    /// see [`HostHeap::texture_slot_gone`].
    pub(crate) fn texture_slot_here(&self, index: u32) {
        let mut away = self.away.lock().unwrap_or_else(|e| e.into_inner());
        if !away.is_empty() {
            away.remove(&index);
        }
    }

    /// Makes host slot `index` null again, as it is before its view is
    /// made: a null view of the kind it held. Under its lock ([`Made`]).
    fn unmake(&self, index: u32) {
        self.quick_is(index, 0);
        let Some(key) = self.made.get(index) else {
            return;
        };
        self.made.set(index, 0);
        if key == 0 {
            return;
        }
        match view_at(key as u32, (key >> 32) as u32) {
            Some(view) => null_for(&view, self.at(index)),
            None => null_view(self.at(index)),
        }
        self.put(index);
        self.clear_twin(index);
        self.keep(index, None);
    }

    /// The slots [`HostHeap::note_buffer`] found stale for slot `index`, with
    /// what they were made from then, become null. None of their locks is
    /// held here; one made from another record meanwhile is left as it is.
    fn unmake_stale(&self, index: u32, stale: Vec<(u32, u64)>) {
        for (slot, key) in stale {
            if slot == index || key == 0 {
                continue;
            }
            let _made = self.made.lock(slot);
            if self.made.get(slot) == Some(key) {
                self.unmake(slot);
            }
        }
    }

    /// Title slot `index` is a table's ([`HostHeap::tabled`]). `read`: a
    /// draw read it through the table and brought what it views up to
    /// date, so the slot leaves the queue of textures picked by index; the
    /// caller makes the host slot in place ([`HostHeap::mirror`]), as the
    /// pass would have, for a shader that picks it by index all the same.
    pub(crate) fn texture_slot_tabled(&self, index: u32, read: bool) {
        self.tabled_in(index, read, crate::frame::current());
    }

    /// [`HostHeap::texture_slot_tabled`] in frame `frame`.
    fn tabled_in(&self, index: u32, read: bool, frame: u64) {
        use std::sync::atomic::Ordering::Relaxed;
        let Some(stamp) = self.tabled.get(index as usize) else {
            return;
        };
        let now = (frame as u32).wrapping_add(1) & !TABLED_READ;
        let old = stamp.load(Relaxed);
        if !read {
            if old & !TABLED_READ != now {
                stamp.store(now, Relaxed);
            }
            return;
        }
        // Once per slot and frame: tables are read by every draw.
        if old != now | TABLED_READ {
            stamp.store(now | TABLED_READ, Relaxed);
            if tabled_out() && self.queued.may(index) {
                match self.textures.try_lock() {
                    Ok(mut textures) => {
                        self.drain_tex_inbox(&mut textures);
                        if textures.take_out(index) {
                            TABLED_WRITES[1].fetch_add(1, Relaxed);
                        }
                    }
                    Err(std::sync::TryLockError::WouldBlock) => {
                        self.push_tex_inbox(TexInboxOp::TakeOut(index));
                    }
                    Err(std::sync::TryLockError::Poisoned(p)) => {
                        let mut textures = p.into_inner();
                        self.drain_tex_inbox(&mut textures);
                        if textures.take_out(index) {
                            TABLED_WRITES[1].fetch_add(1, Relaxed);
                        }
                    }
                }
            }
        }
    }

    /// Whether title slot `index` was a table's within the last
    /// [`TABLED_FRAMES`] frames before `frame` (never, if such slots are
    /// to be queued as any other).
    fn tabled_lately(&self, index: u32, frame: u64) -> bool {
        let stamp = self.tabled_stamp(index) & !TABLED_READ;
        let now = (frame as u32).wrapping_add(1) & !TABLED_READ;
        tabled_out() && stamp != 0 && u64::from(now.wrapping_sub(stamp)) <= TABLED_FRAMES
    }

    /// What `tabled` holds for title slot `index`; 0: never a table's.
    fn tabled_stamp(&self, index: u32) -> u32 {
        self.tabled
            .get(index as usize)
            .map_or(0, |s| s.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// The queue's part of a write of title slot `index` in `frame`:
    /// `texture`, whether it now holds a view of a texture the title may
    /// fill; `seen` as for [`HostHeap::note_buffer`].
    fn queue_texture(&self, index: u32, texture: bool, seen: bool, frame: u64) {
        let stamp = if tabled_out() { self.tabled_stamp(index) } else { 0 };
        let now = (frame as u32).wrapping_add(1) & !TABLED_READ;
        // A table's slot lately: the draw that reads it uploads its
        // texture, so its write waits for that draw.
        let lately = stamp != 0 && u64::from(now.wrapping_sub(stamp & !TABLED_READ)) <= TABLED_FRAMES;
        // Made now by a draw of this frame that read it through a table:
        // up to date.
        let read_now = seen && stamp == now | TABLED_READ;
        // (A slot is written by one thread at a time.)
        if !(texture && !read_now) && !self.queued.may(index) {
            return;
        }
        let op = if texture && !read_now {
            let due = if lately && !seen {
                TABLED_WRITES[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                frame + TABLED_GRACE
            } else {
                0
            };
            TexInboxOp::Written(index, frame, due, seen)
        } else {
            TexInboxOp::Remove(index)
        };
        match self.textures.try_lock() {
            Ok(mut textures) => {
                self.drain_tex_inbox(&mut textures);
                match op {
                    TexInboxOp::Written(index, frame, due, seen) => textures.written(index, frame, due, seen),
                    TexInboxOp::Remove(index) => textures.remove(index),
                    TexInboxOp::TakeOut(_) => unreachable!(),
                }
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                self.push_tex_inbox(op);
            }
            Err(std::sync::TryLockError::Poisoned(p)) => {
                let mut textures = p.into_inner();
                self.drain_tex_inbox(&mut textures);
                match op {
                    TexInboxOp::Written(index, frame, due, seen) => textures.written(index, frame, due, seen),
                    TexInboxOp::Remove(index) => textures.remove(index),
                    TexInboxOp::TakeOut(_) => unreachable!(),
                }
            }
        }
    }

    /// Title slot `index` lies in a table a draw reads or had made afresh:
    /// what it holds is the draw's to make ([`HostHeap::copied_tabled`]).
    pub(crate) fn slot_tabled(&self, index: u32) {
        self.tabled_in(index, false, crate::frame::current());
    }

    /// Marks contiguous title slots `first..first + n` as tabled in the current
    /// frame with a single frame load and slice pass.
    pub(crate) fn slot_tabled_range(&self, first: u32, n: u32) {
        use std::sync::atomic::Ordering::Relaxed;
        let start = first as usize;
        let end = start.saturating_add(n as usize).min(self.tabled.len());
        if start >= end {
            return;
        }
        let now = (crate::frame::current() as u32).wrapping_add(1) & !TABLED_READ;
        for stamp in &self.tabled[start..end] {
            let old = stamp.load(Relaxed);
            if old & !TABLED_READ != now {
                stamp.store(now, Relaxed);
            }
        }
    }

    /// The title slots that hold buffer views.
    pub(crate) fn buffer_slots(&self) -> Vec<u32> {
        self.buffers.all(u64::MAX)
    }

    /// Of [`HostHeap::buffer_slots`], those of one of `PARTS` parts: every
    /// slot is in the same part each time.
    pub(crate) fn buffer_slots_of<const PARTS: u32>(&self, part: u32) -> Vec<u32> {
        self.buffers.part::<PARTS>(part)
    }

    /// The title slots whose buffer view was written, or went, since the
    /// last call.
    pub(crate) fn buffer_changes(&self) -> Vec<u32> {
        self.changed.take()
    }

    /// Records what title slot `index` now holds for shaders that pick
    /// buffers from the heap: its element stride in the table, and whether
    /// it is a buffer view at all.
    /// `seen`: the slot was not written now, a draw or a pass made its
    /// host slot from what it held.
    /// Returns the title slots whose placed texture view the write made
    /// stale ([`Spans`]), each with the record its host slot is made from:
    /// out of the queue of textures already, their host slots are the
    /// caller's to make null when it has let go of its own slot's lock
    /// ([`HostHeap::unmake_stale`]).
    fn note_buffer(&self, index: u32, view: Option<&View>, seen: bool) -> Vec<(u32, u64)> {
        self.note_buffer_inner(index, view, seen, true)
    }

    /// [`HostHeap::note_buffer`]; `record_change` false: the slot is not put
    /// back in [`HostHeap::buffer_changes`] (the heap pass, which mirrored it
    /// itself). Nor is a slot a draw read through a table lately and
    /// `seen` now: that draw makes it. (maren-halv/VIctory-Fast `7da8eb5`.)
    fn note_buffer_inner(&self, index: u32, view: Option<&View>, seen: bool, record_change: bool) -> Vec<(u32, u64)> {
        if self.sampler {
            return Vec::new();
        }
        // Fast path for `View::Constant`: never a texture, never a placed view,
        // never a bindless buffer stride/address. Skip texture queue checks when
        // not queued and skip PCIe WC writes to `self.strides` unless this slot
        // previously held a non-zero stride/kind/address (`self.strides_nonzero`).
        if matches!(view, Some(View::Constant(..))) {
            if self.queued.may(index) {
                self.queue_texture(index, false, seen, crate::frame::current());
            }
            let in_spans = {
                let bit = 1u64 << (index % 64);
                self.spanned
                    .0
                    .get(index as usize / 64)
                    .is_none_or(|w| w.load(std::sync::atomic::Ordering::Acquire) & bit != 0)
            };
            if in_spans || !spans_quick() {
                SPANS_QUICK[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let mut placed = self.placed.lock().unwrap_or_else(|e| e.into_inner());
                placed.forget(index);
                self.spanned.remove(index);
            } else {
                SPANS_QUICK[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            if let Some((_, _, data)) = &self.strides
                && index < victory_shader::emit::SLOT_STRIDES_COUNT
                && self.strides_nonzero.remove(index)
            {
                // SAFETY: slot previously held a non-zero stride/kind/address; zero it.
                unsafe { (*data as *mut u32).add(index as usize).write_volatile(0) };
                write_view_address_raw(*data, index, 0);
            }
            if self.buffers.remove(index)
                && record_change
                && !(seen && self.copied_tabled(index, crate::frame::current()))
            {
                self.changed.put(index);
            }
            return Vec::new();
        }
        // Measured for the texture side of the same gap (textures a shader
        // picks by a computed index are neither made, if placed, nor
        // uploaded): slots written with a placed texture view, and with a
        // view of a texture object.
        let texture = match view {
            Some(View::Placed(false, resource, _)) if resource[0] != 1 => {
                PLACED_TEXTURE_SLOTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                true
            }
            Some(View::Shader(r, _)) if crate::resource::buffer_bytes(*r as crate::object::This).is_none() => {
                OBJECT_TEXTURE_SLOTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                true
            }
            _ => false,
        };
        self.queue_texture(index, texture, seen, crate::frame::current());
        // The memory a placed texture view describes. Not for a slot
        // tables read (thousands of writes a frame, each read by its
        // draw): no pass looks at it, and the same texture's view in a
        // slot shaders pick by index says what it says.
        let placed_view = match view {
            Some(View::Placed(false, resource, desc))
                if resource[0] != 1 && !self.tabled_lately(index, crate::frame::current()) =>
            {
                // (And the level the view starts at: word 4 of a texture
                // view's description, after format, dimension, mapping
                // and a pad.)
                let at = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                let held = crate::resource::placed_bytes_from(resource, crate::resource::first_mip(desc));
                Some((resource, at, desc[4], held.map_or(u64::MAX, |held| at.saturating_add(held))))
            }
            _ => None,
        };
        // (Under the slot's lock, as every write of it: whether it is in
        // `spanned` changes only here.)
        let in_spans = |index: u32| {
            let bit = 1u64 << (index % 64);
            self.spanned.0.get(index as usize / 64).is_none_or(|w| w.load(std::sync::atomic::Ordering::Acquire) & bit != 0)
        };
        let stale = if placed_view.is_none() && !in_spans(index) && spans_quick() {
            SPANS_QUICK[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Vec::new()
        } else {
            use std::sync::atomic::Ordering::Relaxed;
            SPANS_QUICK[1].fetch_add(1, Relaxed);
            let mut placed = self.placed.lock().unwrap_or_else(|e| e.into_inner());
            let span = placed_view.and_then(|(resource, start, first, held)| {
                Some((start, start.saturating_add(placed.bytes(resource)?), first, held))
            });
            match span {
                Some((start, end, first, held)) => {
                    SPANNED[0].fetch_min(start, Relaxed);
                    SPANNED[1].fetch_max(end, Relaxed);
                    placed.rule = stale_rule();
                    self.spanned.put(index);
                    let stale = placed.note(index, start, end, !seen);
                    placed.shows(index, first, held);
                    // (Under the lock of `placed`: a later write of one of
                    // them comes by here before it makes the slot.)
                    stale.into_iter().map(|slot| (slot, self.made.get(slot).unwrap_or(0))).collect()
                }
                None => {
                    placed.forget(index);
                    self.spanned.remove(index);
                    Vec::new()
                }
            }
        };
        if !stale.is_empty() {
            STALE[0].fetch_add(stale.len() as u64, std::sync::atomic::Ordering::Relaxed);
            match self.textures.try_lock() {
                Ok(mut textures) => {
                    self.drain_tex_inbox(&mut textures);
                    for &(slot, _) in &stale {
                        textures.remove(slot);
                    }
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    let mut inbox = self.tex_inbox.lock().unwrap_or_else(|e| e.into_inner());
                    for &(slot, _) in &stale {
                        inbox.push(TexInboxOp::Remove(slot));
                    }
                    self.tex_inbox_pending.store(true, std::sync::atomic::Ordering::Release);
                }
                Err(std::sync::TryLockError::Poisoned(p)) => {
                    let mut textures = p.into_inner();
                    self.drain_tex_inbox(&mut textures);
                    for &(slot, _) in &stale {
                        textures.remove(slot);
                    }
                }
            }
        }
        // Skip redundant `resource::buffer_bytes` global-lock lookups for views
        // already known to be textures (except RTAS descriptors, dim == 22) or
        // constant buffers (which have no stride, view_kind, or buffer_range).
        let is_const = matches!(view, Some(View::Constant(..)));
        let is_rtas = matches!(
            view,
            Some(View::Shader(_, Some(desc))) if desc[1] == D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE.0 as u32
        );
        let (stride, kind, address) = if is_const {
            (None, 0u32, 0u64)
        } else if texture && !is_rtas {
            (None, view.map_or(0, view_kind), 0u64)
        } else {
            (
                view.and_then(view_stride),
                view.map_or(0, view_kind),
                view.and_then(view_address).unwrap_or(0),
            )
        };
        if let Some((_, _, data)) = &self.strides
            && index < victory_shader::emit::SLOT_STRIDES_COUNT
        {
            let word = stride.unwrap_or(0) | kind;
            if word != 0 || address != 0 {
                self.strides_nonzero.put(index);
                // SAFETY: inside the mapping; shaders read it while we write (a
                // dword, either value is one the slot had).
                unsafe { (*data as *mut u32).add(index as usize).write_volatile(word) };
                write_view_address_raw(*data, index, address);
            } else if self.strides_nonzero.remove(index) {
                // SAFETY: slot previously held a non-zero stride/address; zero it.
                unsafe { (*data as *mut u32).add(index as usize).write_volatile(0) };
                write_view_address_raw(*data, index, 0);
            }
        }
        let was = if stride.is_some() {
            self.buffers.put(index);
            true
        } else {
            self.buffers.remove(index)
        };
        if was && record_change && !(seen && self.copied_tabled(index, crate::frame::current())) {
            self.changed.put(index);
        }
        stale
    }

    /// Gives back the runs `(first, n)` of dynamic slots under one hold of
    /// the lock, as [`HostHeap::release`] gives back each (leotux 26c0cbf).
    pub(crate) fn release_many(&self, runs: &[(u32, u32)]) {
        if runs.is_empty() {
            return;
        }
        let mut guard = self.next.lock().unwrap_or_else(|e| e.into_inner());
        let (mut given, mut any) = (0u32, false);
        for &(first, n) in runs {
            let Some(at) = first.checked_sub(self.count) else {
                continue;
            };
            let end = at.saturating_add(n).min(self.dynamic) as usize;
            if (at as usize) <= end {
                given += guard.clear_range(at as usize, end);
                any = true;
            }
        }
        if any {
            self.free.fetch_add(given, std::sync::atomic::Ordering::Relaxed);
            self.too_long.store(u32::MAX, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Overwrites released dynamic descriptor slots (and any active raw twins)
    /// with null descriptors in one batched `CopyDescriptors` call, while the
    /// slots are still reserved in `DynamicSlots` and before their kept
    /// resources are retired. Prevents out-of-bounds or stale dynamic-indexed
    /// reads from faulting on freed/swept GPUVM allocations.
    pub(crate) fn null_dynamic_many(&self, entries: &[(u32, u32)]) {
        if self.sampler || entries.is_empty() {
            return;
        }
        let Some(host) = host() else { return };
        let Some((null_tex, null_buf, run_cap)) = null_runs() else { return };
        struct NullScratch {
            runs: Vec<(u32, u32)>,
            to_starts: Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
            to_sizes: Vec<u32>,
            from_starts: Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
            from_sizes: Vec<u32>,
        }
        thread_local! {
            static SCRATCH: std::cell::RefCell<NullScratch> = const {
                std::cell::RefCell::new(NullScratch {
                    runs: Vec::new(),
                    to_starts: Vec::new(),
                    to_sizes: Vec::new(),
                    from_starts: Vec::new(),
                    from_sizes: Vec::new(),
                })
            };
        }
        SCRATCH.with(|cell| {
            let mut s = cell.borrow_mut();
            s.runs.clear();
            s.to_starts.clear();
            s.to_sizes.clear();
            s.from_starts.clear();
            s.from_sizes.clear();
            let limit = self.count + self.dynamic;
            for &(first, n) in entries {
                if first < self.count || first >= limit || n == 0 {
                    continue;
                }
                let end = first + n.min(limit - first);
                s.runs.push((first, end));
            }
            if s.runs.is_empty() {
                return;
            }
            // Sort and coalesce contiguous/overlapping dynamic ranges so
            // `CopyDescriptors` and bitmap clears operate on large runs instead
            // of thousands of individual 8-16 slot tables.
            s.runs.sort_unstable();
            let mut merged = 0usize;
            for i in 1..s.runs.len() {
                let (a, b) = s.runs[i];
                if a <= s.runs[merged].1 {
                    s.runs[merged].1 = s.runs[merged].1.max(b);
                } else {
                    merged += 1;
                    s.runs[merged] = (a, b);
                }
            }
            s.runs.truncate(merged + 1);
            let clear_kept = self.dynamic_kept_count.load(std::sync::atomic::Ordering::Relaxed) != 0;
            let NullScratch { runs, to_starts, to_sizes, from_starts, from_sizes } = &mut *s;
            let mut twin_run: Option<(u32, u32)> = None;
            let flush_twin_run = |twin_run: &mut Option<(u32, u32)>,
                                  to_starts: &mut Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
                                  to_sizes: &mut Vec<u32>,
                                  from_starts: &mut Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
                                  from_sizes: &mut Vec<u32>| {
                if let Some((mut pos, mut left)) = twin_run.take() {
                    while left > 0 {
                        let chunk = left.min(run_cap);
                        to_starts.push(self.cpu(self.raw + pos));
                        to_sizes.push(chunk);
                        from_starts.push(null_buf);
                        from_sizes.push(chunk);
                        pos += chunk;
                        left -= chunk;
                    }
                }
            };
            for &(first, end) in runs.iter() {
                let mut pos = first;
                let mut left = end - first;
                while left > 0 {
                    let chunk = left.min(run_cap);
                    to_starts.push(self.cpu(pos));
                    to_sizes.push(chunk);
                    from_starts.push(null_tex);
                    from_sizes.push(chunk);
                    pos += chunk;
                    left -= chunk;
                }
                if clear_kept {
                    for idx in first..end {
                        if self.kept_raw.get(idx as usize).is_some_and(|raw| raw.load(std::sync::atomic::Ordering::Relaxed) != 0) {
                            self.clear_dynamic_kept_slot(idx);
                        }
                    }
                }
                if !self.twins.is_empty() && self.raw > 0 {
                    let mut w = (first as usize) >> 6;
                    let last_w = ((end - 1) as usize) >> 6;
                    while w <= last_w && w < self.twins.len() {
                        let lo = if w == ((first as usize) >> 6) { (first as usize) & 63 } else { 0 };
                        let hi = if w == last_w { (((end - 1) as usize) & 63) + 1 } else { 64 };
                        let width = hi - lo;
                        let mask = if width == 64 { u64::MAX } else { ((1u64 << width) - 1) << lo };
                        if (self.twins[w].load(std::sync::atomic::Ordering::Relaxed) & mask) == 0 {
                            w += 1;
                            continue;
                        }
                        let mut bits = self.twins[w].fetch_and(!mask, std::sync::atomic::Ordering::AcqRel) & mask;
                        while bits != 0 {
                            let b0 = bits.trailing_zeros();
                            let shifted = bits >> b0;
                            let run = shifted.trailing_ones();
                            let run_mask = if run == 64 { u64::MAX } else { ((1u64 << run) - 1) << b0 };
                            bits &= !run_mask;
                            let idx = (w as u32) * 64 + b0;
                            match twin_run {
                                Some((start, len)) if start + len == idx => {
                                    twin_run = Some((start, len + run));
                                }
                                _ => {
                                    flush_twin_run(&mut twin_run, to_starts, to_sizes, from_starts, from_sizes);
                                    twin_run = Some((idx, run));
                                }
                            }
                        }
                        w += 1;
                    }
                }
                if let Some((_, _, data)) = &self.strides {
                    let s_end = end.min(victory_shader::emit::SLOT_STRIDES_COUNT);
                    if first < s_end {
                        let mut w = (first as usize) >> 6;
                        let last_w = ((s_end - 1) as usize) >> 6;
                        while w <= last_w && w < self.strides_nonzero.0.len() {
                            let lo = if w == ((first as usize) >> 6) { (first as usize) & 63 } else { 0 };
                            let hi = if w == last_w { (((s_end - 1) as usize) & 63) + 1 } else { 64 };
                            let width = hi - lo;
                            let mask = if width == 64 { u64::MAX } else { ((1u64 << width) - 1) << lo };
                            if (self.strides_nonzero.0[w].load(std::sync::atomic::Ordering::Relaxed) & mask) != 0 {
                                let mut bits =
                                    self.strides_nonzero.0[w].fetch_and(!mask, std::sync::atomic::Ordering::AcqRel) & mask;
                                let base = (*data) as *mut u32;
                                while bits != 0 {
                                    let b = bits.trailing_zeros();
                                    bits &= bits - 1;
                                    let idx = (w as u32) * 64 + b;
                                    // SAFETY: inside the mapping; dynamic slot is still reserved until release_dynamic_many.
                                    unsafe { base.add(idx as usize).write_volatile(0) };
                                }
                            }
                            w += 1;
                        }
                    }
                }
            }
            flush_twin_run(&mut twin_run, to_starts, to_sizes, from_starts, from_sizes);
            if !to_starts.is_empty() {
                // SAFETY: reserved dynamic slots in our shader-visible view heap
                // and pre-initialized static null descriptors; equal counts.
                unsafe {
                    host.device.CopyDescriptors(
                        to_starts.len() as u32,
                        to_starts.as_ptr(),
                        Some(to_sizes.as_ptr()),
                        from_starts.len() as u32,
                        from_starts.as_ptr(),
                        Some(from_sizes.as_ptr()),
                        D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    );
                }
            }
        });
    }

    /// Gives back `n` dynamic slots from `first` (an index [`dynamic`]
    /// returned). The lists give theirs back in runs ([`HostHeap::release_many`]);
    /// this is the single run's, for the tests.
    ///
    /// [`dynamic`]: HostHeap::dynamic
    #[cfg(test)]
    pub(crate) fn release(&self, first: u32, n: u32) {
        let Some(at) = first.checked_sub(self.count) else {
            return;
        };
        let mut guard = self.next.lock().unwrap_or_else(|e| e.into_inner());
        let end = at.saturating_add(n).min(self.dynamic) as usize;
        if (at as usize) <= end {
            let given = guard.clear_range(at as usize, end);
            self.free.fetch_add(given, std::sync::atomic::Ordering::Relaxed);
            self.too_long.store(u32::MAX, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Makes slot `index` (a dynamic one) from `view`; a null view if the
    /// host cannot.
    pub(crate) fn make_at(&self, index: u32, view: &View) {
        let kept = make_twinned(view, self.at(index), self.twin(index), self.sampler);
        if kept.is_none() {
            null_for(view, self.at(index));
        }
        self.put(index);
        self.twin_made(index, kept.is_some() && twinned(view));
        self.keep(index, kept.flatten());
    }

    /// Makes slot `index` (a dynamic one) the view the record `words` names,
    /// from this thread's descriptor of it if the recording `recording` has
    /// made one, else as [`HostHeap::make_at`] does, and keeps that
    /// ([`ListViews`]). What is known of the record in this recording;
    /// `None` (the slot is not made): not a view kept so.
    pub(crate) fn make_listed(&self, recording: u64, words: [u32; 3], index: u32) -> MakeListed {
        #[cfg(feature = "diagnostics")]
        let began = crate::copystat::listed_begin();
        let made = self.make_listed_inner(recording, words, index);
        #[cfg(feature = "diagnostics")]
        crate::copystat::listed_end(began);
        made
    }

    fn make_listed_inner(&self, recording: u64, words: [u32; 3], index: u32) -> MakeListed {
        if self.sampler || words[0] != super::VIEW_TAG {
            return MakeListed::Empty;
        }
        LIST_VIEWS.with(|views| {
            let mut views = views.borrow_mut();
            if views.is_none() {
                let Some(lv) = ListViews::new() else {
                    return match super::view_at(words[1], words[2]) {
                        Some(v) => MakeListed::NotCached(v),
                        None => MakeListed::Empty,
                    };
                };
                *views = Some(lv);
            }
            let Some(views) = views.as_mut() else {
                return MakeListed::Empty;
            };
            if views.recording != recording {
                views.recording = recording;
                let frame = crate::frame::current();
                let buf_gen = crate::shadow::buffers_changed();
                let tex_gen = crate::resource::texture_changes();
                let keep = list_views_keep()
                    && frame.saturating_sub(views.cleared_frame) < 40
                    && views.buf_gen == buf_gen
                    && views.tex_gen == tex_gen
                    && (2 * views.entries.len() as u32) < ListViews::SLOTS.saturating_sub(512);
                #[cfg(feature = "diagnostics")]
                {
                    use crate::copystat::listed as l;
                    let why = if keep {
                        l::KEPT
                    } else if !list_views_keep() {
                        l::KEEP_OFF
                    } else if frame.saturating_sub(views.cleared_frame) >= 40 {
                        l::AGE
                    } else if views.buf_gen != buf_gen {
                        l::BUFFERS
                    } else if views.tex_gen != tex_gen {
                        l::TEXTURES
                    } else {
                        l::FULL
                    };
                    crate::copystat::listed_switch(why, views.entries.len());
                }
                if !keep {
                    #[cfg(feature = "diagnostics")]
                    views_diag::cleared(
                        &views.entries,
                        list_views_keep() && frame.saturating_sub(views.cleared_frame) < 40 && views.buf_gen != buf_gen,
                    );
                    views.index.clear();
                    #[cfg(feature = "diagnostics")]
                    let (dropping, started) = (views.entries.len() as u64, crate::copystat::atoms_on().then(crate::copystat::tsc));
                    views.entries.clear();
                    #[cfg(feature = "diagnostics")]
                    if let Some(started) = started {
                        crate::copystat::atom(crate::copystat::atoms::RELEASE, dropping, crate::copystat::tsc().wrapping_sub(started));
                    }
                    views.fast.fill((0, u32::MAX));
                    views.cleared_frame = frame;
                    views.buf_gen = buf_gen;
                    views.tex_gen = tex_gen;
                }
            }
            let twins = self.has_twins(index);
            let key = list_view_key(words);
            let fslot = ListViews::fast_slot(key);
            let cached_idx = {
                let (fk, fi) = views.fast[fslot];
                if fi != u32::MAX && fk == key {
                    Some(fi)
                } else {
                    views.index.get(&key).copied().inspect(|&fi| {
                        views.fast[fslot] = (key, fi);
                    })
                }
            };
            let entry_idx = if let Some(entry_idx) = cached_idx {
                let entry = &mut views.entries[entry_idx as usize];
                if entry.recording != recording {
                    if !super::record_alive(words) {
                        #[cfg(feature = "diagnostics")]
                        crate::copystat::listed_way(crate::copystat::listed::HIT_GONE);
                        return MakeListed::Empty;
                    }
                    #[cfg(feature = "diagnostics")]
                    crate::copystat::listed_way(crate::copystat::listed::HIT_CHECKED);
                    entry.recording = recording;
                    entry.listed.ready = (0, 0, false);
                    entry.listed.tabled = None;
                } else {
                    #[cfg(feature = "diagnostics")]
                    crate::copystat::listed_way(crate::copystat::listed::HIT_SAME);
                }
                entry_idx as usize
            } else {
                #[cfg(feature = "diagnostics")]
                let view_clock = crate::copystat::lap_clock();
                let Some(view) = super::view_at(words[1], words[2]) else {
                    #[cfg(feature = "diagnostics")]
                    crate::copystat::listed_way(crate::copystat::listed::NO_VIEW);
                    return MakeListed::Empty;
                };
                #[cfg(feature = "diagnostics")]
                let view_ns = view_clock.map_or(0, |at| at.elapsed().as_nanos() as u64);
                #[cfg(feature = "diagnostics")]
                crate::copystat::listed_way(crate::copystat::listed::NOT_KEPT);
                let at = 2 * views.entries.len() as u32;
                // Transient per-draw ring-buffer CBVs are handled directly on the
                // dynamic slot via `constant_raw_at_known` without polluting
                // `ListViews`. Return the already-read `View` so callers skip a
                // second `view_at` slab lookup.
                let waiting_tex = match &view {
                    View::Shader(_, Some(d)) | View::Unordered(_, _, Some(d)) if d[1] == 1 => {
                        false
                    }
                    View::Shader(r, _) | View::Unordered(r, _, _) => {
                        crate::resource::host_waits(*r as crate::object::This)
                    }
                    _ => false,
                };
                // (With hardware ray tracing a structure view's host address may
                // change after a build in the same list.)
                if at >= ListViews::SLOTS
                    || matches!(view, View::Constant(..))
                    || waiting_tex
                    || (crate::hwrt::requested() && tlas_view_va(&view).is_some())
                {
                    #[cfg(feature = "diagnostics")]
                    views_diag::not_kept(&view);
                    return MakeListed::NotCached(view);
                }
                let twin = twinned(&view);
                #[cfg(feature = "diagnostics")]
                let (make_clock, device_before) = (crate::copystat::lap_clock(), views_diag::device_ns());
                let Some(kept) = make_twinned(&view, views.slot(at), Some(views.slot(at + 1)), false) else {
                    return MakeListed::NotCached(view);
                };
                #[cfg(feature = "diagnostics")]
                let homes = match make_clock {
                    Some(at) => {
                        let ns = at.elapsed().as_nanos() as u64;
                        let device = views_diag::device_ns().saturating_sub(device_before);
                        views_diag::made(&view, key, [ns, view_ns, device])
                    }
                    None => (0, 0),
                };
                let word = view_stride(&view).unwrap_or(0) | view_kind(&view);
                let listed = Listed {
                    kind: crate::draw::view_kind(&view),
                    texture: is_texture_view(&view),
                    word,
                    ready: (0, 0, false),
                    tabled: None,
                };
                let entry_idx = views.entries.len() as u32;
                views.entries.push(ListView {
                    recording,
                    view,
                    at,
                    twin,
                    kept,
                    listed,
                    #[cfg(feature = "diagnostics")]
                    homes,
                });
                views.index.insert(key, entry_idx);
                views.fast[fslot] = (key, entry_idx);
                #[cfg(feature = "diagnostics")]
                crate::copystat::listed_way(crate::copystat::listed::MADE);
                entry_idx as usize
            };
            #[cfg(feature = "diagnostics")]
            crate::copystat::listed_found();
            let made = &views.entries[entry_idx];
            let main_dst = self.cpu(index).ptr;
            let main_src = views.slot(made.at).ptr;
            let has_twin = made.twin && twins;
            let twin_dst = if has_twin { self.cpu(self.raw + index).ptr } else { 0 };
            let twin_src = if has_twin { views.slot(made.at + 1).ptr } else { 0 };
            let dynamic_slot = index >= self.count;
            let batched = !self.sampler
                && TABLE_BATCH.with(|b| {
                    let mut b = b.borrow_mut();
                    if !b.on {
                        return false;
                    }
                    b.push_copy(main_dst, main_src);
                    if has_twin {
                        b.push_copy(twin_dst, twin_src);
                        b.set_twin(&self.twins[(index >> 6) as usize], 1u64 << (index & 63));
                    }
                    if dynamic_slot {
                        b.keep_dynamic_ref(made.kept.as_ref());
                    }
                    true
                });
            if batched {
                #[cfg(feature = "diagnostics")]
                {
                    let now = crate::host::coarse_ms() as u32;
                    if let Some(written) = self.written.get(index as usize) {
                        written.store(now, std::sync::atomic::Ordering::Relaxed);
                    }
                    if has_twin && let Some(written) = self.written.get((self.raw + index) as usize) {
                        written.store(now, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                if !has_twin {
                    self.clear_twin(index);
                }
                if dynamic_slot {
                    if self.dynamic_kept_count.load(std::sync::atomic::Ordering::Relaxed) != 0 {
                        self.clear_dynamic_kept_slot(index);
                    }
                } else {
                    self.keep_ref(index, made.kept.as_ref());
                }
            } else {
                self.copy_from(index, views.slot(made.at));
                if has_twin {
                    self.copy_from(self.raw + index, views.slot(made.at + 1));
                    self.twin_set(index);
                } else {
                    self.clear_twin(index);
                }
                self.keep_ref(index, made.kept.as_ref());
            }
            MakeListed::Cached(entry_idx as u32, made.listed)
        })
    }

    /// As [`HostHeap::copy_to`], from the slot `from`, which the card does not
    /// see.
    fn copy_from(&self, to: u32, from: D3D12_CPU_DESCRIPTOR_HANDLE) {
        #[cfg(feature = "diagnostics")]
        if let Some(written) = self.written.get(to as usize) {
            written.store(crate::host::coarse_ms() as u32, std::sync::atomic::Ordering::Relaxed);
        }
        // Inside a table being made ([`copies_begin`]): copied with the
        // table's others in one `CopyDescriptors` call.
        if !self.sampler && TABLE_BATCH.with(|b| b.borrow_mut().copy(self.cpu(to).ptr, from.ptr)) {
            return;
        }
        let Some(host) = host() else { return };
        // SAFETY: a slot of our heap, and one of this thread's heap.
        unsafe { host.device.CopyDescriptorsSimple(1, self.cpu(to), from, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };
    }

    /// Makes slot `index` read nothing: a null view, or a plain sampler.
    pub(crate) fn make_null(&self, index: u32) {
        if self.sampler {
            self.null_sampler(index);
            self.clear_twin(index);
            self.keep(index, None);
            return;
        }
        let mut batched = false;
        if let Some(from) = null_desc(0) {
            let dst = self.cpu(index).ptr;
            batched = TABLE_BATCH.with(|b| b.borrow_mut().copy(dst, from.ptr));
            if batched {
                #[cfg(feature = "diagnostics")]
                if let Some(written) = self.written.get(index as usize) {
                    written.store(crate::host::coarse_ms() as u32, std::sync::atomic::Ordering::Relaxed);
                }
            } else {
                self.copy_from(index, from);
            }
        } else {
            null_view(self.at(index));
            self.put(index);
        }
        self.clear_twin(index);
        if batched
            && index >= self.count
            && self.dynamic_kept_count.load(std::sync::atomic::Ordering::Relaxed) == 0
        {
            return;
        }
        self.keep(index, None);
    }

    #[inline]
    fn has_twins(&self, index: u32) -> bool {
        index < self.twins_count
    }

    #[cfg(feature = "diagnostics")]
    #[inline]
    fn twin_get(&self, index: u32) -> bool {
        let bit = 1u64 << (index & 63);
        (self.twins[(index >> 6) as usize].load(std::sync::atomic::Ordering::Relaxed) & bit) != 0
    }

    #[inline]
    fn twin_set(&self, index: u32) {
        use std::sync::atomic::Ordering::Relaxed;
        let word = &self.twins[(index >> 6) as usize];
        let bit = 1u64 << (index & 63);
        if (word.load(Relaxed) & bit) == 0 {
            word.fetch_or(bit, Relaxed);
        }
    }

    #[inline]
    fn twin_clear(&self, index: u32) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        if index >= self.twins_count {
            return false;
        }
        let word = &self.twins[(index >> 6) as usize];
        let bit = 1u64 << (index & 63);
        (word.load(Relaxed) & bit) != 0 && (word.fetch_and(!bit, Relaxed) & bit) != 0
    }

    /// Where the raw twin of slot `index` is made.
    fn twin(&self, index: u32) -> Option<D3D12_CPU_DESCRIPTOR_HANDLE> {
        self.has_twins(index).then(|| staged(self.sampler, 1).unwrap_or_else(|| self.cpu(self.raw + index)))
    }

    /// The raw twin of slot `index` was made by this thread ([`make_twinned`]),
    /// or is a null view if it was not.
    fn twin_made(&self, index: u32, made: bool) {
        if !made {
            return self.clear_twin(index);
        }
        if self.has_twins(index) {
            self.put_twin(index);
            self.twin_set(index);
        }
    }

    /// The raw twin of slot `index` is a null view again.
    fn clear_twin(&self, index: u32) {
        if self.twin_clear(index) {
            if let Some(from) = null_desc(1) {
                self.copy_from(self.raw + index, from);
            } else {
                null_buffer_view(self.at(self.raw + index));
                self.put(self.raw + index);
            }
        }
    }

    #[cold]
    fn clear_dynamic_kept_slot(&self, index: u32) {
        use std::sync::atomic::Ordering::{Relaxed, Release};
        if self.kept_raw.get(index as usize).is_some_and(|raw| raw.load(Relaxed) != 0)
            && let Some(slot) = self.kept.get(index as usize)
        {
            let old = {
                let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
                self.kept_raw[index as usize].store(0, Release);
                slot.take()
            };
            if let Some(old) = old {
                self.dynamic_kept_count.fetch_sub(1, Release);
                retire(old);
            }
        }
    }

    /// Slot `index` now views `resource` (or nothing of the host's), skipping
    /// the slot mutex and COM `AddRef`/`Release` when the kept resource is unchanged.
    fn keep_ref(&self, index: u32, resource: Option<&ID3D12Resource>) {
        use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
        use windows::core::Interface;
        // Dynamic slots (`index >= self.count`) belong exclusively to the active
        // command list until GPU completion (`State::tables_done`): keep their
        // resources in `TABLE_BATCH` -> `State::kept_dynamic` without locking
        // `self.kept[index]` or pushing into the global `RETIRED` queue.
        if index >= self.count
            && TABLE_BATCH.with(|b| b.borrow_mut().keep_dynamic_ref(resource))
        {
            if self.dynamic_kept_count.load(Relaxed) != 0 {
                self.clear_dynamic_kept_slot(index);
            }
            return;
        }
        let Some(slot) = self.kept.get(index as usize) else {
            return;
        };
        let want = resource.map_or(0, |r| Interface::as_raw(r) as usize);
        if self.kept_raw[index as usize].load(Acquire) == want {
            return;
        }
        let old = {
            let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
            if slot.as_ref().map_or(0, |r| Interface::as_raw(r) as usize) == want {
                self.kept_raw[index as usize].store(want, Release);
                return;
            }
            let prev = std::mem::replace(&mut *slot, resource.cloned());
            self.kept_raw[index as usize].store(want, Release);
            if index >= self.count {
                match (prev.is_some(), want != 0) {
                    (false, true) => {
                        self.dynamic_kept_count.fetch_add(1, Release);
                    }
                    (true, false) => {
                        self.dynamic_kept_count.fetch_sub(1, Release);
                    }
                    _ => {}
                }
            }
            prev
        };
        if let Some(old) = old {
            retire(old);
        }
    }

    /// Slot `index` now views `resource` (or nothing of the host's).
    fn keep(&self, index: u32, mut resource: Option<ID3D12Resource>) {
        use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
        use windows::core::Interface;
        if index >= self.count
            && TABLE_BATCH.with(|b| b.borrow_mut().keep_dynamic_owned(&mut resource))
        {
            if self.dynamic_kept_count.load(Relaxed) != 0 {
                self.clear_dynamic_kept_slot(index);
            }
            return;
        }
        let Some(slot) = self.kept.get(index as usize) else {
            return;
        };
        let want = resource.as_ref().map_or(0, |r| Interface::as_raw(r) as usize);
        if self.kept_raw[index as usize].load(Acquire) == want {
            return;
        }
        let old = {
            let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
            // The same again: nothing to retire.
            if slot.as_ref().map_or(0, |r| Interface::as_raw(r) as usize) == want {
                self.kept_raw[index as usize].store(want, Release);
                return;
            }
            let prev = std::mem::replace(&mut *slot, resource);
            self.kept_raw[index as usize].store(want, Release);
            if index >= self.count {
                match (prev.is_some(), want != 0) {
                    (false, true) => {
                        self.dynamic_kept_count.fetch_add(1, Release);
                    }
                    (true, false) => {
                        self.dynamic_kept_count.fetch_sub(1, Release);
                    }
                    _ => {}
                }
            }
            prev
        };
        // A running submission may still read the old resource through
        // this slot.
        if let Some(old) = old {
            retire(old);
        }
    }

    /// What slot `index` views.
    fn kept_in(&self, index: u32) -> Option<ID3D12Resource> {
        self.kept.get(index as usize)?.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Makes slot `index` (a dynamic one) a raw buffer view of `len` bytes
    /// of `buffer` from byte `offset` (a multiple of 16) without locking
    /// `self.kept[index]`; the caller keeps `buffer` alive until GPU completion.
    pub(crate) fn raw_at_unkept(&self, index: u32, buffer: &ID3D12Resource, offset: u64, len: u64) {
        let Some(host) = host() else { return };
        let elements = (len / 4).clamp(1, u64::from(u32::MAX)) as u32;
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: offset / 4,
                    NumElements: elements,
                    StructureByteStride: 0,
                    Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                },
            },
        };
        // SAFETY: a slot of our heap and a live buffer covering the range.
        unsafe {
            host.device
                .CreateShaderResourceView(buffer, Some(&desc), self.at(index))
        };
        self.put(index);
        self.clear_twin(index);
        if self.dynamic_kept_count.load(std::sync::atomic::Ordering::Relaxed) != 0 {
            self.clear_dynamic_kept_slot(index);
        }
    }

    #[cfg(test)]
    pub(crate) fn raw_at(&self, index: u32, buffer: &ID3D12Resource, offset: u64, len: u64) {
        self.raw_at_unkept(index, buffer, offset, len);
        self.keep(index, Some(buffer.clone()));
    }

    /// Makes slot `index` (a dynamic one) a raw buffer view that reads zeros
    /// without locking `self.kept[index]`.
    pub(crate) fn null_raw_at_unkept(&self, index: u32) {
        null_buffer_view(self.at(index));
        self.put(index);
        self.clear_twin(index);
        if self.dynamic_kept_count.load(std::sync::atomic::Ordering::Relaxed) != 0 {
            self.clear_dynamic_kept_slot(index);
        }
    }

    #[cfg(test)]
    pub(crate) fn null_raw_at(&self, index: u32) {
        self.null_raw_at_unkept(index);
        self.keep(index, None);
    }

    /// Makes slot `index` (a dynamic one) a raw unordered access view of
    /// `len` bytes of `buffer` from byte `offset` (a multiple of 16) without
    /// locking `self.kept[index]`; the caller keeps `buffer` alive until GPU completion.
    pub(crate) fn raw_uav_at_unkept(&self, index: u32, buffer: &ID3D12Resource, offset: u64, len: u64) {
        let Some(host) = host() else { return };
        let elements = (len / 4).clamp(1, u64::from(u32::MAX)) as u32;
        let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_UAV {
                    FirstElement: offset / 4,
                    NumElements: elements,
                    StructureByteStride: 0,
                    CounterOffsetInBytes: 0,
                    Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                },
            },
        };
        // SAFETY: a slot of our heap and a live buffer covering the range.
        unsafe {
            host.device.CreateUnorderedAccessView(
                buffer,
                None::<&ID3D12Resource>,
                Some(&desc),
                self.at(index),
            )
        };
        self.put(index);
        self.clear_twin(index);
        if self.dynamic_kept_count.load(std::sync::atomic::Ordering::Relaxed) != 0 {
            self.clear_dynamic_kept_slot(index);
        }
    }

    /// Makes slot `index` (a dynamic one) a raw unordered access view of
    /// nothing without locking `self.kept[index]`.
    pub(crate) fn null_raw_uav_at_unkept(&self, index: u32) {
        let Some(host) = host() else { return };
        let desc = raw_null_uav_desc();
        // SAFETY: a slot of our heap; a null resource is allowed with a desc.
        unsafe {
            host.device.CreateUnorderedAccessView(
                None::<&ID3D12Resource>,
                None::<&ID3D12Resource>,
                Some(&desc),
                self.at(index),
            )
        };
        self.put(index);
        self.clear_twin(index);
        if self.dynamic_kept_count.load(std::sync::atomic::Ordering::Relaxed) != 0 {
            self.clear_dynamic_kept_slot(index);
        }
    }

    /// The shader-visible handle of slot `index`.
    pub(crate) fn gpu_handle(&self, index: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        // SAFETY: a live shader-visible heap.
        let start = unsafe { self.heap.GetGPUDescriptorHandleForHeapStart().ptr };
        D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: start + u64::from(index) * u64::from(self.step),
        }
    }

    /// Makes slot `index` (a dynamic one) a constant buffer view of host
    /// memory, `size` bytes at `gpu` of `buffer`, which the slot holds.
    ///
    /// The list holds it too, until it is reset; the slot shows it until it
    /// is made again, and a shader that picks the slot by an index it
    /// computes from wrong data reads it through there. The list's scratch
    /// chunks go back to the pool and are freed past its limit: session n02
    /// lost the device to a page fault in the memory of three freed ones.
    /// `VICTORY_SLOT_HOLDS=0`: only the list holds it, as before.
    pub(crate) fn constant_at(&self, index: u32, buffer: &ID3D12Resource, gpu: u64, size: u32) {
        static HOLDS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let holds = *HOLDS.get_or_init(|| std::env::var_os("VICTORY_SLOT_HOLDS").is_none_or(|v| v != "0"));
        let Some(host) = host() else { return };
        let desc = D3D12_CONSTANT_BUFFER_VIEW_DESC {
            BufferLocation: gpu,
            SizeInBytes: constant_bytes(size),
        };
        let direct = index >= self.count;
        let dst = if direct { self.cpu(index) } else { self.at(index) };
        // SAFETY: a slot of our heap; the memory is the caller's. Dynamic slots
        // (`index >= self.count`) belong exclusively to this unsubmitted list so
        // writing directly avoids two `CopyDescriptorsSimple` calls per CBV.
        unsafe {
            host.device
                .CreateConstantBufferView(Some(&desc), dst)
        };
        if direct {
            #[cfg(feature = "diagnostics")]
            if let Some(written) = self.written.get(index as usize) {
                written.store(crate::host::coarse_ms() as u32, std::sync::atomic::Ordering::Relaxed);
            }
        } else {
            self.put(index);
        }
        // A program that reads it as raw bytes reads its twin.
        let has_twin = self.has_twins(index) && desc.SizeInBytes > 0;
        if has_twin {
            // SAFETY: a live buffer that holds the range.
            let first = (gpu - unsafe { buffer.GetGPUVirtualAddress() }) / 4;
            let raw = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV {
                        FirstElement: first,
                        NumElements: desc.SizeInBytes / 4,
                        StructureByteStride: 0,
                        Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                    },
                },
            };
            let twin_dst = if direct {
                self.cpu(self.raw + index)
            } else {
                self.twin(index).unwrap()
            };
            // SAFETY: as above, and a slot of our heaps.
            unsafe { host.device.CreateShaderResourceView(buffer, Some(&raw), twin_dst) };
            if direct {
                #[cfg(feature = "diagnostics")]
                if let Some(written) = self.written.get((self.raw + index) as usize) {
                    written.store(crate::host::coarse_ms() as u32, std::sync::atomic::Ordering::Relaxed);
                }
                self.twin_set(index);
            } else {
                self.twin_made(index, true);
            }
        } else {
            self.clear_twin(index);
        }
        // After the descriptor: what it showed is let go when nothing shows
        // it any more.
        self.keep_ref(index, holds.then_some(buffer));
    }

    /// Renderer port 5 (`crate::port_cbv`): makes slot `index` (a dynamic
    /// one) show the constant buffer of `size` bytes at `gpu` of `buffer`
    /// (title memory in place) with nothing copied: its raw twin a raw view
    /// of those bytes, which translated shaders read; the slot itself a
    /// constant buffer view of them where that can be (on 256 bytes), else a
    /// null one. Whether the twin was made (`false`: the caller copies the
    /// bytes as before).
    pub(crate) fn constant_raw_at(&self, index: u32, buffer: &ID3D12Resource, gpu: u64, size: u32) -> bool {
        // SAFETY: a live buffer.
        let (base, width) = unsafe { (buffer.GetGPUVirtualAddress(), buffer.GetDesc().Width) };
        self.constant_raw_at_known(index, buffer, base, width, gpu, size)
    }

    /// [`constant_raw_at`] with pre-queried `base` GPU address and `width`
    /// bytes, avoiding per-CBV `GetGPUVirtualAddress`/`GetDesc` calls.
    pub(crate) fn constant_raw_at_known(
        &self,
        index: u32,
        buffer: &ID3D12Resource,
        base: u64,
        width: u64,
        gpu: u64,
        size: u32,
    ) -> bool {
        let Some(host) = host() else { return false };
        if !self.has_twins(index) {
            return false;
        }
        let Some(offset) = gpu.checked_sub(base).filter(|&o| o < width && crate::port_cbv::raw_ok(o)) else {
            return false;
        };
        let bytes = u64::from(constant_bytes(size)).min(width - offset) & !3;
        if bytes == 0 {
            return false;
        }
        let raw = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: offset / 4,
                    NumElements: (bytes / 4) as u32,
                    StructureByteStride: 0,
                    Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                },
            },
        };
        let cbv = D3D12_CONSTANT_BUFFER_VIEW_DESC {
            BufferLocation: if gpu.is_multiple_of(256) { gpu } else { 0 },
            SizeInBytes: if gpu.is_multiple_of(256) { constant_bytes(size).min(((width - offset) & !255) as u32) } else { 0 },
        };
        let cbv = if cbv.SizeInBytes == 0 { D3D12_CONSTANT_BUFFER_VIEW_DESC::default() } else { cbv };
        if index >= self.count {
            // Dynamic slot belongs exclusively to this unsubmitted command list:
            // write CBV + raw SRV twin directly into the heap slots without
            // staging or two unbatched `CopyDescriptorsSimple` calls per CBV.
            // SAFETY: slots of our heaps; the ranges lie in the live buffer.
            unsafe {
                host.device.CreateConstantBufferView(Some(&cbv), self.cpu(index));
                host.device.CreateShaderResourceView(buffer, Some(&raw), self.cpu(self.raw + index));
            }
            #[cfg(feature = "diagnostics")]
            {
                let now = crate::host::coarse_ms() as u32;
                if let Some(written) = self.written.get(index as usize) {
                    written.store(now, std::sync::atomic::Ordering::Relaxed);
                }
                if let Some(written) = self.written.get((self.raw + index) as usize) {
                    written.store(now, std::sync::atomic::Ordering::Relaxed);
                }
            }
            let batched = TABLE_BATCH.with(|b| {
                let mut b = b.borrow_mut();
                if !b.on {
                    return false;
                }
                b.set_twin(&self.twins[(index >> 6) as usize], 1u64 << (index & 63));
                b.keep_dynamic_ref(Some(buffer));
                true
            });
            if batched {
                if self.dynamic_kept_count.load(std::sync::atomic::Ordering::Relaxed) != 0 {
                    self.clear_dynamic_kept_slot(index);
                }
            } else {
                self.twin_set(index);
                self.keep_ref(index, Some(buffer));
            }
        } else {
            let Some(twin) = self.twin(index) else { return false };
            // SAFETY: slots of our heaps; the ranges lie in the live buffer (a
            // zero location makes a null constant buffer view).
            unsafe {
                host.device.CreateConstantBufferView(Some(&cbv), self.at(index));
                self.put(index);
                host.device.CreateShaderResourceView(buffer, Some(&raw), twin);
            }
            self.twin_made(index, true);
            self.keep_ref(index, Some(buffer));
        }
        true
    }

    /// Where a descriptor for slot `index` is made, then [`HostHeap::put`]:
    /// a slot of this thread's in a heap the card does not see
    /// ([`staged`]), or the slot itself.
    fn at(&self, index: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        staged(self.sampler, 0).unwrap_or_else(|| self.cpu(index))
    }

    /// The descriptor this thread made last ([`HostHeap::at`]) goes to slot
    /// `index`.
    fn put(&self, index: u32) {
        self.copy_to(index, 0);
    }

    /// The raw twin this thread made last goes to that of slot `index`.
    fn put_twin(&self, index: u32) {
        if self.twin(index).is_some() {
            self.copy_to(self.raw + index, 1);
        }
    }

    fn copy_to(&self, to: u32, which: u32) {
        #[cfg(feature = "diagnostics")]
        if let Some(written) = self.written.get(to as usize) {
            written.store(crate::host::coarse_ms() as u32, std::sync::atomic::Ordering::Relaxed);
        }
        let (Some(from), Some(host)) = (staged(self.sampler, which), host()) else {
            return; // made in place
        };
        let kind = if self.sampler {
            D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER
        } else {
            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV
        };
        // SAFETY: a slot of our heap, and one of this thread's heap slots.
        unsafe { host.device.CopyDescriptorsSimple(1, self.cpu(to), from, kind) };
    }

    #[cfg(test)]
    pub(super) fn descriptor_bytes(&self, index: u32) -> Option<Vec<u8>> {
        let mut bytes = vec![0; self.step as usize];
        crate::host::read_into(self.cpu(index).ptr as *const u8, &mut bytes).then_some(bytes)
    }

    fn cpu(&self, index: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.cpu + index as usize * self.step as usize,
        }
    }

    /// The records last seen of the title's heap, `step` bytes each, held for
    /// threads that compare what they read of its changed pages beside one
    /// another ([`Copied::changes`]; `super::sync_heaps`: the title copies
    /// records into its heap as bytes).
    ///
    /// The page says only that something on it was written, and `mirror`
    /// by itself would take every buffer or placed-texture record on it for
    /// newly written each time (it leaves such a slot unmade until a draw
    /// or a pass uses it): the texture queue's entry for the slot would
    /// start again, and the buffer pass would look at 2,048 slots for one
    /// that changed.
    pub(crate) fn copied_begin(&self, step: usize) -> Copied<'_> {
        let mut copied = self.copied.lock().unwrap_or_else(|e| e.into_inner());
        if copied.is_empty() {
            // Nothing there: a slot never looked at that holds nothing is
            // as it was.
            copied.resize(self.count as usize * step, 0);
        }
        let (at, len) = (copied.as_mut_ptr(), copied.len());
        Copied { at, len, step, _held: copied }
    }

    /// Whether new records of draws' tables are left to the draws
    /// (`VICTORY_HEAP_SYNC=all`: every new record is mirrored at once, as
    /// it first was).
    ///
    /// The title builds each draw's tables in its heap by copying records
    /// there as bytes: 60,000 to 210,000 a frame in its world (session
    /// play-1125-0127), 0.9 microseconds each on the submitting thread and
    /// 1.4 more in the buffer pass they were all handed to, 120 to 600 ms
    /// of every frame, and the draws make what they read of them anyway.
    pub(crate) fn copied_waits(&self) -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_SYNC").is_none_or(|v| v != "all"))
    }

    /// Whether a draw read title slot `index` through a table within the
    /// last few frames before `frame` ([`HostHeap::tabled`]): what it holds
    /// is such a draw's to make.
    pub(crate) fn copied_tabled(&self, index: u32, frame: u64) -> bool {
        if !self.copied_waits() {
            return false;
        }
        let stamp = self.tabled_stamp(index) & !TABLED_READ;
        let now = (frame as u32).wrapping_add(1) & !TABLED_READ;
        stamp != 0 && now.wrapping_sub(stamp) & !TABLED_READ <= COPIED_FRAMES
    }

    /// New records the title copied into slots `slots` in `frame` wait for
    /// the draw that may read them through a table.
    pub(crate) fn copied_wait(&self, frame: u64, slots: Vec<u32>) {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).push_back((frame, slots));
    }

    /// The slots that have waited long enough at `frame`
    /// ([`HostHeap::copied_wait`]), each once.
    pub(crate) fn copied_before(&self, frame: u64) -> Vec<u32> {
        let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        while waiting.front().is_some_and(|(written, _)| written + COPIED_GRACE <= frame) {
            out.extend(waiting.pop_front().into_iter().flat_map(|(_, slots)| slots));
        }
        drop(waiting);
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Makes host slot `index` from the record the title has at `handle`
    /// if it changed since, and returns the view recorded there. Buffer
    /// views are made only for draws (`for_draw`), which also copy their
    /// data: a host copy of a buffer is made on first use.
    pub(crate) fn mirror(&self, index: u32, handle: u64, for_draw: bool) -> Option<View> {
        self.mirror_inner(index, handle, for_draw, true)
    }

    /// [`HostHeap::mirror`] for a draw, by the heap pass (`draw::heap_buffer_pass`):
    /// what it mirrors is not queued for its next round again.
    /// (maren-halv/VIctory-Fast `7da8eb5`.)
    pub(crate) fn mirror_heap_pass(&self, index: u32, handle: u64) -> Option<View> {
        self.mirror_inner(index, handle, true, false)
    }

    fn mirror_inner(&self, index: u32, handle: u64, for_draw: bool, record_change: bool) -> Option<View> {
        #[cfg(feature = "diagnostics")]
        let mut lap = if for_draw { crate::copystat::lap_clock() } else { None };
        #[cfg(feature = "diagnostics")]
        use crate::copystat::{finer, lap as lapped};
        if index >= self.count {
            // Diagnostic (NVIDIA heap cap): the highest title slot past the
            // host heap seen so far.
            static HIGHEST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if HIGHEST.fetch_max(index, std::sync::atomic::Ordering::Relaxed) < index {
                tracing::warn!(
                    index,
                    count = self.count,
                    for_draw,
                    "title slot past the host heap"
                );
            }
            return None;
        }
        // SAFETY: the handle is a descriptor slot in title memory.
        let [tag, i, generation] = unsafe { (handle as *const [u32; 3]).read_unaligned() };
        // Generations start at 1, so a made slot's key is never 0.
        let key = u64::from(generation) << 32 | u64::from(i);
        // Made from this record, and nothing has changed it: most of the
        // asks, from five recording threads, behind one lock while another
        // held it to make a descriptor (15 % of a recording thread's time in
        // the opening, profile cpu-1).
        if tag == VIEW_TAG
            && quick_mirror()
            && self.quick.get(index as usize).is_some_and(|k| k.load(std::sync::atomic::Ordering::Acquire) == key)
            && let Some(view) = view_at(i, generation)
        {
            return Some(view);
        }
        let held = self.made.lock(index);
        let shown = self.made.get(index).unwrap_or(0);
        let view = (tag == VIEW_TAG).then(|| view_at(i, generation)).flatten();
        let Some(view) = view else {
            // Not a view of ours (never written, or of a resource the
            // title released): nothing to read.
            if shown != 0 {
                self.quick_is(index, 0);
                self.made.set(index, 0);
                self.make_null(index);
                self.note_tlas_slot(index, None);
                let _ = self.note_buffer_inner(index, None, false, record_change);
            } else if for_draw {
                // Left for later and stale since: out of the sets and the stride table.
                let _ = self.note_buffer_inner(index, None, false, record_change);
            }
            return None;
        };
        if shown != key {
            #[cfg(feature = "diagnostics")]
            lapped(finer::MIRROR_LOCK, 1, &mut lap);
            // Views of other textures in the memory this one describes
            // are stale: their host slots read nothing from here on, and
            // let go of the host copies they held.
            // (When this slot's lock is let go: a lock at a time.)
            let stale = self.note_buffer_inner(index, Some(&view), for_draw, record_change);
            #[cfg(feature = "diagnostics")]
            lapped(finer::MIRROR_NOTE, 1, &mut lap);
            // A view of a texture object that has no host copy yet waits
            // for it, as buffer views wait for a draw: the slot is made
            // when the texture is first used (`super::make_waiting`), or
            // here when a draw reads the slot through a table.
            let waiting = if for_draw { None } else { view.waiting_texture() };
            if let Some(texture) = waiting {
                super::wait_for(texture, handle);
            }
            let later = !for_draw && (view.is_buffer() || waiting.is_some());
            // Another view of the placed texture the slot shows already (a
            // title that streams a texture in writes its view again with
            // more mips each time some arrive): the slot goes on showing
            // the old view until a draw or the texture pass makes the new
            // one and uploads what it shows. Made null here, the texture
            // read as nothing for as long as it waited in the queue, every
            // time it got sharper.
            if later
                && keep_views()
                && let Some(old) = view_at(shown as u32, (shown >> 32) as u32)
            {
                let kin = kin(&old, &view);
                if kin == Kin::Same {
                    KEPT_VIEWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    drop(held);
                    self.unmake_stale(index, stale);
                    return Some(view);
                }
                // And of another texture that can stand for it
                // ([`keep_shown`]): black, then grey for a frame or two is
                // what popped.
                if is_texture_view(&old) {
                    let kept = kin_kept(kin, &old, &view);
                    rewritten(kin, kept);
                    if kept {
                        // Until the texture pass makes the new one, which
                        // may not be soon ([`HOLDING`]). (Not one of
                        // another size: the same texture streamed, whose
                        // smaller one may stand for it while the card is
                        // full.)
                        if matches!(kin, Kin::Moved | Kin::Other) {
                            self.hold_kept(index, handle, key);
                        }
                        drop(held);
                        self.unmake_stale(index, stale);
                        return Some(view);
                    }
                }
            }
            // A texture made while lists sent before it may still run: those
            // read this slot by index, and must not find it ([`show_new_later`]).
            // The slot shows what it showed (or the neutral texture), and the
            // new view when they have all run.
            if !later
                && !self.sampler
                && show_new_later()
                && is_texture_view(&view)
                && let Some(after) = begun_before(&view)
            {
                // Asked again (each draw that reads the slot, each pass)
                // while it waits: nothing more to do.
                let own = (std::ptr::from_ref(self) as usize, index, key);
                if !NEW_PENDING.lock().unwrap_or_else(|e| e.into_inner()).insert(own) {
                    drop(held);
                    self.unmake_stale(index, stale);
                    return Some(view);
                }
                let old = view_at(shown as u32, (shown >> 32) as u32);
                let kept = old.is_some_and(|old| kept_meanwhile(&old, &view));
                if shown == 0 || !kept {
                    #[cfg(feature = "diagnostics")]
                    note_before(index, shown, "neutral, new texture");
                    self.quick_is(index, 0);
                    self.made.set(index, 0);
                    let kept = neutral_for(&view, self.at(index));
                    self.put(index);
                    self.clear_twin(index);
                    self.keep(index, kept);
                }
                let late = Some(crate::frame::current());
                let flip = Flip { after, heap: std::ptr::from_ref(self) as usize, index, handle, key, late, asked: crate::host::now_ms() };
                FLIPS.lock().unwrap_or_else(|e| e.into_inner()).push(flip);
                NEW_LATER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                drop(held);
                self.unmake_stale(index, stale);
                #[cfg(feature = "diagnostics")]
                lapped(finer::MIRROR_LATER, 1, &mut lap);
                return Some(view);
            }
            #[cfg(feature = "diagnostics")]
            if !self.sampler && is_texture_view(&view) {
                note_before(index, shown, if later { "null, waits" } else { "at once" });
            }
            self.quick_is(index, 0);
            self.made.set(index, if later { 0 } else { key });
            #[cfg(feature = "diagnostics")]
            lapped(finer::MIRROR_CHECKS, 1, &mut lap);
            let kept = if later {
                None
            } else {
                make_twinned(&view, self.at(index), self.twin(index), self.sampler)
            };
            #[cfg(feature = "diagnostics")]
            lapped(
                match view {
                    View::Shader(..) if is_texture_view(&view) => finer::MAKE_SHADER,
                    View::Placed(false, ..) if is_texture_view(&view) => finer::MAKE_PLACED,
                    _ => finer::MAKE_OTHER,
                },
                1,
                &mut lap,
            );
            if kept.is_none() && !self.sampler {
                null_for(&view, self.at(index));
            }
            if kept.is_some() || !self.sampler {
                self.put(index);
            }
            self.twin_made(index, kept.is_some() && twinned(&view));
            self.keep(index, kept.flatten());
            self.note_tlas_slot(index, if later { None } else { tlas_view_va(&view) });
            self.quick_is(index, if later { 0 } else { key });
            drop(held);
            #[cfg(feature = "diagnostics")]
            lapped(finer::MIRROR_REST, 1, &mut lap);
            self.unmake_stale(index, stale);
            #[cfg(feature = "diagnostics")]
            lapped(finer::MIRROR_STALE, 1, &mut lap);
        }
        Some(view)
    }

    /// Notes or forgets slot `index` as one that holds a view of the ray-tracing
    /// structure at title address `console_va` (hardware ray tracing only).
    /// Called with the slot's `made` lock held, just after its view was made.
    fn note_tlas_slot(&self, index: u32, console_va: Option<u64>) {
        use std::sync::atomic::Ordering::{Acquire, Release, SeqCst};
        if let Some(va) = console_va {
            if !crate::hwrt::requested() {
                return;
            }
            {
                let mut slots = self.tlas_slots.lock().unwrap_or_else(|e| e.into_inner());
                slots.insert(index, va);
                self.has_tlas_slots.store(true, SeqCst);
            }
            if crate::hwrt::tlas_recheck() {
                self.recheck_tlas_slot(index, va);
            }
        } else if self.has_tlas_slots.load(Acquire) {
            let mut slots = self.tlas_slots.lock().unwrap_or_else(|e| e.into_inner());
            slots.remove(&index);
            if slots.is_empty() {
                self.has_tlas_slots.store(false, Release);
            }
        }
    }

    /// [`crate::hwrt::tlas_recheck`] (xmem PR #1239, part 1): slot `index`'s
    /// view of the structure at `console_va` was made from the host TLAS found
    /// before the slot was noted. If the TLAS was made again in another buffer
    /// in between, [`HostHeap::refresh_tlas`] did not see the slot and the view
    /// would name the old buffer until the title writes the descriptor again:
    /// the view is made again from the TLAS there now. The slot holds what it
    /// views ([`HostHeap::keep`]), so the buffer it holds tells which TLAS it
    /// was made from. (The `SeqCst` fence pairs with the one before
    /// `refresh_tlas_views` in `hwrt.rs`.)
    fn recheck_tlas_slot(&self, index: u32, console_va: u64) {
        use windows::core::Interface;
        if self.sampler || index >= self.count || !crate::hwrt::active() {
            return;
        }
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        let Some((host_va, kept)) = crate::hwrt::tlas_for_descriptor(console_va) else {
            return;
        };
        let shown = self.kept_raw[index as usize].load(std::sync::atomic::Ordering::Acquire);
        if shown == Interface::as_raw(&kept) as usize {
            return;
        }
        let Some(host) = host() else { return };
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_UNKNOWN,
            ViewDimension: D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                RaytracingAccelerationStructure: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_SRV { Location: host_va },
            },
        };
        // SAFETY: a slot of our heap (its `made` lock held by the caller) and a live host structure.
        unsafe { host.device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&desc), self.at(index)) };
        self.put(index);
        self.keep(index, Some(kept));
        crate::hwrt::note_tlas_view_remade();
    }

    /// Makes again every slot that shows the structure at title address
    /// `console_va`: the host top level built there is now at `host_va`.
    pub(crate) fn refresh_tlas(&self, console_va: u64, host_va: u64, kept: &ID3D12Resource) {
        if self.sampler || !self.has_tlas_slots.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let matching: Vec<u32> = {
            let slots = self.tlas_slots.lock().unwrap_or_else(|e| e.into_inner());
            slots.iter().filter_map(|(&idx, &va)| (va == console_va).then_some(idx)).collect()
        };
        if matching.is_empty() {
            return;
        }
        let Some(host) = host() else { return };
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_UNKNOWN,
            ViewDimension: D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                RaytracingAccelerationStructure: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_SRV { Location: host_va },
            },
        };
        for index in matching {
            let _held = self.made.lock(index);
            let still = {
                let slots = self.tlas_slots.lock().unwrap_or_else(|e| e.into_inner());
                slots.get(&index) == Some(&console_va)
            };
            if !still {
                continue;
            }
            // SAFETY: a slot of our heap and a live host structure's address.
            unsafe { host.device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&desc), self.at(index)) };
            self.put(index);
            self.keep(index, Some(kept.clone()));
        }
    }

    /// Whether slot `index` was made from no record: what [`HostHeap::mirror`]
    /// would find before it did nothing for one that holds no view.
    pub(crate) fn shows_none(&self, index: u32) -> bool {
        self.made.get(index).unwrap_or(0) == 0
    }

    /// Whether title slot `index` shows the view of the record at `handle`
    /// already, as [`HostHeap::mirror`]'s quick path finds it
    /// (`VICTORY_QUICK_MIRROR`): nothing to make there again. (Diagnostics:
    /// the mirror counted by path, issue #148.)
    #[cfg(feature = "diagnostics")]
    pub(crate) fn shows_record(&self, index: u32, handle: u64) -> bool {
        if index >= self.count || !quick_mirror() {
            return false;
        }
        // SAFETY: the handle is a descriptor slot in title memory.
        let [tag, i, generation] = unsafe { (handle as *const [u32; 3]).read_unaligned() };
        tag == VIEW_TAG
            && self.quick.get(index as usize).is_some_and(|k| {
                k.load(std::sync::atomic::Ordering::Acquire) == u64::from(generation) << 32 | u64::from(i)
            })
    }

    /// Slot `index` is made from record `key` and stays so (0: not). Under
    /// the lock of `made`.
    fn quick_is(&self, index: u32, key: u64) {
        if let Some(quick) = self.quick.get(index as usize) {
            quick.store(key, std::sync::atomic::Ordering::Release);
        }
    }

    /// Whether slot `index` is backed by a made host descriptor (tests).
    #[cfg(test)]
    pub(crate) fn made(&self, index: u32) -> bool {
        self.made.get(index).is_some_and(|key| key != 0)
    }

    /// Whether host slot `index` shows `buffer`; `None` if it shows no
    /// resource (diagnostics: a buffer view's slot must show the host copy
    /// that is brought up to date for it).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn shows(&self, index: u32, buffer: &ID3D12Resource) -> Option<bool> {
        let shown = self.kept_in(index)?;
        Some(windows::core::Interface::as_raw(&shown) == windows::core::Interface::as_raw(buffer))
    }

    /// What the queue of textures picked by index knows of title slot
    /// `index` at `frame`, in a few words (diagnostics).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn texture_slot_state(&self, index: u32, frame: u64) -> String {
        let textures = self.lock_textures();
        match textures.slots.get(&index) {
            None => "not queued".into(),
            Some(w) => format!(
                "queued due={} written@{} looks={} part_mapped={} recheck={}",
                if w.due <= frame { "now".to_string() } else { format!("@{}", w.due) },
                w.written,
                w.looks,
                w.mapped,
                w.checked.2 != 0
            ),
        }
    }

    /// The view host slot `index` was made from, in a few words, with the
    /// title and host addresses of a buffer view (diagnostics). "null" for
    /// a slot never made or left null.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn describe_slot(&self, index: u32) -> Option<String> {
        let key = self.made.get(index)?;
        if key == 0 {
            return Some("null".into());
        }
        let view = view_at(key as u32, (key >> 32) as u32)?;
        let mut text: String = format!("{view:?}").chars().take(120).collect();
        if let Some((address, len)) = buffer_range(&view) {
            let host = crate::shadow::find(address, len.max(1)).map(|s| s.gpu(address));
            text.push_str(&format!(" title {address:#x}+{len:#x} host {host:#x?}"));
        }
        Some(text)
    }
}

/// Slots of this thread's own in heaps the card does not see, two of views
/// and two of samplers (`which` 0 or 1): descriptors are made there and
/// copied whole into the heaps it does see. Made in place they are seen half
/// written: an RX 7900 XTX saw a texture of no size in 4 % of its reads of
/// slots whose views a thread made over and over (the driver clears the
/// descriptor and fills it step by step), and none in 8,500 million with the
/// same descriptors copied, three times as fast
/// (`indirect::tests::descriptors_written_under_readers`). Title threads and
/// our passes rewrite slots while submissions run whose shaders pick them;
/// three device losses of 2026-11-25 (play-1125-0203, n02, n03) were reads of
/// memory no view names. `VICTORY_VIEW_COPY=0`: made in place, as before.
fn staged(sampler: bool, which: u32) -> Option<D3D12_CPU_DESCRIPTOR_HANDLE> {
    /// Threads at a time that have slots; more make views in place.
    const THREADS: u32 = 4096;
    struct Stage {
        starts: [usize; 2],
        steps: [usize; 2],
        _heaps: [ID3D12DescriptorHeap; 2],
    }
    // SAFETY: descriptor heaps are free-threaded; each thread has slots of
    // its own.
    unsafe impl Send for Stage {}
    // SAFETY: as above.
    unsafe impl Sync for Stage {}
    static STAGE: std::sync::OnceLock<Option<Stage>> = std::sync::OnceLock::new();
    /// Places given back, and how many were ever given out.
    static PLACES: Mutex<(Vec<u32>, u32)> = Mutex::new((Vec::new(), 0));
    struct Place(Option<u32>);
    impl Drop for Place {
        fn drop(&mut self) {
            if let Some(place) = self.0 {
                PLACES.lock().unwrap_or_else(|e| e.into_inner()).0.push(place);
            }
        }
    }
    thread_local! {
        static PLACE: Place = {
            let mut places = PLACES.lock().unwrap_or_else(|e| e.into_inner());
            Place(places.0.pop().or_else(|| {
                (places.1 < THREADS).then(|| {
                    places.1 += 1;
                    places.1 - 1
                })
            }))
        };
    }
    let stage = STAGE
        .get_or_init(|| {
            if std::env::var_os("VICTORY_VIEW_COPY").is_some_and(|v| v == "0") {
                return None;
            }
            let host = host()?;
            let make = |kind: D3D12_DESCRIPTOR_HEAP_TYPE| -> Option<ID3D12DescriptorHeap> {
                // SAFETY: plain heap creation.
                unsafe {
                    host.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: kind,
                        NumDescriptors: 2 * THREADS,
                        ..Default::default()
                    })
                }
                .inspect_err(|e| tracing::warn!(error = %e, "no heap to make views in: they are made in place"))
                .ok()
            };
            let kinds = [D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER];
            let heaps = [make(kinds[0])?, make(kinds[1])?];
            // SAFETY: live heaps, plain queries.
            let (starts, steps) = unsafe {
                (
                    [0, 1].map(|i: usize| heaps[i].GetCPUDescriptorHandleForHeapStart().ptr),
                    kinds.map(|kind| host.device.GetDescriptorHandleIncrementSize(kind) as usize),
                )
            };
            Some(Stage { starts, steps, _heaps: heaps })
        })
        .as_ref()?;
    // (A thread that is ending has none any more.)
    let place = PLACE.try_with(|p| p.0).ok().flatten()?;
    let kind = usize::from(sampler);
    Some(D3D12_CPU_DESCRIPTOR_HANDLE {
        ptr: stage.starts[kind] + (2 * place + which) as usize * stage.steps[kind],
    })
}

/// Logs `what` the first time it happens.
macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

/// A view description from its words, with the format as the host has it.
fn srv_desc(words: &[u32; 10]) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    let mut words = *words;
    words[0] = crate::resource::pc_format(words[0]);
    // SAFETY: 40 bytes in the host's layout.
    unsafe {
        std::ptr::from_ref(&words)
            .cast::<D3D12_SHADER_RESOURCE_VIEW_DESC>()
            .read_unaligned()
    }
}

/// The unsigned integer format with the layout of a 16-bit float or
/// signed integer format (one, two or four channels), if `format` is one.
pub(crate) fn half_format(format: u32) -> Option<u32> {
    match format {
        // R16G16B16A16_FLOAT and _SINT: R16G16B16A16_UINT.
        10 | 14 => Some(12),
        // R16G16_FLOAT and _SINT: R16G16_UINT.
        34 | 38 => Some(36),
        // R16_FLOAT and _SINT: R16_UINT.
        54 | 59 => Some(57),
        _ => None,
    }
}

/// `view` as a shader is shown it where it moves a buffer's 16-bit
/// channels as unsigned integers
/// (`victory_shader::emit::HostShader::half_views`): a buffer view in a
/// 16-bit float or signed format, in the unsigned format of the same
/// layout, through which every 16-bit pattern is read and stored as it
/// is. `None` for every other view: the title's own serves (an unsigned
/// one already carries the bits; a texture can only be viewed in the
/// formats it was made for).
pub(crate) fn half_view(view: &View) -> Option<View> {
    // Buffer views: dimension 1 in the title's description of either kind.
    const BUFFER: u32 = 1;
    match view {
        View::Shader(resource, Some(desc)) if desc[1] == BUFFER => {
            let mut desc = *desc;
            desc[0] = half_format(desc[0])?;
            Some(View::Shader(*resource, Some(desc)))
        }
        View::Unordered(resource, counter, Some(desc)) if desc[1] == BUFFER => {
            let mut desc = *desc;
            desc[0] = half_format(desc[0])?;
            Some(View::Unordered(*resource, *counter, Some(desc)))
        }
        View::Placed(unordered, resource, desc) if resource[0] == BUFFER && desc[1] == BUFFER => {
            let mut desc = *desc;
            desc[0] = half_format(desc[0])?;
            Some(View::Placed(*unordered, *resource, desc))
        }
        _ => None,
    }
}

/// The format of `view`, a buffer view through which a shader moves
/// 16-bit channels as unsigned integers
/// (`victory_shader::emit::HostShader::half_views`), if those integers
/// are not what the console gives: a format of wider channels, a
/// normalised one or a signed 8-bit one, whose values the console converts
/// to and from halves. `None` for the formats the integers serve exactly
/// (16 bits a channel of any kind, through [`half_view`] where needed, and
/// unsigned channels of fewer bits; the title's are 16-bit unsigned) and
/// for any other view.
pub(crate) fn half_inexact(view: &View) -> Option<u32> {
    // Buffer views: dimension 1 in the title's description of either kind.
    const BUFFER: u32 = 1;
    // R16G16B16A16, R16G16 and R16 (float, unsigned, signed), then
    // R10G10B10A2, R8G8B8A8, R8G8 and R8 unsigned.
    const EXACT: [u32; 13] = [10, 12, 14, 34, 36, 38, 54, 57, 59, 25, 30, 50, 62];
    let format = match view {
        View::Shader(_, Some(desc)) | View::Unordered(_, _, Some(desc)) if desc[1] == BUFFER => {
            desc[0]
        }
        View::Placed(_, resource, desc) if resource[0] == BUFFER && desc[1] == BUFFER => desc[0],
        _ => return None,
    };
    (!EXACT.contains(&format)).then_some(format)
}

pub(crate) fn uav_desc(words: &[u32; 10]) -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
    let mut words = *words;
    words[0] = crate::resource::pc_format(words[0]);
    // SAFETY: 40 bytes in the host's layout.
    unsafe {
        std::ptr::from_ref(&words)
            .cast::<D3D12_UNORDERED_ACCESS_VIEW_DESC>()
            .read_unaligned()
    }
}

/// A buffer view of title memory at `address` on its host copy: the first
/// element moves by the copy's offset.
/// Bytes per element of a buffer view.
fn element_size(desc: &D3D12_SHADER_RESOURCE_VIEW_DESC) -> u64 {
    // SAFETY: a buffer view's union member.
    let buffer = unsafe { desc.Anonymous.Buffer };
    if buffer.StructureByteStride > 0 {
        u64::from(buffer.StructureByteStride)
    } else if buffer.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0 {
        4
    } else {
        crate::resource::element(desc.Format.0 as u32).map_or(0, |(bytes, _)| bytes)
    }
}

/// The title memory a buffer shader or unordered access view reads: its
/// address and length.
pub(crate) fn buffer_range(view: &View) -> Option<(u64, u64)> {
    let (base, words): (u64, &[u32; 10]) = match view {
        View::Shader(r, Some(desc)) => (
            crate::resource::buffer_bytes(*r as crate::object::This)?.0 as u64,
            desc,
        ),
        View::Placed(false, resource, desc) if resource[0] == 1 => (
            u64::from(desc[10]) | u64::from(desc[11]) << 32,
            desc[..10].try_into().ok()?,
        ),
        View::Unordered(r, _, Some(desc)) => {
            let base = crate::resource::buffer_bytes(*r as crate::object::This)?.0 as u64;
            return unordered_range(base, desc);
        }
        View::Placed(true, resource, desc) if resource[0] == 1 => {
            let base = u64::from(desc[10]) | u64::from(desc[11]) << 32;
            return unordered_range(base, desc[..10].try_into().ok()?);
        }
        _ => return None,
    };
    let desc = srv_desc(words);
    let element = element_size(&desc);
    // SAFETY: a buffer view's union member.
    let buffer = unsafe { desc.Anonymous.Buffer };
    Some((
        base + buffer.FirstElement * element,
        u64::from(buffer.NumElements) * element,
    ))
}

/// The address a shader finds in a descriptor of title memory: where a
/// The title address of the ray-tracing structure a structure's view names;
/// None for any other view.
fn tlas_view_va(view: &View) -> Option<u64> {
    const STRUCTURE: u32 = D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE.0 as u32;
    match view {
        View::Shader(_, Some(desc)) if desc[1] == STRUCTURE => Some(u64::from(desc[4]) | u64::from(desc[5]) << 32),
        _ => None,
    }
}

/// buffer view starts, or the ray-tracing structure of a structure's view
/// (no resource: the view's description holds the address, and the shader
/// walks the structure from there itself).
pub(crate) fn view_address(view: &View) -> Option<u64> {
    const STRUCTURE: u32 = D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE.0 as u32;
    match view {
        View::Shader(_, Some(desc)) if desc[1] == STRUCTURE => {
            Some(u64::from(desc[4]) | u64::from(desc[5]) << 32)
        }
        _ => buffer_range(view).map(|range| range.0),
    }
}

/// Enters the title address of `view` (0 for none, or a view that is no
/// buffer's or structure's) at title slot `index` of the view addresses
/// after the strides in the mapping at `data`
/// (`victory_shader::emit::VIEW_ADDRESSES`): shaders that pick a view at a
/// computed index and read its address as a pointer read it there.
#[cfg(test)]
fn write_view_address(data: usize, index: u32, view: Option<&View>) {
    use victory_shader::emit::SLOT_STRIDES_COUNT;
    if index >= SLOT_STRIDES_COUNT {
        return;
    }
    let address = view.and_then(view_address).unwrap_or(0);
    write_view_address_raw(data, index, address);
}

#[inline]
fn write_view_address_raw(data: usize, index: u32, address: u64) {
    use victory_shader::emit::VIEW_ADDRESSES;
    let at = (data + VIEW_ADDRESSES as usize) as *mut u32;
    // SAFETY: inside the mapping (`SLOT_STRIDES_BYTES`); shaders read it
    // while we write (each dword is one the slot had or has).
    unsafe {
        at.add(2 * index as usize).write_volatile(address as u32);
        at.add(2 * index as usize + 1).write_volatile((address >> 32) as u32);
    }
}

/// The title memory the host slot of buffer view `view` is made on
/// (address, bytes): the whole buffer the view is of, which is what
/// [`make`] finds the host copy by. [`buffer_range`] is the part of it the
/// view reads.
pub(crate) fn buffer_extent(view: &View) -> Option<(u64, u64)> {
    match view {
        View::Shader(r, Some(_)) | View::Unordered(r, _, Some(_)) => {
            let (data, len) = crate::resource::buffer_bytes(*r as crate::object::This)?;
            Some((data as u64, len))
        }
        View::Placed(_, resource, desc) if resource[0] == 1 => Some((
            u64::from(desc[10]) | u64::from(desc[11]) << 32,
            u64::from(resource[4]) | u64::from(resource[5]) << 32,
        )),
        _ => None,
    }
}

/// Whether a buffer view is brought up to date in the host copy its slot
/// shows ([`buffer_copy`]). On by default; `VICTORY_VIEW_EXTENT=0` looks the
/// copy up by the view's range alone, as before.
fn view_extent() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_VIEW_EXTENT").is_none_or(|v| v != "0"))
}

/// The host copy buffer view `view` reads, and the title range (address,
/// bytes) it reads there; `None` for other views and empty ranges.
///
/// The copy is the one the view's slot shows: [`make`] finds it by the
/// whole buffer the view is of ([`buffer_extent`]). Looked up by the range
/// the view reads, as it was, the copy is another one wherever the two
/// lookups differ: for memory outside buffer objects, a view of a part of a
/// buffer that crosses a window line (the buffer's window is two cells, the
/// part's one), and for buffer objects, a part that also lies in a smaller
/// buffer object. The slot then showed a copy nothing brought up to date,
/// and what shaders wrote through it was looked for in the other copy.
pub(crate) fn buffer_copy(view: &View) -> Option<(std::sync::Arc<crate::shadow::Shadow>, u64, u64)> {
    let (address, len) = buffer_range(view)?;
    if len == 0 {
        return None;
    }
    if view_extent()
        && let Some((base, width)) = buffer_extent(view)
        // (The console is lax: a view may begin past its buffer's end.)
        && address >= base
        && address - base < width.max(1)
        && let Some(shadow) = crate::shadow::find(base, width)
    {
        return Some((view_home(shadow, address, len, view_elements(view)?), address, len));
    }
    let shadow = crate::shadow::find(address, len)?;
    Some((view_home(shadow, address, len, view_elements(view)?), address, len))
}

/// [`buffer_range`] of an unordered access view of memory at `base`.
fn unordered_range(base: u64, words: &[u32; 10]) -> Option<(u64, u64)> {
    let desc = uav_desc(words);
    // SAFETY: a buffer view's union member.
    let buffer = unsafe { desc.Anonymous.Buffer };
    let element = if buffer.StructureByteStride > 0 {
        u64::from(buffer.StructureByteStride)
    } else if buffer.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0 {
        4
    } else {
        crate::resource::element(desc.Format.0 as u32)?.0
    };
    Some((
        base + buffer.FirstElement * element,
        u64::from(buffer.NumElements) * element,
    ))
}

/// The host resource a slot made by [`make`] views, if any.
type Kept = Option<ID3D12Resource>;

/// A structured buffer view (`first`, `count` elements of `stride` bytes,
/// `offset` bytes into its host copy) as a raw view of the same bytes:
/// its first dword and its dwords. Translated shaders read untyped buffers
/// as raw bytes at `element * stride + offset` (the stride from the
/// used-resource entry, or from the table by heap slot for a buffer picked
/// by index), and a raw read through a structured view gives zeros on
/// NVIDIA (reported upstream with PR #193; structured reads through raw
/// views were right there). So the host's view is raw whenever it can be:
/// the bytes must start on 16 (the host's raw view alignment) and be whole
/// dwords. A view that cannot stays structured.
fn raw_window(offset: u64, first: u64, count: u32, stride: u32) -> Option<(u64, u32)> {
    if stride == 0 {
        return None;
    }
    let start = first.checked_mul(u64::from(stride))?.checked_add(offset)?;
    let bytes = u64::from(count) * u64::from(stride);
    (start % 16 == 0 && bytes % 4 == 0)
        .then(|| u32::try_from(bytes / 4).ok().map(|dwords| (start / 4, dwords)))
        .flatten()
}

/// Whether the host accepts a buffer view with these fields of a buffer of
/// `width` bytes. It removes the device for one it does not (view creation
/// returns nothing), and the console is laxer: the title's heap holds
/// views past their memory's end, of no elements, of typeless formats
/// without the raw flag, with strides the host has no structured buffers
/// for. Since every buffer view of the heap is made for shaders that pick
/// them by index, one such view ended the run (2026-11-24, run 10).
fn buffer_view_ok(format: DXGI_FORMAT, first: u64, count: u32, stride: u32, raw: bool, width: u64) -> bool {
    use crate::resource::family;
    let f = format.0 as u32;
    let element = if raw {
        // raw: R32 typeless, counted in dwords, starting on 16 bytes
        if format != DXGI_FORMAT_R32_TYPELESS || stride != 0 || !first.is_multiple_of(4) {
            return false;
        }
        4
    } else if stride > 0 {
        // structured: no format, a stride the host takes
        if format != DXGI_FORMAT_UNKNOWN || stride > 2048 || !stride.is_multiple_of(4) {
            return false;
        }
        u64::from(stride)
    } else {
        // typed: a format with a size that is not typeless
        let typeless = family(f) == f && family(f + 1) == f;
        match crate::resource::element(f) {
            Some((bytes, 1)) if f != 0 && !typeless && bytes > 0 => bytes,
            _ => return false,
        }
    };
    count > 0
        && first
            .checked_add(u64::from(count))
            .and_then(|end| end.checked_mul(element))
            .is_some_and(|end| end <= width)
}

/// Raw twins ([`raw_twins`]) made since the last frame line, and those of them that
/// do not begin on 16 bytes, as a raw view must ([`move_raw`]), and those of
/// these that could not be moved there (null); counted here with
/// `VICTORY_THREAD_VIEW_COUNTS=0` ([`view_counts`]), read by [`twins_taken`].
static TWINS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// Whether the counters of buffer view makings that only log lines read
/// ([`TWINS`], [`VIEW_MARGINS`]) are counted in the counting thread's own
/// cache line ([`view_counts`]) and summed by the readers (on by default;
/// `VICTORY_THREAD_VIEW_COUNTS=0`: in the atomics all threads share, as
/// before). The lines say the same numbers both ways. Issue #148: ~24,000
/// twins and ~17,500 margins counted a frame at the pool by the recording
/// threads; an add on the shared line took ~200 cycles (a fifth of them 400
/// to 1,600, the line on another core), one on a thread's own line ~13.
fn thread_view_counts() -> bool {
    crate::toggled!("VICTORY_THREAD_VIEW_COUNTS")
}

/// Counters of [`thread_view_counts`]: banks of a cache line pair each, a
/// thread taking one in turn at its first count (past [`view_counts::BANKS`]
/// threads, two share one: their adds stay whole).
mod view_counts {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
    pub(super) const BANKS: usize = 64;
    /// (128 bytes: the line and the one the core fetches with it.)
    #[repr(align(128))]
    struct Bank<const N: usize>([AtomicU64; N]);
    /// `N` counters, a bank of them to a thread.
    pub(super) struct Counts<const N: usize>([Bank<N>; BANKS]);
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local! {
        static MINE: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
    }

    impl<const N: usize> Counts<N> {
        pub(super) const fn new() -> Self {
            Self([const { Bank([const { AtomicU64::new(0) }; N]) }; BANKS])
        }

        /// Counts one at `i` in this thread's bank.
        pub(super) fn add(&self, i: usize) {
            let bank = MINE.with(|mine| {
                if mine.get() == usize::MAX {
                    mine.set(NEXT.fetch_add(1, Relaxed) % BANKS);
                }
                mine.get()
            });
            self.0[bank].0[i].fetch_add(1, Relaxed);
        }

        /// Diagnostics: the threads that took a bank so far (past [`BANKS`],
        /// two threads share one).
        #[cfg(feature = "diagnostics")]
        pub(super) fn taken() -> usize {
            NEXT.load(Relaxed)
        }

        /// The sum of the banks at `i`; taken (left at 0) when `take`.
        pub(super) fn sum(&self, i: usize, take: bool) -> u64 {
            self.0.iter().map(|b| if take { b.0[i].swap(0, Relaxed) } else { b.0[i].load(Relaxed) }).sum()
        }
    }
}

/// [`TWINS`] and [`VIEW_MARGINS`] counted on the counting thread's line.
static THREAD_TWINS: view_counts::Counts<4> = view_counts::Counts::new();
static THREAD_MARGINS: view_counts::Counts<2> = view_counts::Counts::new();

/// Diagnostics: the threads that took a bank of [`view_counts`] so far.
#[cfg(feature = "diagnostics")]
pub(crate) fn view_count_banks_taken() -> usize {
    view_counts::Counts::<4>::taken()
}

/// Counts one at [`TWINS`]`[i]` ([`thread_view_counts`]).
fn count_twin(i: usize) {
    if thread_view_counts() {
        THREAD_TWINS.add(i);
    } else {
        TWINS[i].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// [`TWINS`] since the last call, counted either way.
pub(crate) fn twins_taken() -> [u64; 4] {
    [0, 1, 2, 3].map(|i| TWINS[i].swap(0, std::sync::atomic::Ordering::Relaxed) + THREAD_TWINS.sum(i, true))
}

/// [`VIEW_MARGINS`] since the start, counted either way.
pub(crate) fn view_margins() -> [u64; 2] {
    [0, 1].map(|i| VIEW_MARGINS[i].load(std::sync::atomic::Ordering::Relaxed) + THREAD_MARGINS.sum(i, false))
}

/// Whether raw twins of buffer views that do not begin on 16 bytes begin at
/// the view's own dword (on by default; `VICTORY_TWIN_EXACT=0`: a null view,
/// as before, unless [`move_raw`] can move a staged one). Read once.
///
/// D3D12 asks raw views to begin on 16 bytes; AMD's hardware and RADV read a
/// raw buffer from any dword. Null, such a twin read zeros: the tree culling
/// (`InstanceCulling:CS_Tree_BatchCull`) runs in two dispatches a frame, and
/// the second one's batch list begins right after the first one's 4-byte
/// entries, so in every frame whose split left it off 16 bytes the second
/// dispatch read a list of zeros and its trees were not drawn: whole trees
/// and palms dropped out for single frames while the camera moved (the
/// "Just Like Paradise" title shot, frames 1 and 2 of capture title3; up to
/// 1,000 such twins a frame in play). With the twins exact: 0 flicker frames
/// (run titleTX).
fn twin_exact() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TWIN_EXACT").is_none_or(|v| v != "0"))
}

/// `$e`, timed as op `$op` of [`crate::copystat::atoms`] in diagnostics
/// builds with `VICTORY_CALL_KINDS=1` (issue #148: the shared atomics of a
/// buffer view's making); `$e` alone otherwise.
#[cfg(feature = "diagnostics")]
macro_rules! atom {
    ($op:ident, $e:expr) => {
        crate::copystat::timed(crate::copystat::atoms::$op, || $e)
    };
}
#[cfg(not(feature = "diagnostics"))]
macro_rules! atom {
    ($op:ident, $e:expr) => {
        $e
    };
}

/// Whether the raw twin of a buffer view whose description is the view's own
/// (a raw view, or a structured one made a raw window, that begins on 16
/// bytes and is not cut by its copy's end) is copied from the view just made
/// rather than made a second time (on by default; `VICTORY_TWIN_COPY=0`:
/// made, as before). Same description, same descriptor
/// (`tests::twins_of_raw_views_are_copied_from_the_view`); a copy costs the
/// device less than a making. Issue #148: ~15,400 raw and structured buffer
/// views made anew a frame at the pool, each made twice.
fn twin_copy() -> bool {
    #[cfg(test)]
    if TWIN_COPY_TEST.get().0 {
        return false;
    }
    crate::toggled!("VICTORY_TWIN_COPY")
}

#[cfg(test)]
thread_local! {
    /// [`twin_copy`] off on this thread, and the twins it copied.
    static TWIN_COPY_TEST: std::cell::Cell<(bool, u32)> = const { std::cell::Cell::new((false, 0)) };
}

thread_local! {
    /// This thread's [`ListViews`] slots (start and end, CPU addresses).
    static LIST_VIEWS_SLOTS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// Copies the view just made at `at` to `twin` when `same` (the twin's
/// description is the view's) and [`twin_copy`], if `at` is a slot D3D12
/// copies from: one of a heap the card does not see, this thread's own
/// ([`staged`], [`ListViews`]). False: the caller makes the twin.
fn twin_copied(same: bool, at: D3D12_CPU_DESCRIPTOR_HANDLE, twin: D3D12_CPU_DESCRIPTOR_HANDLE) -> bool {
    let copy = same
        && twin_copy()
        && (staged(false, 0).is_some_and(|s| s.ptr == at.ptr)
            || LIST_VIEWS_SLOTS.with(|s| (s.get().0..s.get().1).contains(&at.ptr)));
    #[cfg(feature = "diagnostics")]
    crate::copystat::view_twin(match (copy, same) {
        (true, _) => crate::copystat::views::TWIN_COPIED,
        (false, true) => crate::copystat::views::TWIN_SAME_MADE,
        (false, false) => crate::copystat::views::TWIN_OTHER,
    });
    let Some(host) = host().filter(|_| copy) else {
        return false;
    };
    // SAFETY: two slots of this thread's in heaps the card does not see.
    unsafe { host.device.CopyDescriptorsSimple(1, twin, at, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };
    #[cfg(test)]
    TWIN_COPY_TEST.with(|t| t.set((t.get().0, t.get().1 + 1)));
    true
}

/// Bytes a buffer view that is not a raw window of a structured one reaches
/// past the last element the title gave it, within its host copy
/// ([`with_margin`]; on by default, `VICTORY_TYPED_VIEW_MARGIN=0`: the
/// title's count, as before). Read once.
///
/// The console does not stop a typed access at the view's last element. The
/// fog's `CS_GenerateRayCoords` (022eb4531da1421b) appends 80 x 46 ray-tile
/// blocks (2x2 groups of tiles: one padding row) to a two-class list of
/// 80 x 45 entries a class, one R32 view of 7200 elements, and the classified
/// reconstructions read them back by group. When every block is one class
/// (open sky), 80 entries land past the view: dropped on the host and read
/// back as zeros, their blocks were never rebuilt and kept the fog and clouds
/// of two frames before: squares in the sky while the camera turns (issue
/// #142; larp #5522, Ortomanic).
const TYPED_VIEW_MARGIN: u64 = 4096;

fn typed_view_margin() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TYPED_VIEW_MARGIN").is_none_or(|v| v != "0"))
}

/// Buffer views given [`TYPED_VIEW_MARGIN`] (widened), and those whose host
/// copy had no room past their last element (left as the title made them);
/// counted here with `VICTORY_THREAD_VIEW_COUNTS=0` ([`view_counts`]), read by
/// [`view_margins`].
static VIEW_MARGINS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Counts one at [`VIEW_MARGINS`]`[i]` ([`thread_view_counts`]).
fn count_margin(i: usize) {
    if thread_view_counts() {
        THREAD_MARGINS.add(i);
    } else {
        VIEW_MARGINS[i].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// `count` elements of `element` bytes from `first`, and up to
/// [`TYPED_VIEW_MARGIN`] bytes more where the copy of `width` bytes has
/// them. A view the host would refuse as it is keeps its count.
fn with_margin(first: u64, count: u32, element: u64, width: u64) -> u32 {
    if element == 0 || count == 0 || !typed_view_margin() {
        return count;
    }
    let end = first.saturating_add(u64::from(count));
    let room = (width / element).saturating_sub(end);
    let more = room.min(TYPED_VIEW_MARGIN / element);
    if more == 0 {
        if end <= width / element {
            atom!(MARGINS_ADD, count_margin(1));
        }
        return count;
    }
    atom!(MARGINS_ADD, count_margin(0));
    count.saturating_add(u32::try_from(more).unwrap_or(0))
}

/// Moves the raw view at `at`, a slot of our heaps the card does not see,
/// which shows `bytes` from `start` on (GPU address), `by` bytes on: for a
/// twin whose view begins between two multiples of 16, where the host makes
/// no raw view. An AMD descriptor of a raw buffer is its address (48 bits),
/// its bytes and flags; only one that says just that is changed, and only
/// where what the handle points at is the descriptor. False: not moved.
pub(crate) fn move_raw(at: D3D12_CPU_DESCRIPTOR_HANDLE, start: u64, bytes: u32, by: u32) -> bool {
    // (Off dwords too, as the typed view it stands for begins there: a view
    // of 16 bit values at an odd one.)
    if by >= bytes {
        return false;
    }
    let mut words = [0u8; 16];
    if !crate::host::read_into(at.ptr as *const u8, &mut words) {
        return false;
    }
    let word = |i: usize| u32::from_le_bytes([words[4 * i], words[4 * i + 1], words[4 * i + 2], words[4 * i + 3]]);
    let address = u64::from(word(0)) | u64::from(word(1)) << 32;
    if address != start || word(2) != bytes || start >> 48 != 0 {
        return false;
    }
    let moved = start + u64::from(by);
    // SAFETY: this thread's own slot (it has slots of its own: the caller
    // asks only for those), read just now.
    unsafe {
        let words = at.ptr as *mut u32;
        words.write(moved as u32);
        words.add(1).write((moved >> 32) as u32);
        words.add(2).write(bytes - by);
    }
    true
}

/// The bytes a buffer view the host takes ([`buffer_view_ok`]) shows as a raw
/// view (first dword, dwords, and the bytes past that dword it begins: a raw
/// view begins on 16 bytes); of a buffer of `width` bytes.
fn twin_window(format: DXGI_FORMAT, first: u64, count: u32, stride: u32, raw: bool, width: u64) -> Option<(u64, u32, u32)> {
    atom!(TWINS_ADD, count_twin(0));
    let element = if raw {
        4
    } else if stride > 0 {
        u64::from(stride)
    } else {
        crate::resource::element(format.0 as u32).map_or(0, |(bytes, _)| bytes)
    };
    let (start, end) = (first * element, ((first + u64::from(count)) * element).next_multiple_of(4));
    let end = end.min(width & !3);
    let from = start & !15;
    if end <= start {
        return None;
    }
    let dwords = u32::try_from((end - from) / 4).ok()?;
    if from != start {
        atom!(TWINS_ADD, count_twin(1));
    }
    Some((from / 4, dwords, (start - from) as u32))
}

fn buffer_srv(
    address: u64,
    len: u64,
    mut desc: D3D12_SHADER_RESOURCE_VIEW_DESC,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
    twin: Option<D3D12_CPU_DESCRIPTOR_HANDLE>,
) -> Option<Kept> {
    #[cfg(feature = "diagnostics")]
    let started = crate::copystat::atoms_on().then(|| {
        crate::shadow::view_find(true);
        crate::copystat::tsc()
    });
    let found = crate::shadow::find(address, len);
    #[cfg(feature = "diagnostics")]
    if let Some(started) = started {
        views_diag::found_time(started);
    }
    let mut shadow = found?;
    let mut offset = shadow.offset(address);
    let unit = element_size(&desc);
    // SAFETY: a buffer view's union member.
    let own = unsafe { &mut desc.Anonymous.Buffer };
    let start = address + own.FirstElement * unit;
    let kind = (own.StructureByteStride, own.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0, desc.Format.0 as u32);
    let home = view_home(atom!(ARC_CLONE, shadow.clone()), start, u64::from(own.NumElements) * unit, kind);
    if !std::sync::Arc::ptr_eq(&home, &shadow) {
        // Its own bytes: it begins where they do.
        let before = std::mem::replace(&mut shadow, home);
        atom!(ARC_DROP, drop(before));
        offset = 0;
        own.FirstElement = 0;
    } else {
        atom!(ARC_DROP, drop(home));
    }
    // A structured view as a raw view of the same bytes (see `raw_window`).
    // SAFETY: a buffer view's union member.
    let structured = unsafe { desc.Anonymous.Buffer };
    let window = (desc.Format == DXGI_FORMAT_UNKNOWN)
        .then(|| raw_window(offset, structured.FirstElement, structured.NumElements, structured.StructureByteStride))
        .flatten();
    if let Some((first, count)) = window {
        desc.Format = DXGI_FORMAT_R32_TYPELESS;
        desc.Anonymous.Buffer = D3D12_BUFFER_SRV {
            FirstElement: first,
            NumElements: count,
            StructureByteStride: 0,
            Flags: D3D12_BUFFER_SRV_FLAG_RAW,
        };
    }
    let element = element_size(&desc);
    // SAFETY: a buffer view's union member.
    let buffer = unsafe { &mut desc.Anonymous.Buffer };
    if window.is_none() {
        if element == 0 || offset % element != 0 {
            once!(
                offset,
                element,
                "buffer view not on an element of its host copy"
            );
            return None;
        }
        buffer.FirstElement += offset / element;
    }
    let width = shadow.width();
    if window.is_none() {
        buffer.NumElements = with_margin(buffer.FirstElement, buffer.NumElements, element, width);
    }
    let (first, count, stride) = (buffer.FirstElement, buffer.NumElements, buffer.StructureByteStride);
    let raw = buffer.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0;
    if !buffer_view_ok(desc.Format, first, count, stride, raw, width) {
        REFUSED_VIEWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        once!(
            format = desc.Format.0,
            first,
            count,
            stride,
            raw,
            width,
            "buffer view the host would refuse left null"
        );
        return None;
    }
    // The console has no component mapping; one the host does not know is the default's.
    if desc.Shader4ComponentMapping != D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING {
        desc.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
    }
    let host = host()?;
    #[cfg(feature = "diagnostics")]
    let device_clock = crate::copystat::lap_clock();
    // SAFETY: a live buffer and a slot of our heap.
    unsafe {
        host.device
            .CreateShaderResourceView(&shadow.buffer, Some(&desc), at)
    };
    if let Some(twin) = twin {
        let window = twin_window(desc.Format, first, count, stride, raw, width);
        if let Some((first, count, by)) = window {
            // SAFETY: a buffer view's union member.
            let main = (desc.Format, unsafe { desc.Anonymous.Buffer });
            desc.Format = DXGI_FORMAT_R32_TYPELESS;
            desc.Anonymous.Buffer = D3D12_BUFFER_SRV {
                FirstElement: first,
                NumElements: count,
                StructureByteStride: 0,
                Flags: D3D12_BUFFER_SRV_FLAG_RAW,
            };
            // SAFETY: as above.
            let same = by == 0 && main == (desc.Format, unsafe { desc.Anonymous.Buffer });
            // SAFETY: a live buffer and a slot of our heap.
            let start = unsafe {
                if !twin_copied(same, at, twin) {
                    host.device
                        .CreateShaderResourceView(&shadow.buffer, Some(&desc), twin);
                }
                shadow.buffer.GetGPUVirtualAddress() + first * 4
            };
            if by > 0 && twin_exact() {
                // The raw twin from the view's own first dword (on 4 bytes, not
                // 16), not a null view ([`twin_exact`]).
                count_twin(3);
                desc.Anonymous.Buffer.FirstElement = first + u64::from(by / 4);
                desc.Anonymous.Buffer.NumElements = count - by / 4;
                // SAFETY: a live buffer and a slot of our heap.
                unsafe { host.device.CreateShaderResourceView(&shadow.buffer, Some(&desc), twin) };
            } else if by > 0 && !(staged(false, 1).is_some_and(|s| s.ptr == twin.ptr) && move_raw(twin, start, count.saturating_mul(4), by)) {
                count_twin(2);
                null_buffer_view(twin);
            }
        } else {
            null_buffer_view(twin);
        }
    }
    #[cfg(feature = "diagnostics")]
    views_diag::device_time(device_clock);
    let kept = atom!(ADDREF, shadow.buffer.clone());
    atom!(ARC_DROP, drop(shadow));
    Some(Some(kept))
}

/// An unordered access view of title buffer memory at `address` (`len`
/// bytes) on its host copy, as [`buffer_srv`]; false if the copy cannot be
/// written by shaders (upload memory).
/// shortcut: what shaders write stays in the host copy; title memory (and
/// so the CPU, and copies run on the CPU) does not see it.
fn buffer_uav(
    address: u64,
    len: u64,
    mut desc: D3D12_UNORDERED_ACCESS_VIEW_DESC,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
    twin: Option<D3D12_CPU_DESCRIPTOR_HANDLE>,
) -> Option<Kept> {
    #[cfg(feature = "diagnostics")]
    let started = crate::copystat::atoms_on().then(|| {
        crate::shadow::view_find(true);
        crate::copystat::tsc()
    });
    let found = crate::shadow::find(address, len);
    #[cfg(feature = "diagnostics")]
    if let Some(started) = started {
        views_diag::found_time(started);
    }
    let mut shadow = found?;
    let unit = {
        // SAFETY: a buffer view's union member.
        let b = unsafe { desc.Anonymous.Buffer };
        if b.StructureByteStride > 0 {
            u64::from(b.StructureByteStride)
        } else if b.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0 {
            4
        } else {
            crate::resource::element(desc.Format.0 as u32).map_or(0, |(bytes, _)| bytes)
        }
    };
    // SAFETY: a buffer view's union member.
    let own = unsafe { &mut desc.Anonymous.Buffer };
    let start = address + own.FirstElement * unit;
    let kind = (own.StructureByteStride, own.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0, desc.Format.0 as u32);
    let home = view_home(atom!(ARC_CLONE, shadow.clone()), start, u64::from(own.NumElements) * unit, kind);
    let mut address = address;
    if !std::sync::Arc::ptr_eq(&home, &shadow) {
        // Its own bytes: it begins where they do.
        let before = std::mem::replace(&mut shadow, home);
        atom!(ARC_DROP, drop(before));
        address = start;
        own.FirstElement = 0;
    } else {
        atom!(ARC_DROP, drop(home));
    }
    // SAFETY: a live buffer.
    let flags = unsafe { shadow.buffer.GetDesc() }.Flags;
    if flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 == 0 {
        once!("unordered access to a buffer whose host copy shaders cannot write");
        return None;
    }
    // SAFETY: a buffer view's union member.
    let buffer = unsafe { &mut desc.Anonymous.Buffer };
    let element = if buffer.StructureByteStride > 0 {
        u64::from(buffer.StructureByteStride)
    } else if buffer.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0 {
        4
    } else {
        crate::resource::element(desc.Format.0 as u32).map_or(0, |(bytes, _)| bytes)
    };
    let offset = shadow.offset(address);
    // A structured view as a raw view of the same bytes (see `raw_window`).
    let window = (desc.Format == DXGI_FORMAT_UNKNOWN)
        .then(|| raw_window(offset, buffer.FirstElement, buffer.NumElements, buffer.StructureByteStride))
        .flatten();
    if let Some((first, count)) = window {
        buffer.FirstElement = first;
        buffer.NumElements = count;
        buffer.StructureByteStride = 0;
        buffer.Flags = D3D12_BUFFER_UAV_FLAG_RAW;
    } else {
        if element == 0 || offset % element != 0 {
            once!(offset, element, "unordered buffer view not on an element of its host copy");
            return None;
        }
        buffer.FirstElement += offset / element;
    }
    buffer.CounterOffsetInBytes = 0;
    // SAFETY: a live buffer.
    let width = unsafe { shadow.buffer.GetDesc() }.Width;
    if window.is_none() {
        buffer.NumElements = with_margin(buffer.FirstElement, buffer.NumElements, element, width);
    }
    let (first, count, stride) = (buffer.FirstElement, buffer.NumElements, buffer.StructureByteStride);
    let raw = buffer.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0;
    if window.is_some() {
        // (Left out at first: every structured unordered access view was then
        // refused by `buffer_view_ok` and left null, runs 15 and 16.)
        desc.Format = DXGI_FORMAT_R32_TYPELESS;
    }
    if !buffer_view_ok(desc.Format, first, count, stride, raw, width) {
        REFUSED_VIEWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        once!(
            format = desc.Format.0,
            first,
            count,
            stride,
            raw,
            width,
            "unordered buffer view the host would refuse left null"
        );
        return None;
    }
    let host = host()?;
    #[cfg(feature = "diagnostics")]
    let device_clock = crate::copystat::lap_clock();
    // SAFETY: a live buffer and a slot of our heap.
    unsafe {
        host.device
            .CreateUnorderedAccessView(&shadow.buffer, None::<&ID3D12Resource>, Some(&desc), at)
    };
    if let Some(twin) = twin {
        let window = twin_window(desc.Format, first, count, stride, raw, width);
        if let Some((first, count, by)) = window {
            // SAFETY: a buffer view's union member.
            let main = (desc.Format, unsafe { desc.Anonymous.Buffer });
            desc.Format = DXGI_FORMAT_R32_TYPELESS;
            desc.Anonymous.Buffer = D3D12_BUFFER_UAV {
                FirstElement: first,
                NumElements: count,
                StructureByteStride: 0,
                CounterOffsetInBytes: 0,
                Flags: D3D12_BUFFER_UAV_FLAG_RAW,
            };
            // SAFETY: as above.
            let same = by == 0 && main == (desc.Format, unsafe { desc.Anonymous.Buffer });
            // SAFETY: a live buffer and a slot of our heap.
            let start = unsafe {
                if !twin_copied(same, at, twin) {
                    host.device
                        .CreateUnorderedAccessView(&shadow.buffer, None::<&ID3D12Resource>, Some(&desc), twin);
                }
                shadow.buffer.GetGPUVirtualAddress() + first * 4
            };
            if by > 0 && twin_exact() {
                // The raw twin from the view's own first dword (on 4 bytes, not
                // 16), not a null view ([`twin_exact`]).
                count_twin(3);
                desc.Anonymous.Buffer.FirstElement = first + u64::from(by / 4);
                desc.Anonymous.Buffer.NumElements = count - by / 4;
                // SAFETY: a live buffer and a slot of our heap.
                unsafe { host.device.CreateUnorderedAccessView(&shadow.buffer, None::<&ID3D12Resource>, Some(&desc), twin) };
            } else if by > 0 && !(staged(false, 1).is_some_and(|s| s.ptr == twin.ptr) && move_raw(twin, start, count.saturating_mul(4), by)) {
                count_twin(2);
                null_buffer_view(twin);
            }
        } else {
            null_buffer_view(twin);
        }
    }
    #[cfg(feature = "diagnostics")]
    views_diag::device_time(device_clock);
    let kept = atom!(ADDREF, shadow.buffer.clone());
    atom!(ARC_DROP, drop(shadow));
    Some(Some(kept))
}

/// Whether the host can make a shader (or unordered access) view of
/// `texture` in `format` (none: the texture's own). The console allows any
/// view; the host refuses (and removes the device for) views without the
/// resource's permission, of typed depth, and in another format than a
/// typed resource's. A view of a typed texture in another format of its
/// family takes the texture's format.
/// shortcut: such a view (sRGB of UNORM, say) reads without its
/// conversion; cast with castable formats if colors come out wrong.
fn fits(texture: &ID3D12Resource, mut format: Option<&mut DXGI_FORMAT>, unordered: bool) -> bool {
    use crate::resource::{DEPTH_FORMATS, family};
    // SAFETY: a live resource.
    let d = unsafe { texture.GetDesc() };
    let allowed = if unordered {
        d.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 != 0
    } else {
        d.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 == 0
    };
    let own = d.Format.0 as u32;
    if !allowed || DEPTH_FORMATS.iter().any(|&(typed, _)| typed == own) {
        if unordered {
            crate::resource::DEPTH_UNORDERED[3].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        once!(
            unordered,
            format = own,
            flags = d.Flags.0,
            "view the host does not allow"
        );
        return false;
    }
    // Every family has more than one format, its typeless one first.
    let typeless = family(own) == own && family(own + 1) == own;
    if let Some(format) = format.as_deref_mut()
        && unordered
        && let Some(&(_, linear)) = crate::resource::SRGB
            .iter()
            .find(|&&(s, _)| s == format.0 as u32)
    {
        format.0 = linear as i32;
    }
    let view = format.as_ref().map_or(0, |f| f.0 as u32);
    if view == 0 {
        return !typeless;
    }
    // A host texture made castable to the view's format: the view keeps the
    // format the title gave it (`VICTORY_ALIAS_SHARE=1`,
    // `crate::resource::alias_share`; never true with it off).
    if view != own && crate::resource::castable_to(own, view, unordered) && crate::resource::is_castable(texture) {
        return true;
    }
    // A view of a target whose format the host refuses, in the title's
    // format: in the stand-in the host copy has.
    if view != own && crate::resource::target_format(view) == own {
        if let Some(format) = format {
            *format = d.Format;
        }
        return true;
    }
    if family(view) != family(own) {
        once!(view, own, "view format of another family");
        return false;
    }
    if let Some(format) = format
        && !typeless
    {
        *format = d.Format;
    }
    true
}

/// The title's unordered access view of a depth texture, as a view of the
/// texture's colour twin `twin` ([`crate::resource::Twin`]): the same mip
/// and slices, in the colour format of the twin's family for a depth or
/// typeless format (R16_UNORM for 16-bit depth, R32_FLOAT for 32-bit; the
/// bits are the same). Without a description: mip 0 of every slice.
/// The twin of a stencil plane (R8) stands for the views of that plane
/// only, which become R8_UINT views of its one plane; `None` for a view of
/// the depth plane, which the twin does not stand for. The depth plane has
/// a twin of its own, viewed as a depth texture's without stencil: a view
/// in the format of the depth plane of a depth-stencil format (21, 46)
/// takes the twin's colour format too.
fn twin_uav(
    twin: &ID3D12Resource,
    desc: Option<&D3D12_UNORDERED_ACCESS_VIEW_DESC>,
) -> Option<D3D12_UNORDERED_ACCESS_VIEW_DESC> {
    // SAFETY: a live resource.
    let d = unsafe { twin.GetDesc() };
    let mut desc = desc.cloned().unwrap_or_else(|| {
        let mut all = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        if d.DepthOrArraySize > 1 {
            all.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2DARRAY;
            all.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_UAV {
                ArraySize: u32::from(d.DepthOrArraySize),
                ..Default::default()
            };
        }
        all
    });
    // A stencil plane's twin (R8 typeless, 60): the title's view is of the
    // stencil plane if it names plane 1 or a stencil view format (22, 47).
    if d.Format.0 == 60 {
        let mut plane = 0;
        match desc.ViewDimension {
            D3D12_UAV_DIMENSION_TEXTURE2D => {
                // SAFETY: the member the dimension names.
                let mut view = unsafe { desc.Anonymous.Texture2D };
                plane = std::mem::take(&mut view.PlaneSlice);
                desc.Anonymous.Texture2D = view;
            }
            D3D12_UAV_DIMENSION_TEXTURE2DARRAY => {
                // SAFETY: the member the dimension names.
                let mut view = unsafe { desc.Anonymous.Texture2DArray };
                plane = std::mem::take(&mut view.PlaneSlice);
                desc.Anonymous.Texture2DArray = view;
            }
            _ => {}
        }
        if plane != 1 && !matches!(desc.Format.0, 22 | 47) {
            return None;
        }
        desc.Format.0 = 62;
        return Some(desc);
    }
    // None, typeless and depth formats (R16: 0, 53, 55; R32: 0, 39, 40),
    // and those of a depth-stencil format's depth plane (19 to 21, 44 to
    // 46), for the twin of such a plane.
    desc.Format.0 = match (desc.Format.0, d.Format.0) {
        (0 | 53 | 55 | 19..=21 | 44..=46, 53) => 56,
        (0 | 39 | 40 | 19..=21 | 44..=46, 39) => 41,
        (other, _) => other,
    };
    Some(desc)
}

/// The bytes of the host's constant buffer view for a title's of `size`:
/// whole 256s, and at most the 64 KiB a shader can index. The host removes
/// the device for a larger view, and the title's heap holds such sizes in
/// slots it does not use.
fn constant_bytes(size: u32) -> u32 {
    const LARGEST: u32 = 64 << 10;
    size.min(LARGEST).next_multiple_of(256)
}

/// Renderer port 5 ([`crate::port_cbv`]): the constant buffer of `size` bytes
/// at `gpu` of `buffer` as a constant buffer view at `at` where it can be (on
/// 256 bytes; else a null one) and a raw view of its bytes at `twin`, which
/// translated shaders read. `false` (nothing made): not on 16 bytes.
fn constant_twinned(
    buffer: &ID3D12Resource,
    gpu: u64,
    size: u32,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
    twin: Option<D3D12_CPU_DESCRIPTOR_HANDLE>,
) -> bool {
    let Some(host) = host() else { return false };
    // SAFETY: a live buffer.
    let (base, width) = unsafe { (buffer.GetGPUVirtualAddress(), buffer.GetDesc().Width) };
    let Some(offset) = gpu.checked_sub(base).filter(|&o| o < width && crate::port_cbv::raw_ok(o)) else {
        return false;
    };
    let room = width - offset;
    let cbv = if gpu.is_multiple_of(256) && room >= 256 {
        D3D12_CONSTANT_BUFFER_VIEW_DESC {
            BufferLocation: gpu,
            SizeInBytes: constant_bytes(size).min((room & !255) as u32),
        }
    } else {
        D3D12_CONSTANT_BUFFER_VIEW_DESC::default()
    };
    let bytes = u64::from(constant_bytes(size)).min(room) & !3;
    // SAFETY: slots of our heaps; the ranges lie in the live buffer.
    unsafe {
        host.device.CreateConstantBufferView(Some(&cbv), at);
        if let Some(twin) = twin {
            let raw = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV {
                        FirstElement: offset / 4,
                        NumElements: (bytes / 4) as u32,
                        StructureByteStride: 0,
                        Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                    },
                },
            };
            if bytes == 0 {
                null_buffer_view(twin);
            } else {
                host.device.CreateShaderResourceView(buffer, Some(&raw), twin);
            }
            crate::port_cbv::twinned();
        }
    }
    true
}

/// Makes the host descriptor for `view` at `at`, a slot of a sampler heap
/// if `sampler_heap`: the host resource it views, or `None` if it cannot.
fn make(view: &View, at: D3D12_CPU_DESCRIPTOR_HANDLE, sampler_heap: bool) -> Option<Kept> {
    make_twinned(view, at, None, sampler_heap)
}

/// A sampler record the title left in a slot of a view heap (a slot reused
/// without being written again): making it would write a sampler where the
/// card reads an image or buffer descriptor (lobomfz/VIctory-xmem #668, from
/// gamingwithhomie/larp #665, a device removal in the AMD driver). True,
/// and said, when `view` is one; the caller makes the slot a null view.
fn sampler_in_view_heap(view: &View, sampler_heap: bool) -> bool {
    if sampler_heap || !matches!(view, View::Sampler(_) | View::ConsoleSampler(_)) {
        return false;
    }
    static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seen = SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if seen <= 16 || seen.is_power_of_two() {
        tracing::warn!(seen, "skipping a sampler record left in a view heap: a null view in its place");
    }
    true
}

/// [`make`]; `twin`: where the raw twin of a buffer view goes
/// ([`raw_twins`]; a constant buffer's is the same view again, other views
/// have none).
fn make_twinned(
    view: &View,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
    twin: Option<D3D12_CPU_DESCRIPTOR_HANDLE>,
    sampler_heap: bool,
) -> Option<Kept> {
    if sampler_in_view_heap(view, sampler_heap) {
        return None;
    }
    let host = host()?;
    let device = &host.device;
    match view {
        &View::Constant(address, size) => {
            // A null view (`create_cbv` without a description): no host copy
            // to look for at 0, the caller makes the null view.
            if address == 0 || size == 0 {
                return None;
            }
            let shadow = crate::shadow::find(address, u64::from(size))?;
            let gpu = shadow.gpu(address);
            if crate::port_cbv::on() {
                // Renderer port 5: shaders read constant buffers as raw bytes
                // through the twin; a constant buffer view there would be read
                // raw, with no end on AMD.
                return constant_twinned(&shadow.buffer, gpu, size, at, twin).then(|| Some(shadow.buffer.clone()));
            }
            if gpu % 256 != 0 {
                once!(
                    address = format_args!("{address:#x}"),
                    "constant buffer not 256-byte aligned on the host"
                );
                return None;
            }
            let desc = D3D12_CONSTANT_BUFFER_VIEW_DESC {
                BufferLocation: gpu,
                SizeInBytes: constant_bytes(size),
            };
            // SAFETY: slots of our heap; the range lies in the host copy.
            unsafe {
                device.CreateConstantBufferView(Some(&desc), at);
                if let Some(twin) = twin {
                    device.CreateConstantBufferView(Some(&desc), twin);
                }
            }
            Some(Some(shadow.buffer.clone()))
        }
        View::Shader(resource, desc) => {
            let resource = *resource as crate::object::This;
            // Fast-path buffer SRVs (`D3D12_SRV_DIMENSION_BUFFER == 1`) directly
            // without a wasted `resource::host_copy` lookup.
            if let Some(d) = desc
                && d[1] == 1
            {
                let (data, len) = crate::resource::buffer_bytes(resource)?;
                return buffer_srv(data as u64, len, srv_desc(d), at, twin);
            }
            if let Some(copy) = crate::resource::host_copy(resource) {
                let texture = &copy.texture;
                // The title's views of textures with a stencil plane, as it
                // describes them (format, dimension, component mapping, a
                // pad, then first level, levels, plane): each distinct one
                // once. They say how its shaders read the stencil plane
                // (the lighting takes each pixel's material class and its
                // "inside a room" bit from it).
                #[cfg(feature = "diagnostics")]
                {
                    // SAFETY: a live resource.
                    let own = unsafe { texture.GetDesc() }.Format.0;
                    if matches!(own, 19..=22 | 44..=47) {
                        static SEEN: Mutex<Vec<(i32, Option<[u32; 10]>)>> = Mutex::new(Vec::new());
                        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
                        if seen.len() < 64 && !seen.contains(&(own, *desc)) {
                            seen.push((own, *desc));
                            tracing::info!(
                                ?resource,
                                texture_format = own,
                                view = ?desc,
                                "shader view of a depth-stencil texture"
                            );
                        }
                    }
                }
                let mut desc = desc.as_ref().map(srv_desc);
                // The title's view without a description, of a texture whose
                // host copy is another's castable one (`VICTORY_ALIAS_SHARE`):
                // the whole texture in this texture's format, not the copy's.
                if desc.is_none() {
                    desc = crate::resource::shared_whole_view(resource, texture);
                }
                if !fits(texture, desc.as_mut().map(|d| &mut d.Format), false) {
                    return None;
                }
                // Levels on demand (`crate::tiles`): a texture made level by
                // level is shown from the first level that is the title's
                // and has memory, if the title's view starts before it (a
                // level without memory reads zeros: a black texture). The
                // title's own view mostly starts there already.
                if let Some(first) = crate::resource::first_shown(resource)
                    && first > 0
                {
                    // SAFETY: a live resource.
                    let own = unsafe { texture.GetDesc() };
                    // The texture's own view (the title gave none): all of it.
                    let whole = D3D12_SHADER_RESOURCE_VIEW_DESC {
                        Format: own.Format,
                        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                        Shader4ComponentMapping: 5768,
                        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                            Texture2D: D3D12_TEX2D_SRV {
                                MostDetailedMip: 0,
                                MipLevels: u32::MAX,
                                PlaneSlice: 0,
                                ResourceMinLODClamp: 0.0,
                            },
                        },
                    };
                    crate::tiles::show_from(desc.get_or_insert(whole), first, u32::from(own.MipLevels));
                }
                // `VICTORY_FILLED_LEVELS` (`crate::texture::filled_on`): a
                // texture whose last upload lacked the bytes of its finer
                // levels (zeros: black) is shown from the first level from
                // which all were there, in title levels, before the view is
                // moved to the host copy's own (`from_base`). Of 2D views and
                // 2D array views (tyr0nsur/Darner 09a8468e; issue #134).
                let filled = copy.filled_from.load(std::sync::atomic::Ordering::Relaxed);
                if filled > 0 && copy.tiled.is_none() && crate::texture::filled_on() {
                    // SAFETY: a live resource.
                    let own = unsafe { texture.GetDesc() };
                    let one_2d = own.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && own.DepthOrArraySize == 1;
                    if desc.is_none() && one_2d {
                        desc = Some(D3D12_SHADER_RESOURCE_VIEW_DESC {
                            Format: own.Format,
                            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                            Shader4ComponentMapping: 5768,
                            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                                Texture2D: D3D12_TEX2D_SRV {
                                    MostDetailedMip: copy.base,
                                    MipLevels: u32::MAX,
                                    PlaneSlice: 0,
                                    ResourceMinLODClamp: 0.0,
                                },
                            },
                        });
                    }
                    if let Some(desc) = &mut desc {
                        crate::tiles::show_from(desc, filled, copy.base + u32::from(own.MipLevels));
                    }
                }
                if copy.base > 0
                    && let Some(desc) = &mut desc
                {
                    // SAFETY: a live resource.
                    let own_mips = u32::from(unsafe { texture.GetDesc() }.MipLevels);
                    from_base(desc, copy.base, own_mips);
                }
                // Made whole from the store: all its levels.
                let prefilled = copy.prefilled.load(std::sync::atomic::Ordering::Relaxed);
                if prefilled > 0
                    && let Some(desc) = &mut desc
                {
                    show_prefilled(desc, prefilled);
                }
                // SAFETY: a live texture and a slot of our heap.
                unsafe {
                    device.CreateShaderResourceView(
                        texture,
                        desc.as_ref().map(std::ptr::from_ref),
                        at,
                    )
                };
                Some(Some(texture.clone()))
            } else if let (Some((data, len)), Some(desc)) =
                (crate::resource::buffer_bytes(resource), desc)
            {
                buffer_srv(data as u64, len, srv_desc(desc), at, twin)
            } else if let Some(desc) = desc
                && desc[1] == D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE.0 as u32
                && crate::hwrt::active()
            {
                // Hardware ray tracing: the host top level built at the title
                // address the view names (an empty one of ours until then).
                let console_tlas_va = u64::from(desc[4]) | u64::from(desc[5]) << 32;
                if let Some((host_va, kept)) = crate::hwrt::tlas_for_descriptor(console_tlas_va) {
                    let host_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                        Format: DXGI_FORMAT_UNKNOWN,
                        ViewDimension: D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE,
                        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                            RaytracingAccelerationStructure: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_SRV {
                                Location: host_va,
                            },
                        },
                    };
                    // SAFETY: a slot of our heap and a live host structure's address.
                    unsafe { device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&host_desc), at) };
                    Some(Some(kept))
                } else {
                    None
                }
            } else {
                None
            }
        }
        View::Unordered(resource, _counter, desc) => {
            let resource = *resource as crate::object::This;
            // Fast-path buffer UAVs (`D3D12_UAV_DIMENSION_BUFFER == 1`) directly
            // without a wasted `resource::host_resource` lookup.
            if let Some(d) = desc
                && d[1] == 1
            {
                let (data, len) = crate::resource::buffer_bytes(resource)?;
                return buffer_uav(data as u64, len, uav_desc(d), at, twin);
            }
            let Some(texture) = crate::resource::host_resource(resource) else {
                return match (crate::resource::buffer_bytes(resource), desc) {
                    (Some((data, len)), Some(desc)) => {
                        buffer_uav(data as u64, len, uav_desc(desc), at, twin)
                    }
                    _ => None,
                };
            };
            // The first such views of depth textures are logged as the
            // title describes them (format, dimension, then mip, slices and
            // plane): they say which planes shaders write, and as what.
            if crate::resource::depth_and_unordered(resource) {
                static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                if LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 512 {
                    tracing::info!(
                        ?resource,
                        view = ?desc,
                        "unordered access view of a depth texture"
                    );
                }
            }
            let mut desc = desc.as_ref().map(uav_desc);
            // A depth texture's unordered access is its colour twin's: the
            // host gives a depth texture none.
            let twin = crate::resource::twin_resource(resource)
                .and_then(|twin| Some((twin, twin_uav(twin, desc.as_ref())?)))
                // A view of the depth plane of a texture with a stencil
                // plane: of that plane's own twin.
                .or_else(|| {
                    let twin = crate::resource::twin_plane_resource(resource)?;
                    Some((twin, twin_uav(twin, desc.as_ref())?))
                });
            let texture = match twin {
                Some((twin, view)) => {
                    desc = Some(view);
                    twin
                }
                None => texture,
            };
            if !fits(texture, desc.as_mut().map(|d| &mut d.Format), true) {
                return None;
            }
            // SAFETY: a live texture and a slot of our heap.
            unsafe {
                device.CreateUnorderedAccessView(
                    texture,
                    None::<&ID3D12Resource>,
                    desc.as_ref().map(std::ptr::from_ref),
                    at,
                )
            };
            Some(Some(texture.clone()))
        }
        View::Sampler(words) => {
            // SAFETY: 13 words in the host's layout.
            let desc = unsafe {
                std::ptr::from_ref(words)
                    .cast::<D3D12_SAMPLER_DESC>()
                    .read_unaligned()
            };
            // SAFETY: a slot of our sampler heap.
            unsafe { device.CreateSampler(&desc, at) };
            Some(None)
        }
        View::ConsoleSampler(words) => {
            let desc = crate::sampler::console(words, host.aniso_point_mip());
            // SAFETY: a slot of our sampler heap.
            unsafe { device.CreateSampler(&desc, at) };
            Some(None)
        }
        View::Placed(unordered, resource, desc) => {
            if let Some(view) = placed_texture(view) {
                return make(&view, at, sampler_heap);
            }
            const BUFFER: u32 = 1;
            if resource[0] != BUFFER {
                // shortcut: unordered access to a texture the title placed
                // itself is not mirrored; give it a resource as shader
                // views of such textures get when a dispatch writes one.
                // Each texture is said once (the first 64), with how many times
                // such a view was asked for so far: what shaders write through
                // them is lost.
                static SAID: Mutex<std::collections::BTreeSet<u64>> = Mutex::new(std::collections::BTreeSet::new());
                static TIMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let times = TIMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                let at = u64::from(desc[10]) | u64::from(desc[11]) << 32;
                let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
                if (said.len() < 64 && said.insert(at)) || times.is_power_of_two() {
                    tracing::warn!(
                        address = format_args!("{at:#x}"),
                        times,
                        "placed unordered texture view not mirrored (null: writes through it are lost): resource {resource:?}, view {:?}",
                        &desc[..10]
                    );
                }
                return None;
            }
            // The resource description's width, after the alignment.
            let len = u64::from(resource[4]) | u64::from(resource[5]) << 32;
            let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
            let words: &[u32; 10] = desc[..10].try_into().unwrap_or(&[0; 10]);
            // An empty title buffer: nothing to view, and no host copy to
            // look for (#70: such views were in flight at device removals).
            if len == 0 {
                return None;
            }
            if *unordered {
                buffer_uav(address, len, uav_desc(words), at, twin)
            } else {
                buffer_srv(address, len, srv_desc(words), at, twin)
            }
        }
    }
}

/// The view `desc` of a host copy whose levels below `levels` the store
/// filled (`crate::texstore`): from level 0, if it showed from one of them.
fn show_prefilled(desc: &mut D3D12_SHADER_RESOURCE_VIEW_DESC, levels: u32) {
    if desc.ViewDimension != D3D12_SRV_DIMENSION_TEXTURE2D {
        return;
    }
    // SAFETY: the member its dimension says.
    let t = unsafe { &mut desc.Anonymous.Texture2D };
    if t.MostDetailedMip == 0 || t.MostDetailedMip > levels {
        return;
    }
    if t.MipLevels != u32::MAX {
        t.MipLevels += t.MostDetailedMip;
    }
    t.MostDetailedMip = 0;
    t.ResourceMinLODClamp = 0.0;
}

/// The view `desc` of a texture, of a host copy of its levels from `base`
/// on (`crate::resource::held_only`). What it shows of larger ones, if any,
/// is left out.
fn from_base(desc: &mut D3D12_SHADER_RESOURCE_VIEW_DESC, base: u32, own_mips: u32) {
    let clamp_mips = |most: &mut u32, levels: &mut u32, lod: &mut f32| {
        let lost = base.saturating_sub(*most);
        *most = most.saturating_sub(base);
        if own_mips > 0 {
            *most = (*most).min(own_mips - 1);
        }
        if *levels != u32::MAX {
            *levels = levels.saturating_sub(lost).max(1);
            if own_mips > 0 {
                *levels = (*levels).min(own_mips.saturating_sub(*most)).max(1);
            }
        }
        *lod = (*lod - base as f32).max(0.0);
    };
    match desc.ViewDimension {
        D3D12_SRV_DIMENSION_TEXTURE2D => {
            // SAFETY: the member its dimension says.
            let t = unsafe { &mut desc.Anonymous.Texture2D };
            clamp_mips(&mut t.MostDetailedMip, &mut t.MipLevels, &mut t.ResourceMinLODClamp);
        }
        D3D12_SRV_DIMENSION_TEXTURE2DARRAY => {
            // SAFETY: the member its dimension says.
            let t = unsafe { &mut desc.Anonymous.Texture2DArray };
            clamp_mips(&mut t.MostDetailedMip, &mut t.MipLevels, &mut t.ResourceMinLODClamp);
        }
        _ => {}
    }
}

/// Writes of a slot with another view of the placed texture it showed,
/// since the start: the slot kept showing the old view.
pub(crate) static KEPT_VIEWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether a slot written with another view of the placed texture it
/// shows keeps showing the old one until the new is made;
/// `VICTORY_KEEP_VIEWS=0` makes it null at once, as before.
fn keep_views() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_KEEP_VIEWS").is_none_or(|v| v != "0"))
}

/// What the texture view a slot is written with has to do with the one it
/// shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kin {
    /// A view of the same placed texture ([`same_placed_texture`]).
    Same,
    /// A texture of the same description placed elsewhere (moved, or one of
    /// its kind).
    Moved,
    /// One of the same format and shape in another size: the same texture
    /// with more or fewer levels, as a title streams it.
    Sized,
    /// A view of the same dimension, of another texture.
    Other,
    /// A view no shader that reads the one can read.
    None,
}

impl Kin {
    /// Whether the slot goes on showing what it shows, by [`keep_shown`].
    fn kept(self, keep: u8) -> bool {
        match self {
            Kin::Same => true,
            Kin::Moved | Kin::Sized => keep >= 1,
            Kin::Other => keep >= 2,
            Kin::None => false,
        }
    }
}

/// [`Kin`] of the view `old`, which a slot shows, and `new`.
fn kin(old: &View, new: &View) -> Kin {
    if same_placed_texture(old, new) {
        return Kin::Same;
    }
    if let (View::Placed(false, a, from), View::Placed(false, b, to)) = (old, new) {
        if a[0] == 1 || b[0] == 1 || from[1] != to[1] {
            return Kin::None;
        }
        // (Width, 64 bits, height, depth and levels, format: words 4 to 8.)
        if a[0] == b[0] && a[2..13] == b[2..13] {
            return Kin::Moved;
        }
        let (wide, high) = ([a[4], b[4]].map(u64::from), [a[6], b[6]].map(u64::from));
        return if from[0] == to[0] && a[0] == b[0] && wide[0] * high[1] == wide[1] * high[0] {
            Kin::Sized
        } else {
            Kin::Other
        };
    }
    let dimension = |view: &View| match view {
        View::Placed(false, resource, desc) if resource[0] != 1 => desc[1],
        View::Shader(r, Some(desc)) if crate::resource::buffer_bytes(*r as crate::object::This).is_none() => desc[1],
        _ => 0,
    };
    match (dimension(old), dimension(new)) {
        (0, _) | (_, 0) => Kin::None,
        (a, b) if a == b => Kin::Other,
        _ => Kin::None,
    }
}

/// Whether a slot that is written with a view of another texture goes on
/// showing the one it shows until the new one is made and its upload has run
/// (`VICTORY_KEEP_SHOWN`): 0: never, it reads as zeros, then as the neutral
/// texture; 1: one of the same kind in another place or size; 2: any of the
/// same dimension; `checked`: as 1, except that a texture of the same
/// description placed elsewhere ([`Kin::Moved`]) is kept only when both
/// memories begin and end with the same 4 KiB ([`keep_checked`]).
fn keep_shown() -> u8 {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_KEEP_SHOWN") {
        return if on { 2 } else { 0 };
    }
    static KEEP: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *KEEP.get_or_init(|| std::env::var("VICTORY_KEEP_SHOWN").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(1))
}

/// `VICTORY_KEEP_SHOWN=checked` (off; 1 is the default): as 1, except that
/// a slot written with a texture of the same description placed elsewhere
/// ([`Kin::Moved`]) goes on showing the old one only where both memories
/// begin and end with the same bytes, i.e. the title moved the texture.
/// Otherwise it shows the neutral texture until the new one's upload has
/// run. "The same kind elsewhere" also matches a streamer giving the slot
/// another texture of that size and format (an albedo where a mask or
/// another character's map was): rainbow noise, or another character's
/// texture on a face, until the upload lands. Not under an A/B of
/// `VICTORY_KEEP_SHOWN`, which compares 2 and 0. (trustno1-coder/VIctory-NVIDIA
/// PR #280.)
fn keep_checked() -> bool {
    #[cfg(feature = "diagnostics")]
    if crate::ab::pick("VICTORY_KEEP_SHOWN").is_some() {
        return false;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_KEEP_SHOWN").is_ok_and(|v| v.trim() == "checked"))
}

/// Since the start, under `VICTORY_KEEP_SHOWN=checked`: moved slots whose
/// memories began and ended alike (kept), those whose memories differed or
/// could not be read (shown neutral).
static CHECKED: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Whether `old`, which a slot shows, stays in it now that it is written
/// with `new`, until `new` is made and its upload has run ([`keep_shown`],
/// [`keep_checked`]; not while the card has had no room lately).
fn kept_meanwhile(old: &View, new: &View) -> bool {
    kin_kept(kin(old, new), old, new)
}

/// [`kept_meanwhile`] of views whose [`Kin`] is `kin`.
fn kin_kept(kin: Kin, old: &View, new: &View) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    match kin {
        Kin::Same => true,
        _ if !crate::resource::room_lately() => false,
        Kin::Moved if keep_checked() => {
            let same = moved_whole(old, new);
            let n = CHECKED[usize::from(!same)].fetch_add(1, Relaxed) + 1;
            if !same && (n <= 4 || n.is_power_of_two()) {
                tracing::info!(
                    "slots written with a texture of the same description elsewhere whose memory differs from the one they showed, since the start: {} shown neutral until their upload, {} with the same bytes kept (VICTORY_KEEP_SHOWN=checked)",
                    n,
                    CHECKED[0].load(Relaxed)
                );
            }
            same
        }
        kin => kin.kept(keep_shown()),
    }
}

/// Whether the memories of two placed texture views of one description
/// begin and end with the same bytes (4 KiB each end; title memory read as
/// the texture pass reads it). False where either cannot be read.
fn moved_whole(old: &View, new: &View) -> bool {
    let (View::Placed(false, resource, from), View::Placed(false, _, to)) = (old, new) else {
        return false;
    };
    let at = |d: &[u32]| u64::from(d[10]) | u64::from(d[11]) << 32;
    let Some(bytes) = crate::resource::placed_bytes(resource) else {
        return false;
    };
    same_ends(at(from), at(to), bytes, |at, out| crate::host::read_into(at as *const u8, out))
}

/// Whether `[a, a + bytes)` and `[b, b + bytes)` hold the same first and
/// last 4 KiB (all of them under 8 KiB), read by `read` (false: unreadable);
/// the last is not read where the first differs.
fn same_ends(a: u64, b: u64, bytes: u64, read: impl Fn(u64, &mut [u8]) -> bool) -> bool {
    const END: u64 = 4096;
    if a == 0 || b == 0 || bytes == 0 {
        return false;
    }
    let first = (0, bytes.min(END));
    let last = (bytes.saturating_sub(END).max(first.1), bytes);
    let (mut x, mut y) = ([0u8; END as usize], [0u8; END as usize]);
    [first, last].into_iter().filter(|&(from, to)| to > from).all(|(from, to)| {
        let len = (to - from) as usize;
        read(a + from, &mut x[..len]) && read(b + from, &mut y[..len]) && x[..len] == y[..len]
    })
}

/// Slots that showed a texture and were written with a view of another,
/// since the start, by [`Kin`] (moved, sized, other, none), and those of
/// them that kept what they showed.
static REWRITTEN: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

fn rewritten(kin: Kin, kept: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    let class = match kin {
        Kin::Moved | Kin::Same => 0,
        Kin::Sized => 1,
        Kin::Other => 2,
        Kin::None => 3,
    };
    REWRITTEN[class].fetch_add(1, Relaxed);
    REWRITTEN[4].fetch_add(u64::from(kept), Relaxed);
    let n: u64 = REWRITTEN[..4].iter().map(|n| n.load(Relaxed)).sum();
    if n.is_multiple_of(5000) {
        let sweep = sweep_numbers();
        tracing::info!(
            "slots that showed a texture and were written with another, since the start: {} of the same kind elsewhere, {} of another size, {} others, {} of another dimension; {} of them kept what they showed meanwhile (VICTORY_KEEP_SHOWN); moved ones checked: {} with the same bytes kept, {} with other bytes shown neutral (VICTORY_KEEP_SHOWN=checked); swaps lost, the slot still showing the other texture {} frames on: {} ({} made from the new view, {} whose new texture had no host copy yet, {} given the neutral texture; VICTORY_KEPT_SWEEP; each slot once); of those without a host copy, looks again {} and shown with their own texture later {}; swaps whose view the host could not make: {}; the sweep {:.1} us a frame (the longest {:.0} us), {:.1} slots looked at a frame, {} tracked now",
            REWRITTEN[0].load(Relaxed),
            REWRITTEN[1].load(Relaxed),
            REWRITTEN[2].load(Relaxed),
            REWRITTEN[3].load(Relaxed),
            REWRITTEN[4].load(Relaxed),
            CHECKED[0].load(Relaxed),
            CHECKED[1].load(Relaxed),
            kept_sweep().0,
            SWEPT[0].load(Relaxed),
            SWEPT[1].load(Relaxed),
            SWEPT[2].load(Relaxed),
            SWEPT[4].load(Relaxed),
            SWEPT[5].load(Relaxed),
            SWEPT[6].load(Relaxed),
            SWEPT[3].load(Relaxed),
            sweep.0,
            sweep.1,
            sweep.2,
            sweep.3
        );
    }
}

/// Diagnostics: whether a texture that a slot showed until its new one came
/// holds the new one's bytes (the title moved it), by the bytes their host
/// copies were filled from: equal, different, not known.
#[cfg(feature = "diagnostics")]
fn same_bytes(old: u64, new: u64) {
    use std::sync::atomic::Ordering::Relaxed;
    static SEEN: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];
    let view = |key: u64| view_at(key as u32, (key >> 32) as u32);
    let (Some(old), Some(new)) = (view(old), view(new)) else {
        return;
    };
    let held = |view: &View| {
        let View::Placed(false, resource, desc) = view else {
            return None;
        };
        let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
        crate::resource::texture_held(crate::resource::texture_at_made(address, resource)?)
    };
    let class = match kin(&old, &new) {
        Kin::Moved => 0,
        Kin::Same | Kin::None => return,
        _ => 3,
    };
    let which = match (held(&old), held(&new)) {
        (Some(a), Some(b)) if a == b => 0,
        (Some(a), Some(b)) if a.0 == b.0 => 1,
        _ => 2,
    };
    SEEN[class + which].fetch_add(1, Relaxed);
    let n: u64 = SEEN.iter().map(|n| n.load(Relaxed)).sum();
    if n.is_multiple_of(1000) {
        let seen: Vec<u64> = SEEN.iter().map(|n| n.load(Relaxed)).collect();
        tracing::info!(
            "slots that went on showing another texture until the new one came, since the start: of one of the same kind elsewhere {} had the new one's bytes, {} others, {} not known; of others {}, {}, {}",
            seen[0], seen[1], seen[2], seen[3], seen[4], seen[5]
        );
    }
}

/// For `crate::popwatch`, since the start: slots made null as they were
/// written with another texture, such that kept the old one, slots given the
/// neutral texture, slots made null as their memory was another's.
#[cfg(feature = "diagnostics")]
pub(crate) fn pop_causes() -> [u64; 4] {
    use std::sync::atomic::Ordering::Relaxed;
    let all: u64 = REWRITTEN[..4].iter().map(|n| n.load(Relaxed)).sum();
    let kept = REWRITTEN[4].load(Relaxed);
    [all.saturating_sub(kept), kept, LATE[3].load(Relaxed), STALE[0].load(Relaxed)]
}

/// Whether a slot already made from its record is told so without the lock
/// (`VICTORY_QUICK_MIRROR=0`: with it, as before).
fn quick_mirror() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_QUICK_MIRROR").is_none_or(|v| v != "0"))
}

/// The records last seen of a heap, held ([`HostHeap::copied_begin`]).
pub(crate) struct Copied<'a> {
    at: *mut u8,
    len: usize,
    step: usize,
    _held: std::sync::MutexGuard<'a, Vec<u8>>,
}

// SAFETY: the bytes are reached through `changes` alone, whose callers take
// parts apart from one another; the guard stays with the thread that has it.
unsafe impl Sync for Copied<'_> {}

impl Copied<'_> {
    /// The slots of `records` (as the title has them now, from slot `first`
    /// on) that are not the ones last seen, which they are from here on.
    /// (`records`: as the caller read them, through the kernel, which fails on
    /// a page the title unmapped meanwhile where a read in place would fault:
    /// the title unmaps heap pages too.)
    ///
    /// # Safety
    /// No other call beside this one has any of these slots.
    pub(crate) unsafe fn changes(&self, first: u32, records: &[u8], out: &mut Vec<u32>) {
        let at = first as usize * self.step;
        let end = (at + records.len()).min(self.len);
        if at >= end {
            return;
        }
        // SAFETY: within the records held; the caller's slots alone.
        let last = unsafe { std::slice::from_raw_parts_mut(self.at.add(at), end - at) };
        changed_records(last, &records[..end - at], self.step, first, out);
    }

    /// As [`Copied::changes`] for the `count` records of title memory at
    /// `title` (slot `first` on), 32 bytes each, read where they are, each
    /// once ([`crate::safecopy::changed`]); `bits` is room. False when a page
    /// of them could not be read: those before it are done, the others
    /// stay as last seen.
    ///
    /// # Safety
    /// As [`Copied::changes`]; `title` is title memory (read by a copy that
    /// fails where a page is not there).
    pub(crate) unsafe fn changes_in_place(&self, first: u32, title: *const u8, count: usize, bits: &mut Vec<u64>, out: &mut Vec<u32>) -> bool {
        let at = first as usize * self.step;
        let count = count.min(self.len.saturating_sub(at) / 32);
        if self.step != 32 || count == 0 {
            return true;
        }
        bits.clear();
        bits.resize(count.div_ceil(64), 0);
        // SAFETY: within the records held; the caller's slots alone.
        let whole = unsafe { crate::safecopy::changed(title, self.at.add(at), count, bits) };
        for (n, &word) in bits.iter().enumerate() {
            let mut word = word;
            while word != 0 {
                out.push(first + (n * 64) as u32 + word.trailing_zeros());
                word &= word - 1;
            }
        }
        whole
    }

    /// The `count` records last seen from slot `first` on (fewer where the
    /// heap ends).
    ///
    /// # Safety
    /// As [`Copied::changes`]: no other call beside this one has any of
    /// these slots.
    pub(crate) unsafe fn seen(&self, first: u32, count: usize) -> &[u8] {
        let at = (first as usize * self.step).min(self.len);
        let len = (count * self.step).min(self.len - at);
        // SAFETY: within the records held; the caller's slots alone.
        unsafe { std::slice::from_raw_parts(self.at.add(at), len) }
    }
}

/// The records (`step` bytes each, the first is slot `first`) that differ
/// between `last` and `records` (of one length) go into `out` and `last`.
/// Most of a changed page is as it was: it is looked at sixteen records at a
/// time.
fn changed_records(last: &mut [u8], records: &[u8], step: usize, first: u32, out: &mut Vec<u32>) {
    const AT_A_TIME: usize = 16;
    let block = AT_A_TIME * step;
    for (b, (old, new)) in last.chunks_mut(block).zip(records.chunks(block)).enumerate() {
        if old == new {
            continue;
        }
        for (n, (old, new)) in old.chunks_exact_mut(step).zip(new.chunks_exact(step)).enumerate() {
            if old != new {
                old.copy_from_slice(new);
                out.push(first + (b * AT_A_TIME + n) as u32);
            }
        }
    }
}

#[cfg(test)]
mod changed_records_tests {
    use super::changed_records;

    #[test]
    fn changed_records_are_those_that_differ_one_by_one() {
        for (step, count) in [(32usize, 128usize), (32, 2048), (16, 77), (32, 5), (32, 17)] {
            let mut seed = 7u64;
            let mut random = move || {
                seed = seed.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
                (seed >> 33) as usize
            };
            let mut last: Vec<u8> = (0..step * count).map(|_| random() as u8).collect();
            let mut now = last.clone();
            let mut differ = Vec::new();
            for slot in 0..count {
                if random() % 9 == 0 {
                    now[slot * step + random() % step] ^= 1 + (random() % 255) as u8;
                    differ.push(1000 + slot as u32);
                }
            }
            let mut out = Vec::new();
            changed_records(&mut last, &now, step, 1000, &mut out);
            assert_eq!(out, differ);
            assert_eq!(last, now);
            out.clear();
            changed_records(&mut last, &now, step, 1000, &mut out);
            assert!(out.is_empty());
        }
    }
}

/// Whether both are shader views of one texture the title placed in
/// memory: the same address and the same resource description, whatever
/// part of it each shows.
fn same_placed_texture(a: &View, b: &View) -> bool {
    match (a, b) {
        (View::Placed(false, resource, desc), View::Placed(false, other, other_desc)) => {
            // (Words 1 and 13 are the filler of the description's layout, not
            // part of what a texture is: `crate::resource::texture_at`.)
            let same = |from: usize, to: usize| resource[from..to] == other[from..to];
            resource[0] != 1 && resource[0] == other[0] && same(2, 13) && desc[10..12] == other_desc[10..12]
        }
        _ => false,
    }
}

/// A shader view of a texture the title placed in memory itself, as a view
/// of the resource made for that memory (on first use).
pub(crate) fn placed_texture(view: &View) -> Option<View> {
    const BUFFER: u32 = 1;
    let View::Placed(false, resource, desc) = view else {
        return None;
    };
    if resource[0] == BUFFER {
        return None;
    }
    let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
    let texture = crate::resource::texture_at(address, resource)?;
    crate::resource::want_level(texture, crate::resource::first_mip(desc));
    Some(View::Shader(texture as usize, desc[..10].try_into().ok()))
}

/// A null view of the kind `view` is, for a slot whose view the host
/// cannot make: unordered access (to a buffer or a 2D texture) or a shader
/// view. Writes to it are dropped, reads give zeros.
fn null_for(view: &View, at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    let Some(host) = host() else { return };
    let is_buffer = |r: &usize| crate::resource::buffer_bytes(*r as crate::object::This).is_some();
    // Unordered views: whether a buffer, and the title's view dimension.
    let (buffer, dimension) = match view {
        View::Unordered(r, _, desc) => (
            is_buffer(r) || desc.is_some_and(|d| d[1] == 1),
            desc.map(|d| d[1]),
        ),
        View::Placed(true, resource, desc) => (resource[0] == 1, Some(desc[1])),
        // Shader views of buffers read nothing through a null buffer view:
        // a null 2D view where the shader expects a buffer is a mismatch
        // the hardware does not survive in general (GPU-based validation
        // reports it).
        View::Shader(r, desc) if is_buffer(r) || desc.is_some_and(|d| d[1] == 1) => {
            return null_buffer_view(at);
        }
        View::Placed(false, resource, _) if resource[0] == 1 => return null_buffer_view(at),
        // Textures: a null view of the title's dimension (1D, arrays, 3D,
        // cubes), not always 2D.
        View::Shader(_, Some(desc)) => return null_like(desc, at),
        View::Placed(false, _, desc) => {
            return null_like(desc[..10].try_into().unwrap_or(&[0; 10]), at);
        }
        View::Constant(..) => {
            let desc = D3D12_CONSTANT_BUFFER_VIEW_DESC::default();
            // SAFETY: a slot of our heap; a zero location makes a null view.
            return unsafe { host.device.CreateConstantBufferView(Some(&desc), at) };
        }
        _ => return null_view(at),
    };
    let desc = if buffer { null_buffer_uav_desc(view) } else { null_uav_desc(dimension) };
    // SAFETY: a slot of our heap; a null resource is allowed with a desc.
    unsafe {
        host.device.CreateUnorderedAccessView(
            None::<&ID3D12Resource>,
            None::<&ID3D12Resource>,
            Some(&desc),
            at,
        )
    };
}

/// A raw null buffer UAV (`R32_TYPELESS`, one element).
fn raw_null_uav_desc() -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
    D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_R32_TYPELESS,
        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_UAV {
                NumElements: 1,
                Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                ..Default::default()
            },
        },
    }
}

/// A null buffer UAV of the kind the title's view is. Translated shaders
/// read raw and structured buffers through raw handles, and vkd3d-proton
/// makes a raw view a storage buffer and a typed one a texel buffer, so a
/// typed `R32_UINT` null under a raw handle is a mismatch ("UAV Dimension
/// Expected: RawBuffer, In Descriptor: TypedBuffer" under GPU validation,
/// larp #704). Only a typed view (stride 0, not raw, a format) gets the
/// typed null; the others a raw one (xmem PR 671, a4a66af).
/// `VICTORY_NULL_UAV_KIND=0` makes them all typed, as before. Raw nulls are
/// counted in the log at powers of two (`a null buffer UAV made raw`).
fn null_buffer_uav_desc(view: &View) -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
    let typed = view_elements(view)
        .is_some_and(|(stride, raw, format)| stride == 0 && !raw && format != DXGI_FORMAT_UNKNOWN.0 as u32);
    if typed || !crate::toggled!("VICTORY_NULL_UAV_KIND") {
        return D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_UINT,
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            ..Default::default()
        };
    }
    static RAW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = RAW.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::info!(n, "a null buffer UAV made raw");
    }
    raw_null_uav_desc()
}

/// A null texture UAV of the title's view dimension (1D, 1D or 2D arrays,
/// 3D), 2D if it names none: a 2D null view where the shader writes a 3D
/// texture is a mismatch GPU-based validation reports (the world's wind
/// field, CS_CopyWindFieldBeforeUpdateWithSmooth, 2026-11-24).
fn null_uav_desc(dimension: Option<u32>) -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
    let mut desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_R32_UINT,
        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
        ..Default::default()
    };
    match dimension.map(|d| D3D12_UAV_DIMENSION(d as i32)) {
        Some(D3D12_UAV_DIMENSION_TEXTURE1D) => {
            desc.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE1D;
        }
        Some(D3D12_UAV_DIMENSION_TEXTURE1DARRAY) => {
            desc.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE1DARRAY;
            desc.Anonymous.Texture1DArray = D3D12_TEX1D_ARRAY_UAV {
                ArraySize: 1,
                ..Default::default()
            };
        }
        Some(D3D12_UAV_DIMENSION_TEXTURE2DARRAY) => {
            desc.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2DARRAY;
            desc.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_UAV {
                ArraySize: 1,
                ..Default::default()
            };
        }
        Some(D3D12_UAV_DIMENSION_TEXTURE3D) => {
            desc.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE3D;
            desc.Anonymous.Texture3D = D3D12_TEX3D_UAV {
                WSize: u32::MAX,
                ..Default::default()
            };
        }
        _ => {}
    }
    desc
}

/// A buffer view that reads zeros (raw, as translated shaders mostly read
/// buffers).
fn null_buffer_view(at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    let Some(host) = host() else { return };
    let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R32_TYPELESS,
        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_SRV {
                NumElements: 1,
                Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                ..Default::default()
            },
        },
    };
    // SAFETY: a slot of our heap; a null resource is allowed with a desc.
    unsafe {
        host.device
            .CreateShaderResourceView(None::<&ID3D12Resource>, Some(&desc), at)
    };
}

/// A texture view that reads zeros with the dimension (and mip and array
/// counts) of the title's description `words`; 2D if it names none.
fn null_like(words: &[u32; 10], at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    const TEXTURES: std::ops::RangeInclusive<u32> = 2..=10;
    if !TEXTURES.contains(&words[1]) {
        return null_view(at);
    }
    let Some(host) = host() else { return };
    // One mip, one slice or cube, plane 0: fields a null view still checks.
    let mut w = [0u32; 10];
    w[1] = words[1];
    match words[1] {
        6 => {}
        7 => w[5] = 1,
        3 | 5 | 10 => (w[5], w[7]) = (1, 1),
        _ => w[5] = 1,
    }
    let mut desc = srv_desc(&w);
    desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
    // SAFETY: a slot of our heap; a null resource is allowed with a desc.
    unsafe {
        host.device
            .CreateShaderResourceView(None::<&ID3D12Resource>, Some(&desc), at)
    };
}

/// A view that reads zeros, for slots whose view the host cannot make.
/// shortcut: slots with no view at all (kind unknown) get this null 2D
/// view; null buffer views there did not stop the world's low-address
/// page faults (2026-11-24, run w10), so they are not the cause.
fn null_view(at: D3D12_CPU_DESCRIPTOR_HANDLE) {
    let Some(host) = host() else { return };
    let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV {
                MipLevels: 1,
                ..Default::default()
            },
        },
    };
    // SAFETY: a slot of our heap; a null resource is allowed with a desc.
    unsafe {
        host.device
            .CreateShaderResourceView(None::<&ID3D12Resource>, Some(&desc), at)
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fog's ray-tile list (7200 R32 entries, 80 written past them) reaches
    /// past its end within a wider copy, not past the copy; an empty view, or one
    /// already past its copy, keeps its count.
    #[test]
    fn typed_views_reach_past_their_end_within_their_copy() {
        assert_eq!(with_margin(0, 7200, 4, 1 << 16), 7200 + 1024);
        assert_eq!(with_margin(0, 7200, 4, 7280 * 4), 7280);
        assert_eq!(with_margin(0, 7200, 4, 7200 * 4), 7200);
        assert_eq!(with_margin(0, 0, 4, 1 << 16), 0);
        assert_eq!(with_margin(10, 7200, 4, 7200 * 4), 7200);
    }

    /// A TLAS made again in a new buffer between the reading of its address for
    /// a slot's view and the slot's noting (the window `refresh_tlas` cannot
    /// see): the check after the noting makes the view again from the new one,
    /// once; a slot that shows the TLAS there now is left alone.
    #[test]
    #[ignore = "needs a card with DXR 1.1 (the CI's runner has none): --ignored"]
    fn a_tlas_view_made_before_its_tlas_moved_is_made_again_at_its_noting() {
        use windows::core::Interface;
        // SAFETY: the tests run on one thread; read once by `hwrt::requested`.
        unsafe { std::env::set_var("VICTORY_HWRT", "1") };
        let Some(host) = host() else { return };
        if !crate::hwrt::active() || !crate::hwrt::tlas_recheck() {
            return;
        }
        let Some(heap) = HostHeap::new(false, 8).map(Box::new) else { return };
        const VA: u64 = 0x5500_0000;
        let srv = |host_va: u64| D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_UNKNOWN,
            ViewDimension: D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                RaytracingAccelerationStructure: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_SRV { Location: host_va },
            },
        };
        let held = heap.made.lock(1);
        // The view made from what is there first (our empty TLAS), as `make_twinned` makes it.
        let (first_va, first) = crate::hwrt::tlas_for_descriptor(VA).expect("a TLAS");
        // SAFETY: a slot of the heap and a live structure.
        unsafe { host.device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&srv(first_va)), heap.at(1)) };
        heap.put(1);
        heap.keep(1, Some(first.clone()));
        // Meanwhile the TLAS is made at VA (this heap's slots not noted yet).
        let list = host.new_list().expect("new_list");
        let made = crate::hwrt::new_test_tlas(&list, VA);
        assert_ne!(made.as_raw(), first.as_raw());
        let remade = crate::hwrt::tlas_views_remade();
        heap.note_tlas_slot(1, Some(VA));
        assert_eq!(heap.kept_in(1).map(|r| r.as_raw()), Some(made.as_raw()), "the view made again from the new TLAS");
        assert_eq!(crate::hwrt::tlas_views_remade(), remade + 1);
        // Noted again while it shows the TLAS there: nothing made.
        heap.note_tlas_slot(1, Some(VA));
        assert_eq!(crate::hwrt::tlas_views_remade(), remade + 1);
        drop(held);
        heap.note_tlas_slot(1, None);
        heap.keep(1, None);
    }

    /// A heap that goes takes its queued flips and held-back slots with it, and no other
    /// heap's: a heap made again at its address does not inherit them.
    #[test]
    fn a_heap_that_goes_takes_its_flips_and_held_slots() {
        // Boxed, as in its title heap's cell: dropped where it lies.
        let Some(heap) = HostHeap::new(false, 8).map(Box::new) else { return };
        let (own, other) = (std::ptr::from_ref::<HostHeap>(&heap) as usize, 0xbabe_cafe_usize);
        // Keys no real record has.
        let (k1, k2) = (u64::MAX - 101, u64::MAX - 202);
        let flip = |heap: usize, key: u64| Flip { after: u64::MAX, heap, index: 1, handle: 0, key, late: None, asked: 0 };
        NEW_PENDING.lock().unwrap().extend([(own, 1, k1), (other, 2, k2)]);
        FLIPS.lock().unwrap().extend([flip(own, k1), flip(other, k2)]);
        drop(heap);
        let pending = NEW_PENDING.lock().unwrap();
        assert!(!pending.contains(&(own, 1, k1)) && pending.contains(&(other, 2, k2)));
        drop(pending);
        let mut flips = FLIPS.lock().unwrap();
        assert!(!flips.iter().any(|f| f.heap == own && f.key == k1));
        assert!(flips.iter().any(|f| f.heap == other && f.key == k2));
        flips.retain(|f| f.key != k2);
        NEW_PENDING.lock().unwrap().remove(&(other, 2, k2));
    }

    /// A sampler record is never made in a view heap (a null view goes
    /// there), and is made as ever in a sampler heap; other views pass.
    #[test]
    fn sampler_records_are_kept_out_of_view_heaps() {
        for sampler in [View::Sampler([0; 13]), View::ConsoleSampler([0; 27])] {
            assert!(sampler_in_view_heap(&sampler, false));
            assert!(!sampler_in_view_heap(&sampler, true));
            assert!(make(&sampler, D3D12_CPU_DESCRIPTOR_HANDLE { ptr: 0 }, false).is_none());
        }
        assert!(!sampler_in_view_heap(&View::Constant(0x1000, 256), false));
    }

    /// Every host sampler heap backs all 2,048 hardware descriptors and
    /// reserves slot 2,047 as a null sentinel so `umin(index, 2047)` in
    /// `victory-shader` never reads past smaller title sampler heaps.
    #[test]
    fn sampler_heaps_back_2048_slots_and_reserve_null_sentinel() {
        let Some(small) = HostHeap::new(true, 16) else { return };
        // SAFETY: live heap query.
        assert_eq!(unsafe { small.heap.GetDesc().NumDescriptors }, 2048);
        assert_eq!(small.count, 16);
        let Some(full) = HostHeap::new(true, 2048) else { return };
        // SAFETY: live heap query.
        assert_eq!(unsafe { full.heap.GetDesc().NumDescriptors }, 2048);
        assert_eq!(full.count, 2047);
    }

    /// A slot that shows the neutral texture while the upload of its own
    /// runs ahead (`texture_slot_show_ahead`) is made from its own when the
    /// upload has run. A submission sent before still reads it, recorded
    /// against the neutral texture (1x1): the slot must not change under it
    /// (a table declared DESCRIPTORS_VOLATILE may change "until the command
    /// list executes", not while it is in the air), so the flip waits until
    /// the submissions begun when it was queued have finished.
    #[test]
    fn a_slot_flipped_ahead_changes_under_a_list_in_the_air() {
        use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
        use windows::Win32::Graphics::Direct3D::ID3DBlob;
        use windows::Win32::System::Threading::CreateEventW;
        use windows::core::{Interface, s};
        struct Finish(u64);
        impl Drop for Finish {
            fn drop(&mut self) {
                crate::host::test_finish_submission(self.0);
            }
        }
        let Some(host) = host() else {
            return; // no host GPU
        };
        let Some(heap) = HostHeap::new(false, 8) else {
            return;
        };
        let device = &host.device;
        let index = 3u32;
        // The title's 4x4 texture and its view (format 28, a 2D view of one level).
        let texture = crate::resource::title_texture_for_test(4, 4, 28).expect("a title texture");
        let record = [0u64; 4];
        let handle = record.as_ptr() as u64;
        let words: [u32; 10] = [28, 4, 5768, 0, 0, 1, 0, 0, 0, 0];
        super::super::create_srv(std::ptr::null(), texture, &words, handle);
        let key = record_key(handle);
        let view = view_at(key as u32, (key >> 32) as u32).expect("the view is recorded");
        // The slot shows the neutral texture until then (`show_later`).
        {
            let _made = heap.made.lock(index);
            heap.made.set(index, 0);
            assert!(neutral_for(&view, heap.at(index)).is_some(), "a neutral stand-in");
            heap.put(index);
        }
        const SOURCE: &str = r#"
#define RS "DescriptorTable(SRV(t0,numDescriptors=1,flags=DESCRIPTORS_VOLATILE)), UAV(u0)"
Texture2D<float4> t : register(t0);
RWByteAddressBuffer o : register(u0);
[RootSignature(RS)]
[numthreads(1, 1, 1)]
void main() {
    uint w, h, n;
    t.GetDimensions(0, w, h, n);
    o.Store(0, w);
    o.Store(4, h);
}
"#;
        // SAFETY: plain creation, recording and submission on a queue of
        // this test's; everything named lives until the queue has run.
        unsafe {
            let mut code: Option<ID3DBlob> = None;
            D3DCompile(SOURCE.as_ptr().cast(), SOURCE.len(), s!("flight"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, None)
                .expect("the pass compiles");
            let code = code.unwrap();
            let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes).unwrap();
            let pso: ID3D12PipelineState = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
                    ..Default::default()
                })
                .unwrap();
            let (out, data) = host.shared_buffer(256).expect("a mapped buffer");
            std::ptr::write_bytes(data, 0, 8);
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                .unwrap();
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
            let table = D3D12_GPU_DESCRIPTOR_HANDLE {
                ptr: heap.heap.GetGPUDescriptorHandleForHeapStart().ptr + u64::from(index) * u64::from(heap.step),
            };
            list.SetDescriptorHeaps(&[Some(heap.heap.clone())]);
            list.SetComputeRootSignature(&root);
            list.SetPipelineState(&pso);
            list.SetComputeRootDescriptorTable(0, table);
            list.SetComputeRootUnorderedAccessView(1, out.GetGPUVirtualAddress());
            list.Dispatch(1, 1, 1);
            list.Close().unwrap();
            // Submitted, held on the card behind a fence: a list in the air,
            // a submission begun and not finished.
            let sent = crate::host::test_begin_submission();
            let gate: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let done: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            queue.Wait(&gate, 1).unwrap();
            queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            queue.Signal(&done, 1).unwrap();
            // Its upload has run: the flip `texture_slot_show_ahead` queues.
            let late = Some(crate::frame::current());
            let heap_at = std::ptr::from_ref(&heap) as usize;
            queue_flip_ahead(heap_at, index, handle, key, late, 0);
            heap.texture_slots_flip();
            let flipped = heap.made.get(index) == Some(key);
            // (A failing run does not leave the submission begun for ever.)
            let _finish = Finish(sent);
            // The list runs now.
            gate.Signal(1).unwrap();
            let event = CreateEventW(None, false, false, None).unwrap();
            done.SetEventOnCompletion(1, event).unwrap();
            crate::host::cardwait::wait_card(event);
            let read = [data.cast::<u32>().read_volatile(), data.cast::<u32>().add(1).read_volatile()];
            assert!(device.GetDeviceRemovedReason().is_ok());
            assert_eq!(
                read,
                [1, 1],
                "the list recorded against the neutral texture read the texture shown under it (slot flipped while it was in the air: {flipped})"
            );
            // Afterwards it is shown: once the submission has finished, not
            // before.
            heap.texture_slots_flip();
            assert_ne!(heap.made.get(index), Some(key), "not shown while a submission sent before is not finished");
            drop(_finish);
            heap.texture_slots_flip();
            assert_eq!(heap.made.get(index), Some(key), "shown once nothing reads the slot");
        }
    }

    /// A view of a host copy that begins at a later level shows the same
    /// levels of it.
    #[test]
    fn views_count_from_the_first_level_of_the_host_copy() {
        let view = |first, levels, clamp| {
            let mut desc = srv_desc(&[98, 4, 5768, 0, first, levels, 0, 0, 0, 0]);
            desc.Anonymous.Texture2D.ResourceMinLODClamp = clamp;
            from_base(&mut desc, 3, 10);
            // SAFETY: the member its dimension says.
            let t = unsafe { desc.Anonymous.Texture2D };
            (t.MostDetailedMip, t.MipLevels, t.ResourceMinLODClamp)
        };
        assert_eq!(view(3, 4, 0.0), (0, 4, 0.0));
        assert_eq!(view(5, u32::MAX, 5.5), (2, u32::MAX, 2.5));
        // (Two levels the copy has not.)
        assert_eq!(view(1, 4, 0.0), (0, 2, 0.0));
    }

    /// 2D textures and arrays have a neutral stand-in, others a null view.
    #[test]
    fn a_texture_not_there_yet_has_a_neutral_stand_in() {
        let Some(host) = host() else { return };
        // SAFETY: plain heap creation and queries.
        unsafe {
            let heap: ID3D12DescriptorHeap = host
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 1,
                    ..Default::default()
                })
                .unwrap();
            let at = heap.GetCPUDescriptorHandleForHeapStart();
            let view = |dimension| View::Shader(0, Some([98, dimension, 5768, 0, 0, 1, 0, 1, 0, 0]));
            assert!(neutral_for(&view(4), at).is_some());
            assert!(neutral_for(&view(5), at).is_some());
            assert!(neutral_for(&view(9), at).is_none());
            assert!(neutral_for(&view(8), at).is_none());
            assert!(host.device.GetDeviceRemovedReason().is_ok());
        }
    }

    /// Memory past the levels a slot's view shows is not its texture's.
    #[test]
    fn a_view_of_smaller_levels_is_not_told_of_memory_past_them() {
        let mut spans = Spans::default();
        spans.note(1, 0x10000, 0x50000, true);
        spans.shows(1, 3, 0x12000);
        spans.note(2, 0x10000, 0x50000, true);
        spans.shows(2, 0, 0x50000);
        assert_eq!(spans.slots_holding(0x11000, 0x11800), vec![1, 2]);
        assert_eq!(spans.slots_holding(0x20000, 0x21000), vec![2]);
        assert_eq!(spans.slots_in(0x20000, 0x21000), vec![2]);
        spans.forget(2);
        assert!(spans.slots_in(0x20000, 0x21000).is_empty());
        assert_eq!(spans.slots_in(0x0, 0x10001), vec![1]);
    }

    /// A texture filled with less than was mapped is looked at again, but
    /// not for ever: memory that is shown and cannot be read ends it, and a
    /// filling that got everything starts the count anew.
    #[test]
    fn a_short_filling_is_looked_at_again_a_few_times() {
        // An address no other test names.
        let start = 0x7fee_1234_0000u64;
        let pending = || super::SHORT.lock().unwrap().0.remove(&start);
        for _ in 0..super::SHORT_IN_A_ROW {
            super::read_short(start);
            assert!(pending());
        }
        super::read_short(start);
        assert!(!pending());
        super::read_all(start);
        super::read_short(start);
        assert!(pending());
        super::read_all(start);
    }

    /// The unsigned twin of a 16-bit float or signed format has its layout,
    /// and only buffer views in such a format are shown as another view.
    #[test]
    fn only_16_bit_float_and_signed_buffer_views_get_an_unsigned_twin() {
        for (format, unsigned) in [(10, 12), (14, 12), (34, 36), (38, 36), (54, 57), (59, 57)] {
            assert_eq!(half_format(format), Some(unsigned));
            assert_eq!(
                crate::resource::element(format),
                crate::resource::element(unsigned),
                "format {format}"
            );
        }
        // The unsigned formats themselves, normalised 16-bit formats, and
        // wider and narrower ones.
        for other in [0, 12, 36, 57, 11, 13, 35, 37, 56, 58, 42, 17, 30, 61] {
            assert_eq!(half_format(other), None, "format {other}");
        }
        const BUFFER: u32 = 1;
        let words = |format: u32, dimension: u32| [format, dimension, 5768, 0, 0, 0, 64, 0, 0, 0];
        // R16G16B16A16_FLOAT: a buffer of halves a program moves as they are.
        assert_eq!(
            half_view(&View::Unordered(7, 0, Some(words(10, BUFFER)))),
            Some(View::Unordered(7, 0, Some(words(12, BUFFER))))
        );
        assert_eq!(
            half_view(&View::Shader(7, Some(words(54, BUFFER)))),
            Some(View::Shader(7, Some(words(57, BUFFER))))
        );
        let mut placed = [0u32; 16];
        placed[..10].copy_from_slice(&words(38, BUFFER));
        placed[10] = 0x1234_0000;
        let mut twin = placed;
        twin[0] = 36;
        let memory = [BUFFER, 0, 0, 0, 512, 0, 1, 0x1_0001, 0, 1, 0, 1, 0, 0];
        assert_eq!(
            half_view(&View::Placed(true, memory, placed)),
            Some(View::Placed(true, memory, twin))
        );
        // The title's kind (R16G16B16A16_UINT and R16_UINT buffers), a
        // texture view (dimension 4: 2D), a view without a description, a
        // constant buffer: the title's own.
        assert_eq!(
            half_view(&View::Unordered(7, 0, Some(words(12, BUFFER)))),
            None
        );
        assert_eq!(half_view(&View::Shader(7, Some(words(57, BUFFER)))), None);
        assert_eq!(half_view(&View::Unordered(7, 0, Some(words(10, 4)))), None);
        assert_eq!(half_view(&View::Shader(7, None)), None);
        assert_eq!(half_view(&View::Constant(0x1000, 256)), None);
    }

    /// The buffer views through which the integers a shader moves halves
    /// as are not what the console gives are named; the title's are not.
    #[test]
    fn views_whose_values_the_console_would_convert_are_named() {
        const BUFFER: u32 = 1;
        let words = |format: u32, dimension: u32| [format, dimension, 5768, 0, 0, 0, 64, 0, 0, 0];
        for exact in [10, 12, 14, 34, 36, 38, 54, 57, 59, 25, 30, 50, 62] {
            let view = View::Unordered(7, 0, Some(words(exact, BUFFER)));
            assert_eq!(half_inexact(&view), None, "format {exact}");
        }
        // R32_FLOAT, R32_UINT, R16G16B16A16_UNORM, R8G8B8A8_UNORM, R8_SINT,
        // and a structured or raw view (no format).
        for inexact in [41, 42, 11, 28, 64, 0] {
            let view = View::Shader(7, Some(words(inexact, BUFFER)));
            assert_eq!(half_inexact(&view), Some(inexact));
        }
        let mut placed = [0u32; 16];
        placed[..10].copy_from_slice(&words(41, BUFFER));
        let memory = [BUFFER, 0, 0, 0, 512, 0, 1, 0x1_0001, 0, 1, 0, 1, 0, 0];
        assert_eq!(half_inexact(&View::Placed(true, memory, placed)), Some(41));
        // Not a buffer view.
        assert_eq!(half_inexact(&View::Shader(7, Some(words(41, 4)))), None);
        assert_eq!(half_inexact(&View::Constant(0x1000, 256)), None);
    }

    /// The two ways a translated `buffer_load_format_d16_xyzw` and
    /// `buffer_store_format_d16_xyzw` have moved a typed buffer's 16-bit
    /// channels, on the host device, over a buffer that holds every 16-bit
    /// pattern. As unsigned integers through an unsigned view (the title's
    /// own R16G16B16A16_UINT, or the twin `half_view` gives a float one)
    /// every pattern comes back as it was. By way of floats, as before
    /// (load as floats, each to its half's bits; each half widened and
    /// stored as a float): through the title's integer view that is
    /// outside what D3D12 defines, and what the device gives is printed,
    /// not checked (1 pattern of 65,536 on the cards tried: the network
    /// that moves the title's faces computed zeros).
    #[test]
    fn halves_cross_an_unsigned_buffer_view_unchanged() {
        const MOVES: &str = r#"
#define RS "DescriptorTable(UAV(u0, numDescriptors=2))"
#ifdef BY_FLOATS
RWBuffer<float4> from : register(u0);
RWBuffer<float4> to : register(u1);
#else
RWBuffer<uint4> from : register(u0);
RWBuffer<uint4> to : register(u1);
#endif
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void BY_FLOATS_OR_NOT(uint3 id : SV_DispatchThreadID) {
#ifdef BY_FLOATS
    uint4 h = f32tof16(from[id.x]);
#else
    uint4 h = from[id.x] & 0xffff;
#endif
    uint low = h.x | h.y << 16;
    uint high = h.z | h.w << 16;
#ifdef BY_FLOATS
    to[id.x] = float4(f16tof32(low), f16tof32(low >> 16), f16tof32(high), f16tof32(high >> 16));
#else
    to[id.x] = uint4(low & 0xffff, low >> 16, high & 0xffff, high >> 16);
#endif
}
"#;
        const ELEMENTS: usize = 1 << 14;
        const BYTES: u64 = ELEMENTS as u64 * 8;
        const TITLES: u32 = 12; // R16G16B16A16_UINT
        let Some(host) = host() else {
            return; // no host GPU
        };
        let heap: ID3D12DescriptorHeap = {
            let desc = D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 2,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            };
            // SAFETY: plain heap creation.
            unsafe { host.device.CreateDescriptorHeap(&desc) }.expect("a view heap")
        };
        // How many of the 65,536 patterns come back as they were, moved by
        // the program `by_floats` or not, through views in `format`.
        let moved = |by_floats: bool, format: u32| -> usize {
            let source = if by_floats {
                MOVES
                    .replace("BY_FLOATS_OR_NOT", "main")
                    .replace("#ifdef BY_FLOATS", "#if 1")
            } else {
                MOVES
                    .replace("BY_FLOATS_OR_NOT", "main")
                    .replace("#ifdef BY_FLOATS", "#if 0")
            };
            let code = crate::dxc::compile(&source, "main", "cs_5_1").expect("the test's shader");
            let (from, filled) = host.shared_buffer(BYTES).expect("a buffer");
            let (to, result) = host.shared_buffer(BYTES).expect("a buffer");
            // SAFETY: the shader's own root signature and plain creation
            // calls; both mappings hold `BYTES` bytes; the views are of
            // live buffers, in slots of the heap made above; an open list.
            unsafe {
                let root: ID3D12RootSignature = host
                    .device
                    .CreateRootSignature(0, &code)
                    .expect("a root signature");
                let pso: ID3D12PipelineState = host
                    .device
                    .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(&root),
                        CS: D3D12_SHADER_BYTECODE {
                            pShaderBytecode: code.as_ptr().cast(),
                            BytecodeLength: code.len(),
                        },
                        ..Default::default()
                    })
                    .expect("a pipeline");
                let filled = std::slice::from_raw_parts_mut(filled.cast::<u16>(), ELEMENTS * 4);
                for (pattern, half) in filled.iter_mut().enumerate() {
                    *half = pattern as u16;
                }
                std::ptr::write_bytes(result, 0xee, BYTES as usize);
                let view = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                    Format: DXGI_FORMAT(format as i32),
                    ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                    Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_UAV {
                            NumElements: ELEMENTS as u32,
                            ..Default::default()
                        },
                    },
                };
                let start = heap.GetCPUDescriptorHandleForHeapStart();
                let step = host
                    .device
                    .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
                    as usize;
                host.device.CreateUnorderedAccessView(
                    &from,
                    None::<&ID3D12Resource>,
                    Some(&view),
                    start,
                );
                let second = D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: start.ptr + step,
                };
                host.device.CreateUnorderedAccessView(
                    &to,
                    None::<&ID3D12Resource>,
                    Some(&view),
                    second,
                );
                let list = host.new_list().expect("a host list");
                list.list.SetDescriptorHeaps(&[Some(heap.clone())]);
                list.list.SetComputeRootSignature(&root);
                list.list.SetPipelineState(&pso);
                list.list
                    .SetComputeRootDescriptorTable(0, heap.GetGPUDescriptorHandleForHeapStart());
                list.list.Dispatch(ELEMENTS as u32 / 64, 1, 1);
                list.close();
                host.execute(&[&list]);
                assert!(
                    host.device.GetDeviceRemovedReason().is_ok(),
                    "the device, after views in format {format}"
                );
                let result = std::slice::from_raw_parts(result.cast::<u16>(), ELEMENTS * 4);
                (0..=u16::MAX)
                    .filter(|&p| result[usize::from(p)] == p)
                    .count()
            }
        };
        // A float view of halves is shown as the title's kind of view.
        assert_eq!(half_format(10), Some(TITLES));
        let unsigned = moved(false, TITLES);
        let by_floats = moved(true, TITLES);
        eprintln!(
            "halves through an R16G16B16A16_UINT buffer view: {unsigned} of 65536 patterns came back unchanged moved as unsigned integers, {by_floats} moved by way of floats"
        );
        assert_eq!(
            unsigned, 65_536,
            "patterns unchanged, moved as unsigned integers"
        );
    }

    /// A null texture UAV keeps the title's dimension (3D for the world's
    /// wind field), and is 2D when the title names none.
    #[test]
    fn null_uavs_keep_the_titles_dimension() {
        let d = null_uav_desc(Some(8));
        assert_eq!(d.ViewDimension, D3D12_UAV_DIMENSION_TEXTURE3D);
        // SAFETY: the member the dimension names.
        assert_eq!(unsafe { d.Anonymous.Texture3D.WSize }, u32::MAX);
        let d = null_uav_desc(Some(5));
        assert_eq!(d.ViewDimension, D3D12_UAV_DIMENSION_TEXTURE2DARRAY);
        // SAFETY: the member the dimension names.
        assert_eq!(unsafe { d.Anonymous.Texture2DArray.ArraySize }, 1);
        let dimension = |d| null_uav_desc(d).ViewDimension;
        assert_eq!(dimension(Some(2)), D3D12_UAV_DIMENSION_TEXTURE1D);
        assert_eq!(dimension(Some(4)), D3D12_UAV_DIMENSION_TEXTURE2D);
        assert_eq!(dimension(None), D3D12_UAV_DIMENSION_TEXTURE2D);
        // Multisampled UAVs need a cap; they stay 2D.
        assert_eq!(dimension(Some(6)), D3D12_UAV_DIMENSION_TEXTURE2D);
    }

    /// What the texture code asks of the spans (levels on demand): where
    /// the next texture starts inside a span, the lowest level a view of a
    /// texture shows, and a texture's slots.
    #[test]
    fn spans_say_the_next_start_and_the_lowest_level_viewed() {
        let mut spans = Spans::default();
        // A 512x512 texture of 0x56000 bytes viewed from levels 3 and 1,
        // and the next one 0x6000 after it (run 188).
        spans.note(1, 0x1_0000, 0x1_0000 + 0x5_6000, true);
        spans.shows(1, 3, u64::MAX);
        spans.note(2, 0x1_0000, 0x1_0000 + 0x5_6000, true);
        spans.shows(2, 1, u64::MAX);
        spans.note(3, 0x1_6000, 0x1_6000 + 0x5_6000, true);
        assert_eq!(spans.next_start(0x1_0000, 0x1_0000 + 0x5_6000), Some(0x1_6000));
        assert_eq!(spans.next_start(0x1_6000, 0x1_6000 + 0x5_6000), None);
        assert_eq!(spans.first_viewed(0x1_0000), Some(1));
        assert_eq!(spans.first_viewed(0x1_6000), None);
        assert_eq!(spans.slots_at(0x1_0000), vec![1, 2]);
        // The view from level 1 goes: the texture is viewed from level 3.
        spans.forget(2);
        assert_eq!(spans.first_viewed(0x1_0000), Some(3));
    }

    /// Views of one placed texture are told from views of others by the
    /// address and the resource description, not by what they show.
    #[test]
    fn views_of_one_placed_texture_are_told_by_address_and_description() {
        let texture = [3, 0, 0, 0, 512, 0, 512, 0x8_0001, 98, 1, 0, 0x105, 0, 0];
        let view = |resource: [u32; 14], first_mip: u32, address: u32| {
            let mut desc = [0u32; 16];
            (desc[0], desc[1], desc[4], desc[5], desc[10], desc[11]) = (98, 4, first_mip, 8 - first_mip, address, 0xb);
            View::Placed(false, resource, desc)
        };
        let low = view(texture, 3, 0x1000_0000);
        // more mips of the same texture
        assert!(same_placed_texture(&low, &view(texture, 0, 0x1000_0000)));
        // another address, another description, a buffer, an unordered view
        assert!(!same_placed_texture(&low, &view(texture, 3, 0x2000_0000)));
        let mut wider = texture;
        wider[4] = 1024;
        assert!(!same_placed_texture(&low, &view(wider, 3, 0x1000_0000)));
        let mut buffer = texture;
        buffer[0] = 1;
        assert!(!same_placed_texture(&view(buffer, 3, 0x1000_0000), &view(buffer, 3, 0x1000_0000)));
        let View::Placed(_, resource, desc) = low.clone() else { unreachable!() };
        assert!(!same_placed_texture(&low, &View::Placed(true, resource, desc)));
        assert!(!same_placed_texture(&low, &View::Shader(0, None)));
    }

    #[test]
    fn ranges_that_touch_are_one() {
        let mut ranges = vec![(40, 50), (30, 40), (35, 40), (10, 20), (45, 60), (60, 61), (1, 1)];
        join(&mut ranges);
        assert_eq!(ranges, [(1, 1), (10, 20), (30, 61)]);
        join(&mut ranges);
        assert_eq!(ranges.len(), 3);
    }

    /// A view's title address goes after the strides, at two dwords per
    /// slot; a view that is no buffer's, and none, enter 0.
    #[test]
    fn view_addresses_follow_the_strides() {
        use victory_shader::emit::{SLOT_STRIDES_BYTES, SLOT_STRIDES_COUNT, VIEW_ADDRESSES};
        let mut table = vec![0xdead_beefu32; SLOT_STRIDES_BYTES as usize / 4];
        let data = table.as_mut_ptr() as usize;
        // A ray-tracing structure's view: its address in words 4 and 5.
        const STRUCTURE: u32 = D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE.0 as u32;
        let mut desc = [0u32; 10];
        (desc[1], desc[4], desc[5]) = (STRUCTURE, 0x1234_5600, 0x42);
        let view = View::Shader(0, Some(desc));
        assert_eq!(view_address(&view), Some(0x42_1234_5600));
        write_view_address(data, 7, Some(&view));
        write_view_address(data, 8, None);
        write_view_address(data, SLOT_STRIDES_COUNT - 1, Some(&view));
        // Past the table: nothing written.
        write_view_address(data, SLOT_STRIDES_COUNT, Some(&view));
        let at = VIEW_ADDRESSES as usize / 4;
        assert_eq!(table[at + 14..at + 18], [0x1234_5600, 0x42, 0, 0]);
        assert_eq!(table[at + 12..at + 14], [0xdead_beef; 2], "slot 6 untouched");
        let last = at + 2 * (SLOT_STRIDES_COUNT as usize - 1);
        assert_eq!(table[last..], [0x1234_5600, 0x42]);
        assert_eq!(table[..at].iter().filter(|&&w| w != 0xdead_beef).count(), 0, "the strides untouched");
    }

    /// Typed buffer views of integer formats are marked in the table of
    /// strides; float, normalized, raw and structured ones are not.
    #[test]
    fn integer_typed_buffer_views_are_marked_in_the_table_of_strides() {
        use victory_shader::emit::{VIEW_INTEGER, VIEW_SIGNED};
        // Format, dimension (buffer), first element, count, stride, counter, flags.
        let uav = |format, stride, flags| View::Unordered(0, 0, Some([format, 1, 0, 0, 64, stride, 0, 0, flags, 0]));
        assert_eq!(view_kind(&uav(12, 0, 0)), VIEW_INTEGER, "R16G16B16A16_UINT");
        assert_eq!(view_kind(&uav(59, 0, 0)), VIEW_INTEGER | VIEW_SIGNED, "R16_SINT");
        assert_eq!(view_kind(&uav(10, 0, 0)), 0, "R16G16B16A16_FLOAT");
        assert_eq!(view_kind(&uav(58, 0, 0)), 0, "R16_SNORM");
        assert_eq!(view_kind(&uav(39, 0, 1)), 0, "raw");
        assert_eq!(view_kind(&uav(0, 16, 0)), 0, "structured");
        assert_eq!(view_stride(&uav(12, 0, 0)), Some(8));
    }

    /// What may stand for a texture that is not there yet: one of its kind in
    /// another place or size; another one only if asked; nothing a shader
    /// cannot read in its place.
    #[test]
    fn a_slot_shows_on_what_can_stand_for_its_new_texture() {
        let texture = [3, 0, 0, 0, 512, 0, 256, 0x8_0001, 98, 1, 0, 0x105, 0, 0];
        let view = |resource: [u32; 14], format: u32, dimension: u32, address: u32| {
            let mut desc = [0u32; 16];
            (desc[0], desc[1], desc[10], desc[11]) = (format, dimension, address, 0xb);
            View::Placed(false, resource, desc)
        };
        let old = view(texture, 98, 4, 0x1000_0000);
        let mut twice = texture;
        (twice[4], twice[6], twice[7]) = (1024, 512, 0x9_0001);
        let mut square = texture;
        square[6] = 512;
        let mut buffer = texture;
        buffer[0] = 1;
        assert_eq!(kin(&old, &view(texture, 98, 4, 0x1000_0000)), Kin::Same);
        assert_eq!(kin(&old, &view(texture, 98, 4, 0x2000_0000)), Kin::Moved);
        assert_eq!(kin(&old, &view(twice, 98, 4, 0x2000_0000)), Kin::Sized);
        assert_eq!(kin(&old, &view(square, 98, 4, 0x2000_0000)), Kin::Other);
        assert_eq!(kin(&old, &view(twice, 83, 4, 0x2000_0000)), Kin::Other);
        assert_eq!(kin(&old, &view(texture, 98, 9, 0x2000_0000)), Kin::None);
        assert_eq!(kin(&old, &view(buffer, 98, 1, 0x2000_0000)), Kin::None);
        for (kin, kept) in [(Kin::Same, [true; 3]), (Kin::Moved, [false, true, true]), (Kin::Sized, [false, true, true]), (Kin::Other, [false, false, true]), (Kin::None, [false; 3])] {
            assert_eq!([0, 1, 2].map(|keep| kin.kept(keep)), kept, "{kin:?}");
        }
    }

    /// A constant buffer view larger than the host takes is cut to what it
    /// takes: the device, which such a view removes, stays.
    #[test]
    fn an_oversized_constant_buffer_view_leaves_the_device_alive() {
        let Some(host) = host() else {
            return; // no host GPU
        };
        let Some(heap) = HostHeap::new(false, 4) else {
            return;
        };
        // SAFETY: a plain device query.
        let alive = || unsafe { host.device.GetDeviceRemovedReason() }.is_ok();
        // Made first: an allocation that fails on a removed device must not
        // end the test early.
        let (buffer, _) = host.upload_buffer(1 << 20).expect("an upload buffer");
        let memory = vec![0u8; 2 << 20];
        let at = (memory.as_ptr() as u64).next_multiple_of(64 << 10);
        for size in [969_472u32, 896_256] {
            assert!(make(&View::Constant(at, size), heap.cpu(0), false).is_some());
            assert!(alive(), "a view of {size} bytes");
        }
        // SAFETY: a live upload buffer.
        heap.constant_at(1, &buffer, unsafe { buffer.GetGPUVirtualAddress() }, 969_472);
        assert!(alive(), "a view of the list's own memory");
        assert_eq!(constant_bytes(480), 512);
        assert_eq!(constant_bytes(64 << 10), 64 << 10);
        assert_eq!(constant_bytes(u32::MAX), 64 << 10);
    }

    /// Raw and structured buffer views get a raw null, typed ones a typed
    /// null (xmem PR 671).
    #[test]
    fn null_buffer_uavs_encode_the_handle_kind() {
        let ordinary =
            |format, stride, flags| View::Unordered(0, 0, Some([format, 1, 0, 0, 64, stride, 0, 0, flags, 0]));
        let mut buffer = [0; 14];
        buffer[0] = 1;
        let mut placed = [0; 16];
        placed[..10].copy_from_slice(&[0, 1, 0, 0, 64, 16, 0, 0, 0, 0]);
        for (view, format, flags) in [
            // the resource's own description
            (View::Unordered(0, 0, None), DXGI_FORMAT_R32_TYPELESS, D3D12_BUFFER_UAV_FLAG_RAW),
            // raw
            (ordinary(39, 0, 1), DXGI_FORMAT_R32_TYPELESS, D3D12_BUFFER_UAV_FLAG_RAW),
            // structured, placed in memory
            (View::Placed(true, buffer, placed), DXGI_FORMAT_R32_TYPELESS, D3D12_BUFFER_UAV_FLAG_RAW),
            // typed R32_UINT
            (ordinary(42, 0, 0), DXGI_FORMAT_R32_UINT, D3D12_BUFFER_UAV_FLAG_NONE),
        ] {
            let desc = null_buffer_uav_desc(&view);
            assert_eq!(desc.Format, format);
            assert_eq!(desc.ViewDimension, D3D12_UAV_DIMENSION_BUFFER);
            // SAFETY: this description names a buffer.
            let buffer = unsafe { desc.Anonymous.Buffer };
            assert_eq!(buffer.Flags, flags);
            assert_eq!(buffer.StructureByteStride, 0);
        }
    }

    /// Raw, structured and typed nulls in one heap leave the device alive.
    #[test]
    fn null_buffer_uavs_are_accepted_by_the_device() {
        let Some(host) = host() else { return };
        let Some(heap) = HostHeap::new(false, 4) else { return };
        let ordinary =
            |format, stride, flags| View::Unordered(0, 0, Some([format, 1, 0, 0, 64, stride, 0, 0, flags, 0]));
        let mut buffer = [0; 14];
        buffer[0] = 1;
        let mut placed = [0; 16];
        placed[..10].copy_from_slice(&[0, 1, 0, 0, 64, 16, 0, 0, 0, 0]);
        for (slot, view) in [ordinary(39, 0, 1), ordinary(42, 0, 0), View::Placed(true, buffer, placed)]
            .iter()
            .enumerate()
        {
            null_for(view, heap.cpu(slot as u32));
        }
        // SAFETY: a plain device query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    }

    /// A null 3D UAV made on the real device leaves it alive.
    #[test]
    fn null_3d_uav_is_accepted_by_the_device() {
        let Some(host) = host() else {
            return; // no host GPU
        };
        let Some(heap) = HostHeap::new(false, 4) else {
            return;
        };
        let view = View::Unordered(0, 0, Some([28, 8, 0, 0, 0, 0, 0, 0, 0, 0]));
        null_for(&view, heap.cpu(0));
        // SAFETY: a plain device query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    }

    /// Dynamic slots stay taken until given back, and runs do not wrap.
    #[test]
    fn a_structured_view_made_raw_passes_the_host_check() {
        // 100 elements of 20 bytes from element 8, in a copy that starts 32
        // bytes before the view's memory: bytes 192..2192.
        let (first, count) = raw_window(32, 8, 100, 20).unwrap();
        assert_eq!((first, count), (48, 500));
        assert!(buffer_view_ok(DXGI_FORMAT_R32_TYPELESS, first, count, 0, true, 4096));
        // the format a raw view must name; the structured one's is refused
        assert!(!buffer_view_ok(DXGI_FORMAT_UNKNOWN, first, count, 0, true, 4096));
        // past the buffer, not on 16 bytes, no elements
        assert!(!buffer_view_ok(DXGI_FORMAT_R32_TYPELESS, first, count, 0, true, 2000));
        assert!(raw_window(4, 0, 100, 20).is_none());
        assert!(!buffer_view_ok(DXGI_FORMAT_R32_TYPELESS, 0, 0, 0, true, 4096));
        // a structured view the host takes as it is
        assert!(buffer_view_ok(DXGI_FORMAT_UNKNOWN, 1, 10, 12, false, 4096));
    }

    /// The raw twin of a view shows the same bytes: typed and structured ones
    /// that begin on 16 bytes, whole dwords, none past the buffer.
    #[test]
    fn raw_twins_show_the_views_bytes() {
        let (u16s, u32s, none) = (DXGI_FORMAT(57), DXGI_FORMAT(42), DXGI_FORMAT_UNKNOWN);
        assert_eq!(twin_window(u32s, 4, 10, 0, false, 4096), Some((4, 10, 0)));
        assert_eq!(twin_window(u16s, 8, 7, 0, false, 4096), Some((4, 4, 0)));
        // the last dword would reach past the buffer
        assert_eq!(twin_window(u16s, 8, 7, 0, false, 30), Some((4, 3, 0)));
        assert_eq!(twin_window(none, 2, 3, 24, false, 4096), Some((12, 18, 0)));
        assert_eq!(twin_window(DXGI_FORMAT_R32_TYPELESS, 8, 5, 0, true, 4096), Some((8, 5, 0)));
        // where no raw view begins: from the 16 bytes below
        assert_eq!(twin_window(none, 1, 3, 24, false, 4096), Some((4, 20, 8)));
        assert_eq!(twin_window(u32s, 1, 10, 0, false, 4096), Some((0, 11, 4)));
        assert_eq!(twin_window(u32s, 1, 10, 0, false, 4), None);
    }

    /// The raw twin of a buffer view whose description is its own (a raw view,
    /// a structured one made a raw window) is copied from the view, and has
    /// the bytes of a twin made; a structured view off 16 bytes or a typed
    /// one, whose twin is described otherwise, keeps its twin made. Fails
    /// with `VICTORY_TWIN_COPY=0`.
    #[test]
    fn twins_of_raw_views_are_copied_from_the_view() {
        let (Some(host), Some(at), Some(twin)) = (host(), staged(false, 0), staged(false, 1)) else {
            return; // no host GPU here
        };
        let memory = vec![0u64; 1 << 13];
        let start = (memory.as_ptr() as u64).next_multiple_of(4096);
        let bytes = slot_bytes;
        let view = |words: [u32; 10]| {
            let resource: [u32; 14] = [1, 0, 0, 0, 4 * 456, 0, 1, 1 | 1 << 16, 0, 1, 0, 1, 0, 0];
            let mut desc = [0u32; 16];
            desc[..10].copy_from_slice(&words);
            (desc[10], desc[11]) = (start as u32, (start >> 32) as u32);
            View::Placed(false, resource, desc)
        };
        // As `make_twinned` makes a slot's pair, copying or not, over null
        // views.
        let pair = |v: &View, off: bool| {
            TWIN_COPY_TEST.set((off, 0));
            null_buffer_view(at);
            null_buffer_view(twin);
            let made = make_twinned(v, at, Some(twin), false).flatten().is_some();
            let copied = TWIN_COPY_TEST.get().1;
            TWIN_COPY_TEST.set((false, 0));
            (made, bytes(at), bytes(twin), copied)
        };
        // raw, 32 dwords; structured from its first element (a raw window);
        // structured from its second (byte 456: off 16); typed R32_UINT.
        let cases = [
            ("raw", [39, 1, 5768, 0, 0, 0, 32, 0, 1, 0], 1),
            ("structured window", [0, 1, 5768, 0, 0, 0, 4, 456, 0, 0], 1),
            ("structured off 16", [0, 1, 5768, 0, 1, 0, 3, 456, 0, 0], 0),
            ("typed", [42, 1, 5768, 0, 0, 0, 32, 0, 0, 0], 0),
        ];
        let key = start as usize;
        crate::shadow::register(key, start, 4 * 456);
        let seen: Vec<_> = cases.iter().map(|(_, words, _)| (pair(&view(*words), false), pair(&view(*words), true))).collect();
        crate::shadow::unregister(key, start);
        drop(memory);
        for ((name, _, copies), (on, off)) in cases.iter().zip(seen) {
            assert!(on.0 && off.0, "{name}: a view");
            assert_eq!(on.1, off.1, "{name}: the same view");
            assert_eq!(on.2, off.2, "{name}: the twin copied is the twin made");
            assert_eq!((on.3, off.3), (*copies, 0), "{name}: copied (VICTORY_TWIN_COPY=0?)");
            if *copies == 1 {
                assert_eq!(on.2, on.1, "{name}: the twin is the view");
            }
        }
        // SAFETY: a plain query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    }

    /// The bytes of the view descriptor at `at`, a slot of a heap the card
    /// does not see, and of what vkd3d-proton keeps beside it. Its handles
    /// of such heaps say in their 5 low bits the log2 of the offset of that
    /// (its "planar metadata", 16 bytes a slot) from the descriptor, which
    /// begins below them (`d3d12_desc_decode_embedded_resource_va`): read at
    /// the handle itself, the bytes are those of this slot and the next,
    /// moved.
    fn slot_bytes(at: D3D12_CPU_DESCRIPTOR_HANDLE) -> Vec<u8> {
        let host = host().expect("a host");
        // SAFETY: a plain query.
        let step = unsafe { host.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };
        let tag = at.ptr & 31;
        let payload = at.ptr - tag;
        let mut bytes = vec![0u8; step as usize];
        assert!(crate::host::read_into(payload as *const u8, &mut bytes));
        if tag > 1 {
            let mut beside = [0u8; 16];
            assert!(crate::host::read_into((payload + (1 << tag)) as *const u8, &mut beside));
            bytes.extend_from_slice(&beside);
        }
        bytes
    }

    /// Counters counted on each thread's own line sum to what one shared
    /// atomic counts ([`thread_view_counts`]): the log lines say the same
    /// numbers both ways.
    #[test]
    fn thread_counts_sum_to_the_shared_count() {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static OWN: view_counts::Counts<2> = view_counts::Counts::new();
        static SHARED: AtomicU64 = AtomicU64::new(0);
        let threads = view_counts::BANKS + 6;
        std::thread::scope(|s| {
            for t in 0..threads {
                s.spawn(move || {
                    for _ in 0..1000 + t {
                        OWN.add(1);
                        SHARED.fetch_add(1, Relaxed);
                    }
                });
            }
        });
        let shared = SHARED.load(Relaxed);
        assert_eq!(shared, (0..threads as u64).map(|t| 1000 + t).sum::<u64>());
        assert_eq!(OWN.sum(0, false), 0);
        assert_eq!(OWN.sum(1, false), shared, "read");
        assert_eq!(OWN.sum(1, true), shared, "taken");
        assert_eq!(OWN.sum(1, false), 0, "left at 0");
    }

    /// What a slot is made as is made beside the heap and copied in whole: the
    /// slot's descriptor is the one the view has, and each thread makes its
    /// own.
    #[test]
    fn views_are_made_beside_the_heap_and_copied_in() {
        let Some(host) = host() else {
            return; // no host GPU here
        };
        let Some(heap) = HostHeap::new(false, 4) else {
            return;
        };
        let (Some(a), Some(b)) = (staged(false, 0), staged(false, 1)) else {
            return;
        };
        assert_ne!(a.ptr, b.ptr);
        assert_ne!(Some(a.ptr), std::thread::spawn(|| staged(false, 0).map(|h| h.ptr)).join().unwrap());
        let (buffer, _) = host.shared_buffer(1 << 16).unwrap();
        let index = heap.dynamic(1).unwrap();
        let bytes = |at: D3D12_CPU_DESCRIPTOR_HANDLE| {
            let mut bytes = [0u8; 32];
            crate::host::read_into(at.ptr as *const u8, &mut bytes).then_some(bytes)
        };
        heap.raw_at(index, &buffer, 64, 1024);
        let (slot, beside) = (bytes(heap.cpu(index)), bytes(staged(false, 0).unwrap()));
        assert_eq!(slot, beside, "copied as it was made");
        heap.null_raw_at(index);
        assert_ne!(bytes(heap.cpu(index)), slot, "another view since");
        // SAFETY: a plain query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    }

    /// A raw view moved on by some dwords says so in its descriptor, on a
    /// card whose descriptors are what we take them for; on another nothing
    /// is changed.
    #[test]
    fn a_raw_view_is_moved_only_where_its_descriptor_says_where_it_is() {
        let (Some(host), Some(at)) = (host(), staged(false, 1)) else {
            return; // no host GPU here
        };
        let (buffer, _) = host.shared_buffer(1 << 16).unwrap();
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: 8,
                    NumElements: 100,
                    StructureByteStride: 0,
                    Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                },
            },
        };
        // SAFETY: this thread's slot, a live buffer.
        let start = unsafe {
            host.device.CreateShaderResourceView(&buffer, Some(&desc), at);
            buffer.GetGPUVirtualAddress() + 32
        };
        let words = || {
            let mut bytes = [0u8; 32];
            assert!(crate::host::read_into(at.ptr as *const u8, &mut bytes));
            bytes
        };
        let before = words();
        assert!(!move_raw(at, start + 16, 400, 8), "another address");
        assert!(!move_raw(at, start, 404, 8), "another size");
        assert!(!move_raw(at, start, 400, 400), "nothing left");
        assert_eq!(words(), before);
        if move_raw(at, start, 400, 8) {
            let moved = words();
            assert_eq!(moved[..8], (start + 8).to_le_bytes());
            assert_eq!(moved[8..12], 392u32.to_le_bytes());
            assert_eq!(moved[12..], before[12..]);
        } else {
            assert_eq!(words(), before);
        }
    }

    /// Views that begin where no host view can: raw ones off 16 bytes,
    /// structured ones off their elements (and off 16 bytes, where they are
    /// made raw), typed ones off theirs.
    #[test]
    fn views_off_their_elements_are_told() {
        // the colour table bakes' parameter block: raw, 8 bytes into its window
        assert!(off_elements(8, 0, true, 4, true));
        assert!(!off_elements(0, 0, true, 4, true));
        assert!(!off_elements(48, 0, true, 4, true));
        // 456-byte elements: at one of them, on 16 bytes, at neither
        assert!(!off_elements(456, 456, false, 0, true));
        assert!(!off_elements(32, 456, false, 0, true));
        assert!(off_elements(100, 456, false, 0, true));
        // A typed view of 12-byte elements on 16 bytes and not on an element.
        assert!(off_elements(23_702_896, 0, false, 12, true));
        assert!(!off_elements(48, 0, false, 12, true));
        assert!(!off_elements(12, 0, false, 4, true));
        assert!(off_elements(12, 0, false, 8, true));
        // With no raw twin, a structured view is read as raw at its own slot.
        assert!(off_elements(56, 56, false, 0, false));
        assert!(!off_elements(56, 56, false, 0, true));
        assert!(!off_elements(112, 56, false, 0, false));
    }

    /// Such a view is made on a copy of its own bytes, and that copy is the one
    /// brought up to date for it; another's is its buffer's.
    #[test]
    fn views_off_their_elements_get_a_copy_of_their_bytes() {
        let Some(host) = host() else {
            return; // no host GPU here
        };
        let memory = vec![0u64; 1 << 13];
        let mut start = (memory.as_ptr() as u64).next_multiple_of(4096);
        // Pick a page whose `+8` offset is not a multiple of the 456-byte
        // structured element stride inside any loose-window grid (64 KiB..4 MiB):
        // `456 = 8 * 57`, so a random 4 KiB heap page otherwise lands on an
        // element boundary ~1 in 57 runs and legitimately uses the loose window.
        while [64 << 10, 128 << 10, 256 << 10, 512 << 10, 1 << 20, 2 << 20, 4 << 20]
            .iter()
            .any(|&grid| ((start + 8) % grid).is_multiple_of(456))
        {
            start += 4096;
        }
        // SAFETY: a plain CPU-side heap of one view.
        let cpu: ID3D12DescriptorHeap = unsafe {
            host.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 1,
                ..Default::default()
            })
        }
        .unwrap();
        // SAFETY: a live heap.
        let at = unsafe { cpu.GetCPUDescriptorHandleForHeapStart() };
        // Memory placed at `address`, seen as the title passes it: raw, 32
        // dwords, or four 456-byte elements.
        let view = |address: u64, raw: bool| {
            let resource: [u32; 14] = [1, 0, 0, 0, 4 * 456, 0, 1, 1 | 1 << 16, 0, 1, 0, 1, 0, 0];
            let mut desc = [0u32; 16];
            let words = if raw {
                [39, 1, 5768, 0, 0, 0, 32, 0, 1, 0]
            } else {
                [0, 1, 5768, 0, 0, 0, 4, 456, 0, 0]
            };
            desc[..10].copy_from_slice(&words);
            (desc[10], desc[11]) = (address as u32, (address >> 32) as u32);
            View::Placed(false, resource, desc)
        };
        let width = |v: &View| {
            let made = make(v, at, false).expect("a view").expect("a buffer");
            // SAFETY: a live buffer.
            unsafe { made.GetDesc() }.Width
        };
        for (off, raw, len) in [(8, true, 128u64), (8, false, 4 * 456)] {
            let v = view(start + off, raw);
            assert_eq!(width(&v), len.next_multiple_of(256));
            let (copy, address, bytes) = buffer_copy(&v).unwrap();
            assert_eq!((copy.span(), address, bytes), ((start + off, len), start + off, len));
        }
        // Register the backing range so the host copy starts at `start`,
        // independent of the loose memory window that contains the allocation.
        let mut v = view(start, false);
        let View::Placed(_, _, desc) = &mut v else { unreachable!() };
        desc[4] = 1; // FirstElement, at byte offset 456 in the copy
        desc[6] = 3; // NumElements
        let key = start as usize;
        crate::shadow::register(key, start, 4 * 456);
        let made = make(&v, at, false);
        let refreshed = buffer_copy(&v);
        crate::shadow::unregister(key, start);
        let made = made.expect("a view").expect("a buffer");
        let (copy, address, bytes) = refreshed.unwrap();
        assert_eq!((address, bytes), (start + 456, 3 * 456));
        assert_eq!(made, copy.buffer, "the descriptor and refresh share a copy");
        if victory_shader::emit::raw_views() == 0 {
            assert_eq!(copy.span(), (address, bytes));
            eprintln!("the structured slot without a raw twin uses a view-relative copy");
        } else {
            assert_eq!(copy.span(), (start, 4 * 456));
        }
        for (off, raw) in [(16, true), (32, false)] {
            let v = view(start + off, raw);
            let (copy, ..) = buffer_copy(&v).unwrap();
            assert_ne!(copy.span().0, start + off, "its buffer's copy");
            // SAFETY: a live buffer.
            assert_eq!(width(&v), unsafe { copy.buffer.GetDesc() }.Width);
        }
    }

    /// The queue of textures picked by index serves the slots looked at
    /// before first, then the newest write and the oldest in turns; a
    /// slot whose memory is not there is looked at again after
    /// 1, 2, 4 frames up to the limit; and what the pass reports about a
    /// slot written again meanwhile is dropped.
    #[test]
    fn the_texture_queue_serves_the_newest_writes_first() {
        let mut q = TextureQueue::default();
        // Slots 10..18 written in frames 1..9, slot 5 last.
        for i in 0..8u32 {
            q.written(10 + i, u64::from(i) + 1, 0, false);
        }
        q.written(5, 9, 0, false);
        let order: Vec<u32> = q.due(9, 100).into_iter().map(|d| d.0).collect();
        // newest, oldest, newest, oldest, and so on
        assert_eq!(order, [5, 10, 17, 11, 16, 12, 15, 13, 14]);
        assert_eq!(q.due(9, 2).len(), 2);
        assert_eq!(q.census(9), [9, 9, 0, 0, 8]);
        // Slot 17's memory is not mapped: again next frame, then in 2, 4, 4.
        let write = |q: &TextureQueue, index: u32| q.due(u64::MAX, 100).iter().find(|d| d.0 == index).unwrap().1;
        let w17 = write(&q, 17);
        let mut frame = 9;
        for wait in [1, 2, 4, 4] {
            q.later(17, w17, frame, 4);
            assert!(!q.due(frame + wait - 1, 100).iter().any(|d| d.0 == 17));
            frame += wait;
            // Due again, and ahead of every slot never looked at.
            assert_eq!(q.due(frame, 100)[0].0, 17);
        }
        assert_eq!(q.census(9)[2], 1);
        q.done(17, w17);
        assert!(!q.due(u64::MAX, 100).iter().any(|d| d.0 == 17));
        // Uploaded with part of its memory there: kept, with what was there.
        let w16 = write(&q, 16);
        q.partly(16, w16, 12, 4096);
        assert_eq!(q.mapped(16), 4096);
        assert_eq!(q.due(12, 100)[0].0, 16);
        // The title writes slot 16 again while the pass works on it: what
        // the pass then says about the old write changes nothing.
        q.written(16, 13, 0, false);
        q.done(16, w16);
        q.later(16, w16, 13, 4);
        assert_eq!(q.mapped(16), 0);
        assert_eq!(q.due(13, 100)[0].0, 16);
        // A draw that makes the host slot (`seen`) keeps what the queue knows,
        let w15 = write(&q, 15);
        q.partly(15, w15, 20, 8192);
        q.written(15, 14, 0, true);
        assert_eq!(q.mapped(15), 8192);
        // and queues a slot the queue did not hold.
        q.written(99, 14, 0, true);
        assert!(q.due(14, 100).iter().any(|d| d.0 == 99));
        // A write due later (a table's slot) is not handed out before.
        q.written(98, 14, 16, false);
        assert!(!q.due(15, 100).iter().any(|d| d.0 == 98));
        assert!(q.due(16, 100).iter().any(|d| d.0 == 98));
    }

    /// Slots held back for lack of room on the card are not handed out
    /// until their frame, keep their place, are not counted as waiting
    /// for their memory, and all come back at once when the card has room;
    /// a slot written again meanwhile is the title's new write.
    #[test]
    fn slots_held_for_lack_of_room_come_back_when_there_is_room() {
        let mut q = TextureQueue::default();
        for i in 0..4u32 {
            q.written(20 + i, 1, 0, false);
        }
        let due = q.due(1, 100);
        assert_eq!(due.len(), 4);
        // The card is full: slots 20 and 21 are held back until frame 101.
        for &(index, write) in due.iter().filter(|d| d.0 < 22) {
            q.hold(index, write, 101);
        }
        let now: Vec<u32> = q.due(2, 100).into_iter().map(|d| d.0).collect();
        assert!(!now.contains(&20) && !now.contains(&21));
        assert!(now.contains(&22) && now.contains(&23));
        assert_eq!(q.census(2)[2], 0, "held slots do not wait for their memory");
        // Due again at their frame, in the order they had.
        assert_eq!(q.due(101, 100), due);
        // Slot 21 is written again while held: due as written.
        q.written(21, 3, 0, false);
        assert!(q.due(3, 100).iter().any(|d| d.0 == 21));
        // Room again at frame 5: slot 20 is due at once, and only it was
        // still held as it was.
        assert_eq!(q.room(5), 1);
        assert!(q.due(5, 100).iter().any(|d| d.0 == 20));
        assert_eq!(q.room(6), 0);
    }

    /// The queue's due index says what walking every slot says, over
    /// random writes, looks, holds and removals (xmem `00e353f7`'s test).
    #[test]
    fn the_due_index_matches_a_walk_of_every_slot() {
        let by_slot = |[mut a, mut b]: Due| {
            a.sort_unstable_by_key(|v| v.1);
            b.sort_unstable_by_key(|v| v.1);
            [a, b]
        };
        let check = |q: &TextureQueue, at: u64, what: &str| {
            let (due, census) = q.due_from_index(at, true);
            assert_eq!(census, q.census(at), "{what}");
            assert_eq!(by_slot(due.clone()), q.all_due(at), "{what}");
            assert_eq!(q.due_from_index(at, false).1, census, "{what}");
            for max in [0, 1, 7, 100, 4096] {
                assert_eq!(TextureQueue::in_order(due.clone(), max), TextureQueue::in_order(q.all_due(at), max), "{what}");
            }
            assert_eq!(q.by_due.len(), q.slots.len(), "{what}");
        };
        let mut q = TextureQueue::default();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for frame in 1..4000u64 {
            for _ in 0..4 {
                let index = next(300) as u32;
                let write = q.slots.get(&index).map_or(0, |w| w.write) + u64::from(next(8) == 0);
                match next(12) {
                    0 | 1 => q.written(index, frame, frame + next(3), next(4) == 0),
                    2 => q.later(index, write, frame, 1 + next(64)),
                    3 => q.hold(index, write, frame + next(50)),
                    4 if next(20) == 0 => _ = q.room(frame),
                    5 => q.partly(index, write, frame + next(8), 1 + next(4096)),
                    6 => q.recheck(index, write, frame + next(40), (4096, 4096), 1 + next(3), next(3) as u8, frame),
                    7 => q.changed(index, frame, frame + next(5)),
                    8 => q.done(index, write),
                    9 => q.remove(index),
                    _ => {}
                }
            }
            check(&q, frame + next(3), &format!("frame {frame}"));
        }
        check(&q, u64::MAX, "the end");
    }

    /// A written frame too wide for the index's 31 bits is read from the
    /// slot, and a change of the slot at the same due frame reaches the
    /// index (xmem #1218's test).
    #[test]
    fn the_due_index_keeps_wide_frames_and_changes_at_the_same_due() {
        let mut q = TextureQueue::default();
        q.writes = u64::from(u32::MAX);
        let frame = u64::from(DueEntry::WIDE) + 99;
        q.written(9, frame - 5, frame, false);
        let write = u64::from(u32::MAX) + 1;
        let (due, census) = q.due_from_index(frame, true);
        assert_eq!(due, [vec![], vec![(frame - 5, 9, write)]]);
        assert_eq!(census, [1, 1, 0, 0, 5]);
        q.partly(9, write, frame, 4096);
        let (due, census) = q.due_from_index(frame, true);
        assert_eq!(due, [vec![(frame - 5, 9, write)], vec![]]);
        assert_eq!(census, [1, 1, 0, 1, 5]);
        q.done(9, write);
        assert_eq!(q.due_from_index(frame, false).1, [0; 5]);
        assert!(q.by_due.is_empty() && q.kinds == [0, 0]);
    }

    /// Textures of which only the smallest levels are held, packed into
    /// one another's address range (the three of run 188: 0x2c000 bytes
    /// each at full size, their starts 0x2000 and 0x4000 apart): writing
    /// any of them, in any order and again, leaves the others.
    #[test]
    fn packed_neighbours_stay() {
        let mut spans = Spans::default();
        assert_eq!(spans.rule, Rule::Start);
        let at = 0xb_86bf_8000u64;
        let (a, b, c) = (at, at + 0x2000, at + 0x6000);
        assert!(spans.note(105_998, a, a + 0x2c000, true).is_empty());
        assert!(spans.note(106_004, b, b + 0x2c000, true).is_empty());
        assert!(spans.note(108_521, c, c + 0x2c000, true).is_empty());
        // The first written again (as a title does when levels arrive),
        // from another slot too: its span reaches over the other two.
        assert!(spans.note(7, a, a + 0x2c000, true).is_empty());
        assert!(spans.note(106_004, b, b + 0x2c000, true).is_empty());
        let mut all = spans.slots_in(0, u64::MAX);
        all.sort_unstable();
        assert_eq!(all, [7, 105_998, 106_004, 108_521]);
        // A draw makes a slot of the second texture: it is one of them.
        assert!(spans.note(9, b, b + 0x2c000, false).is_empty());
        assert_eq!(spans.by_slot.get(&9), Some(&b));
    }

    /// Small linear material tables of 256 bytes lie a few hundred bytes
    /// apart in one page: they stay together, and only a view that overlaps
    /// one's bytes makes it stale (AntoninMichelq/VIctory-forkAMD 43ec6223).
    #[test]
    fn small_linear_lookup_neighbours_stay() {
        let mut spans = Spans::default();
        let at = 0x1_0900u64;
        for (slot, offset) in [(1, 0), (2, 0x400), (3, 0x800)] {
            assert!(spans.note(slot, at + offset, at + offset + 0x100, true).is_empty());
        }
        assert_eq!(spans.by_slot.len(), 3);
        // A second view of the middle table leaves both neighbours.
        assert!(spans.note(4, at + 0x400, at + 0x500, false).is_empty());
        assert_eq!(spans.by_slot.len(), 4);
        // A real overlap still makes the old table and its views stale.
        let mut stale = spans.note(5, at + 0x480, at + 0x680, true);
        stale.sort_unstable();
        assert_eq!(stale, [2, 4]);
        assert!(spans.by_slot.contains_key(&1) && spans.by_slot.contains_key(&3));
    }

    /// A texture written where another starts replaces it: at the same
    /// address with another length, or inside the block of its smallest
    /// levels. The packed neighbours of the one replaced stay.
    #[test]
    fn a_texture_written_at_the_start_of_another_replaces_it() {
        let mut spans = Spans::default();
        let at = 0x7_0000_0000u64;
        assert!(spans.note(1, at, at + 0x2c000, true).is_empty());
        assert!(spans.note(2, at + 0x2000, at + 0x2e000, true).is_empty());
        // Another length from the same start: slot 1 is stale, slot 2 not.
        assert_eq!(spans.note(3, at, at + 0xb000, true), [1]);
        // A start inside the first 4 KiB of slot 3's texture: stale too.
        assert_eq!(spans.note(4, at + 0x800, at + 0x1800, true), [3]);
        // And the other way: a texture that starts just before one.
        assert_eq!(spans.note(5, at + 0x1800, at + 0x4800, true), [2]);
        let mut left = spans.slots_in(0, u64::MAX);
        left.sort_unstable();
        assert_eq!(left, [4, 5]);
        // Exactly 4 KiB apart: both there.
        assert!(spans.note(6, at + 0x2800, at + 0x3800, true).is_empty());
        // A draw's view that clashes is left out, and nothing is stale.
        assert!(spans.note(8, at + 0x900, at + 0x2900, false).is_empty());
        assert_eq!(spans.by_slot.get(&8), None);
        assert_eq!(spans.by_slot.len(), 3);
    }

    /// A slot written with another texture leaves its old span; the same
    /// view written again changes nothing.
    #[test]
    fn a_slot_rewritten_moves_to_its_new_span() {
        let mut spans = Spans::default();
        assert!(spans.note(1, 0x10000, 0x3c000, true).is_empty());
        assert!(spans.note(2, 0x12000, 0x3e000, true).is_empty());
        assert!(spans.note(1, 0x10000, 0x3c000, true).is_empty());
        assert_eq!(spans.slots_in(0x10000, 0x10001), [1]);
        // Slot 1 now views a texture far away.
        assert!(spans.note(1, 0x90000, 0x91000, true).is_empty());
        assert_eq!(spans.slots_in(0x10000, 0x10001), [] as [u32; 0]);
        assert_eq!(spans.slots_in(0x12000, 0x12001), [2]);
        assert_eq!(spans.slots_in(0x90000, 0x90001), [1]);
        spans.forget(1);
        spans.forget(2);
        assert!(spans.by_start.is_empty() && spans.by_slot.is_empty());
    }

    /// Memory the runtime maps, unmaps or writes names the textures that
    /// are there: among packed neighbours the one whose held levels the
    /// range lies in (it ends where the next one starts), and the ones
    /// that start inside the range.
    #[test]
    fn memory_changed_under_packed_neighbours_names_the_ones_there() {
        let mut spans = Spans::default();
        let at = 0x7_0000_0000u64;
        assert!(spans.note(1, at, at + 0x2c000, true).is_empty());
        assert!(spans.note(2, at + 0x2000, at + 0x2e000, true).is_empty());
        assert!(spans.note(3, at + 0x6000, at + 0x32000, true).is_empty());
        // Inside the first one's held levels.
        assert_eq!(spans.slots_in(at + 0x1000, at + 0x2000), [1]);
        // Inside the second's: not the first, which ends where it starts.
        assert_eq!(spans.slots_in(at + 0x3000, at + 0x4000), [2]);
        // Past the last start: the last one.
        assert_eq!(spans.slots_in(at + 0x20000, at + 0x21000), [3]);
        // A range over all of them.
        assert_eq!(spans.slots_in(at, at + 0x8000), [1, 2, 3]);
        // Past the end of all: none.
        assert_eq!(spans.slots_in(at + 0x32000, at + 0x33000), [] as [u32; 0]);
    }

    /// A write names the textures that hold its bytes: the one that
    /// starts where the write starts, not the neighbour before it, whose
    /// held levels end there.
    #[test]
    fn a_write_at_the_start_of_a_packed_texture_names_it_alone() {
        let mut spans = Spans::default();
        let at = 0x7_0000_0000u64;
        assert!(spans.note(1, at, at + 0x2c000, true).is_empty());
        assert!(spans.note(2, at + 0x2000, at + 0x2e000, true).is_empty());
        assert!(spans.note(3, at + 0x6000, at + 0x32000, true).is_empty());
        // A request that fills the second texture's held levels.
        assert_eq!(spans.slots_in(at + 0x2000, at + 0x6000), [1, 2]);
        assert_eq!(spans.slots_holding(at + 0x2000, at + 0x6000), [2]);
        // From inside the first one's held levels on: both.
        assert_eq!(spans.slots_holding(at + 0x1000, at + 0x3000), [1, 2]);
        // A whole 64 KiB page: every texture that starts in it.
        assert_eq!(spans.slots_holding(at, at + 0x10000), [1, 2, 3]);
        // Past the last start, the last one; past all, or no bytes, none.
        assert_eq!(spans.slots_holding(at + 0x20000, at + 0x21000), [3]);
        assert_eq!(spans.slots_holding(at + 0x32000, at + 0x33000), [] as [u32; 0]);
        assert_eq!(spans.slots_holding(at + 0x2000, at + 0x2000), [] as [u32; 0]);
    }

    /// A write behind the guards' back under a placed texture: a slot
    /// waiting for its first upload is left alone, one uploaded before is
    /// counted, and made due two frames on when that is asked for. (The
    /// ranges are handed over here, not through the list all heaps share.)
    #[test]
    fn a_page_write_makes_an_uploaded_texture_slot_due_when_asked() {
        let Some(heap) = HostHeap::new(false, 8) else {
            return; // no host GPU
        };
        let slots = |at: u64| -> Vec<u32> { heap.texture_slots_due(at, 8).0.into_iter().map(|d| d.0).collect() };
        // 64x64 BC7, one mip, at an address no test and no title uses.
        let at = 0x7fed_0000_0000u64;
        let mut desc = [0u32; 16];
        (desc[10], desc[11]) = (at as u32, (at >> 32) as u32);
        let view = View::Placed(false, [3, 0, 0, 0, 64, 0, 64, 0x1_0001, 98, 1, 0, 0x105, 0, 0], desc);
        assert!(heap.note_buffer(1, Some(&view), false).is_empty());
        let written = [(at, at + 0x1000)];
        // Waiting for its first upload: held, not uploaded, nothing done.
        assert_eq!(heap.slots_written_under(&written, 50, true), [1, 0, 0]);
        let (queued, write) = heap.texture_slots_due(u64::MAX, 8).0[0];
        assert_eq!(queued, 1);
        heap.texture_slot_done(1, write, None);
        assert_eq!(slots(u64::MAX), []);
        // Uploaded and out of the queue. Memory elsewhere: nothing.
        assert_eq!(heap.slots_written_under(&[(at + 0x10_0000, at + 0x10_1000)], 60, true), [0, 0, 0]);
        // Under it, counted only: it stays out of the queue.
        assert_eq!(heap.slots_written_under(&written, 60, false), [1, 1, 0]);
        assert_eq!(slots(u64::MAX), []);
        // Under it, asked for: due two frames on, not before.
        assert_eq!(heap.slots_written_under(&written, 60, true), [1, 1, 1]);
        assert_eq!(slots(61), []);
        assert_eq!(slots(62), [1]);
    }

    /// `VICTORY_STALE_TEXTURES=0`: nothing is ever stale, and a view that
    /// overlaps others is left out of the spans, as before.
    #[test]
    fn never_stale_leaves_overlapping_views_out() {
        let mut spans = Spans { rule: Rule::Never, ..Default::default() };
        assert!(spans.note(1, 0x1000, 0x3000, true).is_empty());
        assert!(spans.note(2, 0x2000, 0x4000, true).is_empty());
        assert!(spans.note(3, 0x1000, 0x2000, true).is_empty());
        assert_eq!(spans.slots_in(0, u64::MAX), [1]);
    }

    /// The rule until run 188 (`VICTORY_STALE_TEXTURES=overlap`): a view
    /// written over memory that older views describe otherwise makes
    /// those stale; views of the same span are one texture's.
    #[test]
    fn a_newer_view_of_other_memory_makes_the_older_stale() {
        let mut spans = Spans { rule: Rule::Overlap, ..Default::default() };
        // Three textures side by side, the first in two slots.
        assert!(spans.note(1, 0x1000, 0x3000, true).is_empty());
        assert!(spans.note(2, 0x1000, 0x3000, true).is_empty());
        assert!(spans.note(3, 0x3000, 0x4000, true).is_empty());
        assert!(spans.note(4, 0x8000, 0x9000, true).is_empty());
        // The same slot written with the same span again: nothing changes.
        assert!(spans.note(2, 0x1000, 0x3000, true).is_empty());
        assert_eq!(spans.slots_in(0x2000, 0x3800), [1, 2, 3]);
        assert_eq!(spans.slots_in(0x4000, 0x8000), [] as [u32; 0]);
        // A draw makes a slot whose view overlaps them: left out, nothing stale.
        assert!(spans.note(9, 0x2000, 0x3800, false).is_empty());
        assert_eq!(spans.slots_in(0x2000, 0x3800), [1, 2, 3]);
        // The title writes a texture over the end of the first and all of
        // the second: their three slots are stale.
        let mut stale = spans.note(5, 0x2000, 0x4000, true);
        stale.sort_unstable();
        assert_eq!(stale, [1, 2, 3]);
        assert_eq!(spans.slots_in(0, u64::MAX), [5, 4]);
        // Another start in the same memory: stale in turn. Another length
        // from the same start too.
        assert_eq!(spans.note(6, 0x2800, 0x3000, true), [5]);
        assert_eq!(spans.note(7, 0x2800, 0x2c00, true), [6]);
        // A slot that moves to another texture leaves its span behind.
        assert!(spans.note(7, 0x8000, 0x9000, true).is_empty());
        assert_eq!(spans.slots_in(0x2800, 0x2c00), [] as [u32; 0]);
        assert_eq!(spans.slots_in(0x8000, 0x8001), [4, 7]);
        spans.forget(4);
        spans.forget(7);
        assert!(spans.by_start.is_empty() && spans.by_slot.is_empty());
    }

    /// Memory the runtime maps under a slot's texture makes the slot due
    /// again from the next frame; a stale slot leaves the queue.
    #[test]
    fn remapped_memory_makes_its_texture_slots_due() {
        let Some(heap) = HostHeap::new(false, 8) else {
            return; // no host GPU
        };
        let slots = |at: u64| -> Vec<u32> { heap.texture_slots_due(at, 8).0.into_iter().map(|d| d.0).collect() };
        // 64x64 BC7, one mip, at an address no test and no title uses.
        let at = 0x7fee_0000_0000u64;
        let view = |address: u64, width: u32| {
            let mut desc = [0u32; 16];
            (desc[10], desc[11]) = (address as u32, (address >> 32) as u32);
            View::Placed(false, [3, 0, 0, 0, width, 0, 64, 0x1_0001, 98, 1, 0, 0x105, 0, 0], desc)
        };
        let len = crate::resource::placed_bytes(&[3, 0, 0, 0, 64, 0, 64, 0x1_0001, 98, 1, 0, 0x105, 0, 0]).unwrap();
        assert!(heap.note_buffer(1, Some(&view(at, 64)), false).is_empty());
        let (queued, write) = heap.texture_slots_due(u64::MAX, 8).0[0];
        assert_eq!(queued, 1);
        heap.texture_slot_done(1, write, None);
        assert_eq!(slots(u64::MAX), []);
        // Memory elsewhere: nothing. Under the texture: due from the next frame.
        remapped((at + 2 * len) as usize, 0x1000);
        remapped(at as usize, 0x1000);
        assert_eq!(heap.texture_slots_remapped(50), 1);
        assert_eq!(slots(50), []);
        assert_eq!(slots(51), [1]);
        // A wider texture written at the same address: slot 1 is stale.
        assert_eq!(heap.note_buffer(2, Some(&view(at, 128)), false), [(1, 0)]);
        assert_eq!(slots(u64::MAX), [2]);
    }

    /// A write of no placed texture view forgets the slot in the spans
    /// whether it goes by their lock or not (`spans_quick`): slots that are
    /// in them stay marked, also one another's view made stale.
    #[test]
    fn writes_of_other_views_leave_the_spans_as_under_their_lock() {
        let Some(heap) = HostHeap::new(false, 8) else {
            return; // no host GPU
        };
        let marked = |slot: u32| heap.spanned.all(u64::MAX).contains(&slot);
        let at = 0x7fed_0000_0000u64;
        let view = |address: u64, width: u32| {
            let mut desc = [0u32; 16];
            (desc[10], desc[11]) = (address as u32, (address >> 32) as u32);
            View::Placed(false, [3, 0, 0, 0, width, 0, 64, 0x1_0001, 98, 1, 0, 0x105, 0, 0], desc)
        };
        assert!(heap.note_buffer(1, Some(&view(at, 64)), false).is_empty());
        assert!(marked(1) && !marked(2));
        // Slot 1 made stale by slot 2: out of `by_slot`, still in `first`.
        assert_eq!(heap.note_buffer(2, Some(&view(at, 128)), false), [(1, 0)]);
        assert!(marked(1) && marked(2));
        assert!(heap.placed.lock().unwrap().first.contains_key(&1));
        // Written with no view: forgotten, under the lock, and unmarked.
        assert!(heap.note_buffer(1, None, false).is_empty());
        assert!(!marked(1) && !heap.placed.lock().unwrap().first.contains_key(&1));
        // A slot never in the spans: nothing there to change.
        assert!(heap.note_buffer(3, None, false).is_empty());
        assert!(heap.note_buffer(2, None, false).is_empty());
        let spans = heap.placed.lock().unwrap();
        assert!(spans.by_slot.is_empty() && spans.by_start.is_empty() && spans.first.is_empty());
        assert!(heap.spanned.all(u64::MAX).is_empty());
    }

    #[test]
    fn a_set_of_slots_holds_what_was_put_in() {
        let set = Slots::new(200);
        for slot in [199, 0, 64, 63, 130, 64] {
            set.put(slot);
        }
        assert_eq!(set.all(u64::MAX), [0, 63, 64, 130, 199]);
        assert_eq!(set.part::<2>(0), [0, 64, 130]);
        assert!(set.remove(64) && !set.remove(64) && !set.remove(5));
        assert_eq!(set.take(), [0, 63, 130, 199]);
        assert!(set.take().is_empty());
    }

    #[test]
    fn spread_scan_visits_each_live_slot_in_its_original_part() {
        let set = Slots::new(201);
        let live: Vec<u32> = (0..201).filter(|slot| slot % 5 != 2).collect();
        for &slot in &live {
            set.put(slot);
        }
        for part in 0..16 {
            let expected: Vec<_> = live.iter().copied().filter(|slot| slot % 16 == part).collect();
            assert_eq!(set.part::<16>(part), expected);
        }
        assert!(set.part::<16>(16).is_empty());
        assert_eq!(set.take(), live);
    }

    /// A slot a draw read through a table leaves the queue; the title's
    /// next write of it waits for its draw, and is due after the grace
    /// frames if none reads it.
    #[test]
    fn slots_read_through_tables_leave_the_texture_queue() {
        let Some(heap) = HostHeap::new(false, 8) else {
            return; // no host GPU
        };
        let frame = 100;
        let slots = |at: u64| -> Vec<u32> { heap.texture_slots_due(at, 8).0.into_iter().map(|d| d.0).collect() };
        let texture = View::Placed(false, [3, 0, 0, 0, 4, 0, 4, 0x1_0001, 28, 1, 0, 0x105, 0, 0], [0; 16]);
        assert!(is_texture_view(&texture));
        heap.queue_texture(2, true, false, frame);
        heap.queue_texture(3, true, false, frame);
        assert_eq!(slots(frame), [3, 2]);
        heap.tabled_in(3, true, frame);
        assert_eq!(slots(frame), [2]);
        // Made in place by the draw that read it: still out.
        heap.queue_texture(3, true, true, frame);
        assert_eq!(slots(frame), [2]);
        // Written again in the next frame: due once the grace frames have
        // passed without a draw that reads it.
        heap.queue_texture(3, true, false, frame + 1);
        assert_eq!(slots(frame + TABLED_GRACE), [2]);
        assert_eq!(slots(frame + 1 + TABLED_GRACE), [3, 2]);
        // The draw comes after all: out again.
        heap.tabled_in(3, true, frame + 1);
        assert_eq!(slots(u64::MAX), [2]);
        // A slot of a table no draw read stays queued; its next write waits.
        heap.tabled_in(2, false, frame + 1);
        assert_eq!(slots(frame + 1), [2]);
        heap.queue_texture(2, true, false, frame + 2);
        assert_eq!(slots(frame + 2), []);
        // Long after the last table, a write is due at once.
        heap.queue_texture(2, true, false, frame + 3 + TABLED_FRAMES);
        assert_eq!(slots(frame + 3 + TABLED_FRAMES), [2]);
    }

    #[test]
    fn dynamic_slots_are_held_until_released() {
        let Some(heap) = HostHeap::new(false, 4) else {
            return; // no host GPU
        };
        let a = heap.dynamic(heap.dynamic - 100).unwrap();
        let b = heap.dynamic(60).unwrap();
        assert_eq!((a, b), (4, 4 + heap.dynamic - 100));
        // 40 left at the end: 50 do not fit until something is given back.
        assert_eq!(heap.dynamic(50), None);
        heap.release(a, 50);
        assert_eq!(heap.dynamic(50), Some(4));
        assert_eq!(heap.dynamic(40), Some(4 + heap.dynamic - 40));
    }

    #[test]
    fn dynamic_search_can_find_a_run_across_the_cursor() {
        let Some(heap) = HostHeap::new(false, 4) else {
            eprintln!("no host descriptor heap; skipped");
            return;
        };
        let first = heap.dynamic(1).unwrap();
        let left = heap.dynamic(2).unwrap();
        let right = heap.dynamic(2).unwrap();
        let rest = heap.dynamic(heap.dynamic - 5).unwrap();
        assert_eq!((first, left, right, rest), (4, 5, 7, 9));

        // Reallocating the left half puts the cursor back in the middle.
        heap.release(left, 2);
        assert_eq!(heap.dynamic(2), Some(left));
        heap.release(left, 2);
        heap.release(right, 2);
        assert_eq!(heap.dynamic(4), Some(left));
        assert_eq!(heap.dynamic(1), None);

        // A free slot at each physical end does not form a two-slot range.
        heap.release(first, 1);
        let last = first + heap.dynamic - 1;
        heap.release(last, 1);
        assert_eq!(heap.dynamic(2), None);
    }

    #[test]
    fn tables_come_from_a_run_and_its_rest_goes_back() {
        let Some(heap) = HostHeap::new(false, 4) else {
            return; // no host GPU
        };
        RUNS_IN_TEST.with(|r| r.set(true));
        let free = || heap.free.load(std::sync::atomic::Ordering::Relaxed);
        let all = free();
        // One run taken whole; the tables follow one another in it.
        assert_eq!((heap.dynamic(3), heap.dynamic(100), heap.dynamic(1)), (Some(4), Some(7), Some(107)));
        assert_eq!(free(), all - SLOT_RUN);
        // A table longer than a quarter of a run is taken alone, after it.
        assert_eq!(heap.dynamic(SLOT_RUN / 4 + 1), Some(4 + SLOT_RUN));
        assert_eq!(free(), all - SLOT_RUN - (SLOT_RUN / 4 + 1));
        // What the run has left is too short for these: it goes back, the
        // next run begins where the search goes on, and no slot is given twice.
        let mut taken = vec![(4, 3), (7, 100), (107, 1), (4 + SLOT_RUN, SLOT_RUN / 4 + 1)];
        for _ in 0..8 {
            let first = heap.dynamic(SLOT_RUN / 4).unwrap();
            assert!(taken.iter().all(|&(at, n)| first + SLOT_RUN / 4 <= at || at + n <= first), "{first} {taken:?}");
            taken.push((first, SLOT_RUN / 4));
        }
        // Given back, with the run this thread still holds counted as taken.
        heap.release_many(&taken);
        let held = SLOT_RUNS.with(|r| r.borrow().iter().find(|e| e.0 == heap.number).map(|e| e.2 - e.1)).unwrap();
        assert_eq!(free(), all - held);
        RUNS_IN_TEST.with(|r| r.set(false));
    }

    #[test]
    fn a_held_run_gives_each_slot_once_and_only_of_its_heap() {
        let mut runs = vec![(7, 10, 20), (9, 0, 512)];
        assert_eq!(take_held(&mut runs, 7, 4), Some(10));
        assert_eq!(take_held(&mut runs, 7, 6), Some(14));
        assert_eq!(take_held(&mut runs, 7, 1), None);
        assert_eq!(take_held(&mut runs, 8, 1), None);
        assert_eq!(take_held(&mut runs, 9, 128), Some(0));
        assert_eq!(runs, [(7, 20, 20), (9, 128, 512)]);
    }

    #[test]
    fn dynamic_slots_bitset_edges() {
        // Non-multiple of 64: tests tail padding bits, word crossings, and cursor wrap.
        let mut s = DynamicSlots::new(200);
        assert_eq!(s.take(63), Some(0));
        assert_eq!(s.take(65), Some(63));
        assert_eq!(s.take(72), Some(128));
        assert_eq!(s.take(1), None);

        // Clearing across word boundaries returns exact taken count (idempotent).
        assert_eq!(s.clear_range(60, 132), 72);
        assert_eq!(s.clear_range(60, 132), 0);
        // Reallocate half to put cursor in the middle of the freed region, then cross it.
        assert_eq!(s.take(36), Some(60));
        assert_eq!(s.clear_range(60, 96), 36);
        assert_eq!(s.take(72), Some(60));
        assert_eq!(s.take(1), None);

        // Free ends do not wrap across physical boundary.
        assert_eq!(s.clear_range(0, 1), 1);
        assert_eq!(s.clear_range(199, 200), 1);
        assert_eq!(s.take(2), None);
        assert_eq!(s.take(1), Some(199));
        assert_eq!(s.take(1), Some(0));
        assert_eq!(s.take(1), None);
    }
}

/// What is known of a record a list's tables hold, in that recording of the
/// list ([`HostHeap::make_listed`]).
#[derive(Clone, Copy)]
pub(crate) struct Listed {
    pub(crate) kind: Option<victory_shader::native::ResourceType>,
    pub(crate) texture: bool,
    /// Precomputed stride/kind word for [`HostHeap::dynamic_word_raw`].
    pub(crate) word: u32,
    /// Read at this epoch of the list ([`crate::host::HostList::epoch`]) with
    /// this depth target tested: up to date; and whether it is that target's.
    pub(crate) ready: (u64, usize, bool),
    /// The title's slot last noted for it, and whether the draw read it.
    pub(crate) tabled: Option<(u32, bool)>,
}

struct ListView {
    recording: u64,
    view: View,
    /// Its descriptor's slot in [`ListViews`]; its raw twin's is the next.
    at: u32,
    twin: bool,
    kept: Kept,
    listed: Listed,
    /// Diagnostics: the numbers of the copies a buffer view was made on (its
    /// buffer's, and its own bytes' or the same), 0 for other views.
    #[cfg(feature = "diagnostics")]
    homes: (u64, u64),
}

const NULL_RUN: u32 = 4096;

struct NullDescs {
    start: usize,
    step: usize,
    _heap: ID3D12DescriptorHeap,
}
// SAFETY: non-shader-visible CPU descriptor heap is read-only after init.
unsafe impl Send for NullDescs {}
// SAFETY: as above.
unsafe impl Sync for NullDescs {}

fn null_descs() -> Option<&'static NullDescs> {
    static NULLS: std::sync::OnceLock<Option<NullDescs>> = std::sync::OnceLock::new();
    NULLS
        .get_or_init(|| {
            let host = host()?;
            let desc = D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: NULL_RUN * 2,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            };
            // SAFETY: plain non-shader-visible CPU heap creation.
            let heap: ID3D12DescriptorHeap = unsafe { host.device.CreateDescriptorHeap(&desc) }.ok()?;
            // SAFETY: plain heap queries.
            let start = unsafe { heap.GetCPUDescriptorHandleForHeapStart() }.ptr;
            let step = unsafe { host.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) }
                as usize;
            for i in 0..NULL_RUN as usize {
                null_view(D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + i * step });
                null_buffer_view(D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + (NULL_RUN as usize + i) * step });
            }
            Some(NullDescs { start, step, _heap: heap })
        })
        .as_ref()
}

/// Static non-shader-visible CPU descriptors for null views so [`HostHeap::make_null`]
/// and [`HostHeap::clear_twin`] copy directly (and batch into [`TABLE_BATCH`]) instead
/// of calling `CreateShaderResourceView` + `CopyDescriptorsSimple` every time.
/// `which == 0`: null 2D texture SRV (`null_view`). `which == 1`: null raw buffer SRV (`null_buffer_view`).
fn null_desc(which: u32) -> Option<D3D12_CPU_DESCRIPTOR_HANDLE> {
    let nulls = null_descs()?;
    let slot = if which == 0 { 0 } else { NULL_RUN as usize };
    Some(D3D12_CPU_DESCRIPTOR_HANDLE {
        ptr: nulls.start + slot * nulls.step,
    })
}

/// Contiguous runs of `NULL_RUN` null texture SRVs and `NULL_RUN` null raw
/// buffer SRVs for batched [`HostHeap::null_dynamic_many`].
fn null_runs() -> Option<(D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_CPU_DESCRIPTOR_HANDLE, u32)> {
    let nulls = null_descs()?;
    Some((
        D3D12_CPU_DESCRIPTOR_HANDLE { ptr: nulls.start },
        D3D12_CPU_DESCRIPTOR_HANDLE { ptr: nulls.start + NULL_RUN as usize * nulls.step },
        NULL_RUN,
    ))
}

/// Whether descriptor copies and resource retirements for a fresh dynamic table
/// are batched into one `CopyDescriptors` call and one retirement lock
/// (`VICTORY_TABLE_BATCH=0` disables; on by default).
pub(crate) fn table_batch() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_TABLE_BATCH") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TABLE_BATCH").is_none_or(|v| v != "0"))
}

struct TableBatch {
    on: bool,
    /// The copies go to `to_starts` and `from_starts` as they come, one
    /// descriptor a range ([`flat_copies`]; read at [`copies_begin`]).
    flat: bool,
    copies: Vec<(usize, usize)>,
    /// Coalesced `(word_ptr, bitmask)` twin bitmap updates flushed once per
    /// 64-slot word in `copies_flush` to avoid per-slot `lock or` cache-line
    /// bouncing across recording threads.
    twin_sets: Vec<(*const std::sync::atomic::AtomicU64, u64)>,
    retired: Vec<ID3D12Resource>,
    kept_dynamic: Vec<ID3D12Resource>,
    /// Recording id that `kept_seen` belongs to (resets on recording change so
    /// repeated resources across all tables of a command list skip COM `AddRef`).
    kept_recording: u64,
    kept_seen: [usize; 64],
    to_starts: Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
    to_sizes: Vec<u32>,
    from_starts: Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
    from_sizes: Vec<u32>,
}

impl Default for TableBatch {
    fn default() -> Self {
        Self {
            on: false,
            flat: false,
            copies: Vec::new(),
            twin_sets: Vec::new(),
            retired: Vec::new(),
            kept_dynamic: Vec::new(),
            kept_recording: 0,
            kept_seen: [0; 64],
            to_starts: Vec::new(),
            to_sizes: Vec::new(),
            from_starts: Vec::new(),
            from_sizes: Vec::new(),
        }
    }
}

impl TableBatch {
    #[inline]
    fn copy(&mut self, to: usize, from: usize) -> bool {
        if self.on {
            self.push_copy(to, from);
        }
        self.on
    }

    #[inline]
    fn push_copy(&mut self, to: usize, from: usize) {
        if self.flat {
            self.to_starts.push(D3D12_CPU_DESCRIPTOR_HANDLE { ptr: to });
            self.from_starts.push(D3D12_CPU_DESCRIPTOR_HANDLE { ptr: from });
        } else {
            self.copies.push((to, from));
        }
    }

    #[inline]
    fn set_twin(&mut self, word: *const std::sync::atomic::AtomicU64, bit: u64) {
        if let Some(last) = self.twin_sets.last_mut()
            && last.0 == word
        {
            last.1 |= bit;
        } else {
            self.twin_sets.push((word, bit));
        }
    }

    #[inline]
    fn seen_or_insert(&mut self, raw: usize) -> bool {
        let slot = raw.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58;
        if self.kept_seen[slot] == raw {
            true
        } else {
            self.kept_seen[slot] = raw;
            false
        }
    }

    #[inline]
    fn keep_dynamic_ref(&mut self, resource: Option<&ID3D12Resource>) -> bool {
        if !self.on {
            return false;
        }
        if let Some(res) = resource {
            let raw = windows::core::Interface::as_raw(res) as usize;
            if !self.seen_or_insert(raw) {
                self.kept_dynamic.push(res.clone());
            }
        }
        true
    }

    #[inline]
    fn keep_dynamic_owned(&mut self, resource: &mut Option<ID3D12Resource>) -> bool {
        if !self.on {
            return false;
        }
        if let Some(res) = resource.take() {
            let raw = windows::core::Interface::as_raw(&res) as usize;
            if !self.seen_or_insert(raw) {
                self.kept_dynamic.push(res);
            }
        }
        true
    }
}

thread_local! {
    static TABLE_BATCH: std::cell::RefCell<TableBatch> = std::cell::RefCell::new(TableBatch::default());
}

fn retire(old: ID3D12Resource) {
    let old = TABLE_BATCH.with(|b| {
        let mut b = b.borrow_mut();
        if b.on {
            b.retired.push(old);
            None
        } else {
            Some(old)
        }
    });
    if let Some(old) = old {
        crate::host::retire_resource(old);
    }
}

/// RAII guard for a fresh dynamic table: flushes batched descriptor copies and
/// retired resources on drop.
pub(crate) struct TableBatchGuard {
    active: bool,
}

impl TableBatchGuard {
    /// Flushes descriptor copies and drains dynamic-slot resources collected
    /// during this table snapshot into the owning command list's keep list.
    pub(crate) fn finish_into(mut self, out: &mut Vec<ID3D12Resource>) {
        if self.active {
            self.active = false;
            copies_flush(Some(out));
        }
    }
}

impl Drop for TableBatchGuard {
    fn drop(&mut self) {
        if self.active {
            copies_flush(None);
        }
    }
}

/// Begins batching [`HostHeap::copy_from`] and resource retirements for a
/// dynamic table on this thread; flushes when the returned guard drops.
pub(crate) fn copies_begin(recording: u64) -> TableBatchGuard {
    if table_batch() {
        TABLE_BATCH.with(|b| {
            let mut b = b.borrow_mut();
            b.on = true;
            b.flat = flat_copies();
            if recording == 0 || b.kept_recording != recording {
                b.kept_seen = [0; 64];
                b.kept_recording = recording;
            }
        });
        TableBatchGuard { active: true }
    } else {
        TableBatchGuard { active: false }
    }
}

/// Whether a table's batch of descriptor copies goes to `CopyDescriptors` as
/// it came, one descriptor a range (`VICTORY_FLAT_COPIES`, on; `=0`: joined
/// into ranges first, as before). The sources are scattered (the list's
/// cache of views, null descriptors): the driver copies them one at a time
/// either way, and the ranges cost more to find than they save (issue #148).
pub(crate) fn flat_copies() -> bool {
    crate::toggled!("VICTORY_FLAT_COPIES")
}

fn fill_ranges(
    step: usize,
    ptrs: impl Iterator<Item = usize>,
    starts: &mut Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
    sizes: &mut Vec<u32>,
) {
    starts.clear();
    sizes.clear();
    for ptr in ptrs {
        match (starts.last(), sizes.last_mut()) {
            (Some(last), Some(size)) if last.ptr + *size as usize * step == ptr => *size += 1,
            _ => {
                starts.push(D3D12_CPU_DESCRIPTOR_HANDLE { ptr });
                sizes.push(1);
            }
        }
    }
}

fn copies_flush(keep_out: Option<&mut Vec<ID3D12Resource>>) {
    #[cfg(feature = "diagnostics")]
    let mut lap = crate::copystat::lap_clock();
    #[cfg(feature = "diagnostics")]
    use crate::copystat::{finer, lap as lapped};
    let (flat, mut copies, mut twin_sets, mut retired, mut kept_dynamic, mut to_starts, mut to_sizes, mut from_starts, mut from_sizes) =
        TABLE_BATCH.with(|b| {
            let mut b = b.borrow_mut();
            b.on = false;
            (
                b.flat,
                std::mem::take(&mut b.copies),
                std::mem::take(&mut b.twin_sets),
                std::mem::take(&mut b.retired),
                std::mem::take(&mut b.kept_dynamic),
                std::mem::take(&mut b.to_starts),
                std::mem::take(&mut b.to_sizes),
                std::mem::take(&mut b.from_starts),
                std::mem::take(&mut b.from_sizes),
            )
        });
    #[cfg(feature = "diagnostics")]
    lapped(finer::FLUSH_TAKEN, 1, &mut lap);
    #[cfg(feature = "diagnostics")]
    let words = twin_sets.len() as u64;
    for (word, mask) in twin_sets.drain(..) {
        // SAFETY: `TableBatchGuard` is scoped inside `State::tables` while the
        // `HostHeap` owning `self.twins` / `self.strides_nonzero` is borrowed and live.
        unsafe {
            (&*word).fetch_or(mask, std::sync::atomic::Ordering::AcqRel);
        }
    }
    #[cfg(feature = "diagnostics")]
    lapped(finer::FLUSH_BITS, words, &mut lap);
    #[cfg(feature = "diagnostics")]
    let kept_n = kept_dynamic.len() as u64;
    if !kept_dynamic.is_empty() {
        if let Some(out) = keep_out {
            out.append(&mut kept_dynamic);
        } else {
            TABLE_BATCH.with(|b| b.borrow_mut().kept_recording = 0);
            crate::host::retire_resources(kept_dynamic.drain(..));
        }
    } else if keep_out.is_none() {
        TABLE_BATCH.with(|b| b.borrow_mut().kept_recording = 0);
    }
    #[cfg(feature = "diagnostics")]
    lapped(finer::FLUSH_KEPT, kept_n, &mut lap);
    if !(if flat { to_starts.is_empty() } else { copies.is_empty() })
        && let Some(host) = host()
    {
        if !flat {
            static STEP: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            // SAFETY: a plain query.
            let step = *STEP.get_or_init(|| unsafe {
                host.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize
            });
            fill_ranges(step, copies.iter().map(|c| c.0), &mut to_starts, &mut to_sizes);
            fill_ranges(step, copies.iter().map(|c| c.1), &mut from_starts, &mut from_sizes);
        }
        #[cfg(feature = "diagnostics")]
        lapped(finer::FLUSH_RANGES, 1, &mut lap);
        // SAFETY: slots of our view heaps and non-shader-visible CPU descriptor heaps;
        // equal total descriptor count on both sides.
        unsafe {
            host.device.CopyDescriptors(
                to_starts.len() as u32,
                to_starts.as_ptr(),
                (!flat).then_some(to_sizes.as_ptr()),
                from_starts.len() as u32,
                from_starts.as_ptr(),
                (!flat).then_some(from_sizes.as_ptr()),
                D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            );
        }
        #[cfg(feature = "diagnostics")]
        lapped(finer::END_COPY, if flat { to_starts.len() } else { copies.len() } as u64, &mut lap);
    }
    #[cfg(feature = "diagnostics")]
    let retired_n = retired.len() as u64;
    if !retired.is_empty() {
        crate::host::retire_resources(retired.drain(..));
    }
    #[cfg(feature = "diagnostics")]
    lapped(finer::FLUSH_RETIRED, retired_n, &mut lap);
    copies.clear();
    to_starts.clear();
    from_starts.clear();
    retired.clear();
    kept_dynamic.clear();
    TABLE_BATCH.with(|b| {
        let mut b = b.borrow_mut();
        if b.copies.capacity() < copies.capacity() {
            b.copies = copies;
        }
        if b.twin_sets.capacity() < twin_sets.capacity() {
            b.twin_sets = twin_sets;
        }
        if b.retired.capacity() < retired.capacity() {
            b.retired = retired;
        }
        if b.kept_dynamic.capacity() < kept_dynamic.capacity() {
            b.kept_dynamic = kept_dynamic;
        }
        if b.to_starts.capacity() < to_starts.capacity() {
            b.to_starts = to_starts;
        }
        if b.to_sizes.capacity() < to_sizes.capacity() {
            b.to_sizes = to_sizes;
        }
        if b.from_starts.capacity() < from_starts.capacity() {
            b.from_starts = from_starts;
        }
        if b.from_sizes.capacity() < from_sizes.capacity() {
            b.from_sizes = from_sizes;
        }
    });
    #[cfg(feature = "diagnostics")]
    lapped(finer::FLUSH_BACK, 1, &mut lap);
}

#[cfg(test)]
mod table_batch_tests {
    use super::fill_ranges;

    #[test]
    fn fill_ranges_coalesces_adjacent_handles() {
        let mut starts = Vec::new();
        let mut sizes = Vec::new();
        fill_ranges(32, [100, 132, 164, 500, 532, 100].into_iter(), &mut starts, &mut sizes);
        let got: Vec<(usize, u32)> = starts.iter().map(|h| h.ptr).zip(sizes.iter().copied()).collect();
        assert_eq!(got, vec![(100, 3), (500, 2), (100, 1)]);
    }

    /// `VICTORY_FLAT_COPIES` (on): a table's copies go to the driver as they
    /// came, the same descriptor pairs the ranges would make. (Fails at `=0`.)
    #[test]
    fn a_batch_hands_its_copies_as_they_came() {
        // One table's copies: the sources scattered, a run in the middle.
        let pairs = vec![(1000, 50_000), (1032, 70_000), (1064, 70_032), (1096, 9_000), (2000, 9_032)];
        let mut b = super::TableBatch { on: true, flat: super::flat_copies(), ..Default::default() };
        for &(to, from) in &pairs {
            assert!(b.copy(to, from));
        }
        assert!(b.copies.is_empty(), "the copies wait to be joined into ranges (VICTORY_FLAT_COPIES=0)");
        let flat: Vec<(usize, usize)> = b.to_starts.iter().zip(&b.from_starts).map(|(t, f)| (t.ptr, f.ptr)).collect();
        assert_eq!(flat, pairs);
        let (mut to, mut to_sizes, mut from, mut from_sizes) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        fill_ranges(32, pairs.iter().map(|c| c.0), &mut to, &mut to_sizes);
        fill_ranges(32, pairs.iter().map(|c| c.1), &mut from, &mut from_sizes);
        let each = |starts: &[super::D3D12_CPU_DESCRIPTOR_HANDLE], sizes: &[u32]| -> Vec<usize> {
            starts.iter().zip(sizes).flat_map(|(s, &n)| (0..n as usize).map(move |k| s.ptr + k * 32)).collect()
        };
        let ranged: Vec<(usize, usize)> = each(&to, &to_sizes).into_iter().zip(each(&from, &from_sizes)).collect();
        assert_eq!(ranged, flat);
    }
}

/// The descriptors a thread made for one recording of a list, by the record
/// they were made from, in a heap the card does not see.
///
/// The title's culling and lighting dispatches each bind a table of their own
/// that differs in one constant buffer, and the same thirty views beside it:
/// each was found, checked, made and brought up to date anew for every
/// dispatch, some 2,500 indirect dispatches in the one recording job the
/// frame waits for last (timeline waits-2: 24 of 65 ms). Here a list makes a
/// view once, as it makes a table once (`crate::draw::State::tables`), and
/// copies its descriptor.
#[inline]
fn list_view_key(words: [u32; 3]) -> u64 {
    (u64::from(words[1]) << 32) | u64::from(words[2])
}

struct ListViews {
    recording: u64,
    cleared_frame: u64,
    buf_gen: u64,
    tex_gen: u64,
    heap: ID3D12DescriptorHeap,
    step: usize,
    start: usize,
    /// 1024-entry L1 direct-mapped front cache (`u32::MAX` = empty, 16 KiB) in
    /// front of `index` so repeated table views resolve without hash probes.
    fast: [(u64, u32); 1024],
    /// Compact key -> entry index map so hash table probes stay in L1 cache.
    index: std::collections::HashMap<u64, u32, std::hash::BuildHasherDefault<crate::host::AddressHash>>,
    entries: Vec<ListView>,
}

impl ListViews {
    /// 16,384 CPU-only descriptor slots (8,192 SRV/UAV views + raw twins).
    const SLOTS: u32 = 16_384;

    #[inline(always)]
    fn fast_slot(key: u64) -> usize {
        (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 54) as usize
    }

    fn new() -> Option<ListViews> {
        let host = host()?;
        // SAFETY: plain object creation.
        unsafe {
            let heap: ID3D12DescriptorHeap = host
                .device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: Self::SLOTS,
                    ..Default::default()
                })
                .ok()?;
            let step = host.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
            LIST_VIEWS_SLOTS.set((start, start + Self::SLOTS as usize * step));
            Some(ListViews {
                recording: 0,
                cleared_frame: 0,
                buf_gen: 0,
                tex_gen: 0,
                heap,
                step,
                start,
                fast: [(0, u32::MAX); 1024],
                index: Default::default(),
                entries: Vec::new(),
            })
        }
    }

    fn slot(&self, i: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        debug_assert!(i < Self::SLOTS && !windows::core::Interface::as_raw(&self.heap).is_null());
        D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.start + i as usize * self.step }
    }
}

thread_local! {
    static LIST_VIEWS: std::cell::RefCell<Option<ListViews>> = const { std::cell::RefCell::new(None) };
}

/// Outcome of [`HostHeap::make_listed`]: avoids dropping and re-reading views
/// (such as per-draw ring-buffer CBVs) that intentionally bypass `ListViews`.
pub(crate) enum MakeListed {
    Cached(u32, Listed),
    NotCached(View),
    Empty,
}

/// Calls `f` with a shared reference to the cached `View` at `entry_idx` in
/// `recording`, avoiding a `View::clone()` on every `readable` call.
pub(crate) fn with_listed_view<R>(recording: u64, entry_idx: u32, f: impl FnOnce(&View) -> R) -> Option<R> {
    LIST_VIEWS.with(|views| {
        let views = views.borrow();
        let views = views.as_ref().filter(|v| v.recording == recording)?;
        views.entries.get(entry_idx as usize).map(|e| f(&e.view))
    })
}

/// Calls `f` with a shared reference to the cached `View` matching `words` in
/// `recording`, avoiding `descriptor::view` global slab lookups and `View::clone()`
/// on `fresh_tables` hits.
pub(crate) fn with_listed_view_by_words<R>(recording: u64, words: [u32; 3], f: impl FnOnce(&View) -> R) -> Option<R> {
    if recording == 0 || words[0] != super::VIEW_TAG {
        return None;
    }
    let key = list_view_key(words);
    LIST_VIEWS.with(|views| {
        let views = views.borrow();
        let views = views.as_ref().filter(|v| v.recording == recording)?;
        let (fk, fi) = views.fast[ListViews::fast_slot(key)];
        let idx = if fi != u32::MAX && fk == key {
            fi
        } else {
            *views.index.get(&key)?
        };
        let entry = views.entries.get(idx as usize)?;
        (entry.recording == recording).then(|| f(&entry.view))
    })
}

/// As [`with_listed_view_by_words`], with the entry's index and what is
/// known of it in `recording` (for a walk that leaves an entry made readable
/// at this epoch already, as a making does: `crate::draw::State::tables`).
pub(crate) fn with_listed_by_words<R>(recording: u64, words: [u32; 3], f: impl FnOnce(u32, Listed, &View) -> R) -> Option<R> {
    if recording == 0 || words[0] != super::VIEW_TAG {
        return None;
    }
    let key = list_view_key(words);
    LIST_VIEWS.with(|views| {
        let views = views.borrow();
        let views = views.as_ref().filter(|v| v.recording == recording)?;
        let (fk, fi) = views.fast[ListViews::fast_slot(key)];
        let idx = if fi != u32::MAX && fk == key { fi } else { *views.index.get(&key)? };
        let entry = views.entries.get(idx as usize)?;
        (entry.recording == recording).then(|| f(idx, entry.listed, &entry.view))
    })
}

/// Notes what is known of entry `entry_idx` in `recording` (O(1) direct index).
pub(crate) fn note_listed_at(recording: u64, entry_idx: u32, listed: Listed) {
    LIST_VIEWS.with(|views| {
        if let Some(views) = views.borrow_mut().as_mut().filter(|v| v.recording == recording)
            && let Some(entry) = views.entries.get_mut(entry_idx as usize)
        {
            entry.listed = listed;
        }
    });
}

/// Whether a list makes a view its tables hold once (`VICTORY_LIST_VIEWS=0`:
/// for every table).
pub(crate) fn list_views() -> bool {
    crate::toggled!("VICTORY_LIST_VIEWS")
}

/// Whether per-thread [`ListViews`] descriptors persist across command-list
/// recordings when no buffer shadow or texture host copy changed
/// (`VICTORY_LIST_VIEWS_KEEP=0`: clear on every recording).
fn list_views_keep() -> bool {
    crate::toggled!("VICTORY_LIST_VIEWS_KEEP")
}

/// Diagnostics of the views a thread's cache of views makes anew (issue
/// #148, views kept; counted with `VICTORY_CALL_KINDS=1`,
/// `crate::copystat::views`): their class, the copy a buffer view is made
/// on, the device's part of the making, what a clear for buffers drops,
/// and which thread made the same record before.
#[cfg(feature = "diagnostics")]
mod views_diag {
    use super::{ListView, View, view_elements};
    use crate::copystat::views as v;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    use windows::Win32::Graphics::Direct3D12::*;

    thread_local! {
        /// ns of the device's view makings of buffer views on this thread.
        static DEVICE_NS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        /// This thread's number among those that made views.
        static ME: std::cell::Cell<u32> = const { std::cell::Cell::new(u32::MAX) };
    }

    const THREADS: usize = 256;
    static NEXT_THREAD: AtomicU32 = AtomicU32::new(0);
    /// Each thread's clears of its cache of views so far.
    static EPOCHS: [AtomicU32; THREADS] = [const { AtomicU32::new(0) }; THREADS];

    fn me() -> usize {
        ME.with(|m| {
            if m.get() == u32::MAX {
                m.set(NEXT_THREAD.fetch_add(1, Relaxed) % THREADS as u32);
            }
            m.get() as usize
        })
    }

    pub(super) fn device_ns() -> u64 {
        DEVICE_NS.with(std::cell::Cell::get)
    }

    thread_local! {
        /// An atomic of this thread's alone, for the uncontended reference.
        static OWN: std::sync::atomic::AtomicU64 = const { std::sync::atomic::AtomicU64::new(0) };
    }

    /// A buffer view making's `shadow::find`, begun at TSC `started`, by the
    /// way it answered; then, once a making, the references: the timer alone
    /// and an atomic add of this thread's own ([`crate::copystat::atoms`]).
    pub(super) fn found_time(started: u64) {
        use crate::copystat::{atom, atoms as a, tsc};
        let cycles = tsc().wrapping_sub(started);
        crate::shadow::view_find_ended();
        atom(if crate::shadow::last_find_quick() { a::FIND_QUICK } else { a::FIND_MAP }, 1, cycles);
        let t = tsc();
        atom(a::EMPTY, 1, tsc().wrapping_sub(t));
        OWN.with(|own| {
            let t = tsc();
            std::hint::black_box(own.fetch_add(1, Relaxed));
            atom(a::LOCAL_ADD, 1, tsc().wrapping_sub(t));
        });
    }

    /// The device's makings of a buffer view began at `at` (timed) and end now.
    pub(super) fn device_time(at: Option<crate::clock::Instant>) {
        if let Some(at) = at {
            let ns = at.elapsed().as_nanos() as u64;
            DEVICE_NS.with(|d| d.set(d.get() + ns));
        }
    }

    /// The class of `view` ([`crate::copystat::views`]).
    fn class(view: &View) -> u8 {
        let unordered = matches!(view, View::Unordered(..) | View::Placed(true, ..));
        match view_elements(view) {
            Some((_, true, _)) => {
                if unordered {
                    v::RAW_UAV
                } else {
                    v::RAW_SRV
                }
            }
            Some((stride, false, _)) if stride > 0 => {
                if unordered {
                    v::STRUCT_UAV
                } else {
                    v::STRUCT_SRV
                }
            }
            Some(_) => {
                if unordered {
                    v::TYPED_UAV
                } else {
                    v::TYPED_SRV
                }
            }
            None => match view {
                View::Shader(_, Some(d)) if d[1] == D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE.0 as u32 => v::OTHER,
                View::Shader(..) | View::Unordered(..) | View::Placed(..) => v::TEXTURE,
                _ => v::OTHER,
            },
        }
    }

    /// The ask of a buffer view's making, as [`super::buffer_srv`] and
    /// [`super::buffer_uav`] make it: the title address and bytes of its
    /// buffer, and the start, bytes and kind of its elements
    /// ([`super::view_home`]).
    fn ask(view: &View) -> Option<(u64, u64, u64, u64, (u32, bool, u32))> {
        const BUFFER: u32 = 1;
        let (address, len, words, unordered): (u64, u64, &[u32; 10], bool) = match view {
            View::Placed(unordered, resource, desc) if resource[0] == BUFFER => (
                u64::from(desc[10]) | u64::from(desc[11]) << 32,
                u64::from(resource[4]) | u64::from(resource[5]) << 32,
                desc[..10].try_into().ok()?,
                *unordered,
            ),
            View::Shader(r, Some(d)) if d[1] == BUFFER => {
                let (data, len) = crate::resource::buffer_bytes(*r as crate::object::This)?;
                (data as u64, len, d, false)
            }
            View::Unordered(r, _, Some(d)) if d[1] == BUFFER => {
                let (data, len) = crate::resource::buffer_bytes(*r as crate::object::This)?;
                (data as u64, len, d, true)
            }
            _ => return None,
        };
        if len == 0 {
            return None;
        }
        // SAFETY: buffer views' union members.
        let (first, count, kind) = unsafe {
            if unordered {
                let d = super::uav_desc(words);
                let b = d.Anonymous.Buffer;
                (b.FirstElement, b.NumElements, (b.StructureByteStride, b.Flags.0 & D3D12_BUFFER_UAV_FLAG_RAW.0 != 0, d.Format.0 as u32))
            } else {
                let d = super::srv_desc(words);
                let b = d.Anonymous.Buffer;
                (b.FirstElement, b.NumElements, (b.StructureByteStride, b.Flags.0 & D3D12_BUFFER_SRV_FLAG_RAW.0 != 0, d.Format.0 as u32))
            }
        };
        let unit = if kind.0 > 0 {
            u64::from(kind.0)
        } else if kind.1 {
            4
        } else {
            crate::resource::element(kind.2).map_or(0, |(bytes, _)| bytes)
        };
        Some((address, len, address + first * unit, u64::from(count) * unit, kind))
    }

    /// The copies a making of buffer view `view` takes now: its buffer's,
    /// and the one it is made on (its own bytes', or the same).
    fn home_now(view: &View) -> Option<(Arc<crate::shadow::Shadow>, Arc<crate::shadow::Shadow>)> {
        let (address, len, start, bytes, kind) = ask(view)?;
        let shadow = crate::shadow::find(address, len)?;
        let home = super::view_home(shadow.clone(), start, bytes, kind);
        Some((shadow, home))
    }

    /// Whether a making of `view` now would take the copies numbered
    /// `homes`, looked at without making or taking any.
    fn same_now(view: &View, homes: (u64, u64)) -> bool {
        let Some((address, len, start, bytes, _)) = ask(view) else {
            return false;
        };
        if crate::shadow::answer(address, len).is_none_or(|s| s.id() != homes.0) {
            return false;
        }
        homes.1 == homes.0 || crate::shadow::exact_there(start, bytes).is_some_and(|s| s.id() == homes.1)
    }

    #[derive(Clone, Copy)]
    struct Seen {
        homes: (u64, u64),
        thread: u32,
        epoch: u32,
        frame: u64,
    }

    type SeenMap = std::collections::HashMap<u64, Seen, std::hash::BuildHasherDefault<crate::host::AddressHash>>;
    const SHARDS: usize = 64;
    /// The last making of each record, by its key, over the last frames; and
    /// the frame each shard was last swept at.
    static SEEN: [std::sync::Mutex<Option<(SeenMap, u64)>>; SHARDS] = [const { std::sync::Mutex::new(None) }; SHARDS];
    /// Frames a making is remembered.
    const FRAMES: u64 = 8;

    /// How the record `key` was made before ([`crate::copystat::views`]),
    /// and this making (on copies `homes`) noted.
    fn again(key: u64, homes: (u64, u64)) -> u8 {
        let me = me();
        let epoch = EPOCHS[me].load(Relaxed);
        let frame = crate::frame::current();
        let shard = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) as usize % SHARDS;
        let mut guard = SEEN[shard].lock().unwrap_or_else(|e| e.into_inner());
        let (map, swept) = guard.get_or_insert_with(|| (SeenMap::default(), 0));
        let way = match map.get(&key) {
            Some(s) if frame.saturating_sub(s.frame) <= FRAMES => {
                let moved = u8::from(s.homes != homes);
                let base = if s.thread as usize == me {
                    v::SAME_THREAD
                } else if EPOCHS[s.thread as usize].load(Relaxed) == s.epoch {
                    v::ALIVE
                } else {
                    v::CLEARED
                };
                base + moved
            }
            _ => v::FIRST,
        };
        map.insert(key, Seen { homes, thread: me as u32, epoch, frame });
        if map.len() > 4096 && *swept != frame {
            *swept = frame;
            map.retain(|_, s| frame.saturating_sub(s.frame) <= FRAMES);
        }
        way
    }

    /// A view was made anew for record `key` in `ns` (the making, `view_at`,
    /// the device): counted; the numbers of the copies a buffer view was
    /// made on.
    pub(super) fn made(view: &View, key: u64, ns: [u64; 3]) -> (u64, u64) {
        let buffer = view_elements(view).is_some();
        let (homes, home, probe) = if buffer {
            let at = crate::clock::Instant::now();
            let got = home_now(view);
            let probe = at.elapsed().as_nanos() as u64;
            match got {
                Some((main, home)) => {
                    let kind = if !Arc::ptr_eq(&main, &home) {
                        v::OWN
                    } else {
                        match (main.is_window(), main.in_place()) {
                            (false, true) => v::IN_PLACE,
                            (false, false) => v::COPY,
                            (true, true) => v::WINDOW_IN_PLACE,
                            (true, false) => v::WINDOW_COPY,
                        }
                    };
                    ((main.id(), home.id()), Some(kind), probe)
                }
                None => ((0, 0), Some(v::NO_COPY), probe),
            }
        } else {
            ((0, 0), None, 0)
        };
        crate::copystat::view_made(class(view), matches!(view, View::Placed(..)), home, [ns[0], ns[1], ns[2], probe]);
        crate::copystat::view_again(buffer, again(key, homes));
        homes
    }

    /// A view not kept in the cache: counted.
    pub(super) fn not_kept(view: &View) {
        let way = match *view {
            View::Constant(address, size) if address != 0 && size != 0 => {
                if crate::shadow::with_in_place(address, u64::from(size), |_, _, _, _, _| ()).is_some() {
                    v::CB_IN_PLACE
                } else {
                    match crate::shadow::answer(address, u64::from(size)) {
                        Some(s) if s.in_place() => v::CB_IN_PLACE,
                        Some(_) => v::CB_COPY,
                        None => v::CB_NONE,
                    }
                }
            }
            _ => v::NOT_KEPT_OTHER,
        };
        crate::copystat::view_not_kept(way);
    }

    /// The thread's cache of views drops `entries`; `for_buffers`: because
    /// buffers changed.
    pub(super) fn cleared(entries: &[ListView], for_buffers: bool) {
        EPOCHS[me()].fetch_add(1, Relaxed);
        if !for_buffers || crate::copystat::lap_clock().is_none() {
            return;
        }
        let (mut same, mut moved) = (0, 0);
        for e in entries.iter().filter(|e| e.homes != (0, 0)).take(4096) {
            if same_now(&e.view, e.homes) {
                same += 1;
            } else {
                moved += 1;
            }
        }
        crate::copystat::views_cleared(entries.len() as u64, same, moved);
    }
}

#[cfg(test)]
mod keep_checked_tests {
    /// `VICTORY_KEEP_SHOWN=checked`: a texture of the same description
    /// elsewhere stands for the new one only where both memories begin and
    /// end alike (a move), not where a streamer gave the slot another texture
    /// of that size and format, nor where a memory cannot be read.
    #[test]
    fn a_moved_texture_is_kept_only_with_the_same_ends() {
        let memory: Vec<u8> = (0..64 * 1024u32).map(|i| (i * 31 + i / 4096) as u8).collect();
        let mut moved = memory.clone();
        let mut other = memory.clone();
        // (The middle of a move may still differ: only the ends are compared.)
        moved[20_000] ^= 0xff;
        other[64 * 1024 - 1] ^= 1;
        let mut small = memory.clone();
        small[5000] ^= 1;
        let all = [memory.as_slice(), moved.as_slice(), other.as_slice(), small.as_slice()];
        let base = |i: usize| (i as u64 + 1) << 32;
        let read = |at: u64, out: &mut [u8]| {
            let Some(bytes) = all.get(((at >> 32) as usize).wrapping_sub(1)) else {
                return false;
            };
            let offset = (at & 0xffff_ffff) as usize;
            match bytes.get(offset..offset + out.len()) {
                Some(src) => {
                    out.copy_from_slice(src);
                    true
                }
                None => false,
            }
        };
        let len = memory.len() as u64;
        assert!(super::same_ends(base(0), base(1), len, read));
        assert!(!super::same_ends(base(0), base(2), len, read));
        // Unreadable (no such memory) or no address: not kept.
        assert!(!super::same_ends(base(0), base(7), len, read));
        assert!(!super::same_ends(0, base(1), len, read));
        // Under 8 KiB: compared whole.
        assert!(super::same_ends(base(0), base(1), 6000, read));
        // (Past the first 4 KiB of one under 8 KiB: compared too.)
        assert!(!super::same_ends(base(0), base(3), 6000, read));
    }
}
