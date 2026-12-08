//! AMD FidelityFX frame generation on the frames the host upscales
//! (`VICTORY_FIDELITYFX_FRAMEGEN=1` beside `VICTORY_FIDELITYFX_DIR`, whose
//! folder must also hold `amd_fidelityfx_framegeneration_dx12.dll`, the
//! FidelityFX SDK v2.4.0's signed build; its built-in 3.x provider). The
//! title asks for none: each host upscale's depth, motion vectors and
//! constants are kept ([`record`]), and those of the last submitted list
//! feed the next present, which generates one frame between the last real
//! frame and its own ([`Presentation::generate`]).
//!
//! Ported from lobomfz/VIctory-xmem: c1cd825f (the inputs taken at the
//! upscale, the generator), 4549b908 (`VICTORY_FIDELITYFX_FRAMEGEN_DEBUG`,
//! replaced and missing inputs counted), 66247630 (a failure turns it off
//! and presenting goes on), 883f598a (generated without AMD's proxy swap
//! chain, its `VICTORY_FIDELITYFX_FRAMEGEN_DIRECT=1`) and 6aeffac2 (rendered
//! and generated frames counted apart). Only xmem's direct path is taken,
//! and it is the only one here: on RADV the proxy swap chain presents on a
//! queue of its own, which vkd3d-proton maps onto our one graphics queue and
//! lets in by staggering ours (about 6 ms a real frame in xmem's
//! measurements); it would also replace our swap chain, our pace and our
//! presents sent ahead.
//!
//! On our presenter (`crate::host`): the present's own list prepares the
//! generator with the upscale's depth and motion, copies the frame into a
//! texture of ours, generates the frame before it into another, and puts
//! that one into the current back buffer (with the interface plane composed
//! over it, not interpolated); the real frame goes into the next back
//! buffer, as without frame generation. The generated frame is presented at
//! once and the real one is held for the pace's thread (`host::pace`), which
//! presents it a share of the real frames' mean time later
//! (`VICTORY_FIDELITYFX_FRAMEGEN_REAL_AT`, a half by default). xmem's timing
//! of that second present by the next frame's submissions (its `slot.rs`)
//! and its card timestamps are left out.
//!
//! shortcut: an RGBA8 frame and swap chain only; other frames are shown as
//! they are.

use std::ffi::{CStr, c_void};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC,
    D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_FLAGS,
    D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_DEST,
    D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
    D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATES,
    D3D12_TEXTURE_LAYOUT_UNKNOWN, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::core::Interface;

use crate::clock::Instant;
use crate::host::{Host, HostList, transition};
use crate::resource::HostTexture;

const DLL: &str = "amd_fidelityfx_framegeneration_dx12.dll";
const OK: u32 = 0;
/// What a DLL without the swap-chain-free path answers the first
/// configuration with ([`NO_SWAPCHAIN_CONTEXT_NOTIFY`]).
const RUNTIME_ERROR: u32 = 3;

// FidelityFX SDK v2.4.0: ffx_api.h, ffx_framegeneration.h and ffx_api_dx12.h.
const BACKEND_DX12: u64 = 2;
const GET_VERSIONS: u64 = 4;
const OVERRIDE_VERSION: u64 = 5;
const PROVIDER_VERSION: u64 = 6;
const CREATE: u64 = 0x20001;
const CONFIGURE: u64 = 0x20002;
const DISPATCH: u64 = 0x20003;
const PREPARE: u64 = 0x2000c;
const VERSION: u64 = 0x2000e;
const TEXTURE_2D: u32 = 2;
const RGBA8_UNORM: u32 = 10;
const TRANSFER_SRGB: u32 = 0;
/// Display-resolution motion vectors, jitter cancellation, inverted and
/// infinite depth: the upscale's creation flags that also mean something here.
const MOTION_DEPTH_FLAGS: u32 = 0b11110;
/// The generator is driven by hand, with no swap chain of AMD's.
const NO_SWAPCHAIN_CONTEXT_NOTIFY: u32 = 1 << 3;
/// Tear lines, reset indicators, debug view (the pacing lines, 16, are the
/// proxy swap chain's).
const DEBUG_FLAGS: u32 = 0b111;
const FFX_USAGE_UAV: u32 = 1 << 1;
const FFX_COMPUTE_READ: u32 = 1 << 2;
const FFX_PIXEL_READ: u32 = 1 << 3;
const HOST_NON_PIXEL_SHADER_RESOURCE: u32 = 0x40;

/// The swap chain's buffers with frame generation on: two presents a frame,
/// and the real frame's buffer (the next) is written in the same list as
/// the generated one's, so a buffer is written two presents or more after
/// the one that showed it (one, with two buffers, without frame generation).
pub(crate) const BUFFERS: u32 = 4;
/// After a failure: real frames only for this long, then a new generator.
const RETRY: Duration = Duration::from_secs(2);
/// Failures after which frame generation stays off for the run.
const MOST_FAILURES: u32 = 3;
/// A longer time between two presents is no frame (a load, a pause).
const NO_FRAME_NS: f64 = 250e6;
/// Presents the mean time between real frames is smoothed over.
const SMOOTH: f64 = 8.0;
/// Less than this is not worth the pace's thread waking.
const LEAST_NS: f64 = 1e6;

#[repr(C)]
struct Header {
    kind: u64,
    next: *mut Header,
}

fn header(kind: u64) -> Header {
    Header {
        kind,
        next: null_mut(),
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Resource {
    resource: *mut c_void,
    description: [u32; 8],
    state: u32,
}

const EMPTY: Resource = Resource {
    resource: null_mut(),
    description: [0; 8],
    state: 0,
};

#[repr(C)]
struct BackendDx12 {
    header: Header,
    device: *mut c_void,
}

#[repr(C)]
struct Version {
    header: Header,
    version: u32,
}

#[repr(C)]
struct Versions {
    header: Header,
    effect: u64,
    device: *mut c_void,
    count: *mut u64,
    ids: *mut u64,
    names: *mut *const std::ffi::c_char,
}

#[repr(C)]
struct ProviderOverride {
    header: Header,
    id: u64,
}

#[repr(C)]
struct Create {
    header: Header,
    flags: u32,
    display: [u32; 2],
    max_render: [u32; 2],
    format: u32,
}

#[repr(C)]
struct Configure {
    header: Header,
    swapchain: *mut c_void,
    present_callback: *const c_void,
    present_user: *mut c_void,
    generate_callback: *const c_void,
    generate_user: *mut c_void,
    enabled: bool,
    allow_async: bool,
    hudless: Resource,
    flags: u32,
    only_generated: bool,
    rect: [i32; 4],
    id: u64,
}

#[repr(C)]
struct Prepare {
    header: Header,
    id: u64,
    flags: u32,
    list: *mut c_void,
    render: [u32; 2],
    jitter: [f32; 2],
    scale: [f32; 2],
    time_ms: f32,
    reset: bool,
    camera: [f32; 4],
    depth: Resource,
    motion: Resource,
    camera_position: [f32; 3],
    camera_up: [f32; 3],
    camera_right: [f32; 3],
    camera_forward: [f32; 3],
}

#[repr(C)]
struct Generate {
    header: Header,
    list: *mut c_void,
    color: Resource,
    output: [Resource; 4],
    count: u32,
    reset: bool,
    transfer: u32,
    luminance: [f32; 2],
    rect: [i32; 4],
    id: u64,
}

#[repr(C)]
struct ProviderVersion {
    header: Header,
    id: u64,
    name: *const std::ffi::c_char,
}

const _: () = {
    use std::mem::offset_of;

    // x64 offsets, so a reordered field fails even at the same size.
    assert!(size_of::<Resource>() == 48);
    assert!(offset_of!(Resource, state) == 40);
    assert!(size_of::<Versions>() == 56);
    assert!(offset_of!(Versions, names) == 48);
    assert!(size_of::<ProviderOverride>() == 24);
    assert!(size_of::<Create>() == 40);
    assert!(offset_of!(Create, max_render) == 28);
    assert!(size_of::<Configure>() == 144);
    assert!(offset_of!(Configure, enabled) == 56);
    assert!(offset_of!(Configure, id) == 136);
    assert!(size_of::<Prepare>() == 232);
    assert!(offset_of!(Prepare, depth) == 88);
    assert!(offset_of!(Prepare, motion) == 136);
    assert!(offset_of!(Generate, color) == 24);
    assert!(offset_of!(Generate, count) == 264);
    assert!(offset_of!(Generate, reset) == 268);
    assert!(offset_of!(Generate, transfer) == 272);
    assert!(offset_of!(Generate, luminance) == 276);
    assert!(offset_of!(Generate, rect) == 284);
    assert!(offset_of!(Generate, id) == 304);
    assert!(size_of::<Generate>() == 312);
};

type CreateFn = unsafe extern "C" fn(*mut *mut c_void, *mut Header, *const c_void) -> u32;
type DestroyFn = unsafe extern "C" fn(*mut *mut c_void, *const c_void) -> u32;
type CallFn = unsafe extern "C" fn(*mut *mut c_void, *mut Header) -> u32;

struct Api {
    create: CreateFn,
    destroy: DestroyFn,
    configure: CallFn,
    query: CallFn,
    dispatch: CallFn,
    generator: u64,
}

static API: OnceLock<Api> = OnceLock::new();
/// Off for the run after [`MOST_FAILURES`], or refused by the DLL.
static OFF: AtomicBool = AtomicBool::new(false);

/// The id of a provider of `effect` whose version is `version` (a prefix
/// when it ends in a dot). A null device lists the SDK's built-in providers.
fn find_provider(query: CallFn, effect: u64, device: *mut c_void, version: &[u8]) -> Option<u64> {
    let mut count = 0;
    let mut versions = Versions {
        header: header(GET_VERSIONS),
        effect,
        device,
        count: &mut count,
        ids: null_mut(),
        names: null_mut(),
    };
    // SAFETY: a null context asks for the versions; the description and its
    // count live through both calls.
    if unsafe { query(null_mut(), &mut versions.header) } != OK || !(1..=64).contains(&count) {
        return None;
    }
    let mut ids = vec![0; count as usize];
    let mut names = vec![null(); count as usize];
    versions.ids = ids.as_mut_ptr();
    versions.names = names.as_mut_ptr();
    // SAFETY: both arrays hold `count` entries.
    if unsafe { query(null_mut(), &mut versions.header) } != OK {
        return None;
    }
    ids.into_iter().zip(names).find_map(|(id, name)| {
        if id == 0 || name.is_null() {
            return None;
        }
        // SAFETY: the API's version names are static and NUL-terminated.
        let name = unsafe { CStr::from_ptr(name) }.to_bytes();
        let matches = if version.ends_with(b".") {
            name.starts_with(version)
        } else {
            name == version
        };
        matches.then_some(id)
    })
}

/// Loads AMD's frame generation from `dir`, which turns it on: the DLL's
/// path, or why not.
pub(crate) fn load(dir: &Path) -> Result<String, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        LoadLibraryExW,
    };
    // The search flags below want a full path.
    let path = std::path::absolute(dir.join(DLL)).map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err(format!("no {DLL} there"));
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let search = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
    // SAFETY: a NUL-terminated path; its own folder and System32 only.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), null_mut(), search) };
    if module.is_null() {
        return Err(format!(
            "{DLL} did not load ({})",
            std::io::Error::last_os_error()
        ));
    }
    let find = |name: &CStr| {
        // SAFETY: a loaded module and a NUL-terminated name.
        unsafe { GetProcAddress(module, name.as_ptr().cast()) }
            .map(|f| f as *const c_void)
            .ok_or_else(|| format!("{DLL} has no {}", name.to_string_lossy()))
    };
    // SAFETY: the API's exports, with their signatures.
    let api = unsafe {
        let query = std::mem::transmute::<*const c_void, CallFn>(find(c"ffxQuery")?);
        Api {
            create: std::mem::transmute::<*const c_void, CreateFn>(find(c"ffxCreateContext")?),
            destroy: std::mem::transmute::<*const c_void, DestroyFn>(find(c"ffxDestroyContext")?),
            configure: std::mem::transmute::<*const c_void, CallFn>(find(c"ffxConfigure")?),
            dispatch: std::mem::transmute::<*const c_void, CallFn>(find(c"ffxDispatch")?),
            generator: find_provider(query, CREATE, null_mut(), b"3.")
                .ok_or("no built-in Frame Generation 3 provider")?,
            query,
        }
    };
    let _ = API.set(api);
    Ok(path.display().to_string())
}

/// Whether the upscales' inputs are kept for frame generation.
pub(crate) fn enabled() -> bool {
    API.get().is_some() && !OFF.load(Ordering::Relaxed)
}

/// `VICTORY_FIDELITYFX_FRAMEGEN_DEBUG`: AMD's debug flags (1 tear lines,
/// 2 reset indicators, 4 debug view), read here.
fn debug_flags() -> u32 {
    static FLAGS: OnceLock<u32> = OnceLock::new();
    *FLAGS.get_or_init(|| {
        std::env::var("VICTORY_FIDELITYFX_FRAMEGEN_DEBUG")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(0)
            & DEBUG_FLAGS
    })
}

/// `VICTORY_FIDELITYFX_FRAMEGEN_REAL_AT`: when the real frame is presented
/// after the generated one, as a share of the real frames' mean time (0 to
/// 1; 0.5 unless set, read here).
fn real_at() -> f64 {
    static AT: OnceLock<f64> = OnceLock::new();
    *AT.get_or_init(|| {
        std::env::var("VICTORY_FIDELITYFX_FRAMEGEN_REAL_AT")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .map_or(0.5, |v| v.clamp(0.0, 1.0))
    })
}

/// An upscaled frame's depth and motion host copies, held until the
/// present list that reads them has run, and its constants.
#[derive(Clone)]
pub(crate) struct Inputs {
    pub(crate) depth: Arc<HostTexture>,
    pub(crate) motion: Arc<HostTexture>,
    pub(crate) frame: crate::external::FrameInputs,
}

// SAFETY: D3D12 resources are free-threaded; the rest is plain data.
unsafe impl Send for Inputs {}
// SAFETY: as above.
unsafe impl Sync for Inputs {}

static SUBMITTED: Mutex<Option<Inputs>> = Mutex::new(None);
static REPLACED: AtomicU64 = AtomicU64::new(0);
static MISSED: AtomicU64 = AtomicU64::new(0);

/// At an upscale recorded into `list`: once the list is submitted, its
/// inputs feed the next present, which runs after it on the queue.
pub(crate) fn record(list: &HostList, inputs: Inputs) {
    list.defer_host(move || {
        let replaced = SUBMITTED.lock().unwrap_or_else(|e| e.into_inner()).replace(inputs.clone()).is_some();
        if replaced {
            let n = REPLACED.fetch_add(1, Ordering::Relaxed) + 1;
            if n.is_power_of_two() {
                tracing::warn!(n, "FidelityFX frame generation: an upscale's inputs replaced before a present took them");
            }
        }
    });
}

fn take_inputs() -> Option<Inputs> {
    SUBMITTED.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Since the last frame-rate line: generated frames shown, real frames
/// shown with no generated one before them, generations started anew,
/// real frames not shown after their generated one.
static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
const GENERATED: usize = 0;
const PLAIN: usize = 1;
const RESETS: usize = 2;
const LOST: usize = 3;

/// With frame generation on, a line beside the frame meter's every second:
/// the meter counts the real frames (`frames` of them, `fps` a second),
/// this the generated ones shown between them.
pub(crate) fn line(frames: f64, fps: f64) {
    if API.get().is_none() || frames <= 0.0 || fps <= 0.0 {
        return;
    }
    let [generated, plain, resets, lost] =
        [GENERATED, PLAIN, RESETS, LOST].map(|i| STATS[i].swap(0, Ordering::Relaxed));
    let seconds = frames / fps;
    let made = generated as f64 / seconds;
    tracing::info!(
        "frame generation (VICTORY_FIDELITYFX_FRAMEGEN): {:.1} frames shown a second, {fps:.1} rendered and {made:.1} \
         generated; {:.1} rendered a second shown with none generated before them, {resets} generations started anew, \
         {lost} real frames not shown after their generated one{}",
        fps + made,
        plain as f64 / seconds,
        if OFF.load(Ordering::Relaxed) {
            " (off for the run)"
        } else {
            ""
        }
    );
}

struct Context {
    api: &'static Api,
    handle: *mut c_void,
}

impl Context {
    fn create(api: &'static Api, desc: &mut Header) -> Result<Self, u32> {
        let mut ctx = Self {
            api,
            handle: null_mut(),
        };
        // SAFETY: the typed chain and the handle slot live through the call.
        let code = unsafe { (api.create)(&mut ctx.handle, desc, null()) };
        if code == OK && !ctx.handle.is_null() {
            Ok(ctx)
        } else {
            Err(code)
        }
    }

    fn configure(&self, desc: &mut Header) -> u32 {
        // SAFETY: our context and a matching description.
        unsafe { (self.api.configure)(&mut { self.handle }, desc) }
    }

    fn dispatch(&self, desc: &mut Header) -> u32 {
        // SAFETY: our context and a matching description.
        unsafe { (self.api.dispatch)(&mut { self.handle }, desc) }
    }

    fn provider(&self) -> String {
        let mut q = ProviderVersion {
            header: header(PROVIDER_VERSION),
            id: 0,
            name: null(),
        };
        // SAFETY: a provider query on our context.
        let code = unsafe { (self.api.query)(&mut { self.handle }, &mut q.header) };
        if code != OK || q.name.is_null() {
            return String::new();
        }
        // SAFETY: a NUL-terminated name the DLL keeps.
        unsafe { CStr::from_ptr(q.name) }
            .to_string_lossy()
            .into_owned()
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: owned; dropped only after the presents that name it have
        // run ([`Presentation::renew`] settles first; the presenter itself
        // lives as long as the process).
        unsafe { (self.api.destroy)(&mut self.handle, null()) };
    }
}

/// What a present gives frame generation: the frame in `texture` (in
/// `state`, which it stays in), the title's interface plane if it presents
/// one (its state and the format it is read as), the current back buffer
/// (in the present state), the frame's size, the swap chain's format and
/// the frame's number.
pub(crate) struct Shown<'a> {
    pub(crate) texture: &'a ID3D12Resource,
    pub(crate) state: D3D12_RESOURCE_STATES,
    pub(crate) over: Option<(&'a ID3D12Resource, D3D12_RESOURCE_STATES, DXGI_FORMAT)>,
    pub(crate) back: &'a ID3D12Resource,
    pub(crate) size: (u32, u32),
    pub(crate) format: DXGI_FORMAT,
    pub(crate) frame: u64,
}

/// Frame generation for one presenter.
pub(crate) struct Presentation {
    api: &'static Api,
    generator: Option<Context>,
    /// The display size and the creation flags the generator was made for.
    key: Option<([u32; 2], u32)>,
    /// The last present generated: the next one continues from it.
    armed: bool,
    configured: bool,
    next_id: u64,
    last_frame: u64,
    retry_after: Option<Instant>,
    failures: u32,
    /// For each present list ([`crate::host`]'s presents sent ahead): the
    /// inputs its last flight read, held until the list is used again
    /// (which is once that flight has run).
    held: Vec<Option<Inputs>>,
    /// The real frame the generator reads, and the generated one.
    scene: Option<ID3D12Resource>,
    generated: Option<ID3D12Resource>,
    /// Puts the interface plane over the generated frame.
    composer: Option<crate::compose::Composer>,
    composer_failed: bool,
    /// When the last present came, and the mean time between them in
    /// nanoseconds: where the real frame is held to.
    ready: Option<Instant>,
    mean_ns: f64,
    logged: bool,
}

// SAFETY: D3D12 objects are free-threaded; the FidelityFX context is used
// only under the presenter's lock.
unsafe impl Send for Presentation {}

impl Presentation {
    /// Frame generation for a new presenter, if it is on: before its swap
    /// chain is made.
    pub(crate) fn new() -> Option<Self> {
        let api = API.get()?;
        if OFF.load(Ordering::Relaxed) {
            return None;
        }
        // vkd3d-proton's limit counts presents (two a frame here; 3 unless
        // set), and a present at the limit blocks the thread that presents.
        const LATENCY: &str = "VKD3D_SWAPCHAIN_LATENCY_FRAMES";
        let latency = match std::env::var(LATENCY) {
            Ok(value) => value,
            Err(_) => {
                // SAFETY: Windows locks its environment block; nothing keeps
                // a pointer into it.
                unsafe { std::env::set_var(LATENCY, "6") };
                "6 (set here)".into()
            }
        };
        tracing::info!(
            buffers = BUFFERS,
            latency_frames = %latency,
            real_at = real_at(),
            debug = debug_flags(),
            "FidelityFX frame generation: on, generated in the present's list (no proxy swap chain); the generated frame \
             presented at once, the real one held for the pace's thread"
        );
        Some(Self {
            api,
            generator: None,
            key: None,
            armed: false,
            configured: false,
            next_id: 0,
            last_frame: 0,
            retry_after: None,
            failures: 0,
            held: Vec::new(),
            scene: None,
            generated: None,
            composer: None,
            composer_failed: false,
            ready: None,
            mean_ns: 0.0,
            logged: false,
        })
    }

    /// A present that does not generate (one read back at once): its
    /// inputs go, and the next generation starts anew.
    pub(crate) fn skip(&mut self) {
        drop(take_inputs());
        self.plain();
    }

    /// No frame generated for this present.
    fn plain(&mut self) -> bool {
        self.armed = false;
        STATS[PLAIN].fetch_add(1, Ordering::Relaxed);
        false
    }

    /// Records into `copy` (the present list in slot `slot`, open) the
    /// frame generated before `shown`'s frame, into `shown.back`, left in
    /// the copy-destination state for the panel. True if it did: the caller
    /// then puts the real frame into the next back buffer. False: nothing
    /// was written into the back buffer and it is still in the present state.
    pub(crate) fn generate(
        &mut self,
        host: &Host,
        copy: &HostList,
        slot: usize,
        shown: Shown<'_>,
    ) -> bool {
        let now = Instant::now();
        self.tick(now);
        if self.held.len() <= slot {
            self.held.resize_with(slot + 1, || None);
        }
        // The presenter uses a list again only once its last flight has run.
        self.held[slot] = None;
        let input = take_inputs();
        if OFF.load(Ordering::Relaxed) || self.retry_after.is_some_and(|after| now < after) {
            return self.plain();
        }
        let (width, height) = shown.size;
        let display = [width, height];
        // SAFETY: a live resource.
        let desc = unsafe { shown.texture.GetDesc() };
        let fits = shown.format == DXGI_FORMAT_R8G8B8A8_UNORM
            && matches!(desc.Format.0, 27..=29)
            && [desc.Width as u32, desc.Height] == display
            && desc.MipLevels == 1
            && desc.DepthOrArraySize == 1
            && desc.SampleDesc.Count == 1;
        if !fits {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(
                    format = desc.Format.0,
                    swap_format = shown.format.0,
                    "FidelityFX frame generation: only RGBA8 frames are generated between; such a frame is shown as it is"
                );
            });
            return self.plain();
        }
        let Some(input) = input.filter(|i| {
            i.frame
                .render
                .into_iter()
                .zip(display)
                .all(|(r, d)| r > 0 && r <= d)
        }) else {
            if self.armed {
                let n = MISSED.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_power_of_two() {
                    tracing::warn!(
                        n,
                        frame = shown.frame,
                        "FidelityFX frame generation: a present found no upscale's inputs"
                    );
                }
            }
            return self.plain();
        };
        let key = (display, input.frame.flags & MOTION_DEPTH_FLAGS);
        if (self.key != Some(key) || self.generator.is_none()) && !self.renew(host, key) {
            return self.plain();
        }
        let Some((scene, generated)) = self.textures(host, display) else {
            return self.plain();
        };
        if shown.over.is_some() && self.composer.is_none() && !self.composer_failed {
            match crate::compose::Composer::new(host, DXGI_FORMAT_R8G8B8A8_UNORM) {
                Ok(composer) => self.composer = Some(composer),
                Err(e) => {
                    tracing::warn!(error = %e, "FidelityFX frame generation: no composer for the interface plane; off");
                    self.composer_failed = true;
                }
            }
        }
        if shown.over.is_some() && self.composer.is_none() {
            return self.plain();
        }
        copy.keep(&scene);
        copy.keep(&generated);
        let reset = input.frame.reset || !self.armed || self.last_frame + 1 != shown.frame;
        let id = self.next_id;
        let flags = debug_flags() | NO_SWAPCHAIN_CONTEXT_NOTIFY;
        let rect = [0, 0, width as i32, height as i32];
        let mut configure = Configure {
            header: header(CONFIGURE),
            swapchain: null_mut(),
            present_callback: null(),
            present_user: null_mut(),
            generate_callback: null(),
            generate_user: null_mut(),
            enabled: true,
            allow_async: false,
            hudless: EMPTY,
            flags,
            only_generated: false,
            rect,
            id,
        };
        let Some(code) = self
            .generator
            .as_ref()
            .map(|g| g.configure(&mut configure.header))
        else {
            return self.plain();
        };
        if !self.configured {
            if code == RUNTIME_ERROR {
                OFF.store(true, Ordering::Relaxed);
                tracing::warn!(
                    code,
                    "FidelityFX frame generation: this DLL refuses to generate without its swap chain \
                     (NO_SWAPCHAIN_CONTEXT_NOTIFY); real frames only for this run"
                );
                return self.plain();
            }
            if code == OK {
                self.configured = true;
            }
        }
        if code != OK {
            self.failed(code, "configure");
            return self.plain();
        }
        let depth = read(copy, &input.depth, input.frame.depth_desc);
        let motion = read(copy, &input.motion, input.frame.motion_desc);
        let mut prepare = Prepare {
            header: header(PREPARE),
            id,
            flags,
            list: copy.list.as_raw(),
            render: input.frame.render,
            jitter: input.frame.jitter,
            scale: input.frame.motion_scale,
            time_ms: input.frame.frame_time_ms,
            reset,
            camera: input.frame.camera,
            depth,
            motion,
            camera_position: [0.0; 3],
            camera_up: [0.0, 1.0, 0.0],
            camera_right: [1.0, 0.0, 0.0],
            camera_forward: [0.0, 0.0, 1.0],
        };
        let Some(code) = self
            .generator
            .as_ref()
            .map(|g| g.dispatch(&mut prepare.header))
        else {
            return self.plain();
        };
        // The list reads them from here on, whatever comes next.
        self.held[slot] = Some(input);
        if code != OK {
            self.failed(code, "prepare");
            return self.plain();
        }
        let shader_read = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
        let (copy_from, copy_to) = (
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        // SAFETY: an open list; the textures live through it.
        unsafe {
            let mut pre = vec![transition(&scene, shader_read, copy_to)];
            let mut post = vec![transition(&scene, copy_to, shader_read)];
            if shown.state != copy_from {
                pre.push(transition(shown.texture, shown.state, copy_from));
                post.push(transition(shown.texture, copy_from, shown.state));
            }
            copy.list.ResourceBarrier(&pre);
            copy.list.CopyResource(&scene, shown.texture);
            copy.list.ResourceBarrier(&post);
        }
        let texture = |r: &ID3D12Resource, usage| Resource {
            resource: r.as_raw(),
            description: [TEXTURE_2D, RGBA8_UNORM, width, height, 1, 1, 0, usage],
            state: FFX_COMPUTE_READ | FFX_PIXEL_READ,
        };
        let mut generate = Generate {
            header: header(DISPATCH),
            list: copy.list.as_raw(),
            color: texture(&scene, 0),
            output: [texture(&generated, FFX_USAGE_UAV), EMPTY, EMPTY, EMPTY],
            count: 1,
            reset,
            transfer: TRANSFER_SRGB,
            luminance: [0.0; 2],
            rect,
            id,
        };
        let Some(code) = self
            .generator
            .as_ref()
            .map(|g| g.dispatch(&mut generate.header))
        else {
            return self.plain();
        };
        if code != OK {
            self.failed(code, "generate");
            return self.plain();
        }
        let back = shown.back;
        let (present, target) = (
            D3D12_RESOURCE_STATE_PRESENT,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
        );
        let drawn = match (shown.over, self.composer.as_mut()) {
            (Some((over, over_state, over_format)), Some(composer)) => {
                let pixel_read = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
                let mut pre = vec![transition(back, present, target)];
                let mut post = vec![transition(back, target, copy_to)];
                if over_state != pixel_read {
                    pre.push(transition(over, over_state, pixel_read));
                    post.push(transition(over, pixel_read, over_state));
                }
                copy.keep(over);
                // SAFETY: an open list; the textures live through it.
                unsafe { copy.list.ResourceBarrier(&pre) };
                let drawn = composer.record(
                    host,
                    slot,
                    &copy.list,
                    [
                        (&generated, DXGI_FORMAT_R8G8B8A8_UNORM),
                        (over, over_format),
                    ],
                    back,
                    (width, height),
                );
                // SAFETY: as above.
                unsafe { copy.list.ResourceBarrier(&post) };
                drawn
            }
            _ => {
                // SAFETY: an open list; the textures live through it.
                unsafe {
                    copy.list.ResourceBarrier(&[
                        transition(back, present, copy_to),
                        transition(&generated, shader_read, copy_from),
                    ]);
                    copy.list.CopyResource(back, &generated);
                    copy.list
                        .ResourceBarrier(&[transition(&generated, copy_from, shader_read)]);
                }
                Ok(())
            }
        };
        if let Err(e) = drawn {
            // Nothing was drawn: the back buffer goes back as it came.
            // SAFETY: an open list; the back buffer lives through it.
            unsafe {
                copy.list
                    .ResourceBarrier(&[transition(back, copy_to, present)])
            };
            tracing::warn!(error = %e, "FidelityFX frame generation: the interface plane was not composed; off");
            self.composer_failed = true;
            self.composer = None;
            return self.plain();
        }
        if reset {
            STATS[RESETS].fetch_add(1, Ordering::Relaxed);
        }
        if id == 0 {
            tracing::info!(
                frame = shown.frame,
                render = ?self.held[slot].as_ref().map(|i| i.frame.render),
                screen = ?shown.size,
                interface_plane = shown.over.is_some(),
                "FidelityFX frame generation: the first frame generated"
            );
        }
        if id == 300 {
            // A steady stretch forgives the failures before it.
            self.failures = 0;
        }
        self.armed = true;
        self.last_frame = shown.frame;
        self.next_id += 1;
        true
    }

    /// The generated frame was presented with `status`; `next_is_real`:
    /// the swap chain's current buffer is now the real frame's. Whether to
    /// present the real one.
    pub(crate) fn shown(&mut self, status: windows::core::HRESULT, next_is_real: bool) -> bool {
        if status.is_err() {
            tracing::warn!(
                ?status,
                "FidelityFX frame generation: a generated frame was not presented"
            );
            self.failed(status.0 as u32, "present");
        } else if status == windows::Win32::Foundation::S_OK {
            STATS[GENERATED].fetch_add(1, Ordering::Relaxed);
            if !self.logged && self.next_id >= 120 {
                self.logged = true;
                tracing::info!(
                    generated = self.next_id,
                    "FidelityFX frame generation: generated frames presented"
                );
            }
        }
        if !next_is_real {
            STATS[LOST].fetch_add(1, Ordering::Relaxed);
            self.armed = false;
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(
                    ?status,
                    "FidelityFX frame generation: the swap chain did not move to the real frame's buffer; that frame is not shown"
                );
            });
        }
        next_is_real
    }

    /// When the real frame after a generated one shown at `now` is to be
    /// presented; `None`: at once.
    pub(crate) fn real_due(&self, now: Instant) -> Option<Instant> {
        let after = self.mean_ns * real_at();
        (after >= LEAST_NS).then(|| now + Duration::from_nanos(after as u64))
    }

    /// A present came at `now`: the mean time between them.
    fn tick(&mut self, now: Instant) {
        let gap = self
            .ready
            .replace(now)
            .map(|at| now.saturating_duration_since(at).as_nanos() as f64);
        self.mean_ns = smooth(self.mean_ns, gap);
    }

    /// A failure (`code`, in `what`): real frames only for a while, then a
    /// new generator; off for the run after [`MOST_FAILURES`].
    fn failed(&mut self, code: u32, what: &str) {
        self.armed = false;
        self.key = None;
        self.failures += 1;
        if self.failures >= MOST_FAILURES {
            OFF.store(true, Ordering::Relaxed);
            tracing::warn!(
                code,
                what,
                "FidelityFX frame generation: failed again; off for the run, real frames only"
            );
        } else {
            self.retry_after = Some(Instant::now() + RETRY);
            tracing::warn!(
                code,
                what,
                "FidelityFX frame generation: failed; real frames only, a new generator in 2 s"
            );
        }
    }

    /// A generator for frames of `key`'s display size and flags (made for
    /// render sizes up to the display's, so that the title's own changes of
    /// render size need none).
    fn renew(&mut self, host: &Host, key: ([u32; 2], u32)) -> bool {
        if self.generator.is_some() {
            // Presents sent ahead may still run the old generator's work.
            crate::host::settle_for_fence();
        }
        self.generator = None;
        self.armed = false;
        self.retry_after = None;
        self.key = Some(key);
        self.next_id = 0;
        let (screen, flags) = key;
        let mut backend = BackendDx12 {
            header: header(BACKEND_DX12),
            device: host.device.as_raw(),
        };
        let mut version = Version {
            header: Header {
                kind: VERSION,
                next: &mut backend.header,
            },
            version: (4 << 22) | 2,
        };
        let mut provider = ProviderOverride {
            header: Header {
                kind: OVERRIDE_VERSION,
                next: &mut version.header,
            },
            id: self.api.generator,
        };
        let mut args = Create {
            header: Header {
                kind: CREATE,
                next: &mut provider.header,
            },
            flags,
            display: screen,
            max_render: screen,
            format: RGBA8_UNORM,
        };
        match Context::create(self.api, &mut args.header) {
            Ok(context) => {
                tracing::info!(
                    provider = context.provider(),
                    ?screen,
                    flags,
                    "FidelityFX frame generation: generator for the upscaled frames"
                );
                self.generator = Some(context);
                true
            }
            Err(code) => {
                self.failed(code, "creating the generator");
                false
            }
        }
    }

    /// The textures for the real frame the generator reads and for the
    /// generated one, at the display's size, in the shader-read state.
    fn textures(
        &mut self,
        host: &Host,
        display: [u32; 2],
    ) -> Option<(ID3D12Resource, ID3D12Resource)> {
        let stale = |t: &Option<ID3D12Resource>| {
            t.as_ref().is_none_or(|t| {
                // SAFETY: a live resource.
                let have = unsafe { t.GetDesc() };
                [have.Width as u32, have.Height] != display
            })
        };
        if stale(&self.scene) || stale(&self.generated) {
            // (What a list in the air still reads, it keeps.)
            self.scene = display_texture(
                host,
                display,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                "frame",
            );
            self.generated = display_texture(
                host,
                display,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                    | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                "generated frame",
            );
        }
        Some((self.scene.clone()?, self.generated.clone()?))
    }
}

/// The mean time between presents brought up to date with `gap` (since the
/// one before, in nanoseconds); 0 after a pause.
fn smooth(mean: f64, gap: Option<f64>) -> f64 {
    match gap {
        Some(gap) if gap > 0.0 && gap < NO_FRAME_NS => {
            if mean == 0.0 {
                gap
            } else {
                mean + (gap - mean) / SMOOTH
            }
        }
        _ => 0.0,
    }
}

fn display_texture(
    host: &Host,
    display: [u32; 2],
    flags: D3D12_RESOURCE_FLAGS,
    what: &str,
) -> Option<ID3D12Resource> {
    let mut texture: Option<ID3D12Resource> = None;
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: u64::from(display[0]),
        Height: display[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: flags,
    };
    // SAFETY: plain resource creation on our device.
    let made = unsafe {
        host.device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE,
            None,
            &mut texture,
        )
    };
    if let Err(e) = made {
        tracing::warn!(error = %e, what, "FidelityFX frame generation: no texture");
        return None;
    }
    texture
}

/// A host copy the generator reads, moved in `list` to the state of a
/// shader's read outside the pixel stage.
fn read(list: &HostList, copy: &Arc<HostTexture>, description: [u32; 8]) -> Resource {
    list.settle(copy, HOST_NON_PIXEL_SHADER_RESOURCE);
    Resource {
        resource: copy.texture.as_raw(),
        description,
        state: FFX_COMPUTE_READ,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_the_dll_frame_generation_stays_off() {
        let dir = std::env::temp_dir().join("victory-no-framegen");
        let _ = std::fs::create_dir_all(&dir);
        assert!(load(&dir).unwrap_err().contains(DLL));
    }

    #[test]
    fn selects_the_builtin_three_provider() {
        unsafe extern "C" fn query(ctx: *mut *mut c_void, desc: *mut Header) -> u32 {
            // SAFETY: find_provider passes its live Versions description.
            let versions = unsafe { &mut *desc.cast::<Versions>() };
            if !ctx.is_null()
                || versions.header.kind != GET_VERSIONS
                || !versions.device.is_null()
                || versions.effect != CREATE
            {
                return 1;
            }
            // SAFETY: the count is live; on the second call both arrays hold two.
            unsafe {
                if versions.ids.is_null() {
                    *versions.count = 2;
                } else {
                    *versions.ids = 40;
                    *versions.ids.add(1) = 31;
                    *versions.names = c"4.0.2".as_ptr();
                    *versions.names.add(1) = c"3.1.6".as_ptr();
                }
            }
            OK
        }
        assert_eq!(find_provider(query, CREATE, null_mut(), b"3."), Some(31));
        assert_eq!(find_provider(query, CREATE, null_mut(), b"4.0.2"), Some(40));
        assert_eq!(find_provider(query, CREATE, null_mut(), b"2."), None);
    }

    #[test]
    fn the_mean_follows_the_frames_and_forgets_a_pause() {
        let ms = 1e6;
        assert_eq!(smooth(0.0, None), 0.0);
        assert_eq!(smooth(0.0, Some(30.0 * ms)), 30.0 * ms);
        let mean = smooth(30.0 * ms, Some(38.0 * ms));
        assert!((mean - 31.0 * ms).abs() < 1.0, "{mean}");
        assert_eq!(smooth(mean, Some(400.0 * ms)), 0.0);
    }
}
