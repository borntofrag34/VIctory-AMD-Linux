//! End-to-end tests of what a program tells about a view by how it uses it:
//! descriptors read for sizes (the dwords of a view no instruction uses) and
//! counters, lowered to DXIL, validated by `dxil.dll` when present, and run
//! on the host GPU and WARP.

use super::host::{Stride, View};
use super::waterfall_tests::run;
use super::{HostShader, lower, validator};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

/// Lowers a wave32 compute program of one thread with the table of views at
/// s0 and the view heap at s1; `srv`: the dwords and the stride of the used
/// resource at the table's first entry (the third is a raw UAV).
fn build(words: &[u32], srv: (u8, u32)) -> Result<HostShader, ShaderError> {
    build_used(words, &[(ResourceType::Srv, 0, srv.0, srv.1), (ResourceType::Uav, 16, 4, 0)])
}

/// [`build`] with these used resources of the table at s0: (kind, dword in the table,
/// dwords, stride).
fn build_used(words: &[u32], used: &[(ResourceType, u32, u8, u32)]) -> Result<HostShader, ShaderError> {
    let param = |root, user_data| RootParam {
        root,
        table_offset_dwords: 0,
        sgprs: 1,
        base_register: 0,
        user_data,
        slot: 0,
    };
    let range = |kind, table_offset_dwords, dwords, stride| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords,
        lower_bound: 0,
        stride,
        dwords,
        user_data: 0,
        slot: 0,
    };
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 32,
        layout: vec![param(RootType::Table, 0), param(RootType::ResourceHeap, 1)],
        used: used.iter().map(|&(kind, at, dwords, stride)| range(kind, at, dwords, stride)).collect(),
        io: StageIo::Cs(ComputeIo {
            rsrc2: 2 << 1,
            threads: [1, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs)?;
    let st = structure::structure(&p)?;
    let res = resource::track(&p, &native.layout, native.stage, Some(&st))?;
    let io = io::raise(&p, &native)?;
    let lowered = lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
        early_depth: false,
    })?;
    let shader = HostShader {
        stage: HwStage::Cs,
        dxil: lowered.dxil,
        user_data: lowered.user_data,
        samplers: lowered.samplers,
        static_samplers: Vec::new(),
        root_cbvs: lowered.root_cbvs,
        root_srvs: lowered.root_srvs,
        root_uavs: lowered.root_uavs,
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        tlas_srvs: Vec::new(),
        list_words: lowered.list_words,
    };
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        v.validate(&mut shader.dxil.clone())
            .expect("DXIL validation failed");
    } else {
        eprintln!("no dxil.dll; validation skipped");
    }
    Ok(shader)
}

/// The table at s[2:3], its raw UAV's descriptor in s[20:23].
const TABLE: &[u32] = &[
    0xBE82_0300, // s_mov_b32 s2, s0
    0xBE83_0380, // s_mov_b32 s3, 0
    0xF408_0501, // s_load_dwordx4 s[20:23], s[2:3], 64
    0xFA00_0040,
];

/// Stores s4 and s5 at bytes 0 and 4 of the UAV.
const STORE: &[u32] = &[
    0x7E08_0204, // v_mov_b32 v4, s4
    0x7E0A_0205, // v_mov_b32 v5, s5
    0xE070_0000, // buffer_store_dword v4, off, s[20:23], 0
    0x8005_0400,
    0xE070_0004, // buffer_store_dword v5, off, s[20:23], 0 offset:4
    0x8005_0500,
    0xBF81_0000, // s_endpgm
];

/// `GetDimensions` of a texture as the console compiler expands it, from
/// the descriptor in s[8:15]: width in s4, height in s5, base level in s6.
const SIZES: &[u32] = &[
    0x9004_9E09, // s_lshr_b32 s4, s9, 30
    0x8F05_820A, // s_lshl_b32 s5, s10, 2
    0x8804_0504, // s_or_b32 s4, s4, s5
    0x8704_FF04, // s_and_b32 s4, s4, 0xffff
    0x0000_FFFF,
    0x9385_FF0A, // s_bfe_u32 s5, s10, 0x10000e
    0x0010_000E,
    0x9386_FF0B, // s_bfe_u32 s6, s11, 0x4000c
    0x0004_000C,
    0x8104_8104, // s_add_i32 s4, s4, 1
    0x8105_8105, // s_add_i32 s5, s5, 1
    0x9004_0604, // s_lshr_b32 s4, s4, s6
    0x9005_0605, // s_lshr_b32 s5, s5, s6
];

/// s_load_dwordx8 s[8:15], s[6:7], s12: entry 1 of the view heap.
const FROM_HEAP: &[u32] = &[
    0xBE86_0301, // s_mov_b32 s6, s1
    0xBE87_0380, // s_mov_b32 s7, 0
    0xBE8C_03A0, // s_mov_b32 s12, 32
    0xF40C_0203,
    0x1800_0000,
];

/// `s_load_dwordx4 s[8:11], s[2:3], 0`, then the record count in s4 and 0
/// in s5.
const COUNT: &[u32] = &[
    0xF408_0201,
    0xFA00_0000,
    0xBE84_030A, // s_mov_b32 s4, s10
    0xBE85_0380, // s_mov_b32 s5, 0
];

/// A puddle pass of the title picks three textures from the view heap,
/// reads the first one's size and samples the other two.
#[test]
fn the_size_of_a_heap_texture_nothing_reads() {
    let words = [TABLE, FROM_HEAP, SIZES, STORE].concat();
    let shader = build(&words, (8, 0)).expect("translates");
    let (one, texels) = ([[0.0; 4]; 1], [[0.0; 4]; 15]);
    let views = [
        View::Texture(1, 1, &one),
        View::Texture(5, 3, &texels),
        View::RawUav(2),
    ];
    for (label, got) in run(&shader, &views) {
        assert_eq!(got[..2], [5, 3], "{label}");
    }
}

/// Without the height nothing tells a 2D texture from the others: taken for
/// one, as most are. A volume's depth or an array's layers are no 2D
/// texture's.
#[test]
fn sizes_of_a_volume_or_an_array_stay_untranslated() {
    let width = [
        0x9004_9E09, // s_lshr_b32 s4, s9, 30
        0x8F05_820A, // s_lshl_b32 s5, s10, 2
        0x8804_0504, // s_or_b32 s4, s4, s5
    ];
    let words = [TABLE, FROM_HEAP, &width, STORE].concat();
    assert!(build(&words, (8, 0)).is_ok());
    let depth = [
        0x8805_0C05, // s_or_b32 s5, s5, s12
    ];
    let words = [TABLE, FROM_HEAP, SIZES, &depth, STORE].concat();
    assert!(build(&words, (8, 0)).is_err());
}

/// A water simulation step runs only while a structured buffer is bound:
/// it tests the record count of a view it never reads.
#[test]
fn the_record_count_of_a_structured_buffer_nothing_reads() {
    let words = [TABLE, COUNT, STORE].concat();
    let shader = build(&words, (4, 16)).expect("translates");
    let (data, texel) = ([0u32; 12], [[0.0; 4]; 1]);
    // The runtime makes structured views raw.
    let views = [
        View::Buffer {
            data: &data,
            stride: Stride::Raw,
        },
        View::Texture(1, 1, &texel),
        View::RawUav(2),
    ];
    for (label, got) in run(&shader, &views) {
        assert_eq!(got[..2], [3, 0], "{label}");
    }
    // A stride of 4 or less may be a typed view's component count.
    assert!(build(&words, (4, 4)).is_err());
    assert!(build(&words, (4, 0)).is_err());
}

/// As [`the_record_count_of_a_structured_buffer_nothing_reads`], of one the
/// program also reads by index.
#[test]
fn the_record_count_of_a_structured_buffer_read_by_index() {
    let load = [
        0x7E06_0280, // v_mov_b32 v3, 0
        0xE030_2000, // buffer_load_dword v5, v3, s[8:11], 0 idxen
        0x8002_0503,
        0x7E0A_0505, // v_readfirstlane_b32 s5, v5
    ];
    let words = [TABLE, COUNT, &load, STORE].concat();
    let shader = build(&words, (4, 16)).expect("translates");
    let (mut data, texel) = ([0u32; 12], [[0.0; 4]; 1]);
    data[0] = 77;
    let views = [
        View::Buffer {
            data: &data,
            stride: Stride::Raw,
        },
        View::Texture(1, 1, &texel),
        View::RawUav(2),
    ];
    for (label, got) in run(&shader, &views) {
        assert_eq!(got[..2], [3, 77], "{label}");
    }
}

/// An upscaler counts its groups in a texture with atomics and sets the
/// counter back with a store of one channel, 16 bits wide.
#[test]
fn a_counter_texture_is_set_by_a_store_of_one_channel() {
    let program = |store: [u32; 2], value: u32| {
        let words = [
            0xF40C_0201u32, // s_load_dwordx8 s[8:15], s[2:3], 0
            0xFA00_0000,
            0x7E00_0280, // v_mov_b32 v0, 0
            0x7E02_0280, // v_mov_b32 v1, 0
            0x7E04_0283, // v_mov_b32 v2, 3
            0xF044_3108, // image_atomic_add v2, v[0:1], s[8:15] dmask:0x1 2D glc
            0x0002_0200,
            value, // v_mov_b32 v3, ..
            store[0],
            store[1],
            0x7E08_0281, // v_mov_b32 v4, 1
            0xF044_3108, // image_atomic_add v4, v[0:1], s[8:15] dmask:0x1 2D glc
            0x0002_0400,
            0xBE84_0380, // s_mov_b32 s4, 0
            0xBE85_0380, // s_mov_b32 s5, 0
        ];
        build(&[TABLE, &words, STORE].concat(), (8, 0))
    };
    // image_store v3, v[0:1], s[8:15] dmask:0x1 2D, with and without d16
    for store in [[0xF020_1108, 0x0002_0300], [0xF020_1108, 0x8002_0300]] {
        let shader = program(store, 0x7E06_0289).expect("translates"); // v3 = 9
        let texel = [[0.0; 4]; 1];
        let views = [
            View::UintTextureUav(1, 1),
            View::Texture(1, 1, &texel),
            View::RawUav(2),
        ];
        for (label, got) in run(&shader, &views) {
            assert_eq!(got[0], 10, "{label}");
        }
    }
    // Sixteen bits of a number only the card knows may be signed.
    assert!(program([0xF020_1108, 0x8002_0300], 0x7E06_0302).is_err()); // v3 = v2
    // A store of two channels says nothing about the view.
    assert!(program([0xF020_1308, 0x0002_0300], 0x7E06_0289).is_err());
}

/// A load past the wave's cache (GLC) of a buffer other groups write: its
/// view is globally coherent on the host, as is every access to it.
#[test]
fn a_buffer_loaded_past_the_cache_is_coherent() {
    let program = |load: u32| {
        let words = [
            0x7E04_028Bu32, // v_mov_b32 v2, 11
            0xE070_0008,    // buffer_store_dword v2, off, s[20:23], 0 offset:8
            0x8005_0200,
            load, // buffer_load_dword v3, off, s[20:23], 0 offset:8
            0x8005_0300,
            0x7E08_0503, // v_readfirstlane_b32 s4, v3
            0xBE85_0380, // s_mov_b32 s5, 0
        ];
        build(&[TABLE, &words, STORE].concat(), (8, 0)).expect("translates")
    };
    let (plain, coherent) = (program(0xE030_0008), program(0xE030_C008));
    // the annotations of the store's and the load's handles
    assert_ne!(plain.dxil, coherent.dxil);
    let texel = [[0.0; 4]; 1];
    let views = [
        View::Texture(1, 1, &texel),
        View::Texture(1, 1, &texel),
        View::RawUav(3),
    ];
    for shader in [&plain, &coherent] {
        for (label, got) in run(shader, &views) {
            assert_eq!(got[..3], [11, 0, 11], "{label}");
        }
    }
}

/// A buffer picked from the view heap and read as raw bytes is read at the
/// host's raw twin of its slot, when the host keeps some; an index past the
/// title's slots reads the last twin, not a slot of something else.
#[test]
fn a_picked_buffer_is_read_at_its_raw_twin() {
    let program = |at: u32| {
        let words = [
            0xBE86_0301, // s_mov_b32 s6, s1
            0xBE87_0380, // s_mov_b32 s7, 0
            0xBE8C_03FF, // s_mov_b32 s12, at
            at,
            0xF408_0203, // s_load_dwordx4 s[8:11], s[6:7], s12
            0x1800_0000,
            0xE030_0004, // buffer_load_dword v5, off, s[8:11], 0 offset:4
            0x8002_0500,
            0x7E0A_0505, // v_readfirstlane_b32 s5, v5
            0xBE84_0380, // s_mov_b32 s4, 0
        ];
        [TABLE, &words, STORE].concat()
    };
    let (title, twin, last, texel) = ([1u32, 2, 3, 4], [5u32, 6, 7, 8], [9u32, 10, 11, 12], [[0.0; 4]; 1]);
    let raw = |data| View::Buffer { data, stride: Stride::Raw };
    // (The store goes through the table's third entry: its twin, too.)
    let views = |twins: bool| {
        let uav = |here: bool| if here { View::RawUav(2) } else { View::Texture(1, 1, &texel) };
        [
            View::Texture(1, 1, &texel),
            raw(&title),
            uav(!twins),
            View::Texture(1, 1, &texel),
            View::Texture(1, 1, &texel),
            raw(&twin),
            uav(twins),
            raw(&last),
        ]
    };
    for (first, at, expected) in [(0, 32, 2), (4, 32, 6), (4, 32 * 1000, 10)] {
        super::shader::RAW_VIEWS_HERE.set(Some(first));
        let shader = build(&program(at), (8, 0)).expect("translates");
        super::shader::RAW_VIEWS_HERE.set(None);
        for (label, got) in run(&shader, &views(first != 0)) {
            assert_eq!(got[..2], [0, expected], "{label}: twins from {first}, byte {at}");
        }
    }
}

/// A table's buffer read as raw bytes is read at its raw twin too.
#[test]
fn a_tables_raw_buffer_is_read_at_its_raw_twin() {
    let load = [
        0xF408_0201u32, // s_load_dwordx4 s[8:11], s[2:3], 0
        0xFA00_0000,
        0xE030_0004, // buffer_load_dword v5, off, s[8:11], 0 offset:4
        0x8002_0500,
        0x7E0A_0505, // v_readfirstlane_b32 s5, v5
        0xBE84_0380, // s_mov_b32 s4, 0
    ];
    let words = [TABLE, &load, STORE].concat();
    let (title, twin, texel) = ([1u32, 2, 3, 4], [5u32, 6, 7, 8], [[0.0; 4]; 1]);
    let raw = |data| View::Buffer { data, stride: Stride::Raw };
    super::shader::RAW_VIEWS_HERE.set(Some(4));
    let shader = build(&words, (4, 0)).expect("translates");
    super::shader::RAW_VIEWS_HERE.set(None);
    let other = || View::Texture(1, 1, &texel);
    let views = [raw(&title), other(), other(), other(), raw(&twin), other(), View::RawUav(2)];
    for (label, got) in run(&shader, &views) {
        assert_eq!(got[..2], [0, 6], "{label}");
    }
}

/// `VICTORY_INDEX_TABLES` (issue #148): a compute program translated with lists
/// asked for reads its table of views through the list words
/// ([`super::shader::SLOT_TABLES`], which the host then binds), and only then.
/// (Not run on a card: what the words name is the host's, `index_tables.rs`.)
#[test]
fn a_compute_programs_tables_are_read_as_lists_only_when_asked() {
    use super::shader::{SLOT_TABLES, with_index_lists};
    let load = [
        0xF408_0201u32, // s_load_dwordx4 s[8:11], s[2:3], 0
        0xFA00_0000,
        0xE030_0004, // buffer_load_dword v5, off, s[8:11], 0 offset:4
        0x8002_0500,
        0x7E0A_0505, // v_readfirstlane_b32 s5, v5
        0xBE84_0380, // s_mov_b32 s4, 0
    ];
    let words = [TABLE, &load, STORE].concat();
    for twins in [0, 4] {
        super::shader::RAW_VIEWS_HERE.set(Some(twins));
        let plain = build(&words, (4, 0)).expect("translates");
        let listed = with_index_lists(true, || build(&words, (4, 0))).expect("translates with lists");
        let after = build(&words, (4, 0)).expect("translates");
        super::shader::RAW_VIEWS_HERE.set(None);
        assert!(!plain.root_srvs.contains(&SLOT_TABLES), "twins {twins}: {:?}", plain.root_srvs);
        assert!(listed.root_srvs.contains(&SLOT_TABLES), "twins {twins}: {:?}", listed.root_srvs);
        assert_ne!(plain.dxil, listed.dxil, "twins {twins}");
        // The setting is the translation's alone: the next one is plain again.
        assert_eq!(plain, after, "twins {twins}");
        // The user data is the same dword: the host gives it another value.
        assert_eq!(plain.user_data, listed.user_data, "twins {twins}");
    }
}

/// List words (`VICTORY_LIST_WORDS=1`, form (b) of issue #148): a program whose table entries
/// are all fixed reads each one's slot from a root constant of its own, word i for the i-th
/// entry it reads, in the list words' constant buffer; without them, as before.
#[test]
fn a_programs_fixed_table_entries_are_read_through_list_words_only_when_asked() {
    use super::shader::with_list_words;
    let load = [
        0xF408_0201u32, // s_load_dwordx4 s[8:11], s[2:3], 0
        0xFA00_0000,
        0xE030_0004, // buffer_load_dword v5, off, s[8:11], 0 offset:4
        0x8002_0500,
        0x7E0A_0505, // v_readfirstlane_b32 s5, v5
        0xBE84_0380, // s_mov_b32 s4, 0
    ];
    let words = [TABLE, &load, STORE].concat();
    let plain = build(&words, (4, 0)).expect("translates");
    let worded = with_list_words(true, || build(&words, (4, 0))).expect("translates with list words");
    assert!(!super::shader::list_words_failed(), "every entry is fixed");
    let after = build(&words, (4, 0)).expect("translates");
    assert!(plain.list_words.is_empty());
    // The UAV at byte 64 (entry 2) and the view at byte 0 (entry 0) of the table in s0.
    let mut entries = worded.list_words.clone();
    entries.sort_unstable();
    assert_eq!(entries, vec![(0, 0), (0, 2)]);
    assert_ne!(plain.dxil, worded.dxil);
    // The words' constant buffer is bound at b1 of the user data's space (a `PSV0` record:
    // CBV, space, lower and upper register, DXIL kind 13, flags), where the host's root
    // parameter puts them (`pipeline::host`). (Its name is not in the bitcode as plain bytes.)
    let bound = |dxil: &[u8]| {
        use super::shader::{LIST_CONSTS_REGISTER, USER_DATA_SPACE};
        let c = crate::dxbc::Container::parse(dxil).expect("a container");
        let psv = c.part(crate::dxbc::FourCC::PSV0).expect("PSV0").data;
        let record: Vec<u8> = [2, USER_DATA_SPACE, LIST_CONSTS_REGISTER, LIST_CONSTS_REGISTER, 13, 0]
            .iter()
            .flat_map(|w: &u32| w.to_le_bytes())
            .collect();
        psv.windows(record.len()).any(|w| w == record)
    };
    assert!(bound(&worded.dxil), "the words' constant buffer is declared");
    assert!(!bound(&plain.dxil));
    // The setting is the translation's alone: the next one is plain again.
    assert_eq!(plain, after);
}

/// A list word's entry is the byte the load reads from the table's dword, counted once: a
/// pointer moved 32 bytes on and loaded at offset 32 reads entry 2 (the first form added the
/// load's offset twice and named entry 3, run pbe1-cnt hung the card on such words).
#[test]
fn a_list_words_entry_counts_the_loads_offset_once() {
    use super::shader::with_list_words;
    let words = [
        0x8002_FF00u32, // s_add_u32 s2, s0, 32
        32,
        0xBE83_0380, // s_mov_b32 s3, 0
        0xF408_0501, // s_load_dwordx4 s[20:23], s[2:3], 32: the UAV at byte 64
        0xFA00_0020,
        0xBE86_0300, // s_mov_b32 s6, s0
        0xBE87_0380, // s_mov_b32 s7, 0
        0xF408_0203, // s_load_dwordx4 s[8:11], s[6:7], 0: the view at byte 0
        0xFA00_0000,
        0xE030_0004, // buffer_load_dword v5, off, s[8:11], 0 offset:4
        0x8002_0500,
        0x7E0A_0505, // v_readfirstlane_b32 s5, v5
        0xBE84_0380, // s_mov_b32 s4, 0
        0x7E08_0204, // v_mov_b32 v4, s4
        0x7E0A_0205, // v_mov_b32 v5, s5
        0xE070_0000, // buffer_store_dword v4, off, s[20:23], 0
        0x8005_0400,
        0xBF81_0000, // s_endpgm
    ];
    super::shader::list_words_failed();
    let worded = with_list_words(true, || build(&words, (4, 0))).expect("translates with list words");
    assert!(!super::shader::list_words_failed(), "every entry is fixed");
    let mut entries = worded.list_words.clone();
    entries.sort_unstable();
    assert_eq!(entries, vec![(0, 0), (0, 2)]);
}

/// An entry the program picks at run time (an offset in a register) fails the words: the
/// program is translated again without them (`emit::translate`).
#[test]
fn an_entry_picked_at_run_time_fails_the_list_words() {
    use super::shader::with_list_words;
    let load = [
        0xBE8C_03FFu32, // s_mov_b32 s12, 32
        32,
        0xF408_0201, // s_load_dwordx4 s[8:11], s[2:3], s12
        0x1800_0000,
        0xE030_0004, // buffer_load_dword v5, off, s[8:11], 0 offset:4
        0x8002_0500,
        0x7E0A_0505, // v_readfirstlane_b32 s5, v5
        0xBE84_0380, // s_mov_b32 s4, 0
    ];
    let words = [TABLE, &load, STORE].concat();
    super::shader::list_words_failed();
    let _ = with_list_words(true, || build(&words, (8, 0)));
    assert!(super::shader::list_words_failed(), "a read at an offset in a register");
}

/// Every read of the lists is at a word place clamped to the chunk they lie in
/// (`LIST_WORDS`), whether the host binds them as a table of one view or as a
/// root view (`VICTORY_LISTS_ROOT`), which has no size of its own.
#[test]
fn a_read_of_the_lists_stays_in_their_chunk() {
    use super::shader::{LISTS_READS, with_index_lists};
    let load = [
        0xF408_0201u32, // s_load_dwordx4 s[8:11], s[2:3], 0
        0xFA00_0000,
        0xE030_0004, // buffer_load_dword v5, off, s[8:11], 0 offset:4
        0x8002_0500,
        0x7E0A_0505, // v_readfirstlane_b32 s5, v5
        0xBE84_0380, // s_mov_b32 s4, 0
    ];
    let words = [TABLE, &load, STORE].concat();
    build(&words, (4, 0)).expect("translates");
    assert_eq!(LISTS_READS.get(), (0, 0), "no lists, no reads of them");
    with_index_lists(true, || build(&words, (4, 0))).expect("translates with lists");
    let (reads, clamped) = LISTS_READS.get();
    assert!(reads > 0, "the lists are read");
    assert_eq!(clamped, reads, "each read clamped");
}

/// A buffer picked from the heap by the program is no table's entry: only the
/// table it stores through is read as a list, and the heap's slot is as before.
#[test]
fn a_buffer_picked_from_the_heap_is_not_read_through_a_list() {
    use super::shader::{SLOT_TABLES, with_index_lists};
    let words = [
        0xBE86_0301u32, // s_mov_b32 s6, s1
        0xBE87_0380, // s_mov_b32 s7, 0
        0xBE8C_03FF, // s_mov_b32 s12, 32
        32,
        0xF408_0203, // s_load_dwordx4 s[8:11], s[6:7], s12
        0x1800_0000,
        0xE030_0004, // buffer_load_dword v5, off, s[8:11], 0 offset:4
        0x8002_0500,
        0x7E0A_0505, // v_readfirstlane_b32 s5, v5
        0xBE84_0380, // s_mov_b32 s4, 0
    ];
    let words = [TABLE, &words, STORE].concat();
    let plain = build(&words, (8, 0)).expect("translates");
    let listed = with_index_lists(true, || build(&words, (8, 0))).expect("translates with lists");
    // The store's UAV is the table's: read as a list.
    assert!(listed.root_srvs.contains(&SLOT_TABLES), "{:?}", listed.root_srvs);
    assert!(!plain.root_srvs.contains(&SLOT_TABLES), "{:?}", plain.root_srvs);
}

/// List words on the card (`VICTORY_LIST_WORDS=1`, issue #148, before the form's first run
/// since `pbe1-cnt`): a program reads six raw buffers and writes a raw UAV, each through an
/// entry of the table at s0. The table names decoy views; the words name others. Without
/// words the program reads and writes the decoys; with them, the views its words name, value
/// by value (each word in its row and component of the words' constant buffer), in a root
/// signature of a few dwords and in ones of 63 and 64, all a root signature may hold (what
/// vkd3d-proton makes of root constants near its push constants' limit).
#[test]
fn list_words_name_the_views_a_program_reads_and_writes_on_the_card() {
    use super::host::{Dispatch, Host, Root};
    use super::shader::{LIST_CONSTS_REGISTER, USER_DATA_SPACE, list_words_dwords, with_list_words};
    use windows::Win32::Graphics::Direct3D12::*;
    // Entries read (raw buffers) and the SGPRs their descriptors are loaded in; the UAV is
    // entry 2 (`TABLE`, s[20:23]).
    const READ: [(u32, u32); 6] = [(0, 8), (1, 12), (3, 24), (4, 28), (5, 32), (6, 36)];
    let mut words = TABLE.to_vec();
    for &(entry, s) in &READ {
        // s_load_dwordx4 s[s:s+3], s[2:3], 32 * entry
        words.extend([0xF408_0001 | (s << 6), 0xFA00_0000 | (32 * entry)]);
    }
    for (j, &(_, s)) in READ.iter().enumerate() {
        // buffer_load_dword v(5 + j), off, s[s:s+3], 0
        words.extend([0xE030_0000, 0x8000_0000 | ((s / 4) << 16) | ((5 + j as u32) << 8)]);
    }
    for j in 0..READ.len() as u32 {
        // buffer_store_dword v(5 + j), off, s[20:23], 0 offset:4j
        words.extend([0xE070_0000 | (4 * j), 0x8005_0000 | ((5 + j) << 8)]);
    }
    words.push(0xBF81_0000); // s_endpgm
    let mut used: Vec<(ResourceType, u32, u8, u32)> = READ.iter().map(|&(e, _)| (ResourceType::Srv, 8 * e, 4, 0)).collect();
    used.push((ResourceType::Uav, 16, 4, 0));
    let plain = build_used(&words, &used).expect("translates");
    super::shader::list_words_failed();
    let worded = with_list_words(true, || build_used(&words, &used)).expect("translates with list words");
    assert!(!super::shader::list_words_failed(), "every entry is fixed");
    assert!(plain.list_words.is_empty());
    let mut entries = worded.list_words.clone();
    entries.sort_unstable();
    assert_eq!(entries, vec![(0, 0), (0, 1), (0, 2), (0, 3), (0, 4), (0, 5), (0, 6)]);
    for s in [&plain, &worded] {
        assert!(s.root_cbvs.is_empty() && s.root_srvs.is_empty() && s.root_uavs.is_empty());
    }
    // The view heap: the table's decoys at 0..=6 (its UAV at 2), the views the words name at
    // 7..=13 (the UAV last), then plain buffers, so that a wrong small index still reads a view.
    let decoy: Vec<[u32; 4]> = (0..7).map(|e| [0xD0 + e; 4]).collect();
    let named: Vec<[u32; 4]> = (0..7).map(|e| [0x70 + e; 4]).collect();
    let spare = [0xEEu32; 4];
    let mut views = Vec::new();
    for e in 0..7usize {
        views.push(if e == 2 { View::RawUav(8) } else { View::Buffer { data: &decoy[e], stride: Stride::Raw } });
    }
    for &(e, _) in &READ {
        views.push(View::Buffer { data: &named[e as usize], stride: Stride::Raw });
    }
    views.push(View::RawUav(8));
    views.extend(std::iter::repeat_n(View::Buffer { data: &spare, stride: Stride::Raw }, 50));
    // The heap slot each entry's word names.
    let slot = |entry: u32| match entry {
        2 => 13,
        e => 7 + READ.iter().position(|r| r.0 == e).expect("an entry read") as u32,
    };
    let constants = |register, space, n| D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: register, RegisterSpace: space, Num32BitValues: n },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let none = vec![0u32; 8];
    let read_decoys: Vec<u32> = READ.iter().map(|&(e, _)| 0xD0 + e).chain([0, 0]).collect();
    let read_named: Vec<u32> = READ.iter().map(|&(e, _)| 0x70 + e).chain([0, 0]).collect();
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let host = match Host::new(warp) {
            Ok(host) => host,
            Err(e) => {
                eprintln!("no SM 6.6 {label} device ({e}); skipped");
                continue;
            }
        };
        let samplers: [D3D12_SAMPLER_DESC; 0] = [];
        // The table at heap index 0: dword 0.
        let user = |s: &HostShader| Root::Constants(vec![0; s.user_data_dwords().max(1) as usize]);
        // Without words: the table's views.
        let root = host
            .root_signature_for(&[(&plain, D3D12_SHADER_VISIBILITY_ALL)])
            .unwrap_or_else(|e| panic!("{label}: {e}"));
        let pso = host.compute_pipeline_with(&root, &plain.dxil).unwrap_or_else(|e| panic!("{label}: {e}"));
        let d = Dispatch { roots: vec![(0, user(&plain))], views: &views, samplers: &samplers, groups: [1, 1, 1] };
        let uavs = host.dispatch(&root, &pso, &d).unwrap_or_else(|e| panic!("{label}: dispatch: {e}"));
        assert_eq!(uavs, vec![read_decoys.clone(), none.clone()], "{label}: without words");
        // With words, the user data's dwords, then (to fill the signature) zeros at a register
        // nothing reads, then the words.
        let n = list_words_dwords(worded.list_words.len());
        let mut list: Vec<u32> = worded.list_words.iter().map(|&(_, e)| slot(e)).collect();
        list.resize(n as usize, 0);
        let user_dwords = worded.user_data_dwords().max(1);
        for total in [None, Some(63u32), Some(64)] {
            let fill = total.map_or(0, |t| t - user_dwords - n);
            let mut extra = Vec::new();
            if fill > 0 {
                extra.push(constants(0, 999, fill));
            }
            extra.push(constants(LIST_CONSTS_REGISTER, USER_DATA_SPACE, n));
            let cost = user_dwords + fill + n;
            assert_eq!(total.unwrap_or(cost), cost);
            let root = host
                .root_signature_with(&[(&worded, D3D12_SHADER_VISIBILITY_ALL)], &extra)
                .unwrap_or_else(|e| panic!("{label}, {cost} dwords: {e}"));
            let pso = host.compute_pipeline_with(&root, &worded.dxil).unwrap_or_else(|e| panic!("{label}, {cost} dwords: {e}"));
            let mut roots = vec![(0, user(&worded))];
            if fill > 0 {
                roots.push((1, Root::Constants(vec![0; fill as usize])));
            }
            roots.push((extra.len() as u32, Root::Constants(list.clone())));
            let d = Dispatch { roots, views: &views, samplers: &samplers, groups: [1, 1, 1] };
            let uavs = host.dispatch(&root, &pso, &d).unwrap_or_else(|e| panic!("{label}, {cost} dwords: dispatch: {e}"));
            eprintln!("{label}: words {list:?}, {cost} dwords: {uavs:x?}");
            assert_eq!(uavs, vec![none.clone(), read_named.clone()], "{label}, {cost} dwords: with words {list:?}");
        }
    }
}
