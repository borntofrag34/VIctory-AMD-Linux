//! Samplers as the host describes them, from the console's sampler
//! description (`CreateSamplerX`), which names the hardware's sampler
//! fields. (Immediate samplers in shader code come decoded with the
//! translation.)

use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

/// The fields both forms share.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fields {
    /// Point 0, bilinear 1, anisotropic point 2, anisotropic bilinear 3.
    mag: u32,
    min: u32,
    /// None 0, point 1, linear 2.
    mip: u32,
    /// Plain 0, minimum 1, maximum 2.
    mode: u32,
    /// Host address modes.
    address: [u32; 3],
    anisotropy: u32,
    /// Host comparison function.
    compare: u32,
    min_lod: f32,
    max_lod: f32,
    bias: f32,
    border: [f32; 4],
}

impl Fields {
    /// `aniso_point_mip`: the host filters anisotropically with point mips
    /// (`Host::aniso_point_mip`).
    fn host(&self, aniso_point_mip: bool) -> D3D12_SAMPLER_DESC {
        let linear = |f: u32| u32::from(f == 1 || f == 3);
        let aniso = self.mag >= 2 || self.min >= 2;
        // The console compares when the instruction says so, with the
        // sampler's function; the host needs a comparison sampler for that.
        // A sampler given a real test (less ... greater-or-equal) is one;
        // never, always and none are plain samplers.
        const LESS: u32 = 2;
        const GREATER_EQUAL: u32 = 7;
        let compares = (LESS..=GREATER_EQUAL).contains(&self.compare);
        let reduction = match self.mode {
            1 => 2,
            2 => 3,
            _ => u32::from(compares),
        };
        let filter = if aniso {
            // Anisotropic with point mips where the host has it, as for
            // static samplers (`victory_shader::emit::StaticSampler`);
            // else with linear mips, the nearest (trustno1-coder/VIctory-NVIDIA
            // PR 656, from Marvisak 2031).
            0x54 | u32::from(self.mip == 2 || !aniso_point_mip)
        } else {
            linear(self.min) << 4 | linear(self.mag) << 2 | u32::from(self.mip == 2)
        };
        let min_lod = finite_lod(self.min_lod, 0.0);
        // Without a mip filter the console clamps sampling to `min_lod`.
        let max_lod = if self.mip == 0 {
            min_lod
        } else {
            finite_lod(self.max_lod, min_lod).max(min_lod)
        };
        D3D12_SAMPLER_DESC {
            Filter: D3D12_FILTER((reduction << 7 | filter) as i32),
            AddressU: address_mode(self.address[0]),
            AddressV: address_mode(self.address[1]),
            AddressW: address_mode(self.address[2]),
            MipLODBias: if self.bias.is_nan() {
                0.0
            } else {
                self.bias
                    .clamp(D3D12_MIP_LOD_BIAS_MIN, D3D12_MIP_LOD_BIAS_MAX)
            },
            MaxAnisotropy: if aniso {
                self.anisotropy.clamp(1, 16)
            } else {
                1
            },
            ComparisonFunc: if reduction == 1 {
                D3D12_COMPARISON_FUNC(self.compare as i32)
            } else {
                D3D12_COMPARISON_FUNC_NEVER
            },
            BorderColor: border_color(self.border),
            MinLOD: min_lod,
            MaxLOD: max_lod,
        }
    }
}

/// The host takes border colour components from 0 to 1: each is clamped
/// there, a NaN giving 0 (ka1qux/clancy-larp `d6e5fa8b`). The first border
/// that changes is said once, with the title's values.
fn border_color(border: [f32; 4]) -> [f32; 4] {
    let clamped = border.map(|c| {
        if c.is_nan() {
            0.0
        } else {
            c.clamp(D3D12_MIN_BORDER_COLOR_COMPONENT, D3D12_MAX_BORDER_COLOR_COMPONENT)
        }
    });
    if clamped.map(f32::to_bits) != border.map(f32::to_bits) {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::info!(?border, ?clamped, "samplers: a border colour outside 0..1 brought into it (said once)");
        });
    }
    clamped
}

/// Maps a console address mode (`1..=5`) to host D3D12, falling back to `CLAMP`.
fn address_mode(mode: u32) -> D3D12_TEXTURE_ADDRESS_MODE {
    match mode {
        1..=5 => D3D12_TEXTURE_ADDRESS_MODE(mode as i32),
        _ => D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
    }
}

/// Sanitizes an LOD bound for D3D12, substituting `fallback` for `NaN` and clamping infinities.
fn finite_lod(value: f32, fallback: f32) -> f32 {
    if value.is_nan() {
        fallback
    } else {
        value.clamp(-D3D12_FLOAT32_MAX, D3D12_FLOAT32_MAX)
    }
}

/// The host's level bias for the console description's two, its LOD bias
/// (word 11) and its secondary LOD bias (word 12): their sum, within what
/// the host takes.
///
/// The console's sampler has both, `LOD_BIAS` (signed 5.8) and
/// `LOD_BIAS_SEC` (signed 1.4), each added to the computed level; the
/// second holds no more than -2 to 1.9375, so a larger one stops there as
/// the hardware's field does. A word that is no number is no bias. The
/// title puts its upscaler's bias in the second (larp-amd: -1.58 at two
/// thirds, -2 at half); left out, textures are sampled as the render size
/// would sample them, not the output's. From iceboerg00/larp-amd 4.7
/// (5414ec2a, `crates/larp-gpu/src/sampler.rs`, `LARP_SECONDARY_BIAS`),
/// itself from SousaTrashBin/larp 6827d49.
fn level_bias(first: f32, second: f32) -> f32 {
    /// `LOD_BIAS_SEC`'s range: six bits, four of them fraction.
    const SECOND: (f32, f32) = (-2.0, 31.0 / 16.0);
    let number = |v: f32| if v.is_finite() { v } else { 0.0 };
    let sum = number(first) + number(second).clamp(SECOND.0, SECOND.1);
    sum.clamp(D3D12_MIP_LOD_BIAS_MIN, D3D12_MIP_LOD_BIAS_MAX)
}

/// `VICTORY_SECONDARY_BIAS=1`: the title's secondary LOD bias (word 12)
/// added to its LOD bias (word 11), [`level_bias`]; off by default: word
/// 11 alone, as before (it changes the picture: to be judged by eye). Read
/// once: host samplers are made from the title's words when their views
/// are, so turning it while the title runs would leave the samplers made
/// before as they were.
fn secondary_bias_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_SECONDARY_BIAS");
        if on {
            tracing::info!(
                "samplers: the title's secondary level bias (word 12) added to its level bias \
                 (VICTORY_SECONDARY_BIAS=1)"
            );
        }
        on
    })
}

/// Says each new pair of the title's two level biases (the first 16) with
/// what the host takes for them: the upscaler's is the second. Said with
/// the switch off too, where the host takes the first alone.
fn note_bias(first: f32, second: f32, host: f32) {
    static SEEN: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());
    let key = (first.to_bits(), second.to_bits());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() < 16 && !seen.contains(&key) {
        seen.push(key);
        tracing::info!(
            first,
            second,
            host,
            secondary = secondary_bias_on(),
            "samplers: the title's level biases (its upscaler's is the second; VICTORY_SECONDARY_BIAS=1 adds it)"
        );
    }
}

/// The level bias of a console description as [`Fields`] takes it: words
/// 11 and 12 summed with `VICTORY_SECONDARY_BIAS=1`, else word 11 (the
/// host bounds applied in [`Fields::host`]).
fn title_bias(words: &[u32; 27], secondary: bool) -> f32 {
    let (first, second) = (f32::from_bits(words[11]), f32::from_bits(words[12]));
    if secondary {
        level_bias(first, second)
    } else {
        first
    }
}

/// The console's sampler description (27 words): flags, magnification,
/// minification, mip and depth filters, filter mode, three address modes,
/// minimum and maximum LOD, LOD bias, secondary bias, anisotropy, its bias
/// and threshold, comparison, border color, then tuning words.
/// `aniso_point_mip`: as `Host::aniso_point_mip` says.
pub(crate) fn console(words: &[u32; 27], aniso_point_mip: bool) -> D3D12_SAMPLER_DESC {
    let desc = described(words, aniso_point_mip, secondary_bias_on());
    note_bias(f32::from_bits(words[11]), f32::from_bits(words[12]), desc.MipLODBias);
    desc
}

/// [`console`], the secondary bias added if `secondary`.
fn described(words: &[u32; 27], aniso_point_mip: bool, secondary: bool) -> D3D12_SAMPLER_DESC {
    let f = |i: usize| f32::from_bits(words[i]);
    Fields {
        mag: words[1],
        min: words[2],
        mip: words[3],
        mode: words[5],
        address: [words[6], words[7], words[8]],
        min_lod: f(9),
        max_lod: f(10),
        bias: title_bias(words, secondary),
        anisotropy: words[13],
        compare: words[16],
        border: [f(17), f(18), f(19), f(20)],
    }
    .host(aniso_point_mip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_descriptions_decode() {
        let mut w = [0u32; 27];
        w[1] = 1; // bilinear magnification
        w[2] = 0; // point minification
        w[3] = 2; // linear mips
        w[6..9].copy_from_slice(&[3, 3, 3]);
        w[10] = 1000.0f32.to_bits();
        let d = console(&w, true);
        assert_eq!(d.Filter.0, 0x5, "min point, mag and mip linear");
        assert_eq!(d.AddressW, D3D12_TEXTURE_ADDRESS_MODE_CLAMP);
        assert_eq!(d.MaxLOD, 1000.0);
        // A less-or-equal test makes a comparison sampler; never does not.
        w[16] = 4;
        assert_eq!(console(&w, true).Filter.0, 0x85);
        assert_eq!(console(&w, true).ComparisonFunc, D3D12_COMPARISON_FUNC_LESS_EQUAL);
        w[16] = 1;
        assert_eq!(console(&w, true).Filter.0, 0x5);
    }

    /// Border colour components come out within 0..1, a NaN as 0.
    #[test]
    fn border_colours_are_clamped_to_what_the_host_takes() {
        let mut w = [0u32; 27];
        for (i, c) in [2.0f32, -1.0, f32::NAN, 0.5].into_iter().enumerate() {
            w[17 + i] = c.to_bits();
        }
        assert_eq!(console(&w, true).BorderColor, [1.0, 0.0, 0.0, 0.5]);
        w[17..21].copy_from_slice(&[0.25f32, 1.0, 0.0, 0.75].map(f32::to_bits));
        assert_eq!(console(&w, true).BorderColor, [0.25, 1.0, 0.0, 0.75], "within 0..1: as given");
    }

    /// Anisotropic samplers keep their mip filter: point mips where the
    /// host has anisotropic point-mip filtering (as static samplers do),
    /// linear mips where it has not; comparison and min/max reduction
    /// stay.
    #[test]
    fn anisotropic_samplers_keep_point_mips_where_the_host_can() {
        let mut w = [0u32; 27];
        w[1] = 3; // anisotropic bilinear magnification
        w[2] = 3; // and minification
        w[13] = 8;
        for (mip, supported, filter) in [
            (1, true, 0x54),
            (1, false, 0x55),
            (2, true, 0x55),
            (2, false, 0x55),
            (0, true, 0x54),
        ] {
            w[3] = mip;
            let d = console(&w, supported);
            assert_eq!(d.Filter.0, filter, "mip filter {mip}, point-mip support {supported}");
            assert_eq!(d.MaxAnisotropy, 8);
        }
        w[3] = 1;
        w[16] = 4; // less or equal: a comparison sampler
        assert_eq!(console(&w, true).Filter.0, 0xd4);
        assert_eq!(console(&w, false).Filter.0, 0xd5);
        w[16] = 0;
        w[5] = 2; // maximum reduction
        assert_eq!(console(&w, true).Filter.0, 0x1d4);
        assert_eq!(console(&w, false).Filter.0, 0x1d5);
        w[5] = 1; // minimum reduction
        assert_eq!(console(&w, true).Filter.0, 0x154);
        assert_eq!(console(&w, false).Filter.0, 0x155);
    }

    /// The host takes the anisotropic samplers it says it can filter: a
    /// point-mip one where it has the feature, made in a sampler heap of
    /// ours, leaves the device as it was. It says which it made (a run
    /// without a device says it was skipped).
    #[test]
    fn the_host_takes_its_anisotropic_samplers() {
        let Some(host) = crate::host::host() else {
            eprintln!("skipped: no host GPU here");
            return;
        };
        let supported = host.aniso_point_mip();
        let mut w = [0u32; 27];
        (w[1], w[2], w[3], w[13]) = (3, 3, 1, 16);
        let desc = console(&w, supported);
        assert_eq!(desc.Filter.0, if supported { 0x54 } else { 0x55 });
        let heap_desc = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
            NumDescriptors: 1,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
            NodeMask: 0,
        };
        // SAFETY: plain creation; the slot is the heap's first.
        unsafe {
            let heap: ID3D12DescriptorHeap = host.device.CreateDescriptorHeap(&heap_desc).unwrap();
            host.device.CreateSampler(&desc, heap.GetCPUDescriptorHandleForHeapStart());
            assert!(host.device.GetDeviceRemovedReason().is_ok(), "point-mip support {supported}");
        }
        eprintln!("made an anisotropic sampler, filter {:#x}", desc.Filter.0);
    }

    #[test]
    fn mip_none_clamps_to_min_lod_and_inverted_lod_range_clamps() {
        let mut w = [0u32; 27];
        w[3] = 0; // mip none
        w[9] = 3.0f32.to_bits();
        w[10] = 8.0f32.to_bits();
        let d = console(&w, true);
        assert_eq!((d.MinLOD, d.MaxLOD), (3.0, 3.0));

        w[9] = f32::NAN.to_bits();
        w[10] = 8.0f32.to_bits();
        let d = console(&w, true);
        assert_eq!((d.MinLOD, d.MaxLOD), (0.0, 0.0));

        w[9] = f32::INFINITY.to_bits();
        w[10] = 8.0f32.to_bits();
        let d = console(&w, true);
        assert_eq!((d.MinLOD, d.MaxLOD), (D3D12_FLOAT32_MAX, D3D12_FLOAT32_MAX));

        w[3] = 2; // linear mips
        w[9] = 4.0f32.to_bits();
        w[10] = 1.0f32.to_bits();
        let d = console(&w, true);
        assert_eq!((d.MinLOD, d.MaxLOD), (4.0, 4.0));

        w[9] = f32::NAN.to_bits();
        w[10] = f32::INFINITY.to_bits();
        let d = console(&w, true);
        assert_eq!((d.MinLOD, d.MaxLOD), (0.0, D3D12_FLOAT32_MAX));

        w[9] = 2.5f32.to_bits();
        w[10] = f32::NAN.to_bits();
        let d = console(&w, true);
        assert_eq!((d.MinLOD, d.MaxLOD), (2.5, 2.5));

        w[9] = f32::NEG_INFINITY.to_bits();
        w[10] = f32::NEG_INFINITY.to_bits();
        let d = console(&w, true);
        assert_eq!(
            (d.MinLOD, d.MaxLOD),
            (-D3D12_FLOAT32_MAX, -D3D12_FLOAT32_MAX)
        );
    }

    /// A console description with these two bias words, linear mips and a
    /// level range.
    fn biased(first: f32, second: f32) -> [u32; 27] {
        let mut w = [0u32; 27];
        (w[1], w[2], w[3]) = (1, 1, 2);
        w[10] = 1000.0f32.to_bits();
        w[11] = first.to_bits();
        w[12] = second.to_bits();
        w
    }

    /// With `VICTORY_SECONDARY_BIAS=1` the second word reaches the host
    /// sampler, added to the first (larp-amd's cases); off, the first
    /// alone, as before.
    #[test]
    fn the_secondary_bias_reaches_the_host_sampler_when_asked() {
        let bias = |first, second, on| described(&biased(first, second), true, on).MipLODBias;
        // As the title writes its upscaler's bias: the second word alone.
        assert_eq!(bias(0.0, -2.0, true), -2.0);
        assert_eq!(bias(0.0, -1.585, true), -1.585);
        // None, the first alone, and the two together.
        assert_eq!(bias(0.0, 0.0, true), 0.0);
        assert_eq!(bias(0.5, 0.0, true), 0.5);
        assert_eq!(bias(0.5, -1.5, true), -1.0);
        // Off: the first alone, whatever the second.
        assert_eq!(bias(0.5, -1.5, false), 0.5);
        assert_eq!(bias(0.0, -2.0, false), 0.0);
        assert_eq!(bias(24.0, -2.0, false), D3D12_MIP_LOD_BIAS_MAX);
        // Nothing else of the sampler changes.
        let w = biased(0.5, -1.5);
        let (on, off) = (described(&w, true, true), described(&w, true, false));
        assert_eq!((on.Filter, on.MinLOD, on.MaxLOD), (off.Filter, off.MinLOD, off.MaxLOD));
    }

    #[test]
    fn a_bias_stays_within_what_the_hardware_and_the_host_take() {
        // The second stops at its field's ends.
        assert_eq!(level_bias(0.0, -2.585), -2.0);
        assert_eq!(level_bias(0.0, 3.0), 1.9375);
        // The sum stops at the host's.
        assert_eq!(level_bias(-15.0, -2.0), D3D12_MIP_LOD_BIAS_MIN);
        assert_eq!(level_bias(15.0, 1.0), D3D12_MIP_LOD_BIAS_MAX);
        // A word that is no number is none.
        assert_eq!(level_bias(f32::NAN, -2.0), -2.0);
        assert_eq!(level_bias(0.5, f32::INFINITY), 0.5);
        assert_eq!(title_bias(&biased(0.5, f32::NAN), true), 0.5);
    }

    #[test]
    fn bias_address_and_comparison_stay_in_host_bounds() {
        let mut w = [0u32; 27];
        w[6..9].copy_from_slice(&[0, 6, 3]);
        w[11] = 24.0f32.to_bits();
        w[16] = 99;
        let d = console(&w, true);
        assert_eq!(d.MipLODBias, D3D12_MIP_LOD_BIAS_MAX);
        assert_eq!(
            [d.AddressU, d.AddressV, d.AddressW],
            [D3D12_TEXTURE_ADDRESS_MODE_CLAMP; 3]
        );
        assert_eq!(d.ComparisonFunc, D3D12_COMPARISON_FUNC_NEVER);

        w[11] = (-24.0f32).to_bits();
        w[5] = 1; // minimum reduction
        w[16] = 4; // less-or-equal, ignored when reduction != 1
        let d = console(&w, true);
        assert_eq!(d.MipLODBias, D3D12_MIP_LOD_BIAS_MIN);
        assert_eq!(d.ComparisonFunc, D3D12_COMPARISON_FUNC_NEVER);

        w[11] = f32::NAN.to_bits();
        w[5] = 0; // plain mode, reduction == 1 from compare == 4
        w[6..9].copy_from_slice(&[1, 4, 5]);
        w[16] = 4;
        let d = console(&w, true);
        assert_eq!(d.MipLODBias, 0.0);
        assert_eq!(
            [d.AddressU, d.AddressV, d.AddressW],
            [
                D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                D3D12_TEXTURE_ADDRESS_MODE_BORDER,
                D3D12_TEXTURE_ADDRESS_MODE_MIRROR_ONCE,
            ]
        );
        assert_eq!(d.ComparisonFunc, D3D12_COMPARISON_FUNC_LESS_EQUAL);
    }
}
