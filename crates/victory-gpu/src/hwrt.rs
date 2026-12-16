//! Hardware ray-tracing support (DXR 1.1: native BLAS/TLAS builds via
//! `ID3D12Device5` / `ID3D12GraphicsCommandList4` and SM 6.6 `RayQuery`
//! execution on the host GPU's RT cores).
//!
//! Gated behind `VICTORY_HWRT=1`. When enabled and the host GPU supports
//! `D3D12_RAYTRACING_TIER_1_1`, VIctory intercepts `XboxBvhBuilder.dll` via
//! HLE, builds native host BLASes and TLASes keyed by console GPU VA, remaps
//! TLAS `D3D12_RAYTRACING_INSTANCE_DESC::AccelerationStructure` addresses on
//! the GPU with a tiny compute shader, and hands host TLAS GPU VAs to lifted
//! `RayQuery` trace shaders.

// (The bodies of `XboxBvhBuilder.dll`'s exports, `victory-hle`'s `xboxbvh.rs`: the pointers are
// the title's arguments, checked for null where they are read.)
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use crate::host::{HostList, host, retire_resource};
use crate::object::{E_INVALIDARG, HRESULT, S_OK, This};

/// `VICTORY_HWRT_SKIN_HERE` (on; `=0`: as before): in a written-down list
/// (`VICTORY_THIN`), the dispatches of the title's programs that make the
/// vertices its bottom-level structures are built from (the skinning of
/// characters and vehicles, and the steps before it) are translated at the
/// title's call, not later by a thread of ours.
///
/// Why (issue #147): translated later, some of those dispatches read or wrote
/// the wrong vertices in the frames where vehicles appear: the title had gone
/// on and written again what its call pointed at. A structure the title builds
/// once from those vertices kept wild triangles for as long as its vehicle
/// lived: a shadow where nothing stands, and rays crossing it slowly (one
/// car-park run in three at 35 to 56 fps instead of 59; the card's copy of the
/// car's vertices, read back at its build, held zeros and values up to 1e38).
/// Translated at the call: 0 such runs in 36, whereas every list's dispatches
/// at the call cost 3 fps and whole lists at the call 13.
///
/// The programs are learnt as they run: a buffer that bottom-level builds read
/// shader-written vertices from is a source ([`note_rt_source`]); a program
/// whose dispatch writes a source is a skinning one ([`note_source_write`]),
/// and what a skinning program reads of a shader-written buffer is a source too
/// ([`note_source_read`]). Learnt only, a run could still lose one: the
/// structures are built in the frame the vehicles appear, which is the frame
/// many of their programs are first seen in (one filmed car-park run in six,
/// the character and the car in shadow at 49 fps); those seen in five runs or
/// more of 30 are known from the start ([`SKIN_PROGRAMS`]).
pub(crate) fn skin_here() -> bool {
    crate::toggled!("VICTORY_HWRT_SKIN_HERE")
}

/// [`skin_here`]: the host copies bottom-level builds read shader-written
/// vertices from, directly or through skinning programs (0: none).
static RT_SOURCES: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];

/// [`skin_here`]: the skinning programs learnt in five car-park runs or more
/// of 30 (issue #147, 2026-12-12; of 42 to 73 learnt a run), by the first 8
/// bytes of their BLAKE3 as logged.
const SKIN_PROGRAMS: &[&str] = &[
    "010a50ce68d02c16", "068c90badc86f1fd", "0709e8356abd9082", "098fc28e44347a00", "0aa7934094794dbf",
    "0e45e59e93b736e4", "13c8daa0bad76f2a", "1547305c505a7559", "164a8fa92a2c699f", "1ea7e2dbf731c8dc",
    "21d27f785da6d2b1", "21e30428bed8410d", "25c5ee5063e1a41f", "2666062bd7f4c95d", "269b802f878c24e1",
    "305809281f57812f", "31430354dd5c259c", "3cf39f4495b908d0", "3d65925d7cd4a39a", "4115dd63f99a09d7",
    "4518151afe8c6c09", "4a05640ec16718ad", "5b6eed17c131f881", "5e5d98e4ff3a7cf9", "6a04b371a8e26853",
    "6b176df5514d9a3f", "72f552f4553fb5f9", "77a7af30c430cd16", "7a38ed7f5205f384", "7de0f9db96ddd295",
    "7dfd9a07e164f011", "8080af82aaac33df", "82a2ad6d07417d36", "889d32cc4e668148", "8f9eb68d0c6dd5cf",
    "904e7a51e3fab26c", "918081d4df02c5bc", "959a530059731c41", "970c4fbb3b017c0e", "9b885ee6fdda77f5",
    "9faf21803c0d8eea", "a06ef09446bd6e70", "aaf7da7a94dc72a9", "ae83305f523f4b1b", "b22a16a178976e1b",
    "b2b782b5d732607d", "b3e7781d53ff8326", "c47e03e0e3946741", "ced45910ad577dcb", "d3d595d35a4ee7bb",
    "d3e44e754b3eb6aa", "d4bc666022520dfd", "da1656ad2910e4c7", "dd24ff46af3ae6ee", "e06a21f3cea46973",
    "e35b7de6a9d2bfd4", "e4576c6eca0f8ce3", "e4a7e088c7780ce8", "e4d850a7baf18270", "e8820cb254b5c681",
    "eb109d093eb4ddbe", "f7c4f227a2a4c4b2", "f8425d3c03df62a0", "fe71a5c67edd3d84",
];

/// [`skin_here`]: the hashes of the skinning programs ([`SKIN_PROGRAMS`] and
/// those learnt), and how many were learnt.
static SKINS: RwLock<Option<HashSet<String>>> = RwLock::new(None);
static SKIN_COUNT: AtomicU64 = AtomicU64::new(0);

/// [`SKINS`], [`SKIN_PROGRAMS`] in it.
fn skin_set() -> std::sync::RwLockReadGuard<'static, Option<HashSet<String>>> {
    static SEEDED: std::sync::Once = std::sync::Once::new();
    SEEDED.call_once(|| {
        let mut skins = SKINS.write().unwrap_or_else(|e| e.into_inner());
        skins.get_or_insert_with(HashSet::new).extend(SKIN_PROGRAMS.iter().map(|h| (*h).to_owned()));
    });
    SKINS.read().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    /// [`skin_here`]: the title pipeline of the dispatch this thread
    /// translates (0: none), and whether it is a skinning program's.
    static DISPATCHING: std::cell::Cell<(usize, bool)> = const { std::cell::Cell::new((0, false)) };
}

/// [`dispatching`]: until it is dropped.
pub(crate) struct Dispatching(bool);

impl Drop for Dispatching {
    fn drop(&mut self) {
        if self.0 {
            DISPATCHING.set((0, false));
        }
    }
}

/// [`skin_here`]: whether host copy `id` is a source.
fn is_rt_source(id: u64) -> bool {
    RT_SOURCES.iter().any(|s| s.load(Ordering::Relaxed) == id)
}

/// [`skin_here`]: host copy `id` is a source.
pub(crate) fn note_rt_source(id: u64) {
    if is_rt_source(id) {
        return;
    }
    for (i, slot) in RT_SOURCES.iter().enumerate() {
        match slot.compare_exchange(0, id, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => {
                tracing::info!(copy = id, n = i + 1, "hwrt: a host copy holds what structures' vertices are made from (VICTORY_HWRT_SKIN_HERE)");
                return;
            }
            Err(was) if was == id => return,
            Err(_) => {}
        }
    }
    static FULL: std::sync::Once = std::sync::Once::new();
    FULL.call_once(|| tracing::warn!("hwrt: more host copies hold what structures' vertices are made from than are kept (VICTORY_HWRT_SKIN_HERE)"));
}

/// [`skin_here`]: this thread translates a dispatch of title pipeline
/// `pipeline`, until what is returned is dropped.
pub(crate) fn dispatching(pipeline: usize) -> Dispatching {
    if !skin_here() || pipeline == 0 {
        return Dispatching(false);
    }
    DISPATCHING.set((pipeline, skins(pipeline as This)));
    Dispatching(true)
}

/// [`skin_here`]: the dispatch this thread translates reads host copy `id`,
/// which shaders write (`written`).
#[inline]
pub(crate) fn note_source_read(id: u64, written: bool) {
    if written && DISPATCHING.get().1 {
        note_rt_source(id);
    }
}

/// [`skin_here`]: the dispatch this thread translates is declared to write host
/// copy `id`: if it is a source, the dispatch's programs are skinning ones.
pub(crate) fn note_source_write(id: u64) {
    let (pipeline, skinning) = DISPATCHING.get();
    if pipeline == 0 || skinning || !is_rt_source(id) {
        return;
    }
    crate::pipeline::shaders_any(pipeline as This, |shader| {
        let known = skin_set().as_ref().is_some_and(|s| s.contains(&shader.hash));
        if !known && SKINS.write().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashSet::new).insert(shader.hash.clone()) {
            let n = SKIN_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::info!(program = %shader.hash, n, "hwrt: a compute program makes vertices structures are built from: its dispatches are translated at the title's call (VICTORY_HWRT_SKIN_HERE)");
        }
        false
    });
}

/// [`skin_here`]: whether title pipeline `pipeline` runs a skinning program.
pub(crate) fn skins(pipeline: This) -> bool {
    skin_here()
        && crate::pipeline::shaders_any(pipeline, |shader| {
            shader.stage == "compute" && skin_set().as_ref().is_some_and(|s| s.contains(&shader.hash))
        })
}

/// Whether hardware RT-core raytracing is requested (`VICTORY_HWRT=1`; the app's launches set
/// it when they do not say, see [`by_default`]).
pub fn requested() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HWRT").is_some_and(|v| v == "1"))
}

/// What `VICTORY_HWRT` is for a launch that did not say (the app sets it from this before
/// anything reads it): on where the host card traces rays (DXR 1.1), and not when the
/// title's own builder was asked for (`VICTORY_BVH_BUILDER=1`). On by default since
/// 2026-12-11, at Carlos's word (issue #145).
pub fn by_default() -> bool {
    if std::env::var_os("VICTORY_BVH_BUILDER").is_some_and(|v| v == "1") {
        return false;
    }
    // (A device of its own, let go at once: the host's is made later, with the title's.)
    victory_shader::emit::host::create_preferred_device().is_ok_and(|device| supported(&device))
}

/// Whether per-frame dynamic BLAS `PERFORM_UPDATE` refits are enabled
/// (on by default when `VICTORY_HWRT=1`; set `VICTORY_HWRT_REFIT=0` to
/// force full BLAS rebuilds).
fn blas_refit_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HWRT_REFIT").is_none_or(|v| v != "0"))
}

/// Queries the host D3D12 device's DXR raytracing tier.
pub(crate) fn raytracing_tier(device: &ID3D12Device) -> D3D12_RAYTRACING_TIER {
    let mut opts5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
    // SAFETY: plain CheckFeatureSupport query for OPTIONS5.
    let ok = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS5,
            (&raw mut opts5).cast(),
            size_of_val(&opts5) as u32,
        )
    }
    .is_ok();
    if ok {
        opts5.RaytracingTier
    } else {
        D3D12_RAYTRACING_TIER_NOT_SUPPORTED
    }
}

/// Whether the host GPU supports DXR 1.1 (`RayQuery` + `ID3D12Device5` +
/// `ID3D12GraphicsCommandList4`).
pub(crate) fn supported(device: &ID3D12Device) -> bool {
    raytracing_tier(device).0 >= D3D12_RAYTRACING_TIER_1_1.0
        && device.cast::<ID3D12Device5>().is_ok()
}

/// Whether hardware RT is both requested and active on the host GPU.
pub(crate) fn active() -> bool {
    requested() && manager().is_some()
}

// ---------------------------------------------------------------------------
// Xbox GDK / D3D12 DXR ABI structs (verified against XboxBvhBuilder.dll)
// ---------------------------------------------------------------------------

/// `D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS` (24 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XboxBuildInputs {
    /// 0 = TOP_LEVEL, 1 = BOTTOM_LEVEL.
    pub kind: u32,
    pub flags: u32,
    pub num_descs: u32,
    /// 0 = ARRAY, 1 = ARRAY_OF_POINTERS.
    pub descs_layout: u32,
    /// `InstanceDescs` (GPU VA) for TLAS, or `pGeometryDescs` / `ppGeometryDescs` for BLAS.
    pub descs: u64,
}
const _: () = assert!(size_of::<XboxBuildInputs>() == 0x18);

/// `D3D12_RAYTRACING_GEOMETRY_DESC` (56 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XboxGeometryDesc {
    /// 0 = TRIANGLES, 1 = PROCEDURAL_PRIMITIVE_AABBS.
    pub kind: u32,
    pub flags: u32,
    /// Triangles or AABBs payload (48 bytes).
    pub data: [u64; 6],
}
const _: () = assert!(size_of::<XboxGeometryDesc>() == 0x38);

/// `D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC` (48 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XboxBuildDesc {
    pub dest_va: u64,
    pub inputs: XboxBuildInputs,
    pub source_va: u64,
    pub scratch_va: u64,
}
const _: () = assert!(size_of::<XboxBuildDesc>() == 0x30);

/// `D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XboxPostbuildDesc {
    pub dest_buffer: u64,
    pub info_type: u32,
    pub _pad: u32,
}
const _: () = assert!(size_of::<XboxPostbuildDesc>() == 0x10);

/// `D3D12XBOX_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_BATCHED_DESC2` (80 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct XboxBatchedBuildDesc2 {
    pub desc: XboxBuildDesc,
    pub num_postbuild_info_descs: u32,
    pub _pad: u32,
    pub postbuild_info_descs: *const XboxPostbuildDesc,
    pub stream_desc: [u64; 2],
}
const _: () = assert!(size_of::<XboxBatchedBuildDesc2>() == 0x50);

/// `D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO` (24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XboxPrebuildInfo {
    pub result_data_max_size: u64,
    pub scratch_data_size: u64,
    pub update_scratch_data_size: u64,
}
const _: () = assert!(size_of::<XboxPrebuildInfo>() == 0x18);

// ---------------------------------------------------------------------------
// Owned recording ops (safe across `VICTORY_THIN=1` worker threads)
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) enum OwnedGeometry {
    Triangles {
        flags: u32,
        transform3x4: u64,
        index_format: u32,
        vertex_format: u32,
        index_count: u32,
        vertex_count: u32,
        index_buffer: u64,
        vertex_buffer: u64,
        vertex_stride: u64,
        /// The transform's 12 floats as the title left them when it recorded the
        /// build (cafe's fix in Darner, 6a5f7eeb): the build is made when its list
        /// is translated, or again after an eviction, and the title may have used
        /// that memory for something else by then.
        tx_copy: Option<[u32; 12]>,
    },
    Aabbs {
        flags: u32,
        count: u64,
        start_address: u64,
        stride: u64,
    },
}

#[derive(Clone)]
pub(crate) struct OwnedBuild {
    pub dest_va: u64,
    pub source_va: u64,
    pub is_tlas: bool,
    pub is_rehydrate: bool,
    pub flags: u32,
    pub num_descs: u32,
    pub instance_descs_va: u64,
    pub geometries: Vec<OwnedGeometry>,
    pub postbuild: Vec<(u64, u32)>,
}

pub(crate) enum HwRtOp {
    Build(Vec<OwnedBuild>),
    Copy { dest: u64, src: u64, mode: u32 },
}

/// Converts a slice of `XboxGeometryDesc` (array or array-of-pointers) into
/// owned geometry descriptions.
///
/// # Safety
/// `inputs` must point to valid geometry descriptors for `inputs.num_descs`.
unsafe fn read_geometries(inputs: &XboxBuildInputs) -> Vec<OwnedGeometry> {
    if inputs.kind != 1 || inputs.num_descs == 0 || inputs.descs == 0 {
        return Vec::new();
    }
    let n = inputs.num_descs as usize;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let g = if inputs.descs_layout == 1 {
            // SAFETY: ARRAY_OF_POINTERS layout.
            let ptr = unsafe { *(inputs.descs as *const *const XboxGeometryDesc).add(i) };
            if ptr.is_null() {
                continue;
            }
            // SAFETY: non-null geometry descriptor pointer.
            unsafe { ptr.read_unaligned() }
        } else {
            // SAFETY: contiguous ARRAY layout.
            unsafe { (inputs.descs as *const XboxGeometryDesc).add(i).read_unaligned() }
        };
        if g.kind == 0 {
            let transform3x4 = g.data[0];
            let index_format = g.data[1] as u32;
            let vertex_format = (g.data[1] >> 32) as u32;
            let index_count = g.data[2] as u32;
            let vertex_count = (g.data[2] >> 32) as u32;
            let index_buffer = g.data[3];
            let vertex_buffer = g.data[4];
            let vertex_stride = g.data[5];
            let tx_copy = (transform3x4 != 0 && title_readable(transform3x4, 48)).then(|| {
                // SAFETY: `title_readable(transform3x4, 48)` verified.
                unsafe { (transform3x4 as *const [u32; 12]).read_unaligned() }
            });
            out.push(OwnedGeometry::Triangles {
                flags: g.flags & 0x3,
                transform3x4,
                index_format,
                vertex_format,
                index_count,
                vertex_count,
                index_buffer,
                vertex_buffer,
                vertex_stride,
                tx_copy,
            });
        } else {
            out.push(OwnedGeometry::Aabbs {
                flags: g.flags & 0x3,
                count: g.data[0],
                start_address: g.data[1],
                stride: g.data[2],
            });
        }
    }
    out
}

/// `VICTORY_HWRT_TX_COPY` (on unless `0`): bottom-level builds take the transforms
/// recorded with them ([`OwnedGeometry::Triangles::tx_copy`]); `0`: the title's
/// memory when the build is made, as before.
fn tx_copy_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var_os("VICTORY_HWRT_TX_COPY").is_some_and(|v| v == "0"))
}

/// Diagnostics: stamps around the structures' builds (`VICTORY_RT_STAMPS=1`,
/// `crate::host::rtstamps`), the second at the end of the scope that holds it.
#[cfg(feature = "diagnostics")]
struct BuildStamps<'a>(&'a HostList, Option<usize>, usize, &'static str);

#[cfg(feature = "diagnostics")]
impl<'a> BuildStamps<'a> {
    fn new(list: &'a HostList, key: usize, name: &'static str) -> Self {
        list.mark_work(key, name);
        BuildStamps(list, crate::host::rtstamps::before(&list.list), key, name)
    }
}

#[cfg(feature = "diagnostics")]
impl Drop for BuildStamps<'_> {
    fn drop(&mut self) {
        crate::host::rtstamps::after(&self.0.list, self.1, crate::host::rtstamps::Kind::Builder, self.2, self.3);
    }
}

/// Masks console build flags to PC-valid `D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS`.
fn pc_build_flags(flags: u32, want_compaction: bool) -> D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS {
    // PC bits: ALLOW_UPDATE(0x1) | ALLOW_COMPACTION(0x2) | PREFER_FAST_TRACE(0x4)
    //        | PREFER_FAST_BUILD(0x8) | MINIMIZE_MEMORY(0x10) | PERFORM_UPDATE(0x20)
    let mut f = flags & 0x3F;
    if want_compaction {
        f |= D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION.0 as u32;
    }
    // D3D12 forbids both PREFER_FAST_TRACE and PREFER_FAST_BUILD together.
    if (f & 0x4) != 0 && (f & 0x8) != 0 {
        f &= !0x8;
    }
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS(f as i32)
}

/// Rockstar's custom GTA 6 XboxBvhBuilder formats (disassembled from
/// `XboxBvhBuilder.dll::LoadTriangles`):
/// - `IndexFormat == 53` (`DXGI_FORMAT_R16_TYPELESS`): meshlet-compressed index buffer.
/// - `VertexFormat == 16` (`DXGI_FORMAT_R32G32_FLOAT`): 24-24-16 quantized 3D
///   positions (8 bytes/vertex) with a 32-byte `(bias.xyz, swizzle, scale.xyz)`
///   header at `VertexBuffer.StartAddress - 0x20`.
const ROCKSTAR_MESHLET_IFMT: u32 = 53;
const ROCKSTAR_QUANT24_VFMT: u32 = 16;

fn pc_vertex_format(console_fmt: u32) -> DXGI_FORMAT {
    match crate::resource::pc_format(console_fmt) {
        // D3D12 DXR forbids 4-component float32 and typeless vertex formats;
        // XYZ layout is identical to R32G32B32_FLOAT (and XY to R32G32_FLOAT)
        // with the original stride. Rockstar quant24 (16) is decoded to float3.
        1 | 2 | 5 | ROCKSTAR_QUANT24_VFMT => DXGI_FORMAT_R32G32B32_FLOAT,
        15 => DXGI_FORMAT_R32G32_FLOAT,
        f => DXGI_FORMAT(f as i32),
    }
}

/// Returns the required byte alignment for a DXR 1.1 supported `VertexFormat`,
/// or `None` if `fmt` is not a valid DXR triangle vertex format.
fn dxr_vertex_align(fmt: DXGI_FORMAT) -> Option<u64> {
    match fmt {
        DXGI_FORMAT_R32G32B32_FLOAT
        | DXGI_FORMAT_R32G32_FLOAT
        | DXGI_FORMAT_R10G10B10A2_UNORM => Some(4),
        DXGI_FORMAT_R16G16B16A16_FLOAT
        | DXGI_FORMAT_R16G16_FLOAT
        | DXGI_FORMAT_R16G16B16A16_SNORM
        | DXGI_FORMAT_R16G16_SNORM
        | DXGI_FORMAT_R16G16B16A16_UNORM
        | DXGI_FORMAT_R16G16_UNORM => Some(2),
        DXGI_FORMAT_R8G8B8A8_UNORM
        | DXGI_FORMAT_R8G8_UNORM
        | DXGI_FORMAT_R8G8B8A8_SNORM
        | DXGI_FORMAT_R8G8_SNORM => Some(1),
        _ => None,
    }
}

fn pc_index_format(console_fmt: u32) -> DXGI_FORMAT {
    match crate::resource::pc_format(console_fmt) {
        0 => DXGI_FORMAT_UNKNOWN,
        39 | 42 => DXGI_FORMAT_R32_UINT,
        ROCKSTAR_MESHLET_IFMT | 57 => DXGI_FORMAT_R16_UINT,
        other => DXGI_FORMAT(other as i32),
    }
}

fn format_bytes(fmt: DXGI_FORMAT) -> u64 {
    crate::resource::element(fmt.0 as u32).map_or(12, |(b, _)| b)
}

/// `VICTORY_HWRT_PROBE=1` (off, not run yet): [`readable_len`] reads a byte of each page
/// instead of asking `VirtualQuery`.
fn probe_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HWRT_PROBE").is_some_and(|v| v == "1"))
}

/// Returns how many contiguous CPU-readable bytes exist starting at `addr`
/// (capped at `max_bytes`), to the start of the first page that cannot be read.
///
/// It asks `VirtualQuery`: 5 microseconds a call under Wine, nine calls a frame in the
/// car park (issue #147). With `VICTORY_HWRT_PROBE=1` each page of 4 KiB is read one
/// byte of instead, with a copy that fails instead of faulting ([`crate::safecopy`];
/// the kernel's read with `VICTORY_SAFE_COPY=0`): from Darner 6dbe5ddc (MesoPlz),
/// written for a stall on Windows where `VirtualQuery` held the address-space lock
/// for milliseconds in the title's big pools. Off: not run here yet.
fn readable_len(addr: u64, max_bytes: u64) -> u64 {
    let started = std::time::Instant::now();
    let len = if probe_on() { readable_len_probe(addr, max_bytes) } else { readable_len_query(addr, max_bytes) };
    RECORD[6].fetch_add(1, Ordering::Relaxed);
    RECORD[7].fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    len
}

fn readable_len_probe(addr: u64, max_bytes: u64) -> u64 {
    fn page_readable(at: u64) -> bool {
        let mut byte = 0u8;
        if crate::safecopy::on() {
            // SAFETY: the destination is our byte; an unreadable source page
            // fails the copy.
            return unsafe { crate::safecopy::copy(&mut byte, at as *const u8, 1) };
        }
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: the kernel checks the source and writes only our byte.
        unsafe {
            ReadProcessMemory(GetCurrentProcess(), at as _, (&raw mut byte).cast(), 1, std::ptr::null_mut()) != 0
        }
    }
    if addr == 0 || max_bytes == 0 {
        return 0;
    }
    // A range past the end of all addresses (the title's garbage, such as all ones) is not there.
    let Some(end) = addr.checked_add(max_bytes) else { return 0 };
    let mut page = addr;
    while page < end {
        if !page_readable(page) {
            return page - addr;
        }
        page = (page | 0xFFF).saturating_add(1);
    }
    max_bytes
}

/// [`readable_len`] as it was (`VICTORY_HWRT_PROBE=0`): the committed, readable bytes from
/// `addr` by `VirtualQuery`.
fn readable_len_query(addr: u64, max_bytes: u64) -> u64 {
    #[repr(C)]
    #[derive(Default)]
    struct MemBasicInfo {
        base_address: usize,
        allocation_base: usize,
        allocation_protect: u32,
        partition_id: u16,
        _pad: u16,
        region_size: usize,
        state: u32,
        protect: u32,
        ty: u32,
        _pad2: u32,
    }
    unsafe extern "system" {
        fn VirtualQuery(
            address: *const std::ffi::c_void,
            buffer: *mut MemBasicInfo,
            length: usize,
        ) -> usize;
    }
    const MEM_COMMIT: u32 = 0x1000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_GUARD: u32 = 0x100;

    if addr == 0 || max_bytes == 0 {
        return 0;
    }
    let mut cur = addr;
    let end = addr.saturating_add(max_bytes);
    while cur < end {
        let mut mbi = MemBasicInfo::default();
        // SAFETY: plain VirtualQuery on a process VA.
        let got = unsafe { VirtualQuery(cur as *const std::ffi::c_void, &mut mbi, size_of::<MemBasicInfo>()) };
        if got == 0 || mbi.state != MEM_COMMIT {
            break;
        }
        if (mbi.protect & 0xFF) == PAGE_NOACCESS || (mbi.protect & PAGE_GUARD) != 0 {
            break;
        }
        let next = (mbi.base_address as u64).saturating_add(mbi.region_size as u64);
        if next <= cur {
            break;
        }
        cur = next.min(end);
    }
    cur.saturating_sub(addr)
}

fn title_readable(addr: u64, len: u64) -> bool {
    len > 0 && readable_len(addr, len) >= len
}

#[inline]
fn align_stage(stage: &mut Vec<u8>) -> u64 {
    let rem = stage.len() & 15;
    if rem != 0 {
        stage.resize(stage.len() + (16 - rem), 0);
    }
    stage.len() as u64
}

/// Decodes a Rockstar meshlet-compressed index buffer (`IndexFormat == 53`,
/// `DXGI_FORMAT_R16_TYPELESS`) into standard `DXGI_FORMAT_R16_UINT` indices
/// appended into `stage`.
///
/// Format (verified against `XboxBvhBuilder.dll::LoadTriangles`):
/// - `[0..4]`: `num_meshlets = w0 & 0x1FFFF`
/// - `[4..8]`: `num_packed_tris = w1`
/// - `[12 .. 12 + num_meshlets*16]`: 16-byte meshlet headers;
///   `base_vi = ((m0 << 2) & 0x10000) | (m1 & 0xFFFF)`
/// - `[packed_tris_off .. packed_tris_off + num_packed_tris*4]`: 4-byte packed
///   triangles `(i0_loc:7, i1_loc:7, i2_loc:7, meshlet_id:11)`
/// - `[vertex_indices_off ..]`: `u16` vertex indices referenced by `base_vi + i_loc`
fn decode_rockstar_meshlet_ib(
    ib_va: u64,
    icount: u32,
    vertex_count: u32,
    flip_winding: bool,
    stage: &mut Vec<u8>,
) -> Option<(u64, u32)> {
    let ib = ib_va & !3;
    let req_tris = icount / 3;
    if ib == 0 || req_tris == 0 || vertex_count == 0 || !title_readable(ib, 12) {
        return None;
    }
    // SAFETY: `title_readable(ib, 12)` verified.
    let (w0, w1) = unsafe {
        let p = ib as *const u32;
        (p.read_unaligned(), p.add(1).read_unaligned())
    };
    let num_meshlets = w0 & 0x1_FFFF;
    let num_packed_tris = w1;
    let tris = req_tris.min(num_packed_tris);
    if num_meshlets == 0 || tris == 0 {
        return None;
    }
    let packed_tris_off = 12u64.checked_add(u64::from(num_meshlets) * 16)?;
    let vertex_indices_off = packed_tris_off.checked_add(u64::from(num_packed_tris) * 4)?;
    if !title_readable(ib, vertex_indices_off) {
        return None;
    }
    let vi_addr = ib.checked_add(vertex_indices_off)?;
    // A triangle reaches at most `base_vi` (17 bits) + a 7-bit local index:
    // no further than that is asked about (and made a mapping of the host's).
    let max_vi_u16s = readable_len(vi_addr, (0x1_FFFF + 0x7F + 1) * 2) / 2;
    if max_vi_u16s == 0 {
        return None;
    }

    let stage_off = align_stage(stage);
    stage.reserve((tris as usize) * 6);
    let base_ptr = ib as *const u8;
    let packed_ptr = (ib + packed_tris_off) as *const u32;
    let vi_ptr = vi_addr as *const u16;
    let mut bad_tris = 0u32;

    for t in 0..tris as usize {
        // SAFETY: `title_readable(ib, vertex_indices_off)` covers all packed tris.
        let packed = unsafe { packed_ptr.add(t).read_unaligned() };
        let i0_loc = packed & 0x7F;
        let i1_loc = (packed >> 7) & 0x7F;
        let i2_loc = (packed >> 14) & 0x7F;
        let meshlet_id = (packed >> 21) & 0x7FF;
        if meshlet_id >= num_meshlets {
            bad_tris += 1;
            stage.extend_from_slice(&[0u8; 6]);
            continue;
        }
        let m_off = 12usize + (meshlet_id as usize) * 16;
        // SAFETY: `meshlet_id < num_meshlets` is inside `[12, packed_tris_off)`.
        let (m0, m1) = unsafe {
            let mp = base_ptr.add(m_off).cast::<u32>();
            (mp.read_unaligned(), mp.add(1).read_unaligned())
        };
        let base_vi = ((m0 << 2) & 0x1_0000) | (m1 & 0xFFFF);
        let max_loc = i0_loc.max(i1_loc).max(i2_loc);
        if u64::from(base_vi + max_loc) >= max_vi_u16s {
            bad_tris += 1;
            stage.extend_from_slice(&[0u8; 6]);
            continue;
        }
        // SAFETY: `base_vi + max_loc < max_vi_u16s` verified by `readable_len`.
        let (mut v0, v1, mut v2) = unsafe {
            (
                vi_ptr.add((base_vi + i0_loc) as usize).read_unaligned(),
                vi_ptr.add((base_vi + i1_loc) as usize).read_unaligned(),
                vi_ptr.add((base_vi + i2_loc) as usize).read_unaligned(),
            )
        };
        if flip_winding {
            std::mem::swap(&mut v0, &mut v2);
        }
        if u32::from(v0) >= vertex_count
            || u32::from(v1) >= vertex_count
            || u32::from(v2) >= vertex_count
        {
            bad_tris += 1;
            stage.extend_from_slice(&[0u8; 6]);
            continue;
        }
        stage.extend_from_slice(&v0.to_le_bytes());
        stage.extend_from_slice(&v1.to_le_bytes());
        stage.extend_from_slice(&v2.to_le_bytes());
    }
    if bad_tris > 0 {
        static BAD_MESHLET: AtomicU64 = AtomicU64::new(0);
        if BAD_MESHLET.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::warn!(
                ib = format_args!("{ib_va:#x}"),
                tris,
                bad_tris,
                num_meshlets,
                vertex_count,
                "hwrt: meshlet IB had out-of-range triangles (degenerated)"
            );
        }
    }
    Some((stage_off, tris * 3))
}

/// Decodes a Rockstar 24-24-16 quantized 3D vertex buffer (`VertexFormat == 16`,
/// `DXGI_FORMAT_R32G32_FLOAT`, 8 bytes/vertex) into standard
/// `DXGI_FORMAT_R32G32B32_FLOAT` (`stride = 12`) appended into `stage`.
///
/// Quantization header lives at `vb_va - 0x20` (`XboxBvhBuilder.dll` binds
/// `vb_va - 0x80` and reads `+0x60` and `+0x70`):
/// - `vb - 0x20`: `bias: [f32; 3]`, `swizzle: u32` (`0`, `1`, `2`)
/// - `vb - 0x10`: `scale: [f32; 3]`
fn decode_rockstar_quant24_vb(
    vb_va: u64,
    vcount: u32,
    stride: u64,
    stage: &mut Vec<u8>,
) -> Option<(u64, [f32; 3], [f32; 3], u32, [f32; 3])> {
    let actual_stride = (stride & 0x7FFF).max(8);
    if vb_va < 0x20 || vcount == 0 || !title_readable(vb_va - 0x20, 0x20) {
        return None;
    }
    let vbytes = u64::from(vcount.saturating_sub(1))
        .checked_mul(actual_stride)?
        .checked_add(8)?;
    if !title_readable(vb_va, vbytes) {
        return None;
    }
    // SAFETY: `title_readable(vb_va - 0x20, 0x20)` verified.
    let (bias, swizzle, scale) = unsafe {
        let h = (vb_va - 0x20) as *const u32;
        (
            [
                f32::from_bits(h.read_unaligned()),
                f32::from_bits(h.add(1).read_unaligned()),
                f32::from_bits(h.add(2).read_unaligned()),
            ],
            h.add(3).read_unaligned(),
            [
                f32::from_bits(h.add(4).read_unaligned()),
                f32::from_bits(h.add(5).read_unaligned()),
                f32::from_bits(h.add(6).read_unaligned()),
            ],
        )
    };
    if !bias.iter().all(|f| f.is_finite()) || !scale.iter().all(|f| f.is_finite()) {
        return None;
    }

    let stage_off = align_stage(stage);
    stage.reserve((vcount as usize) * 12);
    let guard = instance_guard();
    let mut first_pos = [0.0f32; 3];
    let mut all_same = vcount > 2;
    let mut any_bits = 0u32;
    if scale.iter().all(|&f| f == 0.0) {
        GEOM[19].fetch_add(1, Ordering::Relaxed);
    }
    for i in 0..vcount as usize {
        // SAFETY: `title_readable(vb_va, vbytes)` verified.
        let (w0, w1) = unsafe {
            let p = (vb_va + (i as u64) * actual_stride) as *const u32;
            (p.read_unaligned(), p.add(1).read_unaligned())
        };
        let q0 = w0 >> 8;
        let q1 = ((w1 & 0xFFFF) << 8) | (w0 & 0xFF);
        let q2 = w1 >> 16;
        let a = scale[0].mul_add(q0 as f32, bias[0]);
        let b = scale[1].mul_add(q1 as f32, bias[1]);
        let c = scale[2].mul_add(q2 as f32, bias[2]);
        let mut pos = match swizzle {
            0 => [c, b, a],
            1 => [b, c, a],
            _ => [a, b, c],
        };
        if guard && !positions_in_bound(&pos) {
            pos = [f32::from_bits(QUIET_NAN); 3];
            GUARDED[0].fetch_add(1, Ordering::Relaxed);
        }
        if i == 0 {
            first_pos = pos;
        }
        any_bits |= w0 | w1;
        all_same &= pos == first_pos;
        stage.extend_from_slice(&pos[0].to_le_bytes());
        stage.extend_from_slice(&pos[1].to_le_bytes());
        stage.extend_from_slice(&pos[2].to_le_bytes());
    }
    if all_same {
        GEOM[20].fetch_add(1, Ordering::Relaxed);
    }
    if any_bits == 0 {
        GEOM[21].fetch_add(1, Ordering::Relaxed);
    }
    Some((stage_off, bias, scale, swizzle, first_pos))
}

/// `VICTORY_HWRT_INSTANCE_GUARD` (on; `=0`: as before), issue #165: values no
/// structure can take are kept out of the structures. In the instance pass
/// ([`REMAP_HLSL`]) an instance whose transform holds a value that is no number,
/// infinite or past 1e10 ([`BOUND_BITS`]), or that flattens it to nothing along
/// an axis (no inverse, by which a ray goes into an instance), gets the identity
/// and mask 0: it keeps its place, so instance indices do not move, and no ray
/// meets it (ka1qux/clancy-larp `fda86e86`, `520ef39`). The bits of the flags
/// byte that are no D3D12 instance flag (the title sets 0xC0 there) are cut, as
/// clancy and larp `main` do. A decoded quantised vertex position past the same
/// bound becomes a quiet NaN, an inactive triangle in DXR (thehexieoss/soda
/// `8288501d`, port of larp #2004). Counted in [`GUARDED`] and the instance
/// pass's stats words 4..6.
fn instance_guard() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HWRT_INSTANCE_GUARD").is_none_or(|v| v != "0"))
}

/// 1e10 as `f32` bits: a magnitude (sign bit cut) above it is no number,
/// infinite or past 1e10. The same constant is written in [`REMAP_HLSL`].
const BOUND_BITS: u32 = 0x5015_02F9;

/// A quiet NaN, what a position out of bound becomes.
const QUIET_NAN: u32 = 0x7FC0_0000;

/// [`instance_guard`]: decoded vertices set to NaN (0).
static GUARDED: [AtomicU64; 1] = [const { AtomicU64::new(0) }; 1];

/// Whether every coordinate of `pos` is a number within 1e10 ([`BOUND_BITS`]).
fn positions_in_bound(pos: &[f32; 3]) -> bool {
    pos.iter().all(|f| f.to_bits() & 0x7FFF_FFFF <= BOUND_BITS)
}

/// What [`REMAP_HLSL`]'s guard does to an instance: the Rust twin of its rule
/// (the shader is not run on the host in tests). `words` is the instance's 16
/// dwords; returns 1 if its transform was out of bound, 2 if flattened (both
/// get the identity and mask 0), 0 otherwise. The flags byte is cut to the
/// four D3D12 instance flags either way.
#[cfg(test)]
fn guard_instance(words: &mut [u32; 16]) -> u32 {
    words[13] &= 0x0FFF_FFFF;
    let out = words[..12].iter().any(|w| w & 0x7FFF_FFFF > BOUND_BITS);
    let row = |r: usize| [0, 1, 2].map(|c| f32::from_bits(words[r * 4 + c]));
    let (r0, r1, r2) = (row(0), row(1), row(2));
    let cross = [
        r1[1] * r2[2] - r1[2] * r2[1],
        r1[2] * r2[0] - r1[0] * r2[2],
        r1[0] * r2[1] - r1[1] * r2[0],
    ];
    let det = r0[0] * cross[0] + r0[1] * cross[1] + r0[2] * cross[2];
    let why = if out {
        1
    } else if det.abs() < 1e-20 {
        2
    } else {
        return 0;
    };
    let identity = [1.0f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    for (w, f) in words.iter_mut().zip(identity) {
        *w = f.to_bits();
    }
    words[12] &= 0x00FF_FFFF;
    why
}

// ---------------------------------------------------------------------------
// GPU instance-VA remap compute shader (`console_blas_va -> host_blas_va`)
// ---------------------------------------------------------------------------

/// Remaps `D3D12_RAYTRACING_INSTANCE_DESC::AccelerationStructure` (+0x38)
/// from console BLAS GPU VA to host DXR BLAS GPU VA via a power-of-2 linear
/// probing hash table. Missing/zero BLASes get `InstanceMask = 0` and VA = 0
/// so hardware traversal cleanly skips them without page faulting.
const REMAP_HLSL: &str = r#"
#define RS "RootConstants(num32BitConstants=4, b0), SRV(t0), SRV(t1), UAV(u0), UAV(u1), UAV(u2)"

cbuffer Params : register(b0) {
    uint num_instances;
    uint table_mask;
    uint src_bias;
    // Non-zero: each instance's console BLAS address goes to g_seen (liveness sampling).
    uint seen_on;
};
ByteAddressBuffer g_src : register(t0);
ByteAddressBuffer g_table : register(t1);
RWByteAddressBuffer g_dst : register(u0);
RWByteAddressBuffer g_stats : register(u1);
RWByteAddressBuffer g_seen : register(u2);

uint hash_u64(uint lo, uint hi) {
    uint h = lo ^ (hi * 0x9e3779b9u);
    h ^= h >> 16;
    h *= 0x85ebca6bu;
    h ^= h >> 13;
    h *= 0xc2b2ae35u;
    h ^= h >> 16;
    return h;
}

groupshared uint gs_matched;
groupshared uint gs_guarded;
groupshared uint gs_flat;
groupshared uint gs_flags;

[RootSignature(RS)]
[numthreads(64, 1, 1)]
void remap(uint3 tid : SV_DispatchThreadID, uint gtid : SV_GroupIndex) {
    if (gtid == 0) {
        gs_matched = 0;
        gs_guarded = 0;
        gs_flat = 0;
        gs_flags = 0;
    }
    GroupMemoryBarrierWithGroupSync();

    uint idx = tid.x;
    if (idx < num_instances) {
        uint src_off = src_bias + idx * 64;
        uint dst_off = idx * 64;

        uint4 d0 = g_src.Load4(src_off + 0);
        uint4 d1 = g_src.Load4(src_off + 16);
        uint4 d2 = g_src.Load4(src_off + 32);
        uint4 d3 = g_src.Load4(src_off + 48);

#ifdef INSTANCE_GUARD
        // Of the flags byte only the four D3D12 instance flags: the title's can hold 0xC0.
        if ((d3.y & 0xF0000000u) != 0) {
            uint dummy;
            InterlockedAdd(gs_flags, 1, dummy);
            d3.y &= 0x0FFFFFFFu;
        }
        // A transform with a value no structure can take (no number, infinite,
        // past 1e10 = 0x501502F9), or one that flattens the instance to nothing
        // (no inverse): the identity and mask 0, in its place.
        bool out_of_bound = any((d0 & 0x7FFFFFFFu) > 0x501502F9u) || any((d1 & 0x7FFFFFFFu) > 0x501502F9u)
            || any((d2 & 0x7FFFFFFFu) > 0x501502F9u);
        bool flat = !out_of_bound && abs(dot(asfloat(d0.xyz), cross(asfloat(d1.xyz), asfloat(d2.xyz)))) < 1e-20;
        if (out_of_bound || flat) {
            uint dummy;
            if (out_of_bound) {
                InterlockedAdd(gs_guarded, 1, dummy);
            } else {
                InterlockedAdd(gs_flat, 1, dummy);
            }
            d0 = asuint(float4(1.0, 0.0, 0.0, 0.0));
            d1 = asuint(float4(0.0, 1.0, 0.0, 0.0));
            d2 = asuint(float4(0.0, 0.0, 1.0, 0.0));
            d3.x &= 0x00FFFFFFu;
        }
#endif

        uint c_lo = d3.z;
        uint c_hi = d3.w;
        if (seen_on != 0) {
            g_seen.Store2(idx * 8, uint2(c_lo, c_hi));
        }
        uint h_lo = 0;
        uint h_hi = 0;
        bool found = false;

        if ((c_lo | c_hi) != 0) {
            uint slot = hash_u64(c_lo, c_hi) & table_mask;
            // Probe up to 64 slots (table load factor <= 0.5).
            [loop]
            for (uint step = 0; step < 64; ++step) {
                uint4 entry = g_table.Load4(((slot + step) & table_mask) * 16);
                if ((entry.x | entry.y) == 0) {
                    break;
                }
                if (entry.x == c_lo && entry.y == c_hi) {
                    h_lo = entry.z;
                    h_hi = entry.w;
                    found = true;
                    break;
                }
            }
        }

        if (found) {
            d3.z = h_lo;
            d3.w = h_hi;
            uint dummy;
            InterlockedAdd(gs_matched, 1, dummy);
        } else {
            // Mask off InstanceMask (high 8 bits of dword 12 = d3.x) and clear VA.
            d3.x &= 0x00FFFFFFu;
            d3.z = 0;
            d3.w = 0;
            if ((c_lo | c_hi) != 0) {
                uint prev;
                g_stats.InterlockedAdd(4, 1, prev);
                if (prev == 0) {
                    g_stats.Store2(8, uint2(c_lo, c_hi));
                }
            }
        }

        g_dst.Store4(dst_off + 0, d0);
        g_dst.Store4(dst_off + 16, d1);
        g_dst.Store4(dst_off + 32, d2);
        g_dst.Store4(dst_off + 48, d3);
    }

    GroupMemoryBarrierWithGroupSync();
    if (gtid == 0 && gs_matched != 0) {
        uint dummy;
        g_stats.InterlockedAdd(0, gs_matched, dummy);
    }
    if (gtid == 0 && (gs_guarded | gs_flat | gs_flags) != 0) {
        uint dummy;
        g_stats.InterlockedAdd(16, gs_guarded, dummy);
        g_stats.InterlockedAdd(20, gs_flat, dummy);
        g_stats.InterlockedAdd(24, gs_flags, dummy);
    }
}
"#;

/// [`REMAP_HLSL`] with its guard ([`instance_guard`]) or as before.
fn remap_source(guard: bool) -> String {
    format!("{}{REMAP_HLSL}", if guard { "#define INSTANCE_GUARD 1\n" } else { "" })
}

#[inline]
fn hash_u64(va: u64) -> u32 {
    let lo = va as u32;
    let hi = (va >> 32) as u32;
    let mut h = lo ^ hi.wrapping_mul(0x9e37_79b9);
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    h
}

// ---------------------------------------------------------------------------
// Host DXR Acceleration Structure Manager
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AsKind {
    Blas,
    Tlas,
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum GeomKey {
    Triangles {
        flags: i32,
        has_transform: bool,
        index_format: i32,
        vertex_format: i32,
        index_count: u32,
        vertex_count: u32,
        /// Require identical host IB VA so index topology cannot change under
        /// a DXR 1.1 `PERFORM_UPDATE` refit.
        index_buffer: u64,
    },
    Aabbs {
        flags: i32,
        count: u64,
    },
}

fn geom_keys_from_descs(geoms: &[D3D12_RAYTRACING_GEOMETRY_DESC]) -> Vec<GeomKey> {
    geoms
        .iter()
        .map(|g| {
            if g.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES {
                // SAFETY: `Type == TRIANGLES`.
                let tri = unsafe { &g.Anonymous.Triangles };
                GeomKey::Triangles {
                    flags: g.Flags.0,
                    has_transform: tri.Transform3x4 != 0,
                    index_format: tri.IndexFormat.0,
                    vertex_format: tri.VertexFormat.0,
                    index_count: tri.IndexCount,
                    vertex_count: tri.VertexCount,
                    index_buffer: tri.IndexBuffer,
                }
            } else {
                // SAFETY: `Type == PROCEDURAL_PRIMITIVE_AABBS`.
                let aabb = unsafe { &g.Anonymous.AABBs };
                GeomKey::Aabbs {
                    flags: g.Flags.0,
                    count: aabb.AABBCount,
                }
            }
        })
        .collect()
}

struct PreparedBlas<'a> {
    dest_va: u64,
    source_va: u64,
    was_update_req: bool,
    flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS,
    geoms: Vec<D3D12_RAYTRACING_GEOMETRY_DESC>,
    patches: Vec<(usize, u8)>,
    postbuild: &'a [(u64, u32)],
}

struct ReadyBlas<'a> {
    was_update_req: bool,
    is_refit: bool,
    flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS,
    geoms: Vec<D3D12_RAYTRACING_GEOMETRY_DESC>,
    dest_as: Arc<HostAs>,
    src_as: Option<Arc<HostAs>>,
    source_gpu_va: u64,
    scratch_off: u64,
    postbuild: &'a [(u64, u32)],
}

struct HostAs {
    kind: AsKind,
    buffer: ID3D12Resource,
    gpu_va: u64,
    size: u64,
    allow_update: bool,
    base_flags: i32,
    update_scratch: u64,
    geom_keys: Vec<GeomKey>,
    num_descs: u32,
    /// [`now_ms`] when it was last built, refitted or (BLAS) named by a sampled
    /// TLAS on the card ([`HwRtManager::harvest`]); a TLAS: when it was last built.
    seen_ms: AtomicU64,
    /// TLAS only: structures let go while this TLAS's last build may still name
    /// them. Kept until its next build is recorded, then held by that list until
    /// it has run (so no trace walks into a freed BLAS).
    graveyard: Mutex<Vec<Arc<HostAs>>>,
}

impl HostAs {
    fn stamp(&self) {
        self.seen_ms.fetch_max(now_ms(), Ordering::Relaxed);
    }
}

/// Milliseconds since the first call: the clock of [`HostAs::seen_ms`].
fn now_ms() -> u64 {
    static T0: OnceLock<std::time::Instant> = OnceLock::new();
    T0.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// `VICTORY_HWRT_KEEP_REPLACED` (on; `=0`: as before), issue #165: a structure
/// replaced at its title address (a BLAS built again with another shape, a
/// refit given a new destination, a TLAS outgrown, a copy over another) is
/// held by the list that builds or copies over it until that list is reset
/// ([`HostList::keep`]), as iceboerg00/larp-amd PR #1364's `keep_replaced`.
/// Before, its last reference went with the map's entry and [`HostAs`]'s drop
/// retired its buffer after the submissions already sent or queued only: a
/// list translated before the replacement but submitted after it, tracing a
/// TLAS built over the old BLAS, was not covered. The list that replaces it is
/// reset only once it has run, so the old structure lives at least that long;
/// a list dropped without a reset lets it go with the rest of what it kept.
/// Counted by kind in [`KEPT_REPLACED`].
fn keep_replaced() -> bool {
    crate::toggled!("VICTORY_HWRT_KEEP_REPLACED")
}

/// [`keep_replaced`]: BLAS (0) and TLAS (1) held by the list that replaced them.
static KEPT_REPLACED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// [`keep_replaced`]: `list` holds `old`'s buffer until its reset.
fn keep_replaced_on(list: &HostList, old: &Arc<HostAs>) {
    if !keep_replaced() {
        return;
    }
    list.keep(&old.buffer);
    KEPT_REPLACED[usize::from(old.kind == AsKind::Tlas)].fetch_add(1, Ordering::Relaxed);
}

/// `VICTORY_HWRT_TLAS_RECHECK` (on; `=0`: as before), issue #165: a slot's view
/// of a TLAS is checked once more after the slot is noted as one
/// ([`crate::descriptor`]'s `recheck_tlas_slot`, after lobomfz/VIctory-xmem PR
/// #1239, part 1). A TLAS made again in a larger buffer between the reading of
/// its address for the view ([`tlas_for_descriptor`]) and the slot's noting
/// had its views made again without that slot, which kept the old buffer's
/// address until the title wrote the descriptor again. Counted in
/// [`TLAS_VIEWS_REMADE`].
pub(crate) fn tlas_recheck() -> bool {
    crate::toggled!("VICTORY_HWRT_TLAS_RECHECK")
}

/// [`tlas_recheck`]: views of a TLAS made again by the check.
static TLAS_VIEWS_REMADE: AtomicU64 = AtomicU64::new(0);

/// [`tlas_recheck`] made a slot's view again.
pub(crate) fn note_tlas_view_remade() {
    TLAS_VIEWS_REMADE.fetch_add(1, Ordering::Relaxed);
}

/// [`TLAS_VIEWS_REMADE`] (tests).
#[cfg(test)]
pub(crate) fn tlas_views_remade() -> u64 {
    TLAS_VIEWS_REMADE.load(Ordering::Relaxed)
}

/// A TLAS made at `console_va` (not built) as a build of `list` makes it
/// (tests): its views noted are made again; its buffer.
#[cfg(test)]
pub(crate) fn new_test_tlas(list: &HostList, console_va: u64) -> ID3D12Resource {
    let mgr = manager().expect("HwRtManager");
    let size = mgr.as_map.read().unwrap().get(&console_va).map_or(4096, |e| e.size * 2);
    mgr.alloc_or_reuse_as(console_va, AsKind::Tlas, size, false, 0, 0, Vec::new(), 0, false, list)
        .expect("a TLAS")
        .buffer
        .clone()
}

/// A BLAS no sampled TLAS named and nothing built or refitted for this long is let
/// go (its build kept, so it is built again if a TLAS names it later);
/// `VICTORY_HWRT_IDLE_S`, default 30 s, 0: never (and no sampling).
fn idle_ms() -> u64 {
    static MS: OnceLock<u64> = OnceLock::new();
    *MS.get_or_init(|| {
        std::env::var("VICTORY_HWRT_IDLE_S")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(30)
            .saturating_mul(1000)
    })
}

/// How often each TLAS (by its address) has its instances' BLAS addresses
/// copied back from the card, and how old a copy must be before it is read.
/// (2026-11-30 drive: 970 BLAS named again after being let go in 23 min, each
/// missing from the rays until read and built again: was 250 / 800 ms.)
const SAMPLE_EVERY_MS: u64 = 150;
const SAMPLE_READ_AFTER_MS: u64 = 400;
/// Readback buffers in flight at most (a sample is skipped when all are busy).
const SAMPLE_SLOTS: usize = 32;
/// A TLAS not built for this long has its graveyard let go (the title builds
/// its TLAS every frame; one it stopped building is no longer traced).
const STALE_TLAS_MS: u64 = 10_000;
/// Structures built again from kept builds per harvest at most.
const REBUILDS_PER_HARVEST: usize = 256;

/// One sampled TLAS build's instance BLAS addresses on their way back.
struct SeenSlot {
    rb: ID3D12Resource,
    ptr: *const u64,
    cap: u64,
    /// Instances copied (0: the slot is free).
    n: u32,
    recorded_ms: u64,
}

/// The liveness sampling's buffers and clocks ([`HwRtManager::harvest`]).
#[derive(Default)]
struct Liveness {
    /// Where the remap shader writes the console BLAS address of every instance
    /// when sampling (UAV state between lists).
    seen: Option<(ID3D12Resource, u64)>,
    slots: Vec<SeenSlot>,
    /// TLAS address and when it was last sampled.
    sampled: Vec<(u64, u64)>,
    /// The first and the last harvest that named a structure we have (0: none
    /// yet): nothing is let go unless sampling works.
    first_ok_ms: u64,
    last_ok_ms: u64,
    last_sweep_ms: u64,
}

// SAFETY: D3D12 resources are free-threaded; the mapped pointers are only read
// under the `Mutex`.
unsafe impl Send for Liveness {}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for HostAs {}
// SAFETY: as above.
unsafe impl Sync for HostAs {}

impl Drop for HostAs {
    fn drop(&mut self) {
        // Defer GPU resource release past in-flight submissions.
        retire_resource(self.buffer.clone());
    }
}

struct ScratchPool {
    scratch: Option<(ID3D12Resource, u64)>,
    instances: Option<(ID3D12Resource, u64)>,
    postbuild: ID3D12Resource,
    stats: ID3D12Resource,
    stats_rb: Option<(ID3D12Resource, *const u32)>,
}

// SAFETY: D3D12 resources and persistently mapped readback pointer are
// free-threaded; accessed under `Mutex`.
unsafe impl Send for ScratchPool {}

/// CPU-cached linear-probing BLAS remap hash table (`console_va -> host_va`).
/// Rebuilt in cached RAM only when `as_map_version` changes, then copied
/// sequentially (write-only) into each TLAS upload buffer with zero WC reads.
#[derive(Default)]
struct CachedBlasTable {
    version: u64,
    cap: u32,
    entries: Vec<[u64; 2]>,
}

struct DecodedIb {
    buffer: ID3D12Resource,
    gpu_va: u64,
    icount: u32,
    /// [`now_ms`] of its last use: one unused for [`idle_ms`] is let go (`sweep`).
    used_ms: AtomicU64,
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for DecodedIb {}
// SAFETY: as above.
unsafe impl Sync for DecodedIb {}

impl Drop for DecodedIb {
    fn drop(&mut self) {
        retire_resource(self.buffer.clone());
    }
}

struct HwRtManager {
    device: ID3D12Device,
    device5: ID3D12Device5,
    remap_root: ID3D12RootSignature,
    remap_pso: ID3D12PipelineState,
    empty_tlas: Arc<HostAs>,
    as_map: RwLock<BTreeMap<u64, Arc<HostAs>>>,
    /// Monotonically incremented whenever a BLAS `console_va -> host_va`
    /// mapping is inserted, replaced with a new GPU VA, copied, or evicted.
    as_map_version: AtomicU64,
    blas_table: Mutex<CachedBlasTable>,
    /// Cache of decoded Rockstar meshlet index buffers (`(ib_va, icount, vcount, flip)` -> UPLOAD buffer).
    /// Skinned dynamic BLAS updates reuse the same immutable meshlet IB every frame.
    decoded_ibs: RwLock<BTreeMap<(u64, u32, u32, bool), Arc<DecodedIb>>>,
    /// Cache of scanned `max_idx` for standard (non-meshlet) index buffers so
    /// per-frame dynamic BLAS updates skip `VirtualQuery` + linear CPU scans.
    validated_ibs: RwLock<BTreeMap<(u64, u32, i32), u32>>,
    pool: Mutex<ScratchPool>,
    /// Liveness sampling ([`HwRtManager::harvest`]).
    live: Mutex<Liveness>,
    /// The last full build (not an update) of every BLAS address, kept so a
    /// structure let go for being idle can be built again if a TLAS names it.
    recipes: Mutex<HashMap<u64, OwnedBuild>>,
}

// SAFETY: D3D12 devices, roots, PSOs and synchronized maps are free-threaded.
unsafe impl Send for HwRtManager {}
// SAFETY: as above.
unsafe impl Sync for HwRtManager {}

static STATS: [AtomicU64; 20] = [const { AtomicU64::new(0) }; 20];
/// What became of the geometries of bottom-level builds (a diagnostic, in the
/// line of counts): left out for 0 no vertices, 1 no host copy of the vertex
/// buffer, 2/3 its address or stride not aligned, 4..9 the index buffer (no
/// indices, no host copy, not aligned, not readable), 12..14 boxes; taken 15;
/// transforms 16 from the host copy, 17 staged, 18 none asked, 10 not readable
/// (none applied), 11 no host copy (none applied); quantised vertex buffers
/// read from title memory 19 with a scale of all zeroes, 20 with every vertex
/// the same, 21 with all of their bytes zero; transforms taken as recorded
/// (counted in 17) 22 that the title's memory no longer held when the build
/// was made, 23 of them with something there that is no transform.
static GEOM: [AtomicU64; 24] = [const { AtomicU64::new(0) }; 24];

/// What the builder's calls cost where the title makes them (its own threads), summed:
/// 0/1 prebuild-info calls and their ns, 2/3 build calls and ns, 4/5 rehydrate calls and
/// ns, 6/7 [`readable_len`] calls and ns (wherever they are made).
/// Why an update the title asked for became a full build: no source named,
/// the source not a live BLAS, built without updates, without update
/// scratch, other flags, other geometries that differ only in the host
/// index buffer's address, other geometries otherwise; and the postbuild
/// infos asked for: compacted sizes, others (issue #148).
static FALLBACK_WHY: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];

/// The geometries alike but for the host index buffers' addresses.
fn alike_but_index_buffers(a: &[GeomKey], b: &[GeomKey]) -> bool {
    let strip = |k: &GeomKey| {
        let mut k = k.clone();
        if let GeomKey::Triangles { index_buffer, .. } = &mut k {
            *index_buffer = 0;
        }
        k
    };
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| strip(x) == strip(y))
}

/// TLAS built together with others of their call ([`tlas_batch`]).
static TLAS_BATCHED: AtomicU64 = AtomicU64::new(0);

static RECORD: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

/// Adds a call and its time to [`RECORD`] when dropped.
struct Recorded(usize, std::time::Instant);

impl Recorded {
    fn new(at: usize) -> Self {
        Self(at, std::time::Instant::now())
    }
}

impl Drop for Recorded {
    fn drop(&mut self) {
        RECORD[self.0].fetch_add(1, Ordering::Relaxed);
        RECORD[self.0 + 1].fetch_add(self.1.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }
}
// 0: blas_builds, 1: blas_refits, 2: tlas_builds, 3: rehydrates, 4: copies,
// 5: evictions, 6: tlas_hits, 7: tlas_misses, 8: decoded_quant24_vbs,
// 9: decoded_meshlet_ibs, 10: blas_update_fallbacks, 11: blas_waves,
// 12: blas_prep_us, 13: tlas_prep_us, 14: bytes let go with evictions,
// 15: title buffer releases that held something of ours, 16: BLAS let go for
// being idle, 17: built again from a kept build, 18: samples read, 19: sampled
// instances naming a structure we did not have

fn create_default_buffer(
    device: &ID3D12Device,
    bytes: u64,
    flags: D3D12_RESOURCE_FLAGS,
    state: D3D12_RESOURCE_STATES,
) -> windows::core::Result<ID3D12Resource> {
    let mut res: Option<ID3D12Resource> = None;
    let width = bytes.max(256).next_multiple_of(256);
    // SAFETY: plain committed default buffer creation.
    unsafe {
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            },
            D3D12_HEAP_FLAG_NONE,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: width,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: flags,
                ..Default::default()
            },
            state,
            None,
            &mut res,
        )?;
    }
    res.ok_or_else(windows::core::Error::empty)
}

/// A persistently mapped readback buffer of `bytes`, created in the copy-dest state.
fn create_readback(device: &ID3D12Device, bytes: u64) -> Option<(ID3D12Resource, *mut std::ffi::c_void)> {
    let mut res: Option<ID3D12Resource> = None;
    // SAFETY: plain readback buffer creation + persistent map.
    unsafe {
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_READBACK,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: bytes,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut res,
            )
            .ok()?;
    }
    let rb = res?;
    let mut ptr = std::ptr::null_mut();
    // SAFETY: valid readback buffer mapping.
    unsafe { rb.Map(0, None, Some(&mut ptr)) }.ok()?;
    (!ptr.is_null()).then_some((rb, ptr))
}

/// A transition barrier of all of `resource` (not held by the barrier).
fn transition(
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed interface pointer, alive for the barrier's use.
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

impl HwRtManager {
    fn new(device: &ID3D12Device) -> windows::core::Result<Self> {
        let device5: ID3D12Device5 = device.cast()?;
        let code = crate::dxc::compile(&remap_source(instance_guard()), "remap", "cs_5_1")?;
        // SAFETY: compiled shader carries its own root signature.
        let (remap_root, remap_pso) = unsafe {
            let root: ID3D12RootSignature = device.CreateRootSignature(0, &code)?;
            let pso: ID3D12PipelineState =
                device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: code.as_ptr().cast(),
                        BytecodeLength: code.len(),
                    },
                    ..Default::default()
                })?;
            (root, pso)
        };

        // Build one valid 0-instance empty TLAS so unbound/missing TLAS slots
        // cleanly miss every ray without page faulting.
        let empty_tlas = Self::build_empty_tlas(device, &device5)?;
        let postbuild = create_default_buffer(
            device,
            4096,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )?;
        let stats = create_default_buffer(
            device,
            256,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )?;
        let stats_rb = {
            let mut res: Option<ID3D12Resource> = None;
            // SAFETY: plain readback buffer creation + persistent map.
            let ok = unsafe {
                device.CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_READBACK,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: 256,
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut res,
                )
            }
            .is_ok();
            if ok && let Some(rb) = res {
                let mut ptr = std::ptr::null_mut();
                // SAFETY: valid readback buffer mapping.
                if unsafe { rb.Map(0, None, Some(&mut ptr)) }.is_ok() && !ptr.is_null() {
                    Some((rb, ptr.cast::<u32>() as *const u32))
                } else {
                    None
                }
            } else {
                None
            }
        };

        tracing::info!(
            tier = raytracing_tier(device).0,
            empty_tlas = format_args!("{:#x}", empty_tlas.gpu_va),
            "hardware DXR 1.1 RT manager initialized (VICTORY_HWRT=1)"
        );

        Ok(HwRtManager {
            device: device.clone(),
            device5,
            remap_root,
            remap_pso,
            empty_tlas,
            as_map: RwLock::new(BTreeMap::new()),
            as_map_version: AtomicU64::new(1),
            blas_table: Mutex::new(CachedBlasTable::default()),
            decoded_ibs: RwLock::new(BTreeMap::new()),
            validated_ibs: RwLock::new(BTreeMap::new()),
            pool: Mutex::new(ScratchPool {
                scratch: None,
                instances: None,
                postbuild,
                stats,
                stats_rb,
            }),
            live: Mutex::new(Liveness::default()),
            recipes: Mutex::new(HashMap::new()),
        })
    }

    fn build_empty_tlas(
        device: &ID3D12Device,
        device5: &ID3D12Device5,
    ) -> windows::core::Result<Arc<HostAs>> {
        let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
            Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
            NumDescs: 0,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                InstanceDescs: 0,
            },
        };
        let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        // SAFETY: valid inputs and out pointer.
        unsafe { device5.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
        let size = info.ResultDataMaxSizeInBytes.max(256);
        let buffer = create_default_buffer(
            device,
            size,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        )?;
        let scratch = create_default_buffer(
            device,
            info.ScratchDataSizeInBytes.max(256),
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )?;
        // SAFETY: one-shot build of empty TLAS on a temporary direct queue.
        let gpu_va = unsafe {
            let gpu_va = buffer.GetGPUVirtualAddress();
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })?;
            let alloc: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList4 =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)?;
            list.BuildRaytracingAccelerationStructure(
                &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                    DestAccelerationStructureData: gpu_va,
                    Inputs: inputs,
                    SourceAccelerationStructureData: 0,
                    ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
                },
                None,
            );
            list.Close()?;
            let cl: ID3D12CommandList = list.cast()?;
            queue.ExecuteCommandLists(&[Some(cl)]);
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            queue.Signal(&fence, 1)?;
            while fence.GetCompletedValue() < 1 {
                std::thread::yield_now();
            }
            gpu_va
        };
        Ok(Arc::new(HostAs {
            kind: AsKind::Tlas,
            buffer,
            gpu_va,
            size,
            allow_update: false,
            base_flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0,
            update_scratch: 0,
            geom_keys: Vec::new(),
            num_descs: 0,
            seen_ms: AtomicU64::new(now_ms()),
            graveyard: Mutex::new(Vec::new()),
        }))
    }

    fn ensure_scratch(&self, list: &HostList, bytes: u64) -> Option<ID3D12Resource> {
        let need = bytes.max(256).next_multiple_of(65536);
        let mut pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((ref buf, cap)) = pool.scratch
            && cap >= need
        {
            list.keep(buf);
            return Some(buf.clone());
        }
        let alloc = need.next_power_of_two().max(4 << 20);
        let buf = create_default_buffer(
            &self.device,
            alloc,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )
        .ok()?;
        if let Some((old, _)) = pool.scratch.replace((buf.clone(), alloc)) {
            retire_resource(old);
        }
        list.keep(&buf);
        Some(buf)
    }

    fn ensure_instances(&self, list: &HostList, bytes: u64) -> Option<ID3D12Resource> {
        let need = bytes.max(256).next_multiple_of(4096);
        let mut pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((ref buf, cap)) = pool.instances
            && cap >= need
        {
            list.keep(buf);
            return Some(buf.clone());
        }
        let alloc = need.next_power_of_two().max(256 << 10);
        let buf = create_default_buffer(
            &self.device,
            alloc,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )
        .ok()?;
        if let Some((old, _)) = pool.instances.replace((buf.clone(), alloc)) {
            retire_resource(old);
        }
        list.keep(&buf);
        Some(buf)
    }

    /// Allocates or reuses a `HostAs` buffer for `console_va`.
    /// Never overwrites a buffer shared with a compacted/cloned copy
    /// (`Arc::strong_count > 1`).
    #[allow(clippy::too_many_arguments)]
    fn alloc_or_reuse_as(
        &self,
        console_va: u64,
        kind: AsKind,
        size: u64,
        allow_update: bool,
        base_flags: i32,
        update_scratch: u64,
        geom_keys: Vec<GeomKey>,
        num_descs: u32,
        force_new: bool,
        list: &HostList,
    ) -> Option<Arc<HostAs>> {
        let need = size.max(256).next_multiple_of(256);
        if !force_new {
            let map = self.as_map.read().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = map.get(&console_va)
                && existing.kind == kind
                && existing.size >= need
                && (kind == AsKind::Tlas
                    || (existing.allow_update == allow_update
                        && existing.base_flags == base_flags
                        && existing.update_scratch == update_scratch
                        && existing.num_descs == num_descs
                        && existing.geom_keys == geom_keys))
                && Arc::strong_count(existing) == 1
            {
                existing.stamp();
                return Some(existing.clone());
            }
        }
        // Round TLAS capacity up to a power of two so per-frame instance count
        // fluctuations reuse the same VRAM buffer and host GPU VA in place.
        let alloc_size = if kind == AsKind::Tlas {
            need.next_power_of_two().max(4096)
        } else {
            need
        };
        let buffer = create_default_buffer(
            &self.device,
            alloc_size,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        )
        .ok()?;
        // SAFETY: live resource.
        let gpu_va = unsafe { buffer.GetGPUVirtualAddress() };
        let entry = Arc::new(HostAs {
            kind,
            buffer,
            gpu_va,
            size: alloc_size,
            allow_update,
            base_flags,
            update_scratch,
            geom_keys,
            num_descs,
            seen_ms: AtomicU64::new(now_ms()),
            graveyard: Mutex::new(Vec::new()),
        });
        let replaced = {
            let mut map = self.as_map.write().unwrap_or_else(|e| e.into_inner());
            map.insert(console_va, entry.clone())
        };
        if let Some(old) = replaced {
            // A TLAS outgrown keeps what its last build may name until the new one's next build.
            if old.kind == AsKind::Tlas {
                let held = std::mem::take(&mut *old.graveyard.lock().unwrap_or_else(|e| e.into_inner()));
                entry.graveyard.lock().unwrap_or_else(|e| e.into_inner()).extend(held);
            }
            keep_replaced_on(list, &old);
        }
        if kind == AsKind::Blas {
            self.as_map_version.fetch_add(1, Ordering::Release);
        } else {
            if tlas_recheck() {
                // Pairs with the fence of `HostHeap::recheck_tlas_slot`: the new
                // TLAS is in the map before the slots are read.
                std::sync::atomic::fence(Ordering::SeqCst);
            }
            crate::descriptor::refresh_tlas_views(console_va, entry.gpu_va, &entry.buffer);
        }
        Some(entry)
    }

    /// Populates `dst_ptr` (write-combined `UPLOAD` buffer of `cap` `[u64; 2]`
    /// slots) with a linear-probing `console_blas_va -> host_blas_va` hash
    /// table. Rebuilds the table in cached CPU RAM only when `as_map_version`
    /// changes, then issues one sequential write-only `memcpy` into WC memory.
    fn fill_blas_table(&self, cap: u32, dst_ptr: *mut [u64; 2]) {
        let ver = self.as_map_version.load(Ordering::Acquire);
        let mut cached = self.blas_table.lock().unwrap_or_else(|e| e.into_inner());
        if cached.version != ver || cached.cap != cap || cached.entries.len() != cap as usize {
            cached.entries.resize(cap as usize, [0, 0]);
            cached.entries.fill([0, 0]);
            let mask = (cap - 1) as usize;
            let limit = (cap as usize * 3) / 4;
            let map = self.as_map.read().unwrap_or_else(|e| e.into_inner());
            let mut inserted = 0usize;
            for (&c_va, entry) in map.iter() {
                if entry.kind != AsKind::Blas || c_va == 0 {
                    continue;
                }
                if inserted >= limit {
                    break;
                }
                let mut slot = (hash_u64(c_va) as usize) & mask;
                for _ in 0..64 {
                    if cached.entries[slot][0] == 0 {
                        cached.entries[slot] = [c_va, entry.gpu_va];
                        inserted += 1;
                        break;
                    }
                    slot = (slot + 1) & mask;
                }
            }
            cached.version = ver;
            cached.cap = cap;
        }
        // SAFETY: `dst_ptr` points to `cap` writable `[u64; 2]` slots from `deferred_upload`.
        unsafe {
            std::ptr::copy_nonoverlapping(cached.entries.as_ptr(), dst_ptr, cap as usize);
        }
    }

    /// Keeps the full builds among `builds` ([`HwRtManager::recipes`]); an update
    /// into another address takes its source's.
    fn keep_recipes(&self, builds: &[OwnedBuild]) {
        if idle_ms() == 0 {
            return;
        }
        let mut recipes = self.recipes.lock().unwrap_or_else(|e| e.into_inner());
        for b in builds {
            if b.dest_va == 0 || b.is_tlas || b.geometries.is_empty() {
                continue;
            }
            // Xbox build flags carry the PC bits; 0x20 is PERFORM_UPDATE.
            if b.flags & 0x20 == 0 {
                recipes.insert(
                    b.dest_va,
                    OwnedBuild {
                        source_va: 0,
                        postbuild: Vec::new(),
                        ..b.clone()
                    },
                );
            } else if b.source_va != 0
                && b.source_va != b.dest_va
                && !recipes.contains_key(&b.dest_va)
                && let Some(mut r) = recipes.get(&b.source_va).cloned()
            {
                r.dest_va = b.dest_va;
                recipes.insert(b.dest_va, r);
            }
        }
        // Builds of addresses long gone: dropped when they pile up (a TLAS naming
        // one of those again is not expected; it would only miss its BLAS).
        if recipes.len() > 400_000 {
            let map = self.as_map.read().unwrap_or_else(|e| e.into_inner());
            recipes.retain(|va, _| map.contains_key(va));
        }
    }

    /// The buffer the remap shader writes each instance's BLAS address to (kept
    /// on `list`; at least `total` bytes, the TLAS of one call each at their
    /// own place in it), and, when the TLAS at `tlas_va` is due a sample, the
    /// readback buffer to copy them into (its slot now in flight).
    fn sample_target(
        &self,
        list: &HostList,
        tlas_va: u64,
        n: u32,
        now: u64,
        total: u64,
    ) -> Option<(ID3D12Resource, Option<ID3D12Resource>)> {
        let bytes = u64::from(n) * 8;
        let mut lv = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let need = bytes.max(total).max(256);
        if lv.seen.as_ref().is_none_or(|(_, cap)| *cap < need) {
            let alloc = need.next_power_of_two().max(64 << 10);
            let buf = create_default_buffer(
                &self.device,
                alloc,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )
            .ok()?;
            if let Some((old, _)) = lv.seen.replace((buf, alloc)) {
                retire_resource(old);
            }
        }
        let seen = lv.seen.as_ref()?.0.clone();
        list.keep(&seen);
        let due = match lv.sampled.iter_mut().find(|(va, _)| *va == tlas_va) {
            Some((_, last)) if now.saturating_sub(*last) < SAMPLE_EVERY_MS => false,
            Some((_, last)) => {
                *last = now;
                true
            }
            None => {
                if lv.sampled.len() >= 64 {
                    lv.sampled.remove(0);
                }
                lv.sampled.push((tlas_va, now));
                true
            }
        };
        if !due || n == 0 {
            return Some((seen, None));
        }
        let slot = if let Some(i) = lv.slots.iter().position(|s| s.n == 0 && s.cap >= bytes) {
            Some(i)
        } else {
            let cap = bytes.next_power_of_two().max(64 << 10);
            let free_small = lv.slots.iter().position(|s| s.n == 0);
            if free_small.is_none() && lv.slots.len() >= SAMPLE_SLOTS {
                None
            } else if let Some((rb, ptr)) = create_readback(&self.device, cap) {
                let slot = SeenSlot {
                    rb,
                    ptr: ptr.cast::<u64>() as *const u64,
                    cap,
                    n: 0,
                    recorded_ms: 0,
                };
                if let Some(i) = free_small {
                    // Free: read SAMPLE_READ_AFTER_MS after its last copy (a list still running it keeps the old buffer).
                    let old = std::mem::replace(&mut lv.slots[i], slot);
                    retire_resource(old.rb);
                    Some(i)
                } else {
                    lv.slots.push(slot);
                    Some(lv.slots.len() - 1)
                }
            } else {
                None
            }
        };
        let Some(i) = slot else {
            return Some((seen, None));
        };
        let s = &mut lv.slots[i];
        s.n = n;
        s.recorded_ms = now;
        list.keep(&s.rb);
        Some((seen, Some(s.rb.clone())))
    }

    /// Liveness: reads the sampled TLAS instance addresses old enough to have
    /// been copied, stamps the BLAS they name, and lets go of those idle for
    /// [`idle_ms`] ([`HwRtManager::sweep`]). Returns the kept builds of named
    /// BLAS we had let go, to build again before this TLAS.
    fn harvest(&self, now: u64) -> Vec<OwnedBuild> {
        let mut named: Vec<(u64, u64)> = Vec::new();
        {
            let mut lv = self.live.lock().unwrap_or_else(|e| e.into_inner());
            for slot in lv.slots.iter_mut() {
                if slot.n == 0 || now.saturating_sub(slot.recorded_ms) < SAMPLE_READ_AFTER_MS {
                    continue;
                }
                // SAFETY: persistently mapped readback buffer of `cap >= n * 8`
                // bytes; its copy was recorded SAMPLE_READ_AFTER_MS ago (a copy not yet run
                // leaves older addresses: only stamps a little late).
                let vas = unsafe { std::slice::from_raw_parts(slot.ptr, slot.n as usize) };
                named.extend(vas.iter().map(|&va| (va, slot.recorded_ms)));
                slot.n = 0;
                STATS[18].fetch_add(1, Ordering::Relaxed);
            }
        }
        let mut rebuild = Vec::new();
        if !named.is_empty() {
            // One per address, its newest stamp.
            named.sort_unstable_by_key(|&(va, t)| (va, std::cmp::Reverse(t)));
            named.dedup_by_key(|e| e.0);
            let mut missing = Vec::new();
            let mut known = 0u64;
            {
                let map = self.as_map.read().unwrap_or_else(|e| e.into_inner());
                for &(va, t) in &named {
                    if va == 0 {
                        continue;
                    }
                    match map.get(&va) {
                        Some(e) if e.kind == AsKind::Blas => {
                            e.seen_ms.fetch_max(t, Ordering::Relaxed);
                            known += 1;
                        }
                        Some(_) => {}
                        None => missing.push(va),
                    }
                }
            }
            STATS[19].fetch_add(missing.len() as u64, Ordering::Relaxed);
            if known > 0 {
                let mut lv = self.live.lock().unwrap_or_else(|e| e.into_inner());
                if lv.first_ok_ms == 0 {
                    lv.first_ok_ms = now;
                }
                lv.last_ok_ms = now;
            }
            if !missing.is_empty() {
                let recipes = self.recipes.lock().unwrap_or_else(|e| e.into_inner());
                rebuild.extend(
                    missing
                        .iter()
                        .filter_map(|va| recipes.get(va).cloned())
                        .take(REBUILDS_PER_HARVEST),
                );
            }
        }
        self.sweep(now);
        rebuild
    }

    /// At most once a second: lets go of BLAS idle for [`idle_ms`] (only while
    /// sampling works and has run that long), into the graveyard of every TLAS
    /// built lately; TLAS not built for [`STALE_TLAS_MS`] let their graveyard go.
    fn sweep(&self, now: u64) {
        let idle = idle_ms();
        let may_evict = {
            let mut lv = self.live.lock().unwrap_or_else(|e| e.into_inner());
            if now.saturating_sub(lv.last_sweep_ms) < 1000 {
                return;
            }
            lv.last_sweep_ms = now;
            idle > 0
                && lv.first_ok_ms != 0
                && now.saturating_sub(lv.first_ok_ms) >= idle
                && now.saturating_sub(lv.last_ok_ms) <= 3000
        };
        let cutoff = now.saturating_sub(idle);
        let mut gone: Vec<Arc<HostAs>> = Vec::new();
        let mut stale: Vec<Arc<HostAs>> = Vec::new();
        {
            let mut map = self.as_map.write().unwrap_or_else(|e| e.into_inner());
            if may_evict {
                let keys: Vec<u64> = map
                    .iter()
                    .filter(|(_, e)| e.kind == AsKind::Blas && e.seen_ms.load(Ordering::Relaxed) < cutoff)
                    .map(|(&va, _)| va)
                    .collect();
                gone.extend(keys.iter().filter_map(|va| map.remove(va)));
            }
            for t in map.values() {
                if t.kind != AsKind::Tlas {
                    continue;
                }
                let mut held = t.graveyard.lock().unwrap_or_else(|e| e.into_inner());
                if now.saturating_sub(t.seen_ms.load(Ordering::Relaxed)) > STALE_TLAS_MS {
                    stale.append(&mut held);
                } else {
                    held.extend(gone.iter().cloned());
                }
            }
        }
        // Decoded index buffers (system memory) no build used for as long go too:
        // each list that used one holds it until it ran.
        let ibs_gone: Vec<Arc<DecodedIb>> = if may_evict {
            let mut ibs = self.decoded_ibs.write().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<_> = ibs
                .iter()
                .filter(|(_, ib)| ib.used_ms.load(Ordering::Relaxed) < cutoff)
                .map(|(&k, _)| k)
                .collect();
            keys.iter().filter_map(|k| ibs.remove(k)).collect()
        } else {
            Vec::new()
        };
        drop(ibs_gone);
        if !gone.is_empty() {
            self.as_map_version.fetch_add(1, Ordering::Release);
            STATS[16].fetch_add(gone.len() as u64, Ordering::Relaxed);
            let mut seen = HashSet::with_capacity(gone.len());
            let bytes: u64 = gone
                .iter()
                .filter(|e| seen.insert(e.gpu_va))
                .map(|e| e.size)
                .sum();
            STATS[14].fetch_add(bytes, Ordering::Relaxed);
        }
        // Each retires its buffer past the submissions running now when its last holder goes.
        drop(gone);
        drop(stale);
    }

    /// Looks up or decodes a Rockstar meshlet index buffer (`IndexFormat == 53`)
    /// into a cached host `UPLOAD` buffer (in system RAM under `no_upload_hvv`),
    /// avoiding repeated CPU decodes on per-frame skinned BLAS updates.
    fn cached_meshlet_ib(
        &self,
        list: &HostList,
        ib_va: u64,
        icount: u32,
        vertex_count: u32,
        flip_winding: bool,
    ) -> Option<(u64, u32)> {
        let key = (ib_va & !3, icount, vertex_count, flip_winding);
        {
            let cache = self.decoded_ibs.read().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = cache.get(&key) {
                list.keep(&entry.buffer);
                entry.used_ms.fetch_max(now_ms(), Ordering::Relaxed);
                return Some((entry.gpu_va, entry.icount));
            }
        }
        let mut bytes = Vec::new();
        let (_, decoded_icount) =
            decode_rockstar_meshlet_ib(ib_va, icount, vertex_count, flip_winding, &mut bytes)?;
        let width = (bytes.len() as u64).max(256).next_multiple_of(256);
        let mut res: Option<ID3D12Resource> = None;
        // SAFETY: plain committed UPLOAD buffer creation + one-shot fill + Unmap.
        let entry = unsafe {
            self.device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_UPLOAD,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: width,
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                    None,
                    &mut res,
                )
                .ok()?;
            let buffer = res?;
            let mut ptr = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut ptr)).ok()?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
            buffer.Unmap(0, None);
            let gpu_va = buffer.GetGPUVirtualAddress();
            Arc::new(DecodedIb {
                buffer,
                gpu_va,
                icount: decoded_icount,
                used_ms: AtomicU64::new(now_ms()),
            })
        };
        list.keep(&entry.buffer);
        let ret = (entry.gpu_va, entry.icount);
        let mut cache = self.decoded_ibs.write().unwrap_or_else(|e| e.into_inner());
        cache.insert(key, entry);
        STATS[9].fetch_add(1, Ordering::Relaxed);
        Some(ret)
    }

    fn emit_blas_wave(
        &self,
        list: &HostList,
        list4: &ID3D12GraphicsCommandList4,
        wave: &mut Vec<ReadyBlas<'_>>,
        wave_scratch: u64,
    ) {
        if wave.is_empty() {
            return;
        }
        let Some(scratch) = self.ensure_scratch(list, wave_scratch) else {
            wave.clear();
            return;
        };
        // SAFETY: live scratch buffer kept on `list`.
        let scratch_base = unsafe { scratch.GetGPUVirtualAddress() };
        let uav_barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            ..Default::default()
        };

        for r in wave.iter() {
            list.keep(&r.dest_as.buffer);
            if let Some(ref src) = r.src_as {
                list.keep(&src.buffer);
            }
            let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
                Flags: r.flags,
                NumDescs: r.geoms.len() as u32,
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                    pGeometryDescs: r.geoms.as_ptr(),
                },
            };


            // SAFETY: open list, live resources kept on `list`, disjoint scratch slices.
            unsafe {
                list4.BuildRaytracingAccelerationStructure(
                    &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                        DestAccelerationStructureData: r.dest_as.gpu_va,
                        Inputs: inputs,
                        SourceAccelerationStructureData: r.source_gpu_va,
                        ScratchAccelerationStructureData: scratch_base + r.scratch_off,
                    },
                    None,
                );
            }
        }
        // One UAV barrier completes all concurrent BLAS builds/refits in this wave.
        // SAFETY: open list.
        unsafe { list4.ResourceBarrier(&[uav_barrier]) };
        STATS[11].fetch_add(1, Ordering::Relaxed);

        let mut builds = 0u64;
        let mut refits = 0u64;
        let mut fallbacks = 0u64;
        for r in wave.drain(..) {
            if !r.postbuild.is_empty() {
                self.emit_postbuild(list, list4, r.dest_as.gpu_va, r.postbuild);
            }
            if r.is_refit {
                refits += 1;
            } else if r.was_update_req {
                fallbacks += 1;
            } else {
                builds += 1;
            }
        }
        if builds > 0 {
            STATS[0].fetch_add(builds, Ordering::Relaxed);
        }
        if refits > 0 {
            STATS[1].fetch_add(refits, Ordering::Relaxed);
        }
        if fallbacks > 0 {
            STATS[10].fetch_add(fallbacks, Ordering::Relaxed);
        }
    }

    fn flush_blas_batch(
        &self,
        list: &HostList,
        list4: &ID3D12GraphicsCommandList4,
        stage: &mut Vec<u8>,
        prepared: &mut Vec<PreparedBlas<'_>>,
    ) {
        if prepared.is_empty() {
            stage.clear();
            return;
        }
        let stage_base = if !stage.is_empty() {
            let bytes = std::mem::take(stage);
            let len = bytes.len() as u64;
            let Some(buf) = deferred_upload(list, len, move |dst| {
                // SAFETY: `deferred_upload` allocated `len` writable bytes.
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, bytes.len());
                }
            }) else {
                prepared.clear();
                return;
            };
            if upload_kept_twice() {
                list.keep(&buf);
            }
            // SAFETY: live upload buffer, the list's until it is reset.
            unsafe { buf.GetGPUVirtualAddress() }
        } else {
            0
        };

        let uav_barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            ..Default::default()
        };
        // Ensure prior skinning/compute writes to VBs/IBs and prior BLAS builds
        // are visible to this batch.
        // SAFETY: open list.
        unsafe { list4.ResourceBarrier(&[uav_barrier]) };

        const ALLOW_UPDATE: i32 =
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0;
        const ALLOW_COMPACT: i32 =
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION.0;
        const PERFORM_UPDATE: i32 =
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0;
        // Cap per-wave scratch at 32 MiB so huge static rehydrate bursts stay
        // VRAM-friendly while per-frame dynamic refit batches run in 1 wave.
        const MAX_WAVE_SCRATCH: u64 = 32 << 20;

        let refit_on = blas_refit_enabled();
        let mut wave: Vec<ReadyBlas<'_>> = Vec::with_capacity(prepared.len());
        let mut wave_scratch = 0u64;

        for pb in prepared.drain(..) {
            let mut host_geoms = pb.geoms;
            if stage_base != 0 {
                for (gi, kind) in pb.patches {
                    // SAFETY: patched entries are always `TRIANGLES` descriptors.
                    let tri = unsafe { &mut host_geoms[gi].Anonymous.Triangles };
                    match kind {
                        1 => tri.VertexBuffer.StartAddress += stage_base,
                        2 => tri.IndexBuffer += stage_base,
                        3 => tri.Transform3x4 += stage_base,
                        _ => {}
                    }
                }
            }
            let geom_keys = geom_keys_from_descs(&host_geoms);
            // If the title requested PERFORM_UPDATE, ensure ALLOW_UPDATE is set
            // so even a first-time fallback rebuild is refittable on subsequent frames.
            let mut cur_base_flags = pb.flags.0 & !PERFORM_UPDATE;
            if pb.was_update_req {
                cur_base_flags |= ALLOW_UPDATE;
            }

            // Attempt a spec-compliant DXR 1.1 BLAS PERFORM_UPDATE refit when
            // source exists with ALLOW_UPDATE, identical base flags, and exact
            // geometry topology parity (no PrebuildInfo COM call needed!).
            let refit_match: Option<(Arc<HostAs>, Arc<HostAs>, i32, u64)> = if pb.was_update_req
                && refit_on
                && pb.source_va != 0
            {
                enum RefitPlan {
                    Ready(Arc<HostAs>, Arc<HostAs>, i32, u64),
                    AllocDest(Arc<HostAs>),
                    None,
                }
                let plan = {
                    let map = self.as_map.read().unwrap_or_else(|e| e.into_inner());
                    if let Some(src_entry) = map.get(&pb.source_va)
                        && src_entry.kind == AsKind::Blas
                        && src_entry.allow_update
                        && src_entry.update_scratch > 0
                        && (cur_base_flags & !ALLOW_COMPACT)
                            == (src_entry.base_flags & !ALLOW_COMPACT)
                        && src_entry.geom_keys == geom_keys
                    {
                        let uf = src_entry.base_flags | PERFORM_UPDATE;
                        let us = src_entry.update_scratch;
                        if pb.dest_va == pb.source_va && Arc::strong_count(src_entry) == 1 {
                            let a = src_entry.clone();
                            RefitPlan::Ready(a.clone(), a, uf, us)
                        } else if let Some(dst_entry) = map.get(&pb.dest_va)
                            && dst_entry.kind == AsKind::Blas
                            && dst_entry.gpu_va != src_entry.gpu_va
                            && dst_entry.size >= src_entry.size
                            && dst_entry.allow_update == src_entry.allow_update
                            && dst_entry.base_flags == src_entry.base_flags
                            && dst_entry.update_scratch == src_entry.update_scratch
                            && dst_entry.geom_keys == src_entry.geom_keys
                            && Arc::strong_count(dst_entry) == 1
                        {
                            RefitPlan::Ready(src_entry.clone(), dst_entry.clone(), uf, us)
                        } else {
                            RefitPlan::AllocDest(src_entry.clone())
                        }
                    } else {
                        RefitPlan::None
                    }
                };
                match plan {
                    RefitPlan::Ready(src_as, dest_as, uf, us) => Some((src_as, dest_as, uf, us)),
                    RefitPlan::AllocDest(src_as) => self
                        .alloc_or_reuse_as(
                            pb.dest_va,
                            AsKind::Blas,
                            src_as.size,
                            src_as.allow_update,
                            src_as.base_flags,
                            src_as.update_scratch,
                            src_as.geom_keys.clone(),
                            src_as.num_descs,
                            true,
                            list,
                        )
                        .map(|dest_as| {
                            let uf = src_as.base_flags | PERFORM_UPDATE;
                            let us = src_as.update_scratch;
                            (src_as, dest_as, uf, us)
                        }),
                    RefitPlan::None => None,
                }
            } else {
                None
            };
            if pb.was_update_req && refit_on && refit_match.is_none() {
                let why = if pb.source_va == 0 {
                    0
                } else {
                    let map = self.as_map.read().unwrap_or_else(|e| e.into_inner());
                    match map.get(&pb.source_va) {
                        Some(s) if s.kind != AsKind::Blas => 1,
                        None => 1,
                        Some(s) if !s.allow_update => 2,
                        Some(s) if s.update_scratch == 0 => 3,
                        Some(s) if (cur_base_flags & !ALLOW_COMPACT) != (s.base_flags & !ALLOW_COMPACT) => 4,
                        Some(s) if s.geom_keys != geom_keys && alike_but_index_buffers(&s.geom_keys, &geom_keys) => 5,
                        Some(s) if s.geom_keys != geom_keys => 6,
                        // (A destination that could not be made.)
                        Some(_) => 3,
                    }
                };
                FALLBACK_WHY[why].fetch_add(1, Ordering::Relaxed);
            }

            let (ready_flags, dest_as, src_as, source_gpu_va, scratch_need, is_refit) =
                if let Some((src_as, dest_as, update_flags, update_scratch)) = refit_match {
                    let src_va = src_as.gpu_va;
                    (
                        D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS(update_flags),
                        dest_as,
                        Some(src_as),
                        src_va,
                        update_scratch,
                        true,
                    )
                } else {
                    let build_flags =
                        D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS(cur_base_flags);
                    let allow_update = (cur_base_flags & ALLOW_UPDATE) != 0;
                    let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
                        Flags: build_flags,
                        NumDescs: host_geoms.len() as u32,
                        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                            pGeometryDescs: host_geoms.as_ptr(),
                        },
                    };
                    let mut info =
                        D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
                    // SAFETY: valid inputs and out pointer.
                    unsafe {
                        self.device5
                            .GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info)
                    };
                    let update_scratch = if allow_update {
                        info.UpdateScratchDataSizeInBytes
                    } else {
                        0
                    };
                    let Some(dest_as) = self.alloc_or_reuse_as(
                        pb.dest_va,
                        AsKind::Blas,
                        info.ResultDataMaxSizeInBytes,
                        allow_update,
                        cur_base_flags,
                        update_scratch,
                        geom_keys,
                        host_geoms.len() as u32,
                        false,
                        list,
                    ) else {
                        continue;
                    };
                    (
                        build_flags,
                        dest_as,
                        None,
                        0,
                        info.ScratchDataSizeInBytes,
                        false,
                    )
                };

            // Built or refitted by the title: in use.
            dest_as.stamp();
            let need_aligned = scratch_need.max(256).next_multiple_of(256);
            let dest_gpu = dest_as.gpu_va;
            let hazard = wave.iter().any(|w| {
                w.dest_as.gpu_va == dest_gpu
                    || (source_gpu_va != 0 && w.dest_as.gpu_va == source_gpu_va)
                    || (w.source_gpu_va != 0 && w.source_gpu_va == dest_gpu)
            });
            if !wave.is_empty() && (hazard || wave_scratch + need_aligned > MAX_WAVE_SCRATCH) {
                self.emit_blas_wave(list, list4, &mut wave, wave_scratch);
                wave_scratch = 0;
            }
            let scratch_off = wave_scratch;
            wave_scratch += need_aligned;
            wave.push(ReadyBlas {
                was_update_req: pb.was_update_req,
                is_refit,
                flags: ready_flags,
                geoms: host_geoms,
                dest_as,
                src_as,
                source_gpu_va,
                scratch_off,
                postbuild: pb.postbuild,
            });
        }
        self.emit_blas_wave(list, list4, &mut wave, wave_scratch);
    }

    fn execute_blas_batch(&self, list: &HostList, builds: &[OwnedBuild]) {
        let _span = crate::timeline::span("hwrt: BLAS batch");
        #[cfg(feature = "diagnostics")]
        let _stamps = BuildStamps::new(list, 1, "hwrt: bottom-level builds");
        let Ok(list4) = list.list.cast::<ID3D12GraphicsCommandList4>() else {
            return;
        };
        let started = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        list.note_op(|| format!("hwrt blas-batch of {}", builds.len()));
        let mut stage: Vec<u8> = Vec::new();
        let mut prepared: Vec<PreparedBlas<'_>> = Vec::with_capacity(builds.len().min(64));

        for b in builds {
            if b.dest_va == 0 || b.is_tlas {
                continue;
            }
            let want_compaction = b.postbuild.iter().any(|&(_, kind)| kind == 0);
            let mut flags = pc_build_flags(b.flags, want_compaction);
            let was_update_req = (flags.0 as u32
                & D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32)
                != 0;
            // Clear PERFORM_UPDATE during geometry preparation; `flush_blas_batch`
            // re-enables it only when DXR 1.1 flag/topology parity is verified.
            flags.0 &= !D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0;

            let mut host_geoms: Vec<D3D12_RAYTRACING_GEOMETRY_DESC> =
                Vec::with_capacity(b.geometries.len());
            let mut patches: Vec<(usize, u8)> = Vec::new();

            for g in &b.geometries {
                match *g {
                    OwnedGeometry::Triangles {
                        flags: gflags,
                        transform3x4,
                        index_format,
                        vertex_format,
                        index_count,
                        vertex_count,
                        index_buffer,
                        vertex_buffer,
                        vertex_stride,
                        tx_copy,
                    } => {
                        if vertex_buffer == 0 || vertex_count == 0 {
                            GEOM[0].fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        // Bit 15 of StrideInBytes is Rockstar's winding-flip flag
                        // for meshlet index buffers (`LoadTriangles`: `s14 >> 15`).
                        let flip_winding = (vertex_stride & 0x8000) != 0;
                        let actual_stride = vertex_stride & 0x7FFF;

                        let (vfmt, host_vb, vstride, vb_staged) =
                            if vertex_format == ROCKSTAR_QUANT24_VFMT {
                                let Some((vb_off, bias, scale, swizzle, first_pos)) =
                                    decode_rockstar_quant24_vb(
                                        vertex_buffer,
                                        vertex_count,
                                        actual_stride,
                                        &mut stage,
                                    )
                                else {
                                    static BAD_Q24: AtomicU64 = AtomicU64::new(0);
                                    if BAD_Q24.fetch_add(1, Ordering::Relaxed) < 16 {
                                        tracing::warn!(
                                            rehydrate = b.is_rehydrate,
                                            dest = format_args!("{:#x}", b.dest_va),
                                            vb = format_args!("{vertex_buffer:#x}"),
                                            vertex_count,
                                            actual_stride,
                                            "hwrt: failed to decode Rockstar quant24 VB; skipping geometry"
                                        );
                                    }
                                    continue;
                                };
                                let qn = STATS[8].fetch_add(1, Ordering::Relaxed);
                                if qn < 6 {
                                    tracing::debug!(
                                        idx = qn,
                                        rehydrate = b.is_rehydrate,
                                        dest = format_args!("{:#x}", b.dest_va),
                                        vcount = vertex_count,
                                        swizzle,
                                        bias = ?bias,
                                        scale = ?scale,
                                        v0 = ?first_pos,
                                        "hwrt: decoded Rockstar quant24 3D vertex buffer"
                                    );
                                }
                                (DXGI_FORMAT_R32G32B32_FLOAT, vb_off, 12u64, true)
                            } else {
                                let vfmt = pc_vertex_format(vertex_format);
                                let Some(valign) = dxr_vertex_align(vfmt) else {
                                    static BAD_FMT: AtomicU64 = AtomicU64::new(0);
                                    if BAD_FMT.fetch_add(1, Ordering::Relaxed) < 16 {
                                        tracing::warn!(
                                            console_fmt = vertex_format,
                                            pc_fmt = vfmt.0,
                                            rehydrate = b.is_rehydrate,
                                            "hwrt: unsupported BLAS vertex format; skipping geometry"
                                        );
                                    }
                                    continue;
                                };
                                let fmt_sz = format_bytes(vfmt);
                                let vstride = if actual_stride != 0 {
                                    actual_stride
                                } else {
                                    fmt_sz
                                };
                                let vbytes = u64::from(vertex_count.saturating_sub(1))
                                    .saturating_mul(vstride)
                                    .saturating_add(fmt_sz.max(vstride))
                                    .max(16);
                                let Some(sh) = crate::shadow::find(vertex_buffer, vbytes) else {
                                    GEOM[1].fetch_add(1, Ordering::Relaxed);
                                    continue;
                                };
                                if sh.written() && skin_here() {
                                    note_rt_source(sh.id());
                                }
                                sh.refresh(list, vertex_buffer, vbytes);
                                list.keep(&sh.buffer);
                                let host_vb = sh.gpu(vertex_buffer);
                                if host_vb == 0
                                    || !host_vb.is_multiple_of(valign)
                                    || !vstride.is_multiple_of(valign)
                                {
                                    GEOM[2].fetch_add(1, Ordering::Relaxed);
                                    continue;
                                }
                                (vfmt, host_vb, vstride, false)
                            };

                        let (host_ib, icount, ifmt_eff, vcount_eff, ib_staged) =
                            if index_format == ROCKSTAR_MESHLET_IFMT {
                                if index_buffer == 0 || index_count < 3 {
                                    GEOM[3].fetch_add(1, Ordering::Relaxed);
                                    continue;
                                }
                                if !b.is_rehydrate {
                                    // Dynamic/skinned BLASes rebuild every frame with the same
                                    // immutable meshlet IB: cache the decoded buffer once.
                                    let Some((ib_gpu, decoded_icount)) = self.cached_meshlet_ib(
                                        list,
                                        index_buffer,
                                        index_count,
                                        vertex_count,
                                        flip_winding,
                                    ) else {
                                        static BAD_MIB: AtomicU64 = AtomicU64::new(0);
                                        if BAD_MIB.fetch_add(1, Ordering::Relaxed) < 16 {
                                            tracing::warn!(
                                                rehydrate = b.is_rehydrate,
                                                dest = format_args!("{:#x}", b.dest_va),
                                                ib = format_args!("{index_buffer:#x}"),
                                                index_count,
                                                vertex_count,
                                                "hwrt: failed to decode Rockstar meshlet IB; skipping geometry"
                                            );
                                        }
                                        GEOM[4].fetch_add(1, Ordering::Relaxed);
                                        continue;
                                    };
                                    (ib_gpu, decoded_icount, DXGI_FORMAT_R16_UINT, vertex_count, false)
                                } else {
                                    // Static rehydrated BLASes are built once: pack into the
                                    // shared batch upload chunk without allocating per-mesh buffers.
                                    let Some((ib_off, decoded_icount)) = decode_rockstar_meshlet_ib(
                                        index_buffer,
                                        index_count,
                                        vertex_count,
                                        flip_winding,
                                        &mut stage,
                                    ) else {
                                        static BAD_MIB: AtomicU64 = AtomicU64::new(0);
                                        if BAD_MIB.fetch_add(1, Ordering::Relaxed) < 16 {
                                            tracing::warn!(
                                                rehydrate = b.is_rehydrate,
                                                dest = format_args!("{:#x}", b.dest_va),
                                                ib = format_args!("{index_buffer:#x}"),
                                                index_count,
                                                vertex_count,
                                                "hwrt: failed to decode Rockstar meshlet IB; skipping geometry"
                                            );
                                        }
                                        continue;
                                    };
                                    STATS[9].fetch_add(1, Ordering::Relaxed);
                                    (ib_off, decoded_icount, DXGI_FORMAT_R16_UINT, vertex_count, true)
                                }
                            } else {
                                let ifmt = pc_index_format(index_format);
                                if index_count > 0
                                    || (index_buffer != 0 && ifmt != DXGI_FORMAT_UNKNOWN)
                                {
                                    if index_buffer == 0
                                        || index_count < 3
                                        || !matches!(
                                            ifmt,
                                            DXGI_FORMAT_R16_UINT | DXGI_FORMAT_R32_UINT
                                        )
                                    {
                                        GEOM[5].fetch_add(1, Ordering::Relaxed);
                                        continue;
                                    }
                                    let icount = (index_count / 3) * 3;
                                    let isize = if ifmt == DXGI_FORMAT_R16_UINT { 2u64 } else { 4u64 };
                                    let ibytes = u64::from(icount).saturating_mul(isize).max(4);
                                    let Some(sh) = crate::shadow::find(index_buffer, ibytes) else {
                                        GEOM[6].fetch_add(1, Ordering::Relaxed);
                                        continue;
                                    };
                                    sh.refresh(list, index_buffer, ibytes);
                                    list.keep(&sh.buffer);
                                    let host_ib = sh.gpu(index_buffer);
                                    if host_ib == 0 || !host_ib.is_multiple_of(isize) {
                                        GEOM[7].fetch_add(1, Ordering::Relaxed);
                                        continue;
                                    }
                                    let mut eff_vc = vertex_count;
                                    // Guard against OOB indices in CPU-readable index buffers.
                                    // Shared terrain/patch pools sometimes pass a sub-patch
                                    // `vertex_count` smaller than `max_idx + 1`: expand the
                                    // vertex count when the same shadow buffer covers it.
                                    // On DXR 1.1 updates (`was_update_req`), index buffers are
                                    // immutable by spec, so reuse the cached `max_idx` to avoid
                                    // per-frame `VirtualQuery` + linear CPU index scans.
                                    let ib_key = (index_buffer, icount, ifmt.0);
                                    let cached_max = if was_update_req {
                                        self.validated_ibs
                                            .read()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .get(&ib_key)
                                            .copied()
                                    } else {
                                        None
                                    };
                                    let scanned_max = if let Some(m) = cached_max {
                                        Some(m)
                                    } else if title_readable(index_buffer, ibytes) {
                                        let m: u32 = if ifmt == DXGI_FORMAT_R16_UINT {
                                            // SAFETY: `title_readable` verified `ibytes`.
                                            unsafe {
                                                std::slice::from_raw_parts(
                                                    index_buffer as *const u16,
                                                    icount as usize,
                                                )
                                            }
                                            .iter()
                                            .copied()
                                            .max()
                                            .map_or(0, u32::from)
                                        } else {
                                            // SAFETY: `title_readable` verified `ibytes`.
                                            unsafe {
                                                std::slice::from_raw_parts(
                                                    index_buffer as *const u32,
                                                    icount as usize,
                                                )
                                            }
                                            .iter()
                                            .copied()
                                            .max()
                                            .unwrap_or(0)
                                        };
                                        if !b.is_rehydrate {
                                            self.validated_ibs
                                                .write()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .insert(ib_key, m);
                                        }
                                        Some(m)
                                    } else {
                                        None
                                    };
                                    if let Some(max_idx) = scanned_max
                                        && max_idx >= vertex_count
                                    {
                                        let exp_vc = max_idx.saturating_add(1);
                                        let exp_bytes = u64::from(max_idx)
                                            .saturating_mul(vstride)
                                            .saturating_add(format_bytes(vfmt).max(vstride));
                                        if !vb_staged
                                            && let Some(sh_exp) =
                                                crate::shadow::find(vertex_buffer, exp_bytes)
                                            && sh_exp.gpu(vertex_buffer) == host_vb
                                        {
                                            sh_exp.refresh(list, vertex_buffer, exp_bytes);
                                            list.keep(&sh_exp.buffer);
                                            eff_vc = exp_vc;
                                        } else {
                                            static OOB_IB: AtomicU64 = AtomicU64::new(0);
                                            if OOB_IB.fetch_add(1, Ordering::Relaxed) < 16 {
                                                tracing::warn!(
                                                    rehydrate = b.is_rehydrate,
                                                    dest = format_args!("{:#x}", b.dest_va),
                                                    console_ifmt = index_format,
                                                    vertex_count,
                                                    icount,
                                                    max_idx,
                                                    "hwrt: BLAS standard IB has OOB index; skipping geometry"
                                                );
                                            }
                                            GEOM[8].fetch_add(1, Ordering::Relaxed);
                                            continue;
                                        }
                                    }
                                    (host_ib, icount, ifmt, eff_vc, false)
                                } else {
                                    let vc = (vertex_count / 3) * 3;
                                    if vc < 3 {
                                        GEOM[9].fetch_add(1, Ordering::Relaxed);
                                        continue;
                                    }
                                    (0, 0, DXGI_FORMAT_UNKNOWN, vc, false)
                                }
                            };

                        // Counted (with the copy or without): a recorded transform the
                        // title's memory no longer holds, and what it holds now being no
                        // transform.
                        if let Some(words) = tx_copy {
                            if title_readable(transform3x4, 48) {
                                // SAFETY: `title_readable(transform3x4, 48)` verified.
                                let now = unsafe { (transform3x4 as *const [u32; 12]).read_unaligned() };
                                if now != words {
                                    GEOM[22].fetch_add(1, Ordering::Relaxed);
                                    if now.iter().any(|&w| f32::from_bits(w).is_nan() || f32::from_bits(w).abs() >= 1.0e7) {
                                        GEOM[23].fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                            } else {
                                GEOM[22].fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        let (host_tx, tx_staged) = if let Some(words) = tx_copy.filter(|_| tx_copy_on()) {
                            GEOM[17].fetch_add(1, Ordering::Relaxed);
                            let tx_off = align_stage(&mut stage);
                            for w in words {
                                stage.extend_from_slice(&w.to_le_bytes());
                            }
                            (tx_off, true)
                        } else if transform3x4 != 0 {
                            if let Some(sh) = crate::shadow::find(transform3x4, 48) {
                                sh.refresh(list, transform3x4, 48);
                                list.keep(&sh.buffer);
                                let tx = sh.gpu(transform3x4);
                                if tx.is_multiple_of(16) {
                                    GEOM[16].fetch_add(1, Ordering::Relaxed);
                                    (tx, false)
                                } else if title_readable(transform3x4, 48) {
                                    GEOM[17].fetch_add(1, Ordering::Relaxed);
                                    let tx_off = align_stage(&mut stage);
                                    // SAFETY: `title_readable(transform3x4, 48)` verified.
                                    let slice = unsafe {
                                        std::slice::from_raw_parts(transform3x4 as *const u8, 48)
                                    };
                                    stage.extend_from_slice(slice);
                                    (tx_off, true)
                                } else {
                                    GEOM[10].fetch_add(1, Ordering::Relaxed);
                                    (0, false)
                                }
                            } else {
                                GEOM[11].fetch_add(1, Ordering::Relaxed);
                                (0, false)
                            }
                        } else {
                            GEOM[18].fetch_add(1, Ordering::Relaxed);
                            (0, false)
                        };
                        GEOM[15].fetch_add(1, Ordering::Relaxed);

                        let gi = host_geoms.len();
                        if vb_staged {
                            patches.push((gi, 1));
                        }
                        if ib_staged {
                            patches.push((gi, 2));
                        }
                        if tx_staged {
                            patches.push((gi, 3));
                        }
                        host_geoms.push(D3D12_RAYTRACING_GEOMETRY_DESC {
                            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                            Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(gflags as i32),
                            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                                Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                                    Transform3x4: host_tx,
                                    IndexFormat: ifmt_eff,
                                    VertexFormat: vfmt,
                                    IndexCount: icount,
                                    VertexCount: vcount_eff,
                                    IndexBuffer: host_ib,
                                    VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                                        StartAddress: host_vb,
                                        StrideInBytes: vstride,
                                    },
                                },
                            },
                        });
                    }
                    OwnedGeometry::Aabbs {
                        flags: gflags,
                        count,
                        start_address,
                        stride,
                    } => {
                        if start_address == 0 || count == 0 || stride < 24 {
                            GEOM[12].fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        let bytes = count.saturating_mul(stride);
                        let Some(sh) = crate::shadow::find(start_address, bytes) else {
                            GEOM[13].fetch_add(1, Ordering::Relaxed);
                            continue;
                        };
                        sh.refresh(list, start_address, bytes);
                        list.keep(&sh.buffer);
                        let host_aabb = sh.gpu(start_address);
                        if host_aabb == 0 || !host_aabb.is_multiple_of(8) {
                            GEOM[14].fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        host_geoms.push(D3D12_RAYTRACING_GEOMETRY_DESC {
                            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS,
                            Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(gflags as i32),
                            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                                AABBs: D3D12_RAYTRACING_GEOMETRY_AABBS_DESC {
                                    AABBCount: count,
                                    AABBs: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                                        StartAddress: host_aabb,
                                        StrideInBytes: stride,
                                    },
                                },
                            },
                        });
                    }
                }
            }

            if !host_geoms.is_empty() {
                prepared.push(PreparedBlas {
                    dest_va: b.dest_va,
                    source_va: b.source_va,
                    was_update_req,
                    flags,
                    geoms: host_geoms,
                    patches,
                    postbuild: &b.postbuild,
                });
                // Cap per-chunk staging buffer at 16 MiB so large initial rehydrate
                // batches stay friendly to upload-chunk pooling.
                if stage.len() >= (16 << 20) {
                    self.flush_blas_batch(list, &list4, &mut stage, &mut prepared);
                }
            }
        }
        self.flush_blas_batch(list, &list4, &mut stage, &mut prepared);
        #[cfg(feature = "diagnostics")]
        list.note_op(|| "hwrt after-blas".to_owned());
        STATS[12].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
    }

    fn execute_build(
        &self,
        list: &HostList,
        state: &mut crate::draw::State,
        b: &OwnedBuild,
    ) {
        if !b.is_tlas {
            self.execute_blas_batch(list, std::slice::from_ref(b));
            return;
        }
        let _span = crate::timeline::span("hwrt: TLAS build");
        let Ok(list4) = list.list.cast::<ID3D12GraphicsCommandList4>() else {
            return;
        };
        if b.dest_va == 0 {
            return;
        }
        // Liveness (`idle_ms`): what this TLAS's last build may name and was let go
        // is held by this list until it has run; sampled addresses are read, idle
        // BLAS let go, and BLAS named again after being let go are built first.
        let now = now_ms();
        let sampling = idle_ms() > 0;
        if sampling {
            {
                let map = self.as_map.read().unwrap_or_else(|e| e.into_inner());
                if let Some(t) = map.get(&b.dest_va)
                    && t.kind == AsKind::Tlas
                {
                    let held =
                        std::mem::take(&mut *t.graveyard.lock().unwrap_or_else(|e| e.into_inner()));
                    for x in &held {
                        list.keep(&x.buffer);
                    }
                }
            }
            let rebuild = self.harvest(now);
            if !rebuild.is_empty() {
                STATS[17].fetch_add(rebuild.len() as u64, Ordering::Relaxed);
                self.execute_blas_batch(list, &rebuild);
            }
        }
        let started = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        let _stamps = BuildStamps::new(list, 2, "hwrt: top-level builds");
        let want_compaction = b.postbuild.iter().any(|&(_, kind)| kind == 0);
        let mut flags = pc_build_flags(b.flags, want_compaction);
        let uav_barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            ..Default::default()
        };
        {
            // --- TLAS BUILD ---
            // Always perform full TLAS rebuild (fast on RT cores, avoids stale
            // instance-count / source-mismatch hazards).
            flags.0 &= !D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0;
            let allow_update =
                (flags.0 & D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0) != 0;

            let n = b.num_descs;
            let mut host_inst_va = 0u64;
            let mut dst_inst_used: Option<ID3D12Resource> = None;
            if n > 0 && b.instance_descs_va != 0 {
                let ibytes = u64::from(n) * 64;
                let Some(src_shadow) = crate::shadow::find(b.instance_descs_va, ibytes) else {
                    tracing::warn!(
                        va = format_args!("{:#x}", b.instance_descs_va),
                        n,
                        "hwrt: TLAS InstanceDescs shadow not found"
                    );
                    return;
                };
                src_shadow.refresh(list, b.instance_descs_va, ibytes);
                list.keep(&src_shadow.buffer);
                let src_gpu = src_shadow.gpu(b.instance_descs_va);
                let src_bias = (src_gpu & 15) as u32;
                let src_aligned = src_gpu & !15;

                let Some(dst_inst_buf) = self.ensure_instances(list, ibytes) else {
                    return;
                };
                // Snapshot-at-submit hash table of all currently live BLAS mappings!
                // Rebuilt in cached CPU RAM only when `as_map_version` changes and
                // sequentially copied into the upload chunk (zero WC memory reads).
                let approx_blas = self.as_map.read().unwrap_or_else(|e| e.into_inner()).len();
                let cap = ((approx_blas + 1024) * 2).next_power_of_two().max(4096) as u32;
                let table_bytes = u64::from(cap) * 16;
                let Some(table_buf) = deferred_upload(list, table_bytes, move |dst_ptr| {
                    let Some(mgr) = manager() else { return };
                    let t0 = std::time::Instant::now();
                    mgr.fill_blas_table(cap, dst_ptr as *mut [u64; 2]);
                    STATS[13].fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
                }) else {
                    return;
                };
                if upload_kept_twice() {
                    list.keep(&table_buf);
                }

                let stats_buf = {
                    let pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
                    list.keep(&pool.stats);
                    pool.stats.clone()
                };

                // Run GPU instance-VA remapping compute shader right before TLAS build.
                // Every instance's BLAS address goes to `seen`; a sampled build copies them back.
                let target = if sampling { self.sample_target(list, b.dest_va, n, now, 0) } else { None };
                let sample_rb = target.as_ref().and_then(|(_, rb)| rb.clone());
                let params: [u32; 4] = [n, cap - 1, src_bias, u32::from(sample_rb.is_some())];
                // SAFETY: live buffers.
                let seen_va = unsafe {
                    match &target {
                        Some((seen, _)) => seen.GetGPUVirtualAddress(),
                        None => stats_buf.GetGPUVirtualAddress(),
                    }
                };
                let inst_to_read = D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                            pResource: unsafe { std::mem::transmute_copy(&dst_inst_buf) },
                            Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                            StateBefore: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            StateAfter: D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                        }),
                    },
                };
                // SAFETY: open list, live buffers kept on list, state clobber flagged below.
                #[cfg(feature = "diagnostics")]
                list.note_op(|| format!("hwrt tlas-remap {n} instances"));
                unsafe {
                    list4.ResourceBarrier(std::slice::from_ref(&uav_barrier));
                    list4.SetComputeRootSignature(&self.remap_root);
                    list4.SetPipelineState(&self.remap_pso);
                    list4.SetComputeRoot32BitConstants(0, 4, params.as_ptr().cast(), 0);
                    list4.SetComputeRootShaderResourceView(1, src_aligned);
                    list4.SetComputeRootShaderResourceView(2, table_buf.GetGPUVirtualAddress());
                    list4.SetComputeRootUnorderedAccessView(3, dst_inst_buf.GetGPUVirtualAddress());
                    list4.SetComputeRootUnorderedAccessView(4, stats_buf.GetGPUVirtualAddress());
                    list4.SetComputeRootUnorderedAccessView(5, seen_va);
                    list4.Dispatch(n.div_ceil(64), 1, 1);
                    list4.ResourceBarrier(&[inst_to_read]);
                    host_inst_va = dst_inst_buf.GetGPUVirtualAddress();
                }
                state.clobber_compute();
                if let (Some((seen, _)), Some(rb)) = (&target, &sample_rb) {
                    // SAFETY: open list; both buffers kept on it (`sample_target`).
                    unsafe {
                        list4.ResourceBarrier(&[transition(
                            seen,
                            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                        )]);
                        list4.CopyBufferRegion(rb, 0, seen, 0, u64::from(n) * 8);
                        list4.ResourceBarrier(&[transition(
                            seen,
                            D3D12_RESOURCE_STATE_COPY_SOURCE,
                            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        )]);
                    }
                }
                dst_inst_used = Some(dst_inst_buf);
            }

            let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
                Flags: flags,
                NumDescs: if host_inst_va != 0 { n } else { 0 },
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                    InstanceDescs: host_inst_va,
                },
            };
            let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
            // SAFETY: valid inputs and out pointer.
            unsafe { self.device5.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
            let Some(scratch) = self.ensure_scratch(list, info.ScratchDataSizeInBytes) else {
                return;
            };
            let Some(dest_as) = self.alloc_or_reuse_as(
                b.dest_va,
                AsKind::Tlas,
                info.ResultDataMaxSizeInBytes,
                allow_update,
                flags.0,
                0,
                Vec::new(),
                inputs.NumDescs,
                false,
                list,
            ) else {
                return;
            };
            list.keep(&dest_as.buffer);

            #[cfg(feature = "diagnostics")]
            list.note_op(|| format!("hwrt tlas-build {} instances, title flags {:#x}", inputs.NumDescs, b.flags));
            // SAFETY: open list, live resources kept on list.
            unsafe {
                list4.BuildRaytracingAccelerationStructure(
                    &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                        DestAccelerationStructureData: dest_as.gpu_va,
                        Inputs: inputs,
                        SourceAccelerationStructureData: 0,
                        ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
                    },
                    None,
                );
                if let Some(ref dst_inst_buf) = dst_inst_used {
                    let inst_to_uav = D3D12_RESOURCE_BARRIER {
                        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                        Anonymous: D3D12_RESOURCE_BARRIER_0 {
                            Transition: std::mem::ManuallyDrop::new(
                                D3D12_RESOURCE_TRANSITION_BARRIER {
                                    pResource: std::mem::transmute_copy(dst_inst_buf),
                                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                                    StateBefore: D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                                    StateAfter: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                                },
                            ),
                        },
                    };
                    list4.ResourceBarrier(&[uav_barrier, inst_to_uav]);
                } else {
                    list4.ResourceBarrier(&[uav_barrier]);
                }
            }
            self.emit_postbuild(list, &list4, dest_as.gpu_va, &b.postbuild);
            #[cfg(feature = "diagnostics")]
            list.note_op(|| "hwrt after-tlas".to_owned());
            STATS[13].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
            let tlas_n = STATS[2].fetch_add(1, Ordering::Relaxed) + 1;
            if tlas_n <= 5 || tlas_n.is_multiple_of(600) {
                self.log_tlas(list, &list4, tlas_n, inputs.NumDescs, b.flags, b.dest_va);
            }
        }
    }

    /// The top-level structures of one title call built back to back
    /// ([`tlas_batch`]): every instance pass first, each into its own part
    /// of the instance and `seen` buffers, one barrier, then every build,
    /// each with its own part of the scratch buffer, so that vkd3d-proton
    /// hands them to the driver in one build call (it joins the builds of one
    /// kind that no barrier, dispatch or copy parts) and RADV runs each stage
    /// once for all. Else as [`HwRtManager::execute_build`], which builds them
    /// one at a time, each behind its own pass and barriers.
    fn execute_tlas_batch(&self, list: &HostList, state: &mut crate::draw::State, builds: &[OwnedBuild]) {
        let distinct = builds
            .iter()
            .enumerate()
            .all(|(i, b)| b.dest_va != 0 && builds[..i].iter().all(|o| o.dest_va != b.dest_va));
        if builds.len() < 2 || !distinct {
            for b in builds {
                self.execute_build(list, state, b);
            }
            return;
        }
        let _span = crate::timeline::span("hwrt: TLAS builds of one call");
        let Ok(list4) = list.list.cast::<ID3D12GraphicsCommandList4>() else {
            return;
        };
        // Liveness, as `execute_build`: what each TLAS's last build may name and
        // was let go is held by this list, then the BLAS named again built first.
        let now = now_ms();
        let sampling = idle_ms() > 0;
        if sampling {
            {
                let map = self.as_map.read().unwrap_or_else(|e| e.into_inner());
                for b in builds {
                    if let Some(t) = map.get(&b.dest_va)
                        && t.kind == AsKind::Tlas
                    {
                        let held = std::mem::take(&mut *t.graveyard.lock().unwrap_or_else(|e| e.into_inner()));
                        for x in &held {
                            list.keep(&x.buffer);
                        }
                    }
                }
            }
            let rebuild = self.harvest(now);
            if !rebuild.is_empty() {
                STATS[17].fetch_add(rebuild.len() as u64, Ordering::Relaxed);
                self.execute_blas_batch(list, &rebuild);
            }
        }
        let started = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        let _stamps = BuildStamps::new(list, 2, "hwrt: top-level builds");
        let uav_barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            ..Default::default()
        };
        // Per TLAS: its flags (always a full build), its instances' source, and
        // where its instances, sampled addresses and scratch go.
        struct Plan {
            at: usize,
            flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS,
            allow_update: bool,
            n: u32,
            src: Option<(u64, u32)>,
            inst_at: u64,
            seen_at: u64,
            info: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO,
            scratch_at: u64,
        }
        let mut plans = Vec::with_capacity(builds.len());
        let (mut inst_bytes, mut seen_bytes, mut scratch_bytes) = (0u64, 0u64, 0u64);
        for (at, b) in builds.iter().enumerate() {
            let want_compaction = b.postbuild.iter().any(|&(_, kind)| kind == 0);
            let mut flags = pc_build_flags(b.flags, want_compaction);
            flags.0 &= !D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0;
            let allow_update = (flags.0 & D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0) != 0;
            let n = b.num_descs;
            let mut src = None;
            if n > 0 && b.instance_descs_va != 0 {
                let ibytes = u64::from(n) * 64;
                let Some(src_shadow) = crate::shadow::find(b.instance_descs_va, ibytes) else {
                    tracing::warn!(
                        va = format_args!("{:#x}", b.instance_descs_va),
                        n,
                        "hwrt: TLAS InstanceDescs shadow not found"
                    );
                    continue;
                };
                src_shadow.refresh(list, b.instance_descs_va, ibytes);
                list.keep(&src_shadow.buffer);
                let src_gpu = src_shadow.gpu(b.instance_descs_va);
                src = Some((src_gpu & !15, (src_gpu & 15) as u32));
            }
            let used = if src.is_some() { n } else { 0 };
            let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
                Flags: flags,
                NumDescs: used,
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { InstanceDescs: 0 },
            };
            let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
            // SAFETY: valid inputs and out pointer.
            unsafe { self.device5.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
            plans.push(Plan {
                at,
                flags,
                allow_update,
                n: used,
                src,
                inst_at: inst_bytes,
                seen_at: seen_bytes,
                info,
                scratch_at: scratch_bytes,
            });
            if used > 0 {
                inst_bytes += (u64::from(used) * 64).next_multiple_of(256);
                seen_bytes += (u64::from(used) * 8).next_multiple_of(256);
            }
            scratch_bytes += info.ScratchDataSizeInBytes.max(256).next_multiple_of(256);
        }
        if plans.is_empty() {
            return;
        }
        // The instance passes, one after another (each writes its own parts).
        let mut inst_buf: Option<ID3D12Resource> = None;
        let mut samples: Vec<(ID3D12Resource, ID3D12Resource, u64, u32)> = Vec::new();
        if inst_bytes > 0 {
            let Some(dst_inst_buf) = self.ensure_instances(list, inst_bytes) else {
                return;
            };
            // One snapshot of the live BLAS for the call: nothing is built
            // between its TLAS.
            let approx_blas = self.as_map.read().unwrap_or_else(|e| e.into_inner()).len();
            let cap = ((approx_blas + 1024) * 2).next_power_of_two().max(4096) as u32;
            let table_bytes = u64::from(cap) * 16;
            let Some(table_buf) = deferred_upload(list, table_bytes, move |dst_ptr| {
                let Some(mgr) = manager() else { return };
                let t0 = std::time::Instant::now();
                mgr.fill_blas_table(cap, dst_ptr as *mut [u64; 2]);
                STATS[13].fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
            }) else {
                return;
            };
            if upload_kept_twice() {
                list.keep(&table_buf);
            }
            let stats_buf = {
                let pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
                list.keep(&pool.stats);
                pool.stats.clone()
            };
            // SAFETY: open list, live buffers kept on list, state clobber flagged below.
            unsafe {
                list4.ResourceBarrier(std::slice::from_ref(&uav_barrier));
                list4.SetComputeRootSignature(&self.remap_root);
                list4.SetPipelineState(&self.remap_pso);
            }
            for p in plans.iter().filter(|p| p.n > 0) {
                let b = &builds[p.at];
                let Some((src_aligned, src_bias)) = p.src else { continue };
                let target = if sampling { self.sample_target(list, b.dest_va, p.n, now, seen_bytes) } else { None };
                let sample_rb = target.as_ref().and_then(|(_, rb)| rb.clone());
                let params: [u32; 4] = [p.n, cap - 1, src_bias, u32::from(sample_rb.is_some())];
                // SAFETY: live buffers.
                let seen_va = unsafe {
                    match &target {
                        Some((seen, _)) => seen.GetGPUVirtualAddress() + p.seen_at,
                        None => stats_buf.GetGPUVirtualAddress(),
                    }
                };
                #[cfg(feature = "diagnostics")]
                list.note_op(|| format!("hwrt tlas-remap {} instances (one call's, batched)", p.n));
                // SAFETY: open list, live buffers kept on list.
                unsafe {
                    list4.SetComputeRoot32BitConstants(0, 4, params.as_ptr().cast(), 0);
                    list4.SetComputeRootShaderResourceView(1, src_aligned);
                    list4.SetComputeRootShaderResourceView(2, table_buf.GetGPUVirtualAddress());
                    list4.SetComputeRootUnorderedAccessView(3, dst_inst_buf.GetGPUVirtualAddress() + p.inst_at);
                    list4.SetComputeRootUnorderedAccessView(4, stats_buf.GetGPUVirtualAddress());
                    list4.SetComputeRootUnorderedAccessView(5, seen_va);
                    list4.Dispatch(p.n.div_ceil(64), 1, 1);
                }
                if let (Some((seen, _)), Some(rb)) = (target, sample_rb) {
                    samples.push((seen, rb, p.seen_at, p.n));
                }
            }
            state.clobber_compute();
            // SAFETY: open list, a live buffer kept on it.
            unsafe {
                list4.ResourceBarrier(&[transition(
                    &dst_inst_buf,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                )]);
            }
            inst_buf = Some(dst_inst_buf);
        }
        // The builds, back to back.
        let Some(scratch) = self.ensure_scratch(list, scratch_bytes) else {
            return;
        };
        // SAFETY: live buffers.
        let scratch_va = unsafe { scratch.GetGPUVirtualAddress() };
        let inst_va = inst_buf.as_ref().map_or(0, |b| unsafe { b.GetGPUVirtualAddress() });
        let mut built: Vec<(usize, u64, u32)> = Vec::with_capacity(plans.len());
        for p in &plans {
            let b = &builds[p.at];
            let Some(dest_as) = self.alloc_or_reuse_as(
                b.dest_va,
                AsKind::Tlas,
                p.info.ResultDataMaxSizeInBytes,
                p.allow_update,
                p.flags.0,
                0,
                Vec::new(),
                p.n,
                false,
                list,
            ) else {
                continue;
            };
            list.keep(&dest_as.buffer);
            #[cfg(feature = "diagnostics")]
            list.note_op(|| format!("hwrt tlas-build {} instances, title flags {:#x} (one call's, batched)", p.n, b.flags));
            // SAFETY: open list, live resources kept on list.
            unsafe {
                list4.BuildRaytracingAccelerationStructure(
                    &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                        DestAccelerationStructureData: dest_as.gpu_va,
                        Inputs: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
                            Flags: p.flags,
                            NumDescs: p.n,
                            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                                InstanceDescs: if p.n > 0 { inst_va + p.inst_at } else { 0 },
                            },
                        },
                        SourceAccelerationStructureData: 0,
                        ScratchAccelerationStructureData: scratch_va + p.scratch_at,
                    },
                    None,
                );
            }
            built.push((p.at, dest_as.gpu_va, p.n));
        }
        // SAFETY: open list, live buffers kept on it.
        unsafe {
            if let Some(dst_inst_buf) = &inst_buf {
                list4.ResourceBarrier(&[
                    uav_barrier,
                    transition(
                        dst_inst_buf,
                        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    ),
                ]);
            } else {
                list4.ResourceBarrier(&[uav_barrier]);
            }
            // The sampled addresses, copied after the builds (no build reads them).
            for (seen, rb, at, n) in &samples {
                list4.ResourceBarrier(&[transition(
                    seen,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
                list4.CopyBufferRegion(rb, 0, seen, *at, u64::from(*n) * 8);
                list4.ResourceBarrier(&[transition(
                    seen,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                )]);
            }
        }
        for &(at, gpu_va, _) in &built {
            self.emit_postbuild(list, &list4, gpu_va, &builds[at].postbuild);
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| "hwrt after-tlas (one call's, batched)".to_owned());
        STATS[13].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        TLAS_BATCHED.fetch_add(built.len() as u64, Ordering::Relaxed);
        for &(at, _, n) in &built {
            let tlas_n = STATS[2].fetch_add(1, Ordering::Relaxed) + 1;
            if tlas_n <= 5 || tlas_n.is_multiple_of(600) {
                self.log_tlas(list, &list4, tlas_n, n, builds[at].flags, builds[at].dest_va);
            }
        }
    }

    /// The counters' line, at the first TLAS builds and one in 600.
    fn log_tlas(
        &self,
        list: &HostList,
        list4: &ID3D12GraphicsCommandList4,
        tlas_n: u64,
        instances: u32,
        title_flags: u32,
        dest_va: u64,
    ) {
        let (remap_matched, remap_missed, first_missed_blas, guarded) = {
            let pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((ref rb, ptr)) = pool.stats_rb {
                // Zero-stall read of the previously completed snapshot,
                // then queue a fresh GPU copy of `pool.stats` for the next log.
                // SAFETY: persistently mapped 256-byte readback buffer.
                let words = unsafe { std::slice::from_raw_parts(ptr, 8) };
                let matched = words[0];
                let missed = words[1];
                let miss_va = u64::from(words[2]) | (u64::from(words[3]) << 32);
                // Instances out of bound, flattened, with flag bits cut ([`instance_guard`]).
                let guarded = [words[4], words[5], words[6]];
                list.keep(&pool.stats);
                list.keep(rb);
                let to_src = D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        Transition: std::mem::ManuallyDrop::new(
                            D3D12_RESOURCE_TRANSITION_BARRIER {
                                pResource: unsafe { std::mem::transmute_copy(&pool.stats) },
                                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                                StateBefore: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                                StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                            },
                        ),
                    },
                };
                let to_uav = D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        Transition: std::mem::ManuallyDrop::new(
                            D3D12_RESOURCE_TRANSITION_BARRIER {
                                pResource: unsafe { std::mem::transmute_copy(&pool.stats) },
                                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                                StateBefore: D3D12_RESOURCE_STATE_COPY_SOURCE,
                                StateAfter: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            },
                        ),
                    },
                };
                // SAFETY: open list, buffers kept on list.
                unsafe {
                    list4.ResourceBarrier(&[to_src]);
                    list4.CopyBufferRegion(rb, 0, &pool.stats, 0, 32);
                    list4.ResourceBarrier(&[to_uav]);
                }
                (matched, missed, miss_va, guarded)
            } else {
                (0, 0, 0, [0; 3])
            }
        };
        // Live structures and their bytes on the card (a copy under another key
        // shares its source's buffer), and of them the ones refitted in place.
        let (live, live_mb, live_update_mb, ibs_mb) = {
            let map = self.as_map.read().unwrap_or_else(|e| e.into_inner());
            let mut seen = HashSet::with_capacity(map.len());
            let (mut bytes, mut update_bytes) = (0u64, 0u64);
            for entry in map.values() {
                if seen.insert(entry.gpu_va) {
                    bytes += entry.size;
                    if entry.allow_update {
                        update_bytes += entry.size;
                    }
                }
            }
            let ibs = self.decoded_ibs.read().unwrap_or_else(|e| e.into_inner());
            let ib_bytes: u64 = ibs.values().map(|ib| u64::from(ib.icount) * 2).sum();
            (map.len(), bytes >> 20, update_bytes >> 20, ib_bytes >> 20)
        };
        tracing::info!(
            tlas_builds = tlas_n,
            geometries = ?GEOM.iter().map(|g| g.load(Ordering::Relaxed)).collect::<Vec<_>>(),
            blas_builds = STATS[0].load(Ordering::Relaxed),
            blas_refits = STATS[1].load(Ordering::Relaxed),
            blas_update_fb = STATS[10].load(Ordering::Relaxed),
            blas_waves = STATS[11].load(Ordering::Relaxed),
            blas_prep_ms = STATS[12].load(Ordering::Relaxed) / 1000,
            tlas_prep_ms = STATS[13].load(Ordering::Relaxed) / 1000,
            rehydrates = STATS[3].load(Ordering::Relaxed),
            copies = STATS[4].load(Ordering::Relaxed),
            evictions = STATS[5].load(Ordering::Relaxed),
            tlas_hits = STATS[6].load(Ordering::Relaxed),
            tlas_misses = STATS[7].load(Ordering::Relaxed),
            q24_vbs = STATS[8].load(Ordering::Relaxed),
            meshlet_ibs = STATS[9].load(Ordering::Relaxed),
            remap_matched,
            remap_missed,
            first_missed_blas = format_args!("{first_missed_blas:#x}"),
            instances_out_of_bound = guarded[0],
            instances_flat = guarded[1],
            instance_flags_cut = guarded[2],
            vertices_nan = GUARDED[0].load(Ordering::Relaxed),
            kept_replaced_blas = KEPT_REPLACED[0].load(Ordering::Relaxed),
            kept_replaced_tlas = KEPT_REPLACED[1].load(Ordering::Relaxed),
            tlas_views_remade = TLAS_VIEWS_REMADE.load(Ordering::Relaxed),
            frame = crate::frame::current(),
            live_as = live,
            live_mb,
            live_update_mb,
            ibs_mb,
            evicted_mb = STATS[14].load(Ordering::Relaxed) >> 20,
            releases_evicting = STATS[15].load(Ordering::Relaxed),
            idle_evictions = STATS[16].load(Ordering::Relaxed),
            rebuilt = STATS[17].load(Ordering::Relaxed),
            tlas_batched = TLAS_BATCHED.load(Ordering::Relaxed),
            update_fb_why = ?FALLBACK_WHY[..7].iter().map(|c| c.load(Ordering::Relaxed)).collect::<Vec<_>>(),
            postbuild_compacted = FALLBACK_WHY[7].load(Ordering::Relaxed),
            postbuild_other = FALLBACK_WHY[8].load(Ordering::Relaxed),
            samples = STATS[18].load(Ordering::Relaxed),
            sampled_missing = STATS[19].load(Ordering::Relaxed),
            recipes = self.recipes.lock().unwrap_or_else(|e| e.into_inner()).len(),
            instances,
            title_flags = format_args!("{title_flags:#x}"),
            prebuild_calls = RECORD[0].load(Ordering::Relaxed),
            prebuild_ms = RECORD[1].load(Ordering::Relaxed) / 1_000_000,
            build_calls = RECORD[2].load(Ordering::Relaxed),
            build_ms = RECORD[3].load(Ordering::Relaxed) / 1_000_000,
            rehydrate_calls = RECORD[4].load(Ordering::Relaxed),
            rehydrate_ms = RECORD[5].load(Ordering::Relaxed) / 1_000_000,
            readable_calls = RECORD[6].load(Ordering::Relaxed),
            readable_ms = RECORD[7].load(Ordering::Relaxed) / 1_000_000,
            dest_va = format_args!("{dest_va:#x}"),
            "hwrt: built native DXR TLAS"
        );
    }

    fn emit_postbuild(
        &self,
        list: &HostList,
        list4: &ID3D12GraphicsCommandList4,
        as_gpu_va: u64,
        descs: &[(u64, u32)],
    ) {
        if descs.is_empty() {
            return;
        }
        let pb_buf = {
            let pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
            list.keep(&pool.postbuild);
            pool.postbuild.clone()
        };
        for &(dest_va, info_type) in descs {
            if dest_va == 0 || info_type == 0x10 {
                continue;
            }
            FALLBACK_WHY[if info_type == 0 { 7 } else { 8 }].fetch_add(1, Ordering::Relaxed);
            let (pc_type, bytes) = match info_type {
                0 => (D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE, 8u64),
                2 => (D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_SERIALIZATION, 16u64),
                3 => (D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_CURRENT_SIZE, 8u64),
                _ => continue,
            };
            let Some(sh) = crate::shadow::find(dest_va, bytes) else {
                continue;
            };
            sh.refresh(list, dest_va, bytes);
            sh.gpu_writes(list, dest_va, bytes);
            list.keep(&sh.buffer);
            let pb_desc = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC {
                // SAFETY: live resource.
                DestBuffer: unsafe { pb_buf.GetGPUVirtualAddress() },
                InfoType: pc_type,
            };
            let to_src = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: unsafe { std::mem::transmute_copy(&pb_buf) },
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                    }),
                },
            };
            let to_uav = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: unsafe { std::mem::transmute_copy(&pb_buf) },
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: D3D12_RESOURCE_STATE_COPY_SOURCE,
                        StateAfter: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    }),
                },
            };
            // SAFETY: open list, live buffers kept on list.
            unsafe {
                list4.EmitRaytracingAccelerationStructurePostbuildInfo(&pb_desc, &[as_gpu_va]);
                list4.ResourceBarrier(&[to_src]);
                list4.CopyBufferRegion(&sh.buffer, sh.offset(dest_va), &pb_buf, 0, bytes);
                list4.ResourceBarrier(&[to_uav]);
            }
        }
    }

    fn execute_copy(&self, list: &HostList, dest: u64, src: u64, _mode: u32) {
        if dest == 0 || src == 0 || dest == src {
            return;
        }
        let mut is_blas = false;
        let mut replaced = None;
        {
            let mut map = self.as_map.write().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = map.get(&src).cloned() {
                is_blas = existing.kind == AsKind::Blas;
                // Zero-overhead Arc copy; `alloc_or_reuse_as` checks `Arc::strong_count`
                // so a future build/update at `src` allocates a fresh buffer without
                // mutating `dest`!
                replaced = map.insert(dest, existing.clone()).filter(|old| !Arc::ptr_eq(old, &existing));
                STATS[4].fetch_add(1, Ordering::Relaxed);
            }
        }
        // (After the lock: the structure replaced may be let go here.)
        if let Some(old) = replaced {
            keep_replaced_on(list, &old);
        }
        if is_blas && idle_ms() > 0 {
            let mut recipes = self.recipes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mut r) = recipes.get(&src).cloned() {
                r.dest_va = dest;
                recipes.insert(dest, r);
            }
        }
        if is_blas {
            self.as_map_version.fetch_add(1, Ordering::Release);
        }
    }
}

/// An upload buffer of `list` (alive until its reset) of `size` bytes, which
/// `fill` writes, given its address, when the list is submitted: by then every
/// list of the submission has been translated, so what `fill` reads of the
/// manager's tables holds their builds too. (The source's `plane_upload`.)
/// `VICTORY_HWRT_UPLOAD_KEEP=1`: the list also keeps a reference of its own to each buffer of
/// [`deferred_upload`], as before. The list holds such a buffer until it is reset anyway
/// (`HostList::upload`), and gives it back to the pool of upload buffers then only if nothing
/// else holds it: with the second reference every one was freed and made again (in the car
/// park 13,958 made and 13,916 freed in a run, against 23 made without ray tracing), each a
/// new buffer in the card's memory whose mapping a thread translating lists waits for.
/// `VICTORY_HWRT_TLAS_BATCH` (on; `=0`: one at a time, as before): the TLAS
/// of one title call built back to back ([`HwRtManager::execute_tlas_batch`],
/// as larp's `record_jobs`). The pool's four TLAS a frame (1294, 818, 1 and 1
/// instances) come in one call; boat save by turns, ray tracing on: pool
/// 38.5 -> 38.9 fps, café 58.8 -> 59.8, issue #148.
fn tlas_batch() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_HWRT_TLAS_BATCH").map_or(true, |v| v != "0"))
}

fn upload_kept_twice() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HWRT_UPLOAD_KEEP").is_some_and(|v| v == "1"))
}

/// A buffer of the list's upload memory, filled by `fill` when the list is sent; the list's
/// until it is reset.
fn deferred_upload(list: &HostList, size: u64, fill: impl Fn(usize) + Send + 'static) -> Option<ID3D12Resource> {
    let (buffer, data) = list.upload(host()?, size.max(1))?;
    let at = data as usize;
    list.defer_host(move || fill(at));
    Some(buffer)
}

fn manager() -> Option<&'static HwRtManager> {
    static MGR: OnceLock<Option<HwRtManager>> = OnceLock::new();
    MGR.get_or_init(|| {
        let host = host()?;
        if !supported(&host.device) {
            tracing::warn!(
                tier = raytracing_tier(&host.device).0,
                "VICTORY_HWRT=1 requested, but host GPU lacks DXR 1.1"
            );
            return None;
        }
        HwRtManager::new(&host.device)
            .inspect_err(|e| tracing::warn!(error = %e, "hwrt: failed to initialize DXR 1.1 manager"))
            .ok()
    })
    .as_ref()
}

// ---------------------------------------------------------------------------
// Public API for `victory-hle` (`XboxBvhBuilder.dll`) and `victory-gpu`
// ---------------------------------------------------------------------------

/// `XboxBvhBuilder::GetRaytracingAccelerationStructurePrebuildInfo`.
pub fn prebuild_info(
    inputs: *const XboxBuildInputs,
    _stream_desc: *const u8,
    out: *mut XboxPrebuildInfo,
) {
    if out.is_null() {
        return;
    }
    // SAFETY: checked non-null out pointer.
    let out = unsafe { &mut *out };
    *out = XboxPrebuildInfo {
        result_data_max_size: 256,
        scratch_data_size: 256,
        update_scratch_data_size: 256,
    };
    if inputs.is_null() {
        return;
    }
    let Some(mgr) = manager() else { return };
    let _recorded = Recorded::new(0);
    // SAFETY: checked non-null inputs.
    let inp = unsafe { inputs.read_unaligned() };
    let mut host_geoms = Vec::new();
    let host_inputs = if inp.kind == 0 {
        D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
            Flags: pc_build_flags(inp.flags, false),
            NumDescs: inp.num_descs,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                InstanceDescs: 0,
            },
        }
    } else {
        // SAFETY: title passed valid geometry descriptors for `num_descs`.
        let geoms = unsafe { read_geometries(&inp) };
        host_geoms.reserve(geoms.len());
        for g in geoms {
            match g {
                OwnedGeometry::Triangles {
                    flags,
                    transform3x4,
                    index_format,
                    vertex_format,
                    index_count,
                    vertex_count,
                    vertex_stride,
                    ..
                } => {
                    let vfmt = pc_vertex_format(vertex_format);
                    if dxr_vertex_align(vfmt).is_none() || vertex_count == 0 {
                        continue;
                    }
                    let ifmt_raw = pc_index_format(index_format);
                    let (ifmt, icount) = if index_count > 0 {
                        if !matches!(ifmt_raw, DXGI_FORMAT_R16_UINT | DXGI_FORMAT_R32_UINT) {
                            continue;
                        }
                        (ifmt_raw, (index_count / 3) * 3)
                    } else {
                        (DXGI_FORMAT_UNKNOWN, 0)
                    };
                    host_geoms.push(D3D12_RAYTRACING_GEOMETRY_DESC {
                        Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                        Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(flags as i32),
                        Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                            Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                                // Only non-zero vs zero matters for prebuild sizing.
                                Transform3x4: if transform3x4 != 0 { 16 } else { 0 },
                                IndexFormat: ifmt,
                                VertexFormat: vfmt,
                                IndexCount: icount,
                                VertexCount: vertex_count,
                                IndexBuffer: 0,
                                VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                                    StartAddress: 0,
                                    StrideInBytes: if vertex_format == ROCKSTAR_QUANT24_VFMT {
                                        12
                                    } else {
                                        (vertex_stride & 0x7FFF).max(format_bytes(vfmt))
                                    },
                                },
                            },
                        },
                    });
                }
                OwnedGeometry::Aabbs {
                    flags,
                    count,
                    stride,
                    ..
                } => {
                    if count == 0 || stride < 24 {
                        continue;
                    }
                    host_geoms.push(D3D12_RAYTRACING_GEOMETRY_DESC {
                        Type: D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS,
                        Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(flags as i32),
                        Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                            AABBs: D3D12_RAYTRACING_GEOMETRY_AABBS_DESC {
                                AABBCount: count,
                                AABBs: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                                    StartAddress: 0,
                                    StrideInBytes: stride,
                                },
                            },
                        },
                    });
                }
            }
        }
        if host_geoms.is_empty() {
            return;
        }
        D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
            Flags: pc_build_flags(inp.flags, false),
            NumDescs: host_geoms.len() as u32,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                pGeometryDescs: host_geoms.as_ptr(),
            },
        }
    };
    let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    // SAFETY: valid inputs and out pointer.
    unsafe { mgr.device5.GetRaytracingAccelerationStructurePrebuildInfo(&host_inputs, &mut info) };
    // Return aligned sizes; keep title scratch tiny since host manages its own VRAM scratch.
    out.result_data_max_size = info.ResultDataMaxSizeInBytes.max(256).next_multiple_of(256);
    out.scratch_data_size = 256;
    out.update_scratch_data_size = 256;
}

/// `XboxBvhBuilder::BuildRaytracingAccelerationStructureBatched2X`.
pub fn build_batched2(list: This, num_descs: u32, descs: *const XboxBatchedBuildDesc2) {
    if list.is_null() || descs.is_null() || num_descs == 0 {
        return;
    }
    let _recorded = Recorded::new(2);
    let mut builds = Vec::with_capacity(num_descs as usize);
    for i in 0..num_descs as usize {
        // SAFETY: title passed `num_descs` descriptors.
        let d = unsafe { descs.add(i).read_unaligned() };
        let is_tlas = d.desc.inputs.kind == 0;
        // SAFETY: valid geometry array when BLAS.
        let geometries = unsafe { read_geometries(&d.desc.inputs) };
        let mut postbuild = Vec::new();
        if d.num_postbuild_info_descs > 0 && !d.postbuild_info_descs.is_null() {
            for j in 0..d.num_postbuild_info_descs as usize {
                // SAFETY: title passed `num_postbuild_info_descs` descriptors.
                let p = unsafe { d.postbuild_info_descs.add(j).read_unaligned() };
                postbuild.push((p.dest_buffer, p.info_type));
            }
        }
        builds.push(OwnedBuild {
            dest_va: d.desc.dest_va,
            source_va: d.desc.source_va,
            is_tlas,
            is_rehydrate: false,
            flags: d.desc.inputs.flags,
            num_descs: d.desc.inputs.num_descs,
            instance_descs_va: if is_tlas { d.desc.inputs.descs } else { 0 },
            geometries,
            postbuild,
        });
    }
    crate::list::record_hwrt(list, HwRtOp::Build(builds));
}

/// `XboxBvhBuilder::BuildRaytracingAccelerationStructure`.
pub fn build_single(
    list: This,
    desc: *const XboxBuildDesc,
    num_postbuild: u32,
    postbuild: *const XboxPostbuildDesc,
) {
    if list.is_null() || desc.is_null() {
        return;
    }
    // SAFETY: checked non-null.
    let d = unsafe { desc.read_unaligned() };
    let batched = XboxBatchedBuildDesc2 {
        desc: d,
        num_postbuild_info_descs: num_postbuild,
        _pad: 0,
        postbuild_info_descs: postbuild,
        stream_desc: [0, 0],
    };
    build_batched2(list, 1, &batched);
}

/// `XboxBvhBuilder::RehydrateRaytracingAccelerationStructureBatched2X` (and `BatchedX`).
pub fn rehydrate_batched2(
    list: This,
    num_descs: u32,
    descs: *const XboxBuildDesc,
    _src_vas: *const u64,
) -> HRESULT {
    if list.is_null() || (num_descs > 0 && descs.is_null()) {
        return E_INVALIDARG;
    }
    if num_descs == 0 {
        return S_OK;
    }
    let _recorded = Recorded::new(4);
    let mut builds = Vec::with_capacity(num_descs as usize);
    for i in 0..num_descs as usize {
        // SAFETY: title passed `num_descs` descriptors.
        let d = unsafe { descs.add(i).read_unaligned() };
        // SAFETY: rehydration descriptors contain full `D3D12_RAYTRACING_GEOMETRY_DESC` buffers!
        let geometries = unsafe { read_geometries(&d.inputs) };
        builds.push(OwnedBuild {
            dest_va: d.dest_va,
            source_va: 0,
            is_tlas: false,
            is_rehydrate: true,
            flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32,
            num_descs: d.inputs.num_descs,
            instance_descs_va: 0,
            geometries,
            postbuild: Vec::new(),
        });
    }
    STATS[3].fetch_add(u64::from(num_descs), Ordering::Relaxed);
    crate::list::record_hwrt(list, HwRtOp::Build(builds));
    S_OK
}

/// `XboxBvhBuilder::CopyRaytracingAccelerationStructure`.
pub fn copy_as(list: This, dest_va: u64, src_va: u64, mode: u32) {
    if list.is_null() || dest_va == 0 || src_va == 0 {
        return;
    }
    crate::list::record_hwrt(
        list,
        HwRtOp::Copy {
            dest: dest_va,
            src: src_va,
            mode,
        },
    );
}

/// Executes a recorded `HwRtOp` on a real `HostList` (called directly or by `list::thin`).
pub(crate) fn execute_op(list: &HostList, state: &mut crate::draw::State, op: HwRtOp) {
    let Some(mgr) = manager() else { return };
    let _span = crate::timeline::span("hwrt: an op");
    match op {
        HwRtOp::Build(builds) => {
            let mut i = 0;
            while i < builds.len() {
                if builds[i].is_tlas && tlas_batch() {
                    let start = i;
                    while i < builds.len() && builds[i].is_tlas {
                        i += 1;
                    }
                    mgr.execute_tlas_batch(list, state, &builds[start..i]);
                } else if builds[i].is_tlas {
                    mgr.execute_build(list, state, &builds[i]);
                    i += 1;
                } else {
                    let start = i;
                    while i < builds.len() && !builds[i].is_tlas {
                        i += 1;
                    }
                    mgr.keep_recipes(&builds[start..i]);
                    mgr.execute_blas_batch(list, &builds[start..i]);
                }
            }
        }
        HwRtOp::Copy { dest, src, mode } => mgr.execute_copy(list, dest, src, mode),
    }
}

/// Returns the host DXR TLAS GPU VA for `console_tlas_va` (keeping its buffer
/// alive on `list`), or the valid empty dummy TLAS if not built yet.
pub(crate) fn tlas_gpu_va(list: &HostList, console_tlas_va: u64) -> u64 {
    let Some(mgr) = manager() else { return 0 };
    if console_tlas_va != 0 {
        let map = mgr.as_map.read().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get(&console_tlas_va)
            && entry.kind == AsKind::Tlas
        {
            STATS[6].fetch_add(1, Ordering::Relaxed);
            list.keep(&entry.buffer);
            return entry.gpu_va;
        }
        STATS[7].fetch_add(1, Ordering::Relaxed);
    }
    list.keep(&mgr.empty_tlas.buffer);
    mgr.empty_tlas.gpu_va
}

/// Returns `(host_tlas_gpu_va, kept_resource)` for a host descriptor heap SRV.
pub(crate) fn tlas_for_descriptor(console_tlas_va: u64) -> Option<(u64, ID3D12Resource)> {
    let mgr = manager()?;
    if console_tlas_va != 0 {
        let map = mgr.as_map.read().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get(&console_tlas_va)
            && entry.kind == AsKind::Tlas
        {
            STATS[6].fetch_add(1, Ordering::Relaxed);
            return Some((entry.gpu_va, entry.buffer.clone()));
        }
        STATS[7].fetch_add(1, Ordering::Relaxed);
    }
    Some((mgr.empty_tlas.gpu_va, mgr.empty_tlas.buffer.clone()))
}

/// Whether the title releasing a buffer lets go of the acceleration structures
/// and decoded index buffers kept for the memory it covered
/// (`VICTORY_HWRT_EVICT=0`: kept, as before 2026-11-30).
fn evict_on_release() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HWRT_EVICT").is_none_or(|v| v != "0"))
}

/// The title released a buffer resource over `[at, at + len)` (see `Resource`'s
/// drop): the structures built into it are gone with it.
///
/// 2026-11-30: before this only memory the title gave back with `xmem` evicted
/// anything, and the title never gives its streaming memory back: in a drive
/// the host structures of everything passed stayed (20k, 17 GB of a 16 GB card
/// in use after 15 minutes, textures waiting for room and DLSS refused). The
/// same hook as maren-halv/VIctory-DXR's `evict_range` (`shadow::unregister`).
pub(crate) fn title_buffer_released(at: usize, len: usize) {
    if evict_on_release() {
        title_memory_freed(at, len);
    }
}

/// Evicts any host acceleration structures keyed inside `[at, at + len)` when
/// the title frees or unmaps that memory.
pub(crate) fn title_memory_freed(at: usize, len: usize) {
    if len == 0 || !requested() {
        return;
    }
    let Some(mgr) = manager() else { return };
    let lo = at as u64;
    let hi = lo.saturating_add(len as u64);
    // Most releases cover nothing of ours: look under the read locks first.
    let any_as = mgr
        .as_map
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .range(lo..hi)
        .next()
        .is_some();
    let any_ib = mgr
        .decoded_ibs
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .range((lo, 0, 0, false)..(hi, 0, 0, false))
        .next()
        .is_some();
    let any_vib = mgr
        .validated_ibs
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .range((lo, 0, i32::MIN)..(hi, 0, i32::MIN))
        .next()
        .is_some();
    if !(any_as || any_ib || any_vib) {
        return;
    }
    STATS[15].fetch_add(1, Ordering::Relaxed);
    // Dropped after the locks (each `HostAs` and `DecodedIb` retires its buffer).
    let mut gone: Vec<Arc<HostAs>> = Vec::new();
    let mut gone_ibs: Vec<Arc<DecodedIb>> = Vec::new();
    let mut blas_gone = false;
    if any_as {
        let mut map = mgr.as_map.write().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<u64> = map.range(lo..hi).map(|(&va, _)| va).collect();
        for va in keys {
            if let Some(entry) = map.remove(&va) {
                blas_gone |= entry.kind == AsKind::Blas;
                gone.push(entry);
            }
        }
    }
    if any_ib {
        let mut ibs = mgr.decoded_ibs.write().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<_> = ibs
            .range((lo, 0, 0, false)..(hi, 0, 0, false))
            .map(|(&k, _)| k)
            .collect();
        gone_ibs.extend(keys.iter().filter_map(|k| ibs.remove(k)));
    }
    if any_vib {
        let mut vibs = mgr.validated_ibs.write().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<_> = vibs
            .range((lo, 0, i32::MIN)..(hi, 0, i32::MIN))
            .map(|(&k, _)| k)
            .collect();
        for k in keys {
            vibs.remove(&k);
        }
    }
    if blas_gone {
        mgr.as_map_version.fetch_add(1, Ordering::Release);
    }
    if !gone.is_empty() {
        STATS[5].fetch_add(gone.len() as u64, Ordering::Relaxed);
        // Bytes let go: a structure copied under another key keeps its buffer.
        let bytes: u64 = gone
            .iter()
            .filter(|&entry| Arc::strong_count(entry) == 1)
            .map(|entry| entry.size)
            .sum();
        STATS[14].fetch_add(bytes, Ordering::Relaxed);
    }
    drop(gone);
    drop(gone_ibs);
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::Dxc::*;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::core::{GUID, HRESULT as WinHr, PCWSTR};

    fn dxc_compile_and_disasm(source: &str, entry: &str, profile: &str) -> (Vec<u8>, String) {
        type Create = unsafe extern "system" fn(
            *const GUID,
            *const GUID,
            *mut *mut std::ffi::c_void,
        ) -> WinHr;
        unsafe {
            let module = LoadLibraryW(windows::core::w!("dxcompiler.dll"))
                .expect("load dxcompiler.dll");
            let sym = GetProcAddress(module, windows::core::s!("DxcCreateInstance"))
                .expect("DxcCreateInstance");
            let create: Create = std::mem::transmute(sym);
            let mut raw = std::ptr::null_mut();
            create(&CLSID_DxcCompiler, &IDxcCompiler3::IID, &mut raw)
                .ok()
                .expect("create IDxcCompiler3");
            let compiler = IDxcCompiler3::from_raw(raw);

            let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
            let owned = [
                wide("-T"),
                wide(profile),
                wide("-E"),
                wide(entry),
                wide("-O3"),
            ];
            let args: Vec<PCWSTR> = owned.iter().map(|a| PCWSTR(a.as_ptr())).collect();
            let buf = DxcBuffer {
                Ptr: source.as_ptr().cast(),
                Size: source.len(),
                Encoding: DXC_CP_UTF8.0,
            };
            let res: IDxcResult = compiler
                .Compile(&buf, Some(&args), None)
                .expect("DXC Compile");
            let status = res.GetStatus().expect("GetStatus");
            if status.is_err() {
                let err_txt = res
                    .GetErrorBuffer()
                    .map(|b| {
                        String::from_utf8_lossy(std::slice::from_raw_parts(
                            b.GetBufferPointer().cast::<u8>(),
                            b.GetBufferSize(),
                        ))
                        .into_owned()
                    })
                    .unwrap_or_default();
                panic!("DXC compile failed ({status:?}): {err_txt}");
            }
            let blob = res.GetResult().expect("GetResult");
            let bytes = std::slice::from_raw_parts(
                blob.GetBufferPointer().cast::<u8>(),
                blob.GetBufferSize(),
            )
            .to_vec();

            let dbuf = DxcBuffer {
                Ptr: bytes.as_ptr().cast(),
                Size: bytes.len(),
                Encoding: 0,
            };
            let dres: IDxcResult = compiler.Disassemble(&dbuf).expect("DXC Disassemble");
            let dblob = dres.GetResult().expect("Disassemble GetResult");
            let disasm = String::from_utf8_lossy(std::slice::from_raw_parts(
                dblob.GetBufferPointer().cast::<u8>(),
                dblob.GetBufferSize(),
            ))
            .into_owned();
            (bytes, disasm)
        }
    }

    fn make_buffer(
        device: &ID3D12Device,
        heap_type: D3D12_HEAP_TYPE,
        bytes: u64,
        flags: D3D12_RESOURCE_FLAGS,
        state: D3D12_RESOURCE_STATES,
    ) -> ID3D12Resource {
        let mut res: Option<ID3D12Resource> = None;
        unsafe {
            device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: heap_type,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: bytes.max(256),
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        Flags: flags,
                        ..Default::default()
                    },
                    state,
                    None,
                    &mut res,
                )
                .expect("CreateCommittedResource");
        }
        res.expect("buffer")
    }

    #[test]
    #[ignore = "needs dxcompiler.dll and a card with DXR 1.1 (the CI's runner has neither): --ignored"]
    fn dxr11_hardware_probe_and_dump() {
        let Some(host) = crate::host::host() else {
            return;
        };
        assert!(supported(&host.device), "host GPU does not support DXR 1.1");

        const HLSL: &str = r#"
#define RS "RootFlags(CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED), SRV(t0, space=1), UAV(u0, space=1), RootConstants(num32BitConstants=4, b0, space=0)"
cbuffer Params : register(b0, space0) { uint ray_flags; uint mask; uint commit_nonopaque; uint abort_after_first; };
RaytracingAccelerationStructure g_tlas : register(t0, space1);
RWByteAddressBuffer g_out : register(u0, space1);

[RootSignature(RS)]
[numthreads(1, 1, 1)]
void main() {
    RayDesc ray;
    ray.Origin = float3(0.25, 0.25, -2.0);
    ray.TMin = 0.001;
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMax = 100.0;
    RayQuery<RAY_FLAG_NONE> q;
    q.TraceRayInline(g_tlas, ray_flags, mask, ray);
    while (q.Proceed()) {
        if (q.CandidateType() == CANDIDATE_NON_OPAQUE_TRIANGLE && commit_nonopaque != 0) {
            q.CommitNonOpaqueTriangleHit();
        }
    }
    g_out.Store4(0, uint4(q.CommittedStatus(), asuint(q.CommittedRayT()), asuint(q.CommittedTriangleBarycentrics().x), asuint(q.CommittedTriangleBarycentrics().y)));
    g_out.Store4(16, uint4(q.CommittedTriangleFrontFace() ? 1u : 0u, q.CommittedInstanceID(), q.CommittedInstanceIndex(), q.CommittedInstanceContributionToHitGroupIndex()));
}
"#;
        let (dxil, _) = dxc_compile_and_disasm(HLSL, "main", "cs_6_6");
        let mgr = manager().expect("HwRtManager init");
        assert_ne!(mgr.empty_tlas.gpu_va, 0);

        // End-to-end test through HwRtManager:
        // 1. Build BLAS at fake console VA 0x1000_0000 from title-RAM vertex buffer.
        // 2. Copy (COMPACT) BLAS to fake console VA 0x2000_0000.
        // 3. Build TLAS at fake console VA 0x3000_0000 with 2 instances:
        //    - instance 0 pointing to MISSING console BLAS VA 0xDEAD_BEEF (must be safely masked off!)
        //    - instance 1 pointing to COPIED console BLAS VA 0x2000_0000 (InstanceID=0x777, Contrib=0x33)
        // 4. Trace ray via RayQuery against `tlas_gpu_va(0x3000_0000)` and assert exact hit!
        let verts: Box<[f32; 9]> = Box::new([0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        let vb_va = verts.as_ptr() as u64;
        let insts: Box<[D3D12_RAYTRACING_INSTANCE_DESC; 2]> = Box::new([
            D3D12_RAYTRACING_INSTANCE_DESC {
                Transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                _bitfield1: 0x999 | (0xFF << 24),
                _bitfield2: 0x11,
                AccelerationStructure: 0xDEAD_BEEF_0000,
            },
            D3D12_RAYTRACING_INSTANCE_DESC {
                Transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                _bitfield1: 0x777 | (0xFF << 24),
                _bitfield2: 0x33,
                AccelerationStructure: 0x2000_0000,
            },
        ]);
        let inst_va = insts.as_ptr() as u64;
        let postbuild_box: Box<[u64; 2]> = Box::new([0, 0]);
        let pb_va = postbuild_box.as_ptr() as u64;

        let list = host.new_list().expect("new_list");
        let mut draw_state = crate::draw::State::default();

        // 1. Build BLAS + request CURRENT_SIZE postbuild info
        mgr.execute_build(
            &list,
            &mut draw_state,
            &OwnedBuild {
                dest_va: 0x1000_0000,
                source_va: 0,
                is_tlas: false,
                is_rehydrate: false,
                flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32,
                num_descs: 1,
                instance_descs_va: 0,
                geometries: vec![OwnedGeometry::Triangles {
                    flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE.0 as u32,
                    transform3x4: 0,
                    index_format: 0,
                    vertex_format: DXGI_FORMAT_R32G32B32_FLOAT.0 as u32,
                    index_count: 0,
                    vertex_count: 3,
                    index_buffer: 0,
                    vertex_buffer: vb_va,
                    vertex_stride: 12,
                    tx_copy: None,
                }],
                postbuild: vec![(pb_va, 3)],
            },
        );
        // 2. Compact/copy BLAS 0x1000_0000 -> 0x2000_0000
        mgr.execute_copy(&list, 0x2000_0000, 0x1000_0000, 1);
        // 3. Build TLAS at 0x3000_0000 (runs GPU remap_instances shader + DXR TLAS build!)
        mgr.execute_build(
            &list,
            &mut draw_state,
            &OwnedBuild {
                dest_va: 0x3000_0000,
                source_va: 0,
                is_tlas: true,
                is_rehydrate: false,
                flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32,
                num_descs: 2,
                instance_descs_va: inst_va,
                geometries: Vec::new(),
                postbuild: Vec::new(),
            },
        );

        let host_tlas_va = tlas_gpu_va(&list, 0x3000_0000);
        assert_ne!(host_tlas_va, mgr.empty_tlas.gpu_va);

        let out_uav = make_buffer(
            &host.device,
            D3D12_HEAP_TYPE_DEFAULT,
            256,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        );
        let readback = make_buffer(
            &host.device,
            D3D12_HEAP_TYPE_READBACK,
            256,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );

        unsafe {
            let root: ID3D12RootSignature = host.device.CreateRootSignature(0, &dxil).unwrap();
            let pso: ID3D12PipelineState = host
                .device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: dxil.as_ptr().cast(),
                        BytecodeLength: dxil.len(),
                    },
                    ..Default::default()
                })
                .unwrap();
            list.keep(&root);
            list.keep(&pso);
            list.keep(&out_uav);
            list.keep(&readback);
            let params: [u32; 4] = [0, 0xFF, 1, 0];
            list.list.SetComputeRootSignature(&root);
            list.list.SetPipelineState(&pso);
            list.list.SetComputeRootShaderResourceView(0, host_tlas_va);
            list.list.SetComputeRootUnorderedAccessView(1, out_uav.GetGPUVirtualAddress());
            list.list.SetComputeRoot32BitConstants(2, 4, params.as_ptr().cast(), 0);
            list.list.Dispatch(1, 1, 1);
            list.list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: std::mem::transmute_copy(&out_uav),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                    }),
                },
            }]);
            list.list.CopyBufferRegion(&readback, 0, &out_uav, 0, 32);
        }

        unsafe { list.list.Close().expect("Close") };
        host.execute(&[&list]);
        let _ = (&verts, &insts);

        unsafe {
            let mut rb_ptr = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut rb_ptr)).unwrap();
            let out = std::slice::from_raw_parts(rb_ptr.cast::<u32>(), 8).to_vec();
            readback.Unmap(0, None);
            assert_eq!(out[0], 1, "expected COMMITTED_TRIANGLE_HIT");
            assert!((f32::from_bits(out[1]) - 2.0).abs() < 1e-4, "t={}", f32::from_bits(out[1]));
            assert_eq!(out[5], 0x777, "InstanceID from remapped copied BLAS");
            assert_eq!(out[6], 1, "InstanceIndex (slot 1; slot 0 was missing BLAS)");
            assert_eq!(out[7], 0x33, "InstanceContributionToHitGroupIndex");
            assert!(postbuild_box[0] > 0, "CURRENT_SIZE postbuild info must be copied back to title RAM");
        }
    }

    #[test]
    #[ignore = "needs dxcompiler.dll and a card with DXR 1.1 (the CI's runner has neither): --ignored"]
    fn dxr11_blas_refit_and_concurrent_batch() {
        let Some(host) = crate::host::host() else {
            return;
        };
        assert!(supported(&host.device), "host GPU does not support DXR 1.1");

        const HLSL: &str = r#"
#define RS "SRV(t0, space=1), UAV(u0, space=1)"
RaytracingAccelerationStructure g_tlas : register(t0, space1);
RWByteAddressBuffer g_out : register(u0, space1);

[RootSignature(RS)]
[numthreads(1, 1, 1)]
void main() {
    RayDesc ray;
    ray.Origin = float3(0.25, 0.25, -2.0);
    ray.TMin = 0.001;
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMax = 100.0;
    RayQuery<RAY_FLAG_NONE> q;
    q.TraceRayInline(g_tlas, 0, 0xFF, ray);
    while (q.Proceed()) {}
    g_out.Store4(0, uint4(q.CommittedStatus(), asuint(q.CommittedRayT()), q.CommittedInstanceID(), q.CommittedInstanceIndex()));
}
"#;
        let (dxil, _) = dxc_compile_and_disasm(HLSL, "main", "cs_6_6");
        let mgr = manager().expect("HwRtManager init");

        // Two dynamic triangles initially at z = 0.0 (tri A) and z = 5.0 (tri B).
        let mut verts_a: Box<[f32; 9]> = Box::new([0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        let mut verts_b: Box<[f32; 9]> = Box::new([0.0, 0.0, 5.0, 1.0, 0.0, 5.0, 0.0, 1.0, 5.0]);
        let vb_a = verts_a.as_ptr() as u64;
        let vb_b = verts_b.as_ptr() as u64;
        let insts: Box<[D3D12_RAYTRACING_INSTANCE_DESC; 2]> = Box::new([
            D3D12_RAYTRACING_INSTANCE_DESC {
                Transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                _bitfield1: 0xAAA | (0xFF << 24),
                _bitfield2: 0,
                AccelerationStructure: 0x4100_0000,
            },
            D3D12_RAYTRACING_INSTANCE_DESC {
                Transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                _bitfield1: 0xBBB | (0xFF << 24),
                _bitfield2: 0,
                AccelerationStructure: 0x4200_0000,
            },
        ]);
        let inst_va = insts.as_ptr() as u64;

        let build_flags = (D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0
            | D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_BUILD.0)
            as u32;
        let update_flags = build_flags
            | D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32;

        let make_tri = |vb: u64| OwnedGeometry::Triangles {
            flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE.0 as u32,
            transform3x4: 0,
            index_format: 0,
            vertex_format: DXGI_FORMAT_R32G32B32_FLOAT.0 as u32,
            index_count: 0,
            vertex_count: 3,
            index_buffer: 0,
            vertex_buffer: vb,
            vertex_stride: 12,
            tx_copy: None,
        };

        let out_uav = make_buffer(
            &host.device,
            D3D12_HEAP_TYPE_DEFAULT,
            256,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        );
        let readback = make_buffer(
            &host.device,
            D3D12_HEAP_TYPE_READBACK,
            256,
            D3D12_RESOURCE_FLAG_NONE,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        let (root, pso) = unsafe {
            let root: ID3D12RootSignature = host.device.CreateRootSignature(0, &dxil).unwrap();
            let pso: ID3D12PipelineState = host
                .device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: dxil.as_ptr().cast(),
                        BytecodeLength: dxil.len(),
                    },
                    ..Default::default()
                })
                .unwrap();
            (root, pso)
        };

        let trace_once = |tlas_va: u64| -> [u32; 4] {
            let list = host.new_list().expect("new_list");
            let host_tlas_va = tlas_gpu_va(&list, tlas_va);
            assert_ne!(host_tlas_va, mgr.empty_tlas.gpu_va);
            unsafe {
                list.keep(&root);
                list.keep(&pso);
                list.keep(&out_uav);
                list.keep(&readback);
                list.list.SetComputeRootSignature(&root);
                list.list.SetPipelineState(&pso);
                list.list.SetComputeRootShaderResourceView(0, host_tlas_va);
                list.list.SetComputeRootUnorderedAccessView(1, out_uav.GetGPUVirtualAddress());
                list.list.Dispatch(1, 1, 1);
                list.list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                            pResource: std::mem::transmute_copy(&out_uav),
                            Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                            StateBefore: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                            StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                        }),
                    },
                }]);
                list.list.CopyBufferRegion(&readback, 0, &out_uav, 0, 16);
                list.list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                            pResource: std::mem::transmute_copy(&out_uav),
                            Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                            StateBefore: D3D12_RESOURCE_STATE_COPY_SOURCE,
                            StateAfter: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        }),
                    },
                }]);
                list.list.Close().expect("Close");
            }
            host.execute(&[&list]);
            unsafe {
                let mut rb_ptr = std::ptr::null_mut();
                readback.Map(0, None, Some(&mut rb_ptr)).unwrap();
                let words = std::slice::from_raw_parts(rb_ptr.cast::<u32>(), 4);
                let res = [words[0], words[1], words[2], words[3]];
                readback.Unmap(0, None);
                res
            }
        };

        // Pass 1: Concurrent batched initial build of both BLASes + TLAS.
        let waves_before = STATS[11].load(Ordering::Relaxed);
        {
            let list = host.new_list().expect("new_list");
            let mut draw_state = crate::draw::State::default();
            mgr.execute_blas_batch(
                &list,
                &[
                    OwnedBuild {
                        dest_va: 0x4100_0000,
                        source_va: 0,
                        is_tlas: false,
                        is_rehydrate: false,
                        flags: build_flags,
                        num_descs: 1,
                        instance_descs_va: 0,
                        geometries: vec![make_tri(vb_a)],
                        postbuild: Vec::new(),
                    },
                    OwnedBuild {
                        dest_va: 0x4200_0000,
                        source_va: 0,
                        is_tlas: false,
                        is_rehydrate: false,
                        flags: build_flags,
                        num_descs: 1,
                        instance_descs_va: 0,
                        geometries: vec![make_tri(vb_b)],
                        postbuild: Vec::new(),
                    },
                ],
            );
            mgr.execute_build(
                &list,
                &mut draw_state,
                &OwnedBuild {
                    dest_va: 0x4300_0000,
                    source_va: 0,
                    is_tlas: true,
                    is_rehydrate: false,
                    flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0
                        as u32,
                    num_descs: 2,
                    instance_descs_va: inst_va,
                    geometries: Vec::new(),
                    postbuild: Vec::new(),
                },
            );
            unsafe { list.list.Close().expect("Close") };
            host.execute(&[&list]);
        }
        assert_eq!(
            STATS[11].load(Ordering::Relaxed) - waves_before,
            1,
            "2 independent BLAS builds must run in 1 concurrent wave"
        );
        let hit1 = trace_once(0x4300_0000);
        assert_eq!(hit1[0], 1, "initial hit");
        assert!((f32::from_bits(hit1[1]) - 2.0).abs() < 1e-4, "t1={}", f32::from_bits(hit1[1]));
        assert_eq!(hit1[2], 0xAAA);

        // Pass 2: Move tri A behind tri B (z = 10.0) and move tri B to z = 0.5,
        // then perform in-place concurrent DXR 1.1 PERFORM_UPDATE refits!
        for z in [2usize, 5, 8] {
            verts_a[z] = 10.0;
            verts_b[z] = 0.5;
        }
        let ver_before = mgr.as_map_version.load(Ordering::Relaxed);
        let refits_before = STATS[1].load(Ordering::Relaxed);
        let waves_before = STATS[11].load(Ordering::Relaxed);
        {
            let list = host.new_list().expect("new_list");
            let mut draw_state = crate::draw::State::default();
            mgr.execute_blas_batch(
                &list,
                &[
                    OwnedBuild {
                        dest_va: 0x4100_0000,
                        source_va: 0x4100_0000,
                        is_tlas: false,
                        is_rehydrate: false,
                        flags: update_flags,
                        num_descs: 1,
                        instance_descs_va: 0,
                        geometries: vec![make_tri(vb_a)],
                        postbuild: Vec::new(),
                    },
                    OwnedBuild {
                        dest_va: 0x4200_0000,
                        source_va: 0x4200_0000,
                        is_tlas: false,
                        is_rehydrate: false,
                        flags: update_flags,
                        num_descs: 1,
                        instance_descs_va: 0,
                        geometries: vec![make_tri(vb_b)],
                        postbuild: Vec::new(),
                    },
                ],
            );
            mgr.execute_build(
                &list,
                &mut draw_state,
                &OwnedBuild {
                    dest_va: 0x4300_0000,
                    source_va: 0,
                    is_tlas: true,
                    is_rehydrate: false,
                    flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0
                        as u32,
                    num_descs: 2,
                    instance_descs_va: inst_va,
                    geometries: Vec::new(),
                    postbuild: Vec::new(),
                },
            );
            unsafe { list.list.Close().expect("Close") };
            host.execute(&[&list]);
        }
        assert_eq!(
            STATS[1].load(Ordering::Relaxed) - refits_before,
            2,
            "both BLASes must execute genuine DXR 1.1 PERFORM_UPDATE refits"
        );
        assert_eq!(
            STATS[11].load(Ordering::Relaxed) - waves_before,
            1,
            "2 independent BLAS refits must run in 1 concurrent wave"
        );
        assert_eq!(
            mgr.as_map_version.load(Ordering::Relaxed),
            ver_before,
            "in-place refits must not bump as_map_version"
        );
        let hit2 = trace_once(0x4300_0000);
        assert_eq!(hit2[0], 1, "post-refit hit");
        assert!(
            (f32::from_bits(hit2[1]) - 2.5).abs() < 1e-4,
            "expected refitted tri B at z=0.5 (t=2.5), got t={}",
            f32::from_bits(hit2[1])
        );
        assert_eq!(hit2[2], 0xBBB, "refitted tri B must now be closest hit");
        let _ = (&verts_a, &verts_b, &insts);
    }

    /// An instance's 16 dwords: `transform`, then id 0x1234 with mask 0xFF,
    /// contribution 0x56 with flags 0xC3 (the title's 0xC0 and two D3D12
    /// flags), and the structure `blas`.
    fn instance_words(transform: [f32; 12], blas: u64) -> [u32; 16] {
        let mut w = [0u32; 16];
        for (d, f) in w.iter_mut().zip(transform) {
            *d = f.to_bits();
        }
        w[12] = 0xFF00_1234;
        w[13] = 0xC300_0056;
        w[14] = blas as u32;
        w[15] = (blas >> 32) as u32;
        w
    }

    const GOOD: [f32; 12] = [1.5, 0.0, 0.25, -4096.0, 0.0, 2.0, 0.0, 12.0, 0.0, 0.0, 0.5, 300.0];
    const IDENTITY: [f32; 12] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];

    /// The guard's cases: (transform given, transform wanted, mask kept, why).
    fn guard_cases() -> Vec<([f32; 12], [f32; 12], bool, u32)> {
        let mut cases = vec![(GOOD, GOOD, true, 0)];
        for (at, bad) in [(0, f32::NAN), (3, f32::INFINITY), (6, f32::NEG_INFINITY), (11, -2.0e10), (5, 1.5e10)] {
            let mut t = GOOD;
            t[at] = bad;
            cases.push((t, IDENTITY, false, 1));
        }
        // 1e10 itself is within the bound.
        let mut t = GOOD;
        t[3] = 1.0e10;
        cases.push((t, t, true, 0));
        // Flattened to nothing along an axis, and shrunk to a point; a thin one passes.
        let scaled = |x: f32, y: f32, z: f32| [x, 0.0, 0.0, 5.0, 0.0, y, 0.0, 6.0, 0.0, 0.0, z, 7.0];
        cases.push((scaled(1.0, 0.0, 1.0), IDENTITY, false, 2));
        cases.push((scaled(0.0, 0.0, 0.0), IDENTITY, false, 2));
        cases.push((scaled(1.0, 1e-5, -1.0), scaled(1.0, 1e-5, -1.0), true, 0));
        cases
    }

    /// The guard's rule (the Rust twin of [`REMAP_HLSL`]'s): a transform that is
    /// no number, infinite, past 1e10 or flattened gets the identity and mask 0;
    /// the id, contribution and structure stay; the flags byte keeps its four
    /// D3D12 flags.
    #[test]
    fn instances_out_of_bound_or_flat_get_the_identity_and_mask_0() {
        for (given, wanted, mask_kept, why) in guard_cases() {
            let mut w = instance_words(given, 0x1_2345_6780);
            assert_eq!(guard_instance(&mut w), why, "{given:?}");
            assert_eq!(w[..12], wanted.map(f32::to_bits), "transform of {given:?}");
            assert_eq!(w[12], if mask_kept { 0xFF00_1234 } else { 0x0000_1234 }, "id and mask of {given:?}");
            assert_eq!(w[13], 0x0300_0056, "contribution and flags of {given:?}");
            assert_eq!(w[14..], [0x2345_6780, 1], "structure of {given:?}");
        }
    }

    /// The bound is the same 1e10 in the Rust twin, the positions and the shader.
    #[test]
    fn the_bound_is_1e10_everywhere() {
        assert_eq!(f32::from_bits(BOUND_BITS), 1.0e10);
        assert!(REMAP_HLSL.matches("0x501502F9u").count() >= 3);
        assert!(positions_in_bound(&[1.0e10, -1.0e10, 0.0]));
        assert!(!positions_in_bound(&[0.0, f32::NAN, 0.0]));
        assert!(!positions_in_bound(&[0.0, 0.0, f32::NEG_INFINITY]));
        assert!(!positions_in_bound(&[2.0e10, 0.0, 0.0]));
        assert!(f32::from_bits(QUIET_NAN).is_nan());
    }

    /// The instance pass compiles with its guard and without.
    #[test]
    fn the_instance_pass_compiles_with_and_without_its_guard() {
        for guard in [true, false] {
            let code = crate::dxc::compile(&remap_source(guard), "remap", "cs_5_1");
            assert!(code.as_ref().is_ok_and(|c| !c.is_empty()), "guard {guard}: {:?}", code.err());
        }
    }

    /// A quantised vertex past 1e10 is decoded as a quiet NaN (all three
    /// coordinates), the others as before.
    #[test]
    fn quantised_positions_past_the_bound_become_nan() {
        if !instance_guard() {
            return;
        }
        // Header (bias, swizzle 2: as read, scale), then two vertices: q = 0 and q = max.
        let mut bytes: Vec<u32> = Vec::new();
        bytes.extend([1.0f32, 2.0, 3.0].map(f32::to_bits));
        bytes.push(2);
        bytes.extend([1.0e9f32, 1.0, 1.0].map(f32::to_bits));
        bytes.push(0);
        bytes.extend([0u32, 0u32]);
        bytes.extend([0xFFFF_FF00u32, 0]);
        let vb_va = bytes.as_ptr() as u64 + 0x20;
        let before = GUARDED[0].load(Ordering::Relaxed);
        let mut stage = Vec::new();
        let (off, ..) = decode_rockstar_quant24_vb(vb_va, 2, 8, &mut stage).expect("decoded");
        let f = |i: usize| f32::from_le_bytes(stage[off as usize + 4 * i..][..4].try_into().unwrap());
        assert_eq!([f(0), f(1), f(2)], [1.0, 2.0, 3.0]);
        assert!((3..6).all(|i| f(i).to_bits() == QUIET_NAN), "{:?}", (f(3), f(4), f(5)));
        assert!(GUARDED[0].load(Ordering::Relaxed) > before);
    }

    /// The instance pass on the card gives what its Rust twin gives: the
    /// guarded instances keep their place, id, contribution and structure; a
    /// missing structure is masked as before; the counters count.
    #[test]
    #[ignore = "needs a D3D12 card and a shader compiler (the CI's runner has neither): --ignored"]
    fn the_instance_pass_on_the_card_matches_its_twin() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let device = &host.device;
        let code = crate::dxc::compile(&remap_source(true), "remap", "cs_5_1").expect("compiled");
        let cases = guard_cases();
        const KNOWN: u64 = 0x1_2345_6780;
        const HOST_VA: u64 = 0x9_8765_4300;
        let mut src: Vec<u32> = Vec::new();
        for (given, ..) in &cases {
            src.extend(instance_words(*given, KNOWN));
        }
        // And one whose structure is unknown.
        src.extend(instance_words(GOOD, 0xDEAD_0000));
        let n = (src.len() / 16) as u32;
        // The table: 16 entries, KNOWN at its hash.
        let cap = 16u32;
        let mut table = vec![0u32; cap as usize * 4];
        let slot = (hash_u64(KNOWN) & (cap - 1)) as usize;
        table[slot * 4..slot * 4 + 4].copy_from_slice(&[KNOWN as u32, (KNOWN >> 32) as u32, HOST_VA as u32, (HOST_VA >> 32) as u32]);
        let upload = |words: &[u32]| {
            let buf = make_buffer(device, D3D12_HEAP_TYPE_UPLOAD, (words.len() * 4) as u64, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
            unsafe {
                let mut p = std::ptr::null_mut();
                buf.Map(0, None, Some(&mut p)).unwrap();
                std::ptr::copy_nonoverlapping(words.as_ptr(), p.cast::<u32>(), words.len());
                buf.Unmap(0, None);
            }
            buf
        };
        let src_buf = upload(&src);
        let table_buf = upload(&table);
        let uav = |bytes: u64| make_buffer(device, D3D12_HEAP_TYPE_DEFAULT, bytes, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        let dst = uav(u64::from(n) * 64);
        let stats = uav(256);
        let seen = uav(256);
        let rb_size = u64::from(n) * 64 + 256;
        let readback = make_buffer(device, D3D12_HEAP_TYPE_READBACK, rb_size, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
        let list = host.new_list().expect("new_list");
        unsafe {
            let root: ID3D12RootSignature = device.CreateRootSignature(0, &code).unwrap();
            let pso: ID3D12PipelineState = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
                .unwrap();
            for r in [&src_buf, &table_buf, &dst, &stats, &seen, &readback] {
                list.keep(r);
            }
            list.keep(&root);
            list.keep(&pso);
            let params: [u32; 4] = [n, cap - 1, 0, 0];
            list.list.SetComputeRootSignature(&root);
            list.list.SetPipelineState(&pso);
            list.list.SetComputeRoot32BitConstants(0, 4, params.as_ptr().cast(), 0);
            list.list.SetComputeRootShaderResourceView(1, src_buf.GetGPUVirtualAddress());
            list.list.SetComputeRootShaderResourceView(2, table_buf.GetGPUVirtualAddress());
            list.list.SetComputeRootUnorderedAccessView(3, dst.GetGPUVirtualAddress());
            list.list.SetComputeRootUnorderedAccessView(4, stats.GetGPUVirtualAddress());
            list.list.SetComputeRootUnorderedAccessView(5, seen.GetGPUVirtualAddress());
            list.list.Dispatch(n.div_ceil(64), 1, 1);
            let to_copy = [
                transition(&dst, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE),
                transition(&stats, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE),
            ];
            list.list.ResourceBarrier(&to_copy);
            list.list.CopyBufferRegion(&readback, 0, &dst, 0, u64::from(n) * 64);
            list.list.CopyBufferRegion(&readback, u64::from(n) * 64, &stats, 0, 32);
            list.list.Close().expect("Close");
        }
        host.execute(&[&list]);
        let out = unsafe {
            let mut p = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut p)).unwrap();
            let out = std::slice::from_raw_parts(p.cast::<u32>(), (rb_size / 4) as usize).to_vec();
            readback.Unmap(0, None);
            out
        };
        let (mut out_of_bound, mut flat) = (0, 0);
        for (i, (given, ..)) in cases.iter().enumerate() {
            let mut want = instance_words(*given, KNOWN);
            match guard_instance(&mut want) {
                1 => out_of_bound += 1,
                2 => flat += 1,
                _ => {}
            }
            want[14] = HOST_VA as u32;
            want[15] = (HOST_VA >> 32) as u32;
            assert_eq!(out[i * 16..i * 16 + 16], want, "instance {i}: {given:?}");
        }
        // The unknown structure: masked, no structure, its transform as given.
        let last = cases.len() * 16;
        assert_eq!(out[last..last + 12], GOOD.map(f32::to_bits));
        assert_eq!(out[last + 12..last + 16], [0x0000_1234, 0x0300_0056, 0, 0]);
        let words = &out[n as usize * 16..];
        assert_eq!(words[0], n - 1, "matched");
        assert_eq!(words[1], 1, "missed");
        assert_eq!([words[4], words[5], words[6]], [out_of_bound, flat, n], "out of bound, flat, flags cut");
    }

    /// COM references held on `r` (read with an AddRef and its Release).
    fn refs(r: &ID3D12Resource) -> u32 {
        let u: windows::core::IUnknown = r.cast().expect("IUnknown");
        // SAFETY: a live object; the AddRef is released at once.
        unsafe {
            let n = (u.vtable().AddRef)(u.as_raw());
            (u.vtable().Release)(u.as_raw());
            n
        }
    }

    /// A BLAS built again with another shape at its title address while a
    /// list not yet submitted traces a TLAS built over it: the list that builds
    /// it again holds the old one until its reset, and gives it back there (not
    /// before); a list dropped without a reset lets it go too.
    #[test]
    #[ignore = "needs dxcompiler.dll and a card with DXR 1.1 (the CI's runner has neither): --ignored"]
    fn a_blas_replaced_while_a_waiting_list_traces_it_is_kept_until_the_reset() {
        let Some(host) = crate::host::host() else {
            return;
        };
        assert!(supported(&host.device), "host GPU does not support DXR 1.1");
        if !keep_replaced() {
            return;
        }
        let mgr = manager().expect("HwRtManager init");
        const BLAS: u64 = 0x5100_0000;
        const TLAS: u64 = 0x5300_0000;
        let verts: Box<[f32; 18]> = Box::new([
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 2.0, 0.0, 0.0, 3.0, 0.0, 0.0, 2.0, 1.0, 0.0,
        ]);
        let vb_va = verts.as_ptr() as u64;
        let blas = |vertex_count: u32| OwnedBuild {
            dest_va: BLAS,
            source_va: 0,
            is_tlas: false,
            is_rehydrate: false,
            flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32,
            num_descs: 1,
            instance_descs_va: 0,
            geometries: vec![OwnedGeometry::Triangles {
                flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE.0 as u32,
                transform3x4: 0,
                index_format: 0,
                vertex_format: DXGI_FORMAT_R32G32B32_FLOAT.0 as u32,
                index_count: 0,
                vertex_count,
                index_buffer: 0,
                vertex_buffer: vb_va,
                vertex_stride: 12,
                tx_copy: None,
            }],
            postbuild: Vec::new(),
        };
        let insts: Box<[D3D12_RAYTRACING_INSTANCE_DESC; 1]> = Box::new([D3D12_RAYTRACING_INSTANCE_DESC {
            Transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            _bitfield1: 0x1 | (0xFF << 24),
            _bitfield2: 0,
            AccelerationStructure: BLAS,
        }]);
        let host_blas = || {
            let map = mgr.as_map.read().unwrap();
            let e = map.get(&BLAS).expect("BLAS built");
            (e.gpu_va, e.buffer.clone())
        };
        let mut state = crate::draw::State::default();

        // A list that builds the BLAS and a TLAS over it, and traces the TLAS:
        // translated, not yet submitted.
        let waiting = host.new_list().expect("new_list");
        mgr.execute_build(&waiting, &mut state, &blas(3));
        mgr.execute_build(
            &waiting,
            &mut state,
            &OwnedBuild {
                dest_va: TLAS,
                source_va: 0,
                is_tlas: true,
                is_rehydrate: false,
                flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32,
                num_descs: 1,
                instance_descs_va: insts.as_ptr() as u64,
                geometries: Vec::new(),
                postbuild: Vec::new(),
            },
        );
        assert_ne!(tlas_gpu_va(&waiting, TLAS), mgr.empty_tlas.gpu_va);
        let (old_va, old) = host_blas();

        // Another list builds it again with another shape: a new buffer.
        let kept_before = KEPT_REPLACED[0].load(Ordering::Relaxed);
        let rebuild = host.new_list().expect("new_list");
        mgr.execute_build(&rebuild, &mut state, &blas(6));
        let (new_va, newer) = host_blas();
        assert_ne!(new_va, old_va, "built again into a new buffer");
        assert!(KEPT_REPLACED[0].load(Ordering::Relaxed) > kept_before, "counted");
        // Held by the rebuilding list until its reset, and given back there.
        let held = refs(&old);
        unsafe { rebuild.list.Close() }.expect("Close");
        rebuild.reset();
        assert_eq!(refs(&old), held - 1, "the old BLAS given back at the reset");

        // Built again by a list dropped without a reset: let go with it.
        let other = host.new_list().expect("new_list");
        mgr.execute_build(&other, &mut state, &blas(3));
        assert_ne!(host_blas().0, new_va);
        let held = refs(&newer);
        drop(other);
        assert_eq!(refs(&newer), held - 1, "let go with the list's other objects");

        unsafe { waiting.list.Close() }.expect("Close");
        drop(waiting);
        let _ = (&verts, &insts);
    }
}
