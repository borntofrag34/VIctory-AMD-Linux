//! `VICTORY_MESH_EXACT`: mesh programs give the host their own vertex and
//! primitive counts instead of the declared maxima (issue #151).
//!
//! Ported by hand from VictoryX-dev/Revive PR #138 (`vx-shader/src/emit/meshexact.rs`),
//! itself from iceboerg00/larp-amd 4.7 `5414ec2a` (`crates/larp-shader/src/emit/meshexact.rs`,
//! `LARP_MESH_EXACT`; GPL-3.0-or-later), without larp-amd's report buffer.
//!
//! The console program sends its counts from one lane in one allocation
//! request (`s_sendmsg` 9, `m0 = vertices | primitives << 12`), inside a
//! branch only that lane takes; DXIL wants one `setMeshOutputCounts` that
//! dominates every output write, with the same values in every thread. The
//! two count values are made in the block before that branch, which every
//! lane runs ([`plan`]): the call goes at that block's exit
//! (`lower/meshcounts.rs`).
//!
//! Modes:
//! - unset, `1`, `on` (the default): the program's own counts, clamped to the
//!   declared maxima. A program without a plan keeps the maxima, counted by
//!   reason.
//! - `0`, `off`: the declared maxima, as before.
//! - `verify`: the maxima stay (the translation is that of `0`, the dead count
//!   values aside), each mesh program is lowered a second time with its own
//!   counts and the two forms compared: the same outputs, maxima, wave size and
//!   writes, one count call, and the exact form's call dominating every output
//!   write in the host's blocks. One line per mesh program on stderr
//!   (`MESH-EXACT-OK`, `MESH-EXACT-MISMATCH`, `MESH-EXACT-NOPLAN`).
//!
//! In the shader cache's key when not at its default (`victory-gpu`'s
//! `shader_cache`).

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::container::SigElement;
use crate::gfx10::{Fields, Operand};
use crate::ir::{Exit, M0, Program, Reg, Value};

/// The mode of [`mesh_exact`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshExact {
    Off,
    Verify,
    Live,
}

impl MeshExact {
    /// The switch's value for this mode.
    pub fn name(self) -> &'static str {
        match self {
            MeshExact::Off => "0",
            MeshExact::Verify => "verify",
            MeshExact::Live => "1",
        }
    }
}

/// The mode of a switch value (`None`: unset, on); the second is the value
/// when it is none of the known ones (then off).
fn parse(v: Option<&str>) -> (MeshExact, Option<String>) {
    let Some(v) = v else {
        return (MeshExact::Live, None);
    };
    let v = v.trim().to_ascii_lowercase();
    match v.as_str() {
        "0" | "off" => (MeshExact::Off, None),
        "verify" => (MeshExact::Verify, None),
        "" | "1" | "on" => (MeshExact::Live, None),
        _ => (MeshExact::Off, Some(v)),
    }
}

/// The switch as set (on unless `=0`/`=off`), and the value it was set to
/// when that is none of the known ones (then off).
pub fn mesh_exact_setting() -> (MeshExact, Option<&'static str>) {
    static SET: std::sync::OnceLock<(MeshExact, Option<&'static str>)> = std::sync::OnceLock::new();
    *SET.get_or_init(|| {
        let v = std::env::var_os("VICTORY_MESH_EXACT");
        let (mode, unknown) = parse(v.as_ref().map(|v| v.to_string_lossy()).as_deref());
        (mode, unknown.map(|u| &*Box::leak(u.into_boxed_str())))
    })
}

thread_local! {
    /// The mode a lowering on this thread runs in, over the switch ([`with_mode`]).
    static FORCE: Cell<Option<MeshExact>> = const { Cell::new(None) };
}

/// The mode translations run in: `VICTORY_MESH_EXACT`, or the one
/// [`with_mode`] sets.
pub fn mesh_exact() -> MeshExact {
    FORCE.get().unwrap_or_else(|| mesh_exact_setting().0)
}

/// Runs `f` with lowerings on this thread in mode `m` (verify's second,
/// exact lowering).
pub(super) fn with_mode<R>(m: MeshExact, f: impl FnOnce() -> R) -> R {
    let was = FORCE.replace(Some(m));
    let r = f();
    FORCE.set(was);
    r
}

/// Where the counts are and where the call goes.
#[derive(Debug, Clone, Copy)]
pub(super) struct Plan {
    /// IR block D: the request block's immediate dominator; the call goes at its exit.
    pub block: usize,
    pub vertices: Value,
    pub primitives: Value,
}

const SHAPE: &str = "m0 shape";

/// The count plan of mesh program `p` whose exports lie in `export_blocks`,
/// or why there is none.
pub(super) fn plan(
    p: &Program,
    export_blocks: &HashSet<usize>,
    alloc_req: u16,
) -> Result<Plan, &'static str> {
    let requests: Vec<(usize, usize)> = p
        .blocks
        .iter()
        .enumerate()
        .flat_map(|(b, blk)| {
            blk.insts
                .iter()
                .enumerate()
                .map(move |(i, inst)| (b, i, inst))
        })
        .filter(|(_, _, inst)| {
            inst.name() == "s_sendmsg"
                && matches!(inst.fields, Fields::Sopp { imm } if imm & 0xF == alloc_req)
        })
        .map(|(b, i, _)| (b, i))
        .collect();
    let &[(a, ri)] = &requests[..] else {
        return Err("requests");
    };
    let mut def: HashMap<Value, (usize, usize)> = HashMap::new();
    for (b, blk) in p.blocks.iter().enumerate() {
        for (i, inst) in blk.insts.iter().enumerate() {
            for &(_, w) in &inst.writes {
                def.insert(w, (b, i));
            }
        }
    }
    let inst_at = |(b, i): (usize, usize)| &p.blocks[b].insts[i];
    let scalar_src = |inst: &crate::ir::Inst, k: usize| -> Option<Value> {
        let Fields::Sop { src, .. } = &inst.fields else {
            return None;
        };
        match src.get(k)? {
            &Operand::Scalar { code, dwords: 1 } => inst.read(Reg::S(code)),
            _ => None,
        }
    };
    // a value through its plain copies
    let moves = |mut v: Value| -> Value {
        for _ in 0..64 {
            match def.get(&v).map(|&s| inst_at(s)) {
                Some(inst) if inst.name() == "s_mov_b32" => match scalar_src(inst, 0) {
                    Some(w) => v = w,
                    None => break,
                },
                _ => break,
            }
        }
        v
    };
    let m0 = inst_at((a, ri)).read(Reg::S(M0)).ok_or(SHAPE)?;
    let or = def.get(&moves(m0)).map(|&s| inst_at(s)).ok_or(SHAPE)?;
    if or.name() != "s_or_b32" {
        return Err(SHAPE);
    }
    let sides = [
        scalar_src(or, 0).ok_or(SHAPE)?,
        scalar_src(or, 1).ok_or(SHAPE)?,
    ]
    .map(moves);
    let shifted = |v: Value| -> Option<Value> {
        let inst = def.get(&v).map(|&s| inst_at(s))?;
        let Fields::Sop { src, .. } = &inst.fields else {
            return None;
        };
        let by_12 = matches!(
            src.get(1),
            Some(Operand::Const(140)) | Some(Operand::Literal(12))
        );
        (inst.name() == "s_lshl_b32" && by_12)
            .then(|| scalar_src(inst, 0))
            .flatten()
            .map(moves)
    };
    let (vertices, primitives) = match (shifted(sides[0]), shifted(sides[1])) {
        (None, Some(pr)) => (sides[0], pr),
        (Some(pr), None) => (sides[1], pr),
        _ => return Err(SHAPE),
    };
    // V and P: made outside the request block (not by its instructions, not by its joins)
    let phis_a: HashSet<Value> = p.blocks[a].phis.iter().map(|phi| phi.value).collect();
    for v in [vertices, primitives] {
        if def.get(&v).is_some_and(|d| d.0 == a) || phis_a.contains(&v) {
            return Err(SHAPE);
        }
    }
    let order = crate::ir::reverse_postorder(&p.blocks);
    let mut index = vec![usize::MAX; p.blocks.len()];
    for (n, &b) in order.iter().enumerate() {
        index[b] = n;
    }
    let idom = crate::ir::idoms(&p.blocks, &order, &index);
    let d = idom[a];
    if d == usize::MAX || d == a {
        return Err("request in the entry");
    }
    // every block reached from the entry without passing D
    let without_d = reached(p, 0, d);
    if export_blocks.contains(&d) || export_blocks.iter().any(|&e| without_d[e]) {
        return Err("export not behind");
    }
    let ends = |b: usize| matches!(p.blocks[b].exit, Exit::End | Exit::Indirect);
    if d != 0 && (0..p.blocks.len()).any(|b| without_d[b] && ends(b)) {
        return Err("not every lane");
    }
    // D again from its own successors: a loop
    let mut again = vec![false; p.blocks.len()];
    let mut stack: Vec<usize> = p.blocks[d].exit.successors().to_vec();
    while let Some(b) = stack.pop() {
        if b == d {
            return Err("in a loop");
        }
        if !std::mem::replace(&mut again[b], true) {
            stack.extend(p.blocks[b].exit.successors());
        }
    }
    Ok(Plan {
        block: d,
        vertices,
        primitives,
    })
}

/// The blocks reached from `from` without entering `avoid` (`from` itself
/// counts unless it is `avoid`).
fn reached(p: &Program, from: usize, avoid: usize) -> Vec<bool> {
    let mut seen = vec![false; p.blocks.len()];
    if from == avoid {
        return seen;
    }
    let mut stack = vec![from];
    seen[from] = true;
    while let Some(b) = stack.pop() {
        for s in p.blocks[b].exit.successors() {
            if s != avoid && !seen[s] {
                seen[s] = true;
                stack.push(s);
            }
        }
    }
    seen
}

/// Whether host block `dom` dominates every block of `blocks` in the graph
/// `succ` from `entry`.
pub(super) fn dominates_all(
    succ: &[Vec<usize>],
    entry: usize,
    dom: usize,
    blocks: &[usize],
) -> bool {
    if dom == entry {
        return true;
    }
    let mut seen = vec![false; succ.len()];
    let mut stack = vec![entry];
    seen[entry] = true;
    while let Some(b) = stack.pop() {
        for &s in &succ[b] {
            if s != dom && !seen[s] {
                seen[s] = true;
                stack.push(s);
            }
        }
    }
    blocks
        .iter()
        .all(|&b| b == dom || !seen.get(b).copied().unwrap_or(false))
}

/// What verify compares between the maxima lowering and the exact one of a
/// program: the outputs' signatures and declared maxima, the count calls and
/// output writes, the wave size; and, of the exact one, whether its count call
/// dominates every output write in the host's own block graph.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Shape {
    pub count_calls: u32,
    pub vertex_stores: u32,
    pub primitive_stores: u32,
    pub index_writes: u32,
    pub outputs: Vec<SigElement>,
    pub prims: Vec<SigElement>,
    pub max: (u32, u32),
    pub wave: Option<u32>,
    /// The count call dominates every write (always so for the maxima form,
    /// whose call is in the entry block).
    pub dominated: bool,
}

impl Shape {
    /// How the exact form `exact` differs from this maxima form, if it does.
    pub(super) fn unlike(&self, exact: &Shape) -> Option<&'static str> {
        if self.count_calls != 1 || exact.count_calls != 1 {
            Some("count calls")
        } else if (self.vertex_stores, self.primitive_stores, self.index_writes)
            != (
                exact.vertex_stores,
                exact.primitive_stores,
                exact.index_writes,
            )
        {
            Some("output writes")
        } else if self.outputs != exact.outputs || self.prims != exact.prims {
            Some("signatures")
        } else if self.max != exact.max {
            Some("maxima")
        } else if self.wave != exact.wave {
            Some("wave size")
        } else if !exact.dominated {
            Some("a write the count call does not dominate")
        } else {
            None
        }
    }
}

/// Mesh programs lowered, by class: `exact` or the reason the plan failed.
static CLASSES: Mutex<BTreeMap<&'static str, u64>> = Mutex::new(BTreeMap::new());
/// Verify: programs whose two forms were compared, and those that differed.
static SHAPES: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// Counts one lowered mesh program in `class`.
pub(super) fn tally(class: &'static str) {
    *CLASSES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(class)
        .or_insert(0) += 1;
}

/// Counts one comparison of verify's two forms.
pub(super) fn tally_shape(same: bool) {
    SHAPES[0].fetch_add(1, Relaxed);
    if !same {
        SHAPES[1].fetch_add(1, Relaxed);
    }
}

/// The translation-time tally as one line (`None` with the switch off):
/// mesh programs lowered this run (a translation served from the shader
/// cache is not lowered and not counted) by class, and in verify the
/// comparisons of the two forms.
pub fn summary() -> Option<String> {
    let (mode, unknown) = mesh_exact_setting();
    if let Some(value) = unknown {
        return Some(format!(
            "mesh exact: VICTORY_MESH_EXACT={value} is none of 1, 0, verify: off"
        ));
    }
    if mode == MeshExact::Off {
        return None;
    }
    let classes = CLASSES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let total: u64 = classes.values().sum();
    let exact = classes.get("exact").copied().unwrap_or(0);
    let pct = if total == 0 {
        0.0
    } else {
        100.0 * exact as f64 / total as f64
    };
    let kept: Vec<String> = classes
        .iter()
        .filter(|(k, _)| **k != "exact")
        .map(|(k, n)| format!("{k}={n}"))
        .collect();
    let mut line = format!(
        "mesh exact (VICTORY_MESH_EXACT={}): mesh programs lowered this run {total}: own counts {exact} \
         ({pct:.1} %), maxima kept {} [{}]",
        mode.name(),
        total - exact,
        kept.join(", ")
    );
    if mode == MeshExact::Verify {
        line.push_str(&format!(
            "; forms compared {}, shape mismatches {} (must be 0)",
            SHAPES[0].load(Relaxed),
            SHAPES[1].load(Relaxed),
        ));
    }
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::{MeshExact, Shape, dominates_all, parse, plan};
    use std::collections::HashSet;

    const S_ENDPGM: u32 = 0xBF81_0000;
    const ALLOC: u32 = 0xBF90_0009; // s_sendmsg sendmsg(GS_ALLOC_REQ)

    /// The request's shape: s0 vertices, s1 primitives, m0 = s0 | s1 << 12, then
    /// the request in a branch of its own (taken unless s0 == s1), then `tail`.
    fn program(m0: &[u32], tail: &[u32]) -> crate::ir::Program {
        let mut words = vec![
            0xBE80_0383, // s_mov_b32 s0, 3
            0xBE81_0381, // s_mov_b32 s1, 1
        ];
        words.extend_from_slice(m0);
        words.extend_from_slice(&[
            0xBF06_0100, // s_cmp_eq_u32 s0, s1
            0xBF85_0001, // s_cbranch_scc1 +1 (over the request)
            ALLOC,
        ]);
        words.extend_from_slice(tail);
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        crate::ir::build(&code, false, 256).unwrap()
    }

    const M0: [u32; 2] = [
        0x8F02_8C01, // s_lshl_b32 s2, s1, 12
        0x887C_0200, // s_or_b32 m0, s0, s2
    ];

    /// The blocks holding the request and the last block.
    fn blocks(p: &crate::ir::Program) -> (usize, usize) {
        let a = p
            .blocks
            .iter()
            .position(|b| b.insts.iter().any(|i| i.name() == "s_sendmsg"))
            .unwrap();
        (a, p.blocks.len() - 1)
    }

    /// The values the entry's `s_mov_b32`s write, in order.
    fn movs(p: &crate::ir::Program) -> Vec<crate::ir::Value> {
        let movs = p.blocks[0].insts.iter().filter(|i| i.name() == "s_mov_b32");
        movs.map(|i| i.writes[0].1).collect()
    }

    #[test]
    fn the_counts_come_from_the_request_and_go_before_it() {
        let p = program(&M0, &[S_ENDPGM]);
        let (a, last) = blocks(&p);
        let plan = plan(&p, &HashSet::from([last]), 9).unwrap();
        assert_ne!(plan.block, a);
        assert_eq!(plan.block, 0);
        // the values s_mov wrote to s0 and s1
        let writes = movs(&p);
        assert_eq!((plan.vertices, plan.primitives), (writes[0], writes[1]));
        // the operands of the or the other way round
        let swapped = program(&[M0[0], 0x887C_0002], &[S_ENDPGM]); // s_or_b32 m0, s2, s0
        let (_, last) = blocks(&swapped);
        let plan = super::plan(&swapped, &HashSet::from([last]), 9).unwrap();
        let writes = movs(&swapped);
        assert_eq!((plan.vertices, plan.primitives), (writes[0], writes[1]));
    }

    #[test]
    fn a_plan_needs_its_shape_and_every_export_behind() {
        // an export in the counts' own block
        let p = program(&M0, &[S_ENDPGM]);
        assert_eq!(
            plan(&p, &HashSet::from([0]), 9).unwrap_err(),
            "export not behind"
        );
        // m0 without the shift
        let p = program(&[0x887C_0100], &[S_ENDPGM]); // s_or_b32 m0, s0, s1
        let (_, last) = blocks(&p);
        assert_eq!(plan(&p, &HashSet::from([last]), 9).unwrap_err(), "m0 shape");
        // two requests
        let p = program(&M0, &[ALLOC, S_ENDPGM]);
        let (_, last) = blocks(&p);
        assert_eq!(plan(&p, &HashSet::from([last]), 9).unwrap_err(), "requests");
        // none
        let p = program(&M0, &[S_ENDPGM]);
        assert_eq!(plan(&p, &HashSet::new(), 7).unwrap_err(), "requests");
    }

    #[test]
    fn the_switch_is_on_unless_off() {
        assert_eq!(parse(None).0, MeshExact::Live);
        assert_eq!(parse(Some("0")).0, MeshExact::Off);
        assert_eq!(parse(Some("off")).0, MeshExact::Off);
        assert_eq!(parse(Some(" Verify ")).0, MeshExact::Verify);
        assert_eq!(parse(Some("1")).0, MeshExact::Live);
        assert_eq!(parse(Some("on")).0, MeshExact::Live);
        let (mode, unknown) = parse(Some("yes"));
        assert_eq!(mode, MeshExact::Off);
        assert_eq!(unknown.as_deref(), Some("yes"));
    }

    #[test]
    fn dominates_all_sees_the_paths_around() {
        // 0 -> 1 -> 2 -> 3 (1 dominates 2 and 3)
        let linear = vec![vec![1], vec![2], vec![3], vec![]];
        assert!(dominates_all(&linear, 0, 1, &[2, 3]));
        assert!(!dominates_all(&linear, 0, 2, &[1, 3]));
        // 0 -> {1, 2} -> 3 (neither 1 nor 2 dominates 3)
        let diamond = vec![vec![1, 2], vec![3], vec![3], vec![]];
        assert!(dominates_all(&diamond, 0, 0, &[1, 2, 3]));
        assert!(!dominates_all(&diamond, 0, 1, &[3]));
    }

    #[test]
    fn shapes_differ_by_what_verify_compares() {
        let maxima = Shape {
            count_calls: 1,
            vertex_stores: 4,
            primitive_stores: 1,
            index_writes: 3,
            max: (64, 126),
            wave: None,
            dominated: true,
            ..Shape::default()
        };
        assert_eq!(maxima.unlike(&maxima), None);
        let not_dominated = Shape {
            dominated: false,
            ..maxima.clone()
        };
        assert!(maxima.unlike(&not_dominated).is_some());
        let two_calls = Shape {
            count_calls: 2,
            ..maxima.clone()
        };
        assert!(maxima.unlike(&two_calls).is_some());
        let fewer_writes = Shape {
            index_writes: 2,
            ..maxima.clone()
        };
        assert!(maxima.unlike(&fewer_writes).is_some());
    }
}
