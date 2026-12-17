//! Xbox Series shaders to host shaders.
//!
//! An Xbox Series shader is a standard DXBC container ([`dxbc`]). Its `DXIL`
//! part ([`dxil`]) may carry Xbox additions around the LLVM bitcode: an
//! `XDAT` table before it indexing blobs after it, among them `xbop`
//! (compiler options) and the zlib-compressed GFX10 code. The bitcode may use
//! console-only intrinsics, so the GFX10 code is translated in general.

pub mod bvh;
pub mod dxbc;
pub mod dxil;
pub mod emit;
pub mod gfx10;
pub mod io;
pub mod ir;
pub mod native;
pub mod resource;
pub mod spill;
pub mod structure;

/// The version of what the translator makes, part of the key of every
/// cached translation (`victory-gpu`'s `shader_cache`): **bump it with any
/// change that changes the translation of a shader** (its DXIL or what the
/// host binds for it). Changes that do not (speed, diagnostics, tests,
/// shaders that did not translate before) leave it, and every shader
/// translated before is kept across the rebuild. `victory shaders`
/// translates again what an earlier build of the translator cached and says
/// how many came out different: if any did, the bump was due.
/// (0x4c00_0001 and up: the Linux tree's, with #927's half views and the
/// raw typed loads; 0x4c00_0004: 64-bit compares and v_mad_u64_u32 carries
/// worked out dword by dword, fxceless 1506 and 1507; 0x4c00_0005: s_min/s_max
/// give the compare to SCC, legacy multiply-adds keep +0 (leotux 3b2a744, from
/// Vice-Tay 3c83a33 and 4f2f58f); 0x4c00_0006: gfx10 decoder fixes from
/// leotux (v_nop and friends no longer take a literal, v_cmpx writes EXEC,
/// _g16 gradients packed, export target 16, annotateHandle not reused across
/// blocks); 0x4c00_0007: a pixel program's killed lanes go on with their
/// live quad (anoyarou d8d7473), 4,857 programs; 0x4c00_0008:
/// `VICTORY_KILL_CONTINUE` (lobomfz/VIctory-xmem 3a05601), in the shader
/// cache's key when on: 1,149 programs with it set, none without; upstream's own
/// numbers stay below; 0x4c00_0009 (issue #61): LDS accesses past the program's
/// allocation read 0 and drop writes (DexNom 0603b733), the uniform and
/// constant lane masks of v_cndmask, a lane mask joined with data on a skip
/// edge, SCC of s_lshl<n>_add and of signed add and subtract, centroid reads,
/// float-to-integer without double rounding, VCCZ at the guest wave width,
/// bitwise abs and neg of v_mov and v_cndmask (14,427 programs change in text
/// by that step alone), and of v_cmp_class (507 more); pictures checked on nine
/// recorded frames; 0x4c00_000a (issue #61, the rest): the early depth of the
/// cell-window prepass (xmem fe13f182, 1 program), mesh groups in whole waves,
/// mesh loops left through their exit at the limit, 16-bit writes over the
/// registers the host lacks (VIctory-NVIDIA 6bbb6bca without its oracle tests,
/// 291 programs); 0x4c00_000c (issue #145): `VICTORY_HWRT` (dakisback2's
/// ray-query lifter), in the shader cache's key when on: 405 traversal loops
/// of 64 programs become host ray queries with it set, none skipped; without
/// it all 25,694 translations come out as before, and 195 are refused either
/// way; 0x4c00_000d (issue #145): with `VICTORY_HWRT`, a lifted query's ray is
/// traced only when it is one (no NaN, t min not past t max), after larp's
/// guard; nothing changes without the switch; 0x4c00_000e (issue #68): skips over a
/// numeric scalar read after their join taken wave-wide in programs without a group barrier
/// (xmem #1115, 1 program), normalized codes' quotient by `fma(f, hi, f * lo)`
/// (`VICTORY_NORM_SPLIT`, larp #5515, 9,764 programs); 0x4c00_0012 (issue #150): with
/// `VICTORY_HWRT`, a committed hit's object-to-world rows are read with DXIL's
/// committed getter, 188, not 187, the candidate's world-to-object one the op
/// table named (ReTerryDavis/ReVIctory PR #496; `VICTORY_RQ_GETTERS=0`: 187, in
/// the shader cache's key when off): 6 of the 64 lifted programs change (216
/// reads), nothing else, 195 refused as before (counted on 0x4c00_000d; 0x4c00_000f
/// was this change without issue #68's, never merged);
/// 0x4c00_0013 (issue #151):
/// `VICTORY_MESH_EXACT` (Revive PR #138, from larp-amd 5414ec2a), on, in the
/// shader cache's key when not: mesh programs give the host their own counts,
/// all 8,765 of the archive (`verify`: 0 shape mismatches); they alone change,
/// the 16,929 others and the 195 refusals stay; with `=0` all 25,694
/// translations are as before (counted on 0x4c00_000d; 0x4c00_0010 was this change
/// without issue #68's, never merged); 0x4c00_0014: the two together
/// (0x4c00_0012 and 0x4c00_0013 each without the other, on their branches);
/// 0x4c00_0016 (issue #148): `VICTORY_INTERP_PAIRS`, on, in the shader cache's
/// key when off: a first half of an interpolation whose register a later
/// write only overwrites, for every lane that had its value (no guard, or the
/// first half's own guard in its block), is no longer taken for one read as
/// data, so its pair stays a hardware interpolation and its attribute row is
/// no longer read per vertex: 4,648 of 25,694 translations change, all pixel
/// programs that declared `SV_Barycentrics`; programs reading per vertex
/// 4,841 -> 1,328 (`attributeAtVertex` calls 171,867 -> 27,564); 195 refused
/// as before; with `=0` the base's reading (counted on 0x4c00_0014;
/// 0x4c00_0015 was the same without the guard rule, counted only, never run);
/// 0x4c00_0026 (issue #68): `VICTORY_SAMPLER_ONCE`, on, in the shader cache's key
/// when off: an immediate sampler's handle is made once in the entry block for
/// each (slot, comparison) and reused (tyr0nsur/Darner d776246a, from Paliton's
/// PR #438): 7,867 of 25,694 translations change, 195 refused as before (counted
/// on 0x4c00_0016);
/// 0x4c00_0020 (issue #166): with `VICTORY_HWRT`, the guard of a lifted query's
/// ray gives a t min below `+0`, or `-0`, as `+0` and wants the two ends in
/// order as bits too (`VICTORY_HWRT_TMIN_CLAMP`, after larp #3586 and #4550),
/// and refuses an origin or direction outside ±1e10 and a direction that goes
/// nowhere (`VICTORY_HWRT_RAY_FINITE`, after ka1qux/clancy-larp 34c733f0); both
/// on, each in the shader cache's key when off: the 64 lifted programs change
/// (61 by the first alone, 64 by the second), nothing else, 195 refused as
/// before; with both `=0` all 25,694 translations are as before (counted on
/// 0x4c00_0016);
/// 0x4c00_0021: issue #166's guard (0x4c00_0020 on its branch) and issue #68's
/// handles (0x4c00_0026) together, both on: against 0x4c00_0026 the 64 lifted
/// programs change, nothing else, 195 refused as before (counted on 0x4c00_0026);
/// 0x4c00_0023 (issue #67; after 0x4c00_0026, its number was given out ahead
/// with those of the other branches of the 2026-12-15 watch and never served
/// before): `VICTORY_FAST_FP`, on, on an AMD RDNA host, told apart in the shader
/// cache's key when a translation is without it: f32 adds, subtracts and
/// multiplies carry LLVM's `fast` flags, but for what the position, the depth,
/// the clip and cull distances and tests for no number are computed from, for
/// divisions and for negations (iceboerg00/larp-amd PR #1386, vodka's `FAST_FP`
/// pass): 22,399 of 25,694 translations change, 195 refused as before (counted
/// on 0x4c00_0026; run on its branch only);
/// 0x4c00_0024: issue #67's flags (0x4c00_0023 on its branch) with issue #166's
/// guard and issue #68's handles (0x4c00_0021), all on: against 0x4c00_0021 the
/// same 22,399 of 25,694 translations change, 195 refused as before (counted on
/// 0x4c00_0021);
/// 0x4c00_0028 (issue #115; 0x4c00_0025 to 0x4c00_0027 were given to other
/// branches): `VICTORY_MESH_RECORD_AT_SOURCE`, on, in the shader cache's key
/// when set: the terrain tessellation's CalcChunkOffsets writes its mesh
/// records (x, 1, 1) (`emit::by_code`, after gamingwithhomie/larp), that one
/// program changed;
/// 0x4c00_0029 (issue #148): a pixel program's quad mask variant
/// (`emit::translate_quad_masked`, `emit::quad_mask_ps`, after
/// iceboerg00/larp-amd), cached under a converter of its own: against
/// 0x4c00_0028 the 25,694 plain translations come out the same, 195 refused as
/// before, and the 12,056 pixel programs' variants all translate (counted on
/// 0x4c00_0028, `VICTORY_QUAD_MASK_ALL=1`);
/// 0x4c00_002e (issue #181, after Mhyster/vodka-linux-amd 9159b25b): a console
/// wave64 compute program refused for code that needs every lane where it
/// stands tried without its early-outs and skips on a host of 64-lane waves
/// too (`VICTORY_WAVE64_RETRY`), and `v_dot2c_f32_f16` / `v_dot4c_i32_i8`
/// accumulators in the lane-uniform proof: counted on 0x4c00_0029, the 25,694
/// translations come out the same and the 195 refusals stay, no program of
/// the archive reaches either.)
pub const TRANSLATOR_VERSION: u32 = 0x4c00_002e;

pub use dxbc::{Container, FourCC, Part};
pub use dxil::{DxilProgram, ShaderKind, XboxExtras};
pub use native::{
    HwStage, NativeProgram, ResourceType, RootParam, RootType, UsedResource, native_programs,
};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ShaderError {
    #[error("not a DXBC container")]
    NotDxbc,
    #[error("malformed shader: {0}")]
    Malformed(&'static str),
    #[error("GFX10 code at {offset:#x}: {reason}")]
    Isa { offset: usize, reason: &'static str },
    /// Valid code the translator cannot handle yet: an opcode name or a construct.
    #[error("GFX10 code at {offset:#x}: {what} is not supported")]
    Unsupported { offset: usize, what: &'static str },
}
