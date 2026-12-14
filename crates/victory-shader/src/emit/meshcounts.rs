//! A mesh program's own counts in place of the declared maxima
//! (`VICTORY_MESH_EXACT`, [`super::super::meshexact`]): the lowering's side.
//! Ported by hand from VictoryX-dev/Revive PR #138 (`meshcounts.rs`), itself
//! from iceboerg00/larp-amd `5414ec2a` (GPL-3.0-or-later).
//!
//! - [`Lower::mesh_counts_at`] runs at the exit of the plan's block D, which
//!   every lane runs once before any export: on, it makes the count call and
//!   the culls there.
//! - The exports read the counts there ([`Lower::mesh_check_primitive`] and
//!   the guards in `export` / `emit_indices`).
//! - [`settled`] tallies each program by class and, in verify, lowers the
//!   exact form as well and compares the two.

use super::super::bitcode::{Attr, Bin, V, pred};
use super::super::meshexact::{self, MeshExact, Shape};
use super::{Lower, Lowered, Parts, Why};

impl Lower<'_> {
    /// Whether the count call and the culls wait for the plan's block
    /// (`VICTORY_MESH_EXACT` on and a plan that holds). First drops a plan
    /// whose block not every lane runs, or that a lifted ray query leaves out.
    pub(super) fn mesh_exact_live(&mut self) -> bool {
        if let Some(plan) = self.mesh_plan {
            let why = if self.rq.by_header.contains_key(&plan.block)
                || self.rq.skipped_blocks.contains(&plan.block)
            {
                Some("ray query")
            } else if !self.all_lanes(plan.block) {
                Some("not every lane")
            } else {
                None
            };
            if let Some(why) = why {
                self.mesh_plan = None;
                self.mesh_class = Some(why);
            }
        }
        self.mesh_mode == MeshExact::Live && self.mesh_plan.is_some()
    }

    /// The count call was made in DXIL block `block`.
    pub(super) fn mesh_counted(&mut self, block: usize) {
        self.mesh_call = Some(block);
        self.mesh_shape.count_calls += 1;
    }

    /// An output write was made in the current block: 0 a vertex output, 1 a
    /// primitive output, 2 indices.
    pub(super) fn mesh_wrote(&mut self, kind: u8) {
        self.mesh_writes.push(self.cur);
        match kind {
            0 => self.mesh_shape.vertex_stores += 1,
            1 => self.mesh_shape.primitive_stores += 1,
            _ => self.mesh_shape.index_writes += 1,
        }
    }

    /// At the exit of the plan's block (the current block): the program's
    /// own counts, clamped to the declared maxima, and with the switch on the
    /// count call and the culls.
    pub(super) fn mesh_counts_at(&mut self) -> Result<(), Why> {
        let Some(plan) = self.mesh_plan else {
            return Ok(());
        };
        let mesh = self.s.mesh.ok_or("mesh counts outside a mesh program")?;
        let counts = match (self.i32_of(plan.vertices), self.i32_of(plan.primitives)) {
            (Ok(v), Ok(p)) => Some((v, p)),
            _ => None,
        };
        let Some((vr, pr)) = counts else {
            // No value to take: the maxima, as without the switch (the call here
            // when on: the entry block has none).
            self.mesh_plan = None;
            self.mesh_class = Some("count value missing");
            if self.mesh_mode == MeshExact::Live {
                let void = self.s.t.void;
                let (v, p) = (
                    self.s.m.i32(mesh.max_vertices),
                    self.s.m.i32(mesh.max_primitives),
                );
                let c = self.cur;
                self.s
                    .op(c, "setMeshOutputCounts", Attr::NoUnwind, void, 168, &[v, p]);
                self.mesh_counted(c);
                self.mesh_pre_cull(mesh, p, false);
            }
            return Ok(());
        };
        if self.mesh_mode != MeshExact::Live {
            return Ok(());
        }
        let c = self.cur;
        let (mv, mp) = (
            self.s.m.i32(mesh.max_vertices),
            self.s.m.i32(mesh.max_primitives),
        );
        let v_in = self.s.m.cmp(c, pred::IULT, vr, mv);
        let v = self.s.m.select(c, v_in, vr, mv);
        let p_in = self.s.m.cmp(c, pred::IULT, pr, mp);
        let p = self.s.m.select(c, p_in, pr, mp);
        // No vertex or no primitive draws nothing: both 0, so that no primitive names a vertex
        // the host was not given (as larp's `MeshAllocPlan`, eba0bf25, does).
        let z = self.s.m.i32(0);
        let (v0, p0) = (
            self.s.m.cmp(c, pred::EQ, v, z),
            self.s.m.cmp(c, pred::EQ, p, z),
        );
        let empty = self.s.m.bin(c, Bin::Or, v0, p0);
        let (v, p) = (
            self.s.m.select(c, empty, z, v),
            self.s.m.select(c, empty, z, p),
        );
        self.mesh_counts_set = Some((v, p));
        let void = self.s.t.void;
        self.s
            .op(c, "setMeshOutputCounts", Attr::NoUnwind, void, 168, &[v, p]);
        self.mesh_counted(c);
        // the culls of the primitives below the count, before any lane exports its own
        self.mesh_pre_cull(mesh, p, true);
        Ok(())
    }

    /// The program's own count `n` (`primitive`: of primitives, else of
    /// vertices) when on: a lane at or past it writes nothing (a write past
    /// the count is undefined on the host). `guard` and that, in the current
    /// block.
    pub(super) fn mesh_within_count(
        &mut self,
        guard: Option<V>,
        flat: V,
        primitive: bool,
    ) -> Option<V> {
        let Some((v, p)) = self.mesh_counts_set else {
            return guard;
        };
        let n = if primitive { p } else { v };
        let inside = self.s.m.cmp(self.cur, pred::IULT, flat, n);
        Some(match guard {
            Some(g) => self.s.m.bin(self.cur, Bin::And, g, inside),
            None => inside,
        })
    }

    /// At a lane's primitive export (inside its guard), `culled` today's cull
    /// and `indices` the corners: when on, also culls a primitive naming a
    /// vertex at or past the program's own vertex count.
    pub(super) fn mesh_check_primitive(&mut self, culled: V, indices: [V; 3]) -> V {
        let Some((v, _)) = self.mesh_counts_set else {
            return culled;
        };
        let c = self.cur;
        let mut past = self.s.m.cmp(c, pred::IUGE, indices[0], v);
        for &i in &indices[1..] {
            let k = self.s.m.cmp(c, pred::IUGE, i, v);
            past = self.s.m.bin(c, Bin::Or, past, k);
        }
        self.s.m.bin(c, Bin::Or, culled, past)
    }

    /// Verify (the switch, whatever mode this lowering runs in): what
    /// [`settled`] compares. `None` for every other program or mode.
    pub(super) fn mesh_shape_now(&self) -> Option<Shape> {
        let mesh = self.s.mesh?;
        if self.mesh_class.is_none() || meshexact::mesh_exact_setting().0 != MeshExact::Verify {
            return None;
        }
        let mut shape = self.mesh_shape.clone();
        shape.outputs = self.s.outputs.clone();
        shape.prims = self.s.prims.clone();
        shape.max = (mesh.max_vertices, mesh.max_primitives);
        shape.wave = self.s.wave_size;
        shape.dominated = self.mesh_call.is_some_and(|call| {
            let succ = self.s.m.block_successors();
            meshexact::dominates_all(&succ, self.s.entry, call, &self.mesh_writes)
        });
        Some(shape)
    }
}

/// A mesh program lowered (not verify's second lowering), `container` its
/// container: counted by class; in verify, with a plan, its exact form
/// lowered too and compared, and one line on stderr: `MESH-EXACT-OK`, or
/// `MESH-EXACT-MISMATCH` and how (other outputs, maxima, wave size, a count
/// call other than one, other numbers of output writes, an exact call that
/// does not dominate every write, or the exact form not lowered at all), or
/// `MESH-EXACT-NOPLAN` and why there is no plan.
pub(crate) fn settled(parts: &Parts, l: &Lowered, container: &[u8]) {
    let Some(class) = l.mesh_class else { return };
    meshexact::tally(class);
    if meshexact::mesh_exact() != MeshExact::Verify {
        return;
    }
    let hash = blake3::hash(container).to_hex();
    let hash = &hash.as_str()[..16];
    if class != "exact" {
        eprintln!("MESH-EXACT-NOPLAN {hash} {class}");
        return;
    }
    let Some(mine) = &l.mesh_shape else { return };
    let other = meshexact::with_mode(MeshExact::Live, || super::lower(parts));
    let unlike = match &other {
        Ok(o) if o.mesh_class != Some("exact") => Some(format!(
            "the exact form kept the maxima ({})",
            o.mesh_class.unwrap_or("no class")
        )),
        Ok(o) => match &o.mesh_shape {
            Some(theirs) => mine.unlike(theirs).map(str::to_owned),
            None => Some("the exact form has no shape".to_owned()),
        },
        Err(e) => Some(format!("the exact form does not lower: {e}")),
    };
    meshexact::tally_shape(unlike.is_none());
    match unlike {
        None => eprintln!("MESH-EXACT-OK {hash}"),
        Some(why) => eprintln!("MESH-EXACT-MISMATCH {hash} {why}"),
    }
}
