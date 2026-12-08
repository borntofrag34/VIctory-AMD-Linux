//! HDR10 output (`VICTORY_HDR=1`, off by default).
//!
//! The title asks at its start whether the display is in HDR
//! (`XDisplayTryEnableHdrMode`, in `victory_hle`'s display module), and was
//! always told no. With `VICTORY_HDR=1` it is told yes, with the luminance of
//! [`title_luminance`]. It then presents its scene as a 10-bit plane in
//! colour space 12 (PQ, BT.2020) and, on its own plane, its interface in SDR
//! (colour space 0): `crate::queue` shows the scene under the interface
//! whatever their order, the swap chain keeps the scene's 10-bit format and
//! is set to the scene's colour space ([`show_color_space`]), and
//! `crate::compose` blends the interface over it in linear light at paper
//! white ([`paper_white`]). Our F3 panel is written in PQ at paper white too.
//!
//! The swap chain needs a surface that can show HDR10 (Windows with HDR on;
//! under Wine, an HDR Vulkan surface such as gamescope's `--hdr-enabled` or
//! Proton's Wayland driver with HDR). Where it cannot, that is said in the
//! log and the frames go out as SDR, but the title still renders PQ: the
//! picture is then washed out. Without `VICTORY_HDR=1` nothing changes.
//!
//! From lobomfz/VIctory-xmem PR 315 (fsrajner, f3520eb, with 8f96ba9): the
//! switch, the luminance told to the title and the swap chain's metadata;
//! and from TrustNo1's Darner (`host/hdr.rs`, compose.rs and queue.rs,
//! commits a215e8c2, ec9cb749, d416116a, 0c5888c9; GPL-3.0-or-later): the
//! planes ordered by colour space, the interface composed in PQ, the PQ
//! curve and the BT.709 to BT.2020 matrix with their tests.

// Off Windows only the title's side ([`asked`], [`title_luminance`]) is used.
#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Whether the title is told the display is in HDR (`VICTORY_HDR=1`, the
/// spaces around it left out). Read once.
pub fn asked() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_HDR").is_ok_and(|v| asked_on(&v)))
}

fn asked_on(value: &str) -> bool {
    value.trim() == "1"
}

/// A number of nits from `name`: finite and at least `least` (a peak must be
/// above 0, a floor may be 0), else `or`.
fn nits(name: &str, least_exclusive: bool, or: f32) -> f32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && if least_exclusive { *v > 0.0 } else { *v >= 0.0 })
        .unwrap_or(or)
}

/// The display's tone-mapping luminance told to the title, in nits: least,
/// most, most over the whole frame (`VICTORY_HDR_MIN_NITS`, 0;
/// `VICTORY_HDR_NITS`, 1000; `VICTORY_HDR_FULL_NITS`, the most). None
/// without [`asked`]. The swap chain's HDR10 metadata says the same peak.
pub fn title_luminance() -> Option<[f32; 3]> {
    if !asked() {
        return None;
    }
    let most = nits("VICTORY_HDR_NITS", true, 1000.0);
    Some([
        nits("VICTORY_HDR_MIN_NITS", false, 0.0),
        most,
        nits("VICTORY_HDR_FULL_NITS", true, most),
    ])
}

/// How bright SDR content (the title's interface, our F3 panel) is shown on
/// an HDR10 output, in nits (`VICTORY_HDR_PAPER_WHITE`, 80 to 500, 150).
pub(crate) fn paper_white() -> f32 {
    static NITS: OnceLock<f32> = OnceLock::new();
    *NITS.get_or_init(|| nits("VICTORY_HDR_PAPER_WHITE", true, 150.0).clamp(80.0, 500.0))
}

/// The swap chain shows HDR10 or scRGB now.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether the swap chain shows an HDR colour space (PQ or scRGB) now.
pub(crate) fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// The colour space of the title's last scene plane (`u32::MAX`: none read).
static PLANE_COLOR_SPACE: AtomicU32 = AtomicU32::new(u32::MAX);

/// Notes the colour space of the plane shown as the scene.
pub(crate) fn set_plane_color_space(color_space: Option<u32>) {
    PLANE_COLOR_SPACE.store(color_space.unwrap_or(u32::MAX), Ordering::Relaxed);
}

/// `DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020` (PQ, BT.2020).
pub(crate) const PQ_SPACE: u32 = 12;
/// `DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709` (scRGB).
pub(crate) const SCRGB_SPACE: u32 = 1;

/// Whether a plane's colour space is an HDR one.
pub(crate) fn is_hdr_space(color_space: Option<u32>) -> bool {
    matches!(color_space, Some(PQ_SPACE | SCRGB_SPACE))
}

/// Which planes are shown as `[scene, interface]` given the colour spaces
/// of the first two: with HDR on the title passes its interface (SDR) first
/// and the HDR scene second; the console shows the scene under it.
pub(crate) fn plane_order(spaces: [Option<u32>; 2]) -> [usize; 2] {
    if is_hdr_space(spaces[1]) && !is_hdr_space(spaces[0]) {
        [1, 0]
    } else {
        [0, 1]
    }
}

/// SMPTE ST 2084's constants, written as the standard writes them.
const PQ_M1: f64 = 2610.0 / 16384.0;
const PQ_M2: f64 = 2523.0 / 4096.0 * 128.0;
const PQ_C1: f64 = 3424.0 / 4096.0;
const PQ_C2: f64 = 2413.0 / 4096.0 * 32.0;
const PQ_C3: f64 = 2392.0 / 4096.0 * 32.0;

/// Linear BT.709 to linear BT.2020, rows applied to a column (r, g, b); the
/// compose shader carries the same seven digits.
pub(crate) const P709_TO_P2020: [[f64; 3]; 3] = [
    [0.6274039, 0.3292830, 0.0433131],
    [0.0690973, 0.9195404, 0.0113623],
    [0.0163914, 0.0880133, 0.8955953],
];

/// SMPTE ST 2084 inverse EOTF: nits (0 to 10000) to the 0 to 1 PQ signal.
pub(crate) fn pq_encode(nits: f64) -> f64 {
    let y = if nits.is_finite() {
        nits.clamp(0.0, 10000.0) / 10000.0
    } else {
        0.0
    };
    let p = y.powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * p) / (1.0 + PQ_C3 * p)).powf(PQ_M2)
}

/// An SDR colour (8-bit, gamma 2.2, BT.709) as an R10G10B10A2 word on an
/// HDR10 output: BT.2020 in PQ, its white at `white` nits.
pub(crate) fn pq_word([r, g, b]: [u8; 3], white: f32) -> u32 {
    let lin = [r, g, b].map(|c| (f64::from(c) / 255.0).powf(2.2));
    let code = |row: &[f64; 3]| {
        let l = row[0] * lin[0] + row[1] * lin[1] + row[2] * lin[2];
        (pq_encode(l * f64::from(white)) * 1023.0).round() as u32
    };
    let [cr, cg, cb] = P709_TO_P2020.each_ref().map(code);
    cr | cg << 10 | cb << 20 | 3 << 30
}

#[cfg(windows)]
pub(crate) use swap_chain::{new_swap_chain, show_color_space};

#[cfg(windows)]
mod swap_chain {
    use super::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::core::Interface;

    /// The colour space for a swap chain of `format` showing a scene plane in
    /// `plane`: HDR10 (PQ, BT.2020) or scRGB only with [`asked`].
    fn target(format: DXGI_FORMAT, plane: Option<u32>) -> DXGI_COLOR_SPACE_TYPE {
        if !asked() {
            return DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
        }
        if plane == Some(PQ_SPACE) || (format == DXGI_FORMAT_R10G10B10A2_UNORM && plane != Some(0))
        {
            DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
        } else if plane == Some(SCRGB_SPACE)
            || (format == DXGI_FORMAT_R16G16B16A16_FLOAT && plane != Some(0))
        {
            DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709
        } else {
            DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
        }
    }

    /// The colour space a new swap chain (or one whose buffers changed
    /// format) is in: SDR, and no HDR shown until one is set on it.
    pub(crate) fn new_swap_chain() -> DXGI_COLOR_SPACE_TYPE {
        ACTIVE.store(false, Ordering::Relaxed);
        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
    }

    /// Sets the colour space of `swap_chain` (of `format`, now in
    /// `color_space`) for the scene plane last presented, when it differs,
    /// with HDR10 metadata for PQ. A colour space the surface cannot present
    /// is said once and asked again at the next present.
    pub(crate) fn show_color_space(
        swap_chain: &IDXGISwapChain3,
        color_space: &mut DXGI_COLOR_SPACE_TYPE,
        format: DXGI_FORMAT,
        frame: u64,
    ) {
        let plane = Some(PLANE_COLOR_SPACE.load(Ordering::Relaxed)).filter(|&c| c != u32::MAX);
        let want = target(format, plane);
        if *color_space == want {
            return;
        }
        static WARNED: AtomicBool = AtomicBool::new(false);
        // SAFETY: our live swap chain; a plain query.
        let support = unsafe { swap_chain.CheckColorSpaceSupport(want) }.unwrap_or(0);
        if (support & DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT.0 as u32) == 0 {
            if !WARNED.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    color_space = want.0,
                    format = format.0,
                    support,
                    frame,
                    "HDR: the swap chain cannot present this colour space (it needs an HDR surface: \
                     Windows HDR on, or under Wine gamescope --hdr-enabled or the Wayland driver with HDR); \
                     presented as SDR"
                );
            }
            return;
        }
        // SAFETY: as above.
        if let Err(e) = unsafe { swap_chain.SetColorSpace1(want) } {
            if !WARNED.swap(true, Ordering::Relaxed) {
                tracing::warn!(error = %e, color_space = want.0, format = format.0, frame, "HDR: colour space not set");
            }
            return;
        }
        if want == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
            && let Ok(four) = swap_chain.cast::<IDXGISwapChain4>()
        {
            let [_, most, full] = title_luminance().unwrap_or([0.0, 1000.0, 1000.0]);
            // BT.2020 primaries and D65 in units of 0.00002; the most in nits.
            let meta = DXGI_HDR_METADATA_HDR10 {
                RedPrimary: [35400, 14600],
                GreenPrimary: [8500, 39850],
                BluePrimary: [6550, 2300],
                WhitePoint: [15635, 16450],
                MaxMasteringLuminance: most as u32,
                MinMasteringLuminance: 1,
                MaxContentLightLevel: most.min(65535.0) as u16,
                MaxFrameAverageLightLevel: full.min(65535.0) as u16,
            };
            // SAFETY: the bytes of a plain C struct, alive for the call.
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    (&raw const meta).cast::<u8>(),
                    size_of::<DXGI_HDR_METADATA_HDR10>(),
                )
            };
            // SAFETY: our live swap chain.
            let _ = unsafe { four.SetHDRMetaData(DXGI_HDR_METADATA_TYPE_HDR10, Some(bytes)) };
        }
        ACTIVE.store(
            want == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
                || want == DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709,
            Ordering::Relaxed,
        );
        tracing::info!(
            color_space = want.0,
            format = format.0,
            plane_color_space = ?plane,
            support,
            frame,
            "swap chain colour space set (VICTORY_HDR=1)"
        );
        *color_space = want;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_is_asked_for_by_1_with_spaces_around_it() {
        for v in ["1", "1 ", " 1", "\t1\r\n"] {
            assert!(asked_on(v), "{v:?} asks for HDR");
        }
        for v in ["", "0", " 0 ", "10", "on"] {
            assert!(!asked_on(v), "{v:?} does not");
        }
    }

    #[test]
    fn the_hdr_scene_is_shown_under_the_interface() {
        // The title with HDR on: its interface (SDR) first, the scene second.
        assert_eq!(plane_order([Some(0), Some(PQ_SPACE)]), [1, 0]);
        assert_eq!(plane_order([None, Some(SCRGB_SPACE)]), [1, 0]);
        // Already in order, both SDR, or nothing known: as given.
        assert_eq!(plane_order([Some(PQ_SPACE), Some(0)]), [0, 1]);
        assert_eq!(plane_order([Some(0), Some(0)]), [0, 1]);
        assert_eq!(plane_order([None, None]), [0, 1]);
        assert_eq!(plane_order([Some(PQ_SPACE), Some(PQ_SPACE)]), [0, 1]);
    }

    #[test]
    fn pq_ends_and_order() {
        assert!(pq_encode(0.0) < 1e-5);
        assert!((pq_encode(10000.0) - 1.0).abs() < 1e-9);
        let mut last = -1.0;
        for n in [0.0, 0.1, 1.0, 80.0, 203.0, 1000.0, 4000.0, 10000.0] {
            let v = pq_encode(n);
            assert!(v > last);
            last = v;
        }
        assert_eq!(pq_encode(f64::NAN), pq_encode(0.0));
        assert_eq!(pq_encode(20000.0), pq_encode(10000.0));
    }

    /// SMPTE ST 2084, table values: nits and the 10-bit full range code.
    #[test]
    fn pq_matches_st_2084() {
        for (nits, code) in [
            (80.0, 497),
            (100.0, 520),
            (203.0, 594),
            (400.0, 668),
            (1000.0, 769),
            (10000.0, 1023),
        ] {
            assert_eq!(
                (pq_encode(nits) * 1023.0).round() as u32,
                code,
                "{nits} nits"
            );
        }
        assert!((pq_encode(100.0) - 0.508078).abs() < 2e-6);
        assert!((pq_encode(1000.0) - 0.751827).abs() < 2e-6);
    }

    #[test]
    fn text_white_is_paper_white_and_black_is_black() {
        let white = pq_word([255, 255, 255], 203.0);
        assert_eq!(white >> 30, 3);
        for channel in [white & 1023, (white >> 10) & 1023, (white >> 20) & 1023] {
            assert_eq!(channel, 594);
        }
        assert_eq!(pq_word([0, 0, 0], 203.0), 3 << 30);
    }

    /// CIE xy of the primaries (red, green, blue) as BT.709 and BT.2020 give
    /// them, and of D65.
    const XY_709: [[f64; 2]; 3] = [[0.64, 0.33], [0.30, 0.60], [0.15, 0.06]];
    const XY_2020: [[f64; 2]; 3] = [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046]];
    const XY_D65: [f64; 2] = [0.3127, 0.3290];

    type M3 = [[f64; 3]; 3];

    fn mul(a: &M3, b: &M3) -> M3 {
        std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
    }

    fn inverse(m: &M3) -> M3 {
        let [[a, b, c], [d, e, f], [g, h, i]] = *m;
        let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
        [
            [
                (e * i - f * h) / det,
                (c * h - b * i) / det,
                (b * f - c * e) / det,
            ],
            [
                (f * g - d * i) / det,
                (a * i - c * g) / det,
                (c * d - a * f) / det,
            ],
            [
                (d * h - e * g) / det,
                (b * g - a * h) / det,
                (a * e - b * d) / det,
            ],
        ]
    }

    /// Linear RGB of the given primaries to CIE XYZ, white at D65 with Y = 1.
    fn to_xyz(primaries: &[[f64; 2]; 3]) -> M3 {
        let xyz = |[x, y]: [f64; 2]| [x / y, 1.0, (1.0 - x - y) / y];
        let columns = primaries.map(xyz);
        let unscaled: M3 = std::array::from_fn(|r| std::array::from_fn(|c| columns[c][r]));
        let white = xyz(XY_D65);
        let inv = inverse(&unscaled);
        let scale: [f64; 3] = std::array::from_fn(|r| (0..3).map(|c| inv[r][c] * white[c]).sum());
        std::array::from_fn(|r| std::array::from_fn(|c| unscaled[r][c] * scale[c]))
    }

    #[test]
    fn the_gamut_matrix_follows_from_the_primaries() {
        let up = mul(&inverse(&to_xyz(&XY_2020)), &to_xyz(&XY_709));
        for (r, (row, want)) in up.iter().zip(&P709_TO_P2020).enumerate() {
            for (c, (got, want)) in row.iter().zip(want).enumerate() {
                assert!(
                    (got - want).abs() < 5e-7,
                    "[{r}][{c}]: {got} against {want}"
                );
            }
            assert!(
                (want.iter().sum::<f64>() - 1.0).abs() < 1e-6,
                "white stays white"
            );
        }
    }

    /// The compose shader carries the matrix's seven digits and the curve's
    /// constants.
    #[cfg(windows)]
    #[test]
    fn the_shader_carries_the_same_numbers() {
        let source = crate::compose::SOURCE;
        for row in P709_TO_P2020.map(|row| row.map(|v| format!("{v:.7}")).join(", ")) {
            assert!(
                source.contains(row.as_str()),
                "compose lost the matrix row {row}"
            );
        }
        for (constant, value) in [
            ("PQ_M1", PQ_M1),
            ("PQ_M2", PQ_M2),
            ("PQ_C1", PQ_C1),
            ("PQ_C2", PQ_C2),
            ("PQ_C3", PQ_C3),
        ] {
            assert!(
                source.contains(&format!("{constant} = {value}")),
                "compose lost {constant} = {value}"
            );
        }
    }
}
