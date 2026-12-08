//! The free camera and the field of view (`VICTORY_CHEATS=1`). The game's
//! camera-frame function calls [`camera_point`] first, once a frame
//! (`victory_loader::camera_hook`, installed with the cheats and only when
//! the code it needs is the expected one). It writes the field of view
//! asked for into the frame and, while the free camera flies, the free
//! camera itself: into the frame, into the game's active camera and its
//! motion (which other parts of the frame read), and into the streaming and
//! detail focus, so that the world loads around it and not around the
//! player, who is held still meanwhile.
//!
//! Ported from ReTerryDavis/ReVIctory `crates/victory-hle/src/title_cheats.rs`
//! (GPL-3.0-or-later): ca1a3a6 (the free camera, the field of view, the
//! teleport to the free camera), 0b64e1e (the streaming and detail focus
//! that follows it), 985d218 (the game's active camera and its motion kept
//! with it) and main (`camera_point`, `toggle_freecam`,
//! `teleport_to_freecam`). Their overlay's feed (whether the free camera is
//! on, the field of view, the speed, the position) is plain atomics here;
//! their Cheats tab is key chords and log lines; their hidden cursor is not
//! ported (ours stays drawn).
//!
//! Flying, by key place whatever the layout (W/A/S/D are Z/Q/S/D on an
//! AZERTY keyboard): W and S forward and back, A and D sideways, E or Space
//! up, Q or Ctrl down, Shift four times as fast, Alt a fifth as fast (and
//! slower turns); the mouse, the arrows or I/J/K/L turn; the two keys left
//! of Backspace (minus and equals on QWERTY) halve and double the speed.
//! Only with one of our windows in front and Ctrl and Alt not both held (a
//! chord then). The game sees no keys and the pads at rest meanwhile
//! (`modules::gameinput`).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::time::Instant;

use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_DOWN, VK_LEFT, VK_MENU, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetWindowInfo, GetWindowThreadProcessId, SetCursorPos,
    WINDOWINFO,
};

use super::keys::{PLACE_EQUALS, PLACE_MINUS, held, held_at};
use super::make::{Vec4, game, set_entity_frozen, warp};
use super::sites::{
    ACTIVE_CAMERA, ACTIVE_CAMERA_MOVE, ACTIVE_CAMERA_SPEED, ENTITY_FROZEN_BYTE,
    FOCUS_CLEAR_DEFAULT, FOCUS_CLEAR_POP_OVERRIDE, FOCUS_PRIORITY, FOCUS_SET_POP_OVERRIDE,
    FOCUS_SET_POS_AND_VEL, FRAME_FOV, FRAME_POSITION, PLAYER_PED, PLAYER_VEHICLE, VIEWPORT_FLAGS,
};
use super::{BASE, Cheat, peek};

/// A step of the field of view a key asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FovStep {
    Wider,
    Narrower,
    /// Back to the game's own.
    Game,
}

/// Degrees a step; the field of view kept within (ReVIctory's slider).
const FOV_STEP: f32 = 5.0;
const FOV_MIN: f32 = 25.0;
const FOV_MAX: f32 = 120.0;
/// Metres a second at the start, and the speeds the keys keep to.
const SPEED_START: f32 = 18.0;
const SPEED_MIN: f32 = 2.0;
const SPEED_MAX: f32 = 150.0;
/// Radians a pixel of mouse, and a second of an arrow key.
const MOUSE_TURN: f32 = 0.0028;
const KEY_TURN: f32 = 1.65;
/// The pitch kept off straight up and down.
const PITCH_MAX: f32 = 1.48;
/// Metres of a sector, as the frame packs a position.
const SECTOR: f32 = 32.0;

/// The keys' places (scan codes) the flight reads.
const PLACE_Q: u32 = 0x10;
const PLACE_W: u32 = 0x11;
const PLACE_E: u32 = 0x12;
const PLACE_I: u32 = 0x17;
const PLACE_A: u32 = 0x1e;
const PLACE_S: u32 = 0x1f;
const PLACE_D: u32 = 0x20;
const PLACE_J: u32 = 0x24;
const PLACE_K: u32 = 0x25;
const PLACE_L: u32 = 0x26;

/// The camera hook is installed.
static HOOKED: AtomicBool = AtomicBool::new(false);
/// The hook has run once.
static SEEN: AtomicBool = AtomicBool::new(false);
/// The free camera is asked for.
static ON: AtomicBool = AtomicBool::new(false);
/// The free camera flies (it took over a frame and has not given it back).
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The field of view asked for (f32 bits; 0: the game's own), and the
/// game's own as last seen.
static FOV: AtomicU32 = AtomicU32::new(0);
static GAME_FOV: AtomicU32 = AtomicU32::new(0);
/// Metres a second (f32 bits).
static SPEED: AtomicU32 = AtomicU32::new(SPEED_START.to_bits());
/// We held the player still (and let go when the free camera is off).
static FROZE_PLAYER: AtomicBool = AtomicBool::new(false);
/// We moved the streaming focus (and give it back).
static SET_FOCUS: AtomicBool = AtomicBool::new(false);
/// Where the free camera is (for the teleport).
static POSITION: Mutex<Option<[f32; 3]>> = Mutex::new(None);

/// The flight, only the camera hook's (and taken without waiting).
struct Flight {
    pos: [f32; 3],
    yaw: f32,
    pitch: f32,
    last_frame: Option<Instant>,
    /// Where the pointer was last seen, while the mouse turns the camera.
    mouse: Option<(i32, i32)>,
    /// Where the pointer was before it was put back to the window's middle.
    warped_from: Option<(i32, i32)>,
    /// Putting the pointer back does not hold here (the pointer only turns
    /// the camera until it reaches the screen's edge).
    warp_fails: bool,
    /// Minus and equals were down (the speed's keys).
    speed_keys: [bool; 2],
}

static FLIGHT: Mutex<Flight> = Mutex::new(Flight {
    pos: [0.0; 3],
    yaw: 0.0,
    pitch: 0.0,
    last_frame: None,
    mouse: None,
    warped_from: None,
    warp_fails: false,
    speed_keys: [false; 2],
});

/// Whether `cheat` needs the camera hook.
pub(super) fn uses_camera(cheat: Cheat) -> bool {
    matches!(
        cheat,
        Cheat::FreeCam(_) | Cheat::TeleportToFreeCam | Cheat::FieldOfView(_)
    )
}

/// Hooks the game's camera-frame function.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub(super) unsafe fn install(base: usize, size: usize) -> Result<(), &'static str> {
    let hook = camera_point as *const () as usize;
    // SAFETY: as the caller says; the hook is a function of ours that lives
    // as long as the process and catches its panics.
    unsafe { victory_loader::camera_hook::install(base, size, hook) }?;
    HOOKED.store(true, Relaxed);
    Ok(())
}

/// Whether the free camera is asked for.
pub(super) fn on() -> bool {
    ON.load(Relaxed)
}

/// Whether the free camera flies now: the game is shown no keys and the
/// pads at rest.
pub(super) fn flying() -> bool {
    super::running() && ON.load(Relaxed)
}

fn player(base: usize) -> usize {
    peek(base + PLAYER_PED, 8).unwrap_or(0) as usize
}

/// The free camera on or off (on the game's task queue 4).
pub(super) fn toggle(base: usize, on: bool) -> Result<String, String> {
    if !HOOKED.load(Relaxed) {
        return Err("the camera hook is not installed".to_owned());
    }
    ON.store(on, Relaxed);
    if !on {
        let let_go = unfreeze_player(base);
        clear_focus(base);
        return Ok(format!(
            "off; the camera and the streaming focus are the game's again{}",
            if let_go { ", the player let go" } else { "" }
        ));
    }
    let ped = player(base);
    let still = match peek(ped + ENTITY_FROZEN_BYTE, 1) {
        _ if ped == 0 => "no player to hold still",
        Some(flags) if flags & 1 == 0 => {
            set_entity_frozen(ped, true);
            FROZE_PLAYER.store(true, Relaxed);
            "the player held still"
        }
        Some(_) => "the player was held still already",
        None => "the player cannot be read",
    };
    let speed = f32::from_bits(SPEED.load(Relaxed));
    Ok(format!(
        "on ({still}); fly with W/S, A/D, E or Space up, Q or Ctrl down (by place), Shift faster, \
         Alt slower; the mouse, the arrows or I/J/K/L turn; minus/equals halve/double the speed \
         ({speed:.0} m/s)"
    ))
}

/// Lets the player go if the free camera held it; whether it did.
fn unfreeze_player(base: usize) -> bool {
    if !FROZE_PLAYER.swap(false, Relaxed) {
        return false;
    }
    let ped = player(base);
    if ped != 0 {
        set_entity_frozen(ped, false);
    }
    true
}

/// The player (or the vehicle) to where the free camera is (on the game's
/// task queue 4).
pub(super) fn teleport(base: usize, ped: usize) -> Result<String, String> {
    if !ON.load(Relaxed) {
        return Err("the free camera is not on".to_owned());
    }
    let at = *POSITION.lock().unwrap_or_else(|e| e.into_inner());
    let Some([x, y, z]) = at else {
        return Err("the free camera has not flown yet".to_owned());
    };
    if !(x.is_finite() && y.is_finite() && z.is_finite()) {
        return Err("the free camera's position is not numbers".to_owned());
    }
    let car = peek(base + PLAYER_VEHICLE, 8).unwrap_or(0) as usize;
    let (target, in_vehicle) = if car != 0 { (car, true) } else { (ped, false) };
    warp(base, target, in_vehicle, x, y, z);
    Ok(format!(
        "{} moved to the free camera ({x:.0}, {y:.0}, z {z:.1})",
        if in_vehicle { "vehicle" } else { "player" }
    ))
}

/// The field of view a step wider or narrower, or the game's own again.
pub(super) fn field_of_view(step: FovStep) -> Result<String, String> {
    if !SEEN.load(Relaxed) {
        return Err("the game has shown no camera frame yet".to_owned());
    }
    let own = f32::from_bits(GAME_FOV.load(Relaxed));
    let now = f32::from_bits(FOV.load(Relaxed));
    let next = match step {
        FovStep::Game => 0.0,
        FovStep::Wider | FovStep::Narrower => {
            let from = if now > 0.0 { now } else { own };
            let by = if step == FovStep::Wider {
                FOV_STEP
            } else {
                -FOV_STEP
            };
            (from + by).round().clamp(FOV_MIN, FOV_MAX)
        }
    };
    FOV.store(next.to_bits(), Relaxed);
    Ok(if next > 0.0 {
        format!("{next:.0} degrees (the game's {own:.0})")
    } else {
        format!("the game's own ({own:.0} degrees)")
    })
}

/// The game's camera-frame function calls this first, once a frame, with
/// its arguments (`victory_loader::camera_hook`). Costs a few loads unless
/// the field of view is changed or the free camera flies. Must not unwind.
extern "system" fn camera_point(frame: *mut u8, _manager: usize, viewport: usize) {
    if frame.is_null() {
        return;
    }
    let frame = frame as usize;
    let _ = std::panic::catch_unwind(|| point(frame, viewport));
}

fn point(frame: usize, viewport: usize) {
    let fov_at = (frame + FRAME_FOV) as *mut f32;
    // SAFETY: the frame the caller (`+0xa81940`, compared at load) built on
    // its stack from the active camera, 0xa0 bytes and more.
    let own = unsafe { fov_at.read_volatile() };
    let fov = f32::from_bits(FOV.load(Relaxed));
    if (1.0..=130.0).contains(&own) && (fov <= 0.0 || (own - fov).abs() > 0.01) {
        GAME_FOV.store(own.to_bits(), Relaxed);
    }
    if !SEEN.load(Relaxed) && !SEEN.swap(true, Relaxed) {
        tracing::info!(
            fov = own,
            "title cheats: the first camera frame seen by the camera hook"
        );
    }
    if fov > 0.0 {
        // SAFETY: as above; the frame's vertical field of view.
        unsafe { fov_at.write_volatile(fov) };
    }
    if ON.load(Relaxed) {
        if let Ok(mut flight) = FLIGHT.try_lock() {
            fly(&mut flight, frame, viewport, fov);
        }
    } else if ACTIVE.load(Relaxed) || SET_FOCUS.load(Relaxed) {
        land(viewport);
    }
}

/// The camera given back to the game.
fn land(viewport: usize) {
    let base = BASE.load(Relaxed);
    if ACTIVE.swap(false, Relaxed) {
        if let Ok(mut flight) = FLIGHT.try_lock() {
            flight.last_frame = None;
            flight.mouse = None;
            flight.warped_from = None;
        }
        forget_previous_frame(viewport);
        if base != 0 {
            clear_motion(base);
        }
    }
    if base != 0 {
        clear_focus(base);
    }
}

/// Bit 3 of the viewport's flags off: the viewport's update does not blend
/// with the previous frame's camera (no smear when the camera jumps).
fn forget_previous_frame(viewport: usize) {
    if let Some(flags) = peek(viewport + VIEWPORT_FLAGS, 1) {
        // SAFETY: readable just now; the viewport the game hands its
        // camera-frame function, whose flags it writes too.
        unsafe { ((viewport + VIEWPORT_FLAGS) as *mut u8).write_volatile(flags as u8 & !0x08) };
    }
}

fn f32_at(at: usize) -> f32 {
    // SAFETY: in the camera frame on the caller's stack (see `point`).
    unsafe { (at as *const f32).read_volatile() }
}

/// One frame of flight: the keys and the mouse read, the camera written.
fn fly(flight: &mut Flight, frame: usize, viewport: usize, fov: f32) {
    if !ACTIVE.load(Relaxed) {
        // From where the game's camera is: its position by sector, and the
        // way its forward row points.
        let w = f32_at(frame + FRAME_POSITION + 12).to_bits();
        let sector = |half: u32| f32::from(half as u16 as i16) * SECTOR;
        flight.pos = [
            f32_at(frame + FRAME_POSITION) + sector(w),
            f32_at(frame + FRAME_POSITION + 4) + sector(w >> 16),
            f32_at(frame + FRAME_POSITION + 8),
        ];
        let forward = [
            f32_at(frame + 0x10),
            f32_at(frame + 0x14),
            f32_at(frame + 0x18),
        ];
        flight.yaw = forward[0].atan2(forward[1]);
        flight.pitch = forward[2].clamp(-0.995, 0.995).asin();
        flight.last_frame = Some(Instant::now());
        flight.mouse = None;
        flight.warped_from = None;
        if !flight.pos.iter().all(|v| v.is_finite()) || !flight.yaw.is_finite() {
            return;
        }
        forget_previous_frame(viewport);
        ACTIVE.store(true, Relaxed);
        tracing::info!(
            x = flight.pos[0],
            y = flight.pos[1],
            z = flight.pos[2],
            "title cheats: the free camera took over the camera"
        );
    }
    let now = Instant::now();
    let dt = flight.last_frame.replace(now).map_or(1.0 / 60.0, |last| {
        now.duration_since(last).as_secs_f32().clamp(0.0005, 0.1)
    });
    let before = flight.pos;
    let chord = held(VK_CONTROL) && held(VK_MENU);
    match our_window() {
        Some(window) if !chord => steer(flight, window, dt),
        _ => {
            flight.mouse = None;
            flight.warped_from = None;
        }
    }
    flight.pitch = flight.pitch.clamp(-PITCH_MAX, PITCH_MAX);

    let (sy, cy) = flight.yaw.sin_cos();
    let (sp, cp) = flight.pitch.sin_cos();
    let right = [cy, -sy, 0.0, 0.0];
    let forward = [cp * sy, cp * cy, sp, 0.0];
    let up = [-sp * sy, -sp * cy, cp, 0.0];
    let [x, y, z] = flight.pos;
    let sector = |v: f32| {
        (v / SECTOR)
            .trunc()
            .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
    };
    let (sector_x, sector_y) = (sector(x), sector(y));
    let packed = u32::from(sector_x as u16) | (u32::from(sector_y as u16) << 16);
    let position = [
        x - f32::from(sector_x) * SECTOR,
        y - f32::from(sector_y) * SECTOR,
        z,
        f32::from_bits(packed),
    ];
    let rows = [right, forward, up, position];
    let rows_at = frame as *mut [f32; 4];
    for (i, row) in rows.iter().enumerate() {
        // SAFETY: the frame's four rows (see `point`).
        unsafe { rows_at.add(i).write_volatile(*row) };
    }
    let moved = [
        flight.pos[0] - before[0],
        flight.pos[1] - before[1],
        flight.pos[2] - before[2],
    ];
    let speed = moved.map(|m| m / dt);
    let base = BASE.load(Relaxed);
    if base != 0 {
        keep_active_camera(base, &rows, moved, speed, fov);
        set_focus(base, flight.pos, speed);
    }
    *POSITION.lock().unwrap_or_else(|e| e.into_inner()) = Some(flight.pos);
}

/// The keys and the mouse, with one of our windows in front.
fn steer(flight: &mut Flight, window: HWND, dt: f32) {
    let slow = held(VK_MENU);
    let turn = if slow { 0.35 } else { 1.0 };
    mouse(flight, window, turn);
    let by = KEY_TURN * turn * dt;
    if held(VK_LEFT) || held_at(PLACE_J) {
        flight.yaw -= by;
    }
    if held(VK_RIGHT) || held_at(PLACE_L) {
        flight.yaw += by;
    }
    if held(VK_UP) || held_at(PLACE_I) {
        flight.pitch += by;
    }
    if held(VK_DOWN) || held_at(PLACE_K) {
        flight.pitch -= by;
    }

    let mut speed = f32::from_bits(SPEED.load(Relaxed));
    for (i, (place, factor)) in [(PLACE_MINUS, 0.5), (PLACE_EQUALS, 2.0)]
        .into_iter()
        .enumerate()
    {
        let down = held_at(place);
        if down && !flight.speed_keys[i] {
            speed = (speed * factor).clamp(SPEED_MIN, SPEED_MAX);
            SPEED.store(speed.to_bits(), Relaxed);
            tracing::info!(
                metres_a_second = speed,
                "title cheats: the free camera's speed"
            );
        }
        flight.speed_keys[i] = down;
    }
    if held(VK_SHIFT) {
        speed *= 4.0;
    } else if slow {
        speed *= 0.2;
    }
    let step = speed * dt;
    let (sy, cy) = flight.yaw.sin_cos();
    let (sp, cp) = flight.pitch.sin_cos();
    let forward = [cp * sy, cp * cy, sp];
    let right = [cy, -sy];
    let along = f32::from(u8::from(held_at(PLACE_W))) - f32::from(u8::from(held_at(PLACE_S)));
    let across = f32::from(u8::from(held_at(PLACE_D))) - f32::from(u8::from(held_at(PLACE_A)));
    let rise = f32::from(u8::from(held_at(PLACE_E) || held(VK_SPACE)))
        - f32::from(u8::from(held_at(PLACE_Q) || held(VK_CONTROL)));
    flight.pos[0] += (forward[0] * along + right[0] * across) * step;
    flight.pos[1] += (forward[1] * along + right[1] * across) * step;
    flight.pos[2] += (forward[2] * along + rise) * step;
}

/// The window in front, if it is one of our process's.
fn our_window() -> Option<HWND> {
    let mut process = 0;
    // SAFETY: plain queries; a null window gives process 0.
    unsafe {
        let window = GetForegroundWindow();
        GetWindowThreadProcessId(window, &mut process);
        (!window.is_null() && process == GetCurrentProcessId()).then_some(window)
    }
}

/// The middle of `window`'s client area, on the screen.
fn middle(window: HWND) -> Option<(i32, i32)> {
    let mut info = WINDOWINFO {
        cbSize: size_of::<WINDOWINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: room for the answer, its size set.
    if unsafe { GetWindowInfo(window, &mut info) } == 0 {
        return None;
    }
    let r = info.rcClient;
    (r.right - r.left >= 64 && r.bottom - r.top >= 64)
        .then_some(((r.left + r.right) / 2, (r.top + r.bottom) / 2))
}

fn pointer() -> Option<(i32, i32)> {
    let mut at = POINT::default();
    // SAFETY: room for the answer.
    (unsafe { GetCursorPos(&mut at) } != 0).then_some((at.x, at.y))
}

fn distance(a: (i32, i32), b: (i32, i32)) -> f32 {
    let (dx, dy) = ((a.0 - b.0) as f32, (a.1 - b.1) as f32);
    (dx * dx + dy * dy).sqrt()
}

/// The mouse turns the camera by how far the pointer moved, the pointer put
/// back to the window's middle each time (as ReVIctory does). Where that
/// does not hold (the pointer is found back where it was), the pointer is
/// left where it goes from then on.
fn mouse(flight: &mut Flight, window: HWND, turn: f32) {
    let (Some(centre), Some(at)) = (middle(window), pointer()) else {
        flight.mouse = None;
        return;
    };
    let Some(last) = flight.mouse else {
        flight.mouse = Some(put_back(flight, centre, at));
        return;
    };
    if let Some(from) = flight.warped_from.take() {
        let off_middle = distance(at, centre);
        if off_middle > 64.0 && distance(at, from) * 4.0 < off_middle {
            flight.warp_fails = true;
            flight.mouse = Some(at);
            tracing::info!(
                "title cheats: the pointer cannot be put back to the window's middle here: the \
                 mouse turns the free camera until the pointer reaches the screen's edge, the \
                 arrows or I/J/K/L turn it further"
            );
            return;
        }
    }
    let (dx, dy) = (at.0 - last.0, at.1 - last.1);
    if dx != 0 || dy != 0 {
        flight.yaw += dx as f32 * MOUSE_TURN * turn;
        flight.pitch -= dy as f32 * MOUSE_TURN * turn;
        flight.mouse = Some(put_back(flight, centre, at));
    }
}

/// Puts the pointer back to `centre` (from `at`); where it is then.
fn put_back(flight: &mut Flight, centre: (i32, i32), at: (i32, i32)) -> (i32, i32) {
    if flight.warp_fails {
        return at;
    }
    // SAFETY: a plain request; one of our windows is in front.
    if unsafe { SetCursorPos(centre.0, centre.1) } == 0 {
        flight.warp_fails = true;
        return at;
    }
    flight.warped_from = Some(at);
    pointer().unwrap_or(centre)
}

/// The game's active camera (`+0xa02cf40`), which the next frame starts
/// from and other parts of this one read (the water's, the sound's), and
/// its move and speed over the frame, kept with the free camera.
fn keep_active_camera(
    base: usize,
    rows: &[[f32; 4]; 4],
    moved: [f32; 3],
    speed: [f32; 3],
    fov: f32,
) {
    let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
    let moved = [finite(moved[0]), finite(moved[1]), finite(moved[2]), 0.0];
    let speed = speed.map(|v| finite(v).clamp(-250.0, 250.0));
    let speed = [speed[0], speed[1], speed[2], 0.0];
    let camera = (base + ACTIVE_CAMERA) as *mut [f32; 4];
    // SAFETY: globals of the image's .data, 16-byte aligned, which the
    // compared code reads and writes as written here (`sites`).
    unsafe {
        for (i, row) in rows.iter().enumerate() {
            camera.add(i).write_volatile(*row);
        }
        if fov > 0.0 {
            ((base + ACTIVE_CAMERA + FRAME_FOV) as *mut f32).write_volatile(fov);
        }
        ((base + ACTIVE_CAMERA_MOVE) as *mut [f32; 4]).write_volatile(moved);
        ((base + ACTIVE_CAMERA_SPEED) as *mut [f32; 4]).write_volatile(speed);
    }
}

/// The camera's move and speed zeroed when the game has its camera back
/// (else the jump back reads as one frame of great speed).
fn clear_motion(base: usize) {
    // SAFETY: as in `keep_active_camera`.
    unsafe {
        ((base + ACTIVE_CAMERA_MOVE) as *mut [f32; 4]).write_volatile([0.0; 4]);
        ((base + ACTIVE_CAMERA_SPEED) as *mut [f32; 4]).write_volatile([0.0; 4]);
    }
}

/// The streaming and detail focus to the free camera, by the game's own
/// functions (the position in place of the player's, and the same at the
/// priority of the game's scene streamers).
fn set_focus(base: usize, pos: [f32; 3], speed: [f32; 3]) {
    if !pos.iter().all(|v| v.is_finite()) {
        return;
    }
    let pos = Vec4([pos[0], pos[1], pos[2], 0.0]);
    let speed = speed.map(|v| {
        if v.is_finite() {
            v.clamp(-250.0, 250.0)
        } else {
            0.0
        }
    });
    let speed = Vec4([speed[0], speed[1], speed[2], 0.0]);
    type SetFocus = unsafe extern "system" fn(*const Vec4, *const Vec4);
    type SetOverride = unsafe extern "system" fn(*const Vec4, *const Vec4, i32);
    // SAFETY: compared at load; both copy the two 16-byte aligned vectors.
    unsafe {
        game::<SetFocus>(base, FOCUS_SET_POS_AND_VEL)(&pos, &speed);
        game::<SetOverride>(base, FOCUS_SET_POP_OVERRIDE)(&pos, &speed, FOCUS_PRIORITY);
    }
    SET_FOCUS.store(true, Relaxed);
}

/// The streaming and detail focus back to the player, if we moved it.
fn clear_focus(base: usize) {
    if base == 0 || !SET_FOCUS.swap(false, Relaxed) {
        return;
    }
    type ClearDefault = unsafe extern "system" fn();
    type ClearOverride = unsafe extern "system" fn(i32);
    // SAFETY: compared at load; the game clears them the same way.
    unsafe {
        game::<ClearDefault>(base, FOCUS_CLEAR_DEFAULT)();
        game::<ClearOverride>(base, FOCUS_CLEAR_POP_OVERRIDE)(FOCUS_PRIORITY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_camera_cheats_are_the_ones_hooked() {
        assert!(uses_camera(Cheat::FreeCam(true)));
        assert!(uses_camera(Cheat::TeleportToFreeCam));
        assert!(uses_camera(Cheat::FieldOfView(FovStep::Game)));
        assert!(!uses_camera(Cheat::TeleportWaypoint));
    }

    #[test]
    fn the_pointer_distance_is_euclidean() {
        assert_eq!(distance((0, 0), (3, 4)), 5.0);
        assert_eq!(distance((-3, 10), (-3, 10)), 0.0);
    }
}
