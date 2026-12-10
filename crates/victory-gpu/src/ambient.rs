//! A stand-in for the indirect light the title traces rays for.
//!
//! With the ray-tracing structure builder off (`crate::pipeline::builder_runs`)
//! the title's rays find nothing. Its program that resolves the diffuse light
//! of its screen probes (`CS_ScreenProbes_TemporalResolve_*`) then leaves the
//! sky's light outdoors, nothing indoors (walls are black where no lamp or
//! sun reaches) and, in blocks of the picture's tiles, what the probes'
//! memory held. Right after that program the light is raised to an estimate
//! and bounded by a multiple of it.
//!
//! That a stand-in can be put there, and in which of the program's images,
//! is beloooo's find (VIctory-Belobug-AMD, 06031237, 4f45ab88, cd9f78ce,
//! GPL-3.0-or-later), which puts a constant there, shaded in creases from the
//! scene's depth. The estimate here is worked out from the frame instead, so
//! it follows the hour, the room and its lamps by itself: the light the
//! visible surfaces send out (the title keeps it for its own screen traces:
//! `CS_CacheScreenSpaceRadiance`, the frame before) is averaged in 64x36
//! cells, and every point gets the mean of the cells weighted by the share of
//! its surroundings they cover, as a directional value (first-order harmonics
//! at 160x90 points, taken between them by depth).
//!
//! What it assumes: what is not on screen sends out what is (with a slow
//! mean of the last seconds, so that turning into a dark corner is not black
//! at once). No occlusion but the creases'.
//!
//! `VICTORY_AMBIENT`:
//! - unset or `0`/`off`: the title's own output.
//! - a number: that share of the estimate (1: all of it).
//! - `constant:<level>`: the constant, as beloooo's fork has it.
//!
//! `VICTORY_AMBIENT_SHADE=<strength>,<radius in metres>` sets the creases.
//!
//! The air of a room is lit by the same probes: without rays they hold the
//! sky's light indoors too, a brown veil at sunset. `VICTORY_AMBIENT_AIR`
//! bounds what the air scatters by a multiple of the light around.
//!
//! Transparent surfaces and particles take their light from a volume the
//! title's rays fill (`CS_SpatialFilterAlpha`, 32x16x64): without them it
//! holds the sky's light everywhere, and the dust and smoke of a room show
//! as white specks and a pale veil. `VICTORY_AMBIENT_ALPHA` bounds that
//! volume as the air's, right after the program that writes it.
//!
//! Reflections are traced too, at half the picture's size: rays the
//! title's screen-space march resolves (`CS_ResolveScreenSpace`) take the
//! light seen on screen; the others go to the structures, find nothing, and
//! `CS_RayMiss` gives each the sky's light from the sky's cube maps (in a
//! cutscene frame, capture haze2: 10 to 30 against 0.01 to 0.1 for the room
//! the eyes and floors are in, and blue). `VICTORY_AMBIENT_SPECULAR` puts in,
//! right after that program, the same estimate taken along the reflected
//! direction ([`Role::Miss`]); the screen-space resolve that comes next
//! still writes what it found over it.
//!
//! Skin (the title's `MATERIAL_SHEEN_ANISOTROPY_SSS` lighting shaders)
//! reads the screen probes' radiance atlas itself, and only the traced
//! passes fill it: without rays its diffuse and scattered light is missing,
//! and skin keeps its specular alone (plastic faces against a lit body).
//! `VICTORY_SKIN_FILL` (default on) puts in it, before a frame's first skin
//! draw, the same value everywhere: the share of the slow mean of the light
//! around, or the constant ([`fill`]). `VICTORY_SKIN_LAYERS=first|all`
//! (unset or `off`: left as they are) does the probes' layers too: the first
//! alone and 0 in the others, or all (filled, a face turns grey against an
//! orange body indoors). From BrayanOfficiel/VIctory-linux 7591da38, after
//! Dathinel 1a57fd88 and Linox-IDK's LNX-victory 0f9a071.

use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

use crate::host::{HostList, host};

/// Programs of the title the stand-in follows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Role {
    /// Resolves the diffuse light.
    Resolve,
    /// The checkerboard variant of the resolve
    /// (`CS_ScreenProbes_TemporalResolve_CB_*`). Treated as [`Role::Resolve`]:
    /// it did not run in issue #134's runs (boat save, car park); a line says
    /// so if it does (lobomfz/VIctory-xmem #864 puts its diffuse light at
    /// (1, 184), and a stand-in written at (1, 176) would then land in
    /// another image).
    ResolveCheckerboard,
    /// Keeps the light visible surfaces send out.
    Radiance,
    /// Adds the lamps' light to what the air scatters (the last program
    /// that writes that volume before it is summed up along the view).
    Air,
    /// Filters the light transparent surfaces and particles get, a volume
    /// before the eye (`CS_SpatialFilterAlpha`, the last program that writes
    /// it; [`alpha`]).
    Alpha,
    /// Gives the reflection rays that found nothing the sky's light
    /// (`CS_RayMiss`, not `CS_RayMiss_Volumetrics` nor the screen probes').
    Miss,
}

/// The program's part in this, by its name in the container.
pub(crate) fn role(container: &[u8]) -> Option<Role> {
    let has = |name: &[u8]| container.windows(name.len()).any(|w| w == name);
    if has(b"CS_ScreenProbes_TemporalResolve_CB") {
        Some(Role::ResolveCheckerboard)
    } else if has(b"CS_ScreenProbes_TemporalResolve") {
        Some(Role::Resolve)
    } else if has(b"CS_CacheScreenSpaceRadiance") {
        Some(Role::Radiance)
    } else if has(b"CS_AccumulateLocalLightInscatteringVolume") {
        Some(Role::Air)
    } else if has(b"CS_SpatialFilterAlpha") {
        Some(Role::Alpha)
    } else if is_miss(container) {
        Some(Role::Miss)
    } else {
        None
    }
}

/// `CS_RayMiss_` and the eight hex digits of a variant's hash.
fn is_miss(container: &[u8]) -> bool {
    const NAME: &[u8] = b"CS_RayMiss_";
    container.windows(NAME.len() + 9).any(|w| {
        w.starts_with(NAME) && w[NAME.len()..NAME.len() + 8].iter().all(u8::is_ascii_hexdigit) && w[NAME.len() + 8] == b'_'
    })
}

/// Where the resolve writes the diffuse light (R9G9B9E5 as 32-bit integers)
/// and reads the scene's depth, and where the other writes the light of
/// visible surfaces: root parameter and place in its table, in dwords.
pub(crate) const LIGHT: (u8, u32) = (1, 176);
/// Where the checkerboard variant of the resolve writes it, by
/// lobomfz/VIctory-xmem #864 (after ReTerryDavis/ReVIctory b1d65e8).
pub(crate) const LIGHT_CB: (u8, u32) = (1, 184);
/// The scene's depth: (0, 688), a view of format 21
/// (`R32_FLOAT_X8X24_TYPELESS`, the depth plane). (0, 464) of the same
/// table, read as the depth until 2026-12-07, is the stencil plane of the
/// same texture (format 22, `X32_TYPELESS_G8X24_UINT`): the stand-in placed
/// every point by stencil bits (ReVIctory f7126d9, SlaktarnVI 5177642).
/// `VICTORY_AMBIENT_DEPTH_PLANE=0` reads (0, 464) again.
pub(crate) const DEPTH: (u8, u32) = (0, 688);
pub(crate) const STENCIL: (u8, u32) = (0, 464);
/// The view formats the resolve's depth may have: the depth plane of a
/// depth-stencil texture, or a plain 32-bit float.
pub(crate) const DEPTH_FORMATS: [u32; 2] = [21, 41];
pub(crate) const RADIANCE: (u8, u32) = (1, 16);
/// Where the light the air scatters is.
pub(crate) const AIR: (u8, u32) = (1, 32);
/// Where `CS_SpatialFilterAlpha` writes the light of transparent surfaces and
/// particles (a volume of R11G11B10).
pub(crate) const ALPHA: (u8, u32) = (1, 24);
/// Where the miss program writes the reflected light (R11G11B10, half the
/// picture's size) and where it reads the depth it is given (a 32-bit depth
/// of the picture's size).
pub(crate) const MISS_LIGHT: (u8, u32) = (1, 104);
pub(crate) const MISS_DEPTH: (u8, u32) = (0, 1000);
/// The miss program's first root constant: which surfaces its rays are of.
pub(crate) const MISS_OPAQUE: u32 = 0;
pub(crate) const MISS_ALPHA: u32 = 1;
/// Where a skin lighting shader reads the probes' radiance atlas (R32_UINT,
/// 7680x90 on the Series S profile) and their layers (R32_UINT, 160x90x13
/// there): root parameter and place in its table, in dwords.
pub(crate) const SKIN_ATLAS: (u8, u32) = (0, 968);
pub(crate) const SKIN_LAYERS: (u8, u32) = (1, 80);

/// Whether a shader is named for skin (by its name in the container).
pub(crate) fn skin_named(container: &[u8]) -> bool {
    const NAME: &[u8] = b"MATERIAL_SHEEN_ANISOTROPY_SSS";
    container.windows(NAME.len()).any(|w| w == NAME)
}

/// `VICTORY_SKIN_FILL` (off by default; `1`: on): skin's probe atlas gets the
/// stand-in's light ([`fill`]). Off since it was merged (2026-12-04): no
/// picture changed here and it only adds work (issue #56).
pub(crate) fn skin_fill() -> bool {
    const NAME: &str = "VICTORY_SKIN_FILL";
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick(NAME) {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on(NAME))
}

fn parse_skin_layers(set: &str) -> Option<bool> {
    match set.trim() {
        "first" => Some(true),
        "all" => Some(false),
        _ => None,
    }
}

/// `VICTORY_SKIN_LAYERS=first|all`: whether the layers are filled too, the
/// first alone (`Some(true)`) or all; unset or `off`: left as they are.
pub(crate) fn skin_layers() -> Option<bool> {
    static SET: OnceLock<Option<bool>> = OnceLock::new();
    *SET.get_or_init(|| parse_skin_layers(&std::env::var("VICTORY_SKIN_LAYERS").unwrap_or_default()))
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Set {
    Off,
    Estimate(f32),
    Constant(f32),
}

fn parse(set: &str) -> Set {
    let set = set.trim();
    let number = |t: &str| t.trim().parse::<f32>().ok().filter(|v| v.is_finite() && *v > 0.0);
    match set.strip_prefix("constant:") {
        Some(level) => number(level).map_or(Set::Off, Set::Constant),
        None => number(set).map_or(Set::Off, Set::Estimate),
    }
}

fn set() -> Set {
    static SET: OnceLock<Set> = OnceLock::new();
    *SET.get_or_init(|| match parse(&std::env::var("VICTORY_AMBIENT").unwrap_or_default()) {
        // With the band asked for and no share, the band's level.
        Set::Off => rt_band().map_or(Set::Off, |b| Set::Estimate(b.level)),
        set => set,
    })
}

/// With ray tracing (`VICTORY_AMBIENT_RT=<least>,<most>[,<level>]`; unset:
/// off, the title's own light whenever the builder runs): the diffuse light
/// the title's resolve leaves is kept between `least` and `most` times the
/// estimate (level: the share of the estimate when `VICTORY_AMBIENT` is not
/// set, 0.8). The title's traced light flickers and goes black indoors while
/// the structures its rays walk are partly wrong (reports/RT-FLICKER.md): its
/// detail stays inside the band, its swings and black rooms do not.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Band {
    least: f32,
    most: f32,
    level: f32,
}

pub(crate) fn rt_band() -> Option<Band> {
    static SET: OnceLock<Option<Band>> = OnceLock::new();
    *SET.get_or_init(|| {
        let band = parse_band(&std::env::var("VICTORY_AMBIENT_RT").ok()?)?;
        tracing::info!(least = band.least, most = band.most, level = band.level, "the stand-in keeps the traced indirect light in a band (VICTORY_AMBIENT_RT)");
        Some(band)
    })
}

fn parse_band(set: &str) -> Option<Band> {
    let mut parts = set.split(',').map(|p| p.trim().parse::<f32>().ok().filter(|v| v.is_finite() && *v >= 0.0));
    let least = parts.next().flatten()?;
    let most = parts.next().flatten().unwrap_or(4.0).max(least).max(1e-3);
    let level = parts.next().flatten().filter(|v| *v > 0.0).unwrap_or(0.8);
    Some(Band { least, most, level })
}

/// Whether a stand-in is on (for the diffuse light or for reflections):
/// set, and the title's rays find nothing (or the band is asked for with
/// them).
pub(crate) fn on() -> bool {
    (set() != Set::Off || specular().is_some()) && (rt_band().is_some() || !crate::pipeline::builder_runs())
}

/// `VICTORY_AMBIENT_ONCE=1` (after trustno1-coder/VIctory-NVIDIA 8cf0a75): the
/// estimate is one bounce of the light the title's own lighting put there,
/// not of the stand-in's too. The light the visible surfaces send out (the
/// estimate's source) is that of the frame before, which the stand-in had
/// raised: its own light comes back to it. With a share `level` of what
/// surfaces send out and surfaces sending out a share `a` of what they get,
/// the light settles at `level e / (1 - level a)` instead of one bounce: at
/// 0.8 and walls of 0.6, 1.9 times; more near pale surfaces and lamps (the
/// rooms blown out to white). With it the raise notes, at the 25 places of
/// each cell the next keep reads, the share of the light there that is the
/// title's own, and the keep counts each place by that share.
fn once() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_AMBIENT_ONCE").is_some_and(|v| v == "1"))
}

/// `VICTORY_AMBIENT_SPECULAR=<share>[,<sky>]` (after trustno1-coder/VIctory-NVIDIA
/// 2db59d4): reflections whose rays found nothing take `share` of the
/// estimate along the reflected direction instead of the sky's light; `sky`
/// (0 to 1, 0 if not given) of them stays the title's sky, made no brighter
/// than the estimate. Unset or 0: the title's sky.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Specular {
    share: f32,
    sky: f32,
}

fn parse_specular(set: &str) -> Option<Specular> {
    let mut parts = set.split(',').map(|t| t.trim().parse::<f32>().ok().filter(|v| v.is_finite()));
    let share = parts.next().flatten().filter(|v| *v > 0.0)?;
    let sky = parts.next().flatten().map_or(0.0, |v| v.clamp(0.0, 1.0));
    Some(Specular { share, sky })
}

fn specular() -> Option<Specular> {
    // `VICTORY_AB=<s>,VICTORY_AMBIENT_SPECULAR_OFF` (diagnostics builds): the stand-in is off in
    // the phases that have it on, as with `VICTORY_AMBIENT_SPECULAR=0` (issue #140).
    #[cfg(feature = "diagnostics")]
    if crate::ab::pick("VICTORY_AMBIENT_SPECULAR_OFF") == Some(true) {
        return None;
    }
    static SET: OnceLock<Option<Specular>> = OnceLock::new();
    *SET.get_or_init(|| parse_specular(&std::env::var("VICTORY_AMBIENT_SPECULAR").unwrap_or_default()))
}

/// The title's leftover light is kept between these multiples of the
/// estimate: with rays, the band's; without, at least the estimate and at
/// most four times it.
fn bounds() -> (f32, f32) {
    match rt_band() {
        Some(b) if crate::pipeline::builder_runs() => (b.least, b.most),
        _ => (1.0, 4.0),
    }
}

/// The most the air scatters, as a multiple of the light around
/// (`VICTORY_AMBIENT_AIR=<multiple>`; unset or 0: what the title has).
/// Under `VICTORY_AB` naming `VICTORY_AMBIENT_AIR`, off in the phases that
/// have it off (1.5, VIctory-NVIDIA's launcher's, when no multiple is set).
fn air() -> f32 {
    static SET: OnceLock<f32> = OnceLock::new();
    let set = *SET.get_or_init(|| {
        let set = std::env::var("VICTORY_AMBIENT_AIR").unwrap_or_default();
        set.trim().parse().ok().filter(|v: &f32| v.is_finite() && *v > 0.0).unwrap_or(0.0)
    });
    #[cfg(feature = "diagnostics")]
    match crate::ab::pick("VICTORY_AMBIENT_AIR") {
        Some(true) if set == 0.0 => return 1.5,
        Some(true) => return set,
        Some(false) => return 0.0,
        None => {}
    }
    set
}

/// The most light transparent surfaces and particles get from their volume,
/// as a multiple of the light around (`VICTORY_AMBIENT_ALPHA=<multiple>`;
/// unset or 0: what the title has; [`Role::Alpha`]). Under `VICTORY_AB`
/// naming `VICTORY_AMBIENT_ALPHA`, off in the phases that have it off (1
/// when no multiple is set).
///
/// The title keeps that light in a volume before the eye (32x16 cells, 64
/// deep) from rays of its own. Without the structures its rays find the sky
/// from everywhere, and the dust and smoke in a room's air are lit as under
/// the open sky: white specks and a pale veil (the bar interiors, RX 6800 XT,
/// lobomfz/VIctory-xmem PR 186 by Spel0, e5a00326a; after KyleS98/VIctory-Neo
/// a6e85c6). Under the sky the light around is of the sky's order and the
/// bound changes nothing seen.
pub(crate) fn alpha() -> f32 {
    static SET: OnceLock<f32> = OnceLock::new();
    let set = *SET.get_or_init(|| alpha_from(&std::env::var("VICTORY_AMBIENT_ALPHA").unwrap_or_default()));
    #[cfg(feature = "diagnostics")]
    match crate::ab::pick("VICTORY_AMBIENT_ALPHA") {
        Some(true) if set == 0.0 => return 1.0,
        Some(true) => return set,
        Some(false) => return 0.0,
        None => {}
    }
    set
}

/// [`alpha`] from its setting: a finite multiple over 0, else 0 (off).
fn alpha_from(set: &str) -> f32 {
    set.trim().parse().ok().filter(|v: &f32| v.is_finite() && *v > 0.0).unwrap_or(0.0)
}

/// How the slow mean of the light around follows the frames
/// (`VICTORY_AMBIENT_SETTLE=<time constant in ms>[,<jump factor>[,<fresh
/// seconds>]]`; unset: 250,3; 0: 0.04 of the way a frame, as before, which is 25
/// frames: 0.8 s at the console's 30 frames a second, 2-4 s at 7-13). Set,
/// it is the same share of the way a second whatever the frame rate, and a
/// change by more than the jump factor (default 3; 0: none) is taken at
/// once. Fresh seconds (default 0: none): for that long after such a jump
/// the light the title's own resolve left is bounded by the estimate, not
/// four times it, rising back to four times by the end.
#[derive(Clone, Copy)]
struct Settle {
    ms: f32,
    jump: f32,
    fresh: f32,
}

fn settle() -> Option<Settle> {
    static SET: OnceLock<Option<Settle>> = OnceLock::new();
    *SET.get_or_init(|| {
        // Default on (250 ms, jump factor 3: reports/LIGHT-POPIN.md); `0`
        // gives the old 0.04 of the way a frame.
        let set = std::env::var("VICTORY_AMBIENT_SETTLE").unwrap_or_else(|_| "250,3".to_owned());
        let mut parts = set.split(',').map(|p| p.trim().parse::<f32>().ok());
        let ms = parts.next().flatten().filter(|v| v.is_finite() && *v > 0.0)?;
        let jump = parts.next().flatten().filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(3.0);
        let fresh = parts.next().flatten().filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(0.0);
        tracing::info!(
            ms,
            jump,
            fresh,
            "the stand-in's mean of the light around settles by the clock (VICTORY_AMBIENT_SETTLE)"
        );
        Some(Settle { ms, jump, fresh })
    })
}

/// The share of the way the slow mean goes at this frame's keeping
/// ([`Role::Radiance`]; the other passes do not read it).
fn follow(role: Role) -> f32 {
    match settle() {
        Some(settle) if role == Role::Radiance => 1.0 - (-frame_ms(role) / settle.ms).exp(),
        _ => 0.04,
    }
}

/// Milliseconds since the last keeping ([`Role::Radiance`], once a frame);
/// the first, and after a pause of over a second, as a frame of 30. Other
/// roles: the last answer.
fn frame_ms(role: Role) -> f32 {
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
    static LAST: AtomicU64 = AtomicU64::new(0);
    static DT: AtomicU32 = AtomicU32::new(0x4204_0000); // 33.0
    if role != Role::Radiance {
        return f32::from_bits(DT.load(Relaxed));
    }
    // (Asked twice in a keeping: the words and the share.)
    static ASKED: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    if ASKED.swap(now, Relaxed) == now {
        return f32::from_bits(DT.load(Relaxed));
    }
    let last = LAST.swap(now, Relaxed);
    let dt = match now.saturating_sub(last) {
        0 => 1.0,
        dt if last == 0 || dt > 1000 => 33.0,
        dt => dt as f32,
    };
    DT.store(dt.to_bits(), Relaxed);
    dt
}

/// Strength and radius of the creases' shade.
fn shade() -> [f32; 2] {
    static SET: OnceLock<[f32; 2]> = OnceLock::new();
    *SET.get_or_init(|| {
        let mut shade = [1.0, 0.6];
        let set = std::env::var("VICTORY_AMBIENT_SHADE").unwrap_or_default();
        for (to, v) in shade.iter_mut().zip(set.split(',')) {
            if let Ok(v) = v.trim().parse() {
                *to = v;
            }
        }
        shade
    })
}

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=16, b0), DescriptorTable(SRV(t0)), DescriptorTable(UAV(u0)), UAV(u1), UAV(u2), UAV(u3)"
#define CX 64
#define CY 36
#define CELLS (CX * CY)
#define PX 160
#define PY 90
cbuffer Set : register(b0) {
    float level; float constant; float strength; float radius;
    float near; float tan_y; uint width; uint height;
    float follow; float most; float air; uint probe;
    float jump; float fresh; float dt; float least;
};
Texture2D<float> depth : register(t0);
// Cells: the light they send out (then, at CELLS, the slow mean), from
// CELLS + 1 on where they are, from SHARES on the share of the title's own
// light at each of the 25 places of a cell the keep reads (x; y: written).
#define SHARES (2 * CELLS + 1)
// `probe`'s bit 1: `once` (VICTORY_AMBIENT_ONCE).
#define ONCE ((probe & 2u) != 0u)
RWStructuredBuffer<float4> cells : register(u1);
// Three a point: red, green and blue, each a mean and a direction.
RWStructuredBuffer<float4> points : register(u2);
// For the light probe (`crate::lightprobe`): sampled pixels, and the sums of
// what the title's resolve left, what was found and what was written.
RWByteAddressBuffer stats : register(u3);
static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

// The point seen at a texel, in metres from the eye (x right, y up, z away).
float3 seen(int2 p, float2 size) {
    float d = depth.Load(int3(clamp(p, int2(0, 0), int2(size) - 1), 0));
    float z = min(near / max(d, 1e-7), 1000.0);
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);
}

#ifdef KEEP
RWTexture2D<float3> radiance : register(u0);
[RootSignature(RS)]
[numthreads(8, 4, 1)]
void keep(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    radiance.GetDimensions(w, h);
    float3 sum = 0;
    for (uint y = 0; y < 5; y++) for (uint x = 0; x < 5; x++) {
        uint2 p = uint2((float2(at.xy) + (float2(x, y) + 0.5) / 5.0) * float2(w, h) / float2(CX, CY));
        float3 c = max(radiance[p], 0.0);
        c = any(isnan(c)) || any(isinf(c)) ? 0.0 : c;
        // Lamps and glints count, but not for everything.
        c /= max(1.0, dot(c, LUMA) / 20.0);
        // Not the stand-in's own light, reflected (`once`).
        float4 share = cells[SHARES + (at.y * CX + at.x) * 25 + y * 5 + x];
        sum += ONCE && share.y > 0.0 ? c * saturate(share.x) : c;
    }
    cells[at.y * CX + at.x] = float4(sum / 25.0, 1.0);
}
// The cells summed by 64 threads, then halved in group-shared memory (one
// thread summing all 2,304 took 0.23 ms of the card a frame in town, run 831;
// Androtim/MiniVI 001702fc).
groupshared float3 mean_sum[64];
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void mean(uint3 gtid : SV_GroupThreadID) {
    uint tid = gtid.x;
    float3 part = 0;
    for (uint i = tid; i < CELLS; i += 64) part += cells[i].rgb;
    mean_sum[tid] = part;
    GroupMemoryBarrierWithGroupSync();
    for (uint stride = 32; stride > 0; stride >>= 1) {
        if (tid < stride) mean_sum[tid] += mean_sum[tid + stride];
        GroupMemoryBarrierWithGroupSync();
    }
    if (tid != 0) return;
    float4 was = cells[CELLS];
    float3 now = mean_sum[0] / CELLS;
    // (`jump` > 0: a change of more than that factor either way is
    // followed at once, as a new room is.)
    float a = max(dot(now, LUMA), 1e-5), b = max(dot(was.rgb, LUMA), 1e-5);
    bool jumped = jump > 0.0 && max(a / b, b / a) > jump;
    // Its fourth part: seconds since the light around last jumped (from
    // 0.001; 0: nothing kept yet).
    float age = was.a > 0.0 && !jumped ? was.a + dt : 0.001;
    cells[CELLS] = float4(was.a > 0.0 ? lerp(was.rgb, now, jumped ? 1.0 : follow) : now, age);
}
#endif

#ifdef PLACE
[RootSignature(RS)]
[numthreads(8, 4, 1)]
void place(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    float3 p = seen(int2((float2(at.xy) + 0.5) * size / float2(CX, CY)), size);
    cells[CELLS + 1 + at.y * CX + at.x] = float4(p, p.z * p.z);
}
#endif

#ifdef GATHER
// Groups of 8x8 points (20x12 of them; the last row's extra threads only
// load) read the cells 64 at a time into group-shared memory (0.44 ms of the
// card a frame in town in groups of 16 reading them all, run 831;
// Androtim/MiniVI 001702fc). CELLS is a multiple of 64.
groupshared float4 tile_at[64];
groupshared float3 tile_lit[64];
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void gather(uint3 at : SV_DispatchThreadID, uint3 gtid : SV_GroupThreadID) {
    uint tid = gtid.y * 8 + gtid.x;
    uint2 q = min(at.xy, uint2(PX - 1, PY - 1));
    float2 size = float2(width, height);
    float3 p = seen(int2((float2(q) + 0.5) * size / float2(PX, PY)), size);
    float r2 = 0.25 + 0.0025 * p.z * p.z;
    float r2q = 0.25 * r2;
    float whole = 0;
    float3 toward = 0, light = 0, red = 0, green = 0, blue = 0;
    for (uint base = 0; base < CELLS; base += 64) {
        tile_at[tid] = cells[CELLS + 1 + base + tid];
        tile_lit[tid] = cells[base + tid].rgb;
        GroupMemoryBarrierWithGroupSync();
        [unroll(8)] for (uint j = 0; j < 64; j++) {
            float4 c = tile_at[j];
            float3 L = tile_lit[j];
            float3 d = c.xyz - p;
            float dd = dot(d, d);
            float w = c.w / (dd + r2);
            float3 dir = d * rsqrt(dd + r2q);
            whole += w;
            toward += w * dir;
            light += w * L;
            red += w * L.r * dir;
            green += w * L.g * dir;
            blue += w * L.b * dir;
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (at.x >= PX || at.y >= PY) return;
    whole = max(whole, 1e-6);
    light /= whole;
    toward /= whole;
    uint at0 = (at.y * PX + at.x) * 3;
    points[at0] = float4(red / whole - light.r * toward, light.r);
    points[at0 + 1] = float4(green / whole - light.g * toward, light.g);
    points[at0 + 2] = float4(blue / whole - light.b * toward, light.b);
}
#endif

#ifdef AIR
RWTexture3D<float3> scattered : register(u0);
// No more than a multiple of the light around: of the room as the last
// seconds showed it, and of the surface seen in this direction (towards a
// window the air outside may be as bright as the sky is).
[RootSignature(RS)]
[numthreads(8, 8, 2)]
void clear_air(uint3 at : SV_DispatchThreadID) {
    uint w, h, d;
    scattered.GetDimensions(w, h, d);
    if (at.x >= w || at.y >= h || at.z >= d) return;
    uint2 q = min(uint2((float2(at.xy) + 0.5) / float2(w, h) * float2(PX, PY)), uint2(PX - 1, PY - 1));
    uint at0 = (q.y * PX + q.x) * 3;
    float3 seen_there = float3(points[at0].w, points[at0 + 1].w, points[at0 + 2].w);
    float far = float(at.z) / float(d);
    float cap = air * lerp(dot(cells[CELLS].rgb, LUMA), dot(seen_there, LUMA), far);
    float3 c = scattered[at];
    // A NaN or an infinity in the air is summed along every view ray
    // through it: white or black patches floating there (DoubleGhosty/cool_fox
    // fae8484 by Dathinel, after trustno1-coder/VIctory-NVIDIA 77e13a97).
    if (any(isnan(c)) || any(isinf(c))) { scattered[at] = float3(0.0, 0.0, 0.0); return; }
    float has = dot(c, LUMA);
    if (has > cap) scattered[at] = c * (cap / has);
}
#endif

#ifdef REFLECT
RWTexture2D<float3> reflected : register(u0);
// Each texel of the reflections' image (half the picture's size): the light
// the points around send along the reflected direction, as `raise` takes it
// along the normal; `level` is the share, `constant` the share of the
// title's sky kept, made no brighter than that.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void reflect_light(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    reflected.GetDimensions(w, h);
    if (at.x >= w || at.y >= h) return;
    float2 size = float2(width, height);
    int2 p = int2((float2(at.xy) + 0.5) * size / float2(w, h));
    float3 c = seen(p, size);
    // Nothing is reflected by the sky.
    if (c.z >= 999.0) return;
    float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
    float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    float3 v = normalize(c);
    float3 ray = v - 2.0 * dot(v, n) * n;
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float4 sr = 0, sg = 0, sb = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float z = seen(int2((float2(q) + 0.5) * size / float2(PX, PY)), size).z;
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        float wgt = (b.x * b.y + 1e-3) / (0.02 + abs(z - c.z) / c.z);
        uint at0 = (q.y * PX + q.x) * 3;
        sr += wgt * points[at0];
        sg += wgt * points[at0 + 1];
        sb += wgt * points[at0 + 2];
        sum += wgt;
    }
    float3 all = float3(sr.w, sg.w, sb.w) / sum;
    // Radiance from the first moments: three times the direction's share
    // for an even spread of directions, a little less for a smooth image.
    float3 found = all + 2.0 * float3(dot(sr.xyz, ray), dot(sg.xyz, ray), dot(sb.xyz, ray)) / sum;
    found = clamp(found, 0.1 * all, 3.0 * all);
    found = lerp(found, cells[CELLS].rgb, 0.2) * level;
    found = any(isnan(found)) || any(isinf(found)) ? 0.0 : max(found, 0.0);
    float3 was = reflected[at.xy];
    was = any(isnan(was)) || any(isinf(was)) ? 0.0 : max(was, 0.0);
    float has = dot(was, LUMA);
    was *= min(1.0, dot(found, LUMA) / max(has, 1e-6));
    reflected[at.xy] = lerp(found, was, constant);
}
#endif

#ifdef BOUND
RWTexture2D<float3> reflected : register(u0);
// The same image where the scene's depth was not among the program's tables
// (no point, no normal, so no reflected direction): each texel takes the
// light the points around the surface seen there hold, whatever its
// direction, and the room's slow mean before any point was gathered
// (`strength`: 1 once they were). `level` and `constant` as above.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void bound_light(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    reflected.GetDimensions(w, h);
    if (at.x >= w || at.y >= h) return;
    float3 found = cells[CELLS].rgb;
    if (strength > 0.0) {
        uint2 q = min(uint2((float2(at.xy) + 0.5) / float2(w, h) * float2(PX, PY)), uint2(PX - 1, PY - 1));
        uint at0 = (q.y * PX + q.x) * 3;
        float3 seen_there = float3(points[at0].w, points[at0 + 1].w, points[at0 + 2].w);
        found = lerp(seen_there, found, 0.2);
    }
    found *= level;
    found = any(isnan(found)) || any(isinf(found)) ? 0.0 : max(found, 0.0);
    float3 was = reflected[at.xy];
    was = any(isnan(was)) || any(isinf(was)) ? 0.0 : max(was, 0.0);
    float has = dot(was, LUMA);
    was *= min(1.0, dot(found, LUMA) / max(has, 1e-6));
    reflected[at.xy] = lerp(found, was, constant);
}
#endif

#if defined(RAISE) || defined(FILL)
// R9G9B9E5 in a 32-bit integer: red in the low 9 bits, then green, blue,
// and the shared exponent (bias 15) in the top 5.
float3 unpack(uint v) {
    return float3(v & 511, (v >> 9) & 511, (v >> 18) & 511) * exp2(float(v >> 27) - 24.0);
}
uint pack(float3 c) {
    c = clamp(c, 0.0, 65408.0);
    float top = max(c.r, max(c.g, c.b));
    int e = clamp(int(floor(log2(max(top, 1e-9)))) + 16, 0, 31);
    float scale = exp2(float(24 - e));
    if (top * scale >= 511.5) { e = min(e + 1, 31); scale = exp2(float(24 - e)); }
    uint3 m = min(uint3(c * scale + 0.5), 511u);
    return m.r | (m.g << 9) | (m.b << 18) | (uint(e) << 27);
}
#endif

#ifdef FILL
#ifdef VOLUME
RWTexture3D<uint> filled : register(u0);
#else
RWTexture2DArray<uint> filled : register(u0);
#endif
// Skin's probe images (`crate::ambient::fill`): one value everywhere, or
// (`strength` > 0) in the first layer alone and 0 in the others: the
// constant, or `level` of the slow mean of the light around.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void fill(uint3 at : SV_DispatchThreadID) {
    uint w, h, n;
    filled.GetDimensions(w, h, n);
    if (at.x >= w || at.y >= h || at.z >= n) return;
    float3 c = constant > 0.0 ? float3(1.0, 0.98, 0.94) * constant : cells[CELLS].rgb * level;
    c = any(isnan(c)) || any(isinf(c)) ? 0.0 : max(c, 0.0);
    filled[at] = (strength > 0.0 && at.z > 0) ? 0u : pack(c);
}
#endif

#ifdef RAISE
RWTexture2D<uint> light : register(u0);
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void raise(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    if (at.x >= width || at.y >= height) return;
    int2 p = int2(at.xy);
    float3 c = seen(p, size);
    float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
    float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    // How open it is (as in beloooo's cd9f78ce).
    float open = 1.0;
    float px = min(radius * size.y / (2.0 * tan_y * c.z), 128.0);
    float noise = frac(52.9829189 * frac(dot(float2(p), float2(0.06711056, 0.00583715))));
    if (strength > 0.0 && px >= 1.5 && c.z < 400.0) {
        float sum = 0.0;
        const int N = 12;
        // The golden angle (2.399963) turned by a rotation each tap rather
        // than a cosine and a sine (Androtim/MiniVI 001702fc).
        const float CA = -0.7373688780783201, SA = 0.6754902942615237;
        float inv_r2 = 1.0 / (radius * radius);
        float bias = 0.004 * c.z + 0.005;
        float a0 = noise * 6.2831853;
        float2 dir = float2(cos(a0), sin(a0));
        for (int i = 0; i < N; i++) {
            float2 o = dir * (sqrt((i + 0.5) / N) * px);
            float3 v = seen(p + int2(round(o)), size) - c;
            float vv = dot(v, v);
            float over = dot(v, n) - bias;
            sum += max(over, 0.0) * rsqrt(vv + 1e-6) * saturate(1.0 - vv * inv_r2);
            dir = float2(dir.x * CA - dir.y * SA, dir.x * SA + dir.y * CA);
        }
        open = saturate(1.0 - strength * 2.0 * sum / N);
    }
    float3 found;
    if (constant > 0.0) {
        found = float3(1.0, 0.98, 0.94) * constant * open;
        light[p] = pack(found);
        return;
    }
    // Between the four points around, those at its own depth first; which
    // four is dithered a little.
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float4 sr = 0, sg = 0, sb = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float z = seen(int2((float2(q) + 0.5) * size / float2(PX, PY)), size).z;
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        float w = (b.x * b.y + 1e-3) / (0.02 + abs(z - c.z) / c.z);
        uint at0 = (q.y * PX + q.x) * 3;
        sr += w * points[at0];
        sg += w * points[at0 + 1];
        sb += w * points[at0 + 2];
        sum += w;
    }
    float3 all = float3(sr.w, sg.w, sb.w) / sum;
    found = all + 1.2 * float3(dot(sr.xyz, n), dot(sg.xyz, n), dot(sb.xyz, n)) / sum;
    found = clamp(found, 0.2 * all, 2.5 * all);
    found = lerp(found, cells[CELLS].rgb, 0.2) * level * open;
    float3 was = unpack(light[p]);
    // Filter magenta garbage probes left by uninitialized/corrupted memory on AMD.
    if (was.g < 0.5 * min(was.r, was.b) && max(was.r, was.b) > 0.02) was = 0.0;
    float left = dot(was, LUMA);
    // What the program left counts as far as it can be true: the sky's light
    // outdoors, not the blocks of other memory.
    // For `fresh` seconds after the light around jumped (a new room) the
    // title's leftover counts for no more than the estimate, then up to
    // `most` times it again: its history holds the place before.
    float bound = fresh > 0.0 ? lerp(1.0, most, saturate(cells[CELLS].a / fresh)) : most;
    float top = max(dot(found, LUMA) * bound, 1e-6);
    float has = dot(was, LUMA);
    was *= min(1.0, top / max(has, 1e-6));
    float3 written = max(was, found * least);
    light[p] = pack(written);
    if (ONCE) {
        // At the places the next keep reads, the share of the light that is
        // the title's own.
        float2 gc = (float2(p) + 0.5) / size * float2(CX, CY);
        uint2 cell = min(uint2(gc), uint2(CX - 1, CY - 1));
        uint2 k = min(uint2((gc - float2(cell)) * 5.0), uint2(4, 4));
        uint2 q = uint2((float2(cell) + (float2(k) + 0.5) / 5.0) * size / float2(CX, CY));
        if (q.x == uint(p.x) && q.y == uint(p.y)) {
            float share = dot(was, LUMA) / max(dot(written, LUMA), 1e-6);
            cells[SHARES + (cell.y * CX + cell.x) * 25 + k.y * 5 + k.x] = float4(share, 1.0, 0.0, 0.0);
        }
    }
    if ((probe & 1u) != 0u && (at.x & 15) == 0 && (at.y & 15) == 0) {
        uint ignored;
        stats.InterlockedAdd(0, 1, ignored);
        stats.InterlockedAdd(4, uint(min(left, 1000.0) * 256.0), ignored);
        stats.InterlockedAdd(8, uint(min(dot(found, LUMA), 1000.0) * 256.0), ignored);
        stats.InterlockedAdd(12, uint(min(dot(written, LUMA), 1000.0) * 256.0), ignored);
    }
}
#endif
"#;

/// Bytes of the cells' buffer and of the points'.
const CELLS: u64 = 64 * 36;
const CELL_BYTES: u64 = (2 * CELLS + 1 + 25 * CELLS) * 16;
const POINT_BYTES: u64 = 160 * 90 * 48;
/// Where the slow mean is among the cells (float4s).
pub(crate) const CELLS_AT: u32 = CELLS as u32;
/// Views of what [`fill`] writes, a ring.
/// shortcut: a view must last until its list has run; with one or two fills
/// a frame the ring is far from coming round.
const FILL_VIEWS: u32 = 64;

/// The skin fill's pipelines (into a 2D array, into a volume) and its own
/// view heap: the title's heaps have no unordered-access view of the images.
struct Fill {
    flat: ID3D12PipelineState,
    volume: ID3D12PipelineState,
    views: ID3D12DescriptorHeap,
    step: u32,
    next: std::sync::atomic::AtomicU32,
}

struct Pass {
    root: ID3D12RootSignature,
    keep: ID3D12PipelineState,
    mean: ID3D12PipelineState,
    place: ID3D12PipelineState,
    gather: ID3D12PipelineState,
    raise: ID3D12PipelineState,
    air: ID3D12PipelineState,
    reflect: ID3D12PipelineState,
    /// `None`: it did not compile (the others stand all the same).
    bound: Option<ID3D12PipelineState>,
    /// `None`: it could not be made (the others stand all the same).
    fill: Option<Fill>,
    cells: ID3D12Resource,
    points: ID3D12Resource,
    stats: ID3D12Resource,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn make(device: &ID3D12Device, buffer: impl Fn(u64) -> Option<ID3D12Resource>) -> windows::core::Result<Pass> {
    let mut root: Option<ID3D12RootSignature> = None;
    let mut pipeline = |part: &str, entry: &str| -> windows::core::Result<ID3D12PipelineState> {
        let code = crate::dxc::compile(&format!("#define {part}\n{SOURCE}"), entry, "cs_5_1")?;
        // SAFETY: the root signature is inside the shader; plain creations.
        unsafe {
            if root.is_none() {
                root = Some(device.CreateRootSignature(0, &code)?);
            }
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            device.CreateComputePipelineState(&desc)
        }
    };
    let keep = pipeline("KEEP", "keep")?;
    let mean = pipeline("KEEP", "mean")?;
    let place = pipeline("PLACE", "place")?;
    let gather = pipeline("GATHER", "gather")?;
    let raise = pipeline("RAISE", "raise")?;
    let air = pipeline("AIR", "clear_air")?;
    let reflect = pipeline("REFLECT", "reflect_light")?;
    let bound = pipeline("BOUND", "bound_light")
        .inspect_err(|e| tracing::warn!(error = %e, "no stand-in for reflections without the scene's depth"))
        .ok();
    let fill = (|| -> windows::core::Result<Fill> {
        let flat = pipeline("FILL", "fill")?;
        let volume = pipeline("FILL\n#define VOLUME", "fill")?;
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        // SAFETY: plain creation and query.
        let (views, step) = unsafe {
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: FILL_VIEWS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            (views, device.GetDescriptorHandleIncrementSize(kind))
        };
        Ok(Fill { flat, volume, views, step, next: std::sync::atomic::AtomicU32::new(0) })
    })()
    .inspect_err(|e| tracing::warn!(error = %e, "no skin fill (VICTORY_SKIN_FILL)"))
    .ok();
    let made = |bytes| buffer(bytes).ok_or_else(windows::core::Error::empty);
    Ok(Pass {
        root: root.ok_or_else(windows::core::Error::empty)?,
        keep,
        mean,
        place,
        gather,
        raise,
        air,
        reflect,
        bound,
        fill,
        cells: made(CELL_BYTES)?,
        points: made(POINT_BYTES)?,
        stats: made(256)?,
    })
}

fn pass() -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let host = host()?;
        make(&host.device, |bytes| host.uav_buffer(bytes))
            .inspect_err(|e| tracing::warn!(error = %e, "no stand-in for the indirect light"))
            .ok()
    })
    .as_ref()
}

/// The probe's sums and the cells (with the slow mean), once the passes are
/// made and the stand-in is on.
pub(crate) fn probe_buffers() -> Option<(ID3D12Resource, ID3D12Resource)> {
    if !on() {
        return None;
    }
    pass().map(|p| (p.stats.clone(), p.cells.clone()))
}

fn uav_barrier(list: &ID3D12GraphicsCommandList) {
    let barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
    // SAFETY: an open list; the barrier names no resource.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

/// A compute pass of ours of one entry, its root signature in its source.
struct SmallPass {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
}

/// A compute pass of one entry whose source holds its root signature.
fn make_small_pass(device: &ID3D12Device, source: &str, entry: &str) -> windows::core::Result<SmallPass> {
    let code = crate::dxc::compile(source, entry, "cs_5_1")?;
    // SAFETY: the shader contains its root signature; the code lives through creation.
    unsafe {
        let root: ID3D12RootSignature = device.CreateRootSignature(0, &code)?;
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        };
        Ok(SmallPass { root, pipeline: device.CreateComputePipelineState(&desc)? })
    }
}

/// Whether a dispatch of the reflections' miss program that is left out
/// (`draw.rs`, `sky_miss_left_out`) has its image cleared ([`clear_miss`]): on
/// unless `VICTORY_RAYMISS_CLEAR=0`, which leaves the image as it was.
pub(crate) fn miss_clear_on() -> bool {
    crate::toggled!("VICTORY_RAYMISS_CLEAR")
}

const CLEAR_MISS_SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=2, b0), DescriptorTable(UAV(u0))"
cbuffer Params : register(b0) { uint width; uint height; };
RWTexture2D<float3> reflected : register(u0);
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void clear_miss(uint3 at : SV_DispatchThreadID) {
    if (at.x >= width || at.y >= height) return;
    reflected[at.xy] = float3(0.0, 0.0, 0.0);
}
"#;

/// In place of a dispatch of the reflections' miss program that is left out:
/// its image (R11G11B10, half the picture's size) cleared, so the texels the
/// screen-space passes after it resolve nothing for get no reflected light.
/// Left as it was, they showed what the memory held before: earlier frames, or
/// another target's bytes where render targets share memory
/// (`VICTORY_ALIAS_TARGETS`), which on Series S is red, green and purple speckle
/// on every car window and shop glass (upstream #2464 and #2139; RTX 5060 Ti,
/// 2026-11-29). In `list` after the program's binding, with its view heap set;
/// the title's barriers before its dispatch have made the image writable.
/// Replaces the list's compute root signature and pipeline; false if it
/// recorded nothing.
pub(crate) fn clear_miss(list: &HostList, desc: &D3D12_RESOURCE_DESC, image: D3D12_GPU_DESCRIPTOR_HANDLE) -> bool {
    let (Ok(width), height) = (u32::try_from(desc.Width), desc.Height) else { return false };
    if width == 0 || height == 0 || desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D {
        return false;
    }
    static PASS: OnceLock<Option<SmallPass>> = OnceLock::new();
    let Some(pass) = PASS.get_or_init(|| {
        make_small_pass(&host()?.device, CLEAR_MISS_SOURCE, "clear_miss")
            .inspect_err(|error| tracing::warn!(%error, "the reflections' miss image cannot be cleared"))
            .ok()
    }) else {
        return false;
    };
    let words = [width, height];
    let l = &list.list;
    // SAFETY: an open list with the program's heap set; the image is the one
    // its view names, in the state the program would have written it in.
    unsafe {
        uav_barrier(l);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, 2, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, image);
        l.SetPipelineState(&pass.pipeline);
        l.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);
        uav_barrier(l);
    }
    true
}

/// Whether the light of a frame has been kept: the estimate has something
/// to begin with.
static KEPT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the points have been gathered once (by either stand-in): what
/// [`without_depth`] may read of them.
static GATHERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `VICTORY_AMBIENT_SPECULAR_BOUND=1` (off by default): a dispatch of the miss
/// program whose tables hold the rays' image and no depth of the picture is
/// followed all the same, by [`without_depth`].
///
/// Why: in the title's first minutes (the office of the opening, sessions
/// 2026-11-28 00:37 and 00:45) the place of the depth held a 1x1 texture and
/// no table entry was a depth of twice the image's size, so the stand-in ran
/// in no frame for about three minutes: 241 to 570 dispatches every ten
/// seconds left with the sky's light, in a room a hundred times darker. Skin,
/// glasses and eyes mirrored the sky.
fn bound_asked() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_AMBIENT_SPECULAR_BOUND") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_AMBIENT_SPECULAR_BOUND").is_some_and(|v| v == "1"))
}

/// `VICTORY_AMBIENT_SPECULAR_ALPHA=1` (off by default; after VIctory-NVIDIA
/// 9f6fb77): the miss program's dispatches for the alpha layer (glass,
/// lenses, foam) are followed too, not left with the sky's light. Under
/// `VICTORY_AB` naming it, on in the phases that have it on.
pub(crate) fn alpha_asked() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_AMBIENT_SPECULAR_ALPHA") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_AMBIENT_SPECULAR_ALPHA").is_ok_and(|v| v.trim() == "1"))
}

/// What the passes read and write, as views in the heap the list has set.
pub(crate) struct Views {
    /// The image the title's program just wrote.
    pub(crate) image: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// The scene's depth, for [`Role::Resolve`].
    pub(crate) depth: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// The size of the image, and how many slices it has.
    pub(crate) size: [u32; 2],
    pub(crate) slices: u32,
    /// The size of the depth (the image's but for [`Role::Miss`]).
    pub(crate) depth_size: [u32; 2],
}

/// `VICTORY_AMBIENT_SPECULAR_BOUND_ALONE` (on unless `0`; `0`: as before):
/// [`without_depth`] stands in only where no dispatch of the miss program
/// with a depth ran in the last half second. Where both come in the same
/// frames (the first seconds after a load: about a quarter of the
/// dispatches have no depth, at random), the light around without a
/// direction on some frames and the estimate along the reflected direction
/// on the others made a car's paint go light and dark by turns (issue #108,
/// runs 807-828; with `VICTORY_AMBIENT_SPECULAR_BOUND=0` steady). Where no
/// dispatch has a depth (the boat mission's rooms: 900 to 1,450 every 10 s,
/// none with one) it stands in as before. Under `VICTORY_AB` naming it, on
/// in the phases that have it on.
pub(crate) fn bound_alone() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_AMBIENT_SPECULAR_BOUND_ALONE") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_AMBIENT_SPECULAR_BOUND_ALONE").is_none_or(|v| v != "0"))
}

/// Milliseconds since the first call, for [`DEPTH_RAN_MS`].
fn clock_ms() -> u64 {
    static START: OnceLock<crate::clock::Instant> = OnceLock::new();
    START.get_or_init(crate::clock::Instant::now).elapsed().as_millis() as u64 + 1
}

/// [`clock_ms`] when a dispatch of the miss program with a depth was last
/// followed ([`after`]); 0: never.
static DEPTH_RAN_MS: AtomicU64 = AtomicU64::new(0);

/// Whether one was followed in the last half second ([`bound_alone`]).
fn depth_ran_lately() -> bool {
    let at = DEPTH_RAN_MS.load(AtomicOrdering::Relaxed);
    at != 0 && clock_ms().saturating_sub(at) < 500
}

/// For the line every ten seconds: what the stand-in for reflections did.
struct Said {
    /// Dispatches of the miss program it followed, frames they were in,
    /// and those it left as they were: of water, and before a frame's
    /// light was kept (or no tables).
    ran: AtomicU64,
    frames: AtomicU64,
    water: AtomicU64,
    not_ready: AtomicU64,
    /// Those followed without a depth ([`without_depth`]), and those without
    /// one left as they were for the depth's dispatches around them
    /// ([`bound_alone`]).
    bound: AtomicU64,
    beside: AtomicU64,
    last_frame: AtomicU64,
    /// Bit 0 opaque surfaces, 1 alpha, 2 water, 3 others.
    layers: AtomicU64,
}

static SAID_MISS: Said = Said {
    ran: AtomicU64::new(0),
    frames: AtomicU64::new(0),
    water: AtomicU64::new(0),
    not_ready: AtomicU64::new(0),
    bound: AtomicU64::new(0),
    beside: AtomicU64::new(0),
    last_frame: AtomicU64::new(u64::MAX),
    layers: AtomicU64::new(0),
};

/// What came of a dispatch of the miss program, counted for the line.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum MissNote {
    Ran(u32),
    Water,
    NotReady,
    /// Followed without a depth ([`without_depth`]).
    Bound,
    /// Without a depth, left as it was: dispatches with one ran lately
    /// ([`bound_alone`]).
    Beside,
}

/// Counts what came of a dispatch of the miss program; every ten seconds an
/// info line says it, so a run shows that the stand-in ran and where.
pub(crate) fn note_miss(note: MissNote) {
    use AtomicOrdering::Relaxed;
    if specular().is_none() {
        return;
    }
    let s = &SAID_MISS;
    match note {
        MissNote::Ran(layer) => {
            s.ran.fetch_add(1, Relaxed);
            s.layers.fetch_or(1 << layer.min(3), Relaxed);
            let frame = crate::frame::current();
            if s.last_frame.swap(frame, Relaxed) != frame {
                s.frames.fetch_add(1, Relaxed);
            }
        }
        MissNote::Water => {
            s.water.fetch_add(1, Relaxed);
        }
        MissNote::NotReady => {
            s.not_ready.fetch_add(1, Relaxed);
        }
        MissNote::Bound => {
            s.bound.fetch_add(1, Relaxed);
        }
        MissNote::Beside => {
            s.beside.fetch_add(1, Relaxed);
        }
    }
    static LAST: Mutex<Option<crate::clock::Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = crate::clock::Instant::now();
    let Some(since) = *last else {
        *last = Some(now);
        return;
    };
    if now.duration_since(since).as_secs_f32() < 10.0 {
        return;
    }
    *last = Some(now);
    let layers = s.layers.swap(0, Relaxed);
    let named: Vec<&str> = [(1, "opaque"), (2, "alpha"), (4, "water"), (8, "other")]
        .iter()
        .filter(|(bit, _)| layers & bit != 0)
        .map(|(_, name)| *name)
        .collect();
    let Specular { share, sky } = specular().unwrap_or(Specular { share: 0.0, sky: 0.0 });
    tracing::info!(
        "a stand-in for reflections (VICTORY_AMBIENT_SPECULAR={share},{sky}) in the last {:.0} s: \
         {} frames, {} dispatches of CS_RayMiss followed (surfaces: {}), each by an estimate along \
         the reflected direction put in right after it (before CS_ResolveScreenSpace); {} of water or the alpha layer \
         and {} before a frame's light was kept left as the title had them; {} without a depth among their tables \
         given the light around instead, whatever its direction (VICTORY_AMBIENT_SPECULAR_BOUND=1: now {}), \
         {} without one left as the title had them, dispatches with one having run in the last half second \
         (VICTORY_AMBIENT_SPECULAR_BOUND_ALONE: now {})",
        now.duration_since(since).as_secs_f32(),
        s.frames.swap(0, Relaxed),
        s.ran.swap(0, Relaxed),
        if named.is_empty() { "none".to_owned() } else { named.join(", ") },
        s.water.swap(0, Relaxed),
        s.not_ready.swap(0, Relaxed),
        s.bound.swap(0, Relaxed),
        if bound_asked() { "on" } else { "off" },
        s.beside.swap(0, Relaxed),
        if bound_alone() { "on" } else { "off" },
    );
}

/// After a dispatch of the miss program whose tables hold the rays' image
/// (`views.image`) and no depth of the picture, in `list` with the program's
/// view heap set ([`bound_asked`]). No point and no normal can be had, so no
/// reflected direction: every texel takes the light the points gathered
/// around the surface seen there (last frame's, by its place on screen), and
/// the room's slow mean before any were gathered. The screen-space resolve
/// that comes next still writes what it found over it, as after [`after`].
/// Replaces the list's compute root signature and pipeline; false if it
/// recorded nothing (the switch is off, or no frame's light was kept yet).
pub(crate) fn without_depth(list: &HostList, views: &Views) -> bool {
    use std::sync::atomic::Ordering;
    let Some(Specular { share, sky }) = specular() else {
        return false;
    };
    if !bound_asked() || !KEPT.load(Ordering::Relaxed) {
        return false;
    }
    if bound_alone() && depth_ran_lately() {
        note_miss(MissNote::Beside);
        return false;
    }
    let Some(pass) = pass() else {
        return false;
    };
    let Some(bound) = &pass.bound else {
        return false;
    };
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        tracing::info!(
            size = ?views.size,
            share,
            sky,
            "a stand-in for reflections without the scene's depth (VICTORY_AMBIENT_SPECULAR_BOUND=1)"
        );
    });
    list.keep(&pass.cells);
    list.keep(&pass.points);
    let gathered = if GATHERED.load(Ordering::Relaxed) { 1.0f32 } else { 0.0 };
    let mut words = [0u32; 12];
    for (to, v) in words.iter_mut().zip([share, sky, gathered]) {
        *to = v.to_bits();
    }
    let l = &list.list;
    // SAFETY: an open list with the heap of the view set; the title's program
    // has just written the image through this view, so its texture is in the
    // state the view needs; the pass reads no depth (the table is given the
    // image's view, as the keep is: `draw.rs`); buffers the list keeps.
    unsafe {
        uav_barrier(l);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, 12, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, views.image);
        l.SetComputeRootDescriptorTable(2, views.image);
        l.SetComputeRootUnorderedAccessView(3, pass.cells.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(4, pass.points.GetGPUVirtualAddress());
        l.SetPipelineState(bound);
        l.Dispatch(views.size[0].div_ceil(8), views.size[1].div_ceil(8), 1);
        uav_barrier(l);
    }
    true
}

/// After the title's program of that role, in `list` with the program's view
/// heap set. Replaces the list's compute root signature and pipeline; false
/// if it recorded nothing.
pub(crate) fn after(list: &HostList, role: Role, views: &Views) -> bool {
    use std::sync::atomic::Ordering;
    let Some(pass) = pass() else {
        return false;
    };
    // The share of the estimate, and the constant (for reflections: the
    // share of the title's sky kept); the keep runs for either stand-in.
    let (level, constant) = match (role, set(), specular()) {
        (Role::Miss, _, Some(s)) => (s.share, s.sky),
        (Role::Miss, _, None) => return false,
        (Role::Radiance, Set::Off, Some(_)) => (0.0, 0.0),
        (_, Set::Off, _) => return false,
        (_, Set::Estimate(level), _) => (level, 0.0f32),
        (_, Set::Constant(level), _) => (0.0, level),
    };
    let estimate = role == Role::Miss || constant == 0.0;
    if role != Role::Radiance && estimate && !KEPT.load(Ordering::Relaxed) {
        if role == Role::Miss {
            note_miss(MissNote::NotReady);
        }
        return false;
    }
    if role == Role::Air && (constant > 0.0 || air() == 0.0) {
        return false;
    }
    if role == Role::Alpha && (constant > 0.0 || alpha() == 0.0) {
        return false;
    }
    static SAID: Mutex<u32> = Mutex::new(0);
    {
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if *said < 5 {
            *said += 1;
            tracing::info!(?role, size = ?views.size, level, constant, "a stand-in for the indirect light");
        }
    }
    list.keep(&pass.cells);
    list.keep(&pass.points);
    list.keep(&pass.stats);
    let [strength, radius] = shade();
    let floats = [level, constant, strength, radius, 0.1, 0.45];
    let mut words = [0u32; 16];
    for (to, v) in words.iter_mut().zip(floats) {
        *to = v.to_bits();
    }
    words[6] = views.depth_size[0];
    words[7] = views.depth_size[1];
    words[8] = follow(role).to_bits();
    let (least, most) = bounds();
    words[9] = most.to_bits();
    words[15] = least.to_bits();
    words[10] = if role == Role::Alpha { alpha() } else { air() }.to_bits();
    words[11] = u32::from(crate::lightprobe::on()) | if once() { 2 } else { 0 };
    words[12] = settle().map_or(0.0, |s| s.jump).to_bits();
    words[13] = settle().map_or(0.0, |s| s.fresh).to_bits();
    words[14] = (frame_ms(role) / 1000.0).to_bits();
    let l = &list.list;
    // SAFETY: an open list with the heap of the views set; the title's
    // program has just used both views, so their textures are in the states
    // these views need; buffers the list keeps.
    unsafe {
        uav_barrier(l);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, 16, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, views.depth);
        l.SetComputeRootDescriptorTable(2, views.image);
        l.SetComputeRootUnorderedAccessView(3, pass.cells.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(4, pass.points.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(5, pass.stats.GetGPUVirtualAddress());
        let run = |pso: &ID3D12PipelineState, x, y, z| {
            // Timing runs: each pass a command of its own, by its pipeline.
            #[cfg(feature = "diagnostics")]
            if crate::host::timing() {
                let name = [
                    (&pass.keep, "keep"),
                    (&pass.mean, "mean"),
                    (&pass.air, "air"),
                    (&pass.place, "place"),
                    (&pass.gather, "gather"),
                    (&pass.raise, "raise"),
                    (&pass.reflect, "reflect"),
                ]
                .iter()
                .find(|(p, _)| *p == pso)
                .map_or("other", |(_, n)| *n);
                list.note_op(|| format!("Ambient {name}"));
            }
            l.SetPipelineState(pso);
            l.Dispatch(x, y, z);
            uav_barrier(l);
        };
        match role {
            Role::Radiance => {
                run(&pass.keep, 8, 9, 1);
                run(&pass.mean, 1, 1, 1);
                KEPT.store(true, Ordering::Relaxed);
            }
            Role::Air | Role::Alpha => run(&pass.air, views.size[0].div_ceil(8), views.size[1].div_ceil(8), views.slices.div_ceil(2)),
            Role::Resolve | Role::ResolveCheckerboard => {
                if constant == 0.0 {
                    run(&pass.place, 8, 9, 1);
                    run(&pass.gather, 20, 12, 1);
                    GATHERED.store(true, Ordering::Relaxed);
                }
                run(&pass.raise, views.size[0].div_ceil(8), views.size[1].div_ceil(8), 1);
            }
            Role::Miss => {
                // The points afresh, from this frame's depth: the diffuse
                // stand-in makes them later in the frame.
                run(&pass.place, 8, 9, 1);
                run(&pass.gather, 20, 12, 1);
                GATHERED.store(true, Ordering::Relaxed);
                run(&pass.reflect, views.size[0].div_ceil(8), views.size[1].div_ceil(8), 1);
                DEPTH_RAN_MS.store(clock_ms(), Ordering::Relaxed);
            }
        }
    }
    true
}

/// For the line every ten seconds: what the skin fill did.
static SKIN_SAID: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
/// [`SKIN_SAID`]'s counts: skin draws, those not reading both images at
/// their places, fills of the atlas, of the layers, images left (not ready or not
/// fillable), frames with a fill.
const SKIN_DRAWS: usize = 0;
const SKIN_NO_ATLAS: usize = 1;
const SKIN_ATLAS_FILLS: usize = 2;
const SKIN_LAYER_FILLS: usize = 3;
const SKIN_LEFT: usize = 4;
const SKIN_FRAMES: usize = 5;

/// Before a draw of a skin pipeline (`VICTORY_SKIN_FILL` on, the stand-in
/// on), with the images its shaders read at [`SKIN_ATLAS`] and
/// [`SKIN_LAYERS`] (none: not both read): without rays, each gets the
/// stand-in's light at the frame's first skin draw that reads it (the layers
/// only with `VICTORY_SKIN_LAYERS`). Sets the list's view heap and replaces
/// its compute root signature and pipeline; whether it recorded anything.
pub(crate) fn skin_draw(list: &HostList, images: Option<(usize, usize)>) -> bool {
    use AtomicOrdering::Relaxed;
    static FILLED: Mutex<(u64, Vec<usize>)> = Mutex::new((u64::MAX, Vec::new()));
    SKIN_SAID[SKIN_DRAWS].fetch_add(1, Relaxed);
    let Some((atlas, layers)) = images else {
        SKIN_SAID[SKIN_NO_ATLAS].fetch_add(1, Relaxed);
        say_skin();
        return false;
    };
    // With rays the traced passes fill them.
    if crate::pipeline::builder_runs() {
        say_skin();
        return false;
    }
    let frame = crate::frame::current();
    let mut any = false;
    for (image, how, counted) in [(atlas, Some(false), SKIN_ATLAS_FILLS), (layers, skin_layers(), SKIN_LAYER_FILLS)] {
        let Some(first_only) = how else {
            continue;
        };
        // Once a frame each.
        {
            let mut filled = FILLED.lock().unwrap_or_else(|e| e.into_inner());
            if filled.0 != frame {
                *filled = (frame, Vec::new());
            }
            if filled.1.contains(&image) {
                continue;
            }
            filled.1.push(image);
        }
        if fill(list, image, first_only, counted == SKIN_LAYER_FILLS) {
            any = true;
            SKIN_SAID[counted].fetch_add(1, Relaxed);
        } else {
            SKIN_SAID[SKIN_LEFT].fetch_add(1, Relaxed);
        }
    }
    if any {
        static LAST: AtomicU64 = AtomicU64::new(u64::MAX);
        if LAST.swap(frame, Relaxed) != frame {
            SKIN_SAID[SKIN_FRAMES].fetch_add(1, Relaxed);
        }
    }
    say_skin();
    any
}

/// Every ten seconds of skin draws, an info line with [`SKIN_SAID`].
fn say_skin() {
    use AtomicOrdering::Relaxed;
    // When the last line was said (0: none yet), by the coarse clock: asked
    // at every skin draw.
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::coarse_ms().max(1);
    let last = LAST.load(Relaxed);
    if last == 0 {
        let _ = LAST.compare_exchange(0, now, Relaxed, Relaxed);
        return;
    }
    if now < last + 10_000 || LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let [draws, no_atlas, atlas, layers, left, frames] = std::array::from_fn(|i| SKIN_SAID[i].swap(0, Relaxed));
    tracing::info!(
        "skin fill (VICTORY_SKIN_FILL) in the last {:.0} s: {draws} skin draws ({no_atlas} not reading both \
         the atlas and the layers at their places), {atlas} fills of the probe atlas and {layers} of the \
         layers in {frames} frames, {left} images left (no light kept yet, the stand-in off, rays on, or not \
         fillable)",
        (now - last) as f32 / 1000.0,
    );
}

/// One value in every texel of `image` (a texture a skin draw is about to
/// read: to unordered access, filled, back to shader resource), or in its
/// first layer alone and 0 in the others: `level` of the slow mean of the
/// light around, or the constant, packed as R9G9B9E5 into R32_UINT as the
/// resolve's light is. Sets the list's view heap and replaces its compute
/// root signature and pipeline; false if it recorded nothing.
fn fill(list: &HostList, image: usize, first_only: bool, is_layers: bool) -> bool {
    use std::sync::atomic::Ordering;
    let (Some(pass), Some(host)) = (pass(), host()) else {
        return false;
    };
    let Some(f) = &pass.fill else {
        return false;
    };
    let (level, constant) = match set() {
        Set::Off => return false,
        Set::Estimate(level) => (level, 0.0f32),
        Set::Constant(level) => (0.0, level),
    };
    if constant == 0.0 && !KEPT.load(Ordering::Relaxed) {
        return false;
    }
    let this = image as crate::object::This;
    let Some(texture) = crate::resource::host_resource(this) else {
        return false;
    };
    // SAFETY: a live resource.
    let d = unsafe { texture.GetDesc() };
    let volume = d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D;
    let layers = u32::from(d.DepthOrArraySize);
    // (R32_UINT, or R32_TYPELESS, holding R9G9B9E5.)
    let fits = matches!(d.Format.0, 39 | 42)
        && d.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 != 0
        && (volume || d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D)
        && d.SampleDesc.Count <= 1;
    {
        static TOLD: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
        if told.len() < 32 && !told.contains(&image) {
            told.push(image);
            tracing::info!(
                image = if is_layers { "layers" } else { "atlas" },
                format = d.Format.0,
                width = d.Width,
                height = d.Height,
                layers,
                volume,
                mips = d.MipLevels,
                flags = d.Flags.0,
                fits,
                first_only,
                "skin fill: a probe image of skin's (VICTORY_SKIN_FILL; filled only if it fits)"
            );
        }
    }
    if !fits {
        return false;
    }
    let view = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT,
        ViewDimension: if volume { D3D12_UAV_DIMENSION_TEXTURE3D } else { D3D12_UAV_DIMENSION_TEXTURE2DARRAY },
        Anonymous: if volume {
            D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Texture3D: D3D12_TEX3D_UAV { MipSlice: 0, FirstWSlice: 0, WSize: layers },
            }
        } else {
            D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Texture2DArray: D3D12_TEX2D_ARRAY_UAV {
                    MipSlice: 0,
                    FirstArraySlice: 0,
                    ArraySize: layers,
                    PlaneSlice: 0,
                },
            }
        },
    };
    const WRITTEN: u32 = D3D12_RESOURCE_STATE_UNORDERED_ACCESS.0 as u32;
    const READ: u32 =
        (D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 | D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0) as u32;
    crate::list::ensure_state(list, this, WRITTEN);
    list.keep(texture);
    list.keep(&pass.cells);
    list.keep(&pass.points);
    list.keep(&pass.stats);
    let slot = f.next.fetch_add(1, Ordering::Relaxed) % FILL_VIEWS;
    let mut words = [0u32; 16];
    words[0] = level.to_bits();
    words[1] = constant.to_bits();
    words[2] = if first_only { 1.0f32 } else { 0.0 }.to_bits();
    let l = &list.list;
    // SAFETY: an open list; a slot of our heap (a ring the list's run comes
    // before); a live texture the list keeps, in the unordered-access state;
    // buffers the list keeps. The SRV table is given the image's view too
    // (the fill reads no depth), as `without_depth` does.
    unsafe {
        let cpu = D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: f.views.GetCPUDescriptorHandleForHeapStart().ptr + (slot * f.step) as usize,
        };
        let gpu = D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: f.views.GetGPUDescriptorHandleForHeapStart().ptr + u64::from(slot * f.step),
        };
        host.device.CreateUnorderedAccessView(texture, None::<&ID3D12Resource>, Some(&view), cpu);
        l.SetDescriptorHeaps(&[Some(f.views.clone())]);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, 16, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, gpu);
        l.SetComputeRootDescriptorTable(2, gpu);
        l.SetComputeRootUnorderedAccessView(3, pass.cells.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(4, pass.points.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(5, pass.stats.GetGPUVirtualAddress());
        l.SetPipelineState(if volume { &f.volume } else { &f.flat });
        l.Dispatch((d.Width as u32).div_ceil(8), d.Height.div_ceil(8), layers);
    }
    uav_barrier(l);
    crate::list::ensure_state(list, this, READ);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pass compiles: one that did not would take the stand-in away
    /// at the first frame (and the one without a depth, itself alone).
    #[test]
    fn the_passes_compile() {
        let passes = [
            ("KEEP", "keep"),
            ("KEEP", "mean"),
            ("PLACE", "place"),
            ("GATHER", "gather"),
            ("RAISE", "raise"),
            ("AIR", "clear_air"),
            ("REFLECT", "reflect_light"),
            ("BOUND", "bound_light"),
            ("FILL", "fill"),
            ("FILL\n#define VOLUME", "fill"),
        ];
        for (part, entry) in passes {
            let code = crate::dxc::compile(&format!("#define {part}\n{SOURCE}"), entry, "cs_5_1");
            assert!(code.is_ok(), "{part}: {:?}", code.err());
        }
    }

    /// The clear that stands in for a miss program left out compiles: one that
    /// did not would leave the old bytes on every window again.
    #[test]
    fn the_miss_image_clear_compiles() {
        let code = crate::dxc::compile(CLEAR_MISS_SOURCE, "clear_miss", "cs_5_1");
        assert!(code.as_ref().is_ok_and(|c| !c.is_empty()), "{:?}", code.err());
    }

    #[test]
    fn settings() {
        assert_eq!(parse(""), Set::Off);
        assert_eq!(parse("off"), Set::Off);
        assert_eq!(parse("0"), Set::Off);
        assert_eq!(parse("0.8"), Set::Estimate(0.8));
        assert_eq!(parse("constant:0.3"), Set::Constant(0.3));
        assert_eq!(parse("constant:nan"), Set::Off);
    }

    #[test]
    fn the_band_with_rays() {
        assert_eq!(parse_band("0.5,1.5"), Some(Band { least: 0.5, most: 1.5, level: 0.8 }));
        assert_eq!(parse_band("1,1,0.6"), Some(Band { least: 1.0, most: 1.0, level: 0.6 }));
        // The top is never under the floor; a missing top is four times.
        assert_eq!(parse_band("2,1"), Some(Band { least: 2.0, most: 2.0, level: 0.8 }));
        assert_eq!(parse_band("0.7"), Some(Band { least: 0.7, most: 4.0, level: 0.8 }));
        assert_eq!(parse_band(""), None);
        assert_eq!(parse_band("x,1"), None);
    }

    #[test]
    fn skin_settings() {
        assert!(skin_named(b"..PS_MATERIAL_SHEEN_ANISOTROPY_SSS_1234.."));
        assert!(!skin_named(b"..PS_MATERIAL_SHEEN_ANISOTROPY_1234.."));
        assert!(!skin_named(b"..PS_PLAYER_SKIN_1234.."));
        assert_eq!(parse_skin_layers(""), None);
        assert_eq!(parse_skin_layers("off"), None);
        assert_eq!(parse_skin_layers(" first"), Some(true));
        assert_eq!(parse_skin_layers("all"), Some(false));
    }

    #[test]
    fn roles_by_name() {
        assert_eq!(role(b"..CS_ScreenProbes_TemporalResolve_a911b49c_Wrapped.."), Some(Role::Resolve));
        assert_eq!(
            role(b"..CS_ScreenProbes_TemporalResolve_ReflectiveCaustics_a911b49c_Wrapped.."),
            Some(Role::Resolve)
        );
        assert_eq!(role(b"..CS_ScreenProbes_TemporalResolve_CB_a1c765aa_Wrapped.."), Some(Role::ResolveCheckerboard));
        assert_eq!(
            role(b"..CS_ScreenProbes_TemporalResolve_CB_ReflectiveCaustics_a1c765aa_Wrapped.."),
            Some(Role::ResolveCheckerboard)
        );
        assert_eq!(role(b"..CS_CacheScreenSpaceRadiance_eed2fc35.."), Some(Role::Radiance));
        assert_eq!(role(b"CS_AccumulateLocalLightInscatteringVolume_7e2f5eef"), Some(Role::Air));
        assert_eq!(role(b"..indirect_light_probes:CS_SpatialFilterAlpha_08e7839f_Wrapped.."), Some(Role::Alpha));
        assert_eq!(role(b"..CS_VarianceFilterAlpha_b92710bc_Wrapped.."), None);
        for (set, v) in [("", 0.0), ("0", 0.0), ("-1", 0.0), ("nan", 0.0), ("inf", 0.0), ("off", 0.0), (" 1 ", 1.0), ("0.75", 0.75)] {
            assert_eq!(alpha_from(set), v, "{set:?}");
        }
        assert_eq!(role(b"CS_TemporalResolve"), None);
        assert_eq!(role(b"..CS_RayMiss_de6b91a6_Wrapped.."), Some(Role::Miss));
        assert_eq!(role(b"..CS_RayMiss_Volumetrics_3c5d8c00_Wrapped.."), None);
        assert_eq!(role(b"..CS_ScreenProbe_RayMiss_80a88544_Wrapped.."), None);
    }

    /// The keep and raise as they act on the light, frame after frame, for
    /// surfaces that send out `a` of the light they get and the title's own
    /// light `title` on each (`VICTORY_AMBIENT_ONCE`'s model): the light it
    /// settles at on each surface.
    fn settle_model(level: f32, a: f32, title: &[f32], once: bool) -> Vec<f32> {
        let mut light = title.to_vec();
        let mut share = vec![1.0f32; title.len()];
        for _ in 0..500 {
            let sent: f32 = light
                .iter()
                .zip(&share)
                .map(|(l, s)| a * l * if once { *s } else { 1.0 })
                .sum::<f32>()
                / title.len() as f32;
            for (i, t) in title.iter().enumerate() {
                light[i] = t.max(level * sent);
                share[i] = t / light[i].max(1e-6);
            }
        }
        light
    }

    /// Without it the stand-in's own light comes back to it; with it, one
    /// bounce of the title's light (after VIctory-NVIDIA 8cf0a75).
    #[test]
    fn once_is_one_bounce_of_the_titles_light() {
        for a in [0.6f32, 0.9] {
            let one_bounce = 0.8 * a * 1.0 / 2.0;
            let fed = settle_model(0.8, a, &[1.0, 0.0], false)[1];
            let once = settle_model(0.8, a, &[1.0, 0.0], true)[1];
            assert!((fed - one_bounce / (1.0 - 0.8 * a / 2.0)).abs() < 1e-4, "a={a}: fed back {fed}");
            assert!((once - one_bounce).abs() < 1e-4, "a={a}: once {once}");
            assert!(fed > 1.3 * once);
        }
        assert_eq!(settle_model(0.8, 0.6, &[1.0, 1.0], true), vec![1.0, 1.0]);
    }

    #[test]
    fn specular_settings() {
        assert_eq!(parse_specular(""), None);
        assert_eq!(parse_specular("0"), None);
        assert_eq!(parse_specular("off"), None);
        assert_eq!(parse_specular("1"), Some(Specular { share: 1.0, sky: 0.0 }));
        assert_eq!(parse_specular("0.6, 0.25"), Some(Specular { share: 0.6, sky: 0.25 }));
        assert_eq!(parse_specular("0.6,7"), Some(Specular { share: 0.6, sky: 1.0 }));
        assert_eq!(parse_specular("0.6,x"), Some(Specular { share: 0.6, sky: 0.0 }));
    }

    #[test]
    #[ignore = "requires a runtime compiler with root signature support"]
    fn ambient_compilers_keep_embedded_root_signatures() {
        use victory_shader::dxbc::{Container, FourCC};

        for (part, entry) in [("KEEP", "keep"), ("REFLECT", "reflect_light")] {
            let source = format!("#define {part}\n{SOURCE}");
            let dxbc = crate::dxc::compile(&source, entry, "cs_5_1").unwrap_or_else(|error| panic!("{entry}: {error}"));
            let container = Container::parse(&dxbc).unwrap();
            assert!(container.part(FourCC::RTS0).is_some(), "{entry} lost its root signature");
        }
    }

    /// The host compiler produces usable pipelines for all ambient passes.
    #[test]
    fn the_passes_build() {
        let Some(host) = host() else {
            return;
        };
        make(&host.device, |bytes| host.uav_buffer(bytes)).expect("the passes");
    }
}
