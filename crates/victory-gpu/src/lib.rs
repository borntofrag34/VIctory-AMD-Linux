//! D3D12.X on host D3D12.
//!
//! D3D12.X records commands from code inlined into the title, which writes
//! packets into the command list while its put pointer is below a limit and
//! calls the list's method otherwise. Our lists keep the limits at zero, so
//! every command arrives here as a call, to be run on host D3D12. The
//! title's GPU addresses are CPU addresses (console memory is unified).
//!
//! [`device`] is the device object titles create, [`dxgi`] its adapter side,
//! [`resource`] heaps and resources, [`fence`] fences, [`queue`] command
//! queues, [`list`] command allocators and lists, [`descriptor`]
//! descriptor heaps, [`root`] root signatures, [`query`] query heaps,
//! [`signature`] command signatures, [`pipeline`] pipeline states,
//! [`frame`] frame pacing, [`object`] what all console graphics objects
//! share, [`console`] which console model the title sees. Planned:
//! `present` (swap chain).

#[cfg(windows)]
mod ambient;
#[cfg(windows)]
mod lightprobe;
#[cfg(windows)]
mod texlate;
mod texlist;
#[cfg(windows)]
mod texstore;
#[cfg(all(windows, feature = "diagnostics"))]
mod capture;
#[cfg(windows)]
mod compose;
#[cfg(windows)]
mod dxc;
pub mod console;
mod arena;
mod byheap;
#[cfg(all(windows, feature = "diagnostics"))]
mod rootgap;
/// The title's streamed chunks from their placement to their release: a
/// root view's refresh ends with the chunk it starts in
/// (`VICTORY_ROOT_VIEW_CHUNK`, on), and diagnostics builds count the write
/// detection's work in them (`VICTORY_STREAMED_COUNT=1`); issue #138, the
/// hooks are `victory_hle::streamed_chunks`.
#[cfg(windows)]
pub mod streamed;
mod wc;
#[cfg(windows)]
mod census;
mod clock;
#[cfg(all(windows, feature = "diagnostics"))]
mod copystat;
#[cfg(feature = "mimalloc")]
mod heap;
#[cfg(all(feature = "mimalloc", not(all(windows, feature = "diagnostics"))))]
#[global_allocator]
static HEAP: heap::Heap = heap::Heap;
#[cfg(all(windows, feature = "diagnostics"))]
mod faultbook;
#[cfg(windows)]
mod cores;
pub mod descriptor;
pub mod device;
#[cfg(windows)]
mod draw;
#[cfg_attr(not(windows), allow(dead_code))]
mod drawcount;
pub mod dxgi;
#[cfg(windows)]
pub mod external;
pub mod fence;
pub mod frame;
#[cfg(windows)]
mod framegen;
#[cfg(all(windows, feature = "diagnostics"))]
mod book;
mod hairtables;
#[cfg(windows)]
mod host;
#[cfg(windows)]
pub mod hwrt;
#[cfg(windows)]
mod indirect;
#[cfg(windows)]
mod inplace;
#[cfg(windows)]
mod port;
#[cfg(windows)]
mod port_cbv;
#[cfg(windows)]
pub mod port_descriptors;
#[cfg(windows)]
mod port_journal;
#[cfg(windows)]
mod port_rt;
#[cfg(windows)]
mod land;
pub mod list;
pub mod object;
pub mod pipeline;
#[cfg(windows)]
mod picked;
#[cfg(windows)]
mod pool;
#[cfg(all(windows, feature = "diagnostics"))]
mod popwatch;
#[cfg(windows)]
mod primitive;
pub mod query;
pub mod queue;
pub mod remapparts;
#[cfg(all(windows, feature = "diagnostics"))]
pub mod replay;
#[cfg(windows)]
mod residency;
pub mod resource;
pub mod root;
#[cfg(windows)]
mod safecopy;
#[cfg(windows)]
mod sampler;
#[cfg(windows)]
pub mod shader_cache;
#[cfg(windows)]
mod memory;
#[cfg(windows)]
mod shadow;
#[cfg(windows)]
mod tiles;
pub mod signature;
mod switch;
#[cfg(all(windows, feature = "diagnostics"))]
mod ab;

/// Whether `switch` is on now, if `VICTORY_AB` names it (diagnostics builds
/// on Windows; `None` elsewhere): for switches read outside this crate,
/// which `toggled!` cannot reach.
pub fn ab_pick(switch: &str) -> Option<bool> {
    #[cfg(all(windows, feature = "diagnostics"))]
    {
        ab::pick(switch)
    }
    #[cfg(not(all(windows, feature = "diagnostics")))]
    {
        let _ = switch;
        None
    }
}
#[cfg(windows)]
mod tdr;
#[cfg(windows)]
mod texture;
pub mod timeline;
#[cfg(windows)]
pub mod titlewrite;
#[cfg(windows)]
mod upload;
#[cfg(windows)]
mod watch;
#[cfg(windows)]
mod texback;

#[cfg(windows)]
pub use host::on_failure;

/// Whether `switch` is on now, if it is one of those `VICTORY_AB` turns on and
/// off while the title runs (`ab`).
#[cfg(all(windows, feature = "diagnostics"))]
pub fn switched(switch: &str) -> Option<bool> {
    ab::pick(switch)
}

/// Diagnostics: whether the card's time is marked (`VICTORY_CARD_MARKS=1`,
/// `host::rtstamps::marks_on`).
#[cfg(all(windows, feature = "diagnostics"))]
pub fn card_marks_on() -> bool {
    host::rtstamps::marks_on()
}

/// Diagnostics (`VICTORY_CARD_MARKS=1`): the title's render phase this thread
/// records in from here on (`u32::MAX`: none), for the card's time by phase;
/// the one said before, to put back when the phase returns
/// (`host::rtstamps::title_phase`).
#[cfg(all(windows, feature = "diagnostics"))]
pub fn card_marks_phase(phase: u32) -> u32 {
    host::rtstamps::title_phase(phase)
}

/// Diagnostics (`VICTORY_CARD_MARKS=1`): the names of the title's render
/// phases by number, for the line by phase.
#[cfg(all(windows, feature = "diagnostics"))]
pub fn card_marks_phase_names(names: &'static [(u32, &'static str)]) {
    host::rtstamps::phase_names(names)
}

/// What the frame is at (`copystat::phase`), for the sampling profiler.
#[cfg(all(windows, feature = "diagnostics"))]
pub fn frame_phase() -> u32 {
    copystat::phase()
}

/// Frames the title has begun (its frame waits that ended), for logs.
pub fn frames_begun() -> u64 {
    frame::current()
}

/// Whether at least one 3D world frame (>= 500 draws) has been presented.
pub fn world_seen() -> bool {
    #[cfg(windows)]
    {
        host::world_seen()
    }
    #[cfg(not(windows))]
    {
        false
    }
}
#[cfg(windows)]
pub use inplace::{title_memory_freeing, title_memory_home, title_memory_section, title_memory_section_gone, title_memory_view};
pub use arena::{Holds as ArenaHolds, arena_holds, arena_left_out, arena_opened};
pub use byheap::title_reservation;
pub use wc::title_memory_protection;
#[cfg(windows)]
pub use watch::{
    came_beside as title_bytes_came_beside, put_in_beside as put_title_bytes_beside,
    kernel_writing, title_memory_allocated, title_memory_freed, title_memory_reading, title_memory_remapped,
    title_memory_protector, title_memory_remapping, title_memory_splitting, title_memory_unmapping, title_memory_written, title_view_space,
    writing as kernel_will_write,
};
