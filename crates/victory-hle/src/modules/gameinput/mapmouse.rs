//! The mouse on the title's world map, for the keyboard-and-mouse layer
//! (`VICTORY_KBM_GTA=1`; `VICTORY_MAP_MOUSE=0` turns this part off). Build
//! 1.0.2.1 only (the retail exe); RVAs from the preferred base `0x140000000`.
//!
//! While the map is open the layer lets the mouse go (it takes it back when
//! the map closes) and:
//! - the map's own cursor follows the Windows cursor;
//! - a left click (no drag) presses A: a waypoint where the cursor is, or
//!   the blip under it;
//! - a left or middle drag pans the map under the cursor
//!   (`VICTORY_MAP_DRAG_SENS`, default 2.5; `VICTORY_MAP_DRAG_INVERT=1`);
//! - the wheel zooms around the cursor (`VICTORY_MAP_WHEEL_INVERT=1` turns
//!   it round); in an interior's view, wheel down goes back to the world map;
//! - a middle click presses X, a right click B (back), the side buttons LB
//!   and RB.
//!
//! `VICTORY_MAP_MOUSE=wheel` keeps only the wheel: the mouse stays captured,
//! moving it does nothing on the map (the keys move it), each wheel turn
//! presses a trigger (right in, left out), and the buttons press what they
//! press in play.
//!
//! Hooks: `MapInputHandler`'s update, bind, unbind and destructor (which
//! handler is live), the call that fetches the handler's `MapCam` (where the
//! cursor, drag and zoom are applied, on the title's own map thread), and the
//! call that centres the map's cursor (kept where the mouse is). Each hook's
//! bytes and each helper's prologue are checked against the image first.
//!
//! Ported from larp (`crates/larp-hle/src/mapmouse.rs`, gamingwithhomie/larp
//! main 37fa8a2b, last changed in 6410ff7e), itself from Darner
//! (`crates/darner-hle/src/mousehook.rs` and `modules/gameinput.rs`,
//! TrustNo1, release v2026.12.04.01); both GPL-3.0-or-later. Left out: the
//! PlayStation touchpad's pan and pinch, the virtual-HUD hover hook, the F10
//! menu check. Unlike larp, the poll thread checks the map through
//! `ReadProcessMemory` (a freed handler reads as closed); only the hooks, on
//! the title's thread and at objects it passed in, read in place.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Instant;

use victory_loader::callhook::{self, Regs};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

use super::vehicle::{Mem, Title};
use super::{A, B, LEFT_SHOULDER, PadState, RIGHT_SHOULDER, X};

const PREFERRED: usize = 0x1_4000_0000;

const MAP_MGR: u64 = 0x074f_c260;
const MAP_INPUT_HANDLER_VTABLE: u64 = 0x061b_ae50;
const MAP_UPDATE_ENTRY: usize = 0x0232_2ea0;
const MAP_UPDATE_PROLOGUE: [u8; 8] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54];
const MAP_BIND_INPUT: usize = 0x0232_3df0;
const MAP_BIND_PROLOGUE: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x40];
const MAP_UNBIND_INPUT: usize = 0x0232_2a20;
const MAP_UNBIND_PROLOGUE: [u8; 5] = [0x56, 0x48, 0x83, 0xec, 0x20];
const MAP_UNBIND_CHECK: [u8; 10] = [0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x83, 0x79, 0x48, 0x00];
const MAP_DTOR_ENTRY: usize = 0x0232_2dc0;
const MAP_DTOR_PROLOGUE: [u8; 6] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x28];
const MAP_GET_CAM_SITE: usize = 0x0232_2ec3;
const MAP_GET_CAM_TARGET: usize = 0x0232_4020;
const MAP_CENTER_CURSOR_SITE: usize = 0x0232_3392;
const MAP_ADD_TARGET_DELTA: usize = 0x022d_aac0;
const MAP_ADD_TARGET_DELTA_PROLOGUE: [u8; 5] = [0x56, 0x48, 0x83, 0xec, 0x60];
const MAP_ZOOM_STEP_PIVOT: usize = 0x022d_af20;
const MAP_ZOOM_STEP_PIVOT_PROLOGUE: [u8; 12] = [
    0x48, 0x83, 0xec, 0x28, 0x48, 0x83, 0xb9, 0xc0, 0x01, 0x00, 0x00, 0x00,
];
const MAP_SCREEN_NORM_TO_WORLD: usize = 0x022d_a8c0;
const MAP_SCREEN_NORM_TO_WORLD_PROLOGUE: [u8; 8] = [0x56, 0x48, 0x83, 0xec, 0x30, 0x48, 0x89, 0xce];
const MAP_SET_INTERIOR_MODE: usize = 0x022d_a980;
const MAP_SET_INTERIOR_MODE_PROLOGUE: [u8; 8] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48];
const MAP_ON_DRAG_POST: usize = 0x022c_9be0;
const MAP_ON_DRAG_POST_PROLOGUE: [u8; 8] = [0x56, 0x48, 0x83, 0xec, 0x40, 0xc4, 0xe2, 0x79];
const MAP_SET_CURSOR_NORM: usize = 0x0232_46d0;
const MAP_SET_CURSOR_NORM_PROLOGUE: [u8; 8] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x50, 0xc5];
const MAP_INIT_CURSOR: usize = 0x0232_4060;
const MAP_INIT_CURSOR_PROLOGUE: [u8; 8] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x48, 0x48, 0x89];
const MAP_SET_CURSOR_ACTIVE: usize = 0x0232_40c0;
const MAP_SET_CURSOR_ACTIVE_PROLOGUE: [u8; 8] = [0x48, 0x81, 0xc1, 0x59, 0x01, 0x00, 0x00, 0x45];
const MAP_MARK_PANNED: usize = 0x0232_4120;
const MAP_MARK_PANNED_PROLOGUE: [u8; 8] = [0x38, 0x91, 0x5b, 0x01, 0x00, 0x00, 0x75, 0x01];
const MAP_MGR_RESET_IDLE: usize = 0x022d_dfc0;
const MAP_MGR_RESET_IDLE_PROLOGUE: [u8; 8] = [0xc7, 0x81, 0xb8, 0x04, 0x00, 0x00, 0x00, 0x00];
/// The map counts as open while its handler updated this recently.
const MAP_UPDATE_STALE_US: u64 = 250_000;

const DEFAULT_MAP_DRAG_SENS: f32 = 2.5;
const MIN_MAP_DRAG_SENS: f32 = 0.05;
const MAX_MAP_DRAG_SENS: f32 = 50.0;
/// A press moves this far (squared, client pixels) before it is a drag.
const MAP_DRAG_THRESHOLD_SQ: i32 = 16;
/// A pulsed button is held at least this long and for this many polls of
/// the pad, and at most this long.
const PULSE_MIN_US: u64 = 60_000;
const PULSE_MIN_POLLS: u32 = 2;
const PULSE_MAX_US: u64 = 150_000;

/// What the map's clicks press on the pad in one poll.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MapPad {
    a: bool,
    b: bool,
    x: bool,
    left_shoulder: bool,
    right_shoulder: bool,
    left_trigger: bool,
    right_trigger: bool,
}

/// What the mouse does on the world map (`VICTORY_MAP_MOUSE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MapMouse {
    /// `0` (also `off`, `false`, `no`): nothing; the map is left to the keys.
    Off,
    /// `wheel`: only the wheel, which zooms as the triggers do.
    Wheel,
    /// Unset or anything else: cursor, click, drag and wheel.
    Full,
}

fn map_mouse(value: Option<&str>) -> MapMouse {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => MapMouse::Off,
        Some("wheel") => MapMouse::Wheel,
        _ => MapMouse::Full,
    }
}

fn flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

fn drag_sens(value: Option<&str>) -> f32 {
    value
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(DEFAULT_MAP_DRAG_SENS)
        .clamp(MIN_MAP_DRAG_SENS, MAX_MAP_DRAG_SENS)
}

static MODE: LazyLock<MapMouse> =
    LazyLock::new(|| map_mouse(std::env::var("VICTORY_MAP_MOUSE").ok().as_deref()));
static WHEEL_INVERT: LazyLock<bool> = LazyLock::new(|| flag("VICTORY_MAP_WHEEL_INVERT"));
static DRAG_INVERT: LazyLock<bool> = LazyLock::new(|| flag("VICTORY_MAP_DRAG_INVERT"));
static DRAG_SENS: LazyLock<f32> =
    LazyLock::new(|| drag_sens(std::env::var("VICTORY_MAP_DRAG_SENS").ok().as_deref()));

/// The image, once the map hooks are in (0: not hooked).
static BASE: AtomicUsize = AtomicUsize::new(0);
static MAP_CAM_AFTER: AtomicUsize = AtomicUsize::new(0);
static LIVE_MAP_HANDLER: AtomicUsize = AtomicUsize::new(0);
static LIVE_MAP_CAM: AtomicUsize = AtomicUsize::new(0);
static LAST_MAP_UPDATE_US: AtomicU64 = AtomicU64::new(0);
static ZOOM_OK: AtomicBool = AtomicBool::new(false);
static HELPERS_OK: AtomicBool = AtomicBool::new(false);
static RAYCAST_OK: AtomicBool = AtomicBool::new(false);
static LOGGED_ACTIVE: AtomicBool = AtomicBool::new(false);
static LOGGED_DRAG: AtomicBool = AtomicBool::new(false);
static LOGGED_ZOOM: AtomicBool = AtomicBool::new(false);
/// The map was open at the poll thread's last look.
static OPEN: AtomicBool = AtomicBool::new(false);

/// The Windows cursor over the window, as a share of its client area.
static CURSOR_NX: AtomicU32 = AtomicU32::new(0x3f00_0000);
static CURSOR_NY: AtomicU32 = AtomicU32::new(0x3f00_0000);
/// The mouse has moved on the open map: the map's cursor follows it.
static CURSOR_ACTIVE: AtomicBool = AtomicBool::new(false);
static WHEEL_DELTA: AtomicI32 = AtomicI32::new(0);
static DRAG_STEP: Mutex<Option<DragStep>> = Mutex::new(None);
static UI: Mutex<Ui> = Mutex::new(Ui::new());

thread_local! {
    /// Calls of the `MapCam` getter under way on this thread: their real return.
    static MAP_CAM_CALLS: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_us() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64 + 1
}

fn ptr_ok(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 3) == 0
}

/// The title's memory read in place: only in the hooks, on the title's own
/// thread, at objects it passed in (checked by `ptr_ok` first).
struct InPlace;

impl Mem for InPlace {
    fn bytes<const N: usize>(&self, at: u64) -> Option<[u8; N]> {
        // SAFETY: see the type: live title objects on the thread that owns
        // them, as larp and Darner read them.
        Some(unsafe { (at as *const [u8; N]).read_unaligned() })
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
struct AlignedVec4([f32; 4]);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct DragStep {
    prev_norm: [f32; 2],
    cur_norm: [f32; 2],
    dx_px: i32,
    dy_px: i32,
}

fn cursor_norm() -> [f32; 2] {
    [
        f32::from_bits(CURSOR_NX.load(Ordering::Relaxed)),
        f32::from_bits(CURSOR_NY.load(Ordering::Relaxed)),
    ]
}

// ---------------------------------------------------------------------------
// The title's map.
// ---------------------------------------------------------------------------

/// The widget a holder points to (`0x14530dc70` reads `+0x10`).
fn widget_from_holder(m: &impl Mem, holder: u64) -> Option<u64> {
    if !ptr_ok(holder) {
        return None;
    }
    m.read_u64(holder + 0x10).filter(|&w| ptr_ok(w))
}

/// A `fwuiWidget` shown: its vtable, and its visibility bytes as
/// `0x14530e200` and `0x142a2b0b9..0x142a2b0c9` read them.
fn widget_visible(m: &impl Mem, w: u64) -> Option<bool> {
    if !ptr_ok(w) || !ptr_ok(m.read_u64(w)?) {
        return Some(false);
    }
    Some(
        m.read_u32(w + 0x148)? & 0x400 == 0
            && m.read_u8(w + 0x153)? == 1
            && m.read_u8(w + 0x155)? == 1,
    )
}

/// `handler` is the map's input handler (its vtable), active (the root
/// behaviour's byte `+0x3c`) and bound to input (`+0x48`).
fn handler_bound(m: &impl Mem, base: u64, handler: u64) -> Option<bool> {
    if base == 0 || !ptr_ok(handler) {
        return Some(false);
    }
    Some(
        m.read_u64(handler)? == base + MAP_INPUT_HANDLER_VTABLE
            && m.read_u8(handler + 0x3c)? != 0
            && ptr_ok(m.read_u64(handler + 0x48)?),
    )
}

/// The map is shown: its handler bound, and its `MapCam` (the one the getter
/// returned, else the handler's) a visible widget with a viewport at
/// `+0x1c0`.
fn map_shown(m: &impl Mem, base: u64, handler: u64, map_cam: u64) -> Option<bool> {
    if !handler_bound(m, base, handler)? {
        return Some(false);
    }
    let cam = if ptr_ok(map_cam) && map_cam & 0x0f == 0 {
        map_cam
    } else {
        widget_from_holder(m, m.read_u64(handler + 0x30)?)?
    };
    Some(widget_visible(m, cam)? && ptr_ok(m.read_u64(cam + 0x1c0)?))
}

/// Whether the title's world map is open and updating: its handler updated
/// in the last 250 ms (no read otherwise), and it is still shown.
fn is_map_active() -> bool {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return false;
    }
    let last = LAST_MAP_UPDATE_US.load(Ordering::Acquire);
    if last == 0 || now_us().saturating_sub(last) > MAP_UPDATE_STALE_US {
        return false;
    }
    let handler = LIVE_MAP_HANDLER.load(Ordering::Acquire) as u64;
    let map_cam = LIVE_MAP_CAM.load(Ordering::Acquire) as u64;
    map_shown(&Title, base as u64, handler, map_cam).unwrap_or(false)
}

/// The poll thread's look at the map (once a poll): whether it is open.
pub(super) fn refresh() -> bool {
    let open = is_map_active();
    if OPEN.swap(open, Ordering::AcqRel) != open {
        tracing::info!(open, "mouse and keyboard: world map");
    }
    open
}

/// Whether the map was open at the poll thread's last look.
pub(super) fn open() -> bool {
    OPEN.load(Ordering::Acquire)
}

/// Whether the mouse is let go while the map is open (not
/// `VICTORY_MAP_MOUSE=wheel`).
pub(super) fn lets_go() -> bool {
    *MODE == MapMouse::Full
}

fn forget_map() {
    LIVE_MAP_HANDLER.store(0, Ordering::Release);
    LIVE_MAP_CAM.store(0, Ordering::Release);
    LAST_MAP_UPDATE_US.store(0, Ordering::Release);
    CURSOR_ACTIVE.store(false, Ordering::Relaxed);
}

/// `MapInputHandler`'s update (`rcx` = the handler).
unsafe extern "C" fn map_update_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved volatile registers.
    let handler = unsafe { (*regs).rcx };
    let base = BASE.load(Ordering::Acquire) as u64;
    if base == 0 || !ptr_ok(handler) {
        return;
    }
    if InPlace.read_u64(handler) != Some(base + MAP_INPUT_HANDLER_VTABLE) {
        return;
    }
    if handler_bound(&InPlace, base, handler) == Some(true) {
        LIVE_MAP_HANDLER.store(handler as usize, Ordering::Release);
        LAST_MAP_UPDATE_US.store(now_us(), Ordering::Release);
    } else if LIVE_MAP_HANDLER.load(Ordering::Relaxed) == handler as usize {
        forget_map();
    }
}

/// `MapInputHandler`'s bind to input (`rcx` = the handler).
unsafe extern "C" fn map_bind_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved volatile registers.
    let handler = unsafe { (*regs).rcx };
    let base = BASE.load(Ordering::Acquire) as u64;
    if base == 0 || handler_bound(&InPlace, base, handler) != Some(true) {
        return;
    }
    LIVE_MAP_HANDLER.store(handler as usize, Ordering::Release);
    LAST_MAP_UPDATE_US.store(now_us(), Ordering::Release);
    if let Some(cam) = InPlace
        .read_u64(handler + 0x30)
        .and_then(|holder| widget_from_holder(&InPlace, holder))
        && cam & 0x0f == 0
    {
        LIVE_MAP_CAM.store(cam as usize, Ordering::Release);
    }
}

/// `MapInputHandler`'s unbind or destructor (`rcx` = the handler).
unsafe extern "C" fn map_unbind_or_dtor_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved volatile registers.
    let handler = unsafe { (*regs).rcx } as usize;
    if handler != 0 && LIVE_MAP_HANDLER.load(Ordering::Acquire) == handler {
        forget_map();
    }
}

type SetCursorActiveFn = unsafe extern "C" fn(u64, u8);

/// Before the title centres the map's cursor: put it where the mouse is.
unsafe extern "C" fn map_center_cursor_before(regs: *mut Regs) {
    if !CURSOR_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: `callhook`'s saved volatile registers at `call MAP_SET_CURSOR_NORM`.
    let regs = unsafe { &*regs };
    let base = BASE.load(Ordering::Acquire);
    if base == 0 || !ptr_ok(regs.rcx) || !ptr_ok(regs.rdx) {
        return;
    }
    let norm = cursor_norm();
    // SAFETY: `rdx` points to the call's `[f32; 4]` cursor buffer on the
    // stack, `rcx` is the handler; the helper's prologue matched at install.
    unsafe {
        (regs.rdx as *mut [f32; 2]).write_unaligned(norm);
        if HELPERS_OK.load(Ordering::Relaxed) && ((regs.rcx + 0x159) as *const u8).read() == 0 {
            let set_active =
                std::mem::transmute::<usize, SetCursorActiveFn>(base + MAP_SET_CURSOR_ACTIVE);
            set_active(regs.rcx, 1);
        }
    }
}

/// Before the `MapCam` getter: its return goes through [`map_cam_returned`].
unsafe extern "C" fn map_get_cam_before(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved volatile registers and stack return slot.
    let regs = unsafe { &mut *regs };
    let after = MAP_CAM_AFTER.load(Ordering::Relaxed);
    if after == 0 {
        return;
    }
    MAP_CAM_CALLS.with(|c| c.borrow_mut().push(regs.ret));
    regs.ret = after as u64;
}

/// Client-pixel drag to a world delta for `MapCam::AddTargetDelta`, turned
/// by the map's heading and scaled by its zoom (`[MapCam + 0x314]`).
fn map_drag_world_delta(
    dx_px: i32,
    dy_px: i32,
    heading_deg: f32,
    zoom: f32,
    sens: f32,
    invert: bool,
) -> [f32; 2] {
    if dx_px == 0 && dy_px == 0 {
        return [0.0, 0.0];
    }
    let sign = if invert { -1.0 } else { 1.0 };
    let u = -(dx_px as f32) * sign;
    let v = (dy_px as f32) * sign;
    let safe_zoom = if zoom.is_finite() && zoom > 0.05 {
        zoom
    } else {
        1.0
    };
    let scale = sens / safe_zoom;
    let rad = if heading_deg.is_finite() {
        heading_deg.to_radians()
    } else {
        0.0
    };
    let (sin_h, cos_h) = rad.sin_cos();
    [
        (u * cos_h + v * sin_h) * scale,
        (v * cos_h - u * sin_h) * scale,
    ]
}

/// Keeps both ends of a drag's rays inside the map's safe viewport.
fn clamp_drag_ray_pair(prev_norm: [f32; 2], cur_norm: [f32; 2]) -> ([f32; 2], [f32; 2]) {
    let in_safe_viewport =
        |p: [f32; 2]| (0.02..=0.98).contains(&p[0]) && (0.12..=0.98).contains(&p[1]);
    if in_safe_viewport(prev_norm) && in_safe_viewport(cur_norm) {
        return (prev_norm, cur_norm);
    }
    let dnx = (cur_norm[0] - prev_norm[0]).clamp(-0.8, 0.8);
    let dny = (cur_norm[1] - prev_norm[1]).clamp(-0.7, 0.7);
    (
        [0.5 - 0.5 * dnx, 0.5 - 0.5 * dny],
        [0.5 + 0.5 * dnx, 0.5 + 0.5 * dny],
    )
}

/// The world points under the drag's two cursor positions, through the
/// map's own screen-to-world call: the map moves with the mouse.
///
/// # Safety
/// `map_cam` is a live `MapCam*` on the map's thread.
unsafe fn raycast_map_drag_world_delta(
    base: usize,
    map_cam: u64,
    prev_norm: [f32; 2],
    cur_norm: [f32; 2],
    sens: f32,
    invert: bool,
) -> Option<[f32; 2]> {
    if !RAYCAST_OK.load(Ordering::Relaxed)
        || prev_norm == cur_norm
        || !prev_norm
            .iter()
            .chain(cur_norm.iter())
            .all(|v| v.is_finite())
    {
        return None;
    }
    type NormToWorldFn = unsafe extern "C" fn(u64, *const [f32; 4], f32, *mut [f32; 4]) -> u8;
    // SAFETY: the caller's live `MapCam*`; the call's prologue matched at install.
    unsafe {
        let vp_ctx = ((map_cam + 0x1c0) as *const u64).read_unaligned();
        if !ptr_ok(vp_ctx) {
            return None;
        }
        let z_plane = ((map_cam + 0x308) as *const f32).read_unaligned();
        if !z_plane.is_finite() {
            return None;
        }
        let to_world = std::mem::transmute::<usize, NormToWorldFn>(base + MAP_SCREEN_NORM_TO_WORLD);
        let (safe_prev, safe_cur) = clamp_drag_ray_pair(prev_norm, cur_norm);
        let a = AlignedVec4([safe_prev[0], safe_prev[1], 0.0, 0.0]);
        let b = AlignedVec4([safe_cur[0], safe_cur[1], 0.0, 0.0]);
        let mut wa = AlignedVec4([f32::NAN; 4]);
        let mut wb = AlignedVec4([f32::NAN; 4]);
        if to_world(vp_ctx, &a.0, z_plane, &mut wa.0) == 0
            || to_world(vp_ctx, &b.0, z_plane, &mut wb.0) == 0
        {
            return None;
        }
        let sign = if invert { -1.0 } else { 1.0 };
        let user_mul = (sens / DEFAULT_MAP_DRAG_SENS) * sign;
        let dx = (wa.0[0] - wb.0[0]) * user_mul;
        let dy = (wa.0[1] - wb.0[1]) * user_mul;
        if !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) || dx.hypot(dy) > 8_000.0
        {
            return None;
        }
        Some([dx, dy])
    }
}

/// Turns the map's cursor on if it is off, as `MapInputHandler::OnInputEvent` does.
///
/// # Safety
/// `handler` is the live handler, on the map's thread.
unsafe fn ensure_map_cursor_ready(base: usize, handler: u64) {
    if !HELPERS_OK.load(Ordering::Relaxed) {
        return;
    }
    type InitCursorFn = unsafe extern "C" fn(u64);
    // SAFETY: the caller's live handler; prologues matched at install.
    unsafe {
        if ((handler + 0x159) as *const u8).read() == 0 {
            let init_cursor = std::mem::transmute::<usize, InitCursorFn>(base + MAP_INIT_CURSOR);
            let set_active =
                std::mem::transmute::<usize, SetCursorActiveFn>(base + MAP_SET_CURSOR_ACTIVE);
            init_cursor(handler);
            set_active(handler, 1);
        }
    }
}

/// Stops a pan the title is easing toward, so the drag wins.
///
/// # Safety
/// `map_cam` is a live `MapCam*` on the map's thread.
unsafe fn cancel_map_pan_lerp(map_cam: u64) {
    // SAFETY: the caller's live `MapCam*`.
    unsafe {
        if ((map_cam + 0x350) as *const u32).read_unaligned() != 0 {
            ((map_cam + 0x350) as *mut u32).write_unaligned(0);
            ((map_cam + 0x478) as *mut u32).write_unaligned(0);
        }
    }
}

/// Tells the map it was panned or zoomed (its idle timer, the "panned" flag).
///
/// # Safety
/// `handler` is the live handler, on the map's thread.
unsafe fn notify_map_pan_or_zoom(base: usize, handler: u64) {
    if !HELPERS_OK.load(Ordering::Relaxed) {
        return;
    }
    type ResetIdleFn = unsafe extern "C" fn(u64);
    type MarkPannedFn = unsafe extern "C" fn(u64, u8);
    // SAFETY: the map manager is checked before its call; prologues matched
    // at install.
    unsafe {
        let map_mgr = ((base + MAP_MGR as usize) as *const u64).read_unaligned();
        if ptr_ok(map_mgr) {
            let reset_idle = std::mem::transmute::<usize, ResetIdleFn>(base + MAP_MGR_RESET_IDLE);
            reset_idle(map_mgr);
        }
        let mark_panned = std::mem::transmute::<usize, MarkPannedFn>(base + MAP_MARK_PANNED);
        mark_panned(handler, 1);
    }
}

/// # Safety
/// `map_cam` and `handler` are live, on the map's thread.
unsafe fn after_pan_or_zoom(base: usize, map_cam: u64, handler: u64) {
    if !HELPERS_OK.load(Ordering::Relaxed) {
        return;
    }
    type OnDragPostFn = unsafe extern "C" fn(u64);
    // SAFETY: the caller's live `MapCam*` and handler; prologues matched at install.
    unsafe {
        ((map_cam + 0x48b) as *mut u8).write(2);
        let on_drag_post = std::mem::transmute::<usize, OnDragPostFn>(base + MAP_ON_DRAG_POST);
        on_drag_post(map_cam);
        notify_map_pan_or_zoom(base, handler);
    }
}

fn take_map_inputs() -> (Option<DragStep>, i32) {
    (
        lock(&DRAG_STEP).take(),
        WHEEL_DELTA.swap(0, Ordering::AcqRel),
    )
}

/// The map's `MapCam` getter returned (on the title's map thread): put the
/// map's cursor where the mouse is, and apply the drag and the wheel.
///
/// # Safety
/// Called by `callhook`'s after stub with the getter's `rax` and the
/// writable return-address slot.
unsafe extern "C" fn map_cam_returned(rax: u64, slot: *mut u64) {
    let Some(ret) = MAP_CAM_CALLS.with(|c| c.borrow_mut().pop()) else {
        std::process::abort();
    };
    // SAFETY: the after stub's return-address slot on the stack.
    unsafe { *slot = ret };
    // The hook must never unwind into the title's stack.
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: `rax` is checked before it is used.
        unsafe { map_cam_apply(rax) }
    });
}

/// # Safety
/// On the map's thread, `rax` the `MapCam` getter's result.
unsafe fn map_cam_apply(rax: u64) {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 || !ptr_ok(rax) || (rax & 0x0f) != 0 {
        let _ = take_map_inputs();
        return;
    }
    LIVE_MAP_CAM.store(rax as usize, Ordering::Release);
    let handler = LIVE_MAP_HANDLER.load(Ordering::Acquire) as u64;
    if map_shown(&InPlace, base as u64, handler, rax) != Some(true) {
        let _ = take_map_inputs();
        return;
    }
    LAST_MAP_UPDATE_US.store(now_us(), Ordering::Release);
    if !LOGGED_ACTIVE.swap(true, Ordering::Relaxed) {
        tracing::info!(
            "mouse and keyboard: the world map is open (mouse cursor, click, drag and wheel on it)"
        );
    }
    // While the map is still opening, keep what was queued.
    // SAFETY: `rax` is a validated live `MapCam*`.
    if unsafe { ((rax + 0x450) as *const u32).read_unaligned() } != 0 {
        return;
    }
    let (drag_step, wheel_delta) = take_map_inputs();
    let mouse_cursor = CURSOR_ACTIVE.load(Ordering::Relaxed);
    if !mouse_cursor && drag_step.is_none() && wheel_delta == 0 {
        return;
    }
    let helpers = HELPERS_OK.load(Ordering::Relaxed);
    // SAFETY: `handler` and `rax` were validated this frame, and every
    // helper's prologue matched at install.
    unsafe {
        if helpers && mouse_cursor {
            ensure_map_cursor_ready(base, handler);
            // Keeps the cursor from locking onto a blip or pulling the map toward it.
            ((rax + 0x48b) as *mut u8).write(2);
            let norm = cursor_norm();
            type SetCursorNormFn = unsafe extern "C" fn(u64, *const [f32; 2]);
            let set_norm =
                std::mem::transmute::<usize, SetCursorNormFn>(base + MAP_SET_CURSOR_NORM);
            let set_active =
                std::mem::transmute::<usize, SetCursorActiveFn>(base + MAP_SET_CURSOR_ACTIVE);
            set_norm(handler, &norm);
            set_active(handler, 1);
        }

        if let Some(drag) = drag_step {
            ensure_map_cursor_ready(base, handler);
            cancel_map_pan_lerp(rax);
            let (sens, invert) = (*DRAG_SENS, *DRAG_INVERT);
            let world = raycast_map_drag_world_delta(
                base,
                rax,
                drag.prev_norm,
                drag.cur_norm,
                sens,
                invert,
            )
            .unwrap_or_else(|| {
                let heading = ((rax + 0x238) as *const f32).read_unaligned();
                let zoom = ((rax + 0x314) as *const f32).read_unaligned();
                map_drag_world_delta(drag.dx_px, drag.dy_px, heading, zoom, sens, invert)
            });
            if world[0].is_finite() && world[1].is_finite() && (world[0] != 0.0 || world[1] != 0.0)
            {
                let delta = AlignedVec4([world[0], world[1], 0.0, 0.0]);
                type AddTargetDeltaFn = unsafe extern "C" fn(u64, *const [f32; 4]) -> u8;
                let add_delta =
                    std::mem::transmute::<usize, AddTargetDeltaFn>(base + MAP_ADD_TARGET_DELTA);
                let _ = add_delta(rax, &delta.0);
                after_pan_or_zoom(base, rax, handler);
                if !LOGGED_DRAG.swap(true, Ordering::Relaxed) {
                    tracing::info!(
                        dx_px = drag.dx_px,
                        dy_px = drag.dy_px,
                        world_dx = world[0],
                        world_dy = world[1],
                        "mouse and keyboard: map dragged"
                    );
                }
            }
        }

        if wheel_delta != 0 && ZOOM_OK.load(Ordering::Relaxed) {
            ensure_map_cursor_ready(base, handler);
            cancel_map_pan_lerp(rax);
            let in_interior = ((rax + 0x3cc) as *const u8).read() != 0;
            if in_interior {
                // Wheel down in an interior's view: back to the world map.
                if wheel_delta < 0 && helpers {
                    let map_mgr = ((base + MAP_MGR as usize) as *const u64).read_unaligned();
                    let locked = ptr_ok(map_mgr) && ((map_mgr + 0x486) as *const u8).read() != 0;
                    if !locked {
                        type SetInteriorFn = unsafe extern "C" fn(u64, u8, u8);
                        let set_interior = std::mem::transmute::<usize, SetInteriorFn>(
                            base + MAP_SET_INTERIOR_MODE,
                        );
                        let set_active = std::mem::transmute::<usize, SetCursorActiveFn>(
                            base + MAP_SET_CURSOR_ACTIVE,
                        );
                        set_interior(rax, 0, 1);
                        set_active(handler, 1);
                        notify_map_pan_or_zoom(base, handler);
                    }
                }
            } else {
                let steps = (wheel_delta as f32 / 120.0).clamp(-12.0, 12.0);
                let factor = 1.24_f32.powf(steps);
                if factor.is_finite() && factor > 0.0 {
                    let [nx, ny] = cursor_norm();
                    let pivot = AlignedVec4([nx, ny, 0.0, 0.0]);
                    type ZoomStepPivotFn = unsafe extern "C" fn(u64, f32, *const [f32; 4]) -> u8;
                    let zoom_step =
                        std::mem::transmute::<usize, ZoomStepPivotFn>(base + MAP_ZOOM_STEP_PIVOT);
                    let _ = zoom_step(rax, factor, &pivot.0);
                    after_pan_or_zoom(base, rax, handler);
                    if !LOGGED_ZOOM.swap(true, Ordering::Relaxed) {
                        tracing::info!(
                            wheel_delta,
                            factor,
                            nx,
                            ny,
                            "mouse and keyboard: map zoomed at the cursor"
                        );
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The mouse on the map (the window's thread, and the pad's poll).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
    A,
    B,
    X,
    LeftShoulder,
    RightShoulder,
    LeftTrigger,
    RightTrigger,
}

#[derive(Clone, Copy, Debug)]
struct Pulse {
    press: Press,
    start_us: u64,
    polls: u32,
}

/// One mouse button held on the map: where it went down and was last seen.
#[derive(Clone, Copy, Debug)]
struct Held {
    origin: (i32, i32),
    last: (i32, i32),
    last_norm: [f32; 2],
    dragged: bool,
}

#[derive(Debug)]
struct Ui {
    /// The map was open at the last look.
    on_map: bool,
    lmb: Option<Held>,
    mmb: Option<Held>,
    /// Buttons held when the map opened: theirs until let go.
    swallow_lmb: bool,
    swallow_mmb: bool,
    swallow_rmb: bool,
    pulses: Vec<Pulse>,
}

impl Ui {
    const fn new() -> Self {
        Self {
            on_map: false,
            lmb: None,
            mmb: None,
            swallow_lmb: false,
            swallow_mmb: false,
            swallow_rmb: false,
            pulses: Vec::new(),
        }
    }

    fn push(&mut self, press: Press, now: u64) {
        self.pulses.retain(|p| p.press != press);
        self.pulses.push(Pulse {
            press,
            start_us: now,
            polls: 0,
        });
    }

    /// Follows the map opening and closing; true while it is open.
    fn sync(&mut self, on_map: bool) -> bool {
        if on_map != self.on_map {
            *self = Self::new();
            self.on_map = on_map;
            if on_map {
                let down = |vk: i32| {
                    // SAFETY: a plain key state query.
                    unsafe {
                        windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk) < 0
                    }
                };
                self.swallow_lmb = down(0x01);
                self.swallow_rmb = down(0x02);
                self.swallow_mmb = down(0x04);
            }
        }
        on_map
    }

    /// A move to `(x, y)`: the drag it makes, if any, from `prev_norm`.
    fn moved(&mut self, x: i32, y: i32, norm: [f32; 2]) -> Option<(i32, i32, [f32; 2])> {
        let mut out = None;
        for held in [self.lmb.as_mut(), self.mmb.as_mut()].into_iter().flatten() {
            let step = if held.dragged {
                Some((x - held.last.0, y - held.last.1, held.last_norm))
            } else {
                let (dx, dy) = (x - held.origin.0, y - held.origin.1);
                (dx * dx + dy * dy >= MAP_DRAG_THRESHOLD_SQ).then(|| {
                    held.dragged = true;
                    (dx, dy, held.last_norm)
                })
            };
            if held.dragged {
                held.last = (x, y);
                held.last_norm = norm;
            }
            // Both buttons dragging: one of them moves the map.
            if out.is_none() {
                out = step;
            }
        }
        out
    }

    /// The pulses' share of one poll of the pad.
    fn pad(&mut self, now: u64) -> MapPad {
        let mut pad = MapPad::default();
        self.pulses.retain(|p| {
            let age = now.saturating_sub(p.start_us);
            age < PULSE_MAX_US && (age < PULSE_MIN_US || p.polls < PULSE_MIN_POLLS)
        });
        for p in &mut self.pulses {
            p.polls += 1;
            match p.press {
                Press::A => pad.a = true,
                Press::B => pad.b = true,
                Press::X => pad.x = true,
                Press::LeftShoulder => pad.left_shoulder = true,
                Press::RightShoulder => pad.right_shoulder = true,
                Press::LeftTrigger => pad.left_trigger = true,
                Press::RightTrigger => pad.right_trigger = true,
            }
        }
        pad
    }
}

fn client_norm(hwnd: HWND, x: i32, y: i32) -> Option<[f32; 2]> {
    let mut rect = RECT::default();
    // SAFETY: a plain query on a live window.
    if unsafe { wm::GetClientRect(hwnd, &mut rect) } == 0 {
        return None;
    }
    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
    (w > 0 && h > 0).then(|| {
        [
            (x as f32 / w as f32).clamp(0.0, 1.0),
            (y as f32 / h as f32).clamp(0.0, 1.0),
        ]
    })
}

fn queue_drag(dx: i32, dy: i32, prev_norm: [f32; 2], cur_norm: [f32; 2]) {
    let mut step = lock(&DRAG_STEP);
    match step.as_mut() {
        Some(s) => {
            s.cur_norm = cur_norm;
            s.dx_px = s.dx_px.saturating_add(dx);
            s.dy_px = s.dy_px.saturating_add(dy);
        }
        None => {
            *step = Some(DragStep {
                prev_norm,
                cur_norm,
                dx_px: dx,
                dy_px: dy,
            })
        }
    }
}

/// Whether the open map takes this window message from the layer: with the
/// whole mouse, its moves, buttons and wheel; with `VICTORY_MAP_MOUSE=wheel`
/// the wheel alone (the rest stays on the captured path, as in play).
fn routed(mode: MapMouse, message: u32) -> bool {
    match mode {
        MapMouse::Off => false,
        MapMouse::Wheel => message == wm::WM_MOUSEWHEEL,
        MapMouse::Full => matches!(
            message,
            wm::WM_MOUSEMOVE
                | wm::WM_LBUTTONDOWN
                | wm::WM_LBUTTONUP
                | wm::WM_RBUTTONDOWN
                | wm::WM_RBUTTONUP
                | wm::WM_MBUTTONDOWN
                | wm::WM_MBUTTONUP
                | wm::WM_XBUTTONDOWN
                | wm::WM_MOUSEWHEEL
        ),
    }
}

/// The window's mouse messages (its thread): `true` when the open map took
/// it (the layer leaves it alone; the title still gets it).
pub(super) fn on_message(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> bool {
    if BASE.load(Ordering::Relaxed) == 0 || !open() || !routed(*MODE, message) {
        return false;
    }
    let mut ui = lock(&UI);
    ui.sync(true);
    let (x, y) = (
        i32::from((lparam & 0xffff) as u16 as i16),
        i32::from(((lparam >> 16) & 0xffff) as u16 as i16),
    );
    let now = now_us();
    match message {
        wm::WM_MOUSEMOVE => {
            let Some(norm) = client_norm(hwnd, x, y) else {
                return true;
            };
            CURSOR_NX.store(norm[0].to_bits(), Ordering::Relaxed);
            CURSOR_NY.store(norm[1].to_bits(), Ordering::Relaxed);
            CURSOR_ACTIVE.store(true, Ordering::Relaxed);
            if let Some((dx, dy, prev_norm)) = ui.moved(x, y, norm)
                && (dx != 0 || dy != 0)
            {
                queue_drag(dx, dy, prev_norm, norm);
            }
        }
        wm::WM_LBUTTONDOWN | wm::WM_MBUTTONDOWN => {
            let norm = client_norm(hwnd, x, y).unwrap_or_else(cursor_norm);
            CURSOR_NX.store(norm[0].to_bits(), Ordering::Relaxed);
            CURSOR_NY.store(norm[1].to_bits(), Ordering::Relaxed);
            CURSOR_ACTIVE.store(true, Ordering::Relaxed);
            let held = Some(Held {
                origin: (x, y),
                last: (x, y),
                last_norm: norm,
                dragged: false,
            });
            if message == wm::WM_LBUTTONDOWN {
                if !ui.swallow_lmb {
                    ui.lmb = held;
                }
            } else if !ui.swallow_mmb {
                ui.mmb = held;
            }
        }
        wm::WM_LBUTTONUP => {
            ui.swallow_lmb = false;
            if let Some(held) = ui.lmb.take()
                && !held.dragged
            {
                ui.push(Press::A, now);
            }
        }
        wm::WM_MBUTTONUP => {
            ui.swallow_mmb = false;
            if let Some(held) = ui.mmb.take()
                && !held.dragged
            {
                ui.push(Press::X, now);
            }
        }
        wm::WM_RBUTTONDOWN => {
            if !ui.swallow_rmb {
                ui.push(Press::B, now);
            }
        }
        wm::WM_RBUTTONUP => ui.swallow_rmb = false,
        wm::WM_XBUTTONDOWN => match (wparam >> 16) & 0xffff {
            1 => ui.push(Press::LeftShoulder, now),
            2 => ui.push(Press::RightShoulder, now),
            _ => {}
        },
        wm::WM_MOUSEWHEEL => {
            let delta = wheel_delta(wparam, *WHEEL_INVERT);
            let wheel_only = *MODE == MapMouse::Wheel;
            if !wheel_only {
                CURSOR_ACTIVE.store(true, Ordering::Relaxed);
            }
            if ZOOM_OK.load(Ordering::Relaxed) && !wheel_only {
                WHEEL_DELTA.fetch_add(delta, Ordering::Relaxed);
            } else if let Some(press) = wheel_press(delta) {
                // No zoom call, or no cursor to zoom around (wheel only):
                // the triggers zoom.
                ui.push(press, now);
            }
        }
        _ => {}
    }
    true
}

/// A `WM_MOUSEWHEEL`'s turn (its `wparam`'s high word: 120 a notch, up
/// positive), the other way round with `invert` (`VICTORY_MAP_WHEEL_INVERT=1`).
fn wheel_delta(wparam: usize, invert: bool) -> i32 {
    let delta = i32::from(((wparam >> 16) & 0xffff) as u16 as i16);
    if invert { -delta } else { delta }
}

/// The trigger a wheel turn presses where the wheel zooms by presses (no
/// zoom call, or `VICTORY_MAP_MOUSE=wheel`): the right one (in) up, the left
/// one (out) down; one press a message, however many notches it holds.
fn wheel_press(delta: i32) -> Option<Press> {
    match delta.signum() {
        1 => Some(Press::RightTrigger),
        -1 => Some(Press::LeftTrigger),
        _ => None,
    }
}

/// The window lost the focus: no button-up messages are coming.
pub(super) fn on_focus_lost() {
    if BASE.load(Ordering::Relaxed) == 0 {
        return;
    }
    let mut ui = lock(&UI);
    let on_map = ui.on_map;
    *ui = Ui::new();
    ui.on_map = on_map;
    drop(ui);
    *lock(&DRAG_STEP) = None;
    WHEEL_DELTA.store(0, Ordering::Relaxed);
}

/// Adds the map clicks' presses of one poll of the pad to `pad`.
fn apply(map: MapPad, mut pad: PadState) -> PadState {
    for (pressed, bit) in [
        (map.a, A),
        (map.b, B),
        (map.x, X),
        (map.left_shoulder, LEFT_SHOULDER),
        (map.right_shoulder, RIGHT_SHOULDER),
    ] {
        if pressed {
            pad.buttons |= bit;
        }
    }
    if map.left_trigger {
        pad.left_trigger = 1.0;
    }
    if map.right_trigger {
        pad.right_trigger = 1.0;
    }
    pad
}

/// The stand-in pad with the map clicks' presses of this poll (unchanged
/// when the map hooks are not in, or the map is closed).
pub(super) fn pressed(pad: PadState) -> PadState {
    if BASE.load(Ordering::Relaxed) == 0 {
        return pad;
    }
    let mut ui = lock(&UI);
    if !ui.sync(open()) {
        return pad;
    }
    apply(ui.pad(now_us()), pad)
}

/// Whether `expected` lies at `rva` inside the image of `size` bytes.
///
/// # Safety
/// `base` is a mapped image of `size` bytes.
unsafe fn bytes_match(base: usize, size: usize, rva: usize, expected: &[u8]) -> bool {
    if rva.saturating_add(expected.len()) > size {
        return false;
    }
    // SAFETY: inside the caller's mapped image.
    unsafe { std::slice::from_raw_parts((base + rva) as *const u8, expected.len()) == expected }
}

/// Places the map hooks: with `VICTORY_KBM_GTA=1`, not `VICTORY_MAP_MOUSE=0`,
/// and the retail build, whose bytes each hook checks first.
///
/// # Safety
/// `base` is the mapped title image of `size` bytes and no title thread
/// runs yet.
pub unsafe fn install_if_asked(base: usize, size: usize, retail: bool) {
    if !super::kbm() || *MODE == MapMouse::Off {
        return;
    }
    if !retail {
        tracing::warn!(
            "mouse and keyboard: the title build is not the one the map's offsets are for: no mouse on the map"
        );
        return;
    }
    // SAFETY: the caller's image, each range checked against its size.
    let entries_ok = unsafe {
        bytes_match(base, size, MAP_UPDATE_ENTRY, &MAP_UPDATE_PROLOGUE)
            && bytes_match(base, size, MAP_BIND_INPUT, &MAP_BIND_PROLOGUE)
            && bytes_match(base, size, MAP_DTOR_ENTRY, &MAP_DTOR_PROLOGUE)
    };
    if !entries_ok || (MAP_MGR as usize) + 8 > size {
        tracing::warn!("mouse and keyboard: not build 1.0.2.1's map: no mouse on the map");
        return;
    }
    BASE.store(base, Ordering::Release);
    // SAFETY: the caller's promise; `hook_entry` checks the prologue.
    if let Err(e) = unsafe {
        callhook::hook_entry(
            base + MAP_UPDATE_ENTRY,
            &MAP_UPDATE_PROLOGUE,
            map_update_entered,
        )
    } {
        BASE.store(0, Ordering::Release);
        tracing::warn!(error = %e, "mouse and keyboard: no mouse on the map (its update differs)");
        return;
    }
    // SAFETY: as above, each checked.
    unsafe {
        if let Err(e) =
            callhook::hook_entry(base + MAP_BIND_INPUT, &MAP_BIND_PROLOGUE, map_bind_entered)
        {
            tracing::warn!(error = %e, "mouse and keyboard: map bind hook not placed");
        }
        if bytes_match(base, size, MAP_UNBIND_INPUT, &MAP_UNBIND_CHECK)
            && let Err(e) = callhook::hook_entry(
                base + MAP_UNBIND_INPUT,
                &MAP_UNBIND_PROLOGUE,
                map_unbind_or_dtor_entered,
            )
        {
            tracing::warn!(error = %e, "mouse and keyboard: map unbind hook not placed");
        }
        if let Err(e) = callhook::hook_entry(
            base + MAP_DTOR_ENTRY,
            &MAP_DTOR_PROLOGUE,
            map_unbind_or_dtor_entered,
        ) {
            tracing::warn!(error = %e, "mouse and keyboard: map destructor hook not placed");
        }
    }
    // SAFETY: the caller's image.
    if !unsafe {
        bytes_match(
            base,
            size,
            MAP_ADD_TARGET_DELTA,
            &MAP_ADD_TARGET_DELTA_PROLOGUE,
        )
    } {
        tracing::warn!(
            "mouse and keyboard: the map's pan call differs: clicks only, no cursor, drag or wheel zoom"
        );
        return;
    }
    let site = base + MAP_GET_CAM_SITE;
    let stub = match callhook::after_stub(map_cam_returned, site) {
        Ok(stub) => stub,
        Err(e) => {
            tracing::warn!(error = %e, "mouse and keyboard: map cursor, drag and zoom off (no after stub)");
            return;
        }
    };
    MAP_CAM_AFTER.store(stub, Ordering::Relaxed);
    // SAFETY: the caller's promise; `redirect_call` checks the call's bytes.
    if let Err(e) =
        unsafe { callhook::redirect_call(site, base + MAP_GET_CAM_TARGET, map_get_cam_before) }
    {
        tracing::warn!(error = %e, "mouse and keyboard: map cursor, drag and zoom off (call site differs)");
        return;
    }
    // SAFETY: the caller's image, each range checked against its size.
    let (zoom_ok, raycast_ok, helpers_ok) = unsafe {
        (
            bytes_match(
                base,
                size,
                MAP_ZOOM_STEP_PIVOT,
                &MAP_ZOOM_STEP_PIVOT_PROLOGUE,
            ),
            bytes_match(
                base,
                size,
                MAP_SCREEN_NORM_TO_WORLD,
                &MAP_SCREEN_NORM_TO_WORLD_PROLOGUE,
            ),
            bytes_match(
                base,
                size,
                MAP_SET_INTERIOR_MODE,
                &MAP_SET_INTERIOR_MODE_PROLOGUE,
            ) && bytes_match(base, size, MAP_ON_DRAG_POST, &MAP_ON_DRAG_POST_PROLOGUE)
                && bytes_match(
                    base,
                    size,
                    MAP_SET_CURSOR_NORM,
                    &MAP_SET_CURSOR_NORM_PROLOGUE,
                )
                && bytes_match(base, size, MAP_INIT_CURSOR, &MAP_INIT_CURSOR_PROLOGUE)
                && bytes_match(
                    base,
                    size,
                    MAP_SET_CURSOR_ACTIVE,
                    &MAP_SET_CURSOR_ACTIVE_PROLOGUE,
                )
                && bytes_match(base, size, MAP_MARK_PANNED, &MAP_MARK_PANNED_PROLOGUE)
                && bytes_match(base, size, MAP_MGR_RESET_IDLE, &MAP_MGR_RESET_IDLE_PROLOGUE),
        )
    };
    ZOOM_OK.store(zoom_ok, Ordering::Release);
    RAYCAST_OK.store(raycast_ok, Ordering::Release);
    HELPERS_OK.store(helpers_ok, Ordering::Release);
    let cursor_kept = helpers_ok
        // SAFETY: the caller's promise; `redirect_call` checks the call's bytes.
        && match unsafe {
            callhook::redirect_call(
                base + MAP_CENTER_CURSOR_SITE,
                base + MAP_SET_CURSOR_NORM,
                map_center_cursor_before,
            )
        } {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(error = %e, "mouse and keyboard: map cursor centring hook not placed");
                false
            }
        };
    tracing::info!(
        at = format_args!("{:#x}", PREFERRED + MAP_GET_CAM_SITE),
        mode = ?*MODE,
        zoom_ok,
        raycast_ok,
        helpers_ok,
        cursor_kept,
        drag_sens = *DRAG_SENS,
        "mouse and keyboard: map mouse hooks installed (click = A, drag pans, wheel zooms, right click = B)"
    );
}

#[cfg(test)]
mod tests {
    use super::super::Y;
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn map_mouse_is_full_unless_set_to_0_or_wheel() {
        assert_eq!(map_mouse(None), MapMouse::Full);
        assert_eq!(map_mouse(Some("")), MapMouse::Full);
        assert_eq!(map_mouse(Some("1")), MapMouse::Full);
        assert_eq!(map_mouse(Some(" 0 ")), MapMouse::Off);
        assert_eq!(map_mouse(Some("off")), MapMouse::Off);
        assert_eq!(map_mouse(Some("wheel")), MapMouse::Wheel);
        assert_eq!(map_mouse(Some("Wheel ")), MapMouse::Wheel);
        assert_eq!(drag_sens(None), DEFAULT_MAP_DRAG_SENS);
        assert_eq!(drag_sens(Some(" 4 ")), 4.0);
        assert_eq!(drag_sens(Some("1000")), MAX_MAP_DRAG_SENS);
        assert_eq!(drag_sens(Some("nan")), DEFAULT_MAP_DRAG_SENS);
    }

    #[test]
    fn the_map_takes_the_mouse_or_only_its_wheel() {
        assert!(routed(MapMouse::Full, wm::WM_MOUSEMOVE));
        assert!(routed(MapMouse::Full, wm::WM_RBUTTONDOWN));
        assert!(routed(MapMouse::Full, wm::WM_MOUSEWHEEL));
        assert!(!routed(MapMouse::Full, wm::WM_INPUT));
        assert!(routed(MapMouse::Wheel, wm::WM_MOUSEWHEEL));
        assert!(!routed(MapMouse::Wheel, wm::WM_LBUTTONDOWN));
        assert!(!routed(MapMouse::Off, wm::WM_MOUSEWHEEL));
    }

    #[test]
    fn a_wheel_message_presses_one_trigger_by_the_way_it_turns() {
        // A `WM_MOUSEWHEEL`'s wparam: the turn in the high word, the keys and
        // buttons held in the low one.
        let wparam = |delta: i16| usize::from(delta as u16) << 16;
        assert_eq!(wheel_delta(wparam(120), false), 120);
        assert_eq!(wheel_delta(wparam(-120), false), -120);
        assert_eq!(wheel_delta(wparam(120) | 0x0001, false), 120);
        assert_eq!(wheel_delta(wparam(360), false), 360);
        assert_eq!(wheel_delta(wparam(-30), false), -30);
        assert_eq!(wheel_delta(wparam(120), true), -120);
        assert_eq!(wheel_delta(wparam(-240), true), 240);
        assert_eq!(wheel_press(120), Some(Press::RightTrigger));
        assert_eq!(wheel_press(30), Some(Press::RightTrigger));
        assert_eq!(wheel_press(-240), Some(Press::LeftTrigger));
        assert_eq!(wheel_press(0), None);
        // A press pushed again while its pulse runs starts that pulse again.
        let mut ui = Ui::new();
        ui.push(Press::RightTrigger, 0);
        ui.push(Press::RightTrigger, 10);
        assert_eq!(ui.pulses.len(), 1);
        assert_eq!(ui.pulses[0].start_us, 10);
    }

    #[test]
    fn a_click_is_held_two_polls_and_60_ms_then_let_go() {
        let mut ui = Ui::new();
        ui.push(Press::A, 1_000);
        // Two quick polls: held through both, then until 60 ms.
        assert!(ui.pad(1_000).a);
        assert!(ui.pad(9_000).a);
        assert!(ui.pad(50_000).a);
        assert!(!ui.pad(70_000).a);
        assert!(ui.pulses.is_empty());
        // A slow poll still sees it twice, but never past 150 ms.
        ui.push(Press::B, 0);
        assert!(ui.pad(100_000).b);
        assert!(ui.pad(140_000).b);
        assert!(!ui.pad(160_000).b);
    }

    #[test]
    fn the_map_presses_land_on_the_pad() {
        let pad = PadState {
            buttons: Y,
            left_x: 0.5,
            ..PadState::default()
        };
        assert_eq!(apply(MapPad::default(), pad), pad);
        let map = MapPad {
            a: true,
            right_shoulder: true,
            left_trigger: true,
            ..MapPad::default()
        };
        assert_eq!(
            apply(map, pad),
            PadState {
                buttons: Y | A | RIGHT_SHOULDER,
                left_trigger: 1.0,
                left_x: 0.5,
                ..PadState::default()
            }
        );
        // Without the hooks the stand-in is untouched.
        assert_eq!(pressed(pad), pad);
    }

    #[test]
    fn a_short_press_is_no_drag() {
        let mut ui = Ui::new();
        ui.lmb = Some(Held {
            origin: (100, 100),
            last: (100, 100),
            last_norm: [0.5, 0.5],
            dragged: false,
        });
        assert_eq!(ui.moved(102, 102, [0.5, 0.5]), None);
        assert!(!ui.lmb.unwrap().dragged);
    }

    #[test]
    fn a_long_move_drags_from_the_origin_then_steps() {
        let mut ui = Ui::new();
        ui.lmb = Some(Held {
            origin: (100, 100),
            last: (100, 100),
            last_norm: [0.1, 0.1],
            dragged: false,
        });
        assert_eq!(ui.moved(105, 100, [0.2, 0.1]), Some((5, 0, [0.1, 0.1])));
        assert_eq!(ui.moved(107, 103, [0.3, 0.2]), Some((2, 3, [0.2, 0.1])));
    }

    #[test]
    fn the_drag_turns_with_the_map() {
        let d = map_drag_world_delta(10, 0, 0.0, 1.0, 1.0, false);
        assert!((d[0] + 10.0).abs() < 1e-4 && d[1].abs() < 1e-4);
        let d = map_drag_world_delta(10, 0, 90.0, 1.0, 1.0, false);
        assert!(d[0].abs() < 1e-3 && (d[1] - 10.0).abs() < 1e-3);
        let d = map_drag_world_delta(10, 0, 0.0, 1.0, 1.0, true);
        assert!((d[0] - 10.0).abs() < 1e-4);
        // Rays off the safe viewport are pulled round its middle.
        let (a, b) = clamp_drag_ray_pair([0.0, 0.5], [0.1, 0.5]);
        assert!((a[0] - 0.45).abs() < 1e-6 && (b[0] - 0.55).abs() < 1e-6);
        assert_eq!(a[1], 0.5);
    }

    /// Title memory for the map check: sparse bytes.
    #[derive(Default)]
    struct Arena(BTreeMap<u64, u8>);

    impl Arena {
        fn put(&mut self, at: u64, bytes: &[u8]) {
            for (i, &b) in bytes.iter().enumerate() {
                self.0.insert(at + i as u64, b);
            }
        }
    }

    impl Mem for Arena {
        fn bytes<const N: usize>(&self, at: u64) -> Option<[u8; N]> {
            let mut out = [0u8; N];
            for (i, b) in out.iter_mut().enumerate() {
                *b = *self.0.get(&(at + i as u64))?;
            }
            Some(out)
        }
    }

    #[test]
    fn the_map_is_shown_only_with_its_handler_bound_and_its_widget_visible() {
        const BASE_AT: u64 = 0x1_4000_0000;
        const HANDLER: u64 = 0x2_0000_0000;
        const HOLDER: u64 = 0x2_0001_0000;
        const CAM: u64 = 0x2_0002_0000;
        let mut m = Arena::default();
        m.put(HANDLER, &(BASE_AT + MAP_INPUT_HANDLER_VTABLE).to_le_bytes());
        m.put(HANDLER + 0x3c, &[1]);
        m.put(HANDLER + 0x48, &0x2_0003_0000u64.to_le_bytes());
        m.put(HANDLER + 0x30, &HOLDER.to_le_bytes());
        m.put(HOLDER + 0x10, &CAM.to_le_bytes());
        m.put(CAM, &0x1_4600_0000u64.to_le_bytes());
        m.put(CAM + 0x148, &0u32.to_le_bytes());
        m.put(CAM + 0x153, &[1]);
        m.put(CAM + 0x155, &[1]);
        m.put(CAM + 0x1c0, &0x2_0004_0000u64.to_le_bytes());
        assert_eq!(map_shown(&m, BASE_AT, HANDLER, 0), Some(true));
        assert_eq!(map_shown(&m, BASE_AT, HANDLER, CAM), Some(true));
        // Hidden widget, inactive handler, another vtable, no handler.
        m.put(CAM + 0x148, &0x400u32.to_le_bytes());
        assert_eq!(map_shown(&m, BASE_AT, HANDLER, 0), Some(false));
        m.put(CAM + 0x148, &0u32.to_le_bytes());
        m.put(HANDLER + 0x3c, &[0]);
        assert_eq!(map_shown(&m, BASE_AT, HANDLER, 0), Some(false));
        m.put(HANDLER + 0x3c, &[1]);
        assert_eq!(map_shown(&m, BASE_AT + 0x1000, HANDLER, 0), Some(false));
        assert_eq!(map_shown(&m, BASE_AT, 0, 0), Some(false));
        // A handler that cannot be read: not known (the caller says closed).
        assert_eq!(map_shown(&m, BASE_AT, 0x3_0000_0000, 0), None);
    }
}
