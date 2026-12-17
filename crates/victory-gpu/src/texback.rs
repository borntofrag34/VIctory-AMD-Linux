//! Textures shaders write that the title's own code then reads on the CPU.
//! On the console the CPU and the GPU share memory, so what a compute pass
//! stores into a texture is in title memory for the CPU to read. Here it stays
//! in the texture's host copy. The title's ocean is one: its wave passes write
//! a 256x256 height map (R32_FLOAT) and a displacement map (R32G32_FLOAT), and
//! its CPU code samples both, which is what boats float on; it read memory
//! nothing had written (run rw1, `VICTORY_READ_WATCH=1`: about 30 places in
//! the title read those two kinds), and boats sank.
//!
//! Inland water is the same, through a render target as well
//! (trustno1-coder/VIctory-NVIDIA PR 4674, issue 4533): a 256x256 R8_UNORM
//! target around the player (128 where the water is calm), read about ten
//! times a second, and, when the player enters a river, lookup tables
//! compute passes write (2048x128 and 4096x64 R8_UINT, 4096x64 R16_UINT).
//! Without them rivers and pools pushed the player and vehicles out like a
//! strong current. 64x64 R8G8_UINT was read once.
//!
//! For textures of the kinds in `VICTORY_TEXTURE_BACK` (comma-separated
//! `<width>x<height>f<format>`; unset or `1`: the four ocean formats found by
//! the upstream trace and the five above; `0`: none), a list copies the mip
//! and slices exposed by each bound texture UAV, and the whole of a render
//! target a draw or a clear writes (`VICTORY_TEXTURE_BACK_TARGETS=0`: not
//! targets), into a read-back buffer when it closes. Once the list
//! has run, those texels are tiled into the texture's title memory.
//! The periodic landing log counts valid UAV bindings on readbacks that
//! reach the write to title memory. It follows the existing `copied` counter.
//! Overlapping bindings count separately. Copied and skipped subresources
//! count each mip and slice once per texture per landed list.
//!
//! shortcut: by kind, not by texture: textures of those kinds the title never
//! reads are copied back too (about a megabyte per such list). The copy shows
//! what the list's last write left; a title read in between sees the frame
//! before, as it would before the console's GPU has run.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

use windows::Win32::Graphics::Direct3D12::*;

use crate::object::This;

/// The kinds copied back: (width, height, format).
fn kinds() -> &'static [(u64, u32, u32)] {
    static KINDS: OnceLock<Vec<(u64, u32, u32)>> = OnceLock::new();
    KINDS.get_or_init(|| {
        const DEFAULT: &str =
            "256x256f41,256x256f16,64x64f16,128x128f36,256x256f61,64x64f50,2048x128f62,4096x64f62,4096x64f57";
        let list = match std::env::var("VICTORY_TEXTURE_BACK").as_deref() {
            Ok("1") | Err(_) => DEFAULT.to_owned(),
            Ok(spec) => spec.to_owned(),
        };
        let kinds: Vec<(u64, u32, u32)> = list
            .split(',')
            .filter_map(|k| {
                let (size, format) = k.trim().split_once('f')?;
                let (w, h) = size.split_once('x')?;
                Some((w.parse().ok()?, h.parse().ok()?, format.parse().ok()?))
            })
            .collect();
        if !kinds.is_empty() {
            tracing::info!(?kinds, "textures of these kinds that shaders write are copied back into title memory (VICTORY_TEXTURE_BACK)");
        }
        kinds
    })
}

/// The title format when `resource` is of a kind copied back.
pub(crate) fn wanted_format(resource: This) -> Option<u32> {
    let kinds = kinds();
    if kinds.is_empty() {
        return None;
    }
    let kind = crate::resource::texture_kind(resource)?;
    kinds.contains(&kind).then_some(kind.2)
}

static TILE_WARNING: std::sync::Once = std::sync::Once::new();

/// An outstanding write to a specific allocation. Mapping and resource
/// changes invalidate only the writes that could touch the replaced memory.
struct Ticket {
    owner: usize,
    at: usize,
    end: usize,
    valid: AtomicBool,
}

#[derive(Default)]
struct Tracking {
    tickets: Vec<Weak<Ticket>>,
    /// The same tickets by the address their allocation starts at, for a
    /// page remap to ask only those near its page ([`by_address`]). Kept
    /// whatever the switch says: `VICTORY_AB` flips it while the title runs.
    by_start: BTreeMap<usize, Vec<Weak<Ticket>>>,
    /// No ticket of `by_start` holds more bytes than this: how far before a
    /// remapped page a ticket that reaches into it can start. It only grows
    /// while `by_start` holds a ticket.
    longest: usize,
    landed: Landed,
    /// Reused tiling buffer so water/texture readbacks avoid allocating and
    /// zero-filling up to 512 KiB per readback on the relay thread.
    scratch: Vec<u8>,
}

static TRACKED: LazyLock<Mutex<Tracking>> = LazyLock::new(Mutex::default);
static TRACKING: AtomicBool = AtomicBool::new(false);

/// Pooled D3D12 READBACK buffers `(capacity, resource)` reused across frames
/// so water readbacks avoid per-frame `CreateCommittedResource` + `Release`.
const POOL_MAX: usize = 64;
struct PooledReadback(u64, ID3D12Resource);
// SAFETY: D3D12 resources are free-threaded; buffers are only returned to the
// pool after their command list is dropped/reset post-GPU completion.
unsafe impl Send for PooledReadback {}
static READBACK_POOL: Mutex<Vec<PooledReadback>> = Mutex::new(Vec::new());

fn acquire_readback(host: &crate::host::Host, total: u64) -> Option<(u64, ID3D12Resource)> {
    let min_cap = total.max(1);
    let max_cap = min_cap.saturating_mul(2).max(256 << 10);
    {
        let mut pool = READBACK_POOL.lock().unwrap_or_else(|e| e.into_inner());
        let mut best: Option<(usize, u64)> = None;
        for (i, entry) in pool.iter().enumerate() {
            if entry.0 >= min_cap && entry.0 <= max_cap && best.is_none_or(|(_, cap)| entry.0 < cap) {
                best = Some((i, entry.0));
            }
        }
        if let Some((idx, _)) = best {
            let entry = pool.swap_remove(idx);
            return Some((entry.0, entry.1));
        }
    }
    let buffer = host.read_back_buffer(min_cap)?;
    Some((min_cap, buffer))
}

fn return_readback(cap: u64, buffer: ID3D12Resource) {
    let mut pool = READBACK_POOL.lock().unwrap_or_else(|e| e.into_inner());
    if pool.len() < POOL_MAX {
        pool.push(PooledReadback(cap, buffer));
    }
}

impl Tracking {
    /// A ticket for `[at, end)`, the memory of texture `owner`.
    fn track(&mut self, owner: usize, at: usize, end: usize) -> Arc<Ticket> {
        let ticket = Arc::new(Ticket { owner, at, end, valid: AtomicBool::new(true) });
        self.tickets.retain(|weak| weak.strong_count() != 0);
        self.tickets.push(Arc::downgrade(&ticket));
        // By address too: the dead ones out first, as above, and the reach
        // starts anew once none is left.
        self.by_start.retain(|_, there| {
            there.retain(|weak| weak.strong_count() != 0);
            !there.is_empty()
        });
        if self.by_start.is_empty() {
            self.longest = 0;
        }
        self.longest = self.longest.max(end.saturating_sub(at));
        self.by_start.entry(at).or_default().push(Arc::downgrade(&ticket));
        ticket
    }

    /// Ends the tickets that `matches`, every ticket looked at; how many
    /// were looked at, and how many of them it ended (for
    /// `crate::remapparts`).
    fn invalidate(&mut self, matches: impl Fn(&Ticket) -> bool) -> (u64, u64) {
        let (mut looked, mut ended) = (0, 0);
        self.tickets.retain(|weak| {
            looked += 1;
            let Some(ticket) = weak.upgrade() else { return false };
            if matches(&ticket) {
                ticket.valid.store(false, Ordering::Release);
                ended += 1;
            }
            true
        });
        (looked, ended)
    }

    /// Ends the tickets whose allocation `[at, at + len)` reaches into; how
    /// many were looked at, and how many of them it ended. `by_address`:
    /// only those that start where such a ticket can start are looked at,
    /// which ends the same ones as looking at all of them.
    fn remapped(&mut self, at: usize, len: usize, by_address: bool) -> (u64, u64) {
        let end = at.saturating_add(len);
        let reached = |ticket: &Ticket| at < ticket.end && ticket.at < end;
        if !by_address {
            return self.invalidate(reached);
        }
        // Diagnostics: what there is to look at, and whether the page lies
        // in the span of addresses the tickets hold (what their bounds
        // alone would have told).
        crate::remapparts::count(crate::remapparts::Count::TicketStarts, self.by_start.len() as u64);
        #[cfg(feature = "diagnostics")]
        if let (Some((&first, _)), Some((&last, _))) = (self.by_start.first_key_value(), self.by_start.last_key_value())
            && first < end
            && at < last.saturating_add(self.longest)
        {
            crate::remapparts::count(crate::remapparts::Count::TicketSpan, 1);
        }
        // A ticket that reaches into the range starts before its end, and
        // ends after its start: so less than the longest ticket's bytes
        // before it.
        let from = at.saturating_sub(self.longest);
        let (mut looked, mut ended) = (0, 0);
        for weak in self.by_start.range(from..end).flat_map(|(_, there)| there) {
            looked += 1;
            let Some(ticket) = weak.upgrade() else { continue };
            if reached(&ticket) {
                ticket.valid.store(false, Ordering::Release);
                ended += 1;
            }
        }
        (looked, ended)
    }
}

/// `VICTORY_TEXBACK_BY_ADDRESS` (on unless `0`): a page remap of the title's
/// asks the tickets by address ([`Tracking::by_start`]) and looks only at
/// those that start near its page; `=0`: every ticket alive is looked at for
/// every page, as before. The same tickets end either way. (Issue #148: at
/// the boat save's pool a slow frame remapped 270 to 550 pages and each
/// looked at 87 to 206 tickets, 0.3 to 0.4 ms of the title's thread, and no
/// ticket ended.)
fn by_address() -> bool {
    crate::toggled!("VICTORY_TEXBACK_BY_ADDRESS")
}

/// Says once, in every build, how a page remap asks the tickets (at the
/// host's start): what tells an arm of `VICTORY_TEXBACK_BY_ADDRESS` in its
/// log.
pub(crate) fn say_by_address_once() {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        if by_address() {
            tracing::info!("read-back tickets: asked by address at a page remap (VICTORY_TEXBACK_BY_ADDRESS on; =0: all of them looked at for each page)");
        } else {
            tracing::info!("read-back tickets: all of them looked at for each remapped page (VICTORY_TEXBACK_BY_ADDRESS=0)");
        }
    });
}

fn tracked() -> std::sync::MutexGuard<'static, Tracking> {
    TRACKED.lock().unwrap_or_else(|e| e.into_inner())
}

fn track(owner: usize, at: usize, end: usize) -> Arc<Ticket> {
    let ticket = tracked().track(owner, at, end);
    TRACKING.store(true, Ordering::Relaxed);
    ticket
}

fn invalidate(matches: impl Fn(&Ticket) -> bool) {
    if TRACKING.load(Ordering::Relaxed) {
        tracked().invalidate(matches);
    }
}

pub(crate) fn released(owner: usize) {
    invalidate(|ticket| ticket.owner == owner);
}

pub(crate) fn replaced(at: usize) {
    invalidate(|ticket| ticket.at == at);
}

pub(crate) fn remapped(at: usize, len: usize) {
    use crate::remapparts::{Count, count};
    let (looked, ended) = remapped_counted(at, len);
    count(Count::Tickets, looked);
    count(Count::TicketsEnded, ended);
}

/// [`remapped`]'s work: how many tickets it looked at, and how many it ended.
fn remapped_counted(at: usize, len: usize) -> (u64, u64) {
    if !TRACKING.load(Ordering::Relaxed) {
        return (0, 0);
    }
    tracked().remapped(at, len, by_address())
}

pub(crate) struct Target {
    pub(crate) copy: Arc<crate::resource::HostTexture>,
    layout: victory_formats::texture::Layout,
    format: u32,
    ticket: Arc<Ticket>,
    subresources: BTreeSet<u32>,
    bindings: u64,
    restricted_bindings: u64,
}

impl Target {
    pub(crate) fn new(resource: This, format: u32, view: Option<&[u32; 10]>) -> Option<Self> {
        // Keep the host copy independently of the title's resource lifetime.
        let copy = crate::resource::host_copy(resource)?;
        let _mapping = crate::watch::title_memory_reading();
        let (layout, at, size) = crate::resource::title_texture(resource)?;
        let end = at.checked_add(size).filter(|&end| at != 0 && end > at)?;
        let ticket = track(resource as usize, at, end);
        let mut target = Self {
            copy, layout, format, ticket, subresources: BTreeSet::new(),
            bindings: 0, restricted_bindings: 0,
        };
        target.include(view);
        (!target.subresources.is_empty()).then_some(target)
    }

    pub(crate) fn owner(&self) -> usize { self.ticket.owner }

    /// Whether the ticket is still valid: the texture's memory has not been
    /// reused or remapped since it was registered. A stale target is
    /// registered again, so that the read-back goes to the memory the
    /// texture is in now.
    pub(crate) fn fresh(&self) -> bool { self.ticket.valid.load(Ordering::Acquire) }

    /// Whether the title layout can accept any subresource after a GPU copy.
    pub(crate) fn can_tile(&self) -> bool {
        if self.layout.addressable() {
            return true;
        }
        TILE_WARNING.call_once(|| {
            let first = self.subresources.first().copied();
            let mips = self.layout.desc.mips;
            tracing::warn!(
                format = self.format, layout = ?self.layout.desc,
                first_mip = first.map(|i| i % mips), first_slice = first.map(|i| i / mips),
                subresources = self.subresources.len(),
                "skipping texture readback because the title layout has no address equation"
            );
        });
        false
    }

    /// A texture UAV can write one mip and the array slices in its view.
    /// The default view covers mip zero of every slice.
    pub(crate) fn include(&mut self, words: Option<&[u32; 10]>) {
        let slices = self.layout.desc.depth;
        let (mip, first, count, plane) = match words.map(crate::descriptor::host::uav_desc) {
            None => (0, 0, slices, 0),
            Some(desc) => match desc.ViewDimension {
                D3D12_UAV_DIMENSION_TEXTURE2D => {
                    // SAFETY: the member named by ViewDimension.
                    let v = unsafe { desc.Anonymous.Texture2D };
                    (v.MipSlice, 0, 1, v.PlaneSlice)
                }
                D3D12_UAV_DIMENSION_TEXTURE2DARRAY => {
                    // SAFETY: the member named by ViewDimension.
                    let v = unsafe { desc.Anonymous.Texture2DArray };
                    (v.MipSlice, v.FirstArraySlice, v.ArraySize, v.PlaneSlice)
                }
                _ => return,
            },
        };
        let mips = self.layout.desc.mips;
        // UINT_MAX means every remaining slice from FirstArraySlice.
        let end = if count == u32::MAX { Some(slices) } else { first.checked_add(count) };
        if plane == 0 && mip < mips && let Some(end) = end.filter(|&end| first < end && end <= slices) {
            self.bindings += 1;
            self.restricted_bindings += u64::from(mips > 1 || end - first < slices);
            self.subresources.extend((first..end).map(|slice| slice * mips + mip));
        }
    }
}

struct Subresource {
    index: u32,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    rows: u32,
}

/// The readback resources and the allocation the pixels belong to.
pub(crate) struct Back {
    buffer: Option<ID3D12Resource>,
    capacity: u64,
    subresources: Vec<Subresource>,
    layout: victory_formats::texture::Layout,
    ticket: Arc<Ticket>,
    bindings: u64,
    restricted_bindings: u64,
}

impl Drop for Back {
    fn drop(&mut self) {
        if let Some(buffer) = self.buffer.take() {
            return_readback(self.capacity, buffer);
        }
    }
}

impl Back {
    pub(crate) fn range(&self) -> (usize, usize) {
        (self.ticket.at, self.ticket.end)
    }
}

/// Records a host copy from a texture already in COPY_SOURCE.
pub(crate) fn record(list: &ID3D12GraphicsCommandList, target: Target) -> Option<Back> {
    if target.subresources.is_empty() || !target.ticket.valid.load(Ordering::Acquire) {
        return None;
    }
    let host = crate::host::host()?;
    let texture = &target.copy.texture;
    // SAFETY: a live texture kept through the command list's state tracking.
    let desc = unsafe { texture.GetDesc() };
    let mut subresources = Vec::with_capacity(target.subresources.len());
    let mut total = 0u64;
    for index in target.subresources {
        let offset = total.checked_next_multiple_of(u64::from(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT))?;
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut rows = 0;
        // SAFETY: outputs for one subresource of the live texture.
        unsafe {
            host.device.GetCopyableFootprints(&desc, index, 1, offset, Some(&mut footprint), Some(&mut rows), None, None);
        }
        // The tiler reads pitched rows, including padding after the last row.
        let format = footprint.Footprint;
        let pitched = u64::from(format.RowPitch)
            .checked_mul(u64::from(rows))?
            .checked_mul(u64::from(format.Depth))?;
        total = footprint.Offset.checked_add(pitched)?;
        subresources.push(Subresource { index, footprint, rows });
    }
    let (capacity, buffer) = acquire_readback(host, total)?;
    for sub in &subresources {
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(&buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: sub.footprint },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: sub.index },
        };
        // SAFETY: an open list; the texture is in the copy-source state.
        unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
    }
    Some(Back {
        buffer: Some(buffer), capacity, subresources, layout: target.layout, ticket: target.ticket,
        bindings: target.bindings, restricted_bindings: target.restricted_bindings,
    })
}

#[derive(Default)]
struct Landed {
    copies: u64,
    bindings: u64,
    restricted_bindings: u64,
    copied_subresources: u64,
    skipped_subresources: u64,
}

#[cfg(all(test, feature = "diagnostics"))]
pub(crate) fn landed_counts() -> [u64; 5] {
    let tracked = TRACKED.lock().unwrap_or_else(|e| e.into_inner());
    let t = &tracked.landed;
    [t.copies, t.bindings, t.restricted_bindings, t.copied_subresources, t.skipped_subresources]
}

/// Once the list has run, tile its texels back into the same title allocation.
pub(crate) fn land(back: &Back) {
    static STALE: AtomicU64 = AtomicU64::new(0);
    let _mapping = crate::watch::title_memory_reading();
    let mut tracked = TRACKED.lock().unwrap_or_else(|e| e.into_inner());
    if !back.ticket.valid.load(Ordering::Acquire) {
        let skipped = STALE.fetch_add(1, Ordering::Relaxed) + 1;
        if skipped.is_power_of_two() {
            tracing::info!(skipped, "skipping texture readbacks whose title allocation changed");
        }
        return;
    }
    let (at, end) = back.range();
    let size = end - at;
    let mips = back.layout.desc.mips;
    let elem = back.layout.desc.element_bytes as usize;
    let full_cover = back.layout.size as usize == size && {
        let mut covered = 0usize;
        for Subresource { index, .. } in &back.subresources {
            let mip = (*index % mips) as usize;
            if let Some(m) = back.layout.mips.get(mip) {
                covered = covered.saturating_add(m.width as usize * m.height as usize * m.depth as usize * elem);
            }
        }
        covered == size
    };
    if tracked.scratch.len() < size {
        tracked.scratch.resize(size, 0);
    }
    let tiled = &mut tracked.scratch[..size];
    // Keep title bytes the subresources do not cover; when all subresources
    // cover every byte of the allocation, tiling overwrites `tiled` completely.
    if !full_cover && !crate::host::read_into(at as *const u8, tiled) {
        return;
    }
    let Some(buffer) = back.buffer.as_ref() else {
        return;
    };
    let mut data = std::ptr::null_mut();
    // SAFETY: our read-back buffer, written by the list that has run.
    unsafe {
        if buffer.Map(0, None, Some(&mut data)).is_err() || data.is_null() {
            return;
        }
    }
    for Subresource { index, footprint, rows } in &back.subresources {
        let (mip, slice) = (index % mips, index / mips);
        let f = footprint.Footprint;
        let pitch = f.RowPitch as usize;
        let depth_pitch = pitch * *rows as usize;
        let len = depth_pitch * f.Depth as usize;
        // SAFETY: the subresource's part of the mapped buffer.
        let linear = unsafe { std::slice::from_raw_parts(data.cast::<u8>().add(footprint.Offset as usize), len) };
        if let Err(e) = back.layout.tile(tiled, mip, slice, linear, pitch, depth_pitch) {
            TILE_WARNING.call_once(|| tracing::warn!(?e, mip, slice, "a texture copied back could not be tiled"));
            // SAFETY: mapped above.
            unsafe { buffer.Unmap(0, None) };
            return;
        }
    }
    // SAFETY: mapped above.
    unsafe { buffer.Unmap(0, None) };
    crate::host::copy_mapped(at as *mut u8, tiled.as_ptr(), size, true);
    let totals = &mut tracked.landed;
    let copied_subresources = back.subresources.len() as u64;
    totals.copies += 1;
    totals.bindings += back.bindings;
    totals.restricted_bindings += back.restricted_bindings;
    totals.copied_subresources += copied_subresources;
    totals.skipped_subresources += u64::from(mips) * u64::from(back.layout.desc.depth) - copied_subresources;
    if totals.copies == 1 || totals.copies.is_multiple_of(128) {
        tracing::info!(copied = totals.copies, bytes = size, bindings = totals.bindings,
            restricted_bindings = totals.restricted_bindings, copied_subresources = totals.copied_subresources,
            skipped_subresources = totals.skipped_subresources, "texture readback landed");
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: usize = 64 << 10;
    /// A page of the title's, somewhere in its pager's second window.
    const P: usize = 0x7_4185_0000 + 37 * PAGE;

    fn valid(ticket: &Arc<Ticket>) -> bool {
        ticket.valid.load(Ordering::Acquire)
    }

    /// A remapped page ends the tickets that hold a byte of it and no other:
    /// one over its start, one over its end, one inside, one that holds it
    /// whole from far before, and none of those that end where it starts or
    /// start where it ends. Asked by address or all looked at.
    #[test]
    fn a_remapped_page_ends_the_tickets_it_reaches_into_and_no_other() {
        // Start, end, and whether `[P, P + PAGE)` holds a byte of it.
        let cases = [
            (P - 0x8000, P, false),
            (P - 0x8000, P + 1, true),
            (P - 0x4000, P + 0x4000, true),
            (P, P + 0x1000, true),
            (P + 0x1000, P + 0x2000, true),
            (P + PAGE - 0x4000, P + PAGE + 0x4000, true),
            (P + PAGE - 1, P + PAGE + 0x8000, true),
            (P + PAGE, P + PAGE + 0x8000, false),
            (P - 8 * PAGE, P + 8 * PAGE, true),
            (P - 8 * PAGE, P, false),
            (P + PAGE, P + 9 * PAGE, false),
            (0x1_0000, 0x2_0000, false),
            (P + (1 << 34), P + (1 << 34) + PAGE, false),
        ];
        for by_address in [true, false] {
            let mut t = Tracking::default();
            let tickets: Vec<Arc<Ticket>> =
                cases.iter().enumerate().map(|(i, case)| t.track(100 + i, case.0, case.1)).collect();
            let (looked, ended) = t.remapped(P, PAGE, by_address);
            for (ticket, case) in tickets.iter().zip(cases) {
                assert_eq!(valid(ticket), !case.2, "by address {by_address}: {:#x}..{:#x}", case.0, case.1);
            }
            assert_eq!(ended, 7, "by address {by_address}");
            if by_address {
                assert!((7..13).contains(&looked), "not all of them are looked at: {looked}");
            } else {
                assert_eq!(looked, 13, "all of them are looked at");
            }
        }
    }

    /// Two pages one after the other, the second after the first changed the
    /// tickets: one ended by the first is ended again by the second (as when
    /// all are looked at), a ticket made anew where the first page ended one
    /// is left by the second page and ended by the first page's next remap.
    #[test]
    fn a_second_page_after_the_first_changed_the_tickets() {
        for by_address in [true, false] {
            let mut t = Tracking::default();
            let first = t.track(1, P, P + PAGE);
            let both = t.track(2, P + PAGE - 0x1000, P + PAGE + 0x1000);
            let second = t.track(3, P + PAGE + 0x2000, P + 2 * PAGE);
            let beyond = t.track(4, P + 2 * PAGE, P + 3 * PAGE);
            assert_eq!(t.remapped(P, PAGE, by_address).1, 2, "by address {by_address}");
            assert_eq!([valid(&first), valid(&both), valid(&second), valid(&beyond)], [false, false, true, true]);
            // The list that held the first one is done, and the texture is
            // written again: a new ticket at the same address.
            drop(first);
            let again = t.track(1, P, P + PAGE);
            assert_eq!(t.remapped(P + PAGE, PAGE, by_address).1, 2, "by address {by_address}");
            assert_eq!([valid(&again), valid(&both), valid(&second), valid(&beyond)], [true, false, false, true]);
            assert_eq!(t.remapped(P, PAGE, by_address).1, 2, "by address {by_address}");
            assert_eq!([valid(&again), valid(&both), valid(&second), valid(&beyond)], [false, false, false, true]);
        }
    }

    /// A ticket made after a remap is found by the next one: in the page,
    /// longer than any ticket before it and starting pages before the page,
    /// and after every ticket went (when the reach begins anew).
    #[test]
    fn a_ticket_made_after_a_remap_is_found_by_the_next() {
        for by_address in [true, false] {
            let mut t = Tracking::default();
            let small = t.track(1, P + 0x1000, P + 0x2000);
            assert_eq!(t.remapped(P + PAGE, PAGE, by_address).1, 0, "by address {by_address}");
            assert!(valid(&small));
            let new = t.track(2, P + PAGE + 0x100, P + PAGE + 0x200);
            let long = t.track(3, P - 3 * PAGE, P + PAGE + 1);
            assert_eq!(t.remapped(P + PAGE, PAGE, by_address).1, 2, "by address {by_address}");
            assert_eq!([valid(&small), valid(&new), valid(&long)], [true, false, false]);
            drop((small, new, long));
            let short = t.track(4, P + PAGE - 0x10, P + PAGE);
            assert_eq!(t.remapped(P + PAGE, PAGE, by_address).1, 0, "by address {by_address}");
            let over = t.track(5, P - PAGE, P + PAGE + 0x10);
            assert_eq!(t.remapped(P + PAGE, PAGE, by_address).1, 1, "by address {by_address}");
            assert_eq!([valid(&short), valid(&over)], [true, false]);
        }
    }

    /// Asked by address, the same tickets end as when all are looked at:
    /// 20,000 steps of tickets made (16 bytes to 512 KiB, some at the same
    /// address), dropped, released, replaced and pages remapped (one to
    /// three, and none), on both, compared after each step.
    #[test]
    fn asked_by_address_the_same_tickets_end_as_looked_at_one_by_one() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |below: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) as usize) % below
        };
        let (mut by, mut all) = (Tracking::default(), Tracking::default());
        let mut held: Vec<(Arc<Ticket>, Arc<Ticket>)> = Vec::new();
        let (mut ended_in_all, mut remaps) = (0, 0);
        for step in 0..20_000 {
            match next(10) {
                0..=3 => {
                    let at = P + next(48) * PAGE + [0, 0, 0x1000, 0xfff0][next(4)];
                    let len = [0x10, 0x1000, 0x8000, PAGE, 4 * PAGE, 8 * PAGE][next(6)];
                    let owner = next(64);
                    held.push((by.track(owner, at, at + len), all.track(owner, at, at + len)));
                }
                4 if !held.is_empty() => {
                    held.swap_remove(next(held.len()));
                }
                5 => {
                    let owner = next(64);
                    by.invalidate(|ticket| ticket.owner == owner);
                    all.invalidate(|ticket| ticket.owner == owner);
                }
                6 => {
                    let at = P + next(48) * PAGE;
                    by.invalidate(|ticket| ticket.at == at);
                    all.invalidate(|ticket| ticket.at == at);
                }
                _ => {
                    let (at, len) = (P + next(56) * PAGE, next(4) * PAGE);
                    let (looked, ended) = by.remapped(at, len, true);
                    let walked = all.remapped(at, len, false);
                    assert_eq!(ended, walked.1, "step {step}: {at:#x} + {len:#x}");
                    assert!(looked <= walked.0, "step {step}: {looked} looked at, {} alive", walked.0);
                    ended_in_all += walked.1;
                    remaps += 1;
                }
            }
            for (a, b) in &held {
                assert_eq!(valid(a), valid(b), "step {step}: {:#x}..{:#x}", a.at, a.end);
            }
            if held.len() > 96 {
                held.drain(..48);
            }
        }
        // The steps did end tickets, or nothing was compared.
        assert!(remaps > 5_000 && ended_in_all > 5_000, "{remaps} remaps ended {ended_in_all}");
    }

    /// `VICTORY_TEXBACK_BY_ADDRESS=0`: a remapped page looks at every ticket
    /// alive, as before; without the variable only at those near it. The
    /// same ticket ends.
    #[test]
    fn the_switch_at_0_looks_at_every_ticket() {
        const CHILD: &str = "VICTORY_TEST_TEXBACK_BY_ADDRESS";
        let Some(arm) = std::env::var_os(CHILD) else {
            for arm in ["0", "unset"] {
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child.args(["--exact", std::thread::current().name().unwrap(), "--nocapture"]).env(CHILD, arm);
                child.env_remove("VICTORY_AB");
                match arm {
                    "0" => child.env("VICTORY_TEXBACK_BY_ADDRESS", "0"),
                    _ => child.env_remove("VICTORY_TEXBACK_BY_ADDRESS"),
                };
                assert!(child.status().unwrap().success(), "arm {arm}");
            }
            return;
        };
        let below = track(1, 0x1_0000, 0x2_0000);
        let there = track(2, P + 0x1000, P + 0x2000);
        let above = track(3, P + (1 << 34), P + (1 << 34) + PAGE);
        let (looked, ended) = remapped_counted(P, PAGE);
        assert_eq!(ended, 1);
        assert_eq!([valid(&below), valid(&there), valid(&above)], [true, false, true]);
        if arm == "0" {
            assert!(!by_address());
            assert_eq!(looked, 3, "every ticket is looked at");
        } else {
            assert!(by_address());
            assert_eq!(looked, 1, "the one in the page alone");
        }
    }

    #[test]
    fn only_readbacks_for_changed_allocations_are_invalidated() {
        let first = track(91, 0x1000, 0x2000);
        let next = track(92, 0x2000, 0x3000);
        let far = track(93, 0x4000, 0x5000);

        remapped(0x0f00, 0x200);
        assert!(!first.valid.load(Ordering::Acquire));
        assert!(next.valid.load(Ordering::Acquire));
        replaced(0x2000);
        assert!(!next.valid.load(Ordering::Acquire));
        assert!(far.valid.load(Ordering::Acquire));

        released(93);
        assert!(!far.valid.load(Ordering::Acquire));
        assert!(track(94, 0x2000, 0x3000).valid.load(Ordering::Acquire));
    }
}
