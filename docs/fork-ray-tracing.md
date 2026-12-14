# Ray tracing in this fork: what the title does and what has been built

Status, 2026-11-25, midday: **with `VICTORY_BVH_BUILDER=1` rooms get their
indirect light** (runs light-10, light-11, n19), for some 40 ms more of the
card's time a frame (the dorm: 75 of 90 ms busy against 34 of 64). Off by
default. **`VICTORY_AMBIENT=1`** puts an estimate of that light in its place
for next to nothing (below).

## On the card's ray-tracing hardware (on by default since 2026-12-11; `VICTORY_HWRT=0`: the stand-ins; issue #145)

On by default at Carlos's word, 2026-12-11: `victory run`, `shaders` and `warm`
set `VICTORY_HWRT` themselves when the launch does not say (`main.rs`,
`ray_tracing_by_default`): 1 where the host card has DXR 1.1, 0 where it has
not or when the title's own builder is asked for (`VICTORY_BVH_BUILDER=1`,
`--rt`). `scripts/play.sh --safe` sets 0; the launcher's "Ray tracing matériel"
switch (on) sets 0 when off. It costs about 10 fps on the RX 7900 GRE (table
below); that is the next piece of work.


In place of `VICTORY_BVH_BUILDER=1`, on a card with DXR 1.1 (vkd3d-proton offers it
on RADV). From dakisback2/VIctory-Nvidia-Linux (ecc49d5b, 72f8316a) as
Leslie-d-a/VIctory-NVIDIA-HWRT carries it (61e389e0, 5f55bca8, 93d25392).

Piece 1, in the tree: the structures alone.

- The title's `XboxBvhBuilder.dll` is ours (`victory-hle` `xboxbvh.rs`, its 12
  exports): prebuild is answered with the host's sizes; build, rehydrate and copy
  are recorded on the title's list (the thin stream's `HWRT` op) and become host
  bottom and top levels keyed by the console structure's address (`victory-gpu`
  `hwrt.rs`), with refits, a scratch pool, the instances' addresses remapped on
  the card, the console's packed index format 53 and quantised vertex format 16
  decoded first. The title's own builder programs are never created.
- A structure is let go when the title releases the buffer or frees the memory it
  was built into (`VICTORY_HWRT_EVICT=0`: kept), or when no top level has named it
  for 30 s (`VICTORY_HWRT_IDLE_S`, 0: never), and built again from its kept
  description if one names it later.
- A view heap slot the title fills with a structure view shows the host top level
  built at that address (an empty one of ours until then), made again when it moves.

Piece 2, in the tree: the translator (`emit/rayquery.rs`, from the same source at
aa41c03a, with a204fb3b's every query lifted).

- A traversal loop of a trace program (`image_bvh64_intersect_ray`,
  `image_bvh_intersect_ray`) becomes a host `RayQuery`; the top level is a root
  SRV of ours (`t240..t251`), bound from the title address in the table entry
  the loop read (`HostShader::tlas_srvs`). Whole archive: 405 loops of 64
  programs lifted, none skipped (`VICTORY_HWRT_WHY=1` says why one is); the 64
  pass Microsoft's validator (`lift_cached_gta6_rt_shaders`). With the switch
  off all 25,694 translations come out as before; 195 refused either way.
  `TRANSLATOR_VERSION` 0x4c00_000c; the switch is in the cache's key when on.
- With the host's structures alive the stand-ins step aside
  (`pipeline::rays_traced`: `ambient::on`, the skin fill), the reflections' miss
  program runs for every layer again, and `VICTORY_NORT_PRUNE` is not applied.
- Not taken from the source's translator: its single-wave LDS work, wave32.rs,
  the NaN guard, early depth (none is the lifter's).
- A bottom-level build takes its geometries' transforms as the title left them
  when it recorded the build (cafe's fix in Darner, 6a5f7eeb;
  `VICTORY_HWRT_TX_COPY=0`: the title's memory when the build is made). On the
  boat save 27 of 4,963 transforms were no longer in the title's memory by then,
  8 to 13 of them replaced by something that is no transform; at the car park 1
  of 2,900.
- A lifted query's ray is traced only when it is one: no NaN among its origin,
  direction, t min and t max, and t min not past t max; else the lane misses, as
  on the console (after larp's guard; `VICTORY_HWRT_RAY_GUARD=0`: the ray as it
  is). `TRANSLATOR_VERSION` 0x4c00_000d: the 64 lifted programs change, nothing
  without the switch (25,694 of 25,694 as before, 195 refused either way).
- A committed hit's object-to-world rows are read with DXIL's committed getter,
  188; the op table had 187, the candidate's world-to-object getter (undefined
  once the traversal has ended, and the inverse matrix), until issue #150
  (ReTerryDavis/ReVIctory PR #496; `VICTORY_RQ_GETTERS=0`: 187, as before).
  `TRANSLATOR_VERSION` 0x4c00_000f: 6 of the 64 lifted programs change, nothing
  else. Not measured in the game yet (`docs/linux-wine.md`).

Where it stands on the RX 7900 GRE (RADV, 2026-12-11; one run each, no device
loss and no `amdgpu` kernel line in any of the 21 runs with the switch on):

| | off | software builder | `VICTORY_HWRT=1` | larp |
|---|---|---|---|---|
| car park | 66.4 (61.6) | 14.0 (11.7) | 56.7 (53.3) | 65.9 (62.9) |
| cafe | 69.1 (57.0) | 17.2 (12.4) | 56.5 (45.0) | 70.0 (64.4) |
| interview | 95.3 (76.6) | 50.2 (44.8) | 84.4 (77.0) | 97.5 (89.4) |

(fps, p90 low in brackets.) **The picture is not right yet**: reflections are
(no sky in glass, no bright object behind Lucia, issue #140's fault), and there
is indirect light, but far less than with the software builder or larp: the
rooms of the boat save's interview stay dark, a character in open shade too.

Carlos's eye, 2026-12-11 afternoon, larp then this on the boat save one after the
other (rt-m1, rt-m2): not much darker, acceptable. So the picture is kept as it
is; what is left is the frame rate (the car park is 9 fps under larp's) and what
was not run: a night scene, town by hand, the release build. With the switch off
the branch runs as `linux-wine` does (car park 66.1 fps, p90 low 61.4, rt-n1;
66.4 / 61.6 there). The launcher has the switch under "Plus d'options"
("Ray tracing matériel", off).

Tried and set aside, not in the tree: the title's own builder kept beside the
host's structures (a switch of its own beside `VICTORY_BVH_BUILDER=1`, its
build, copy and rehydrate calls made and recorded for the host too), so that one
program at a time could take the card's rays in the software walk's picture. Its
first run lost the card 16 s into the world (rt-k0: amdgpu page fault, a read by
a shader at a host address no longer mapped, ring reset), with every program
lifted (the run's "none" was every program by a mistake of the switch). Cause
not found.

Ruled out by runs (`~/Games/victory-logs/rt-sheets/`): geometries left out of
the bottom levels (none of 1.2 million), vertex data read as zeroes, 64-lane
waves, transforms read late (fixed, no visible change), invalid rays (guarded,
no visible change), any one family of programs (each left unlifted in turn),
the candidate bodies (every triangle forced opaque is darker, not brighter).

Diagnostics for this, off: `VICTORY_HWRT_LEAVE=<name>,...` keeps the traversal
loops of the programs whose container holds one of the names (their rays then
miss); `VICTORY_HWRT_OPAQUE=1` makes every lifted query take each triangle as
opaque. Both are in the shader cache's key. The line of counts has
`geometries=[...]`: what became of the bottom levels' geometries (`GEOM` in
`hwrt.rs`).

larp does not lift automatically: seven programs have their sites described by
hand (`emit/sites/table.rs`) and 86 have a replacement shader written from the
translation (`shaders/replace/`), each with notes on what the console's walk
does that a host query does not by itself: the hit triangle's real vertices
from a copy of the positions (this lifter gives synthetic ones, enough for a
facing test only), the candidate loop stopped where the console's walk stops,
each lane's own texture and record in the candidate bodies. Those notes are the
specification to check this lifter against, program by program.

Different from the source: no `watch::materialize` (this tree has no views kept
in its books alone); the tables filled at submission go through
`HostList::upload` and `defer_host`; no breadcrumbs. Not taken: its F3 panel
lines, the NVIDIA wide-indirect change, and c8f08560 (a texture read back again
after its memory is reused).

`VICTORY_HWRT_REFIT=0` builds dynamic bottom levels whole every time. The log has
"hardware DXR 1.1 RT manager initialized" once and a line of counts at the top
level builds.

### Its frame rate against larp's (issue #147, 2026-12-11)

Measured at 1920x1080 from 1280x720, FSR 3.1.6 quality, two runs a setting by turns (mean fps):
car park ours 65.7 without ray tracing and 58.8 with, larp (c726e0958f) 66.2 and 65.2; café 68.0
and 56.0 against 79.6 and 70.5; pool 36.2 and 32.5 against 57.5 and 54.2.

- larp builds what we build: its own report gives 0.96 builds, 28 updates and 5 top-level builds a
  frame in the car park, ours 0.8, 19 to 20 and 5. Under RADV a top level is always a full PLOC
  build (Mesa 26.3.1 updates bottom levels only).
- Ray tracing costs larp's card about what it costs ours, 1.6 against 1.8 ms a frame in the car
  park: the card's gfx engine works for larp 80 % of the time without rays and 90 % with, for us
  97 % and 98 % (`/proc/<pid>/fdinfo`). larp's frame without rays takes about 11.6 ms of card time
  and ours 14.5, so its rays fit in what its card has left and ours do not. The gap is the frame
  before any ray; in the café and the pool larp is ahead without ray tracing too.
- In the café our card is about 87 % busy with or without rays: the processor side holds the frame.
- The card's time by command in a timing run (`VICTORY_GPU_TIMING=1 VICTORY_D3D12_DRED=1`,
  `VICTORY_GPU_TIMING_LINES=<n>` for more than forty lines; the builds are noted as `hwrt ...`):
  builds 0.9 ms (five top levels 0.62, bottom-level batches 0.22, the remap 0.05), the five
  programs that trace about 2 ms, and about 470 indirect compute dispatches a frame that shade
  what rays hit. The builder's calls on the title's threads cost 0.06 ms a frame (timers in the
  `hwrt: built native DXR TLAS` line).
- **The upload buffers go back to the pool** (`VICTORY_HWRT_UPLOAD_KEEP=1`: as before). The list
  kept a second reference to each buffer it uploads for a build (the bottom levels' table at
  every top level, the staged transforms), so the pool of upload buffers freed each one when the
  list gave it back and made it again: 14,000 made in a car-park run and 24,700 in a boat run,
  against 170 now, each a new buffer in the card's memory whose mapping a thread translating
  lists waits for. Top-level preparation went from 1.2 to 0.07 ms a frame. Car park (the card is
  the limit): 56.0 and 58.1 fps against 59.7 and 56.3, no change; café 56.9 and 56.8 (p90 low
  44.1, 45.7) against 56.0 and 55.5 (43.6, 43.6); interview 85.2 and 84.3 against 84.1 and 84.8.
  Picture as the reference films'. Not checked: town driven by hand.
- **The slow mode: skinning translated late** (`VICTORY_HWRT_SKIN_HERE=0`: as before). About one
  car-park run in three ran at 35 to 56 fps instead of 59 for its whole length, the character and
  the car in a shadow that nothing casts. The title builds the structures of the character and of
  the vehicles once, in the frame the vehicles appear, from vertices its compute programs write
  into one 36 MB pool just before, in the same list. Read back from the card at the build (a
  diagnostic kept outside the branch), the car's vertices were byte for byte the same in every
  normal run and held zeros and values up to 1e38 in the slow ones: a structure with triangles
  across the scene for as long as the vehicle lived. With written-down lists (`VICTORY_THIN`) a
  thread of ours translated those dispatches 100 ms after the title's call, and the title had by
  then written again what they read. Translating whole lists at the call cured it (10 runs of 10)
  at 46 fps. Now the dispatches of the programs that make those vertices are translated at the
  call, to the next pipeline bound: a buffer bottom-level builds read shader-written vertices from
  is a source, a program writing a source is a skinning one and what it reads of shader-written
  buffers is a source too; the 64 seen in five runs or more are known from the start (learnt only,
  a run in six still lost the race in the frame the vehicles appear). Car park: 12 runs of 12
  normal, 59.3 fps (p90 low 56.6); filmed by turns, six runs a side, 58.1 fps (p90 low 54.8) and
  none slow against 57.2 (53.7) with one slow and one slow for its first 20 s (in an earlier
  batch two of six), the character and the car lit in every film. Refuted on the way, 8 to 12 runs each: a private copy of the
  processor-written vertices (5 slow of 12), our refresh of the pool, one translating thread, the
  build's list sent before the title goes on (2 of 18, 2 fps lost), a submission line one deep.

## What the title does

The title's indirect light (probes, bounce, reflections) and the
shadows of its lamps and sun are ray traced. Without them, anything the sun
does not hit directly is black: interiors, the shadowed side of a face, rooms
lit only by lamps.

The title does not use a ray-tracing API:

- Traversal is ordinary compute-shader code: a per-thread stack in shared
  memory, and loads through raw 40-bit addresses of title memory.
- The static world's acceleration structures ship pre-built in the title's
  data, in the console GPU's native node format (64-byte nodes: box nodes with
  four children and 16-bit float bounds, 128-byte box nodes with 32-bit float
  bounds, triangle nodes, instance nodes). They are unpacked on the GPU.
- A set of builder programs (from the title's `XboxBvhBuilder.dll`, 52 compute
  programs) builds and refits the dynamic structures on the GPU every frame.
- Only the per-node test is hardware: the instructions
  `image_bvh64_intersect_ray` and `image_bvh_intersect_ray`. One call tests a
  ray against a box node's four children (returning the hit children, nearest
  first) or against a triangle node (returning the intersection's numerator,
  denominator and barycentric numerators).

So mapping this onto the host's own ray tracing (DXR) is not practical: the
layer would have to know the geometry behind structures the title never
describes to it, and the traversal loops live in 64 of the title's own
programs. This fork runs the title's builder and traversal as translated
shaders and emulates the one instruction.

## What this fork adds

1. **The builder programs translate** (all 52, with host pipelines on the RX
   7900 XTX; the title creates 53 such pipelines). They pass buffer addresses in a spilled parameter table
   rather than in descriptors. Added: the spilled user-data table, root
   unordered-access views (translator and host binding), byte and 16-bit buffer
   accesses, and several control-flow shapes.
2. **Title memory by raw address from shaders.** A directory with one entry per
   64 KiB of title address space leads a shader to the layer's host copy of
   that memory; loads, stores, atomic add/sub and float min/max go through it.
   Before a dispatch the host makes ready the memory its root views and root
   constants name.
3. **The ray test, emulated in DXIL.** Four slab tests and a sorting network
   for box nodes; a watertight ray/triangle test for triangle nodes; both forms
   of the instruction. A plain Rust reference lives in
   `crates/victory-shader/src/bvh.rs`; tests run the emitted DXIL on the GPU
   over 311 ray/node cases and compare with the reference bit for bit.
4. **The trace and shading programs translate** (59 of 64 trace programs, and
   the irradiance-cache shading program). This needed lane masks treated as
   plain numbers on some paths, and exact forms for programs written for
   64-lane waves running on a GPU with 32-lane waves.
5. **A safety rule on the host side.** The builder's stages run only while
   every builder pipeline the title has created has a host pipeline; otherwise
   none run (`VICTORY_BVH_BUILDER=1` asks for it; `VICTORY_BVH_QUARANTINE=1`
   also keeps the builder's stores out of title memory, for a first test). A
   partly working builder wrote garbage bounds into title memory and crashed
   the title.

## The structures (from dumps of the arenas, `VICTORY_MEMORY_DUMP`)

- Header, 64 bytes: dword 0 the version 6 in the low half and marks in the high
  (0x8000 bottom level, 0x4 compacted, 0x2 rehydrated, 0x100 still packed),
  dword 1 the size in 64-byte nodes, 3 the number of elements, 4-9 the bounds,
  10 the offset of the box nodes, 12 the root's node pointer, 13 the offset of
  the elements, 14 the offset of the parent table (from the header; the static
  ones' index counts the leaves too, so it is negative).
- An instance is 128 bytes at the top level's offset 13: a 3x4 matrix in dwords
  0-11, id and mask, flags, the root pointer (bit 30 set for static ones), the
  bottom level's address in 256-byte units.
- The static world's structures are shipped **packed ("dehydrated")** and
  unpacked in place, once, by DecompressHeader, Box32/Box16Rehydration and
  LeafRehydration when they have been streamed in (3,000 in the opening).
- Dynamic ones are built, their compacted size read back by the title from a
  small buffer, and copied to a place of that size.

## How title memory by address is held (`memory.rs`)

Pages of 64 KiB in arenas on the card, whole title buffers in their own copies,
pages with small title buffers as windows of title memory. The module's
comment has the rules. In short: what the builder stores stays on the card
(only small title buffers it was given to write come back); a packed structure
goes up whole when the builder comes to it; title buffers take its stores only
after it was given them as an unordered access view.

| variable | does |
|---|---|
| `VICTORY_BVH_BUILDER=1` | the builder's stages run |
| `VICTORY_BVH_FENCES=0` | no fences around the builder's buffer atomics (beloooo's 72e748ea has them too) |
| `VICTORY_BVH_SIZES_WAIT=1` | submissions that ask for structures' sizes are waited for (off: no help, slow) |
| `VICTORY_BVH_BOUNDS=0` | the builder's accesses are not bounded |
| `VICTORY_BVH_TRACE=1` | logs what sizes are asked, when they came, and the copies (diagnostics) |
| `VICTORY_BVH_QUARANTINE=1` | nothing it stores comes back to title memory |
| `VICTORY_BVH_FAULTS_ALL=<n>` | pages taken from faults in all (2048). Do not raise it: run rtf-2 (no bound) gave every committed page a copy, still had 110-730 faulted pages a frame of memory that is not the title's, and filled the 3 GiB of pages in 4 minutes (reports/RT-FLICKER.md) |
| `VICTORY_MEMORY_CARD_MB` | the most of it on the card (4096) |
| `VICTORY_MEMORY_DUMP=<folder>` | a file `go` there writes the arenas out (diagnostics) |
| `VICTORY_UPLOAD_LOW=0`, `VICTORY_LENT_HEAP=0` | lists' upload memory above 2^40, no view heap for lists without one, as before |

Every ten seconds the log has a line "title memory by address: ..." with pages,
dispatches, faults and what came.

## Known gaps

- Dynamic structures overlap each other (8 of 65 good in run light-10, 48 of
  275 in light-15). Part of the cause, run light-11's trace (`VICTORY_BVH_TRACE=1`): the title asks for a new
  structure's compacted size, reads it one or two frames later without looking
  whether it is there, takes memory of that size and has the structure copied
  into it. Our submissions land up to two frames late; the title read what the
  slot held before, another structure's size, and the copy wrote over the
  neighbours. Waiting for a submission that asks (`VICTORY_BVH_SIZES_WAIT=1`)
  did not mend it and costs some 20 ms a frame (light-15): the title asks in
  every frame, and what it read was as old as before. Open.
- What a structure that was written over says of its size sent the builder's
  copy of it through gigabytes of other structures; bounded now
  (`VICTORY_BVH_BOUNDS`). Pages touched that are not there: 2,500 a frame
  before, 90 after (the dorm).
- The card's time in the dorm with the builder (timing run light-13, title's
  commands 84 ms): `CopyForBVHUpdate` 13.3 ms in 63 dispatches (before the
  bound), traces 24 ms (`RaytraceVBuffer` 7.9, screen probes 6.4, irradiance
  cache 3.5, primary probes 2.3, shadows 1.6).
- Captures made on 2026-11-25 (builder on or off) hang the card in a replay
  (cause unknown; do not try).
- Five shadow-mask trace programs do not translate (a structure's address out
  of a descriptor picked from the heap by a computed index: the host would have
  to give a table of addresses by slot). The title did not create them in any
  run so far.
- An access to a page that is not there is lost (a read gives zero, a store is
  dropped).
- Not publicly documented, and assumed: the instruction's rounding, the order
  of two boxes entered at the same distance, and the result for a ray exactly
  through an edge.

## Without rays: the stand-in (`crates/victory-gpu/src/ambient.rs`)

Without structures every ray misses. The title's program that resolves the
diffuse light of its screen probes (`CS_ScreenProbes_TemporalResolve_*`, list
184 of a frame) then leaves the sky's light outdoors, nothing indoors, and in
blocks of tiles what the probes' memory held. `VICTORY_AMBIENT=<share>` raises
it to an estimate right after that program: the title keeps, for its own screen
traces, the light visible surfaces send out (`CS_CacheScreenSpaceRadiance`,
1280x720, the frame before); its mean in 64x36 cells is gathered at 160x90
points, each cell weighted by the share of the surroundings it covers, as a
directional value; each pixel takes it between the points by depth, with its
normal and a shade in creases. So level and tint follow the hour, the room and
its lamps. What the program left counts up to four times the estimate.

Where it can be put, and the crease shade, are beloooo's (VIctory-Belobug-AMD
06031237, 4f45ab88, cd9f78ce); `VICTORY_AMBIENT=constant:<level>` is that
fork's constant.

| variable | does |
|---|---|
| `VICTORY_AMBIENT=<share>` | the estimate, 1 all of it (unset: the title's own) |
| `VICTORY_AMBIENT=constant:<level>` | the same light everywhere |
| `VICTORY_AMBIENT_SHADE=<strength>,<metres>` | the creases (1,0.6) |
| `VICTORY_AMBIENT_AIR=<multiple>` | what the air scatters is bounded by a multiple of the light around (off: the brown veil in the day room stays with it, light-14) |

It is off while the builder runs.

## Where to look

- `crates/victory-shader/src/bvh.rs`: the reference for the node test.
- `crates/victory-shader/src/emit/lower.rs`: the lowering of the two
  instructions and of memory by address (`Lower::memory`).
- `crates/victory-shader/src/resource.rs`: address tracking for descriptors
  and raw addresses.
- `crates/victory-gpu/src/pipeline.rs`, `draw.rs`: the builder rule and the
  host side of root views and title memory.
