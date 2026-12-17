//! Synthetic row permutations on hosts supporting waves of at least 32 lanes.

use super::host::{Dispatch, Host, Root, View};
use super::{HostShader, lower, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

const THREADS: u32 = 128;
const OLD: u32 = 42;
const BASE: u32 = 0x1234_0000;

fn native(cross: bool, fi: bool, bc: bool, alias: bool, wave64: bool) -> NativeProgram {
    let mov = |dst: u32, src: u32| 0x7E00_0200 | dst << 17 | src;
    let smov = |dst: u32, src: u32| 0xBE80_0300 | dst << 16 | src;
    let mut words = vec![
        smov(5, 128),
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25,   // s_load_dwordx4 s[8:11], s[4:5], 0
        0x340E_0082, // v_lshlrev_b32 v7, 2, v0 (output byte offset)
        0x4A0A_00FF,
        BASE, // v_add_nc_u32 v5, BASE, v0
        mov(6, if alias { 256 + 5 } else { 128 + OLD }),
    ];
    words.push(if wave64 { 0xBEFE_0402 } else { smov(126, 2) }); // exec = s[2:3] / s2
    words.extend([
        0xD400_0006
            | (if cross { 0x378 } else { 0x377 }) << 16
            | u32::from(fi) << 11
            | u32::from(bc) << 12,
        (256 + if alias { 6 } else { 5 }) | (1 << 18),
    ]); // v_permlane[x]16_b32 v6, v5/v6, s0, s1
    words.push(if wave64 { 0xBEFE_04C1 } else { smov(126, 193) }); // restore EXEC
    words.extend([
        0x38 << 26 | 0x1C << 18 | 1 << 12,
        0x80 << 24 | 2 << 16 | 6 << 8 | 7, // buffer_store_dword v6, v7, s[8:11], 0 offen
        0xBF81_0000,
    ]);
    NativeProgram {
        stage: HwStage::Cs,
        wave64,
        vgprs: 8,
        layout: vec![
            RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 4,
                slot: 1,
            },
        ],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1,
            threads: [THREADS, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

fn lowered(native: &NativeProgram, host_wave: u32) -> Result<HostShader, ShaderError> {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resources");
    let io = io::raise(&p, native).expect("io");
    let was = lower::TEST_HOST_WAVE.replace(Some(host_wave));
    let result = lower::lower(&lower::Parts {
        native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
        early_depth: false,
    });
    lower::TEST_HOST_WAVE.set(was);
    let result = result?;
    let shader = HostShader {
        stage: HwStage::Cs,
        dxil: result.dxil,
        user_data: result.user_data,
        samplers: result.samplers,
        static_samplers: Vec::new(),
        root_cbvs: result.root_cbvs,
        root_srvs: result.root_srvs,
        root_uavs: result.root_uavs,
        root_indexed_views: res.root_indexed_views,
        half_views: Vec::new(),
        tlas_srvs: Vec::new(),
    };
    match validator::Validator::load(validator::Validator::default_path().as_deref()) {
        Ok(mut v) => {
            let mut copy = shader.dxil.clone();
            v.validate(&mut copy).expect("DXIL validation");
            assert_eq!(copy[4..20], shader.dxil[4..20], "container hash");
        }
        Err(e) => eprintln!("DXIL validator unavailable: {e}"),
    }
    Ok(shader)
}

#[test]
fn permlane_fetch_inactive_outside_the_host_branch_is_rejected() {
    let mut native = native(true, true, false, false, false);
    let mut words: Vec<u32> = native
        .code
        .chunks_exact(4)
        .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
        .collect();
    // Skip the permutation when EXEC is empty. Structurisation turns this
    // into a host lane branch, so FI cannot read lanes that took the skip.
    words.insert(8, 0xBF88_0002); // s_cbranch_execz +2 (to the EXEC restore)
    native.code = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    assert!(matches!(
        lowered(&native, 32),
        Err(ShaderError::Unsupported {
            what: "a permlane fetch from lanes outside the host branch",
            ..
        })
    ));
}

/// [`native`] (wave64, fetching from inactive lanes) with the permutation behind a skip:
/// `s_cbranch_execz` over it, to the restore of EXEC.
fn behind_a_skip(cross: bool) -> NativeProgram {
    let mut native = native(cross, true, false, false, true);
    let mut words: Vec<u32> = native
        .code
        .chunks_exact(4)
        .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
        .collect();
    assert_eq!(words[7], 0xBEFE_0402); // s_mov_b64 exec, s[2:3]
    words.insert(8, 0xBF88_0002); // s_cbranch_execz +2 (to the EXEC restore)
    native.code = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    native
}

/// [`super::emit`] of `native` on a host of 64-lane waves, with `VICTORY_WAVE64_RETRY` as
/// `retry`; and the per-lane form of `native` without its skips.
fn emitted_on_64(native: &NativeProgram, retry: bool) -> (Result<HostShader, ShaderError>, Vec<u8>) {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resources");
    let io = io::raise(&p, native).expect("io");
    let container = crate::dxbc::build(&[]);
    let c = crate::dxbc::Container::parse(&container).unwrap();
    let form = ir::without_skips(&p, false).expect("the skip is left out");
    let form_st = structure::structure(&form).expect("structure");
    let form_res = resource::track(&form, &native.layout, native.stage, Some(&form_st)).expect("resources");
    let form_io = io::raise(&form, native).expect("io");
    let was = lower::TEST_HOST_WAVE.replace(Some(64));
    let before = super::TEST_WAVE64_RETRY.replace(Some(retry));
    let emitted = super::emit(&c, native, &p, &st, &io, &res);
    let without = super::emit_program(&c, native, &form, &form_st, &form_io, &form_res);
    super::TEST_WAVE64_RETRY.set(before);
    lower::TEST_HOST_WAVE.set(was);
    (emitted, without.expect("the form without the skip").0.dxil)
}

/// Issue #181 (after Mhyster/vodka-linux-amd 9159b25b): on a host whose waves are the
/// console's 64 lanes, a wave64 compute program refused for code that needs every lane
/// where it stands is translated without its skips. Here a row permutation that fetches
/// from inactive lanes, behind `s_cbranch_execz`: a lane that took the skip on its own
/// cannot be read from, so the program is refused; without the skip every lane walks the
/// permutation with its EXEC bit, as on the console, which skips only when no lane is left.
/// `VICTORY_WAVE64_RETRY=0`: refused as before. On the card: each lane whose EXEC bit is set
/// gets the lane the selectors name, whether that lane's bit is set or not (RDNA2 ISA
/// 12.12, FI), the others keep what they had.
#[test]
fn a_permlane_fetch_behind_a_skip_is_translated_without_the_skip_on_64_lane_waves() {
    for cross in [false, true] {
        let native = behind_a_skip(cross);
        let (off, _) = emitted_on_64(&native, false);
        assert!(
            matches!(&off, Err(ShaderError::Unsupported { what, .. }) if *what == lower::FETCH_OUTSIDE),
            "cross={cross}: {:?}",
            off.map(|_| ())
        );
        let (on, without) = emitted_on_64(&native, true);
        let shader = on.unwrap_or_else(|e| panic!("cross={cross}: {e}"));
        assert_eq!(shader.dxil, without, "cross={cross}: the form without the skip");
        match validator::Validator::load(validator::Validator::default_path().as_deref()) {
            Ok(mut v) => {
                let mut copy = shader.dxil.clone();
                v.validate(&mut copy).expect("DXIL validation");
            }
            Err(e) => eprintln!("DXIL validator unavailable: {e}"),
        }
    }
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device; the card check is skipped");
        return;
    };
    let mut options = windows::Win32::Graphics::Direct3D12::D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
    // SAFETY: options is the correctly sized output for this feature query.
    unsafe {
        host.device
            .CheckFeatureSupport(
                windows::Win32::Graphics::Direct3D12::D3D12_FEATURE_D3D12_OPTIONS1,
                (&raw mut options).cast(),
                size_of_val(&options) as u32,
            )
            .expect("wave capabilities");
    }
    if !(options.WaveLaneCountMin..=options.WaveLaneCountMax).contains(&64) {
        eprintln!(
            "the hardware device has no 64-lane waves ({}..{}); the card check is skipped",
            options.WaveLaneCountMin, options.WaveLaneCountMax
        );
        return;
    }
    for cross in [false, true] {
        let (on, _) = emitted_on_64(&behind_a_skip(cross), true);
        let shader = on.expect("translated");
        let (root, pso) = host.compute_pipeline(&shader).expect("permlane pipeline");
        let selectors = [0xF10E_2D3Cu32, 0x4B5A_6978];
        // (0: no lane is left, the console skips; the others: some lanes walk it)
        for mask in [u32::MAX, 0x5555_5555, 0xFFFF_0000, 1, 0] {
            let constants = [selectors[0], selectors[1], mask, mask];
            let mut ud = vec![0; shader.user_data_dwords() as usize];
            for u in &shader.user_data {
                ud[u.index as usize] = if u.root == RootType::Constants { constants[u.dword as usize] } else { 0 };
            }
            let out = host
                .dispatch(
                    &root,
                    &pso,
                    &Dispatch {
                        roots: vec![(0, Root::Constants(ud))],
                        views: &[View::RawUav(THREADS)],
                        samplers: &[],
                        groups: [1, 1, 1],
                    },
                )
                .expect("dispatch permlane");
            for t in 0..THREADS {
                let packed = u64::from(selectors[0]) | u64::from(selectors[1]) << 32;
                let pick = (packed >> (4 * (t % 16))) as u32 & 15;
                let src = ((t & !15) ^ if cross { 16 } else { 0 }) | pick;
                let want = if mask >> (t % 32) & 1 == 0 { OLD } else { BASE + src };
                assert_eq!(out[0][t as usize], want, "cross={cross} mask={mask:x} lane={t}");
            }
        }
    }
    eprintln!("ran on the hardware device: the permutation behind a skip, on 64-lane waves");
}

#[test]
fn permlane_rows_and_inactive_sources() {
    let _one = super::valu_tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut ran = 0;
    for (backend, warp) in [("hardware", false), ("WARP", true)] {
        let Ok(host) = Host::new(warp) else {
            eprintln!("no SM 6.6 {backend}; skipped");
            continue;
        };
        let mut options =
            windows::Win32::Graphics::Direct3D12::D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
        // SAFETY: options is the correctly sized output for this feature query.
        unsafe {
            host.device
                .CheckFeatureSupport(
                    windows::Win32::Graphics::Direct3D12::D3D12_FEATURE_D3D12_OPTIONS1,
                    (&raw mut options).cast(),
                    size_of_val(&options) as u32,
                )
                .expect("wave capabilities");
        }
        eprintln!(
            "{backend} waves {}..{}",
            options.WaveLaneCountMin, options.WaveLaneCountMax
        );
        if options.WaveLaneCountMax < 32 {
            eprintln!("{backend} cannot hold two 16-lane rows; GPU checks skipped");
            continue;
        }
        ran += 1;
        eprintln!("permlane: testing row and EXEC cases on {backend}");
        for wave64 in [false, true] {
            if options.WaveLaneCountMin > if wave64 { 64 } else { 32 } {
                eprintln!("{backend} does not support the requested console wave size; skipped");
                continue;
            }
            for cross in [false, true] {
                for fi in [false, true] {
                    for bc in [false, true] {
                        for alias in [false, true] {
                            let shader = lowered(
                                &native(cross, fi, bc, alias, wave64),
                                options.WaveLaneCountMax,
                            )
                            .expect("lower permlane");
                            let (root, pso) =
                                host.compute_pipeline(&shader).expect("permlane pipeline");
                            for selectors in [
                                [0x7654_3210u32, 0xFEDC_BA98], // identity
                                [0x89AB_CDEF, 0x0123_4567],    // reverse
                                [0, 0],                        // broadcast lane 0
                                [u32::MAX, u32::MAX],          // broadcast lane 15
                                [0xF10E_2D3C, 0x4B5A_6978],    // arbitrary; both selector words
                            ] {
                                for mask in [u32::MAX, 0x5555_5555, 0xFFFF_0000, 1, 0] {
                                    let constants = [selectors[0], selectors[1], mask, mask];
                                    let mut ud = vec![0; shader.user_data_dwords() as usize];
                                    for u in &shader.user_data {
                                        ud[u.index as usize] = if u.root == RootType::Constants {
                                            constants[u.dword as usize]
                                        } else {
                                            0
                                        };
                                    }
                                    let out = host
                                        .dispatch(
                                            &root,
                                            &pso,
                                            &Dispatch {
                                                roots: vec![(0, Root::Constants(ud))],
                                                views: &[View::RawUav(THREADS)],
                                                samplers: &[],
                                                groups: [1, 1, 1],
                                            },
                                        )
                                        .expect("dispatch permlane");
                                    for t in 0..THREADS {
                                        let pos = t % 16;
                                        let packed =
                                            u64::from(selectors[0]) | u64::from(selectors[1]) << 32;
                                        let pick = (packed >> (4 * pos)) as u32 & 15;
                                        let src = ((t & !15) ^ if cross { 16 } else { 0 }) | pick;
                                        let old = if alias { BASE + t } else { OLD };
                                        let want = if mask >> (t % 32) & 1 == 0 {
                                            old
                                        } else if fi || mask >> (src % 32) & 1 != 0 {
                                            BASE + src
                                        } else if bc {
                                            0
                                        } else {
                                            old
                                        };
                                        let got = out[0][t as usize];
                                        assert_eq!(
                                            got, want,
                                            "{backend} wave64={wave64} cross={cross} fi={fi} bc={bc} alias={alias} selectors={selectors:x?} mask={mask:x} lane={t}"
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        eprintln!("permlane: all row and EXEC cases passed on {backend}");
    }
    if ran == 0 {
        eprintln!("no SM 6.6 device with 32-lane rows; GPU checks skipped");
    }
}
