//! Series X SDR 4K profiles for the title's PC FidelityFX dispatch.
//!
//! `VICTORY_FSR_4K=<preset>` (read in [`FsrPreset::requested`]): `quality`,
//! `balanced`, `performance` or `ultra_performance`, the picture made at 2/3,
//! 1/1.7, half or a third of the output's width and height; `native`, at the output's own size (FidelityFX
//! as anti-aliasing: the SDK's mode 0, the scale the title's method has on
//! Series X). The output is 3840x2160, or the title's mode `VICTORY_OUTPUT`
//! names (`victory_loader::resolution`; `run.rs` applies it with a profile
//! too): 1920x1080 on a monitor of that size, where 3840x2160 makes four
//! times the pixels shown.
use anyhow::{Context, Result, ensure};
use victory_loader::PreparedImage;

pub(super) const RETAIL_BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
const SDR_MODE: u32 = 0x0615_c100;
const STOCK_SDR_MODE: [u8; 16] = [0, 15, 0, 0, 112, 8, 0, 0, 60, 0, 0, 0, 1, 0, 0, 0];

// A scene larger than the console's own (native at a 3840x2160 output)
// stopped before the first frame at the title's own allocation checks: two
// of its render-target memories are sized for the Series X scene, 2560x1440.
// Ported from ReTerryDavis/ReVIctory#474 (arthur-beelen, 8711808e), the
// Series X part (FSR at 4K is Series X only here).

/// The scene the title's render-target memories are sized for on Series X.
const STOCK_SCENE: [u32; 2] = [2560, 1440];

/// The pool the title makes its scene's render targets in at start, one
/// entry of its memory layout table (`.rdata` +0x6186250: a row per
/// console, a total and nine pool sizes in bytes; +0x1e1ced0 copies the
/// console's row, +0x1e1cf60 reserves the pool): the Series X row's entry,
/// 2199 MiB. A larger scene fails the title's check (`int3` at +0x2219650,
/// run 1459: native at 3840x2160, two seconds in).
const RENDER_POOL_AT: u32 = 0x0618_62b8;
const STOCK_RENDER_POOL_MB: u64 = 2199;
/// The largest pool the title's allocator can use: its block records keep
/// offset and size in 32 bits, with 0xFFFFFFFF for a failure (+0x221a620,
/// +0x10ca6d0). With a 4948 MiB pool its 4215 MiB free block read as
/// 119 MiB, and a 500 MiB request failed the check with 733 MiB in use.
const MAX_RENDER_POOL_MB: u64 = 4095;
// Below 4 GiB, in whole blocks of the allocator's 128 KiB.
const _: () = assert!(
    MAX_RENDER_POOL_MB << 20 < 1 << 32 && (MAX_RENDER_POOL_MB << 20).is_multiple_of(0x2_0000)
);

/// `stock` in proportion to the pixels of `scene` against the console's own
/// scene, rounded up. `None` when the scene is no larger than the console's
/// own, which the stock sizes already hold.
fn scaled(stock: u64, scene: [u32; 2]) -> Option<u64> {
    let [w, h] = STOCK_SCENE;
    let pixels = u64::from(scene[0]) * u64::from(scene[1]);
    let stock_pixels = u64::from(w) * u64::from(h);
    (pixels > stock_pixels).then(|| (stock * pixels).div_ceil(stock_pixels))
}

/// The render-target pool, in MiB, a scene of `scene` would want.
fn wanted_pool_mb(scene: [u32; 2]) -> Option<u64> {
    scaled(STOCK_RENDER_POOL_MB, scene)
}

/// [`wanted_pool_mb`], at most [`MAX_RENDER_POOL_MB`].
fn render_pool_mb(scene: [u32; 2]) -> Option<u64> {
    wanted_pool_mb(scene).map(|mb| mb.min(MAX_RENDER_POOL_MB))
}

/// `VICTORY_RENDER_POOL_MB`: whole MiB from the stock size to
/// [`MAX_RENDER_POOL_MB`].
fn parse_render_pool_mb(text: &str) -> Option<u64> {
    let mb = text.trim().parse::<u64>().ok()?;
    (STOCK_RENDER_POOL_MB..=MAX_RENDER_POOL_MB).contains(&mb).then_some(mb)
}

/// The render-target pool this start gives the title:
/// `VICTORY_RENDER_POOL_MB` if set, else the size for `scene`. `None` keeps
/// the stock size.
fn render_pool_for(scene: [u32; 2]) -> Option<u64> {
    if let Ok(text) = std::env::var("VICTORY_RENDER_POOL_MB")
        && !text.trim().is_empty()
    {
        match parse_render_pool_mb(&text) {
            Some(mb) => return (mb != STOCK_RENDER_POOL_MB).then_some(mb),
            None => tracing::warn!(
                value = %text,
                stock_mb = STOCK_RENDER_POOL_MB,
                max_mb = MAX_RENDER_POOL_MB,
                "VICTORY_RENDER_POOL_MB: expected whole MiB from the stock size to the maximum; ignored"
            ),
        }
    }
    if let Some(wanted) = wanted_pool_mb(scene)
        && wanted > MAX_RENDER_POOL_MB
    {
        tracing::warn!(
            wanted_mb = wanted,
            max_mb = MAX_RENDER_POOL_MB,
            scene = ?scene,
            "The scene would want a larger render-target pool than the title's allocator can address; it gets the most it can"
        );
    }
    render_pool_mb(scene)
}

/// Sets the title's render-target pool to `mb` MiB.
fn grow_render_pool(image: &mut PreparedImage, mb: u64) -> Result<()> {
    ensure!(
        *field::<8>(image, RENDER_POOL_AT)? == (STOCK_RENDER_POOL_MB << 20).to_le_bytes(),
        "Unexpected Series X render-target pool size"
    );
    *field::<8>(image, RENDER_POOL_AT)? = (mb << 20).to_le_bytes();
    tracing::info!(
        stock_mb = STOCK_RENDER_POOL_MB,
        mb,
        "Sized the title's render-target pool for the scene"
    );
    Ok(())
}

/// The physical pages the title places each frame's render targets in,
/// group by group over the same pages: +0x2473e20 checks a group's size
/// against their count (`int3` at +0x2473e88). The count is an immediate of
/// +0x1d488a0, in 64 KiB pages (Series X: 0x2c60, 710 MiB); +0x5eb2780
/// allocates them with `XMemAllocatePhysicalPages` into a page-number array
/// at +0x75eaee0 with room for [`ALIAS_ARRAY_PAGES`] (the next object starts
/// 0x20000 bytes on). Native at 4K asked for a 1293 MiB group.
const ALIAS_COUNT_AT: u32 = 0x01d4_88b2;
const STOCK_ALIAS_PAGES: u32 = 0x2c60;
const ALIAS_ARRAY: u32 = 0x075e_aee0;
const ALIAS_ARRAY_PAGES: u32 = 0x4000;
/// The displacements of the four `lea` instructions that take the array's
/// address, its only references.
const ALIAS_ARRAY_LEAS: [u32; 4] = [0x0247_3fa4, 0x0247_407c, 0x0247_40ef, 0x05eb_2790];
/// +0x1d488a0 turns the count into bytes in 32 bits.
const MAX_ALIAS_PAGES: u32 = 0xfff0;

/// The aliasing pages for a scene of `scene`; `None` keeps the stock count.
fn alias_pages(scene: [u32; 2]) -> Option<u32> {
    scaled(u64::from(STOCK_ALIAS_PAGES), scene).map(|pages| pages.min(u64::from(MAX_ALIAS_PAGES)) as u32)
}

/// Gives the title `pages` aliasing pages, with a page-number array of its
/// own past the image's sections when the title's holds too few.
fn grow_alias_pool(image: &mut PreparedImage, pages: u32) -> Result<()> {
    ensure!(
        *field::<4>(image, ALIAS_COUNT_AT)? == STOCK_ALIAS_PAGES.to_le_bytes(),
        "Unexpected Series X aliasing page count"
    );
    for at in ALIAS_ARRAY_LEAS {
        ensure!(
            lea_target(image, at)? == ALIAS_ARRAY,
            "Unexpected aliasing page array reference at {at:#x}"
        );
    }
    let array = if pages > ALIAS_ARRAY_PAGES {
        let array = add_zeroed_section(image, *b".vpages\0", pages * 8)?;
        for at in ALIAS_ARRAY_LEAS {
            *field::<4>(image, at)? = (array.wrapping_sub(at + 4) as i32).to_le_bytes();
        }
        array
    } else {
        ALIAS_ARRAY
    };
    *field::<4>(image, ALIAS_COUNT_AT)? = pages.to_le_bytes();
    tracing::info!(
        stock_mb = STOCK_ALIAS_PAGES >> 4,
        mb = pages >> 4,
        array = format_args!("{array:#x}"),
        "Sized the title's aliasing render-target pages for the scene"
    );
    Ok(())
}

/// Where the RIP-relative operand whose displacement is at `at` points
/// (the displacement ends the instruction).
fn lea_target(image: &mut PreparedImage, at: u32) -> Result<u32> {
    let displacement = i32::from_le_bytes(*field::<4>(image, at)?);
    Ok((at + 4).wrapping_add_signed(displacement))
}

/// Appends a zero-filled, writable section of `size` bytes to the image's
/// headers (the loader maps it, the file holds none of it); its RVA.
fn add_zeroed_section(image: &mut PreparedImage, name: [u8; 8], size: u32) -> Result<u32> {
    let bytes = &mut image.bytes;
    let u16_at = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
    let u32_at = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    let pe = u32_at(bytes, 0x3c) as usize;
    ensure!(bytes.get(pe..pe + 4) == Some(b"PE\0\0"), "No PE header");
    let count = u16_at(bytes, pe + 6);
    let optional = pe + 24;
    ensure!(u16_at(bytes, optional) == 0x20b, "Not a PE32+ image");
    let section_alignment = u32_at(bytes, optional + 32);
    let size_of_image = u32_at(bytes, optional + 56);
    let size_of_headers = u32_at(bytes, optional + 60) as usize;
    let header = optional + usize::from(u16_at(bytes, pe + 20)) + 40 * usize::from(count);
    ensure!(
        header + 40 <= size_of_headers && bytes[header..header + 40].iter().all(|&b| b == 0),
        "No room for another section header"
    );
    ensure!(size_of_image.is_multiple_of(section_alignment), "Unaligned image size");
    let rva = size_of_image;
    let mut section = [0u8; 40];
    section[..8].copy_from_slice(&name);
    section[8..12].copy_from_slice(&size.to_le_bytes());
    section[12..16].copy_from_slice(&rva.to_le_bytes());
    // Uninitialized data, readable and writable.
    section[36..40].copy_from_slice(&0xc000_0080u32.to_le_bytes());
    bytes[header..header + 40].copy_from_slice(&section);
    bytes[pe + 6..pe + 8].copy_from_slice(&(count + 1).to_le_bytes());
    let end = rva + size.next_multiple_of(section_alignment);
    bytes[optional + 56..optional + 60].copy_from_slice(&end.to_le_bytes());
    Ok(rva)
}

/// Sizes the title's render-target memories for the scene `scene` it draws
/// (after [`prepare_fsr_4k`]): nothing for a scene no larger than the
/// console's own (every preset at a 2560x1440 output or smaller, quality
/// and below at 3840x2160).
pub(super) fn size_render_memory(image: &mut PreparedImage, scene: [u32; 2]) -> Result<()> {
    if let Some(mb) = render_pool_for(scene) {
        grow_render_pool(image, mb)?;
    }
    if let Some(pages) = alias_pages(scene) {
        grow_alias_pool(image, pages)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FsrPreset {
    Native,
    Quality,
    Balanced,
    Performance,
    UltraPerformance,
}

impl FsrPreset {
    pub(super) fn requested() -> Result<Option<Self>> {
        match std::env::var("VICTORY_FSR_4K") {
            Err(std::env::VarError::NotPresent) => Ok(None),
            Ok(name) if name == "0" => Ok(None),
            Ok(name) => Self::from_name(&name.trim().to_ascii_lowercase())
                .map(Some)
                .with_context(|| {
                    format!("VICTORY_FSR_4K={name}: expected native, quality, balanced, performance, ultra_performance or 0")
                }),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name {
            "native" => Some(Self::Native),
            "quality" => Some(Self::Quality),
            "balanced" => Some(Self::Balanced),
            "performance" => Some(Self::Performance),
            "ultra_performance" => Some(Self::UltraPerformance),
            _ => None,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Quality => "quality",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
            Self::UltraPerformance => "ultra_performance",
        }
    }

    // AMD SDK FFX_UPSCALE_QUALITY_MODE values and ratios.
    pub(super) fn mode(self) -> u8 {
        match self {
            Self::Native => 0,
            Self::Quality => 1,
            Self::Balanced => 2,
            Self::Performance => 3,
            Self::UltraPerformance => 4,
        }
    }

    pub(super) fn render_scale(self) -> f32 {
        match self {
            Self::Native => 1.0,
            Self::Quality => 2.0 / 3.0,
            Self::Balanced => 1.0 / 1.7,
            Self::Performance => 0.5,
            Self::UltraPerformance => 1.0 / 3.0,
        }
    }

    /// The size the picture is made at for `output`, as the title's method
    /// works it out (single precision, cut off).
    pub(super) fn render_size(self, output: [u32; 2]) -> [u32; 2] {
        output.map(|size| (size as f32 * self.render_scale()) as u32)
    }
}

/// `output`: the size the title puts out (3840x2160 unless `VICTORY_OUTPUT`
/// names another of its modes); only said in the log here, the title's
/// method scales whatever output it is given.
pub(super) fn prepare_fsr_4k(image: &mut PreparedImage, preset: FsrPreset, output: [u32; 2]) -> Result<()> {
    ensure!(
        image.original_hash.to_hex().as_str() == RETAIL_BUILD,
        "FSR at 4K is unavailable for this retail game build"
    );
    ensure!(
        *field::<16>(image, SDR_MODE)? == STOCK_SDR_MODE,
        "Unexpected Series X SDR mode"
    );
    ensure!(
        *field::<4>(image, 0x0615_d95c)? == (2.0f32 / 3.0).to_le_bytes(),
        "Unexpected Series X FSR scene scale"
    );
    ensure!(
        *field::<8>(image, 0x007e_9421)? == [0xb8, 6, 0, 0, 0, 0x0f, 0x45, 0xc1],
        "Unexpected Series X temporal renderer selection"
    );
    ensure!(
        *field::<14>(image, 0x028e_f69a)?
            == [
                0x0f, 0xb6, 0xc0, 0x41, 0x89, 0x86, 0x90, 0, 0, 0, 0x84, 0xc0, 0x75, 0x0a
            ],
        "Unexpected Series X FSR render size selection"
    );
    const NATIVE_LOAD: u32 = 0x028e_f6a8;
    const QUALITY_LOAD: u32 = 0x028e_f6b2;
    if preset != FsrPreset::Quality {
        ensure!(
            *field::<10>(image, NATIVE_LOAD)?
                == [0xc5, 0xfa, 0x10, 0x05, 0x28, 0x78, 0x6d, 0x03, 0xeb, 0x08]
                && *field::<8>(image, QUALITY_LOAD)?
                    == [0xc5, 0xfa, 0x10, 0x05, 0xa2, 0xe2, 0x86, 0x03],
            "Unexpected Series X FSR scale instructions"
        );
    }
    // The original selector has already run its capability check. An
    // explicit FSR session uses renderer 7 every time it queries this.
    *field::<8>(image, 0x007e_9421)? = [0xb8, 7, 0, 0, 0, 0x90, 0x90, 0x90];
    // Record the SDK mode and jump to the scaled-scene branch.
    *field::<14>(image, 0x028e_f69a)? = [
        0xb8,
        preset.mode(),
        0,
        0,
        0,
        0x41,
        0x89,
        0x86,
        0x90,
        0,
        0,
        0,
        0xeb,
        0x0a,
    ];
    if preset != FsrPreset::Quality {
        // The jump makes the native-scale instruction unreachable. Reuse
        // its RIP operand bytes for a private literal, leaving the constants
        // used by other passes unchanged.
        let local_scale = NATIVE_LOAD + 4;
        *field::<4>(image, local_scale)? = preset.render_scale().to_le_bytes();
        let displacement = local_scale as i32 - (QUALITY_LOAD as i32 + 8);
        *field::<4>(image, QUALITY_LOAD + 4)? = displacement.to_le_bytes();
    }
    tracing::info!(
        renderer = 7,
        preset = preset.name(),
        quality = preset.mode(),
        expected_render = ?preset.render_size(output),
        ?output,
        "Selected Series X FSR with the stock 4K frontend"
    );
    Ok(())
}

fn field<const N: usize>(image: &mut PreparedImage, rva: u32) -> Result<&mut [u8; N]> {
    let offset = image
        .info
        .rva_to_file_offset(rva)
        .context("Display profile field missing")? as usize;
    image
        .bytes
        .get_mut(offset..offset + N)
        .context("Incomplete display profile field")?
        .try_into()
        .context("Invalid display profile field length")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fsr_presets_leave_the_stock_scanout_and_settings_viewport() {
        let Some(path) = std::env::var_os("VICTORY_DISPLAY_PROFILE_TEST_IMAGE") else {
            return;
        };
        let bytes = std::fs::read(path).unwrap();
        for (preset, size) in [
            (FsrPreset::Native, [3840, 2160]),
            (FsrPreset::Quality, [2560, 1440]),
            (FsrPreset::Balanced, [2258, 1270]),
            (FsrPreset::Performance, [1920, 1080]),
            (FsrPreset::UltraPerformance, [1280, 720]),
        ] {
            let mut image = victory_loader::prepare(&bytes).unwrap();
            let scanout = *field::<5>(&mut image, 0x0247_ad4a).unwrap();
            let settings = *field::<8>(&mut image, 0x0580_48d4).unwrap();
            prepare_fsr_4k(&mut image, preset, [3840, 2160]).unwrap();
            assert_eq!(*field::<16>(&mut image, SDR_MODE).unwrap(), STOCK_SDR_MODE);
            assert_eq!(*field::<5>(&mut image, 0x0247_ad4a).unwrap(), scanout);
            assert_eq!(*field::<8>(&mut image, 0x0580_48d4).unwrap(), settings);
            assert_eq!(
                *field::<4>(&mut image, 0x007e_9422).unwrap(),
                7u32.to_le_bytes()
            );
            assert_eq!(
                *field::<4>(&mut image, 0x028e_f69b).unwrap(),
                u32::from(preset.mode()).to_le_bytes()
            );
            assert_eq!(preset.render_size([3840, 2160]), size);
            let disp = i32::from_le_bytes(*field::<4>(&mut image, 0x028e_f6b6).unwrap());
            let reference = 0x028e_f6ba_u32.wrapping_add_signed(disp);
            let scale = f32::from_le_bytes(*field::<4>(&mut image, reference).unwrap());
            assert_eq!([3840.0, 2160.0].map(|w| (w * scale) as u32), size);
            // Only the scenes larger than the console's get a larger pool.
            let mut grown = image.clone();
            assert_eq!(
                *field::<8>(&mut grown, RENDER_POOL_AT).unwrap(),
                (STOCK_RENDER_POOL_MB << 20).to_le_bytes()
            );
            let mb = render_pool_mb(size);
            if let Some(mb) = mb {
                grow_render_pool(&mut grown, mb).unwrap();
            }
            assert_eq!(
                *field::<8>(&mut grown, RENDER_POOL_AT).unwrap(),
                (mb.unwrap_or(STOCK_RENDER_POOL_MB) << 20).to_le_bytes()
            );
            if let Some(mb) = mb {
                assert!(grow_render_pool(&mut grown, mb).is_err());
            }
            aliasing_pages_fit_the_scene(&image, size);
        }
    }

    /// `grow_alias_pool` on a copy of `image`: the count, the array the four
    /// `lea`s take, and a PE that still parses, with the new section last.
    fn aliasing_pages_fit_the_scene(image: &PreparedImage, scene: [u32; 2]) {
        let mut image = image.clone();
        let sections = victory_pe::ImageInfo::parse(&image.bytes).unwrap().sections.len();
        let Some(pages) = alias_pages(scene) else {
            return;
        };
        grow_alias_pool(&mut image, pages).unwrap();
        assert_eq!(*field::<4>(&mut image, ALIAS_COUNT_AT).unwrap(), pages.to_le_bytes());
        let parsed = victory_pe::ImageInfo::parse(&image.bytes).unwrap();
        let targets = ALIAS_ARRAY_LEAS.map(|at| lea_target(&mut image, at).unwrap());
        if pages > ALIAS_ARRAY_PAGES {
            assert_eq!(parsed.sections.len(), sections + 1);
            let added = parsed.sections.last().unwrap();
            assert_eq!(added.name, ".vpages");
            assert_eq!(added.rva, image.info.size_of_image);
            assert_eq!(added.virtual_size, pages * 8);
            assert_eq!(added.file_size, 0);
            assert_eq!(added.characteristics, 0xc000_0080);
            assert_eq!(parsed.size_of_image, added.rva + (pages * 8).next_multiple_of(0x1000));
            assert_eq!(targets, [added.rva; 4]);
        } else {
            assert_eq!(parsed.sections.len(), sections);
            assert_eq!(targets, [ALIAS_ARRAY; 4]);
        }
        // Once only: the count is no longer the stock one.
        assert!(grow_alias_pool(&mut image, pages).is_err());
    }

    #[test]
    fn render_pool_follows_the_scene_pixels() {
        let native = FsrPreset::Native.render_size([3840, 2160]);
        // The console's own scene and smaller ones keep the stock pool.
        assert_eq!(render_pool_mb(FsrPreset::Quality.render_size([3840, 2160])), None);
        assert_eq!(render_pool_mb(FsrPreset::Balanced.render_size([3840, 2160])), None);
        assert_eq!(render_pool_mb(FsrPreset::Native.render_size([2560, 1440])), None);
        assert_eq!(render_pool_mb(FsrPreset::Native.render_size([1920, 1080])), None);
        // Native at 4K: 2.25 times the pixels would want 4948 MiB, past what
        // the title's 32-bit offsets reach.
        assert_eq!(wanted_pool_mb(native), Some(4948));
        assert_eq!(render_pool_mb(native), Some(4095));
        // Quality at 5120x2160 draws 3413x1440.
        let wide = FsrPreset::Quality.render_size([5120, 2160]);
        assert_eq!(wide, [3413, 1440]);
        assert_eq!(render_pool_mb(wide), Some((2199u64 * 3413 * 1440).div_ceil(2560 * 1440)));
    }

    #[test]
    fn render_pool_override_is_whole_mib_from_stock_to_the_maximum() {
        assert_eq!(parse_render_pool_mb("3072"), Some(3072));
        assert_eq!(parse_render_pool_mb(" 3584 "), Some(3584));
        assert_eq!(parse_render_pool_mb("2199"), Some(2199));
        assert_eq!(parse_render_pool_mb("4095"), Some(4095));
        assert_eq!(parse_render_pool_mb("2198"), None);
        assert_eq!(parse_render_pool_mb("4096"), None);
        assert_eq!(parse_render_pool_mb("4948"), None);
        assert_eq!(parse_render_pool_mb("4.5"), None);
        assert_eq!(parse_render_pool_mb("big"), None);
    }

    #[test]
    fn aliasing_pages_follow_the_scene_pixels() {
        let native = FsrPreset::Native.render_size([3840, 2160]);
        assert_eq!(alias_pages(FsrPreset::Quality.render_size([3840, 2160])), None);
        // Native at 4K: 2.25 times 710 MiB, past the title's array of 1 GiB.
        assert_eq!(alias_pages(native), Some(25_560));
        const { assert!(25_560 > ALIAS_ARRAY_PAGES) };
        // The group that stopped native at 4K: 0x50d40000 bytes.
        assert!(u64::from(alias_pages(native).unwrap()) << 16 >= 0x50d4_0000);
        // Never past what +0x1d488a0 turns into bytes in 32 bits.
        assert_eq!(alias_pages([7680, 4320]), Some(MAX_ALIAS_PAGES));
        const { assert!((MAX_ALIAS_PAGES as u64) << 16 < 1 << 32) };
    }

    #[test]
    fn a_preset_scales_the_output_it_is_given() {
        for (preset, size) in [
            (FsrPreset::Native, [1920, 1080]),
            (FsrPreset::Quality, [1280, 720]),
            (FsrPreset::Balanced, [1129, 635]),
            (FsrPreset::Performance, [960, 540]),
            (FsrPreset::UltraPerformance, [640, 360]),
        ] {
            assert_eq!(preset.render_size([1920, 1080]), size);
            assert_eq!(FsrPreset::from_name(preset.name()), Some(preset));
        }
        assert_eq!(FsrPreset::Quality.render_size([3840, 2160]), [2560, 1440]);
        assert_eq!(FsrPreset::from_name("ultra"), None);
    }
}
