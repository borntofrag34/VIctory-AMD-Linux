# VIctory on AMD Radeon, on Linux (Proton/Wine)

A fork of [VIctory](https://github.com/Marvisak/VIctory), a compatibility layer that runs an
Xbox Series title natively on a PC from files the user supplies. This branch (`linux-wine`)
runs it on Linux under Proton with vkd3d-proton, on AMD Radeon cards (RADV). Since 2026-12-11
the title's ray tracing runs on the card's ray-tracing hardware by default (`VICTORY_HWRT=0`
turns it off; about 10 fps on the card below, see "What works, and what does not").

**This repository contains no game files, code or assets.** You need your own copy of the
game. It is not affiliated with or endorsed by the game's developer or publisher.

## Performance (2026-12-15, ray tracing on)

One PC: Radeon RX 7900 GRE 16 GB, Ryzen 9 9900X, 46 GB RAM, CachyOS (kernel 7.3.7), Mesa
26.3.1, Proton Experimental. Series X profile, as `scripts/play-1080p.sh` launches it today
(release 0.3.3): ray tracing on, 1920x1080 drawn at 1129x635 and brought up by FSR 3.1.6
(`balanced`), the patched RADV that `scripts/build-radv-keep-chunks.sh` builds (see "Run it on
Linux"), the title's async compute off. Our boat save from the café cutscene to the pool, each
run cut at 165 s (the boat's cutscene after it is not in these runs), filmed; the mean of the
three runs with `VICTORY_ARENA_GPU_ONLY` on in the series that decided it, on the branch merged
as e34b0ffe36 (runs pcc1-on to pcc3-on, 2026-12-15 morning):

| Scene | Average | p90 low |
|---|---|---|
| Café and police cutscene | **63 fps** | 53 |
| Lucia's interview (cutscene) | **89 fps** | 73 |
| The pool (a crowded outdoor shot) | **43 fps** | 32 |
| The slowest 8 s of the run (at the pool) | **42 fps** | 31 |

"p90 low" is the frame rate of the slowest tenth of the frames. No crash and no card line in
the day's runs.

What is in these figures:

- **The script limits the title to 60 fps.** The table is with
  `VICTORY_FRAME_INTERVAL_MS=8.333` (and MangoHud's own limit lifted,
  `MANGOHUD_CONFIG=read_cfg,fps_limit=0`); as launched, the interview and the café stop at 60.
- **The detail is reduced**: two shadow cascades, low shadows, nearer levels of detail, small
  objects culled.
- **The pool is the slow scene**: 5,800 to 9,300 draws a frame. The card is busy about 86 % of
  the time there (the graphics engine's share in the kernel's fdinfo; the films' overlay reads
  99-100 % because the script keeps a small counting program on a compute queue,
  `VICTORY_CARD_AWAKE=1`; measured 2026-12-14). larp 86f734ef4f reads 49 to 51 fps there
  (issue #148):
  - Our processor side prepares a frame in about 11 ms, where larp takes 3, and the card waits
    about 3.5 ms a frame for it. Most of our recording's time goes into the ~14,000 descriptor
    tables our lists make anew each frame.
  - The card marks about 20 ms of work a frame against larp's 17. Part of that is the frame rate
    itself: the pool is a run of camera cuts, and the title culls less in the frames just after
    each cut, so the slower side draws more. With both capped at 15 fps, the extra mesh work
    falls from about 20 % to 1-5 %.
- **How it got here with ray tracing on**: the pool was at 32 fps on the morning of
  2026-12-14 (before the pager's arena, 0.3.0), 41 at 0.3.2, and 43 at 0.3.3; the café was at
  56 and the interview at 84 on 2026-12-11 (one run each). See each release's notes.
- **Not measured with ray tracing on**: 3840x2160 (`scripts/play-1080p.sh --lab`), the car park,
  the frame rate driving through town since 0.3.0 (0.3.3's arena change was driven by turns in
  town and costs nothing there), the card's memory, a long session, the release build (every
  figure is the diagnostics build), another card.

The figures with ray tracing off (2026-12-09, 0.1.0: café 74, interview 101, pool 43 fps at
1920x1080, and 3840x2160 from 1440p) are in
[docs/performance-rt-off-2026-12-09.md](docs/performance-rt-off-2026-12-09.md). It was 2.3 fps
in the first scene before this work, and about 30 when the game was first played through its
opening on 2026-11-28 ([docs/playability.md](docs/playability.md)).

## What works, and what does not

Played from Lucia's prison prologue into Jason's first mission on the boat, and in free roam
from a shared save (walking, driving). No crash and no card reset in the 69 measured runs of
2026-12-07, nor in the 32 runs of the 2026-12-14 evening's series (ray tracing on); one launch
hung the card on 2026-11-26, cause not found.

Known to be wrong (the issues of this repository have the detail):

- Shadow edges are grainy on the road while driving (#114).
- Dark rectangles can show under boats (#115), and the lead's decorations at the boat come out
  wrong in about one run in four (#77).
- Textures of what just came into view can arrive late; the first run of a new build stutters
  while the driver makes pipelines.
- Ray tracing (2026-12-11, issue #145): the title's ray-traced reflections and indirect light
  run on the card's ray-tracing hardware by default where the card has DXR 1.1 (lifted to ray
  queries over host structures, from dakisback2's work, see Credits). It costs about 10 fps
  here (car park 66 -> 57, the boat save's cafe 69 -> 56, its interview 95 -> 84; one run
  each) and the indirect light is weaker than the title's own builder gives. `VICTORY_HWRT=0`,
  or the launcher's "Ray tracing matériel" switch, gives the stand-ins and the frame rates of
  [docs/performance-rt-off-2026-12-09.md](docs/performance-rt-off-2026-12-09.md). Not run: a night scene, a long drive, any other card.
  `docs/fork-ray-tracing.md`.

## Run it on Linux

You need a Vulkan driver with mesh shaders, Steam's Proton Experimental (`PROTON=<folder>`
names another), Microsoft's 64-bit `d3dcompiler_47.dll` (`D3DCOMPILER=<path>`), Rust with the
`x86_64-pc-windows-msvc` target, [cargo-xwin](https://github.com/rust-cross/cargo-xwin), and
your own dump of the title.

```sh
git clone https://github.com/borntofrag34/VIctory-AMD-Linux
cd VIctory-AMD-Linux
cp victory.example.toml victory.toml     # then set your paths as Wine sees them (Z:\home\...), outside this folder
cargo xwin build --locked --profile diag -p victory --features diagnostics --target x86_64-pc-windows-msvc
scripts/play.sh --cmd shaders            # every shader of the title translated, once
scripts/launcher.sh                      # the launcher's window: pick the settings, play
GAME_EXE=<your copy's executable> scripts/play-1080p.sh   # or the script launcher, as it is
scripts/play-1080p.sh --warm             # after a first run: every pipeline it met made ahead, with a running count
```

- `scripts/launcher.sh`: a window with the usual choices (resolution, FSR, frame rate, AMD's
  frame generation, monitor, keyboard and mouse, save...), a line under each saying what it does. It runs
  `play-1080p.sh` with them and keeps that line as a script, `~/.config/victory/last-launch.sh`,
  which plays again without the window. `--install`: an entry in the desktop's menu. Needs
  GTK 4, libadwaita and PyGObject.
- `scripts/play-1080p.sh`: 1920x1080, the fastest settings measured. `KEY=VALUE` words after
  it change a setting; they are described at the top of the script, and every `VICTORY_...`
  switch in a comment where the code reads it.
- `scripts/play-1080p.sh VICTORY_OUTPUT=2560x1440`: the same on a 1440p screen, the interface
  at its own size there too.
- `scripts/play-1080p.sh --lab`: 3840x2160 drawn at 2560x1440 ([docs/lab.md](docs/lab.md)).
- `--dry-run` after any of these: nothing run, the settings and the command printed.
- `scripts/play.sh`: the plain launcher (`--safe` leaves out the newest ways, `--start` goes
  into the first scene without the keyboard).
- `VICTORY_SCREEN=<output>` puts the window on another monitor than the primary one.
- Optional, for crowded scenes: `scripts/build-radv-keep-chunks.sh` builds Mesa 26.3.1's RADV
  with [one patch of ours](patches/radv-keep-command-stream-chunks.patch) under
  `~/.local/share/victory/radv-keep-chunks` (a few minutes; no root, the system's driver is not
  touched; it needs what a Mesa build needs, listed at the top of the script). The launchers
  above use it from then on and say so in their first lines; `VICTORY_RADV_KEEP_CHUNKS=0`
  before a launcher, or deleting that folder, goes back to the system's driver. Its first run
  makes every pipeline again (a minute or two of stutter, or `scripts/play-1080p.sh --warm`).
  It is a modified driver, run so far on one RX 7900 GRE for some sixty four-minute runs; an
  earlier form of the patch hung the card once. What it changes and why is in
  [docs/linux-wine.md](docs/linux-wine.md) (issue #131).
- FSR: put AMD's `amd_fidelityfx_upscaler_dx12.dll` in `~/.local/share/victory/fidelityfx/`
  (`FIDELITYFX_DIR=<folder>`), and optionally the `amdxcffx64.dll` of AMD's Windows driver in
  `~/.local/share/victory/`. Without the first, the title's own upscaler is used.

Windows: [docs/windows.md](docs/windows.md) (figures of 2026-11-26, not taken again since).

## Read more

| | |
|---|---|
| [docs/linux-wine.md](docs/linux-wine.md) | Everything found and measured under Wine, with the run behind each figure |
| [docs/performance-rt-off-2026-12-09.md](docs/performance-rt-off-2026-12-09.md) | The frame rates with ray tracing off (2026-12-09, 0.1.0), 1080p and 4K, and the patched driver against the system's |
| [docs/series-x-s.md](docs/series-x-s.md) | Frame-time work since December: FSR, the card's side, the processor's side |
| [docs/findings.md](docs/findings.md) | What is different in this fork, and why |
| [docs/architecture.md](docs/architecture.md) | How the layer is put together |
| [docs/replay.md](docs/replay.md) | Recording a frame and replaying it |
| [docs/playability.md](docs/playability.md) | The first playthrough, step by step (2026-11-28) |
| [docs/lab.md](docs/lab.md) | PortWatch Lab settings and figures (4K from 1440p) |
| [docs/windows.md](docs/windows.md) | Windows: figures of 2026-11-26, how to run, FSR presets, switches |
| [docs/README-fxceless.md](docs/README-fxceless.md) | Commands and debugging switches, from the fork this one started from |

## What is different here

- The title's list calls are written down on its threads and translated by eight threads of
  ours; submissions are prepared and joined by a thread of ours.
- What shaders wrote comes back to title memory beside the write guards, on its own thread.
- The title's writes are caught cheaply: one view opened at a fault, blocks that rest.
- Textures go up on a copy queue of their own, which ended a device loss every 15 minutes.
- Under Wine: the title's pages shown with the host's `mmap`, its graphics pages as one
  mapping for amdgpu, compute passes that wait for their pipeline.
- A frame can be recorded and replayed with per-pass times.
- The title's resource maps come from an arena of our own pages with larp's allocator, not from
  page mappings (0.3.0), and its own async compute is off (0.3.2).
- Mesh programs give the card their own vertex and primitive counts, read from their
  allocation request, in place of the declared maxima (0.3.2).
- The arena's pages that hold no GPU chunk, and that nothing read for the card named, are left
  out of the write guards: the title's writes to its CPU chunks no longer fault (pool +2 fps;
  `VICTORY_ARENA_GPU_ONLY`, on; issue #148).

## Credits

This is a tree of other people's work with more on top. The history is kept, and
commits taken from elsewhere name the commit and its author.

- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and its
  contributors: the loader, the runtime services, the Direct3D 12 back end and
  the shader recompiler.
- **[fxceless/victory-fork](https://github.com/fxceless/victory-fork)**: the fork
  this one started from, and the people whose pull requests it carries.
- **[DexNom/VIctory](https://github.com/DexNom/VIctory)**: ray tracing fixes,
  cube gradients, sparse textures.
- **[Belobug/VIctory-Belobug-AMD](https://github.com/Belobug/VIctory-Belobug-AMD)**:
  the ambient light idea, pipeline workers, and work by romainhedouin.
- **[FQY55kai/ZJOU-VICTORY](https://github.com/FQY55kai/ZJOU-VICTORY)**.
- **[myokex/victory-amd](https://github.com/myokex/victory-amd)**: the guard over
  every view of a page (with Spexivus, joroyt and tightfall), and Joshua Odom's
  reads into title memory.
- **Geckomacabre** and **cxy0072019-sketch**: the texture read-back.
- **[kroeeee-eeee/RDNA-proton-line](https://github.com/kroeeee-eeee/RDNA-proton-line)**:
  DirectStorage's zlib streams through libdeflate.
- **[UwUCammie](https://github.com/UwUCammie)**: over thirty pull requests to this fork: the
  AVX2/BMI2 BCPack decoder, descriptor views and dynamic slots read without locks, the guards
  taken by batches, SSE2 and AVX2 copies, mimalloc behind a build feature, the pool's staging.

Fixes and ideas taken from the other forks and ports of the project. Most were found by a
watch of those repositories (their new commits and pull requests read twice a day since
2026-11-30, each finding judged and written into an issue here before it is ported). Each
commit that carries one names the source commit and, where the source said it, its author;
what was read and not taken is in [docs/linux-wine.md](docs/linux-wine.md).

- **[trustno1-coder/VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA)**, since
  renamed Darner ([tyr0nsur/Darner](https://github.com/tyr0nsur/Darner) mirrors it), and its
  contributors: the largest source after the trees above. The reflections and the single
  bounce of the light stand-in, narrow barriers, presents shown at an even pace, BCPack's BC7
  index order, the swizzle modes of textures, sRGB planes in the two-plane present, sampler,
  read-back and render-target fixes, the retail build's write sites, the R9G9B9E5 aliases
  shared, the reflections' miss program left out for opaque and transparent surfaces and the F9
  frame capture (e2d7854e, PsyloZ), the left-out miss program's image cleared in its place (ab37f19a,
  diego, PR #3411), and a long series of shader translator fixes. As Darner: views of a partly mapped
  texture started at its first complete level (09a8468e, from CNF-Larp and DropItLikeItsHot),
  the rain height map's range taken with its view (39f14dad, from CNF-Larp / larp), the title's
  record sets kept from passing their 16-bit capacity (e41113d2, Lucid, from Gimzzy-Larp), the
  title's limit on the camera's turn between frames taken out, for fast-turn motion vectors
  (8d7b3f74, trustno1-coder; `VICTORY_TURN_LIMIT`, issue #121), immediate sampler handles made once
  in the entry block (d776246a, Jesper-Andersson, from Paliton's PR #438; `VICTORY_SAMPLER_ONCE`,
  issue #68).
- **[ReTerryDavis/ReVIctory](https://github.com/ReTerryDavis/ReVIctory)**: keyboard-and-mouse
  play (the mouse hook, key caps in the prompts, vehicle keys), the story-mode cheats and the
  free camera, the title's hidden settings tabs, the ray-tracing passes left out with ray
  tracing off, card waits that end on a hang (PR #306, SovietBearz0r, from larp #3372), the
  title's render-target memories sized for a scene larger than the console's, native at 4K
  (PR #474, arthur-beelen, 8711808e), a committed hit's instance matrix read with DXIL's
  committed getter (PR #496, arthur-beelen, 4ec36b69; `VICTORY_RQ_GETTERS`).
- **[VGLALALA/ReVictory-RDNA3](https://github.com/VGLALALA/ReVictory-RDNA3)**: host lists
  with nothing for the card left out of their submission, idle windows the card wrote kept
  while their memory is committed.
- **[lobomfz/VIctory-xmem](https://github.com/lobomfz/VIctory-xmem)** and its contributors
  (vMohammad24, prinzjo, loyodea, Oliwier Kulczycki, TreXito, Spel0, kyle41313): the
  statistics panel, AMD frame generation on the upscaled frames, the idea of making every
  pipeline ahead of a run, the title's range allocator under its lock, textures placed at
  tight alignment, pipeline loads that no longer wait for each other, a pixel program's kill
  as a discard, FSR's exposure switches, the light volume of particles bounded, the
  checkerboard resolve of the indirect light told apart (PR #864, Tommie Hansen, after
  ReTerryDavis/ReVIctory b1d65e8), the streaming thread's priority asked once and not at every
  mapping batch (86b74851, PR #1009, chefulano; `VICTORY_STREAM_PRIORITY_ONCE`), upload
  footprints aligned from the range's start and not from a rounded base (PR #1143, delacor;
  `VICTORY_FOOTPRINT_RELATIVE`, issue #121), the queue of textures picked by index read from
  an index by due frame and not by walking every queued slot (00e353f7, TreXito; its compact
  entry from PR #1218, delacor and Tommie Hansen; `VICTORY_TEXQ_INDEX`, issue #148). In the translator: a skip over a numeric scalar that is
  read after its join taken wave-wide, as the console takes it, in programs without a group
  barrier (`scalar_execz_splits`, PR #1115, 6a629a7a, delacor, from larp #4114; issue #68). A slot's view of a ray-tracing
  top level made again when the structure moved between its reading and the slot's noting (PR #1239, part 1;
  `VICTORY_HWRT_TLAS_RECHECK`, issue #165).
- **[TaynanGT/Vice-Tay](https://github.com/TaynanGT/Vice-Tay)**: descriptor heap fixes, the
  clean test of a range by words, pipeline stream bounds, XAsync's state, host lists landed
  by a helper thread.
- **[readmet3xt-lab/foxhound](https://github.com/readmet3xt-lab/foxhound)**: a guarded
  texture's turns spaced while they find nothing, the page asked before its region, a copy's
  spans sent to the card as one list, unordered-access textures made with their views,
  retired objects dropped aside, and fixes of XAsync, rewritten console instructions and
  sections.
- **[zocram4cc/victory-linux-perf](https://github.com/zocram4cc/victory-linux-perf)**: windows
  in the card's memory written through the bus, fence references, the title's watchdogs, XMem
  page numbers, and the reading of the kernel's page-table queue (d4dd007) that the trace of
  issue #131 confirmed.
- **[gamingwithhomie/larp](https://github.com/gamingwithhomie/larp)** and
  **[iceboerg00/larp-amd](https://github.com/iceboerg00/larp-amd)**: the walk key, melee on
  the left button, the aiming sensitivity, the mouse on the map, the driving keys, the count
  on the picture while pipelines load, the audio mix's exit, the tint lookup, typed buffer views
  reaching 4 KiB past their last element against squares in the sky (e9ff69c1, #5522, Ortomanic), the
  reading of the terrain tessellation's mesh records written `(x, 0, 0)` by `CalcChunkOffsets` that
  told the black sand of beaches, and the replacement of that program's two words with its key
  (by_hash::CODE; #115, their initial import 85b5b41a9). Through
  **[oDEVU/larp-amd-linux](https://github.com/oDEVU/larp-amd-linux)** (Mert Bak, Antoan
  Peychev): task queue termination that waits for running callbacks, a call's result taken once.
  From larp's `crates/larp-gpu/src/regions.rs`: the title's reservations told apart by their
  `XMemVirtualAlloc` arguments (the write-combined heap, the alias pool, the physical pages' two
  windows), which name the counts by reservation of diagnostics builds
  (`VICTORY_BY_RESERVATION=1`, off; issue #138). From its `crates/larp-gpu/src/streamed.rs` and
  the detours of `apps/larp/src/hooks.rs`: the three functions of the title that say when a
  streamed resource's chunks are placed and released, the resource map's layout and the globals
  of the pager's two windows, hooked here to count how much of the write detection's and the
  refreshes' work falls in placed chunks (`VICTORY_STREAMED_COUNT=1`, diagnostics builds, off;
  nothing changes in what is copied), and, from those counts, to end a root view's refresh with
  the placed chunk it starts in (`VICTORY_ROOT_VIEW_CHUNK`, on). From its
  `crates/larp-gpu/src/pager.rs` and `pager_init`, which publish one arena as both of the streaming
  pager's windows: the title's window B made its window A, a page mapped into both mapped once, and
  the readback's test of the windows dropped (`VICTORY_PAGER_ONE_WINDOW=1`, off; issue #138).
  From the same `pager.rs` (its buddy allocator over 64 KiB pages, its small pages of 16 slots,
  the budget kept under the title's lock, blocks a storage read still writes left to rest) and
  the `StreamPager` table of `crates/larp-game/src/hooks.rs`: the pager's resource maps served
  from an arena of its windows that is mapped once, its hand-out, release and span encoding
  replaced whole and the title's pager kept for the mip levels (`VICTORY_PAGER_ARENA`, on; issue #138).
  From its streamed pager's bounds and counter arithmetic (308ebaca, #6541, ExzoTikStyle): the
  arena's sizes, rounding and orders checked or saturating, a map whose estimate overflows refused,
  the title's used count never wrapping, a trim's address checked (issue #138); and from its
  252bb4ff (#6584, mihalij), a new small page only when the count, the map's blocks not yet counted
  and the page fit the budget (`VICTORY_PAGER_PENDING_BUDGET`, on; issue #138).
  From `record_jobs` in its `crates/larp-gpu/src/rt.rs`: the top-level structures of one title
  call built back to back, every instance pass first into its own part of the buffers, one
  barrier, then every build with its own part of the scratch buffer (`VICTORY_HWRT_TLAS_BATCH`,
  on; issue #148). From its `apps/larp/src/hooks.rs` (db0d228a, #6203, ExzoTikStyle, after
  ZerefDragnee1l's #3367 and GIMZZY larp V4): the record guard's kills kept to the title's
  type-0x1a records, the other types' bytes counted as kept and only room for the push made when
  they fill the set (`VICTORY_RECORD_GUARD_ANY_TYPE=1`: any type, as before; issue #135). From
  its `crates/larp-hle/src/modules/xg.rs` (342140d2, #6248, mihalij): the title's 1x1 1D tiling
  probe given a texture computer of one byte and one mip (`VICTORY_XG_1D_PROBE`, on; issue #135).
  From larp-amd 4.7's `crates/larp-gpu/src/sampler.rs` (5414ec2a, after SousaTrashBin/larp
  6827d49): the console sampler's secondary level bias (word 12, the title's upscaler's) added to
  its level bias (`VICTORY_SECONDARY_BIAS=1`, off; issue #66). From iceboerg00/larp-amd's
  `dstorage.rs` (5414ec2a, `LARP_DSTORAGE_WORKERS`): at most 4 DirectStorage workers
  (`VICTORY_DSTORAGE_WORKERS`; `=0`: one per logical processor, as before; issue #148).
  From larp's `crates/larp-gpu/src/draw.rs` and `host.rs` (0761c8d9, #6453, aptenstudio and
  vanya890): draws, dispatches and drops counted per host list and added into the totals at the
  list's close (`VICTORY_DRAW_COUNTS_PER_LIST`, on; `=0`: every draw bumps the totals; issue #151). In the translator, from larp: a normalized buffer code's
  quotient as `fma(f, hi, f * lo)` with `f * hi` exact, in place of integer divisions
  (`VICTORY_NORM_SPLIT`, on; #5515, fd9ea6be, Vezlin1; issue #68).
  From larp's `apps/larp/src/subrender.rs`, `crates/larp-game/src/subrender.rs`
  and `subrender_table.rs`, and its loader's `relocate.rs`, `replay.rs`, `after.rs` and
  `detour.rs` (86f734ef4f): more recording threads than the title's five, its 52 arrays by
  thread moved with room behind them, its 100 setters run again for the added threads, the
  objects with arrays by thread made longer, async compute off
  (`VICTORY_RECORDING_THREADS`, the title's five unless set; issue #148); the `auto` count by logical processors after
  [lobomfz/VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) 5f7d73b9.
  From larp-amd 4.7's `crates/larp-shader/src/emit/meshexact.rs` and `meshcounts.rs` (5414ec2a,
  `LARP_MESH_EXACT`), through VictoryX-dev/Revive's port of them: a mesh program's own vertex and
  primitive counts, read from its allocation request, given to the host in place of the declared
  maxima (`VICTORY_MESH_EXACT`, on; `=0`: the maxima; issue #151).
  From larp 86f734ef4f's `crates/larp-gpu/src/cardzones.rs` (`LARP_CARD_TIMES`): the card's time
  marked with one timestamp wherever the kind of work changes, in diagnostics builds
  (`VICTORY_CARD_MARKS=1`, off; issue #148), and summed again by the title's render phase the work was
  recorded in (its `title_records` scope, `accumulate_phase_spans`), the phase carried through our
  written-down lists. From iceboerg00/larp-amd PR #1364 (`keep_replaced`): a
  ray-tracing structure replaced at its title address held by the list that replaces it until its reset
  (`VICTORY_HWRT_KEEP_REPLACED`, issue #165).
  From larp's `crates/larp-shader/src/emit/rayquery.rs` (67f33f49d, #3586, ExzoTikStyle, and
  3c5225dc3, #4550, cjt42554-crypto): a lifted ray query's t min brought to `+0` before the
  order of its two ends is tested, and that order read from the ends' bits
  (`VICTORY_HWRT_TMIN_CLAMP`, on; issue #166).
  From larp's quad sample mask (`crates/larp-gpu/src/draw.rs`, `pipeline.rs`, `pipeline/make.rs`,
  `crates/larp-shader/src/emit/lower.rs` and `mod.rs` of iceboerg00/larp-amd, from its initial
  import 85b5b41a9; the skip of draws that enable no pixel, #1642, Bruno Maeda; a variant that never
  holds the frame, #1640, hederbrian): the title's mask kept until its next pipeline, a draw that
  leaves out pixels of the quad drawn with a variant of its pipeline whose pixel stage kills them by a
  dword of ours (a pixel stage made for a pipeline without one), whole until that variant is made,
  and a draw that enables none and stores nothing not recorded (`VICTORY_QUAD_MASK`, on; issue #148).

  From iceboerg00/larp-amd PR #1322 (a847980d7, 1b679c163, 0785aff8d; after larpcity/larp #3450,
  pedrovl97-netizen's patch, and Andrea Chiacchia's switch and release fix): `hairtables.rs`, the
  hair resolve's two colour tables named at its dispatches and a copy into either read when it is
  recorded, not at the submission (`VICTORY_HAIR_TABLES`, on; issue #66).
  From iceboerg00/larp-amd PR #1386 (vodka's `FAST_FP` pass, made the default on AMD cards there):
  f32 adds, subtracts and multiplies written with LLVM's `fast` flags outside what the position, the
  depth and tests for no number are computed from (`VICTORY_FAST_FP`, issue #67).
- **[VictoryX-dev/Revive](https://github.com/VictoryX-dev/Revive)** (Szabolcs05): the port of
  larp-amd's exact mesh output counts ours follows, without larp-amd's report buffer (PR #138,
  70b5a4b).
- **[ka1qux/clancy-larp](https://github.com/ka1qux/clancy-larp)**: a lifted ray query's ray
  not traced when its origin or direction is infinite or its direction goes nowhere (34c733f0;
  `VICTORY_HWRT_RAY_FINITE`, on; issue #166).
- **[ka1qux/clancy-larp](https://github.com/ka1qux/clancy-larp)** (ka1qux), issue #179: a DirectStorage request that panics ends as E_FAIL and its worker goes on (424ce1bc); crash reports written in one piece (98dbb10a, #987); depth clears of no plane left out (d82cc405); samplers' border colours clamped to 0..1 (d6e5fa8b).
- **[ka1qux/clancy-larp](https://github.com/ka1qux/clancy-larp)** (ka1qux), issue #180: the constant depth bias of a pipeline on the console's 16-bit depth scaled by 256 to the host's 24-bit depth (87084edf, its first half; `VICTORY_D16_BIAS`, on), which clancy-larp took from **[ByBogdy/victory-bogdy](https://github.com/ByBogdy/victory-bogdy)** v2.4.0, which had it from hodenbaer's PR #1578 to VODKA.
- **[Mhyster/vodka-linux-amd](https://github.com/Mhyster/vodka-linux-amd)** (Mhyster), issue #181, from 9159b25b: a console wave64 compute program refused for code that needs every lane where it stands tried once more without its early-outs and skips on a host of 64-lane waves too (`VICTORY_WAVE64_RETRY`, on), and the destinations of `v_dot2c_f32_f16` and `v_dot4c_i32_i8` counted among what they read in the lane-uniform proof.
- **[luannzin/port-gellhorn](https://github.com/luannzin/port-gellhorn)**: the timing of the
  title's render phases (`VICTORY_PHASE_TIMES`) and the heaviest queued phase taken first by the
  recording threads (`VICTORY_PHASE_ORDER`), c4dd2f22 and a298260.
- **[ka1qux/clancy-larp](https://github.com/ka1qux/clancy-larp)** and
  **[thehexieoss/soda](https://github.com/thehexieoss/soda)**: a top level's instance whose transform is no number,
  infinite, past 1e10 or flattened given the identity and mask 0 (clancy fda86e86, 520ef39), a decoded vertex
  position past 1e10 made a NaN (soda 8288501d, after larp #2004); `VICTORY_HWRT_INSTANCE_GUARD`, issue #165.
- **[Edynu/larp-amd-rdna](https://github.com/Edynu/larp-amd-rdna)**: guards for more recording
  threads (e8a86d35f, 790d789bf, 03205382c): a phase moved to the front only while the title's
  spare command-buffer tokens are 16 or more, a push onto the full ring of 128 render jobs waits
  for room instead of dropping the job (`VICTORY_PHASE_QUEUE_WAIT`, on), and the chunk-making
  call timed (`VICTORY_CHUNK_TIMES=1`, off); issue #149.
- **[dankxylese/leotux](https://github.com/dankxylese/leotux)** (Yoshi-233, AscilCH, davuts,
  Fibrak): gfx10 decoder fixes, the compare of `s_min`/`s_max`, title memory compared by words
  with AVX2, the wait for new card memory's mapping taken once.
- **[ProjectLeonida/mandy](https://github.com/ProjectLeonida/mandy)**: a list's table
  constants written once, and fixes of descriptor heaps, task queues and XMem.
- **[anoyarou/VIctory-RDNA4-linux](https://github.com/anoyarou/VIctory-RDNA4-linux)**
  (Serph91P) and **[maren-halv/VIctory-Fast](https://github.com/maren-halv/VIctory-Fast)**: a
  pixel program's killed lanes going on with their quad, `memcpy` and `memmove` of our own
  under Wine, DirectStorage's source files kept alive, clean write-watch shards skipped.
- **[Androtim/MiniVI](https://github.com/Androtim/MiniVI)**: the ambient light's mean summed
  by groups, the present released ahead, a host heap's queued flips.
- **[DoubleGhosty/cool_fox](https://github.com/DoubleGhosty/cool_fox)**,
  **[Hasusmogus/cool_fox](https://github.com/Hasusmogus/cool_fox)** and Dathinel: textures
  at a page's other views made due, NaN cells of the air's light, Wine's memory-region class
  asked once, a pool piece used again only after the submissions before it.
- **[Raptorbk45/victory-linux](https://github.com/Raptorbk45/victory-linux)** and
  **[Slaktarn700/SlaktarnVI](https://github.com/Slaktarn700/SlaktarnVI)**: the places the
  title writes after sending learnt, title memory read around its holes, a mesh record's
  single count, the depth plane the light stand-in reads, more lists waited for late.
- **[AntoninMichelq/VIctory-forkAMD](https://github.com/AntoninMichelq/VIctory-forkAMD)**: a
  submission's joined parts in one call to the queue, small linear views in one page kept,
  writes the guards do not see told to the textures at the page's other views.
- **[MJ26gaming](https://github.com/MJ26gaming)**'s RDNA 4 forks and
  **[fcompanies/victory-linux-rdna4](https://github.com/fcompanies/victory-linux-rdna4)**:
  fills behind a copy at its place, copies cut to their destination, kept slots swept, the
  decoration bakes.
- **[BrayanOfficiel/VIctory-linux](https://github.com/BrayanOfficiel/VIctory-linux)**
  (Dathinel, dkdknight): skin's probe atlas, textures freed two frames late.
- **[PRBC/RDNA2-proton-cherrypick](https://github.com/PRBC/RDNA2-proton-cherrypick)**
  (zeex64): DirectStorage's oldest batch first, larger thread stacks.
- **[crossducking/RAZDA4A-XEN](https://github.com/crossducking/RAZDA4A-XEN)**,
  **[fsrajner/VIctory-7900XTX](https://github.com/fsrajner/VIctory-7900XTX)**,
  **[pablogonz12/Scarlight](https://github.com/pablogonz12/Scarlight)**,
  **[kcdev1/victory-linux-native](https://github.com/kcdev1/victory-linux-native)**,
  **[Caionickpi/KaynVI-Fork-GTA6](https://github.com/Caionickpi/KaynVI-Fork-GTA6)**,
  **[maakiopus/Legendary](https://github.com/maakiopus/Legendary)**,
  **[LloydNicholson/VIctory-Linux](https://github.com/LloydNicholson/VIctory-Linux)**,
  **[n-romanovich/NVIctory](https://github.com/n-romanovich/NVIctory)**,
  **[eikkapine/victory-amd](https://github.com/eikkapine/victory-amd)**,
  **[Xeltax/VIcky](https://github.com/Xeltax/VIcky)**,
  **[bordersky/victory-linux](https://github.com/bordersky/victory-linux)**, ScarlettPort
  and Some1sm (clankerVI): one or two fixes each, named in their commits.
- **[dakisback2/VIctory-Nvidia-Linux](https://github.com/dakisback2/VIctory-Nvidia-Linux)**
  (ecc49d5b, 72f8316a) wrote the hardware ray tracing (on by default; `VICTORY_HWRT=0`: off): the title's
  `XboxBvhBuilder.dll` calls made DXR 1.1 structures (`hwrt.rs`, `xboxbvh.rs`), and the
  trace programs' traversal loops lifted to ray queries (`emit/rayquery.rs`, 5485daf7). Taken as
  **[Leslie-d-a/VIctory-NVIDIA-HWRT](https://github.com/Leslie-d-a/VIctory-NVIDIA-HWRT)**
  carries it (61e389e0, 5f55bca8, 93d25392, a204fb3b: the port to this code generation, and the
  structures let go when the title no longer uses them, after maren-halv/VIctory-DXR's
  ideas). From Darner (trustno1-coder's tree above): a bottom-level build takes the
  transform recorded with it (6a5f7eeb, cafe), and the readable check that reads a byte of
  each page instead of asking `VirtualQuery` (6dbe5ddc, MesoPlz; `VICTORY_HWRT_PROBE=1`, off; issue #147). From larp (above, emit/rayquery.rs): a lifted
  query's ray is traced only when it is one. Issue #145.
- **avatarmanz/VIctory-7900XTX** (removed from GitHub on 2026-11-27): the repository this
  Linux line was first sent to; its main is merged here, with dfm's XMem fix.
- **[Mesa](https://www.mesa3d.org)**'s RADV (MIT): `patches/radv-keep-command-stream-chunks.patch`
  changes one of its files (Copyright Red Hat, Bas Nieuwenhuizen and Mesa's contributors);
  `scripts/build-radv-keep-chunks.sh` takes Mesa's release from archive.mesa3d.org, nothing of
  it is in this repository but that patch's context lines.
- Third-party code built in from source: [libdeflate](https://github.com/ebiggers/libdeflate)
  (MIT, Copyright 2016 Eric Biggers, 2024 Google LLC) through the crates `libdeflate-sys` and
  `libdeflater` (Apache-2.0), pinned to 1.26.1 in `Cargo.lock`, for
  `VICTORY_DSTORAGE_LIBDEFLATE`; its `build.rs` only compiles libdeflate's C files.
- **[XCL](https://github.com/ivall/xcl)** (GPL-2.0-only) was read for how the same
  title behaves under another layer; no code of it is here.
- This fork's changes were made with [Claude Code](https://claude.com/claude-code).

## License

GPL-3.0-or-later, as VIctory. See [LICENSE](LICENSE); the one file that is not
covered is named in [docs/asset-policy.md](docs/asset-policy.md).
