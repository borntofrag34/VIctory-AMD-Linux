//! A blur of the sun's shadow mask that respects depth (issue #114).
//!
//! The title's cascade passes (`cascadeshadows_rendering:CS_ShadowRenderTiled*`,
//! dispatched indirectly, one a kind of tile) write the sun's shadow for
//! every pixel into an R8 mask: three taps of comparison filtering on a disc
//! the blue noise and the frame number turn, one noisy estimate a pixel. No
//! spatial filter follows (the title's `CS_DenoiseShadowMask*` runs for
//! another shadow); the lighting reads the mask as it is and the temporal
//! upscaler is left to smooth it. Standing still it does; driving, its history
//! is thrown away where the shadow moves over the road, and the edges of the
//! shadows of cars, poles and wires show as grain and steps.
//!
//! `VICTORY_SHADOW_MASK_BLUR=<radius>[,<tolerance>]` (off unless set; `1`:
//! radius 1, `3,0.05` what was tried; unset or `0`: the title's mask): after the last of those passes (at the frame's
//! `shadowmask:CS_SetShadowMaskIndirectArgs`, a plain dispatch that follows
//! them in the same list), two passes of ours blur the mask across, then
//! down, over `radius` pixels each way, with a tent, leaving out a tap whose
//! distance differs from the pixel's by more than `tolerance` (relative) a
//! pixel of offset: a shadow does not run from a pole onto the road behind
//! it. Under `VICTORY_AB` naming `VICTORY_SHADOW_MASK_BLUR`, on (radius 3
//! unless set) in the phases that have it on.
//!
//! Parked (issue #114, 2026-12-07): driving by turns with and without it
//! (runs 1072-1073), Carlos saw no difference; 73.0 -> 71.9 fps.

use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

use crate::host::{HostList, host};

/// The program's part, by its name in the container.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Role {
    /// Writes the sun's mask (a `CS_ShadowRenderTiled*` of the cascades).
    Writes,
    /// Follows the last of those (`CS_SetShadowMaskIndirectArgs`).
    After,
}

pub(crate) fn role(container: &[u8]) -> Option<Role> {
    let has = |name: &[u8]| container.windows(name.len()).any(|w| w == name);
    let role = if has(b"CS_ShadowRenderTiled") {
        Some(Role::Writes)
    } else if has(b"CS_SetShadowMaskIndirectArgs") {
        Some(Role::After)
    } else {
        None
    };
    if let Some(role) = role {
        tracing::debug!(
            ?role,
            "a program of the sun's shadow mask (VICTORY_SHADOW_MASK_BLUR)"
        );
    }
    role
}

/// Where the writers read the mask (an unordered-access view) and the
/// scene's depth: root parameter and place in its table, in dwords (every
/// `CS_ShadowRenderTiled*` the same: 2016 and 800 bytes into the table).
pub(crate) const MASK: (u8, u32) = (0, 504);
pub(crate) const DEPTH: (u8, u32) = (0, 200);

#[derive(Clone, Copy, PartialEq, Debug)]
struct Set {
    radius: u32,
    tolerance: f32,
}

/// What a phase of `VICTORY_AB` that has the blur on uses when the variable
/// does not say.
const DEFAULT: Set = Set {
    radius: 3,
    tolerance: 0.05,
};

fn parse(text: &str) -> Option<Set> {
    let text = text.trim();
    let mut parts = text.split(',').map(str::trim);
    let radius = parts.next()?.parse::<u32>().ok()?.min(8);
    let tolerance = match parts.next() {
        Some(t) => t.parse::<f32>().ok().filter(|t| *t > 0.0)?,
        None => 0.05,
    };
    (radius > 0).then_some(Set { radius, tolerance })
}

fn set() -> Option<Set> {
    static SET: OnceLock<Option<Set>> = OnceLock::new();
    let set = *SET.get_or_init(|| {
        let text = std::env::var("VICTORY_SHADOW_MASK_BLUR").unwrap_or_default();
        let set = parse(&text);
        if set.is_none() && !text.trim().is_empty() && text.trim() != "0" {
            tracing::warn!(
                text,
                "VICTORY_SHADOW_MASK_BLUR not understood: the title's mask"
            );
        }
        set
    });
    match crate::ab::pick("VICTORY_SHADOW_MASK_BLUR") {
        Some(true) => set.or(Some(DEFAULT)),
        Some(false) => None,
        None => set,
    }
}

/// Whether the blur is asked for now.
pub(crate) fn on() -> bool {
    set().is_some()
}

/// The mask and the depth, as the list's view heap holds them.
#[derive(Clone, Copy)]
pub(crate) struct Views {
    pub(crate) mask: D3D12_GPU_DESCRIPTOR_HANDLE,
    pub(crate) depth: D3D12_GPU_DESCRIPTOR_HANDLE,
    pub(crate) size: [u32; 2],
}

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=4, b0), DescriptorTable(UAV(u0)), DescriptorTable(SRV(t0)), UAV(u1)"
cbuffer Set : register(b0) { uint width; uint height; uint radius; float tolerance; };
RWTexture2D<unorm float> mask : register(u0);
Texture2D<float> depth : register(t0);
RWStructuredBuffer<float> across : register(u1);

// A tap at `k` pixels: the tent, and nothing where the distance differs
// (depth is reversed: the distance goes as 1 / depth).
float weight(float dc, float dt, int k) {
    if (dt <= 0.0) return 0.0;
    float rel = abs(dc / dt - 1.0);
    float tent = 1.0 - float(abs(k)) / float(radius + 1);
    return tent * saturate(1.0 - rel / (tolerance * float(abs(k))));
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void blur_across(uint3 id : SV_DispatchThreadID) {
    if (id.x >= width || id.y >= height) return;
    float m = mask[id.xy];
    float dc = depth[id.xy];
    float sum = m, total = 1.0;
    if (dc > 0.0) {
        for (int k = -int(radius); k <= int(radius); k++) {
            int x = int(id.x) + k;
            if (k == 0 || x < 0 || x >= int(width)) continue;
            uint2 at = uint2(uint(x), id.y);
            float w = weight(dc, depth[at], k);
            sum += w * mask[at];
            total += w;
        }
    }
    across[id.y * width + id.x] = sum / total;
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void blur_down(uint3 id : SV_DispatchThreadID) {
    if (id.x >= width || id.y >= height) return;
    float dc = depth[id.xy];
    float sum = across[id.y * width + id.x], total = 1.0;
    if (dc > 0.0) {
        for (int k = -int(radius); k <= int(radius); k++) {
            int y = int(id.y) + k;
            if (k == 0 || y < 0 || y >= int(height)) continue;
            float w = weight(dc, depth[uint2(id.x, uint(y))], k);
            sum += w * across[uint(y) * width + id.x];
            total += w;
        }
    }
    mask[id.xy] = sum / total;
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    across: ID3D12PipelineState,
    down: ID3D12PipelineState,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn make(device: &ID3D12Device) -> windows::core::Result<Pass> {
    let mut root: Option<ID3D12RootSignature> = None;
    let mut pipeline = |entry: &str| -> windows::core::Result<ID3D12PipelineState> {
        let code = crate::dxc::compile(SOURCE, entry, "cs_5_1")?;
        // SAFETY: the root signature is inside the shader; plain creations.
        unsafe {
            if root.is_none() {
                root = Some(device.CreateRootSignature(0, &code)?);
            }
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            };
            device.CreateComputePipelineState(&desc)
        }
    };
    let across = pipeline("blur_across")?;
    let down = pipeline("blur_down")?;
    Ok(Pass {
        root: root.ok_or_else(windows::core::Error::empty)?,
        across,
        down,
    })
}

fn pass() -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        make(&host()?.device)
            .inspect_err(|e| tracing::warn!(error = %e, "no blur of the sun's shadow mask (VICTORY_SHADOW_MASK_BLUR)"))
            .ok()
    })
    .as_ref()
}

/// The buffer between the two passes, a float a pixel, made larger when a
/// mask needs more.
fn between(pixels: u64) -> Option<ID3D12Resource> {
    static KEPT: Mutex<Option<(u64, ID3D12Resource)>> = Mutex::new(None);
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((have, buffer)) = kept.as_ref()
        && *have >= pixels
    {
        return Some(buffer.clone());
    }
    let buffer = host()?.uav_buffer(pixels * 4)?;
    *kept = Some((pixels, buffer.clone()));
    Some(buffer)
}

fn uav_barrier(list: &ID3D12GraphicsCommandList) {
    let barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        ..Default::default()
    };
    // SAFETY: an open list; the barrier names no resource.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

/// The blur of the mask the writers left, on the list whose view heap holds
/// `views`. Whether it recorded anything (the list's pipeline and roots are
/// then ours).
pub(crate) fn after(list: &HostList, views: &Views) -> bool {
    let Some(set) = set() else {
        return false;
    };
    let Some(pass) = pass() else {
        return false;
    };
    let [width, height] = views.size;
    let Some(buffer) = between(u64::from(width) * u64::from(height)) else {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::warn!("no blur of the sun's shadow mask: no buffer"));
        return false;
    };
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        tracing::info!(size = ?views.size, radius = set.radius, tolerance = set.tolerance,
            "the sun's shadow mask blurred, respecting depth (VICTORY_SHADOW_MASK_BLUR)");
    });
    list.keep(&buffer);
    let words = [width, height, set.radius, set.tolerance.to_bits()];
    let l = &list.list;
    // SAFETY: an open list with the heap of the views set; the title's
    // programs have just written the mask through this view and read the
    // depth through that one, so both are in the states the views need; the
    // list keeps the buffer.
    unsafe {
        uav_barrier(l);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, 4, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, views.mask);
        l.SetComputeRootDescriptorTable(2, views.depth);
        l.SetComputeRootUnorderedAccessView(3, buffer.GetGPUVirtualAddress());
        for pso in [&pass.across, &pass.down] {
            #[cfg(feature = "diagnostics")]
            if crate::host::timing() {
                list.note_op(|| "Shadow mask blur".to_owned());
            }
            l.SetPipelineState(pso);
            l.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);
            uav_barrier(l);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_switch() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("0"), None);
        assert_eq!(
            parse("2"),
            Some(Set {
                radius: 2,
                tolerance: 0.05
            })
        );
        assert_eq!(
            parse("4,0.1"),
            Some(Set {
                radius: 4,
                tolerance: 0.1
            })
        );
        assert_eq!(
            parse("20"),
            Some(Set {
                radius: 8,
                tolerance: 0.05
            })
        );
        assert_eq!(parse("2,0"), None);
        assert_eq!(parse("x"), None);
    }

    #[test]
    fn knows_the_programs_by_name() {
        assert_eq!(
            role(b"..cascadeshadows_rendering:CS_ShadowRenderTiledCascadesCB_9945271c.."),
            Some(Role::Writes)
        );
        assert_eq!(
            role(b"..CS_ShadowRenderTiledMiscHairAlphaPPPC.."),
            Some(Role::Writes)
        );
        assert_eq!(
            role(b"..shadowmask:CS_SetShadowMaskIndirectArgs_c915f185.."),
            Some(Role::After)
        );
        assert_eq!(role(b"..shadowmask:CS_DenoiseShadowMask.."), None);
    }
}
