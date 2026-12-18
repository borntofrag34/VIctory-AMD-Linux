# VIctory under Wine on Linux: what was learned (2026-11-26 and 27)

One PC: Ryzen 9 9900X (12 cores, 24 threads), 46 GB of RAM, Radeon RX 7900 GRE 16 GB
(RADV, Mesa 26.3.1), Arch Linux, kernel 7.3.6 (CachyOS), GNOME on Wayland with Xwayland.
Wine is Proton Experimental's (`experimental-11.0-20261112`, Wine 11.0, ntsync on), with
vkd3d-proton 3.2.0 and DXVK's dxgi copied into the prefix, started by `scripts/play.sh`.
Series X profile, ray tracing off, diagnostics build.

Every figure is of one run of `measure.py` (see Tools; `scripts/play.sh --start`, 200 s, the
title's first scene from about second 50 on), read over seconds 100 to 200 with
`frame-stats.py`: medians of the report lines. (`--start` pressed Enter from second 12 in
those runs and the world's first frame came at second 33; in the runs of 2026-11-27 before
"heads-2" it pressed from second 52, and the same stretch of the scene is seconds 140 to
240 there.) Scenes are not the same from run to
run; read differences under about 5 % as nothing. Logs are in `~/Games/victory-logs/`.

## Where it stands

| Run | What | Frame (median) | fps | The card busy |
|---|---|---|---|---|
| 9 | before (a9400a6) | 441 ms (292 to 845) | 2.3 | 12 % |
| 20 | this tree, `VICTORY_WINE_MAP=0 VICTORY_PIPELINE_WATCH=0` | 359 ms (299 to 1,627) | 2.8 | 12 % |
| 11 | pages shown with the host's `mmap` (`VICTORY_WINE_MAP`, on under Wine) | 287 ms (243 to 314) | 3.5 | 18 % |
| 21 | workers watched, pages shown as views (`VICTORY_WINE_MAP=0`) | 279 ms (56 to 759) | 3.6 | 15 % |
| 19 | both (the default under Wine now) | **47.9 ms** (40.5 to 71.6) | **20.9** | 90 % |
| 26 | both, and renderer patches 2, 5, 6 and 7 (`VICTORY_PORT_DESCRIPTORS`, `_CBV`, `_GUARD`, `_JOURNAL`) | 48.2 ms (38.1 to 59.6) | 20.7 | 91 % |
| 27 | both, and `VICTORY_OUTPUT=1920x1080` | **39.2 ms** (37.2 to 55.0) | **25.5** | 78 % |
| 29 | as 27, the six programs converted and running (`VICTORY_SINGLE_LATCH`, on under Wine) | 38.8 ms (37.2 to 59.6) | 25.8 | 79 % |
| 30, 36 | as 29, on 2026-11-27 (runs of 240 s read over seconds 140 to 240, as all from here on) | 40.5 and 41.3 ms | 24.7, 24.2 | 80 %, 77 % |
| 33 | as 30, and renderer patch 1, its pages shown as private memory (`VICTORY_PORT_CONSTANTS=1`, `VICTORY_PORT_HOME`) | **33.4 ms** (32.6 to 41.8) | **29.9** | 80 % |
| 34 | as 30, and renderer patches 1, 2, 5, 6 and 7 | **33.3 ms** (32.5 to 38.3) | **30.0** | 82 % |
| 40 | as 34, the title let above its 30 frames a second (`VICTORY_FRAME_INTERVAL_MS=16.667`) | **31.2 ms** (27.3 to 51.8) | **32.0** | 91 % |
| 61, 69 | as 40, every title buffer's copy in the card's memory (`VICTORY_CARD_BUFFERS_MIN_KB=64`) | **27.4, 27.3 ms** | **36.6** | 95 % |
| 72, 73 | what `scripts/play-1080p.sh` sets: as 61 without patches 6 and 7, a constant faint light; and (73) the submissions joined in the world only | 27.1, 28.1 ms | 36.9, 35.6 | 95 %, 94 % |
| 55, 66 | the test tree (avatarmanz's main 014d52d merged), the five patches and above 30 (55); `play-1080p.sh`'s settings but nothing joined (66) | 35.5, 33.8 ms | 28.2, 29.6 | 96 % |

The README's figure on Windows with an RX 7900 XTX is 45 ms. What set the frame under Wine
on 2026-11-26 was what sets it there: the card (90 % busy) and the thread that submits (47 ms
a frame). With renderer patch 1 (runs 33 and 34) the frame is the title's own 33.3 ms, and
let above it (run 40) the card is the wall: 91 % of the frame with something of ours queued,
the submitting thread working 28.8 ms of the 31.2 ("Above the title's 30 frames a second").
The night of 2026-11-27 took the first scene at 1920x1080 from 40.5 ms a frame (24.7 frames
a second) to 27 or 28 (36): patch 1 made to work under Wine, the title's own limit lifted,
and the title's buffers' copies moved to the card's memory.

There were two causes, one behind the other: with either one left in, the frame is about
280 ms (runs 11 and 21). Neither was the cost of `GetWriteWatch`.

## Cause 1: every view mapped or unmapped walks a list in Wine's server

The title shows its physical pages one 64 KiB view at a time (`XMemMapPhysicalPagesScatter`
and the GPU's page-mapping copies): 2,000 to 5,500 `MapViewOfFile3` and `UnmapViewOfFile2`
a second in the first scene, with more than 50,000 views there (53,000 mappings in
`/proc/<pid>/maps`, 8 GB of shared memory).

Wine's server keeps a process's views in a linked list (`server/mapping.c`). `map_view`
walks all of it (`is_valid_view_addr` looks for an overlap), `unmap_view` walks it to the
view (`find_mapped_view`; new views are at the end). The calling thread holds ntdll's
`virtual_mutex` across the request (`virtual_map_section`, `unmap_view_of_section` in
`dlls/ntdll/unix/virtual.c`), and that lock is the one every `NtProtectVirtualMemory`,
`NtQueryVirtualMemory`, `NtGetWriteWatch` and every fault (`virtual_handle_fault`) of the
process takes too.

Measured:

- `tests/fixtures/wine-bench` (`bench1-proton.txt`): a map and unmap of one view takes 7 us
  with no other view there, 49 us with 10,000, 132 with 30,000, 253 with 60,000, 498 with
  120,000. Beside a thread that maps and unmaps, with 60,000 views there, a write fault
  opened by a vectored handler takes 195 us on another thread (2.4 alone), a protection
  change 48 us (1.5 alone), a refused `GetWriteWatch` 18 us (0.2 alone).
- In the title (run 10, `VICTORY_DSTORAGE_LOG`, seconds 70 on): 1,061 maps a second of 418 us
  and 1,017 unmaps of 319 us, 768 ms of every second in those calls on one thread.
- Runs 9 and 10, `/proc`: wineserver at 79 and 76 % of a processor (it has one thread); the
  whole process at 1.8 processors of 24; the thread that maps asleep in `read` on the
  server's reply for 31 % of the time; the submitting thread on one futex for 33 % of its
  (taken to be ntdll's lock: 0.2 % once the mapping calls were gone).
- The report lines of run 9: 176 ms a frame "asking about title memory", 171 ms waiting for
  the guards, 164 ms of texture refreshes, the submitting thread at work 253 ms a frame.

What was changed (`crates/victory-hle/src/modules/wine_map.rs`, `VICTORY_WINE_MAP=0` turns
it off): under Wine the server is not asked. Where the host would have a placeholder the
reservation is a plain one. A page is shown by mapping the section's file there with the C
library's `mmap` (`MAP_SHARED | MAP_FIXED`; the descriptor is the server's own, from ntdll's
`wine_server_handle_to_fd`: the same pages as any view of the section) and then committing
the range, which under Wine sets its books and the protection and nothing else. It is taken
away by `MEM_DECOMMIT`, which under Wine maps fresh inaccessible memory over the range.
Protection changes, queries and faults go through Wine as before. A query calls such a page
private, not mapped, so the GPU side is told where these reservations are
(`victory_gpu::title_view_space`) and takes what is committed there for a view. The title's
own `VirtualFree` of placeholders (it splits them: kind 0x8002) is done on pieces kept of
the reservation.

`mmap` is called in the C library, not as a system call of our own: Wine turns on syscall
user dispatch for every thread and lets system calls through only from the C library's
mapping; one made from our code would be taken for a Windows system call. The library is
found in this process's `/proc/<pid>/maps` (the process is found by a marker file it maps:
Wine's server opens the files, so `/proc/self` is the server) and `mmap` in its dynamic
symbols. A page of a section of our own is shown this way at the start and read, written,
protected and taken away; if any of that fails, pages are shown as views, as before.

After (run 11, same log): 1,223 maps a second of about 3 us and 1,305 unmaps of 7 us, 13 ms
of every second; wineserver at 0.2 % of a processor; "asking about title memory" 3.9 ms a
frame, texture refreshes 10.8 ms, the submitting thread at work 42 ms a frame (253 before).
The frame: 287 ms, and now the same from line to line (243 to 314; 292 to 845 before).

The xmem tests pass under Wine both ways (20 of 20). With views, and all tests of the crate
running at once, `a_title_thread_goes_on_using_the_rest_of_a_view` failed once.

## Cause 2: six pipeline workers ended, and their pipelines were waited for in every frame

With cause 1 gone the frame stood at 287 ms with the card 18 % busy and the submitting
thread at work 42 ms. The timeline (`VICTORY_TIMELINE`, run 13): of four frames two took 35
and 75 ms and two 490 and 483 ms, and in those 475 ms were one wait of 500.05 ms on a
`victory-list` thread that nobody ended: `pipeline::make::wait`, the half second a frame
that a first use waits for its host pipeline. The frame line said "6 being made" from the
scene's first second to the end of every run, and 2.0 draws a frame were dropped as "being
made".

Six of the 18 pipeline workers were gone (a dump of all threads, run 14: numbers 2, 5, 6,
8, 12 and 14 missing). With Wine's `err` channel on (run 15) six lines say why:
`virtual_setup_exception stack overflow ... (0x28020000-0x28021000-0x28220000)`, all within
6 ms, 32 s after the start, while a batch of compute pipelines is made. Wine ends a thread
whose stack has run out and says so only on that channel, which `WINEDEBUG=-all` hides;
Windows would end the process. The pipeline stays "being made" for good, every frame that
uses it waits its whole budget, and the worker is lost.

Where the stack goes: in vkd3d-proton (`d3d12core.dll`), which turns the shader into the
host's form on the calling thread. A dump taken as it happens (run 18) shows such a thread
with two code addresses of `d3d12core.dll` in the 32 KiB above its stack pointer and
nothing else. The same six programs end their worker with a stack of 64 MiB (run 16) and of
1 GiB (run 18) as with 2 MiB: it is not a matter of a larger stack. They are compute
programs `17829ac71aab4e8d`, `a1b20bc47e3c9597`, `afeea48bbb9913ad`, `e8c962358d862e3f`,
`559d9f0184e15fe3` and `32ed072b9f845048`.

What was changed (`crates/victory-gpu/src/pipeline/make.rs`, `VICTORY_PIPELINE_WATCH=0`
turns it off): under Wine a thread watches the workers. When one ends, the pipeline it was
making is given up (its draws and dispatches are dropped at once, as those of a pipeline
the host refuses), a warning names its shaders, and another worker is started in its place.
On Windows nothing is watched and nothing changes. `VICTORY_PIPELINE_STACK_MB` sets the
workers' stacks, for looking into this; unset, they are as before.

After (run 19): 47.9 ms a frame, the card 90 % busy, the process at 10 processors.

### Why the stack runs out, and the programs made to convert (`VICTORY_SINGLE_LATCH`)

Reproduced without the title or Wine (`~/Games/victory-logs/dxil-work/`, outside the
repository): vkd3d-proton 2576c0b4 has dxil-spirv 114e664e, and that commit built on Linux
ends with SIGSEGV on each of the six DXIL containers in 0.04 s, with a stack of 2 MiB, 8 MiB
or 1 GiB. The backtrace is 174,285 frames of `CFGNode::find_common_dominator` and
`CFGNode::recompute_immediate_dominator` calling each other with the same two nodes, entered
from `CFGStructurizer::flatten_subgroup_shuffles`. A build with asserts stops before, at "For
now, only support one back edge. DXIL seems to obey this."

Two things together bring it about:

- a loop that several blocks branch back to. Our lowering keeps the console's graph, so a
  console loop with two jumps back has two latches (DXC gives every loop one);
- a call of `WaveReadLaneAt` or `QuadReadLaneAt`, which makes dxil-spirv run that pass
  before its structuriser. The structuriser makes the back edges one first; the pass does not.

Of the title's 25,790 translations 624 have both: 41 compute programs (its traced shadows,
screen probes and reflections), all but one of which overflow, and 583 pixel programs, which
convert but, for 340 of 592 in the cache, to other SPIR-V than a dxil-spirv mended in that
pass gives. dxil-spirv's master (b540c8a2) converts all of them; a vkd3d-proton with it
needs none of what follows.

What was changed (`crates/victory-shader/src/emit/bitcode.rs`, `single_latches`): a program
that reads lanes gets one latch a loop before it is written, the blocks that branched back
going through it. `VICTORY_SINGLE_LATCH` (`emit/mod.rs`) says for which programs: 1 compute,
2 the others, 3 both; unset it is 3 under Wine and 0 on Windows, where the translation and
the cache's key stay as they were. With it all 25,790 convert with that dxil-spirv, and the
41 compute programs get host pipelines from the prefix's vkd3d-proton (`translate
--pipelines`). The cache keys on it: the first run under Wine translates everything again
(`scripts/play.sh --cmd translate --warm all --jobs 20` does it beforehand, 89 s).

In the title (two runs of 130 s with captures, `VICTORY_OUTPUT=1920x1080`): with
`VICTORY_SINGLE_LATCH=0` six workers end and Wine reports six stack overflows; without it
none. The mean brightness of the world's frames goes from 17.7 to 26.8 (of 255) and no frame
is black (5 of 68 were): lamps light people and the street ("How dark the picture is"). The
frame is as long as before: 38.8 ms (run 29) against 39.2 (run 27).

People other than the heroine have no head in about every other run, and that was first
laid to this change: the lamps' light shows it. It is as often so without it (below, "People
without a head"), so the switch stays on under Wine.

## The README's switches under Wine

The picture was looked at in each of these: `VICTORY_CAPTURE` saves frames as they are
presented (with `VICTORY_CAPTURE_WORLD`, every eighth of the world's), and their mean
brightness was taken (0 to 255).

- **`VICTORY_PORT_CONSTANTS=1` (renderer patch 1): a black picture, and why.** Every frame of
  the world is black (mean 0.2; 21 to 27 without it), with pages shown by `mmap` and with
  `VICTORY_WINE_MAP=0` alike. The log says the stretch of title memory was "opened as a host
  heap through a view of ours" with no complaint. Runs 22 to 24 had it on and measured 33.3 ms
  (the title's own limit) and 25.8 ms (`VICTORY_FRAME_INTERVAL_MS=16.667`) of black frames: of
  no use but to say the submitting thread needs about 24 ms a frame when the card has little
  to do.

  The cause, measured without the title (`heap-probe`, Tools; and the test
  `under_wine_a_stretch_at_home_is_opened_where_it_is_and_a_view_only_if_shared` of
  `crates/victory-gpu/src/port.rs`, which runs on the card): vkd3d-proton opens a heap on
  memory by importing it into Vulkan (`VK_EXT_external_memory_host`), and where the import
  fails it gives the heap memory of its own and answers as if it had not failed
  (`vkd3d_import_host_memory` in its `memory.c`: "Failed to import host memory, hr
  0x8007000e", a warning that `VKD3D_DEBUG=warn` shows). With RADV the import works for
  private memory (`VirtualAlloc`, write-watched or not) and fails for a view of a section. On
  a view the heap opens, a buffer is placed in it, the card reads zeros there and what it
  writes does not reach the view. The port opens its heap on a view of ours of the title's
  pages: the card read zeros for every constant of the title. (The kernel's driver takes
  memory by address only as one mapping of the process's own: "In 3 launches of 13 the
  card read zeros in patch 1's heap", below.)

  Measured there too: with a heap of 185 MB opened on private memory every submission takes
  0.05 ms longer (one small copy: 0.036 ms without, 0.083 with, whether or not it names the
  heap); and while one page of such a heap is read-only the kernel refuses every submission
  ("The CS has been rejected") and the device is lost.

  What was changed (`VICTORY_PORT_HOME=0` turns it off; `home_on` in `xmem.rs`, `HOMES` in
  `crates/victory-gpu/src/inplace.rs`, `open_at_home` in `port.rs`): under Wine, with the
  port on, the title's 32-bit graphics pages are shown as private memory at the one address
  the title maps them at (committed in the reservation, where every other page is its
  section's file; the section takes their bytes back when they are unmapped, and all of them
  for good if the title shows one at a second address). The heap is opened right there, with
  no view of ours; the guards leave that memory alone; and a stretch that is a view is
  refused where the card would read zeros, so that it is copied as before and not black. On
  Windows nothing changes. The tests pass under Wine (those of `xmem` with
  `VICTORY_PORT_CONSTANTS=1` set, and the one on the card).

  In the title (2026-11-27, at 1920x1080): the log says the stretch was "opened as a host
  heap where the title has it", `card_reads_it=Some(true)`; the picture is there (the frames
  kept of runs 33, 34 and 40: the street at night; people with their heads in 33 and 34,
  and not in 40, which is not this patch's doing: "People without a head"); no submission
  was refused in the launches with it. (In 3 of the first 13 the card read zeros in the
  heap: below, with what was changed.) The frame is the title's own 33.3 ms with patch 1
  alone (run 33: 33.4 ms where run 30 has 40.5) and with all five (run 34: 33.3 ms), the
  submitting thread working 29.0 and 26.3 ms of it (37.7 without): the 4,960 fills a frame
  "done on the card" from the host copy of that heap are 68, and four of the thread's steps
  (the title's bytes put under the card's writes, snapshots, copies in the card's memory,
  planning the fills) take 7.9 ms a frame in run 33 where they took 16.6 in run 30. Not
  looked at: unmapping (the title unmapped none of these pages in the runs), and scenes
  other than the first.
- `VICTORY_PORT_DESCRIPTORS=1`, `VICTORY_PORT_CBV=1`, `VICTORY_PORT_GUARD=1`,
  `VICTORY_PORT_JOURNAL=1`: the picture is there, and the frame is the same (48.2 ms in run
  26 against 47.9 in run 19 at 4K; 38.7 ms in run 32 against 40.5 in run 30 at 1920x1080).
  Under Wine patch 6 trebles the time all threads spend changing protections (7.7 ms a frame
  in run 30, 22.8 in run 32) and halves their waits for the guards (11.0 to 5.5 ms).
- `VICTORY_OUTPUT=1920x1080`: 39.2 ms a frame (25.5 fps), the card 78 % busy, the picture
  there (run 27). The largest gain left that was measured.
- `VICTORY_UI_PLANE_720=1` with `VICTORY_OUTPUT=1920x1080`, `1280x720` or (since 2026-12-08)
  `2560x1440`: the interface gets
  the title's second plane, laid out at 3840x2160 and brought down onto the scene by the
  compositor (`VICTORY_PLANES`, on by default). Without it the interface is drawn into the
  scene with its elements as many pixels large as at 3840x2160: twice too large at
  1920x1080 (a tip's panel runs off the bottom of the picture), three times at 1280x720.
  On an RX 7900 XT (RADV 26.3.1, Wine 11.22) over the opening, same keys, warm: 15.8 frames
  a second at 1920x1080 against 16.3 at 1280x720, both with the switch, which is inside
  what two runs of one setting differ by there. Off by default.
- `--console series-s`: `play.sh --series-s` (and `play-1080p.sh --series-s`, which then
  leaves out FSR 4, `VICTORY_OUTPUT` and `VICTORY_UI_PLANE_720`: the Series S puts out
  1920x1080 itself, two planes, drawn at 1280x720 through the title's console FSR 4). Town
  runs 850-858: Series S 50.5 fps against Series X's 50.8, 1.5 GiB less VRAM; not taken.
  Measures and the upscalers at 1280x720: [series-x-s.md](series-x-s.md).

## The intro videos go forwards and back (`VICTORY_JOIN_PARTS`)

Seen by eye first: the opening videos "go forwards and back" at a steady 30 frames a second.
Measured on 100 frames in a row as they are presented (`VICTORY_CAPTURE_FRAMES`, each
compared with the six before it, `frame-repeats.sh`): three new pictures, then the same
three again, and so on (of 65 frames 33 new and 32 the picture of three frames before).

- It was there before this work: the same with `VICTORY_WINE_MAP=0 VICTORY_PIPELINE_WATCH=0`,
  and with or without `VICTORY_OUTPUT`.
- `play.sh --safe`: every frame new. Of what the fast way adds, one at a time:
  `VICTORY_JOIN_PARTS=1`: every frame new; `VICTORY_THIN=0`, `VICTORY_UPLOAD_AHEAD=0`,
  `VICTORY_UNDER_WIDE=0`, `VICTORY_LAND_ECHO=0`, `VICTORY_SHOW_AFTER=0`,
  `VICTORY_TEXTURE_NO_WAIT=0`: as before. So it is the joining of a frame's submissions
  (the videos' frames have three, two of them joined to the one before). Why was not looked
  for. Whether Windows shows it too is not known (the launcher there sets the same 8).
- The world's frames are not touched: 81 frames in a row of the opening cutscene, joined, are
  each a new picture (but the title card's, which is one picture).
- `VICTORY_JOIN_PARTS=1` costs about 3 ms a frame in the scene: 42.3 ms (23.6 fps) in run 28
  against 39.2 (25.5) in run 27, both with `VICTORY_OUTPUT=1920x1080`.

## How dark the picture is

At night the title's people and the inside of its cars are near black here. Looked at in the
opening cutscene, the same moments of it side by side (`VICTORY_CAPTURE_WORLD`):

- This is what `docs/fork-ray-tracing.md` says of the title without its rays: what no lamp or
  sun reaches directly is black. Nothing measured says Wine makes it darker than Windows; no
  picture from Windows was at hand to compare.
- `VICTORY_AMBIENT=2` (the launcher has 0.8): no difference to the eye. The estimate is
  made from what is on screen, which is dark.
- `--rt` (`VICTORY_BVH_BUILDER=1`): no brighter in these shots, and 61 to 82 ms a frame.
- `VICTORY_AMBIENT=constant:0.3`: people, faces and the car's inside are plain to see, and the
  night looks like an overcast day. `constant:0.08`: they can be made out and it is still
  night; the lamp-lit street is duller than with the estimate. A matter of taste, between
  the two.
- The six programs that end their workers are all traces of shadow rays, by their names in
  the title's archive: `CS_TraceShadowRays_Checkerboard` (shadowmask),
  `CS_LaserLightShadowRaytracing`, and `CS_RTDistantShadowTrace32`, `...TemporalUpsample4X32`,
  `...LeakPlug32` and `...LeakPlugTemporalUpsample4X32` (rtdirectionalshadows). On Windows they
  run and, with no structures, every ray misses; here they did not run at all, and that is
  what left the lamps' light out: with them converted (`VICTORY_SINGLE_LATCH`, cause 2) the
  same moments have lit faces, people and street, brightness 17.7 -> 26.8. The heads that
  are missing in about every other run were missing before it, in the dark (next section).

### FSR 4's own exposure (issue #107): not darker here, switches kept off

lobomfz/VIctory-xmem PR #442 (TreXito, `d08a2f5`) found FSR 4 halving the shade on an RX 7800
XT under Wine at 1440p (mean grey of a porch ceiling 21.9 without FSR, 10.3 with it, 22.0 with
both switches below). Ported as two switches, **off by default**:

- `VICTORY_FSR_AUTO_EXPOSURE=0`: the host upscaler is made without its own exposure (creation
  flag `0x20`; the title asks for `0x29`, the log then says `flags=0x9`).
- `VICTORY_FSR_PRE_EXPOSURE=<x>`: the pre-exposure every dispatch tells the host, in place of
  the title's 1 (the first dispatch logs `pre_exposure` and `flags`).

Measured on 2026-12-04 with the play settings (1080p, `VICTORY_FSR_4K=native`), each setting
captured at the same moments, mean grey (0-255) by numpy, the darkest 30 % of pixels as "shade":

| Run | Scene | Setting | Mean | Shade |
|---|---|---|---|---|
| 775 | town by day (Gapfels save, frames 2048/4096/8192) | FSR 4.1.2 | 89.8 | 25.9 |
| 776 | | + `AUTO_EXPOSURE=0` | 84.8 | 22.3 |
| 777 | | + `PRE_EXPOSURE=0.25` too | 85.7 | 21.9 |
| 778 | | without FSR 4 (`FIDELITYFX_DIR` unset) | 86.5 | 24.2 |
| 779 | boat save, the interview at 98-100 s (~50 frames, bars cut) | FSR 4.1.2 | 31.6 | 2.1 |
| 780 | | + `AUTO_EXPOSURE=0` | 31.3 | 2.1 |
| 781 | | + `PRE_EXPOSURE=0.25` too | 31.5 | 2.0 |
| 782 | | without FSR 4 | 30.8 | 2.3 |
| 783 | | FSR 4.1.1, Proton's INT8 build | 30.9 | 2.0 |
| 784 | | + `AUTO_EXPOSURE=0` | 30.6 | 2.0 |
| 785 | | + `PRE_EXPOSURE=0.25` too | 30.5 | 2.0 |
| 786 | same, upscaling: `VICTORY_FSR_4K=quality` (1280x720 -> 1920x1080) | FSR 4.1.2 | 31.0 | 2.2 |
| 787 | | + `AUTO_EXPOSURE=0` | 31.1 | 2.1 |
| 788 | | + `PRE_EXPOSURE=0.25` too | 31.4 | 2.1 |
| 789 | | FSR 4.1.1, Proton's INT8 build | 31.2 | 2.0 |
| 790 | | + `AUTO_EXPOSURE=0` | 31.4 | 2.0 |
| 791 | | + `PRE_EXPOSURE=0.25` too | 30.9 | 2.0 |

In town the standing view drifts between runs (a few points either way); the interview is the
same shot, subtitle for subtitle, and its settings cannot be told apart by eye. Neither AMD's
4.1.2 nor Proton's 4.1.1 darkens the shade here, at native size or upscaling from 720p, so the
switches change nothing we can see and stay off. Not tested: an output above 1080p (xmem's was
1440p) and a night scene.

## People without a head, in about every other run

**Found and put right on 2026-11-27 ("The cause", next); what follows it is the search as
it went before, kept for what it ruled out.**

### The cause: a compute pass the title runs once was dropped

Two frames recorded in two runs at the same shot, one with the man's face (run 68) and one
without (run 75), run again without a screen (`victory replay`, docs/replay.md), and read
back step by step:

1. The draw of the face's skin is there in both (`MS_VS_PedTransformPreSkinD`, mesh
   `f841ad74ec6e7367`), at the same place of the same list. Its indirect arguments ask for
   94 groups of meshlets in the frame with a face and for 10 in the other; every other draw
   of that pass asks for the same in both.
2. The title's culling program (compute `9f017d9011377efa`) writes those counts. It keeps a
   meshlet if one of its vertices lies in the picture, and takes the vertices where the
   skinning program put them (title buffer 0xfc3be0000, the same place, +0x145100, in both
   runs).
3. The skinning program (compute `36e010b53acffd77`) has the same bone matrices, the same
   mesh and the same placing in both runs. Before the bones it takes each vertex of a face
   from what the title's face deformer (compute `970c4fbb3b017c0e`) wrote for the frame; in
   the run without a face that holds one and the same value for every vertex: the whole
   skin lies in one point.
4. The deformer's inputs are alike in both runs but for one: a table of 26,744 bytes that
   each character has (`title buffer ...+0x6878`). With a face it holds its entries; without,
   every word of it is 0xFFFFFFFF on the card, "no entry".

That table is filled once, on the card, when the character's face comes up. The layer drops
a draw or dispatch whose host pipeline is not made within half a second a frame
(`crates/victory-gpu/src/pipeline/make.rs`; "A pass the title runs only once and whose
pipeline takes longer is lost", its notes say, and passes over the screen have ten seconds
of their own for it). Under Wine no pipeline library was ever kept (below), so every run made
all of a world's pipelines at the world's first frames: with a line in the log for each
first use dropped, 709 to 772 compute programs lost theirs in each of five runs. In the
three of them with heads the face's programs were first used at the world's first frame,
for the heroine, and were made by the time the man came; in the two without (h04, h07), and
in none of the three, they and three more compute programs (`2a3522dae6b66c17`,
`512416d975ace48b`, `ebe4e53f031f5249`) were first used, and dropped, at the frame the man's
face came up, 111 to 114 frames into the world. Which of the three fills the table was not
looked for.

What was changed:

- **`VICTORY_COMPUTE_WAIT_MS`** (`compute_budget` in `pipeline/make.rs`; half a second
  under Wine, `0`: as before; on Windows as before unless set): the first use of a compute
  pass waits for its pipeline by a budget of its own, all of a frame's waits ending together,
  and its pipeline is made before the others'. In the runs below it was 10 s: no compute pass
  was dropped in any of them, and none waited a tenth of a second, vkd3d-proton's cache being
  there. With every cache empty (the layer's, vkd3d-proton's, Mesa's; runs 101 and 102, and
  UwUCammie's on pull request 440) 10 s froze the start: 95 waits of a second or more, the
  longest 10 s, some 25 s of frames of 5 s, a minute to a usual frame; half a second: none
  over 501 ms, 35 s. Faces were there in both, one run each; a pass that runs once can still
  be dropped in such a first run (798 compute first uses were, at half a second).
- **`VICTORY_LIBRARY_NULL`** (`open` in `pipeline/library.rs`; on under Wine, `0`: as
  before): an empty pipeline library is asked for with no address. vkd3d-proton refuses a
  blob of no bytes at an address that is not null, which is what an empty slice has: "no host
  pipeline library: pipelines are not kept" was in every run's log, and nothing was started
  early in the next run. With it the second run loads the library (315 kB), starts 1,776
  pipelines during loading and drops 7 first uses where the runs before dropped 400 to 630
  (runs e07 and e08).

Counted on frames kept of the shot where both raise their hands, 25 to 30 s into the world
(`VICTORY_AMBIENT=constant:0.3` to see faces by; lists `heads-1.txt` and `heads-2.txt`):

| Compute passes | The world's first frame | Runs | Without heads |
|---|---|---|---|
| dropped as before (`VICTORY_COMPUTE_WAIT_MS=0`), by turns with the next | 73 s after the launch | 5 | 2 (h04, h07) |
| waited for | 73 s | 9 | 0 |
| waited for | 33 s (Enter from second 12, where 22 runs of 45 were without) | 8 | 0 |

Of the runs of the night before whose frames show the man (runs 32 to 84, all at 73 s, none
with the wait) 6 of 18 were without heads: waiting a minute before the first Enter did not
put it right, as the table below had it from 13 runs. (Run 40, taken for whole above from its
early frames, is one of the six.)

The picture and the frame are as before with both: the frames of the world kept of a run
with them, set as run 52 was, are the same shots in the same light (mean brightness 32.9
and 33.0 over 818 and 816 frames, run 86), and the launcher's settings give 27.1 ms a frame,
37.0 frames a second (run 87; 27.1 to 28.1 before).

Not known: why the heroine's face came up at the world's first frame in some runs and not in
others; whether Windows has it in a first run, with no library yet. Draws are still dropped
while their pipeline is being made, 400 to 630 first uses in a run with no library: one that
draws once into something kept would be lost the same way (passes over the screen are not).

### The search before (2026-11-26)

In about every other run nobody but the heroine has a head: its skin is not drawn, from the
first shot of the opening cutscene that shows one (14 s after the world's first frame) to the
end of the run. Eyes, teeth, hair, glasses and caps are drawn, and the inside of the collar
and the wall behind show through; her head and everybody's arms are whole. The same command
line gave either. It was seen once lamps lit people (cause 2), and was there before: in a
near-black picture a head that is missing does not show, so every count below is of frames
brightened where they are dark (the first count, "none of 5 runs without the programs", had
taken dark runs for whole).

**What decides it is how soon after the launch the scene starts.** The title waits at a
screen that asks for the profile; from the Enter that answers it to the world's first frame
it is 21 s (the intro videos skipped, the menu, the loading), whenever it is pressed. Only
the time of the presses changed (`VICTORY_KEYS`), runs of 82 to 135 s:

| The world's first frame, after the launch | Runs | Without heads |
|---|---|---|
| 27 s (Enter from second 6; G1 to G4) | 4 | 4 |
| 33 s (from second 12, as `play.sh --start` did; every run of the next table) | 45 | 22 |
| 41 s (from second 20; H1 to H4) | 4 | 1 (H4) |
| 73 s (from second 52; Y1 to Y6, then `--start` itself, C5 to C11) | 13 | 1 (C6) |

So `play.sh --start` now presses from second 52. Who starts by hand does well to let a
minute pass before the first press. It is not all of it: C6 had no heads at 73 s, the one
run of the 13 (a monitor was switched 5 s after its launch, and Wine's `BadRROutput` is in
its log; whether that is why is not known). What it is that takes those seconds is not known. At
the profile screen the process is at rest from second 4 on: 0.1 of a processor, 0.1 MB read
a second (`busy-run.py`, run Z1, 85 s there); it opens no internet socket in its first 50 s;
the log has no line of its own between seconds 10 and 51. Nor is it known which of the
three matters, the profile's Enter, the menu's or the world's first frame: they moved
together.

Before that was found, with the world's first frame at 33 s in every run: counted in the
opening cutscene, runs of 85 to 130 s with `VICTORY_OUTPUT=1920x1080` (`capture-run.sh`; the
man's head beside the heroine's, about 1,160 frames into the world):

| What ran | Runs | Without heads |
|---|---|---|
| `CS_LaserLightShadowRaytracing` (the default under Wine since cause 2) | 26 | 14 |
| not it: `VICTORY_SINGLE_LATCH=0`, this tree, one batch (N1 to N6) | 6 | 3 (N1, N3, N5) |
| not it: `VICTORY_SINGLE_LATCH=0` earlier (L0, L4), the tree before the change (W1, W2, D3, D4), the program left out with `VICTORY_SKIP_PIPELINES` (B2) | 7 | 3 (L0, W1, D4) |
| `play.sh --safe`, the programs running (E1 to E6) | 6 | 2 (E2, E5) |

So it is not the six programs' doing, nor that of the launcher's faster ways, and
`VICTORY_SINGLE_LATCH` stays on under Wine: without it the heads are missing as often, in a
picture too dark to show it.

What `CS_LaserLightShadowRaytracing` does in that scene, from its translation and from title
memory read during four runs (`peek-run.py`, P1 to P4): the structure it is to trace (its
address in two root constants) is all zeros, the builder being off; its 48 bytes of lanes in
use are zeros; so every lane stores "nothing hit" (0x7f7fffff) in its slot of a title buffer
of 3,072 bytes at 0xd9e9c9620, 64 slots at first and up to 288 as lights come, and title
memory has them. The programs that light read that buffer (table `s0+120`); with the zeros
it held while the program never ran, no such light reached anything. The run without heads
(P4) and the three with are alike in all of it. The 64 KiB of title memory around, taken
20 s before the end, differ from run to run in some 1,100 words, 78 of them in P4 alone:
values of a scene in motion, and no buffer left at zeros in one kind only.

Looked at, runs without heads against runs with at 33 s, and not it:

- What the layer drops: the same in both (the builder's stages, 180 to 270 a frame; nothing
  "being made" past the start). Of the report lines' numbers none separates three runs from
  three (R1, F1, F2; R2, F3, F4) by half as much again.
- The title's draws and dispatches by program, in the operation lists of two frames of the
  shot (`VICTORY_CAPTURE_WORLD_ALSO=1560,1620`; F1, F2, P4 against F3, F4, P1, P2, P3): no
  set of programs is in every run of one kind and in none of the other. Whether the head's
  draw is there and draws nothing was not found out. (A frame's list is not one frame of the
  title's: its lists are recorded ahead, on several threads. Two runs against two had the
  wind's finer grid and the vehicles' plainer programs on one side only; with eight it was
  chance.)
- Copies of title memory that missed a write (`VICTORY_UPCOPY_CHECK=1`; four runs without
  heads, U1, Q2, Q5 and Q6, and one with, Q4): none stale in 28 or 29 looks at rest a run,
  350 MB compared in each. What else it says is the same in all five: of the 24 MiB at
  0xff69e0000, below the 36 MiB the skinning programs store vertices in, up to 1.4 million
  words stand on the card that are zeros on the CPU's side and in title memory, and "no
  shader was declared to write the buffer". Not looked into.
- Addresses that change from run to run: the 185 MB reservation's (0xa9c0000 to 0xb6e0000)
  and the traced structure's (0xdefea9900 to 0xdefeb0600) are spread alike in both kinds.
- Textures streamed in by the end of a run: 7.0 to 8.6 GB in both kinds.

One thing goes with it, and may be chance: where the title put that program's 48 bytes of
lanes, one of its small buffers handed out as its systems start. At the end of a 64 KiB page
(0xd9c10ffb0, 0xd9e53ffd0) in 20 of the 26 runs, 14 of them without heads; lower in the page
(0xd9e53fd20, 0xd9c7ede50) in 6, none without. Found in the first 11 runs; the 15 after them
have 2 of the lower kind. If it holds, the heads go with the order the title's systems come
up in, which the layer's speed at the start would decide.

Not known: what the title, or the layer, has not done yet in a run that starts too soon;
whether the head's draw is absent or empty; whether Windows shows it (`play.ps1 -Start`
presses as early as `play.sh --start` did).

## Above the title's 30 frames a second (2026-11-27)

Runs 30 to 79: 240 s each, read over seconds 140 to 240, the title rendering at 1920x1080,
ray tracing off. "The five patches" are renderer patches 1, 2, 5, 6 and 7. Several runs turn
one setting on and off every 8 or 10 s (`VICTORY_AB=<seconds>,<switch>,...`, which the log
sums up phase by phase; `ab-stats.py`, Tools): both sides in the same run and scene, where
two runs of the same thing lie 2 % apart (40.5 and 41.3 ms, runs 30 and 36).

### What the card says of itself

`measure.py` now writes down the card's own counters (sysfs and the process's `fdinfo`):

- Its "busy" count (`gpu_busy_percent`) reads 100 % in every run, and that is the launcher's
  doing: `VICTORY_CARD_AWAKE=1` (as `play.ps1` sets it) runs a program that counts on a
  compute queue so that the card never idles. With it off (run 39) the count is 84 % and the
  compute engine works 8 % of the time for the process, where it "works" 107 % with it; the
  graphics engine 76 % either way, which is what our own count says (77 to 80 %).
- Keeping the card awake neither costs nor gains here: 41.8 ms with it off for a whole run
  (run 39) against 40.5 and 41.3 with it on; by turns of 20 s in one run (run 38,
  `VICTORY_CARD_AWAKE=turns`, `turns-stats.py`) 40.9 ms on and 43.8 off, over 8 and 6 frame
  lines whose ranges overlap. Left on.
- The card draws 122 to 128 W at 30 to 32 frames a second, and 114 W where it is "busy" 94 %
  of a 52 ms frame (run 35, below): busy with waiting.
- The pixels are not where its time goes: with the title rendering at 1280x720 the frame is
  38.6 ms (run 37) against 40.5 and 41.3.
- The processors run at 5.3 to 5.4 GHz on every core during a run (5.66 at most): the
  frequency governor (`powersave`, `amd-pstate-epp`) is not holding anything back.

### Let above 30

(The opening animation and videos are made for 30: ticked at 60, 7 frames of 100 in a row of
the animation were the frame before again, and 58 of 100 of a video of 24 pictures a second
(run 98). `VICTORY_FRAME_INTERVAL_DRAWS=500` ticks at the title's own 33.3 ms until a frame
runs 500 draws, and again after thirty frames in a row with fewer: 98 new frames of 100 and
none twice, the world as before (run 100). `scripts/play-1080p.sh` sets it.)

With the five patches the frame was the title's own 33.3 ms (run 34). With
`VICTORY_FRAME_INTERVAL_MS=16.667` as well (run 40): 31.2 ms a frame (27.3 to 51.8), 32.0
frames a second, the picture there. The card then has something of ours queued 91 % of the
frame (its graphics engine works 84 % of the time), and the submitting thread works 28.8 ms
of the 31.2: both are close to being the wall.

### The world's speed above 30 (runs 346-347, 2026-11-30, issue #53)

Leslie-d-a/VIctory-NVIDIA-HWRT `aa41c03a` caps its launcher at 30 because "the title steps its
world by at least 1/30 s a frame, so uncapped the game ran fast (1.7x at 50 fps indoors)". In
that tree that is true: `play-foxhound.ps1` sets `VICTORY_FRAME_INTERVAL_US` (our clock only),
and only `VICTORY_FRAME_INTERVAL_MS` patches the title's rate, so its timers keep their 1/30 s
shortest step (+0x2241fd0, `crates/victory-loader/src/frame_rate.rs`). `play-1080p.sh` sets
`VICTORY_FRAME_INTERVAL_MS=16.667`: all three reads are patched in every run (the log's "3 of 3
reads of its setting patched"), the shortest step becomes 1/60 s, and our clock never begins a
frame sooner than that.

Measured: the boat mission from a copy of our save, everything else as in `play-1080p.sh`, with
`VICTORY_TIMER_LOG=1` (the title's seven timers once a second against our wall clock), seconds
100 to 240:

| Run | `VICTORY_FRAME_INTERVAL_MS` | Frame | Game time / wall time (timers 1-4, 6) | Timers 0, 5 |
|---|---|---|---|---|
| 346 | 16.667 | 24.2 ms (41.4 fps) | **1.0049** | 1.0000 |
| 347 | 33.333 | 33.8 ms (29.6 fps) | **1.0325** | 1.0000 |

So the world does not run fast above 30 here: at 16.667 it keeps to the wall clock within
0.5 %, by 20 s windows 0.993 to 1.020. At 33.333 it is 3.3 % ahead (1.021 to 1.052 by
windows): the 1/30 s floor rounds up every frame that our clock ends a little under 33.3 ms,
which is how the title behaves at its own 30 as well. FPS figures measured with 16.667, and
comparisons between the two settings, describe the game at the same speed.

### More of the title's buffers' copies in the card's memory

The host copy of a title buffer lies in the card's memory, and what shaders wrote in it is
looked for there, from a least size on (`VICTORY_CARD_BUFFERS_MIN_MB`, `_MIN_KB`): 4 MiB by
default on a card of 16 GB, 1 MiB on one of 24. Smaller copies lie in the PC's memory, and
the submitting thread snapshots and compares them: 96 MB a frame in this scene, 66 of them
in copies of 1 MiB and more. With the five patches and the title let above 30:

| Run | Least size | Frame (median) | fps | The submitting thread | Copies in the card's memory |
|---|---|---|---|---|---|
| 40, 50, 53 | 4 MiB (the default here) | 31.2, 31.5, 30.8 ms | 32.0 | 28.8 to 29.3 ms | 46, 655 MB |
| 51, 60 | 1 MiB (`VICTORY_CARD_BUFFERS_MIN_MB=1`) | 28.8, 28.5 ms | 35.0 | 24.0, 24.1 ms | 91, 733 MB |
| 61, 69 | 64 KiB, every title buffer (`VICTORY_CARD_BUFFERS_MIN_KB=64`) | 27.4, 27.3 ms | 36.6 | 23.6, 23.5 ms | 3,481, 972 MB |

The process holds 13.0 to 13.2 GiB of the card's 16 either way. The card has something of
ours queued 95 % of the frame with it (89 to 91 % without) and draws 131 to 134 W.

### The waits around our clamps of indirect arguments (`VICTORY_CLAMP_SYNC`)

avatarmanz's main (014d52d) clamps every indirect execution whose arguments lie in patch 1's
in-place memory alone, right before it runs (`VICTORY_PORT_CONSTANTS_ORDER`, for palms and
lights that came and went): 1,360 clamps alone a frame in this scene, 2 to 5 ms on Windows by
its README. Under Wine, in the test tree (main merged with this branch) with the five patches:
51.9 ms a frame (run 35) where this branch, without that order, has 33.3 (run 34); the
submitting thread stood waiting for the card 18.6 ms a frame, the card "busy" 94 % and
drawing less power than in run 34.

Read in the sources, then measured:

- A clamp is a dispatch of ours between two waits for every earlier shader write (a UAV
  barrier of no resource), and it moves its scratch buffer to unordered access and back.
  vkd3d-proton makes of each of the four a barrier whose source is every shader stage of
  the queue (`command.c`), and RADV of such a barrier a wait for all pixel work before it,
  taken at the front of its command processor where what follows reads indirect arguments
  (`radv_stage_flush`, `radv_dst_stage_to_acquire_point`, Mesa 26.3.1): the card runs empty
  twice a clamp. The log counts those waits: 170 clamps a frame on this branch, 1,480 with
  the order, and 800 more a frame for the title's own barrier groups.
- `VICTORY_CLAMP_SYNC` (Wine only, on there; `=0`: as on Windows; `narrow` in
  `crates/victory-gpu/src/indirect.rs`): the clamp's two waits are recorded as barriers of
  the newer kind (`ID3D12GraphicsCommandList7::Barrier`) that name what they wait for: the
  compute passes before the clamp and the execution that last read the scratch buffer, then
  the clamp's own dispatch. By turns in one run of the test tree with the order on (run 43,
  phases of 8 s from second 145 on): 34.0, 35.0, 40.4, 39.2, 32.6 and 35.1 ms with it, 48.3,
  57.5, 73.5, 46.0, 59.4 and 56.4 without (medians 34.0 and 56.4). No submission refused.
  Each clamp at a place of its own in the scratch buffer, so that it waits for no execution
  at all, gained nothing more (the same run) and was taken out again.
- On this branch, with its 170 clamps a frame and its batches, the same switch changes
  nothing that can be measured (run 41, by turns: 30.1 ms with, 30.2 without).
- Whole runs with it: the test tree with the order 35.5 ms a frame (run 55, 28.2 frames a
  second), this branch 30.8 (run 53): the order's clamps cost 4 to 5 ms here, as on Windows.
- The picture: some 800 frames of the world kept of a run of each tree with it (runs 52 and 54,
  every eighth frame of the opening cutscene; `sbs-52-54-a.png` and `-b.png` beside the
  logs) are whole: people with their heads, the street and its lamps, palms, cars. The two
  runs are not at the same moments frame for frame, and what the order is for (palms and
  lights that come and go for a few frames, in another scene) was not looked for.

### The title's own barrier groups cost nothing here

The host records a wait for every earlier shader write for each call of the title's
barrier groups, 800 a frame: the same kind of wait as around the clamps. Counted in the
first scene (`VICTORY_BARRIER_GROUPS_LOG=1`, diagnostics, run 50: the groups read as the
PC's structures): four barriers a call; a fifth of the calls name no barrier that follows
unordered access; one in twenty-five waits for compute passes by name; the rest name every
shader stage on both sides, as the title does throughout. Tried under Wine: no wait for the
first kind, a wait for compute alone for the second, and for the rest too where no draw of
the list since its last full wait has a shader that can store to a buffer or a texture.
Four calls in five were recorded lighter that way, and the frame was the same in both trees
(by turns in one run: 30.1 ms with, 30.2 without on this branch, run 53; 33.5 and 32.5 in
the test tree, run 55). These waits fall where the card has to finish anyway; the clamps'
fell between draws. The change was taken out again; the count stays.

### In 3 launches of 13 the card read zeros in patch 1's heap

Runs 42, 44 and 49 ran at 2 frames a second (500 ms a frame, 7 GB of title memory copied in
every one of them). In all three the port had opened its heap on the pages at home and the
card read zeros there, so the stretch was refused, as it should be ("the card reads zeros
in the heap the host opened on the title's pages" in the log, 0.4 s after the pages were
shown); the ten other launches with patch 1 of that night read the title's bytes.

The cause, read in the kernel's source and then measured without the title:

- The kernel's side of a heap opened on memory (amdgpu's `amdgpu_ttm_tt_get_user_pages`)
  takes the memory only if one mapping of the process's own holds all of it: it answers
  `-EPERM` if the mapping at the first byte is a file's, or ends before the range does. The
  first is why a view of a section never worked ("a black picture, and why", above). The
  second is why private memory worked only most of the time: the title maps this heap in
  five pieces, the runtime committed each as it came, and the kernel keeps pieces apart
  that were written to before what lies between them was committed (each has books of its
  own from its first write on). The title's threads write as soon as a piece is there.
- `heap-probe.sh repeat` (Tools; `heap-probe-pieces.txt` beside the logs): 185 MB reserved,
  committed in the title's five pieces and order, each written to before the next: the card
  reads zeros in 44 tries of 44, vkd3d-proton saying "Failed to import host memory" where
  it is asked to (`VKD3D_DEBUG=warn`). Committed in one call: the bytes, 12 of 12. The whole
  stretch committed in one call and then the five pieces as before, four threads writing
  all over it meanwhile: the bytes, 16 of 16.
- That is also what a read-only page in such a heap does (above): a protection change
  cuts the mapping in two, and the kernel asks again at every submission. (Not measured
  apart from the protection itself.)

Changed:

- `whole_home` in `crates/victory-hle/src/modules/xmem.rs`: before a section's first piece
  is shown at home, all of its stretch is made one mapping (one `mmap` of the host's, then
  committed). The pieces the title has not mapped yet can be read and written from then on,
  where they were out of reach.
- `open_at_home` in `crates/victory-gpu/src/port.rs`: if the card reads zeros all the same,
  the heap is let go and opened again, four times at most, and then the stretch is given up
  for good: copied as before, its pages guarded as views are (`home_given_up` in
  `inplace.rs`). Before, nothing could say what the title had written in pages the guards
  left alone, and every copy of them was taken whole at every refresh.
  `VICTORY_PORT_HOME_FAIL=1` (diagnostics) has every try read zeros, to see what a stretch
  given up costs: 39.4 ms a frame (run 58), what the scene takes without patch 1.

In the ten launches with the change that were not made to fail or to record (runs 52 to 57
and 60 to 63) the heap was opened at the first try and the card read the title's bytes.

### Where the processors' time goes now (`VICTORY_PROFILE`, run 63)

With patches 1, 2, 5, 6 and 7, copies of 1 MiB and more in the card's memory and the title
let above 30 (29.1 ms a frame while sampled every 5 ms; `profile-sym.py`, Tools), by where
each thread stood when it was looked at:

- The submitting thread: parked 27 % of the time (`NtWaitForAlertByThreadId`: waiting for
  its helpers or for work), 28 % in our code with no function over 3.3 %, 8.6 % in
  `NtGetWriteWatch`, 4.2 % in `NtQueryInformationThread` (the diagnostics' `GetThreadTimes`
  twice a submission, `copystat::submission_begins` and `_ends`: a call to Wine's server
  each; not there in a build without diagnostics), 3 % in `NtProtectVirtualMemory`.
- The eight threads that translate list calls: parked 41 % each, 40 % in our code, 8 % in
  vkd3d-proton, 4 % in Wine's Vulkan thunks.
- The title's thread that presents: 73 % in two waits, 20 % in the title's code.

No thread is the wall: the card is (95 % of the frame with something of ours queued).

### What the card's time is made of (`VICTORY_GPU_TIMING=1`, run 67)

Each list sent and waited for on its own (127 ms a frame that way; patches 1, 2 and 5, every
title buffer's copy in the card's memory): of the 65.7 ms a frame the card then takes for
312 lists, the title's 218 lists take 49.5, our 63 preludes (what changed in the title's
buffers sent up to their copies) 9.7, and our 31 lists of compares (what shaders wrote in
those copies, looked for on the card) 6.5. A quarter of the card's time is ours, in the
passes that stand for the snapshots and compares the processor did before. A list takes
83 microseconds at the least from its sending to its signal.

### The frame recorder under Wine (`VICTORY_RECORD`)

It faulted at the first submission (runs 47, 48 and 59: a read of 0x2b20 in d3d12core, from
`replay::record::execute`). The recorder gives each list a method table of its own, and
vkd3d-proton knows a list of its own by its table: `d3d12_command_list_from_iface` answers
null for another, and `ExecuteCommandLists` read through that. Under Wine the lists now go
to the host under their own tables and get their shims back after
(`crates/victory-gpu/src/replay/record.rs`). Run 68: a frame of the world captured at
second 200 (77 submissions, 375 lists, 71,442 resources, 6.8 GB of the card's memory;
8.5 GB on disk in `rec/fast`), the title standing still 8 s and going on after. Its notes
say what a replay will miss: the 686 waits of the newer kind around the clamps
(`VICTORY_CLAMP_SYNC`; the recorder does not record that call), so a capture meant to be
replayed is better made with `VICTORY_CLAMP_SYNC=0`.

### The captured frame run again (`victory replay`, without the title)

`replay.sh` and `replay-set.sh` (Tools) run a capture again under Wine in a headless
gamescope, in four seconds a try, with loops that agree to a tenth of a millisecond. The
frame of run 75 (patches 1, 2 and 5, every title buffer's copy in the card's memory, the
clamps' waits as on Windows; 74 submissions, 340 lists; `rec/legacy`, outputs in
`replay-legacy.*.txt` beside the logs):

- Sent without a wait between submissions it takes the card 25.0 ms (the run it is from has
  27 to 28 ms a frame): the card is the wall, and this is how far the frame is from it.
- By kind of command (`--timing detailed`; shares of the list, as draws overlap): the
  title's 1,540 dispatches 6.2 ms and 1,053 indirect ones 2.8, its 2,233 indirect mesh
  draws 3.0, 535 draws 2.6, 2,225 barriers 2.3; ours: 590 compare passes over copies in the
  card's memory 1.7, 181 argument clamps 1.3, 207 copies from the PC's memory 1.1. No
  pipeline of the title's takes more than 0.5 ms; 30 of them together 5.
- All buffers in the PC's memory (`--buffers sysmem`): 65.5 ms. Where the buffers lie is what
  the card's time hangs on. Moving what is left in the PC's memory to the card
  (`--buffers vram`, all, or only those under 64 KiB) makes it slower, 27.4 to 38.8 ms, with
  13.7 of the card's 15.4 GB in use: there is no room for more on a 16 GB card.
- Left out or changed: our hash and compare passes -0.6 ms (`--skip-hash-passes`); every
  unordered-access barrier -1.1 ms (`--no-barriers`); barrier calls joined, nothing
  (`--merge-barriers`); one submission of all the lists -1.2 ms (`--one-submit`); a wait of
  half a millisecond after each submission 62.6 ms, and 58.9 with the card kept awake
  (`--pace 0.5`, `--awake`).
- The driver's and vkd3d-proton's options, each within 0.5 ms of the 25.0: `RADV_PERFTEST=`
  `cswave32`, `pswave32`, `gewave32`; `RADV_DEBUG=` `nohiz`, `nodcc`, `nonggc`, `nobinning`;
  `VKD3D_CONFIG=` `no_upload_hvv`, `memory_allocator_skip_clear`.
- `--skip-clamps` does not run on this capture ("clamp capture has no completed scratch
  transition in its command list").

### The unit tests under Wine after these changes

In a headless gamescope (the card is needed, no screen): the `xmem` tests of `victory-hle`,
18 of 18 with `VICTORY_PORT_CONSTANTS=1` and without, the one of pages at home now mapping
its pieces with writes in between and asking the host's own list of mappings whether the
stretch is one. Of `victory-gpu`'s 468, the same seven fail at this branch's last commit
(70cf2c8) and with these changes: three of `watch` (holes and mappings between askers),
`descriptor::host` (views made beside the heap), `host::stamps` (a submission's times),
`pipeline::library` (a rejected blob) and `timeline::report` (who ended a wait); and
`indirect`'s wide dispatches (over 65,535 groups) fails or passes from one run to the next,
before as after. None was looked into.

### Other things by turns, on this branch with the five patches

- `VICTORY_JOIN_BARRIERS` (off by default): 30.9 ms with, 31.1 without (run 45).
- Renderer patches 6 and 7 (with 1, 2 and 5 on; three phases of 8 s each): neither
  30.7 ms, patch 7 alone 30.7, patch 6 alone 31.8, both 32.7 (run 56); and with every title
  buffer's copy in the card's memory 24.5, 25.9, 26.4 and 27.8 (run 71), while the scene's
  own load moves the frame by 5 ms: nothing gained by either under Wine, where patch 6
  trebles the protection changes (above). `play-1080p.sh` has 1, 2 and 5.
- A frame's submissions joined by eights or not (`VICTORY_JOIN_PARTS`, five phases of 10 s
  each side): with copies of 4 MiB and more in the card's memory 31.2 ms joined, 31.7 not
  (run 62); with every title buffer's copy there 25.9 ms joined, 28.7 not (run 70), and whole
  runs not joined 30.9 and 30.2 ms where joined ones have 27.4 and 27.3 (runs 64, 65, 61, 69):
  unjoined, the submitting thread flushes its refreshes 61 times a frame where it does 35
  times joined, and works 30 ms where it works 24. Joined, the intro videos show three new
  pictures and then the same three again ("The intro videos go forwards and back").
  `VICTORY_JOIN_PARTS_DRAWS=<n>` (`join_from_draws` in `crates/victory-gpu/src/host.rs`,
  unset by default) joins only after a frame that ran `n` draws or more: the videos' and
  the menus' frames, of a dozen draws, go part by part, and the world's joined. With 500
  (run 73) against joined throughout (run 72), 95 frames in a row of the intro videos at two
  moments, each set beside the six before it (`frame-repeats.sh`): joined throughout, 42 of
  the first 95 are the picture of three or four frames before, and 9 of the second 95 that
  of five before; with the switch none of the first 95 and one of the second. The world's
  frame is 28.1 ms with it and 27.1 without, the submitting thread working 23.4 and
  23.6 ms.
- The submitting thread alone on one core (its two processors, every other thread of the
  process kept off them; `pin-turns.sh`, Tools; run 57, five phases of 10 s each side):
  29.8 ms with, 30.4 without, the means the same (31.4): nothing.

## FSR 3.1 and 4 through AMD's PC library (the test tree, 2026-11-27)

avatarmanz's main has a profile that hands the title's upscaling to AMD's PC library
(`VICTORY_FSR_4K=quality|balanced|performance`, `VICTORY_FIDELITYFX_DIR`): 3840x2160 put out
from a smaller picture. It is not on this branch; tried in the test tree (main 014d52d
merged), with what this PC had already:

- `amd_fidelityfx_upscaler_dx12.dll`, signed, from another game's folder; Proton
  Experimental's `amdxc64.dll` (in the prefix since it was made) and its
  `contrib/amdxcffx64.dll`, copied into the prefix's `system32` as Proton does for its own.
- The bridge asks for version 4.1.2 and nothing else; here the library offers "4.1.1 *,
  3.1.5, 2.3.4" (Proton's `amdxc64` logs "Device supported" for this card and "Replaced FSR3
  with FSR4!"), and the title ended at once (runs 76 and 77). `VICTORY_FSR_VERSION=<version>`
  (`wanted_version` in `crates/victory-hle/src/modules/fidelityfx.rs`; in the test tree only,
  not committed) asks for another.
- 3840x2160 from 1920x1080 (`performance`), patches 1, 2 and 5, the title let above 30:
  FSR 3.1.5 43.5 ms a frame (run 78, 23.0 frames a second); FSR 4.1.1 with
  `DXIL_SPIRV_CONFIG=wmma_rdna3_workaround` (vkd3d-proton's, for this generation of cards,
  which has not the matrix instructions FSR 4 is made for) 47.4 ms (run 79, 21.1) and 56.1
  (run 80, with frames kept). The log has "upscaler context on the host provider=4.1.1" and
  the title's dispatches recorded; the frames of the world kept of run 80 are whole pictures
  (`sheet-80-fsr4.png` beside the logs). No submission refused, no hang, in three launches.
- On a monitor of 1920x1080 this gains no frame: the picture is made at 1920x1080 where
  `VICTORY_OUTPUT=1920x1080` makes it at 1280x720, and put out at four times the monitor's
  pixels.
- Putting out 1920x1080 (the test tree only, not committed; the changes are kept as
  `patches/fsr-output-and-version.patch` beside the logs): with a profile `VICTORY_OUTPUT`
  is applied as without one, the picture made at the preset's share of it, and a preset
  `native` makes it at the output's own size. The launcher's settings, main's order of
  clamps off as on this branch (`VICTORY_PORT_CONSTANTS_ORDER=0`), runs 81 to 85:

  | Upscaler | Picture made at | Frame (median) | fps |
  |---|---|---|---|
  | the title's own | 1280x720 | 27.3 ms | 36.6 |
  | FSR 4.1.1 `quality` | 1280x720 | 27.7 ms | 36.1 |
  | FSR 3.1.5 `quality` | 1280x720 | 27.6 ms | 36.2 |
  | FSR 4.1.1 `performance` | 960x540 | 26.3 ms | 38.0 |
  | FSR 4.1.1 `native` | 1920x1080 | 32.8 ms | 30.5 |

  All five ran to their end. Whether FSR 4's picture is better than the title's own or
  than 3.1's was not judged; in the one frame looked at of `performance` the heroine's face
  is white, which was not looked into.

## What the calls cost under Proton's Wine

`tests/fixtures/wine-bench`, microseconds a call, one thread and eight at once (each on
memory of its own):

| Call | 1 thread | 8 threads |
|---|---|---|
| `GetWriteWatch` with reset, 64 KiB, nothing written | 0.37 | 4.4 |
| `GetWriteWatch` with reset, 64 MiB, nothing written | 5.6 | 21 |
| `GetWriteWatch` with reset, 64 MiB, 256 pages written | 9.5 | 86 |
| first write to a write-watched page after a reset | 0.18 | 0.33 |
| `GetWriteWatch` of a view (refused) | 0.20 | 0.90 |
| `VirtualQuery` of a view | 2.8 | 12 |
| `VirtualProtect` of 64 KiB, read-only and back (the two) | 3.0 | 33 |
| a write to a read-only block, opened by a vectored handler | 2.4 | 44 |
| `MapViewOfFile3` into a placeholder and `UnmapViewOfFile2` (the two), few views | 7.5 | 77 |

Asking about 1 GiB with all of it written takes 2.1 ms, with nothing written 0.09 ms.
Proton's write watch is the kernel's (userfaultfd with `UFFD_FEATURE_WP_ASYNC`, and
`PAGEMAP_SCAN`): a call is cheap. Every call takes the one lock and masks signals around
it, so eight threads go one at a time (9 to 18 times the cost of one). That is true of the
title's frame too, and was not what made it slow: it became so when one thread held the
lock for a third of a millisecond at a time, 2,000 times a second.

## Measured and not the cause

- The implementation of `GetWriteWatch`: Arch's Wine (run 4, write watch by faults) and
  Proton's (run 7, the kernel's) gave the same frames, and under Proton's a call costs
  microseconds (the table above). The 1 to 25 ms "askings" of run 7 fit waits for the lock
  behind the mapping calls: in run 11 the askings of a frame take 3.9 ms in all. Arch's
  Wine was not run again.
- A larger stack for the pipeline workers (above).
- `VICTORY_CARD_AWAKE`, MangoHud, the swap: not looked at; none of them showed in what was
  measured (no swap in use by the process in any run: `VmSwap 0.0 GB`).

## What is not known, and what is next

1. People without a head: found and put right ("The cause: a compute pass the title runs
   once was dropped"). Left of it: draws dropped while their pipeline is being made could
   lose a pass that draws once the same way; whether a first run on Windows has it.
   (`--start` presses from second 12 again.)
2. The card hung in run C11, 31 s into the world, with nothing set but the output size, the
   ambient constant and the monitor: `amdgpu: ring gfx_0.0.0 timeout` naming the title's
   `vkd3d_queue` thread, "Illegal opcode in command stream", and the ring's reset failed
   (kernel log, 2026-11-26 21:03:53). The desktop went with it: gnome-shell lost its context
   and ended the session. Once in some 110 runs of that day, and not once in the 50 launches
   of the night after; not looked into. Whoever runs batches on a desktop in use should know.
3. Wine's server could keep views in a tree; that is theirs to change. With it, the
   Windows way would do under Wine as well.
4. The frame's "0.0 on the GPU": not looked at. "The card about 90 % busy" is our own
   count of the time something of ours is queued on it.
5. `VICTORY_PROFILE` and `VICTORY_STACKS` under Wine: unwinding another thread's stack
   faults in Wine's `RtlVirtualUnwind` (run 12 ended the title as the profile began). Under
   Wine they now give the thread's instruction and the words of its stack that point into
   images, nearest first: enough to see where a thread is, not a true chain of callers.
6. Renderer patch 1 with its pages shown as private memory ("The README's switches under
   Wine") ran in the first scene only. Not seen yet: the title unmapping or mapping again
   pages of that heap (the heap opened on them would outlive them), and whether anything
   makes a page of it read-only in another scene (the device would be lost: "The CS has been
   rejected" in the log; none in the runs so far).
7. The picture against Windows: the frames looked at are whole pictures (the title cards, the
   street at night with its lamps, cars and people, subtitles). People away from lamps are
   near black; whether that is the README's known darkness or more than it was not compared.
8. Renderer patch 1 on this branch has not what main added for it
   (`VICTORY_PORT_CONSTANTS_ORDER`): by main's README, palms and trees drop out for a few
   frames and lamp-lit rooms swing between dark and bright without it. Not looked for here
   (the first scene's frames are whole). It comes with the merge of main, at 4 to 5 ms a
   frame with `VICTORY_CLAMP_SYNC` ("The waits around our clamps").
9. The card is the wall at 25 ms a frame, and its time is the title's own four thousand
   small dispatches and draws, none over half a millisecond ("The captured frame run
   again"); ours is a sixth of it (compares of copies in the card's memory, clamps, copies
   from the PC's memory). Nothing found that makes it shorter by a setting: not the pixels,
   not the driver's options, not the barriers. Next there: fewer and wider compare passes;
   what the 1,540 dispatches are; a card with room for every buffer.
10. Everything of 2026-11-27 was measured in the title's first scene, a cutscene at night.
    Not in play, not by day, not in traffic.

11. Lips did not move when people spoke: the heroine's mouth was shut in 21 frames in a row
    of three of her lines, eyes and head moving (run h02). In the frame recorded in run 68 the
    face deformer's shared input (`title buffer 0xda62c8580+0x104000`, 1 MiB) was all zeros on
    the card and in the copy of title memory, and nothing wrote it in the frame. Not the
    heads' cause (there the card and title memory differed).

    Put right on 2026-11-27 with three changes of others, taken together from
    bordersky/victory-linux (its tree at 2294b83 against avatarmanz main 9576c45, the
    translator's and the descriptors' files only): avatarmanz pull request 114 (secure-silicon:
    d16 accesses ask for the kind of a view in a table too), fxceless/victory-fork pull
    request 927 (tippythetaidum: halves moved through a 16-bit buffer view keep their bits),
    and the raw typed loads (`VICTORY_RAW_TYPED_LOADS`, on; `0` off). With them the lips follow
    the lines and close between them, and eyes blink (run 117, one run of 100 s, the frames
    of three lines looked at); the frame is as long as before, 28.9 ms against 28.8 over the
    same stretch (runs 117 and 108). The translations change (`TRANSLATOR_VERSION`, the shader
    cache's format): every shader is translated again at the first start, or with
    `scripts/play.sh --cmd translate --warm all`.

    What was tried before, each one run, on this card (RX 7900 GRE, RADV 26.3.1):
    - pull request 114 alone: faces deform, mouths wide open and the same in every frame
      (run 103); with avatarmanz pull request 329's shader commit as well: mouths change but
      stay agape, with specks by the nose (run 104).
    - with those two: d16 typed loads and stores of an integer view through a handle of
      integers (run 105), every shader translated for waves of 32 (`VICTORY_HOST_WAVE=32`,
      run 106), none of the float shortcuts for RDNA (`VICTORY_RDNA_FLOAT=0`, run 108): the
      same picture each time.
    - not the driver's compiler: a recorded frame's network replayed with RADV's ACO and with
      its LLVM backend (`RADV_DEBUG=llvm`) gives the same result word for word.
12. `VICTORY_WC_NO_BACK=1` (Belobug/VIctory-Belobug-AMD pull request 477, by
    icecreammule277-dot; its seven commits picked onto this branch): what shaders write into
    title memory the title asked for as write-combined stays on the card. On this branch, the
    launcher's other settings, 200 s read from second 100, one run each: 38.0 ms a frame
    without (run 130), 33.8 with (run 131), the submitting thread working 33.5 and 27.0 ms
    of them. On the Linux branch alone (before main was merged in), 200 s read from second
    100, no frames kept: 25.1 ms a frame without (run 94, 39.8 frames a second), 22.6 with
    (run 95, 44.3), the submitting thread working 22.4 and 17.6 ms of them. The frames of the
    world kept of the run with it are whole pictures, faces too. `scripts/play-1080p.sh` sets
    it. The first scene alone.

    A separate RX 7900 XT test on Wine 11.22, RADV 26.3.1 and vkd3d-proton
    `71cae091b06571e` used the merged `4f317404` release, Series X at native
    1280×720 and warm graphics caches. It alternated the settings, with the
    enabled runs in the middle. From 60 to 150 seconds after the first present,
    the two runs without it accepted 16.61 and 17.13 presents/s. With it they
    accepted 18.39 and 18.94 presents/s. Time in frame gaps above 100 ms fell
    from 3.3–3.5 s to 2.0–2.4 s. A separate visual pass at 1080p showed facial
    skin and complete scenery in the sampled opening frames. These timings
    cover the warm opening on this setup. The cold first-boot result remains open.

13. Where the submitting thread's time goes, and `VICTORY_CARD_TOUCHED=1`. The card is not
    what holds the frame back any more: its core runs at 2,460 MHz and it draws 127 to 133 W
    of the 220 it may (runs 119 to 128), while the submitting thread works most of the
    frame. Sampled every 5 ms (`VICTORY_PROFILE`, run 123, on the branch without main) that
    thread is parked 35 % of the time (waiting for its helpers or for work), 8.6 % in
    `NtGetWriteWatch`, 4.2 % in the diagnostics' `GetThreadTimes`, and 6.9 % in one function
    of ours: `shadow::card_dirty`, which at every submission, 28 a frame, asked each of the
    3,450 copies in the card's memory whether it had changed, where some 130 had.
    `VICTORY_CARD_TOUCHED=1` asks only the copies that were marked as changed. By turns of
    10 s in one run (run 124, the branch without main): the thread's time for these copies
    2.60 -> 1.30 ms a frame, its work 23.7 -> 22.6 ms; the frame 27.2 -> 26.0 ms (median of
    five phases' medians each side), within what the scene moves it by from one phase to the
    next, so the frame's gain is not shown, the thread's is. The picture as before.
    `scripts/play-1080p.sh` sets it. Unset, every copy is asked as before.

    Tried the same day and not kept, each a run or two: the Series S profile (27.9 ms
    against 28.2, and blocks of pixels on faces and arms); two presents in the line
    (`VICTORY_SUBMIT_FRAMES=2`: the title's wait at presents 10.5 -> 0.0 ms, the frame no
    shorter); joined parts sent to the queue in one call (26.1 against 25.8 ms). A thread's
    priority asked above normal changes nothing here: every thread of the process has nice
    0, the submitting one too, since the process may not raise one (`Max nice priority 0`).
14. This branch (the Linux branch merged with main) against the Linux branch alone, the same
    settings, in turn, 200 s each and no frames kept (runs 133 to 136): 31.1 and 27.0 ms a
    frame here, 26.6 and 27.9 there; the submitting thread working 22.2 and 19.1 ms here,
    20.5 and 20.6 there. No difference is shown: this branch's two runs lie 4 ms apart.
    (A first version of this item said this branch was 6 ms slower. That compared runs that
    kept every eighth frame of the world as a picture, `VICTORY_CAPTURE_WORLD=1`, with runs
    that did not: keeping them costs several ms a frame, 33.8 ms with against 27.0 to 31.1
    without on this branch. The figures of item 12 are both from runs that kept them, so
    their difference stands and their level is some ms too high.)

15. FSR 4 at the output's own size, as anti-aliasing (`VICTORY_FSR_4K=native`, avatarmanz
    pull request 444's output size, the PC upscaler from AMD's signed
    `amd_fidelityfx_upscaler_dx12.dll` with Proton's `amdxc64.dll` and `amdxcffx64.dll`,
    `VICTORY_FSR_VERSION=4.1.1`, `DXIL_SPIRV_CONFIG=wmma_rdna3_workaround`). The launcher's
    settings with main's order of clamps off, 200 s each, in turn, no frames kept (runs 137
    to 142):

    | Upscaler | Picture made at | Frame (median) | Card |
    |---|---|---|---|
    | the title's own | 1280x720 | 25.2 and 27.9 ms | 140 W, 82 % busy |
    | FSR 4.1.1 `quality` | 1280x720 | 25.4 and 26.1 ms | 144 W, 85 % |
    | FSR 4.1.1 `native` | 1920x1080 | 27.0 and 26.7 ms | 169 W, 96 % |

    The card takes the extra work in the room it had; the submitting thread, which sets the
    pace, works as before. Whole-size pictures of the same shot of the police check (runs 143
    to 145, `frame-3322`, `-3321` and `-3191`): face, glasses and collar are sharp with
    `native` and soft with the title's upscaler, `quality` between them (`sheets/fsr/` beside
    the logs). `scripts/play-1080p.sh` uses `native` when it finds the DLL (`FIDELITYFX_DIR`,
    by default `~/.local/share/victory/fidelityfx`, a copy from a game that ships FSR 4:
    Forza Horizon 6's Steam folder until 2026-11-30, when that game left the disk;
    `FIDELITYFX_DIR=none` for the title's upscaler). Not provided to FSR: the exposure, reactive and transparency
    masks (others reported noise on particles from that; not looked at here).

    What the title hands FSR (a test build logging each dispatch, run 148): the reactive and
    transparency slots are empty and exposure is automatic (creation flags 0x29) on the
    title's side, not dropped by the bridge; the jitter moves from frame to frame in a short
    cycle, as FSR wants it.

## Others' fixes measured here (2026-11-27 and 28)

Each candidate was tried on top of what had been kept before it, in turn with what it was
tried against: two runs each side of 200 s read from second 100, `play-1080p.sh`'s settings,
no frames kept, then one run with every eighth frame of the world kept to look at the
picture (`side-by-side.sh` at the same moments, `brightness.py`). Runs of the same thing lie
1 to 2 ms apart, so a difference under that is read as none. The first scene is a cutscene:
none of these changed what it shows.

Kept (this branch has them, one commit each, with their source in the message):

| Fix | Source | Runs | Frame with / without |
|---|---|---|---|
| The fork's pull requests 21 to 27 | UwUCammie | 152-157, 175-179 | 33.7/32.8 against 32.3/32.1 ms (21 to 25 with NVIDIA 223, 225) |
| Split submissions keep their dynamic descriptors; formats 189-191; no BC MSAA layout | trustno1-coder/VIctory-NVIDIA 223, 225, 386 | as above | |
| Clean write-watch shards and heap-pass self-requeues skipped | anoyarou b109dc2 (from maren-halv/VIctory-Fast) | 160-163 | the submitting thread 25.6/26.5 against 26.9/27.6 ms |
| Texture pool pieces used again once the card is done with them | after Hasusmogus/cool_fox f97fdade | 169-174 | frame the same; textures that waited for memory shown 8.2/8.5 s late against 9.4/8.5 |
| memcpy and memmove of our own under Wine | anoyarou 33ca7a1 | 185-188 | 31.7/34.1 against 32.9/34.8 ms |
| x86-64-v3 build | VIctory-NVIDIA 603 (part a) | 200-203 | 32.3/32.2 against 33.5/31.7 ms |
| Land before remap; cache key race; zero only holes; timestamp slots; RVAs past 4 GiB | VIctory-NVIDIA 631, 632, 2cffd2d, 202d285; Raptorbk45 a82b0d4 | 205-212 | the same |
| Card-step constant buffers learnt and checked, **off** (`VICTORY_CARD_STEPS_LEARN=1`) | Raptorbk45 4f7d65c (from SlaktarnVI); PR #76 (our copies and the flights left out, pages forgotten) | 205-211; 449-452 (issue #78) | before #76, on: 40.7 against 33.2 ms. After #76, in-run A/B: town +0.47 ± 0.63 and +0.39 ± 0.36 ms (submitting thread +0.55 and +0.58 ms), boat +1.5 ± 1.6 and -1.5 ± 1.8 ms (noise). Some 90 fills a frame compared; every one that differed was our copies or the flights; 9 pages learned in one burst in town, 1-30 at the boat, and no fill was ever found written in a wait. Nothing to show it catches a late write, a small cost: stays off |

The copy of our own is the one that matters: `victory.exe` imports `memcpy` and `memmove`
from `VCRUNTIME140`, which Proton's `vcruntime140.dll` forwards to `ntdll`, and `ntdll`'s
copy goes a byte at a time: `RtlMoveMemory` 195-205 us a MiB, `ucrtbase`'s `memmove` 6.4,
and `HeapReAlloc` moving a block of 1 MiB 285 us (a small benchmark under Proton
Experimental). Bypassing only `HeapReAlloc` gained nothing (runs 180-183).

Tried and left out: Vice-Tay 357, heap pacing against stretched triangles (39.5/41.3 ms
against 32.5/32.3, runs 148-151; no stretched triangles seen without it in the first scene);
cool_fox d78b9eb5, `memcmp` of our own (33.9/35.4 against 32.3/32.5, runs 165-168);
VIctory-NVIDIA 552, non-temporal snapshot copies (the same, runs 190-193); Vice-Tay 370's
sRGB and linear view casts (never asked for in the first scene: no line in the log, the
picture the same, runs 158-159); VIctory-NVIDIA 353, feb90ad and 0745a5d, translator fixes
(`victory shaders` translated all 25,790 again and none came out different).

Not needed here: Vice-Tay 372 and VIctory-NVIDIA 243 (the head blend-shape pass: its
pipeline is made at loading and first bound at frame 998, never dropped: `VICTORY_COMPUTE_WAIT_MS`
covers it); VIctory-NVIDIA 340 (its sweep runs at relay stage 3, `play.sh` sets 2); FiveNine
f9d2da84 (0 questions about holes a frame here, `VICTORY_WINE_MAP`); VIctory-NVIDIA 662 (the
largest group count asked for is 216).

Device methods 0x1c8 and 0x218 ("a pipeline creation method that is not implemented", some
16,000 calls a run) take nothing from the picture: refused, the title makes the same
pipeline from a container through 0x1f0, which translates far better. VIctory-NVIDIA 506,
which reads 0x218's loose parts, found 29 % of draws dropped with it against 3 % without and
left it off. Not taken.

Skipping cool_fox 113's 43 passes that only prepare for ray tracing
(`VICTORY_SKIP_PIPELINES`, the list in `~/Games/victory-logs/patches/`): 31.3/32.4 against
32.7/32.6 ms, the first scene's picture the same (runs 195-199). Not in the launcher yet:
interiors not looked at.

The "dropped without a host pipeline" count (130 to 350 a frame) is the ray-tracing
structure builder's stages, which are off with ray tracing.

### Past the first scene (run 215)

A run of 420 s on this branch with Enter pressed every 6 s from second 120: the night
cutscene, an interior, the prison by day and the "PROLOGUE" title card, with no device lost
(the fork's pull request 27 is for that, at the change of scene after the intro) and no
fault in the kernel's log. The frame over seconds 300 to 420: 36.1 ms (27.7 frames a
second), from 23.5 to 60.6 ms by scene, the longest while the prison loaded (829 draws a
frame dropped while their pipelines were made, then back to the builder's).

### The interface at its own size (the fork's pull request 28, runs 216-221)

With `VICTORY_OUTPUT=1920x1080` the title drew its interface at its 4K pixel size: hints,
prompts and subtitles twice too large. `VICTORY_UI_PLANE_720=1` (UwUCammie) has the title
draw the scene at 1920x1080 and the interface on a second plane at 3840x2160, which the
layer composes (the log: "1920x1080 scene, 3840x2160 interface", "compositing two planes").
The frame is the same: 31.6 and 31.8 ms with, 31.6 and 31.4 without. The prompt "Se
déplacer / Bouger la caméra" in the prison is at a 1080p interface's size with it, twice that
without (`sheets/integ/ui-sbs.png` beside the logs). `scripts/play-1080p.sh` sets it.

At 2560x1440 too since 2026-12-08 (`scripts/play-1080p.sh VICTORY_OUTPUT=2560x1440`, for a
1440p screen): the interface was one and a half times too large there, the switch being read
at 1280x720 and 1920x1080 only. Two things differ from those. The interface's 3840x2160 is
the scene's size times one and a half, not a whole number of times: the title's block that
applies the settings' size is written anew, since tripling and halving the packed size is
three bytes more than what was patched in front of its end (`ui_plane::output_code_halved`;
the size setter at +0x2478130 stores ECX and EDX and returns, so it is handed the packed size
in RCX). And the two planes' buffers are 91.4 MiB (two of 2560x1440 and two of 3840x2160 at
four bytes a pixel), more than the 82 MiB pool the title has for two planes: 96 MiB is
written at +0x247ad4b there. Tried by hand in free roam from the car park save on the 27"
screen (log `play-1440p-dp2-ui`): the log says "2560x1440 scene, 3840x2160 interface" and
"compositing two planes", the health bar and the radar are at their 4K proportions, no fault.
The frame was not measured with and without. At 3840x2160 there is nothing to do: the
scene's plane is the interface's size.

`VICTORY_STORE_BESIDE=1` and `VICTORY_COPY_BESIDE=1` (zocram4cc/victory-linux-perf measured
-3.2 ms a frame with both on an RX 7900 XTX): nothing here. In the prison, by turns, two runs
each: both 31.8 and 31.6 ms, none 31.5 and 31.8, the store alone 31.7 and 31.8 (runs
223-228). Left off.

A run of 420 s from that save (run 222, scripted keys: W held for 5 s at a time, Enter):
the cell at 25.5 frames a second (39.2 ms), the submitting thread 33.9 ms, no fault. The
character did not move: the keys reach the title as keyboard and as the stand-in pad's
stick, but at that point of the game it did not take them. Free play is not shown yet.

fxceless 1506 and 1507 (AMD's compiler got 64-bit compares wrong where operands share a
dword, and `v_mad_u64_u32`'s carry where the addend's pair shares a register with a
factor): 537 of the title's 25,790 shaders translate differently with them
(`TRANSLATOR_VERSION` 0x4c00_0004). In the prison, by turns: 30.6 and 31.9 ms with, 31.3
and 31.9 without (runs 230-233); the picture the same at the same moments, brightness 70.1
against 71.5 (runs 234-235). Taken.

`VICTORY_WINDOWS_BAR_MB=4096` (from zocram4cc/victory-linux-perf, where it gave 45.9 against
48.3 ms on an RX 6900 XT): the title-memory windows outside buffers lie in the card's memory
and the CPU writes them through the bus, with no copy to send and no list of changes. In the
prison, by turns: **28.3 and 28.1 ms a frame with it, 31.7 and 31.4 without** (35.4 frames a
second against 31.7), the submitting thread 17.3 and 16.4 ms against 21.1 and 21.8, the worst
report line 31.6 and 33.4 against 33.7 and 37.3 (runs 237-240); the picture the same,
brightness 71.5 (run 241). The card draws 157 W against 150. `scripts/play-1080p.sh` sets it.
On a card with less memory than this one's 16 GB it may not fit: windows go there only while
a fifth of the card's budget is free.

(The executable of runs 222 to 235 marked "linux-wine" or "base" was built before pull
request 28 was merged: their interface is at the old size. Their times stand, as 28 does not
change them, runs 216-219.)

### Played into the first mission (run 242, 2026-11-28)

The character was steered live: `VICTORY_KEYS_FILE=<path>` (diagnostics builds) names a
file the input layer reads again whenever it changes, each line `<keys> <seconds>` (keys
as `VICTORY_KEYS` names them, several with `+`, `wait <seconds>` for none), held from the
moment the change is read. A session outside wrote a step, looked at the newest kept
frames (`VICTORY_CAPTURE_WORLD`, every eighth), and wrote the next. From the save in the
prison cell: the cell, the objective to approach an inmate, then to go with the guard
(C.O. Wilson) through the dormitory, the common room, a gate and the corridors; the
parole office; out of prison; the first mission, the hold-up of a cheque-cashing shop,
up to its aiming tutorial (the stand-in pad's left trigger did not pass that step).
Frame by stretch: café cutscene 37.3 ms, prison 31.0, corridors 26.9, shop 44.0 (median
of report lines); no device lost, nothing in the kernel log. Indoors the characters' eyes
glow white, and in the shop the player and bright surfaces are blown out to white.

These runs started in the prison: the long run (215) had saved the game's progress there
(a new save slot at its end). Measured runs from here on are in the prison by day, not the
night cutscene: their frames are not comparable with the ones above.

### Land before remap in the open world (run 262, 2026-11-28)

VIctory-NVIDIA 631 (a mapping lands its pending writes before it is moved) is on by
default here; a later fork measured its p90 frame going from 78 to 195 ms with it in the
open world. `VICTORY_LAND_BEFORE_REMAP` can now be flipped inside a run (`VICTORY_AB`).
Run 262 (420 s from the save at Jason's boat mission, switched every 10 s, 14 phases a
side): on, median of medians 28.4 ms, p90 39.5; off, 29.9 ms, p90 45.3. No device lost.
It stays on.

### The air bound and the smoke flares (run 265, 2026-11-28)

In Jason's first mission the packages are marked by smoke flares; near one, the smoke
comes out as blocks of saturated pink or red over much of the picture, in grains, not as
soft smoke. `VICTORY_AMBIENT_AIR` (the air's light bounded by the light around; 1.5 in
VIctory-NVIDIA's launcher) can now be flipped inside a run (`VICTORY_AB`), and a NaN or
infinite froxel is zeroed in that pass (DoubleGhosty/cool_fox fae8484 by Dathinel). Run
265, 15 s a side, standing still by a red flare: the blocks are the same with it on and
off, so they are not the volumetric air; on, 37.1 ms a frame (median of 17 phases)
against 33.3 off. It stays off. Not yet known: what makes the flare's particles that
bright.

### Title memory kept under 128 GiB (VIctory-NVIDIA 1041, run 268)

Shaders reach title memory by address through a directory of 2^21 pages of 64 KiB
(128 GiB); the XMem range allowed up to 40 bits, so a pool the host placed higher would
read as 0 (vehicle panels and faces gone; trustno1-coder/VIctory-NVIDIA 1041 by Mumogg, under
GE-Proton: 9 of 9 bad starts had pools above it). 64-bit requests now stay under 2^37. In
our runs 262-267 the title's memory never went past 72 GiB, so this guards a start that
may come rather than one seen. Run 268 (420 s): 29.5 ms a frame, memory up to 65 GiB, no
page without a copy, `xmem` tests 22 of 22 under Wine.

The in-run switches of 0e193cb2 and 3ff9fde7 broke a build without `diagnostics`
(`crate::ab` is only there with it); they are behind it now, like the others.

### Thin LTO for the development build (runs 269-270)

zocram4cc's best step (play-fast9, -2.2 ms) joined thin LTO, x86-64-v3 and a Wine with
`NtGetWriteWatch` outside its lock. x86-64-v3 is here already; the `diag` profile (the one
the launcher runs) has `lto = false` and 16 codegen units, release has thin LTO and one.
The `diag` profile with release's (runs 269 and 270, 420 s each, prison): 28.7 against
29.2 ms a frame, the submitting thread 22.7 against 22.8 ms, preparing 10.8 against 11.0;
within one pair's noise, for a build of 1 min 41 s instead of 18 s. Left as it is. Their
Wine change is outside this tree. (Taken on 2026-12-06: above 30 fps, at the car park, it
is 2 fps; `docs/series-x-s.md`, runs 970-977.)

### What the refreshes' 4 ms are made of (`VICTORY_PROFILE`, run 271)

Of a frame's ~8,500 copy refreshes in the prison, ~7,600 are known to copy nothing; the
frame line gives them 4.2 ms of the submitting thread. Three lines elsewhere answer that
case without walking the write watch's journal (dankxylese/leotux fb14fe9, 3cf376b:
summaries per 64 MiB, 4 MiB and 64 KiB; pablogonz12/Scarlight 16c494e: a copy's refreshes
as its runs, not their span; Raptorbk45 fdfb306: no lock for those that copy nothing).
Sampled every 5 ms for 80 s (run 271, 30.3 ms a frame): the submitting thread is 75 % in
ntdll, 58.6 % at one address (waiting for its helpers or the card); `Shadow::nothing_new`
1.5 %, `watch::journal` 0.4 %, the journal's notes 0.2 %; `NtGetWriteWatch` under 4.6 %
of its stacks. The walk those changes spare is about 2 % of the thread here (~0.5 ms a
frame); the 4 ms is mostly the thread waiting for the refreshes done beside it. Not
ported (1,500-2,000 lines in watch.rs, shadow.rs and host.rs, none applying as they are).

### Free roam in a town, from a shared save (runs 272-273, 2026-11-28)

Started from a save another player shared (Gapfels, trustno1-coder/VIctory-NVIDIA issue
332: the same title id and container names as ours), put in a copy of the data folder
(`VICTORY_DATA_DIR`); our own save was not touched. This is not story played here: it
shows what the layer does past the point our own save has reached. Jason by his pick-up
in a car park, in a town by day: walked round, got into the pick-up, backed out; left
alone, the title's idle camera took over. Run 272, 30 minutes: no device lost, nothing in
the kernel log.

Frames there are slower than in the prison: 37 to 48 ms walking or driving (21 to 27 a
second), 33 ms under the idle camera; run 273 (a scripted walk, sampled every 5 ms, kept
frames compressed on the submitting thread) 47.3 ms. Against the prison (run 270):

| per frame | prison | town |
|---|---|---|
| preparing, the submitting thread | 11.0 ms | 20.2 ms |
| refreshes in the lists' steps | 4.2 ms | 10.3 ms |
| waiting for flights | 4 to 6 ms | 11.1 ms |
| askings of the write watch, all threads | 344, 4.3 ms | 481 to 499, 24 to 29 ms |
| waiting for the guards, all threads | 2.1 ms | 24.9 ms |
| changing protections | 1.6 ms | 6.6 ms |

The submitting thread is parked 55.8 % of its samples there too and 4.6 % in
`NtGetWriteWatch`; the card draws 126 W (159 in the prison). So what was measured as not worth porting in the
prison (the refreshes' journal walk, run 271; dankxylese/leotux c3089c8, written pages
asked of Linux's `PAGEMAP_SCAN` without Wine's lock; their guards' later forms) has to be
measured again here, where the write watch and the guards cost six to twelve times more.
Not done yet. `tools/gapfels-data.sh` (beside the logs) makes such a data folder.

### Skin no longer plastic: `VICTORY_TEXTURE_NO_WAIT` off in play.sh (issue #66 point 9, runs 465-470)

`play.sh` set `VICTORY_TEXTURE_NO_WAIT=1` (from the Windows launcher's fast play): a texture refresh that
finds the runtime remapping title memory goes on without waiting. BrayanOfficiel (0782fbea, RX 6950 XT,
Linux) saw oily, plastic skin with it and matte skin without. Here, the boat cutscene, one run a side with
frames kept (469 with it, 470 without), four shots matched by likeness: with it Jason's face and neck
are wet and shiny in every close-up, without it matte with pores and stubble shadow (sheets
`i66-pictures/skin66.png`, `skin66b.png` beside the logs). Earlier boat runs with it (397, 457, 458)
show the same shine: this is the plastic skin seen during #56. Town, two runs a side, alternated:
26.9 and 24.8 ms with it, 26.6 and 25.6 without (runs 465, 468; 466, 467; 6,400-6,600 draws a
frame): no cost seen. `play.sh` no longer sets it (the code's default is off; `VICTORY_TEXTURE_NO_WAIT=1`
as a KEY=VALUE brings it back). `play.ps1` (Windows) still sets it. LloydNicholson's `VICTORY_BAKE_WAITS`
(#66 point 10) only mattered with it on: not taken.

### Textures told of writes the guards miss, upload-ahead races, small texture fixes (issue #66 points 1-7, runs 471-473)

- `VICTORY_ALIAS_WRITES` (on, `=0` as before): our own writes and the kernel's file reads tell the textures of
  the other addresses that show the same pages (cool_fox PR 136).
- `VICTORY_GUARD_TELLS` (on, `=0` as before, A/B-able): a write fault that opens a guarded block tells the
  textures of the block and of the other views of its page (Raptorbk45 fbe18edc).
- `VICTORY_PARTIAL_WRITTEN` (off, `=1` on, A/B-able): a partly mapped texture read again the frame after a
  guarded write (VIctory-NVIDIA PR 1793).
- Upload ahead: a slot flipped ahead waits for the submissions begun when it was queued (anoyarou 74b6c8e0);
  a list waits for a texture's PENDING state, 10 s at most with a line (fsrajner 702106c3).
- A stale readback entry is replaced, not left to block a new one (VIctory-NVIDIA PR 686); `first_mip` of a
  one-slice 2D array (Legendary 524392ec); anisotropic heap samplers keep point mips (VIctory-NVIDIA PR 656);
  the two-plane present views sRGB planes as UNORM (VIctory-NVIDIA PR 1668, `compose.rs` only).

Town, `VICTORY_AB=10,VICTORY_GUARD_TELLS,VICTORY_PARTIAL_WRITTEN`, both orders (471, 472): GUARD_TELLS
-0.30 ± 0.40 and -0.12 ± 0.25 ms, PARTIAL_WRITTEN +0.06 ± 0.40 and +0.07 ± 0.25 ms. What they act on: the
200 lines "a texture picked by index changed after its upload with nothing to tell of it" are all logged
29-33 s into a run without these (466, 467), at 116 s with ALIAS_WRITES (471, the switches off first) and
166 s with all on first (472). Boat, run 473 against 470 (separate runs, same settings): the same
pictures in matched close-ups. Unit tests under Wine: the ported ones pass; `watch` tests that share
counters fail by order the same on linux-wine.

### Render targets the title's CPU reads; the rest of issue #66 counted first (runs 474-483, 2026-12-01)

**Pools pushed the player out.** Run 477 (Gapfels' save, a build without the port: the issue #60 worktree): Jason swims
normally in the sea but slides to the far end of a pool as soon as he enters it. The title's water
reads a 256x256 R8_UNORM render target around the player on the CPU, and only textures written
through unordered access were copied back into title memory ([`texback`](../crates/victory-gpu/src/texback.rs)).
Now a draw into a target, or a clear of one, asks for the copy-back too (`HostList::target_written`),
for the kinds of `VICTORY_TEXTURE_BACK`, whose default gains `256x256f61`, `64x64f50`, `2048x128f62`,
`4096x64f62`, `4096x64f57` (trustno1-coder/VIctory-NVIDIA PR 4674). Run 478, same save at the pool:
he walks in and swims. `VICTORY_TEXTURE_BACK_TARGETS=0` (A/B-able): not targets, as before.
Cost in town, `VICTORY_AB=10` both orders, `ab-fit.py` on draws: +0.07 ms (se 0.25, run 479), -0.20 ms
(se 0.31, run 480). It copies the ocean's 256x256 R32_FLOAT targets too (about 230,000 read-backs in a
300 s town run, 64 KiB each in title memory); no cost shows. Boat close-ups: run 475 (with it) as 470.

**Disjoint small views no longer make each other stale** (`VICTORY_DISJOINT_HEADS`, on, `=0` as
before, A/B-able; AntoninMichelq/VIctory-forkAMD 43ec6223). Under the start rule a view made stale
every span starting within 4 KiB of it, though their bytes did not meet: a log line counted over
8,000 such clashes by the town's first frame (run 474) and over 16,000 in the boat mission (475).
Now the clash needs the heads to overlap (`min(end, start + 4 KiB)`). Cost in town: +0.30 ms (se 0.26,
run 479), -0.13 ms (se 0.31, run 480). One boat run with it (483) showed a dark spot on Jason's
T-shirt in the close-up; a series by turns, 6 runs a side (484-495, `=0` even, `=1` odd), showed none
on either side. Oddities seen once a side, not tied to the switch (as #77): no beard in 484 (`=0`), a
glossy cap in 486 (`=0`), shiny skin in 495 (`=1`, see #80).

**Counted, nothing to port** (a log line each, a town run 474 and a boat run 475, both from the
title's start): footprints asked with a base off 512 or for the packed formats 68/69 (VIctory-NVIDIA
PR 2411): 0; views of a typed texture in the other half of its sRGB pair (PR 4382): 0, and the host
casts fully typed formats (`host format casts casting_fully_typed=true`, logged at start); copies
and read-backs naming a sub-resource of a texture whose host copy starts at a level further down
(PR 4126): 0.

**`VICTORY_ROOT_REACH_KB`** (LloydNicholson 58f730b7): 256 (run 481) 26.8 ms a frame, 7,133 draws;
2048 (run 482) 26.4 ms, 6,536 draws. No cost seen, no defect here that 2048 fixes: left at 256
(2048 since issue #80, below).

**Late-changed textures** (`VICTORY_PAINTED_EVERY`, VIctory-NVIDIA PR 1573/4643): the 200 lines "a
texture picked by index changed after its upload" are still all logged, 120-140 s into each town
run (474, 479-482), as after points 1-7. Not ported yet.

### Crashes and races from other Linux AMD lines (issue #65, runs 461-464)

Ported, each in its own commit (point 1, pool blocks retired, came earlier as pull request 71):

- The title's two watchdogs no longer store to address 0: the hang handler after "Unsignaled
  CrossQueueBarrier" (`+0x23cf683`) logs and returns, the heartbeat watchdog (`+0x2215c35`) goes on;
  bytes compared first, `VICTORY_TITLE_WATCHDOG=1` keeps both (zocram4cc 932517f9, 2cc75b46).
- Queues: `Release` waits for `release_held` before freeing the queue (fsrajner 6159c6a2); fences held
  in queue waits and signals and in late signals keep a COM reference (`fence::FenceRef`, zocram4cc
  c7493336; the line's own Signal/Wait jobs still hold an address, as in the source).
- DirectStorage: a queued read keeps its source file (anoyarou a64f73d6, from Belobug #518).
- XMem: freed physical page numbers are given again before they pass the title's 21 bits
  (zocram4cc 2555de00). How close a run comes to the limit is not logged.
- Bound render and depth targets kept on the host list at `OMSetRenderTargets` (VIctory-NVIDIA PR 2542).
- XAsync: `pending_with`'s state in an `Arc` the worker holds, the worker completes its own call
  (Vice-Tay PR 348).
- Vice-Tay PR 291's leftovers: a CBV with a null description makes a null view; a dropped view heap
  leaves `memory::heaps`; pipeline stream sub-objects bounds-checked (bc78af6).
- A texture's last release takes it out of our tables at once and frees it `VICTORY_BURY_LAG`
  submissions later (`VICTORY_FREE_LATE=0`: at once; BrayanOfficiel 33762ca4 from dkdknight d8f4e833);
  ours also clears the pinned host copy and twin at that release.

Unit tests under Wine: `victory-gpu` 145 passed (queue, fence, descriptor, pipeline, object, draw,
resource); one failure, `views_are_made_beside_the_heap_and_copied_in`, fails the same on linux-wine
without these. `victory-hle` 58 passed (xasync, dstorage, xmem). Runs, play-1080p settings: town
26.5 ms before (run 461) and 26.4 after (462) at 6,531 and 6,600 draws a frame; the boat (463) and 10
minutes in town (464) with no amdgpu line in the kernel log, no device removed, the same warnings as
before (267 kinds and counts alike in town). Both watchdog sites logged as patched at start. None of
these races was seen here before them; they are kept as prevention.

### Legacy multiply-add fused, as RDNA 2 runs it (pull request 74, runs 457-460)

`v_mac_legacy_f32` and `v_mad_legacy_f32` become one multiply-add of flushed sources, with the legacy
rule that a zero factor gives `+0 + c` (UwUCammie, from fsrajner/VIctory-7900XTX c36478c3, fxceless
f6a09d3; issue #67 point 4: faces' lips). On unless `VICTORY_LEGACY_FUSED=0`; the shader cache's key
changes only while it is on. 195 of 25,790 programs refused, as before (`victory shaders`); `valu_tests`
40 of 40 on the card under Wine, its own test over 1,728 cases among them. Town, one run a side: 24.4 ms
on against 24.6 off (runs 460, 459). Boat cutscene, one run a side with frames kept (457, 458): the
close-ups' mouths alike on and off at 960x540, neither pinched; the defect it was made for was not
seen here before it either. Merged by the rule for neutral changes. How many programs change was
not counted (6,040 on their line).

Runs 449-460 (2026-12-01) were launched with a settings line cut after `VICTORY_FIDELITYFX_DIR=Z:\home`
(zsh's `echo` took `\c` for its end-of-output escape): no FSR 4 DLL, and none of `VICTORY_FSR_4K=native`,
`VICTORY_ASK_ONE_WAVE`, `VICTORY_SWEEP_ASYNC`, `VICTORY_NAN_SCRUB`, `VICTORY_AMBIENT_SPECULAR_BOUND`,
`VICTORY_SKIP_BINK`, `VICTORY_TEXTURE_HASH_EVERY=64`. Their A/B and on/off figures compare like with like,
not with `play-1080p.sh`'s frame.

### Killed lanes go on with their quad (anoyarou d8d7473, runs 267 and 274)

A candidate for the smoke flares' blocks: a pixel program's killed lanes left at once, so
quad sums read lanes that were gone (NaN or about 65,504 into the scene's colour;
anoyarou/VIctory-RDNA4-linux d8d7473 by Serph91P). Taken as it is, 13 of the title's
programs stopped translating (195 refused became 208: glass, mirror and red-dot pixel
programs at "a constant lane mask", though the change adds no refusal of its own); they
are translated a second time without the rule (`structure::without_quad_helpers`), and
195 are refused as before. 4,857 of 25,790 programs change: `TRANSLATOR_VERSION`
0x4c00_0007. Run 267 (30 minutes, Jason's boat mission) and run 274 (free roam in town,
46.5 ms a frame as before it): no fault, glass and people drawn as before. Whether the
flares' blocks are gone is not known: no flare came into view in either run.

### Vehicles' paint, and the levels a texture's slot shows (anoyarou, runs 275-280)

Two fixes from anoyarou/VIctory-RDNA4-linux, both after MTrv0/VIctory-AMD-UM, both on by
default: a root view that ends less than 256 KiB before its 4 MiB cell's line reads on past
it (469403d; `VICTORY_ROOT_REACH_KB=0`: as before), and a texture drawn through a table
counts as uploaded only if its staging holds the levels its slot shows (72ad334;
`VICTORY_TABLED_LEVELS=0`: as before). In town (Gapfels' save, the scripted walk), the
pick-up beside Jason was drawn black before, and shows its blue paint, its lettering and
its panels with them (run 280 against run 279, frames 1,396 and 1,401). They were measured
with seven other fixes in one build, 43.1 and 43.0 ms a frame against 42.2 and 40.9
(runs 275-278); the 1.5 ms is looked for below.

### Seven others' fixes in town, one run with each switched by turns (run 281)

Merged after these runs, each credited in its commit: zocram4cc/victory-linux-perf
4d590bd (`VICTORY_ASK_ONE_WAVE=1`, clankerVI wave 31b: a submission's write-watch askings
in one parallel wave), 995574a and accf864 (clankerVI waves 24a and 24b: `send_copied`
tests a copy's range before taking it; a flush's refreshes up to 32 spans a job, at least
64 jobs, `VICTORY_SPAN_CHUNK=0` one a job), afc5840 (`VICTORY_SWEEP_ASYNC=1`, RAZDA4A XEN:
the periodic sweep on its own thread), leotux 26c0cbf (a list's descriptor slots given
back under one hold of each heap's lock), VIctory-NVIDIA dbe0895 (`VICTORY_NAN_SCRUB=1`,
vvzxcvv: NaN and infinity in written colours become 0; part of the cache's key; 195
refused as before) and 88e34a4 (`VICTORY_AMBIENT_SPECULAR_BOUND=1`, 1mosce: the
reflections stand-in also where the miss program has no depth of the picture; it ran
about 220 times every 10 s in town). Not taken: leotux e1ff956 (protections asked with
the lock given back: built on their sharded guards, which this branch has not) and
clankerVI wave 29c (here `ahead` is one range a copy, found by one hash lookup).

Run 281 (600 s, read from 150 s, `VICTORY_AB=10` over four switches, Gapfels' save and
the scripted walk): each switch's phases against the phase before them that differs by
that switch alone, median of the differences of their median frames, and per 1,000
draws:

| Switch | Pairs | Frame, on minus off | Per 1,000 draws |
|---|---|---|---|
| `VICTORY_ASK_ONE_WAVE` | 22 | +0.5 ms | +0.07 ms |
| `VICTORY_SWEEP_ASYNC` | 21 | +1.7 ms (mean 0.0) | -0.07 ms |
| `VICTORY_SPAN_CHUNK` | 20 | -1.1 ms | -0.06 ms |
| `VICTORY_AMBIENT_SPECULAR_BOUND` | 19 | -2.7 ms (940 draws fewer) | +0.20 ms |

None is a gain here: zocram4cc's -3.0 ms for the one wave (RX 6900 XT, Series S mode,
the asking 5.5 ms of their submitting thread) does not show on this card in town. The
stand-in's pairs are 80 s apart (its bit changes last), so its frame figure is the
scene's; per draw it costs about 3 %. Defaults: `VICTORY_SPAN_CHUNK` on, the four others
off in the code; `scripts/play-1080p.sh` turns all four on (the user's choice: neutral in
town, and the two picture fixes wanted), as runs 276, 278 and 280 had them.

### Two of RAZDA4A XEN's (run 282)

From crossducking/RAZDA4A-XEN's `dev` branch: 77d7fd4 (`title_memory_written` and
`title_memory_allocated` take the guards' exclusive hold only when the range has a block in
`PROTECTED`, or a held block; `VICTORY_GUARDS_SKIP=0`: as before) and 314a6e5 (the relay's
fetched pieces that follow one another in a copy and in the fetch buffer go down in one
`CopyBufferRegion`; `VICTORY_RELAY_COPY_RUNS=0`: one a piece). Run 282 (600 s, the
launcher's settings, `VICTORY_AB=10` over the two, town): the guards' skip -0.1 ms a frame,
its nine-tenths -2.5 ms (22 pairs); the copy runs +0.9 ms (21 pairs, mean -1.9). Noise
both; on by default, as cheaper by construction. Not taken: their builder skip with ray
tracing off (61678c5: measured next, runs 283-285) and the "wave" commits measured on
Windows.

### The builder's calls left out with ray tracing off (RAZDA4A XEN 61678c5, runs 283-285)

Not merged: no gain here. The idea, from crossducking/RAZDA4A-XEN 61678c5: with ray
tracing off every dispatch of the console's structure builder is dropped when its list is
translated (150 to 290 a frame in town), so its builds, copies and rehydrations
(`XboxBvhBuilder.dll`) need not be recorded at all. Tried in a worktree as hooks over
those three methods and the constructor, the title's own DLL still loaded as before and
serving the rest (theirs serves the whole DLL and loads the title's behind it); on unless
`VICTORY_BVH_SKIP_OFF=0` or `VICTORY_BVH_BUILDER=1`, and switched in a run by `VICTORY_AB`.
Kept on the local branch `test/bvh-skip-61678c5`.

What leaving the calls out changes in memory was looked at first:

- All 52 programs in the DLL have a spilled user-data table, which is how a pipeline is
  known as the builder's: every dispatch it records is dropped before anything is bound,
  the 53 pipelines its constructor makes included.
- The sizes the title asks for with a build (it takes memory of the compacted size a frame
  or two later) are written by such a dispatch too, a 1x1x1 one with the destination as a
  root view (the DLL's +0x1c540 and +0x1c7c0), not by the DLL's own code. So they are
  unwritten today, and nothing of ours is put there.
- Run 283 (240 s, the calls made, `VICTORY_BVH_SKIP_CHECK=1`): over 14,336 builds (three a
  frame, some thirty structures in them), the start of each structure and each size asked
  for were compared before and after the call: 157,299 places, none changed. The 7,954
  sizes asked for all held 0. In run 284 the title asked for no copy, and for 1,077
  rehydrations in four minutes.

Run 285 (600 s, read from 150 s, the launcher's settings, `VICTORY_AB=10` over the switch,
Gapfels' save and the scripted walk; 45 phases, the 43 inner ones each against the mean
of the two beside it):

| | Calls made | Calls left out | Left out minus made |
|---|---|---|---|
| Frame (median of the phases' medians) | 40.6 ms | 38.2 ms | -0.1 ms (mean -0.2, standard error 0.6) |
| Frame, with the draws taken out (least squares) | | | -0.3 ms (0.5) |
| Per 1,000 draws | | | -0.12 ms (0.07) |
| Draws a frame | 7,238 | 6,856 | |
| Submitting thread's work a frame | 27.1 ms | 27.3 ms | |
| List calls translated a frame | 53,005 | 51,094 | -600 to -800 (1,300) |
| Their translation, all threads | 243 ms | 238 ms | +1.2 ms (5.5) |
| "dropped ... the structure builder" | 150 to 290 a frame | 0 | |

The builder's commands are 1 to 3 % of what the title records in a frame, and what they
cost does not show: not in the frame, not on the submitting thread, not in the
translation. RAZDA4A's "about 2,000 dispatches, allocations and barriers fewer a frame" is
about right in count and is too little to matter on this card in town.

The picture (runs 283 and 284, 240 s each with `VICTORY_CAPTURE_WORLD=1`, the calls made
and left out): car paint, skin, eyes and glass alike where the game dealt the same scene
(it deals other parked cars and another pose from run to run; run 284 against run 280).
One difference: in run 284 the man's denim shorts are black, only their seams lit, from
the first frame of the world to the last. They are grey in run 283 and in the nine town
runs before (273, 275 to 282). Not a steady effect of the switch: in run 285, where the
first calls of the run were left out as well, they are grey in a frame saved while the
calls were left out. Once in two runs with the calls left out and never in ten without;
cause not known, not followed further as there is no gain to keep.

No device lost and no amdgpu timeout in the three runs.

### UwUCammie's pull requests 34-38, and this branch against VIctory-NVIDIA (runs 286-287, 2026-11-29)

Merged: the fork's pull requests 34 to 38 (UwUCammie: lock-free shapes of placed views and a
bitset for dynamic slots, `VICTORY_SHAPE_FAST` and `VICTORY_DYNAMIC_VIEW_FAST`; one residency
wait shared by threads that ask at once; `has_pending` without the lock; a range cache in
`shadow::lookup`, `VICTORY_FIND_RANGE`; the list's newer interface asked once). Ported from
trustno1-coder/VIctory-NVIDIA 2049 (Rixnei): a range taken whole looks at its written pages
only (`VICTORY_STALE_SPARSE`, 72a2debd) and a depth texture's UAV barrier also waits on its
depth plane's twin (5055c401). Not taken: 2039 (fast cores under Wine: a 9900X has no slower
cores, no thread here is asked onto them), 2022 and f7601b3c (texture room: never short of it
here, and the targets' reserve is another code), 06b47851 (one-entry caches in `Batch::add`,
their resets to follow by hand for a hash lookup). `VICTORY_SKIP_PIPELINES` can be switched in
a run (`VICTORY_AB`).

Run 286, this branch so, with `play-1080p.sh`'s settings, in town (300 s, read from 150 s):
41.7 ms a frame (24.0 a second), the card busy 92 %, the submitting thread 30.3 ms. As runs
281 to 285 (40.6 to 42.2): the card is the wall, and what these take from the processors'
time does not show in the frame.

Run 287, VIctory-NVIDIA's `main` (829188e9, with its pull request 2048 so the diagnostics
build compiles) with the settings its `victory play` starts the title with, 60 a second at
most, its own shader cache (25,789 translated, 196 refused): 63.5 ms a frame (15.7 a second),
the card busy 68 %, the submitting thread 51.2 ms, of it 49.2 waiting for the guards and
29.6 changing protections (25.9 and 7.5 here). Its frame is held by the processors under
Wine, as this branch's was before its Linux work. Its picture is drawn at 1920x1080 (this
branch: 960x540 and FSR 4); colour noise on the parked car's sill, which this branch does not
show. The title loads slower, so the two runs' stretches are not the same moments of the walk
(the parking lot in both). No device lost and no amdgpu timeout in either.

### Copies into textures kept from our uploads (Xeltax/VIcky 3f398f6e, runs 288-289, 2026-11-29)

The title fills some textures by a copy on the card (printed clothes, face decals, the boat's
stickers): their title memory never holds what the copy brings. An upload of that memory,
asked by one list before another list recorded the copy, could reach the queue after the
copy and write over it: in VIcky's boat runs the shirt was wrong in 6 or 7 of 9. VIcky keeps
the copied levels and copies them back (900 lines). Here the uploads are decided at the
list's submission (`PreludeUpload::finish_refresh`), so the same fix is a check there: an
upload into a texture another list's copy wrote since is left out; a copy in the list itself
comes after its prelude and keeps it (`VICTORY_COPY_OVER_TITLE`'s base). On by default;
`VICTORY_COPY_DEST_KEEP=0`: as before (switchable in a run with `VICTORY_AB`).

Runs 288 (on) and 289 (off), the boat mission from a copy of our save, 300 s read from 150 s:
64 to 127 uploads left out in 288, so the race happens here too; the shirt and the stickers
were right in both runs' pictures (one run each: the fault came in some runs only). 34.2 and
30.6 ms a frame, the card busy 96 and 97 %: one run each, and boat runs swing by about 2 a
second between launches; the check is one look-up a deferred upload and leaves out about 100
copies in 300 s, so the card's time should not move (an A/B run would tell).

The fork's pull requests 32, 33, 39 and 40 (UwUCammie) merged after: mip layout without
allocations, the compositor's root signature built under Wine, fewer waits on the guards'
lock, and `VICTORY_SKIP_BINK` (`intro`: the startup movies; now in `play-1080p.sh`).

Run 290, all of it, in town as run 286, with `VICTORY_SKIP_BINK=intro`: 39.7 ms a frame (25.2
a second; 286: 41.7), the card busy 93 %, waiting for the guards 23.6 ms (25.9), changing
protections 6.9 (7.5): no step back, the card still the wall. Of the three movies opened, the
first (3840x2160, 450 frames: the logos) was skipped; the two 1920x1080 ones (1350 and 1558
frames) came after the first frame of the world and played, as `intro` asks. No device lost.

### Where the card's time goes in town (runs 295-299, 2026-11-29)

All with run 290's line (`line-290.txt` beside the logs), Gapfels' save and the scripted walk,
300 s read from 150 s unless said; one run each.

- The picture is made at 1920x1080, not less: with `VICTORY_FSR_4K=native` FSR 4 is the
  anti-aliasing (`render=[1920, 1080] output=[1920, 1080]` in the log). The card's "100 %" by
  its own count is `VICTORY_CARD_AWAKE`'s counting program ("What the card says of itself");
  what the card works for the title is its graphics engine: 90.3 % of run 290's 39.6 ms, some
  36 ms a frame (VIctory-NVIDIA's run 287: 67.7 % of 63.5 ms, some 43 ms).
- The pixels do count here, unlike in the prison: output 1280x720, FSR 4 `native` (run 296)
  34.6 ms a frame, the graphics engine 89.3 % (31 ms); output 1920x1080 with the title's own
  upscaler from 1280x720 (run 297) 34.9 ms, 84.5 % (29.5 ms). Against 39.6 ms and 36 ms
  (run 290): FSR 4 at 1920x1080 costs some 5 ms a frame over a picture made at 1280x720. Not
  changed: the picture would be softer.
- Each list waited for on its own (`VICTORY_GPU_TIMING=1 VICTORY_D3D12_DRED=1`, run 295; 142 ms a
  frame that way, the card at 62 W): 88 ms a frame in 305 lists, of which the title's 215 lists
  76 ms (their timed commands 51), our 68 preludes 8.6 ms and our 22 lists of compares 2.6 ms,
  where each list costs 82 microseconds at least in this mode (25 ms a frame for 305): ours is
  some 4 ms of the card's time, not the quarter of run 67. Of the commands timed, the indirect
  ones take 32 ms in 6,500 a frame.
- A frame of town recorded (run 298, `VICTORY_CLAMP_SYNC=0` as the recorder needs; 51
  submissions, 322 lists, 6.8 GB in `rec/town`) and run again without the title
  (`replay-town.*.txt`): 45.2 ms on the card. By kind (`--timing detailed`): indirect mesh
  draws 17.0 ms in 4,272, barriers 7.0 in 7,015, dispatches 7.0 in 1,549, **our argument clamps
  5.9 ms in 2,569** (2,413 of them clamps of one record alone), indirect dispatches 3.6, our
  compare passes 0.2. Against the frame unchanged, turn by turn: `--skip-hash-passes` -0.2 ms,
  `--merge-barriers` -0.2 (noise), `--one-submit` -1 ms (in play the submissions are joined
  already, `VICTORY_JOIN_PARTS_DRAWS`), `--no-barriers` -3.6 ms with a broken picture (19 dB): an upper bound, not a
  change. `--skip-clamps` does not run on this capture either.
- The clamps alone are `VICTORY_PORT_CONSTANTS_ORDER` (main's, on by default here since main
  was merged: arguments in patch 1's in-place memory clamped one by one right before their
  execution): 1,760 to 2,370 a frame in town (the frame line's "renderer port 1: indirect
  executions ..."). Run 299 (600 s, `VICTORY_AB=10,VICTORY_PORT_CONSTANTS_ORDER,VICTORY_CLAMP_SYNC`,
  11 or 12 phases of each of the four):

  | Phases with | Median of the phases' medians | Draws a frame |
  |---|---|---|
  | neither | 27.0 ms | 6,255 |
  | `VICTORY_CLAMP_SYNC` | 26.8 ms | 5,758 |
  | `VICTORY_PORT_CONSTANTS_ORDER` | 55.1 ms | 6,414 |
  | both (the default) | **34.4 ms** | 6,431 |

  The order against the phase before it that differs by the order alone, with the narrow waits
  on: +8.5 ms a frame (11 pairs, mean +7.7), +0.62 ms per 1,000 draws; with them off +28 ms.
  This is the card's largest cost of ours in town: without the order the frame would be 27 ms
  (37 a second) where it is 34 (29). The order was made for palms and trees that dropped out
  for a few frames and lamp-lit rooms that swung between dark and bright (main's runs pop-5 to
  pop-15, on Windows, the boat mission's cutscene); it is kept on, and a cheaper way to the same
  order is handed on (`prompt-fable-clamp-order.md` beside the logs). Whether those faults
  show under Wine without it was not looked at.

No device lost and no amdgpu timeout in the five runs.

### The order's clamps in passes for several (`VICTORY_ORDER_EPOCHS`, runs 300-304, 2026-11-29)

The records the order clamps alone are, nearly all, single mesh records in the title's ring
of constants, and their draws follow one another by the hundred with nothing between them
but pipelines, constants and tables (run 298's frame, `--listing`). So such executions (one
record, no count) now share a clamp pass (`crates/victory-gpu/src/indirect/batch.rs`) while
nothing recorded since that pass can have written arguments or waited for what did. An
execution in place opens another pass once any of these came after the open one: a dispatch
(direct or indirect), a draw whose shaders store to buffers, a copy into a buffer, a barrier,
a barrier group or a pipeline sync of the title's, a wait for a memory value, a value written
at the bottom of the pipe, another host list. That is what main's run pop-15 ended a pass at,
and the title's waits and value writes besides (three passes more a frame). `order_epochs` in
`crates/victory-gpu/src/draw.rs`; on under Wine, `=0`: each alone as before, switchable in a
run with `VICTORY_AB`; on Windows only where it is set to 1, since pop-15 was looked at there
and not this.

- **The same records, by the card's own count.** `VICTORY_ORDER_EPOCHS_CHECK=1`
  (diagnostics; `check` in `crates/victory-gpu/src/indirect.rs`): right before each execution
  that reads from such a pass, a pass of one thread bounds the record in the title's memory
  at that moment and compares it with the one clamped ahead; the frame line counts those
  that differ, and apart those clamped to nothing. Run 300, the boat mission from a copy of
  our save, 480 s: 150 to 1,700 records a frame compared, **none differs**, none refused for
  its list's budget. (The unit test `host_list_checks_records_clamped_ahead` has it find one
  that differs and one clamped to nothing.) Which write pop-15 missed was not found: here
  there is none between a pass and its executions.
- **The frame.** Run 303, town, 360 s read from 150 s, `VICTORY_AB=10,VICTORY_ORDER_EPOCHS`
  with run 290's line: some 2,180 clamps alone a frame become 129 passes; the median of the
  phases' medians **29.1 ms with it (10 phases), 33.1 without (11)**; against the phase
  before, -4.9 ms a frame (10 pairs, median -5.0; against the phase after, -4.5): 34 frames
  a second where there were 30. No submission refused, no device lost. In the boat mission
  (run 301, phases of 8 s): 33.6 ms with it, 38.4 without. Run 299's pairs put the whole
  order at 8.5 ms a frame: more than half of it is back.
- **The picture.** Town's frames are whole in both kinds of phase (`cap-run303-epochs-town-ab`
  beside run 290's). In the boat mission the trees came and went, with the clamps alone as
  with this: `flicker.py`'s score by phase in run 301 is 0.83 % of the picture alone and
  0.82 % with it. That was another fault: the next section.

### Trees that came and went with renderer patch 1 (`VICTORY_COPIES_FROM_PLACE`, runs 300-310)

In the boat mission's cutscene (from a copy of our save; the pan over the mangrove some 253 s
after the launch, "À te contrôler") whole trees and bushes dropped out and came back from
one frame to the next, bare trees stood where green ones do, and a palm of the next shot
was there every other frame. Looked at in frames kept two apart (`VICTORY_CAPTURE_WORLD_ALSO`),
one run each:

| Run | Setting | The pan |
|---|---|---|
| 300, 301 | `VICTORY_ORDER_EPOCHS` (kept 8 and 4 apart) | trees come and go |
| 302 | the clamps alone (`VICTORY_ORDER_EPOCHS=0`) | the same, most trees of the left gone in one frame |
| 304 | alone, and `VICTORY_CLAMP_SYNC=0` (the waits Windows has) | the same |
| 305 | `--safe`, `VICTORY_RELAY=0 VICTORY_LATE_WAIT=0`, no frame interval, no joined parts (15 frames a second, kept 8 apart) | the bare tree and few others in one of three frames |
| 306, 310 | `VICTORY_PORT_CONSTANTS` off (kept 4 and 8 apart) | every tree in all 13 frames |
| 307 | `VICTORY_COPIES_FROM_PLACE` | whole in the first 9 frames kept, the left trees gone in the next 5, then whole; the next shot whole |
| 308 | the same, with the check of every record read from a pass | whole but for one frame |

So under Wine main's order did not hold the trees (on Windows it did, run pop-14: not
looked into from here), and neither the waits, the joined parts nor the relay are it. With
the patch off the log's "title buffer copies at their place in the lists" says 25 a frame,
all 25 "out of what shaders wrote"; with it on, 1 of 25. `place_copy`
(`crates/victory-gpu/src/host/place.rs`) took a source in place for memory shaders do not
write (it has no host copy to say so) and had the card copy from upload memory filled with
the source's bytes when the list was submitted: before the card had run the passes that
write them, so what the title's culling leaves for its draws arrived a submission late or
half written. Now the card copies out of the memory in place, at the copy's place in the
list (`VICTORY_COPIES_FROM_PLACE`, on under Wine; `=0`: as before, switchable in a run with
`VICTORY_AB`; on Windows only where it is set to 1). A source in place that the title's CPU
writes is thereby read when the card runs the copy, not at submission, as on the console.

- Town, run 309 (360 s read from 150 s, `VICTORY_AB=10,VICTORY_COPIES_FROM_PLACE`, with the
  passes for several on): 29.9 ms a frame with it, 29.8 without (11 phases each): no cost.
  The whole run 30.5 ms a frame (32.8 a second; run 290: 39.6), no submission refused, no
  device lost in runs 300 to 310.
- Run 308's check (`VICTORY_ORDER_EPOCHS_CHECK=1 VICTORY_ORDER_EPOCHS_CHECK_ALL=1`: every
  record read from a pass for several, host copies' too): 4,157 a frame compared, none
  differs.
- What is left: at one point of the pan (where the subtitle changes) the trees of the left
  are gone for one frame (run 308) to some ten (run 307). Not known: whether it is there
  with the patch off (the frames kept of runs 306 and 310 are too far apart to say), and
  whether it is the title's own loading of that stretch of mangrove.
- A hint, from VIctory-NVIDIA's code (main with its pull request 2455, and this change ported
  as `VICTORY_COPIES_FROM_PLACE=1`; worktree branch `copies-from-place`, not proposed), boat
  mission with port 1 on, about 12 frames a second, every second frame kept:
  - Run 311, without the change: "1.0 of 20" copies out of what shaders wrote. The mangrove
    shot stands from its first frame on.
  - Run 312, with the change: "20 of 20". The shot's first frame (5374) has the left trees
    gone and a dead tree, and it stands from the next one kept on.
  - Their code does not show the defect this fixes here, and with the change the cut is
    worse there. What may cause it: a source in place that the title's CPU writes is now
    read when the card runs the copy, and at a cut the CPU may already have written the next
    frame's bytes there.
  - Telling such sources apart is not at hand: memory in place has one host copy for the
    whole 174 MB heap, and `written()` is never set for it (`Shadow::gpu_writes` returns
    first).
  - Not proposed to VIctory-NVIDIA for that reason.

### Where the frame waits in town now (runs 313-315, 2026-11-29)

With the passes for several and the copies from place the card works 79 to 82 % of the
time for the process (run 309: 79.2 %; run 290: 90.3 %): the frame is no longer the card's
alone. A timeline of the town (run 313, `VICTORY_TIMELINE=200+260,4,...`, 8 frames) gives
the chain each present came out of, per frame:

| | ms |
|---|---|
| the card running submissions | 10.1 |
| sent, the card not started yet / between submissions | 2.4 |
| the title's own code on its rendering thread (outside our spans) | 8.4 |
| our translation of its list calls (`victory-list-*`, inside our list calls) | 3.8 |
| woken, not running yet | 1.1 |
| faults, refreshes, submitting | about 1.5 |

No one cause is left that is worth more than a few milliseconds. The eight translating
threads are each busy about 66 % of the time (run 309). Twelve of them
(`VICTORY_THIN_THREADS=12`, run 314) made the frame slower, 33.1 ms against 29.7 with eight
(run 315, the same town walk read from 150 s), so the eight stay.

FSR 4 `quality` in place of `native` (the picture made at 1280x720, `VICTORY_FSR_4K=quality`,
run 316, same walk and build): 30.3 ms a frame against 29.7 (run 315). The card does less
(busy 78 % against 86, 138 W against about 160), and the frame does not come sooner: the
pace is the processors' now. It stays `native`.

(The table's "sent, the card not started yet" was the timeline's own clock: the next
section.)

### The translating threads on a core complex of their own (`VICTORY_LISTS_COMPLEX`, runs 320-325, 2026-11-29)

All in town with run 290's line, Gapfels' save and the scripted walk, read from 150 s;
switches by turns of 10 s in one run (`VICTORY_AB`). The frame follows the scene's draws
(run 321: 13.8 ms and 2.4 ms more per 1,000 draws a frame, over 5,400 to 8,500), so each
switch is read off a fit of the phases' medians on the draws and the switches
(`ab-fit.py`, Tools; the standard error after the ±), and off the pairs of neighbouring
phases that differ by it alone.

**What was measured first** (run 320: a profile every 5 ms from 150 to 195 s, then
timelines of 6 frames at 205, 235 and 265 s; 31.3 ms a frame, the card's graphics engine
at work 78 % of the time):

- The hand-over to the card costs nothing. Every submission that found the card idle read
  as begun 3.0 ms after its sending (3.00 to 3.03 in all three timelines), and all 370
  submissions waited for "ended" on the card 1.7 to 2.9 ms after the wait for their fence
  had ended (nine in ten 2.87 to 2.90): the two clocks `GetClockCalibration` hands out lie
  2.9 ms apart here (vkd3d-proton 3.2.0, RADV). So "sent, the card not started yet" in
  run 313's table was the clock, and belongs to "the card running". The timeline now sets
  the card's clock by the waits for its fences and says by how much (`card_ahead` in
  `crates/victory-gpu/src/timeline/report.rs`). A submission sent behind another begins
  32 microseconds after it (the median), and some 18 are sent a frame.
- The submitting thread is at work or held up in its work for 91 to 100 % of a frame
  (1.2, 2.1 and 0 ms a frame waiting for a submission to prepare). The largest of what
  holds it up, in all three timelines: 3.5 to 4.1 ms a frame for the guards' lock taken
  alone in copies' refreshes (some 25 waits a frame of 150 microseconds), let go to it by
  its own six helpers doing the same and by the title's faults. Once in a while 15 ms for
  flights to land before a fill of upload memory reads what their shaders write (0.05
  such waits a frame, 0.7 ms a frame).
- The translating threads' profile is flat: 27 % of their samples waiting for work, 48 %
  in our code with no function over 4.2 % (a draw's table descriptors made in its heap
  slots: `make_listed`, `keep_ref`, `State::bind`, `lookup_reaching`, `view_at`), 5 % in
  vkd3d-proton, 4 % in Wine's Vulkan thunks, 3 % reading the clock for the diagnostics'
  counters. Nothing there to take out in one piece.

**Measured, and nothing** (left as they were):

- The guards' lock shared, and the journal in parts (`VICTORY_PORT_GUARD`,
  `VICTORY_PORT_JOURNAL`: renderer patches 6 and 7, measured before in the prison only,
  where the card was the wall). Run 321, 480 s, 8 or 9 phases of each of the four:
  -0.35 ± 0.38 ms and -0.31 ± 0.38 ms a frame. Off, as before.
- Our other threads (the submitting one, its helpers, the relay, the landing threads,
  vkd3d-proton's queues) kept to the first complex: -0.15 ± 0.31 ms (run 322), and with
  the translating threads on the second -0.18 ± 0.37 (run 325). The title's own threads
  kept to the first: -0.26 ± 0.37 (run 325). Set from outside (`ccd-turns.sh`, Tools).
- Six translating threads for eight (`VICTORY_AB`'s `VICTORY_THIN_FEWER`, diagnostics:
  the others sleep): +1.6 ± 0.35 ms a frame (run 323). Twelve for eight, all on the second
  complex (`VICTORY_THIN_THREADS=12 VICTORY_THIN_FEWER_THREADS=8`): +1.1 ± 0.35 (run 324;
  19 pairs: +0.9). Eight stay.

**What gains: the eight translating threads on the second core complex.** A Ryzen 9
9900X has two complexes of six cores, each with its own 32 MiB last-level cache. Every core
is of the same class and cache, so `VICTORY_FAST_CORES` asked for nothing, and Linux ran
the translating threads (each busy two thirds of the time) on either complex, among the
title's threads and the submitting one. Now each keeps to the last complex
(`place_list_thread` in `crates/victory-gpu/src/cores.rs`: an affinity mask, which Wine
hands on to Linux; the complexes are the last-level caches Windows' own call reports, here
`0x3f03f` and `0xfc0fc0`). Every other thread runs where it did.

| Run | How | With, against without | The fit | Neighbouring pairs |
|---|---|---|---|---|
| 322 | from outside, `taskset` | 26.9 against 29.1 ms (35.4 against 33.2 a second) | -1.96 ± 0.31 ms | -1.88 ± 0.42 (15) |
| 323 | `VICTORY_LISTS_COMPLEX` | 26.8 against 28.6 ms (36.6 against 33.6 a second) | -2.97 ± 0.35 ms | -2.85 ± 0.50 (15) |

(Medians of the phases' medians, 8 or 9 phases a side; frames a second from the phases'
mean frame.) Whole runs of 300 s one after the other, the same build, nothing else
switched: 27.0 ms a frame with it (37.0 a second; run 327), 30.2 without (33.1; run 328,
`VICTORY_LISTS_COMPLEX=0`), the card's graphics engine at work 90.2 % of the time against
78.3. Run 327 had fewer draws than most (5,900 a frame against 6,600): **at 6,800 draws,
by each run's own fit, 28.5 and 28.6 ms with it (runs 327, 326), 30.5 to 32.2 without**
(runs 315, 328, 320). The picture is whole (`cap-run323-lists-complex-six`,
`cap-run325-ccd-others` beside run 315's). No submission refused, no device lost and no
amdgpu timeout in runs 320 to 330.

Why it gains: a list call translated takes 3.2 microseconds with it and 3.8 without
(runs 326, 327, 329: 3.18 to 3.23; runs 315, 328: 3.81, 3.77; the log's "list calls
translated"), 146 to 168 ms of the eight threads a frame where it was 185 to 188. And
that work is what the frame waits for: in run 326's timelines all eight are at work at
once for 61 % of the time and none for 16 %, 5.7 on average, and the submitting thread
never waits for a submission to prepare. The frame is as long as the processors' work
for it: the title's, ours of the submissions, and the translating of 45,000 to 52,000
calls, the largest of the three.

**The card's side, measured with it** (the card works 85 to 90 % of the time now):

- FSR 4 `quality` for `native` (run 329): 28.2 ms a frame, the card at work 78 % of the
  time, 143 W. At the same draws -1.6 ± 0.6 ms against runs 326 and 327 (without the
  placement, run 316 against 315 and 328: -0.6 ± 0.6). Two frames a second for a softer
  picture: `native` stays.
- The order of the clamps (`VICTORY_PORT_CONSTANTS_ORDER`, with `VICTORY_ORDER_EPOCHS`
  on), run 330, 11 phases a side: +0.29 ± 0.36 ms a frame with the order (19 pairs:
  +0.39 ± 0.38). What run 299 put at 8.5 ms and run 303 left at about 2 is not there to
  take any more: VIctory-NVIDIA's pull requests 1775, 2433 and 1776 (clamp passes kept
  across waits, waits left out) have nothing to gain here, and were not ported.

On under Wine where the complexes' caches are alike (Ryzen 9 7900X, 7950X, 9900X, 9950X);
`VICTORY_LISTS_COMPLEX=0`: anywhere, as before (switchable in a run with `VICTORY_AB`). On
Windows, and where one complex has the stacked cache (the X3D ones with two complexes),
only where it is set to 1: neither was measured. One complex, or none reported: nothing
changes.

Not looked at: ten threads; a 16-core processor.

### Cheaper list calls: the fork's pull request 46 (UwUCammie, runs 332-334, 2026-11-29)

2,813 lines in `victory-gpu` alone: descriptor views read without their lock
(`VICTORY_VIEWS_LOCK_FREE`), a draw's dynamic table copied and its old views retired in
batches (`VICTORY_TABLE_BATCH`), a list's views kept from one recording to the next
(`VICTORY_LIST_VIEWS_KEEP`), host vertex, index, root-view and root-constant binds left
out when they are the same again (`VICTORY_BIND_CACHE`), a cache of reservations for the
write watch's askings (`VICTORY_ASK_RESERVATION`, `VICTORY_ASK_GAP_KB`), preludes from a
pool (`VICTORY_PRELUDE_POOL`), a copy's ranges read without its lock, smaller fresh
tables; all on by default, `=0` each for what was there before. Merged onto this branch
in a worktree, town as above, the translating threads on their complex:

- What a list call translated takes (the log's "list calls translated", read from 150 s;
  `thin-ab.py`, Tools): **2.87 microseconds with it (run 333) and
  3.24 without (run 334**, the run after it; runs 326, 327, 331: 3.22 to 3.28). In run
  332, its switches by turns: 3.10 with `VICTORY_VIEWS_LOCK_FREE` and
  `VICTORY_TABLE_BATCH` both off, 3.06 with the first, 2.96 with the second, 2.94 with
  both: the batches are half of it, and what has no switch the other half.
- The frame: neither switch shows in it by turns (run 332, 8 or 9 phases of each of the
  four: -0.05 ± 0.27 ms for the batches, +0.01 ± 0.27 for the views). Run against run at
  the same draws (each run's 5 s lines fitted on the draws and the build): -0.67 ± 0.33
  ms a frame for runs 332 and 333 against six runs of the branch before (325 to 327, 330,
  331, 334), -1.26 ± 0.62 for run 333 against run 334 alone. At 6,800 draws 27.2 and 27.9
  ms with it, 27.8 to 28.6 without: about one frame a second (2.4 to 4.4 %; its author
  measured -3.4 % on an RX 7900 XT).
- No submission refused, no device lost, no amdgpu timeout. In run 333's frame 2048 (the
  hero from the side, before the walk) his cheek has a bright patch that the same frame
  of runs 327, 330, 331 and 332 does not have; textures still come in at that moment
  (the pick-up is black in run 327's). Not looked into.

Merged (70a489cc). `victory-gpu`'s unit tests under Wine with it: 497 pass and 7 fail,
all of them among those that failed before ("The unit tests under Wine after these
changes": the three of `watch`, `descriptor::host`, `host::stamps`, `timeline::report`,
and `indirect`'s wide dispatches). `host::stamps`' one is the card's clock above: a
submission's times not within the PC's own.

### The trees' residue was null raw twins: the fork's pull request 45 (UwUCammie, runs 335-336, 2026-11-29)

The residue of "Trees that came and went with renderer patch 1" (the left trees of the
mangrove pan gone for one to ten frames where the subtitle changes, issue 41) was not the
copies from place. A buffer view the title makes gets a raw twin (`raw_twins`); a raw
view must begin on 16 bytes, and one whose view begins between two multiples of 16 was
made null under Wine (`move_raw`, which moves a staged one, never takes vkd3d-proton's
descriptors: "550 to 830 a frame that do not begin on 16 bytes (as many null)" in every
run of the day). The tree culling reads its second dispatch's list through such a twin
when the split leaves it off 16 bytes, reads zeros, and draws none of its trees. The pull
request (from avatarmanz's `06ddea0e`) makes the twin begin at the view's own dword
(`VICTORY_TWIN_EXACT`, on by default; `=0`: null, as before); AMD's hardware and RADV
read a raw buffer from any dword.

Boat mission as runs 307 and 308 (frames 2 apart around the pan), the branch at c08bf4c9
with pull requests 45 and 47 (47's switches off), one build:

- Run 336, `VICTORY_TWIN_EXACT=0`: frames 8314 and 8316 (the subtitle's change) have the
  left trees gone and a dead tree, as in runs 307 and 308; 553 null twins a frame.
- Run 335, with it: 0 null twins (542 a frame made from their own dword); none of the
  kept frames of the pan (8244 to 8272) has a tree gone. The camera of that run's pan
  looked at the mangrove more from the side than in runs 308 and 336, so it is the same
  moment but not the same picture.
- No submission refused, no device lost, no amdgpu timeout.

Merged (a734cf76). The guess above about sources in place that the title's CPU writes is
not needed to explain the residue.

### The fork's pull request 47 in town: no gain shown (UwUCammie, runs 337-339, 2026-11-29)

Three switches of the translator, all off by default and in the cache's key only when on:
`VICTORY_EARLY_DEPTH` (pixel programs whose console state asks for the depth test first
get `ForceEarlyDepthStencil`), `VICTORY_FAST_LEGACY_MUL` (the legacy multiplies as plain
IEEE ones: `0 × inf` is then NaN, not 0) and `VICTORY_FIRST_LANE_OPT` (broadcasts of
values already the same in every lane left out). Its author measured +9.7 % (+18.2 %
outdoors) on an RX 7900 XT, with the card at 93 %. The build of the section above, town
as in "Cheaper list calls", 300 s read from 150 s:

- Run 337, the three on, into a cache of their own (`victory-cache-pr47`): the warm-up.
- Run 338, the three on, warm: 24.6 ms a frame (median of the 5 s lines), 4,403 draws.
- Run 339, all off: 27.4 ms, 6,825 draws.

The walk did not keep to the same path: run 338 went into the tattoo shop (frame 8192),
run 339 stayed on the car park, hence the draws. Fitted on the draws (1.83 ms per
thousand, the three runs together): run 338 +0.55 ± 0.92 ms a frame against run 339 at
the same draws. Nothing is gained here while the processors set the pace. The kept
frames show nothing wrong (no black blocks, nothing missing), but they are not the same
pictures. Real refusals were not counted (`victory shaders` over all 25,790 was not run).
Not merged; the pull request left open with these numbers.

### The fork's pull requests 48-52 together: less processor, the card sets the pace (UwUCammie, runs 340-343, 2026-11-30)

Five pull requests on the processor's side, none behind a switch but 50's
(`VICTORY_BCPACK_OLD=1`), so measured as whole runs, all five merged together in a
worktree:

- 48: dynamic slots' resources kept without locks, dynamic CBVs and their raw twins written
  in place (about 31,000 `CopyDescriptorsSimple(1)` a frame fewer, by its author's count),
  `DynamicSlots` in 8 shards, the `LOOSE` windows cached in `FOUND_RANGES`, `Batch::flush`
  amortized as `refresh_front` is.
- 49: SSE2 `memmove` and small copies in `apps/victory/src/memcpy.rs`, `texture::digest`
  unrolled (the same 128 bits, so the texture store stays valid), `Shadow`'s hot fields in its
  first cache lines, the submission's scan fused with `ask_once`, a per-thread cache before
  `defer_refresh`'s lock.
- 50: a bit-exact AVX2/BMI2 BCPack decoder (from elaboratecl/VIctory-AMD-4K) with the
  BC7 modes 4/5 rotation fix.
- 51: `watch::Notes::all_below` skips the shards nothing was written in, without their lock.
- 52: `victory_safe_copy` in AVX2 (we build for x86-64-v3, so it is the one used), fault
  exits kept.

Unit tests under Wine: 500 pass, 5 fail, and the same 5 fail on the branch without them
(`views_are_made_beside_the_heap_and_copied_in`, three of `watch`, one of `timeline::report`);
`memcpy::tests` 2/2, `victory-formats` bcpack 13/13.

Town as in the section above (the same line, 300 s read from 150 s), the runs one after
the other:

| Run | Build | ms a frame (median) | Draws | Against run 341 at the same draws | Processors busy | List threads |
|---|---|---|---|---|---|---|
| 340 | with 48-52 | 26.1 | 6,478 | -0.43 ± 0.60 ms | 10.8 | 50 % each |
| 341 | the branch | 26.8 | 6,645 | | 11.4 | 55 % each |
| 342 | with 48-52 | 25.6 | 6,747 | -0.48 ± 0.61 ms | 10.7 | 50 % each |

The processors do about 6 % less for the same walk, but the frame is barely shorter: the
card is busy 90-92 % of the time for the process in all three, where it was about 80 % in
runs 309-315. The pace is now mostly the card's (its own count says 100 %). The three runs
of today are also about 0.5-1 ms shorter than yesterday's at the same draws (run 341
against 339 and 334), with nothing changed but a reboot.

Boat mission (run 343, frames 2 apart around the mangrove pan, 7,800 to 8,800): the left
trees are there in every kept frame through the subtitle's change ("À te contrôler." to
"Mec, c'est l'avion ?", frames 8,613-8,639), 0 null raw twins of 517 a frame not on 16
bytes. No card hang in the four runs. Merged (0ba3961f, 36ac59c4, 3183a710, f401f80c,
651822de).

The lamp-post shadows' flicker (#43) and the character's shadow as a rectangle (#44) were
gone in runs 340 and 341 alike, so not by these: most likely by pull request 45 (null raw
twins, above), not isolated by a run with `VICTORY_TWIN_EXACT=0`.

### FSR 4.1.2 from AMD's driver, and no RDNA 3 workaround (runs 344, 345, 2026-11-30)

The FSR 4 a title gets under Proton is the one in `amdxcffx64.dll`, which Proton's
`amdxc64.dll` loads by name. The prefix's is Proton Experimental's of 2026-06-24 (2.3.0.2913,
the same one Cyberpunk 2077's prefix has here): "4.1.1 *, 3.1.5, 2.3.4", 4.1.1 with an INT8
path for RDNA 3 cards (Valve's update of June 2026), hence `VICTORY_FSR_VERSION=4.1.1` so far.
`DXIL_SPIRV_CONFIG=wmma_rdna3_workaround` (vkd3d-proton's stand-in for the FP8 matrix
instructions this generation lacks) was set since run 79.

- Run 344, the branch (dbbea286), 4.1.1, the workaround left out: the town as in the
  section above, 26.4 ms a frame, +0.13 ± 0.68 ms against run 341 at the same draws (the
  workaround on, without 48-52); the kept frames as run 342's.
- Run 345, the same with AMD's 26.11.2 driver's `amdxcffx64.dll` (2.4.0.4541, taken from
  `Packages/Drivers/Display/WT6A_INF/B026806/` of the installer from drivers.amd.com) beside
  `victory.exe` (the application's folder comes before `system32`), the workaround left out,
  no `VICTORY_FSR_VERSION`: the log has `provider="4.1.2 *"`, 27.0 ms a frame at 7,136
  draws, -0.03 ± 0.67 ms against run 342 at the same draws. The user found the picture
  better than with 4.1.1.

No card hang. `scripts/play-1080p.sh` now leaves the workaround out and, when
`~/.local/share/victory/amdxcffx64.dll` (or `FSR4_LIBRARY`) exists, copies it beside
`victory.exe` and asks for 4.1.2; without it, Proton's 4.1.1. The measurement line
`line-290.txt` keeps 4.1.1 with the workaround, so runs stay comparable with the ones
before.

### The fork's pull request 63: less processor again, the frame the card's (UwUCammie, runs 348-351, 2026-11-30)

One commit on the three threads that do the most besides the title's: the list threads (a
per-thread count for `port_cbv::in_place`, a 1,024-entry front cache before `ListViews`'
map, the twin bits of a table set once per 64 slots, root SRV/UAV slots kept through
`kept_dynamic` instead of `kept[index]`'s lock, a dynamic slot's stride word left alone
when zero since `null_dynamic_many` now clears the non-zero ones before release, in-place
copies kept rather than refreshed by `ByCopy` and `Step::Refresh`), the submitting thread
(clean front spans dropped before their `Arc` is cloned, `unguard` in one `VirtualProtect`
for contiguous blocks, duplicate pages dropped in `ask_one_wave` and `ask_ahead_held`,
`texture::digest` two blocks a turn, the same 128 bits) and the relay (one null, retire and
release for every flight of a landing, `bury`'s drops on a thread of their own,
`victory-bury`, a reused tiling buffer for texture read-backs). No switch: measured as whole
runs, the merge of the pull request onto cad03a73 in a worktree against the branch.

Unit tests under Wine: 444 pass, 4 fail, the 4 that fail on the branch too
(`views_are_made_beside_the_heap_and_copied_in` and three of `watch`).

Town as in the sections above (300 s read from 150 s), one after the other:

| Run | Build | ms a frame (median) | Draws | Against run 349 at the same draws | Processors busy | List threads | Relay |
|---|---|---|---|---|---|---|---|
| 348 | with 63 | 27.4 | 7,129 | +1.06 ± 0.75 ms | 10.6 | 47 % each | 18 % |
| 349 | the branch | 26.1 | 6,588 | | 11.0 | 50 % each | 13 % |
| 350 | with 63 | 25.7 | 6,940 | +0.24 ± 0.74 ms | 10.7 | 48 % each | 18 % |

The processors do about 3 % less for the same walk (the list threads 2-3 points each), but
the frame is not shorter: the card's gfx engine is busy 89-92 % for the process in all
three, so the pace is the card's, as after pull requests 48-52. The relay thread is busier
(13 % to 18 % of a processor), not less as its author saw on a 7900 XT: not looked into.
Its author measured 21.9 to 25.5 fps in an outdoor scene; a machine whose processors set
the pace may see that, this one does not.

Boat mission (run 351, frames 2 apart from 7,800 to 8,800): the mangrove pan came about
155 frames later than in run 343 (8,758-8,800), and its left trees are there in every one
of them, through the subtitle's change; 0.0 null raw twins of 569 a frame not on 16 bytes.
The log's warnings are the branch's, in the same numbers. No card hang in the four runs.
Merged: less processor work, the same picture.

### Small fixes from other builds: a freeze, TVs and calls, retired objects, XAsync, DRED (issue #54, runs 352-357, 2026-11-30)

Six ports, a commit each:

- **A wait for landings that never ends** (trustno1-coder/VIctory-NVIDIA #1591, 101Leafy,
  `afe65856`): `relay_wait` with the line empty and not settling, its wait still not met,
  gives up (no landing would wake it again), said once and counted on the relay's frame line
  ("waits for landings given up with nothing left to land"). Never fired in runs 352-357.
- **`XAsyncGetStatus` racing a completion** (readmet3xt-lab/foxhound PR #23, in their
  v0.8.1): a waiting call returns the result the completion published, no longer `E_PENDING`
  read while the provider's cleanup runs; a completion claims the call first and runs cleanup
  without a lock. Their regression test comes with it and passes.
- **TVs, phone calls and reverb** (VIctory-NVIDIA `eca45ac2`, Yve, and its follow-up
  `03183b82` that ramps the gain from `beginScale` to `endScale`): the audio DSP computes the
  title's mono convolutions of 1,024 frames instead of giving zeros. `VICTORY_DSP_CONVOLVE=0`
  turns it off, `VICTORY_DSP_GAIN` scales it (default 2). 151 such streams were computed in ten
  minutes of town (run 352), 101 to 107 in three minutes of the boat mission, none with the
  switch off (run 355). Not checked by ear: the game's own stream, recorded with
  `parec --monitor-stream` (`tools/audio-rec.sh`), is not the same sample for sample between
  two runs of the same build, and its level is the same within 0.1 dB with and without
  (-27.2 dBFS in all five boat runs), so a recording does not tell the reverb apart.
- **Retired objects** (readmet3xt-lab/foxhound `VICTORY_BURY_ASIDE`, v0.8): the fork's pull
  request 63 already drops them on a `victory-bury` thread; this adds foxhound's off switch
  (`VICTORY_BURY_ASIDE=0`: dropped by the caller as before) and its bound (while more than a
  million wait for that thread, the caller drops its own, said in the log; never reached here).
- **DRED report** (lobomfz/VIctory-xmem `fe13f182`): `log_removal_context` behind a `Once`,
  so a second thread that finds the device removed waits for the first one's report rather
  than ending the process before the device-removed data is written to the log.
- **A title assertion** (eikkapine/victory-amd `ecd57c1d`): the `int3` at `+0x4dcbc9d`,
  between a `jmp` back and a `jmp` to its function's exit, made a `nop` (it ended play on
  Windows 10 with an RX 7600). Never seen here; the bytes match our title (`done=Done` in the
  log). `VICTORY_ASSERT_NOP=0` leaves it.

Unit tests under Wine: victory-gpu 444 pass and the branch's same 4 fail; victory-hle 174
pass and 2 fail, victory-loader's 56 pass and its `load_probe` test fails, all three for this
prefix's reasons (Wine's `ws2_32` has no `WSAConnectByList`, the temporary folder is not NTFS,
a cargo spawned from a test). The XAsync and DSP tests all pass.

Town, ten minutes (run 352, the play settings): 25.2 ms a frame (median), no card hang, no wait
given up, 249 warnings in the log against 247 in run 348. Boat mission from our own save (a
scene that starts with the load), three minutes each, frame times from MangoHud's log
(`MANGOHUD_CONFIG=...,autostart_log=1,log_interval=0`), the first minute:

| Run | Retired objects | p99 ms | Frames over 60 ms | Over 100 ms |
|---|---|---|---|---|
| 353 | on their thread | 62.7 | 23 | 2 |
| 356 | on their thread | 59.1 | 19 | 3 |
| 354 | by the caller (`=0`) | 59.6 | 18 | 5 |
| 357 | by the caller (`=0`) | 58.7 | 19 | 4 |

The same within run-to-run spread: foxhound's 533 → 100 ms at a scene start does not show on
this machine, where the frame is the card's. The thread stays the default (it came with pull
request 63, measured there); the switch is for comparing. All six kept.

### The shores: sand drawn, and with its own texture (issue #55, runs 358-373, 2026-11-30)

Four picture fixes from other builds were tried; two are kept.

- **Kept: the terrain's mesh records** (Slaktarn700/SlaktarnVI `69902468`, after
  ReTerryDavis/ReVIctory `f1654756`; VIctory-NVIDIA #996 is the same fix). The indirect mesh
  records the terrain's tessellation counts itself are `(n, 0, 0)`; the clamp multiplied the
  counts out and ran nothing, so the sand of beaches and banks was never drawn and the water
  met a dark band under the trees. Now a mesh record with a first count is run as
  `(n, 1, 1)`, in the clamp of one record and the batched clamp alike.
  `VICTORY_MESH_ONE_DIM=0`: as before. (Run 266 saw "no visible change" in the boat; it never
  faced a bank in the shot below.)
- **Kept: the terrain's page table** (readmet3xt-lab/foxhound `39e33eb0` = VIctory-NVIDIA
  #1183, seabed-dev, `cfa18bfb`). An unordered-access texture with neither the target nor the
  depth flag, of at most 1 MiB with its levels, gets its host copy when a view of it is
  written into a view heap: the terrain's page table is only ever taken from the heap by an
  index, no list names it, and its slot waited for the whole run, so every lookup gave page 0.
  `VICTORY_UNORDERED_NOW_KB` sets the size (1024 by default; 0: as before). Reached with
  `VICTORY_PORT_DESCRIPTORS=1`: the log's count passed 256 in each run with it.
- **Not kept: small textures back to back** (VIctory-NVIDIA #1264, `71add4c9`): a view no
  longer makes a neighbour that starts inside its first 4 KiB stale when their bytes do not
  meet, and views at address 0 are left out. Its effect shows in the log (the first 48 stale
  views said were all at address 0 without it, true replacements with it), but no frame here
  changed: no black walls on far buildings either way. On tag `archive/i55-held`
  (`VICTORY_STALE_TEXTURES=head` there is the rule before).
- **Not kept: the packed light read as bytes** (n-romanovich/NVIctory `19a45d19`): a view
  placed on a texture the card writes copied again when the list had uploaded that view from
  title memory first. The 59 such views of each run (R9G9B9E5, `read_as=67`) are reached, but
  no frame changed. On `archive/i55-held` too (`VICTORY_ALIAS_AFTER_UPLOAD=0`), with the list's last
  source per view cleared with the list, which NVIctory's version does not do.
- SlaktarnVI's texture fixes of the same commit (no title-memory write lost, a card copy no
  longer overwritten: `texture.rs` +993, `shadow.rs` +1,415, a new `shadow/pending.rs`) are
  built on their own upload bookkeeping, far from ours, and nothing seen here points to them:
  not ported, a session of its own if a symptom comes up.

The boat mission from a copy of our save, every eighth frame kept, at the shot "Les
milliardaires. Le mec grave drôle de Dad Mom. Tous !" (about 5,650 frames after the first of
the world), one run per setting:

| Run | Setting | The bank behind the boat |
|---|---|---|
| 358 | all four off | no sand, a dark band at the water |
| 359 | all four on | a beach of sand along the bank |
| 362 | all but the mesh records | no sand, the dark band |
| 363 | all but the page table | sand, in diagonal strips of one tile repeated |
| 364 | all but the neighbours | as 359 |
| 365 | all but the packed light | as 359 |

The pictures are in `~/Games/victory-logs/i55-pictures/` (`shore-pair.png`, `iso.png`,
`zoom.png`). The town walk never faces a shore; its frames (runs 360, 361) show nothing broken
either way.

Town as in the sections above (300 s read from 150 s), each run's 5 s lines fitted on the
draws: with the two kept against both off, +0.50 ± 0.51 ms a frame (runs 370-373, the medians
25.2 and 25.8 against 25.3 and 26.0 ms); with all four against none, +0.84 ± 0.47 (runs
366-369); the eight together, +0.70 ± 0.35. The card's gfx engine is 90-92 % busy in all of
them: if there is a cost, it is the ground now drawn. Unit tests under Wine: victory-gpu 446
pass with the three new tests, the branch's 4 fail, and
`ask_one_wave_groups_by_reservation_and_caches_unwatched` once (it passes alone, 3 of 3). No
card hang in the sixteen runs.

### mimalloc and `VICTORY_TEXTURE_HASH_EVERY`: the fork's pull request 64 (UwUCammie, runs 374-375, 2026-11-30)

Two of issue #58's leads, both off unless asked, so merged without changing the default
build or run:

- **mimalloc for our own Rust code**, a build feature: `cargo xwin build ... --features
  diagnostics,mimalloc`. `crates/victory-gpu/src/heap.rs` picks mimalloc or the system's
  allocator once, at the first allocation, without allocating (`VICTORY_ALLOCATOR=system`:
  the process heap, as before, in the same binary). `override` is off: the title, its CRT,
  vkd3d-proton and the driver keep Wine's process heap. In diagnostics builds `copystat`'s
  counting allocator wraps it, so `OWN` and the big blocks are still counted. Every
  `Box::into_raw`/`from_raw` pair of ours stays in our code (checked: none is freed by the
  title or with `HeapFree`).
- **`VICTORY_TEXTURE_HASH_EVERY=<n>`**: how many frames between the hash checks of a guarded
  texture, 8 by default (the constant before). With `VICTORY_AB=<s>,VICTORY_TEXTURE_HASH_EVERY`
  it alternates the given value (64 when none) with 8.

Town, one run per allocator with the same binary (300 s read from 150 s), each with
`VICTORY_AB=10,VICTORY_TEXTURE_HASH_EVERY`:

| Run | Allocator | ms a frame (median of 5 s lines) | Draws | Hash every 64 against 8 (`ab-fit.py`) | Processors busy | RssAnon |
|---|---|---|---|---|---|---|
| 374 | mimalloc | 26.1 | 7,273 | +0.19 ± 0.23 ms | 11.0 | 7.4 GB |
| 375 | system | 26.8 | 7,254 | -0.47 ± 0.27 ms | 10.9 | 6.8 GB |

mimalloc against the system's allocator at the same draws: -1.05 ± 0.73 ms, under two
standard errors from one pair of runs, with 0.6 GB more of anonymous memory; the card's
gfx engine was 93 and 91 % busy, so the pace is still the card's. Hashing every 64th frame
instead of every 8th: nothing either way. Texture refreshes cost only 3.8-4.4 ms a frame
over all threads here, against 31 ms in its author's outdoor scene, where 64 gave 18.7. Its
author measured mimalloc at 49.5 against 53.8 ms a frame on an RX 7900 XT. No card hang.
At the user's request both were then made the play settings (8fa846a6): mimalloc a default
feature of `victory` (`--no-default-features` leaves it out, `VICTORY_ALLOCATOR=system` at
run time), `VICTORY_TEXTURE_HASH_EVERY=64` in `play-1080p.sh`.

### Issue #58's other leads: all neutral in town, the card sets the pace (runs 376-379, 2026-11-30)

Six switches ported from other builds, each read through `ab::pick`, and measured together
in town (600 s read from 150 s, `VICTORY_AB=10` with the six; the order reversed in the
second run so that each is a low, often-flipped bit in one of them), on top of pull
request 64 and `VICTORY_TEXTURE_HASH_EVERY=64`. The effects below are `ab-fit.py`'s, at the
same draws, from the run where the switch flips most often:

| Switch | What it does (source) | Effect (median) | Seen working |
|---|---|---|---|
| `VICTORY_MAPPED_BATCH` | new card memory's mapping waited for once before the lists that can name it, not at each allocation (dankxylese/leotux 652f6a85) | -0.23 ± 0.23 ms | 14,638 of 21,600 barriers found the copy done |
| `VICTORY_LAND_ASIDE` | landed host lists reset by the late helper, not the submitting thread (TaynanGT/Vice-Tay d0766573, VIctory-NVIDIA #1298) | -0.29 ± 0.22 ms | submitting thread 0.00 ms, helper 2.03 ms a frame |
| `VICTORY_FILL_PLACED_SOURCE` | a fill behind a copy out of upload memory reads the copy's source (MJ26gaming ea241db3) | +0.19 ± 0.23 ms | never: 0.0 fills a frame; town's fill waits come from shader writes declared over the range |
| `VICTORY_TEXTURE_IDLE_BACKOFF` | a guarded texture's hash turns come further apart while they find nothing (readmet3xt-lab/foxhound #83) | +0.22 ± 0.25 ms | 4.9 to 1.5 MB hashed a frame |
| `VICTORY_LATE_WAIT_LISTS` (AB: 512) | more host lists in the air (SlaktarnVI #15) | +0.26 ± 0.25 ms | |
| `VICTORY_NARROW_BARRIERS` | placed copies' barriers scoped to copies, the title's barrier groups to their stages, read-to-read transitions skipped (VIctory-NVIDIA #799, 5cd5faff) | +0.06 ± 0.25 ms | 742.6 group calls narrowed, 14.7 left out a frame |

The card's gfx engine was 93-94 % busy in both runs: what these take off the processors
does not shorten the frame here. No picture changed in the boat mission with all six on
(run 379), and no card hang. Not merged (neutral); the six are on the fork's branch
`i58-held` then; merged on 2026-12-04, off by default (see "Held changes merged off" below), for a machine whose processors set the pace.

Merged, as changes of speed with the same result: `Shadow::take` compares by words with
AVX2 (`word_runs`, leotux 54b3420d; `word_runs_are_the_dword_runs` holds them equal),
`HOST_WRITTEN` behind a `RwLock` (VIctory-NVIDIA #2226), `forward_fill`'s search bounded by
the list's first placed copy (`placed_first`, VIctory-NVIDIA 17f47a35), and `VICTORY_AB` able
to flip `VICTORY_LATE_WAIT_LISTS` to 512.

Renderer patch 1 in town (lead 3): `VICTORY_PORT_CONSTANTS=0` (run 378) is +6.05 ± 0.31 ms a
frame at the same draws against runs 376-377, the card 75 % busy instead of 93: patch 1
stays on.

Unit tests under Wine: 451 pass, 4 fail, the four that fail on the branch.

### Faces and characters: issue #56's leads (runs 380-386, 2026-11-30)

Ported from other builds, on top of pull requests 71 and 72. Pictures: the prison's
interview and the boat mission's cutscene from a copy of our save, `VICTORY_CAPTURE_WORLD=1`,
the same shots found across runs by picture likeness (cutscenes run on time, so frame
numbers do not line up), brightened before judging. Cost: two town runs, `VICTORY_AB=10`
with five switches, the order reversed in the second (runs 384, 385), read with
`ab-fit.py` from the run where the switch is a low bit.

| Change | Source | Seen working | Cost in town (median fit) | |
|---|---|---|---|---|
| BC7 dictionary entries: all 32 index slots read in order, the word after the widths being pixel 0's | VIctory-NVIDIA #1408 (checked against `BCPack.dll` by its author) | `bc7_dictionary_indices_line_up` now checks that layout against our tables, and passes | (no switch) | merged |
| `VICTORY_DSTORAGE_STAGED` (on; `all` also plain reads; `0` off): zlib and BCPack requests decoded into a worker's own buffer, then copied into title memory in one go: nothing half-decoded for the card to read | n-romanovich/NVIctory 5add7358, its `dstorage.rs` only | 17.7 GB staged in 150 s at the boat, 16-18 s of copying on the loading threads (1.0-1.1 GB/s) | -0.70 ± 0.52 ms | merged |
| `VICTORY_THIN_BAKE` (on): the decoration bake's programs known by name (`PS_BakeDecorations_*`, `PS_DecorationBlend_*`), not by four hashes; under `VICTORY_THIN` a list that binds one has its calls translated at the call | fcompanies c63780a7 with MJ26gaming 10ac68f9 | 12 log lines (up to 128 lists) of bake binds per run, each bake program logged once, none of them among the four old hashes | -0.70 ± 0.32 ms | merged |
| `VICTORY_KEPT_SWEEP` (on; `0` counts only; a number from 2: frames): a slot kept on another texture by `VICTORY_KEEP_SHOWN` and still on it 120 frames later with the title's record unchanged is remade from its new view | MJ26gaming 7b0084ab + 0cccaf65 | 1,835-1,895 slots remade at the boat, 311-476 in town; the sweep 5 µs a frame | +0.16 ± 0.47 ms | merged |
| `VICTORY_KEEP_SHOWN=checked`: a slot moved to a texture of the same description elsewhere is kept on the old one only if the first and last 4 KiB of both are equal, neutral otherwise | VIctory-NVIDIA #280 (#2102 would make it the default) | run 383: 249 kept, 66,832 shown neutral | (separate runs) | merged, off: the default stays 1, as on VIctory-NVIDIA's main |
| `VICTORY_COPY_CLIP`: a texture copy larger than its destination level cut to it | MJ26gaming 73774182 | never: 0 copies cut at the boat or in town | -0.56 ± 0.58 ms | merged 2026-12-04 |
| `VICTORY_SKIN_FILL`: skin's probe atlas given the light stand-in's value | BrayanOfficiel 7591da38 (Dathinel 1a57fd88) | fills every frame, ~2,000 skin draws in 10 s; but no picture changed: the office and the hairdresser's close-ups (runs 380, 381) differ by less than 1 level in 255 on the faces | -0.65 ± 0.24 ms | merged 2026-12-04 |
| `VICTORY_PORT_LATE`: pages learnt by card-step learning booked, and placed in port 1's in-place area at the next run | SlaktarnVI 4e355e19 | not run | | held (`i56-held`), off |

Not ported:

- `VICTORY_GROUP_COHERENT` (VIctory-NVIDIA #2664, wrong expressions on AMD under Proton,
  which needs `VKD3D_DISABLE_EXTENSIONS=VK_EXT_descriptor_heap` as well): it aims at the face
  network's formula program `0aa7934094794dbf`, which `VICTORY_RAW_TYPED_LOADS` has read
  through raw loads here since 2026-11-27 (point 11 of the list above, run 117: lips follow
  the lines), with descriptor heaps on.
- `VICTORY_LAND_ECHO=0` (Raptorbk45 997aa3ad, faces without skin in the boat cutscene on an
  RX 9070 XT): the defect does not show here; faces have their skin in runs 379-386.
- The lips (fsrajner c36478c3; the fork's pull request 74, UwUCammie) belong to issue #67
  (translator).

The shiny, "plastic" skin seen in the office and at the hairdresser's is neither
`VICTORY_SKIN_FILL` nor the reflections' stand-in: `VICTORY_AMBIENT_SPECULAR=0` (run 382)
leaves the cheeks as they are and blots the picture frames' glass. Left aside.

### Heap sync by port 2's marks: the fork's pull request 73 not merged (issue #66, runs 389-390, 2026-11-30)

UwUCammie's pull request 73 (`VICTORY_HEAP_SYNC_MARKS=1`, off by default): with port 1 under
Wine the title's view heap lies in the home pages the write watch does not track,
`Heap::written` is `None` and `sync_heaps` passes the heap over without a word. Then the
records the title stores as bytes reach the host heap only through a draw's own table.
Their line shows all plants gone for one frame about 1.5 times in 1,000 frames (0 in 3,572
with the switch), for 25 → 19-21 fps.

Two town runs (shared save, `play-1080p.sh` settings, 450 s), `VICTORY_AB=10,VICTORY_HEAP_SYNC_MARKS`,
pop watch over seconds 150-440, the order reversed in the second (`VICTORY_AB_FIRST=1`). Built
on `8c8a0e91` + the pull request, so on top of pull requests 71 and 72: no crash or lost
device in either run, no amdgpu line in the kernel's log, and the pop watch's lines with
`VICTORY_UI_PLANE_720`.

- **It does what it says.** The line `renderer port 2 (VICTORY_PORT_DESCRIPTORS=1) per frame`
  reads 0 slots told in every phase without the switch (as in runs 379-386). With it, ~85,000
  slots told a frame in ~21 takings, its fallback looking at 16 pages whole and finding ~200
  view records a frame that no store told of.
- **Cost** (`ab-fit.py <log> 150`, fit on draws): run 389 +1.05 ms (se 0.27; pairs +1.05,
  se 0.23), run 390 +0.88 ms (se 0.34; pairs +0.79, se 0.45). About 4 %, far less than on their line.
- **Blips: no change.**

| Pop watch (frames of one phase only) | without | with |
|---|---|---|
| run 389 (without first): frames, with blips (blocks) | 4,471, 191 (326) | 4,557, 189 (309) |
| run 390 (with first) | 4,416, 181 (292) | 4,250, 199 (333) |
| both: share of frames with blips | 4.19 % | 4.41 % |
| frames with blips of 3-7 blocks / 8 or more | 59 / 1 | 54 / 0 |
| frames with lone blocks (both runs) | 6,306 | 6,110 |

  No frame of either side looks like their gap (every plant gone at once). The blips seen
  (pictures from `VICTORY_POP_FOLDER`, the blocks found again by the watch's own test,
  brightened) are cloud edges while the camera turns, where the frames before and after
  happen to agree. The one blip of 17 blocks (run 390, frame 5591, without) is the whole
  picture moved by a few pixels for one frame: the differences are only the edges of door
  frames and signs, and the textures are all there.

Not merged: within this walk, by day, it costs ~1 ms and changes nothing seen. Left open
as a lead. Their gap pulses the exposure at night, which this walk does not reach. Whether it
bears on the faces of #56 or the trees of #41 is not known.

The pull request's second version (e5a307e2: only the texture views picked by index, the draws' own tables skipped),
runs 453-456 (2026-12-01, `VICTORY_AB=10,VICTORY_HEAP_SYNC_MARKS`, both orders): port 2 tells ~79,000 slots a frame in
town with it. Town +1.18 ± 0.57 and +1.24 ± 0.49 ms on the frame, the submitting thread +1.45 and +1.29 ms; the boat
+1.1 ± 2.2 and -2.6 ± 1.6 ms (noise). So it costs about what the first version did here, and its gap (the deck of
Jason's house at night, idle cameras) is a place no save of ours reaches. Still not merged, the PR left open.

Kept from this work (diagnostics builds only): the pop watch counts per `VICTORY_AB` phase,
whichever switches it changes, and only over three frames of one phase (it was
`KEEP_SHOWN`/`UPLOAD_AHEAD` only); `VICTORY_AB_FIRST=<n>` numbers the phases from n (1 with one
switch: on first; for switches read through `ab::pick`); `VICTORY_POP_SAVE=blips` saves pictures
around blips only (in town lone blocks are in ~70 % of frames, and used up the 200 sets in
13 s in run 389).

### Kept write-watch refusals in, guards set ahead out: the fork's pull request 69 (UwUCammie, issue #59, runs 391-444, 2026-11-30)

UwUCammie's pull request 69 takes sources 1 and 3 of issue #59, each behind a switch read through
`ab::pick`, both on by default:

- `VICTORY_REFUSED_KEEP` (`=0`: every asking goes to the kernel, as before): the page ranges
  `GetWriteWatch` refuses are kept per thread for 64 frames and not asked again; memory given
  to the title there (`title_memory_allocated`) drops them, with VIctory-NVIDIA #3779's count
  of allocations read before the kernel is asked and checked before the range is kept.
- `VICTORY_GUARD_BATCH`: the view-memory ranges a submission refreshes are guarded in one
  pass on the submitting thread, right after its asking (`watch::guard_ahead`, after
  foxhound's pull request 80), the ranges held together, the written blocks noted in the
  journal and published, so that the refreshes find them by their bits.

**Landed: `VICTORY_REFUSED_KEEP` alone** (`2b38c3cf`, UwUCammie's code as it is in the pull
request, and `d18e642a`). Neither switch shortens the frame; this one is seen acting, costs
nothing measured, and leaves the picture as the branch has it. **`VICTORY_GUARD_BATCH` is
not merged**: it takes waiting off the threads beside the submitting one and gives that one
2.3 ms more processor time a frame, and the only two runs of 54 at the boat in which the
man had no beard had both switches on (below; not shown to be its doing).

**Read for a missed write** (a stale copy on screen is what either could cost):

- The count of allocations does close the race between the kernel's refusal and the keeping.
  The asker reads the count, asks, marks the range's megabytes, checks the count, keeps; an
  allocation is made, counted, looked up among the marks, listed. A stale refusal that stays
  would need the count's bump after the check and the look before the mark, which the two
  orders forbid.
- Memory freed and allocated again at the same address: freeing only makes more refusals
  true; the allocation drops what is kept (the marks are never cleared). Under Wine a refusal
  can turn into an answer only through a new reservation with write watch, and the title
  gets those from `XMemVirtualAlloc` alone, which tells.
- One gap, closed (`d18e642a`): write-watched memory of our own (`upload::reserve`: the
  lists' upload arenas, `memory.rs`'s directory and arenas) was told to nobody. It is now
  (`watch::watched_memory_made`). A copy told "not watched" from a kept refusal stays so for
  good and is copied whole at every refresh.
- `guard_ahead` takes its locks in the order `writes` and `guard` do, with
  `VICTORY_PORT_GUARD=0` as with `=1` and `VICTORY_PORT_JOURNAL=1`, and publishes a block only
  after its note is in the journal, both with the ranges held: no missed write was found in
  it by reading. It differs from a refresh's own asking in that the kernel is not asked
  first, that it guards a copy's whole span and not only what the refreshes ask about, and
  that the guards' lock (`VICTORY_PORT_GUARD=0`) is not let go between ranges while, past 32
  ranges, everything is held for the pass.

Unit tests under Wine (the test prefix, one thread): the pull request's and two added
(`refused_keep_asks_again_where_watched_memory_took_the_address`,
`refused_keep_is_told_of_our_own_watched_memory`) pass with `VICTORY_PORT_GUARD=0` and with
`=1` + `VICTORY_PORT_JOURNAL=1`; what fails is what fails on the branch (3 and 5 of the
`watch` tests). Clippy with `-D warnings`, both feature sets, and the CI are clean, for the
whole pull request (`i59-pr69`) as for what landed.

**Town** (shared save, `play-1080p.sh` settings, `VICTORY_AB=10` with both switches: runs 391
and 392 of 600 s, the order reversed in 392; run 393 of 450 s with the pop watch and a
timeline). `ab-fit.py <log> 150` for the frame, `phase-lines.py` for the report lines, each
switch's frame from the runs where it is the low bit; the ranges are over the three runs:

| A frame, at the same draws | `VICTORY_REFUSED_KEEP` | `VICTORY_GUARD_BATCH` |
|---|---|---|
| Frame | +0.56 ± 0.62 ms (run 391), -0.08 ± 0.17 (run 393) | +0.19 ± 0.30 ms (run 392) |
| Askings the kernel refuses | 324-331 → 15-18 | unchanged |
| Time in kernel askings, all threads | -2.1 to -3.3 ms | unchanged |
| Texture refreshes, all threads | -2.4 to -3.6 ms | unchanged |
| View ranges answered block by block | unchanged | 204-245 → 26-41 |
| The refreshes' waiting for the guards | unchanged | -15 to -18 ms (19-25 → 3-6) |
| Waits for the guards' lock, all threads | unchanged | -125 to -200, -9 to -17 ms |
| Submitting thread: its asking | unchanged | +3.0 to +4.3 ms (2.0-2.6 → 4.8-6.6) |
| Submitting thread: its refreshes | -0.2 to -0.6 ms | -3.5 to -4.2 ms |
| Submitting thread worked (the three runs together) | -0.6 ± 0.3 ms | -0.6 ± 0.3 ms |
| Submitting thread's processor time (`cpu-ticks.py`) | unchanged | +2.3 ± 0.13 ms |
| The process's processor time, of ~270 ms | -0.1 ± 2.9, -1.7 ± 2.9 ms | +2.8 ± 3.0, -5.7 ± 2.8 ms |

The card's gfx engine was 89-95 % busy, and of the timeline's twelve frames seven have "the
card running submissions" (13-20 ms) at the head of their chain. The refusals the first
switch saves were not the submitting thread's: nearly all of their time was inside texture
refreshes, on other threads. The second moves the guarding from the refreshes to the
asking, on the same thread, which then changes the protections itself instead of waiting
for the threads beside it.

**The boat mission's cutscene**, the same A/B (runs 398, 399; 280 s read from 80 s, 19
phases each): `VICTORY_REFUSED_KEEP` -0.19 ± 0.64 ms, `VICTORY_GUARD_BATCH` -0.03 ± 0.62 ms;
refused askings 380-390 → 12-20 a frame. The card paces there too: gfx engine 90-91 % busy,
the submitting thread waiting 16 ms of a 26 ms frame for it.

**The picture, both on against both off:**

- Town, frames kept (runs 394, 395): six frames of the save's first shot, the same camera in
  both, differ by RMSE 10-13 of 255 and 3.0-4.5 % of 16x16 blocks (the man's idle animation,
  passing cars, leaves; walls, roof, ground and cars alike); every surface has its texture
  on both walks.
- The texture lateness line ("written to shown up to date"): town mean 47 ms with, 53
  without, the same half, 90 % and 99 % marks; boat 60 ms either way.
- Pop watch (run 393): blips in 3.19 % of frames with neither, 4.17 % with
  `VICTORY_REFUSED_KEEP`, 3.23 % with `VICTORY_GUARD_BATCH`, 4.05 % with both; over the 5 s
  stretches (`pop-phases.py`) +0.95 ± 1.03 points for the first and +0.13 ± 1.03 for the
  second. The largest are 5 blocks: door frames' edges moved by a pixel for one frame.
- The boat mission's cutscene (runs 396, 397): the same shots found by likeness, faces,
  hair, mangroves and the boat alike. But the man had no beard in run 396, which led to
  what follows.

**The man's decorations at the boat come out wrong in one run in four, on the branch as it
is.** The close-up 228 s into the run, 54 runs with frames kept, the builds by turns in
the last 18 (426-443) so that each met the same conditions:

| Build | Runs | Wrong at that close-up |
|---|---|---|
| The branch as it is (earlier sessions' runs, or both switches `=0`) | 343, 351, 358, 359, 362-365, 379; 397, 408; 426, 429, 432, 435, 438, 441 | 3 of 17: a stain on the shirt (343, 438), a bruise on the face and the stain (432) |
| `VICTORY_REFUSED_KEEP` alone | 402, 409-414, 420-425, 427, 430, 433, 436, 439, 442 | 6 of 19: the cap's texture (409, 411, 427), the shirt hatched or blotched black (422, 425), the whole face painted green (430) |
| `VICTORY_GUARD_BATCH` alone | 403, 415-419 | 1 of 6: the cap (415) |
| Both | 396, 401, 404-407 | 2 of 6: no beard (396, 405) |
| `VICTORY_LAND_ASIDE` alone (next section) | 428, 431, 434, 437, 440, 443 | 1 of 6: the shirt blotched black (440) |

In the 18 runs by turns: the branch 2 of 6, `VICTORY_REFUSED_KEEP` 2 of 6,
`VICTORY_LAND_ASIDE` 1 of 6. No build differs from the branch by more than chance (6 of 19
against 3 of 17: p = 0.45). Twelve busy loops beside the loading (run 408) did not bring it
on. These are decorations: the title bakes its characters' skin and decorations into
textures of its own once, while it loads, with a pixel shader that picks its sources by
index, and what is not on the card at that moment, or is another texture's bytes, is baked
so for the run (`draw.rs`, `early_budgets`, `bake_exact`). Every run's bakes go with tens to
hundreds of slots still due, the wrong ones no more than the others; their logs do not
tell them apart. Open as its own issue; **one boat run a side no longer proves a picture**:
a change is judged against the branch's own rate, by turns. Pictures:
`~/Games/victory-logs/i59-pictures/` (`series-*.png`, `torso-*.png`, `beard-*.png`).

`VICTORY_GUARD_BATCH` was merged later the same day, off by default (`VICTORY_GUARD_BATCH=1`
turns it on; A/B-able): the code is in the branch and the pull request is closed, and
nothing changes for a run that does not ask for it. What is above stands for it on: no
frame gain, 2.3 ms more processor time on the submitting thread, the boat's beard not
cleared.

From run 392 on, AMD's `amd_fidelityfx_upscaler_dx12.dll` is Cyberpunk 2077's copy
(4.1.1.2740) in `~/.local/share/victory/fidelityfx`: Forza Horizon 6's folder, where the
lines took it from, left the disk during run 391. The log names the same provider with
both (`4.1.2 *`, id `0xf5a5ca1e81001002`). `scripts/play-1080p.sh` looks in that folder by
default since, and says so when the DLL is not there.

### The card's passes as lists of jobs (`VICTORY_CARD_BATCH`, runs 446-448, 2026-11-30)

Issue #60's third source (readmet3xt-lab/foxhound `03cd7475`, VIctory-NVIDIA `330d1c27`),
ported in `51bfab59`: where a submission has several spans of one copy in the card's memory
to hash again or to compare, they go as one list of jobs and one dispatch
(`CARD_COMPARE_BATCH`). On by default; `VICTORY_CARD_BATCH=0` as before; A/B-able.

In town it hardly acts: a submission seldom has two spans of the same copy.

| Town, `VICTORY_AB=10` | run 446 | run 447 |
|---|---|---|
| Frame at the same draws | -0.28 ± 0.28 ms | -0.05 ± 0.24 ms |
| Hash passes a frame, off → on | 79 → 78, 1 of them over a list (3 jobs) | 80 → 79, 0 over a list (1 job) |
| Compare passes a frame | 256, none over a list | 255, none over a list |
| Lists not made for want of room | 0 | 0 |
| Blips (pop watch) | +0.22 ± 0.87 points | -0.49 ± 1.12 points |

Merged on Carlos's word, for scenes where one copy has several ranges a submission (the
host test with the relay: 15 hash and 24 compare passes become 8 and 8). The four conditions
for a change that is neutral on the frame are not all met: the mechanism is not seen acting
in town, and the picture at the boat was not checked by a series by turns. CI green on the
commit; both compares give the same hashes and flags on the card and on the software
adapter (`card_compare_batch_matches_single_pass`).

Merged later (runs 704-707, below): the joined parts of a submission in
one call to the queue (`VICTORY_PARTS_ONE_CALL`, after mich0206 `2cc6fa38`). Run 448, stopped
after 11 phases, shows 18.4 calls a frame in place of 35; its frame and picture are not
measured. `VICTORY_SUBMIT_SPLIT` and `VICTORY_ASK_FIRST` are not ported: the card paces.

### What was left aside, judged again; host lists landed by the helper thread (`VICTORY_LAND_ASIDE`, runs 426-445, 2026-11-30)

Town and the boat are paced by the card (89-95 % and 90 % busy), so nearly every gain on
the processors' side reads neutral there, and a change left aside for that soon conflicts
with the branch. From today a change that is neutral on the frame is merged when four things
hold: its mechanism is seen acting in the log's counters; nothing costs measurably (frame,
submitting thread, processors, memory); the picture is as the branch's and the code has
been read; and a `=0` is kept. What was held was read again (each by a reader who had not
seen the others' verdicts) and judged by that:

| Change | Where | Verdict |
|---|---|---|
| `VICTORY_LAND_ASIDE` (on; `=0` as before): the landed host lists are reset by the helper thread `victory-late-wait`, not by the submitting thread (TaynanGT/Vice-Tay d0766573, VIctory-NVIDIA #1298) | was `i58-held` | **merged** (`8faa78c8`). Acting: 1.7-2.3 ms a frame of resets on the helper, 0.02-0.05 on the submitting thread (runs 444, 445; 2.03 and 0.00 in runs 376-377). Frame -0.29 ± 0.22 ms (runs 376-377). Read: no list is reset while in use or left unreset (every flight put in the line pokes the helper under the line's lock; above 64 ready flights the submitting thread lands them itself), no lock added. Boat, by turns: wrong decorations in 1 run of 6, the branch 2 of 6. |
| `VICTORY_MAPPED_BATCH` | merged off (2026-12-04) | held. A new buffer's view reaches the live heap before anything has waited for its mapping (`shared_buffer`, `mapped_card_buffer`, `uav_buffer` return unwaited; `mirror_inner` puts the view in at once; the hold-back covers texture views only): a list already on the card that reads the slot by index would fault and lose the device. Not seen in a run; the frame gave nothing to set against it (-0.23 ± 0.23 ms). |
| `VICTORY_NARROW_BARRIERS` | merged off (2026-12-04), **on since 2026-12-13** (`=0` as before) | was held. No defect found by reading. But it is the card's work it would lighten, and where the card paces it read +0.06 ± 0.25 ms; and frames recorded with it lose some 743 waits a frame (the recorder does not record `Barrier`). |
| `VICTORY_TEXTURE_IDLE_BACKOFF` | merged off (2026-12-04) | held. A texture changed behind its guard can stay stale for 512 frames where it was 64 (with `VICTORY_TEXTURE_HASH_EVERY=64`); the interval is not reset when the change is found on the no-wait path (`play.sh` sets `VICTORY_TEXTURE_NO_WAIT=1`). With decorations already baked wrong one run in four, not now. |
| `VICTORY_SKIN_FILL` | merged off (2026-12-04) | held. It only adds work (a dispatch over the atlas every frame, a view, the state set again); its -0.65 ± 0.24 ms is not explained by the code; its A/B could not have shown a picture change (the atlas keeps the last fill while off). |
| `VICTORY_FILL_PLACED_SOURCE`, `VICTORY_COPY_CLIP` | held | never fire here (0 a frame). |
| `VICTORY_LATE_WAIT_LISTS=512` | default stays 256 | +0.26 ± 0.25 ms, nothing seen acting. |
| `VICTORY_STALE_TEXTURES`'s new rule, `VICTORY_ALIAS_AFTER_UPLOAD` | `archive/i55-held` | held. +0.84 ± 0.47 and +0.50 ± 0.51 ms together: a cost is not ruled out, and there is no figure for each. |
| `VICTORY_PORT_LATE`; the builder's calls left out (`VICTORY_BVH_SKIP_OFF`) | held | never run; the black shorts of run 284. |
| The fork's pull requests 47, 73, 74 | open | not measured here as they now are: 47 is `VICTORY_EARLY_DEPTH` alone, 73 a new version (the one measured cost ~1 ms), 74 belongs to issue #67. |

Runs 444 and 445 (town, `VICTORY_AB=10` with `VICTORY_LAND_ASIDE` and `VICTORY_REFUSED_KEEP`,
the build that landed): both mechanisms act (refused askings -282 and -302 a frame), no
crash, no lost device. Their frames say nothing: other work on the machine (load average
32) spread the phases by 10 to 18 ms.

### At the PortWatch Lab's settings: 4K out from 1440p by FSR 4 Quality (`scripts/play-lab.sh`, runs 457-458, 2026-12-01)

The Lab (portwatch-vi.xyz/lab) compares builds at a 3840x2160 output rendered at
2560x1440 and upscaled, no frame generation. `scripts/play-lab.sh` is `play-1080p.sh` with
`VICTORY_OUTPUT=3840x2160 VICTORY_FSR_4K=quality VICTORY_UI_PLANE_720=0` and MangoHud's
counter and log. The log has `render=[2560, 1440] output=[3840, 2160]` at FSR 4.1.2's
first temporal dispatch and a 3840x2160 swap chain; Wine shows it shrunk on the 1080p
monitor. Each run 330 s, MangoHud's log over seconds 60 to 320 (`scripts/lab-frametimes.sh`
reads it as the form does), `frame-stats.py` from 120 or 140 s:

| | Boat mission, run 457 (our save) | Town, run 458 (Gapfels' save, `town-keys.txt` walk) |
|---|---|---|
| Average (MangoHud) | 32.1 fps, 8,354 frames | 32.5 fps, 8,436 frames |
| 1% low (as the Lab works it out) | 14.2 fps | 12.8 fps |
| Frame, median of the report lines | 32.0 ms | 31.3 ms |
| Submitting thread worked | 30.9 ms | 25.1 ms |
| Card busy | 95 % | 97 % |
| VRAM in use (log's memory lines, median) | 14,797 MB | 14,239 MB |
| RAM in use, system (MangoHud, mean / peak) | 30.0 / 32.4 GB | 30.2 / 32.1 GB |
| of it the game's (7 GB in use before the launch) | about 23 GB | about 23 GB |
| Process resident set (mean / peak) | 14.9 / 17.7 GB | 15.9 / 17.2 GB |

The card sets the pace here, where at 1080p it was the submitting thread with the card at
about 92 %. The frame is close to 1080p's (town 25.6-26.8 ms in runs 340-342, boat 38 ms
in run 252): the upscale fills the card's idle time. MangoHud reads the VRAM as 0 under
Proton here; the log's lines are used instead.

`VICTORY_CAPTURE_FULL=1` (new): the frames `VICTORY_CAPTURE` keeps, at their own size and
not half, for the Lab's 3840x2160 evidence screenshot (run 458: `frame-7000.png`, Jason
in the street). MangoHud's counter is drawn after, so it is not in them: with
`VICTORY_CAPTURE_FPS=1` (new) the layer draws its own counter in the saved frames' corner,
the presents of the last second as frames a second and their mean frame time (run 459:
"33.1 FPS 30.2 MS" on `frame-7000.png` at 3840x2160).

A first try of the same settings inside a nested gamescope (Wayland backend under GNOME,
gamescope 3.17) opened some 430 zenity windows within 30 s, then gamescope aborted
("IWaitable hung up") and took the GNOME session with it. The kernel logged no card
fault. Not needed: the title puts out 4K itself.

### ReVIctory's pull requests in the game (issue #90, runs 496-516, 2026-12-01)

Five ports from ReTerryDavis/ReVIctory (Windows, RX 9070 XT), measured one after the other,
each on top of what was kept before it. Town runs: Gapfels' save, `town-keys.txt`, 300 s read
from 150 s, play-1080p.sh's settings with FSR 4.1.2; a whole-run comparison is fitted on the
draws (each frame line of 500 draws or more, `ms = a + b·draws + c·[build]`). Boat: our save,
frames kept, the close-up at frame 8192.

**Pull request 85, snapshots and card steps** (`f7e4ad40`, `b771f9e5`; no switch, the same
results by construction): `Shadow`'s snapshot in one sweep from 32 pending ranges on, and the
card steps' levels from an index from 262,144 pairs on. Town by turns, base 496/499 and
with it 497/498: 26.7 and 27.2 ms against 25.9 and 26.2, **-1.37 ± 0.56 ms at the same
draws** (residual sd 3.0); the submitting thread 21.4/20.0 ms against 19.0/20.0; the card
92-96 % busy in all four. The load average was 13 at the end of run 499 (2 at the start;
what loaded it was not seen), the base run that came last: the gain is not claimed, no
cost shown. Boat (run
500): the close-up clean (beard, shirt, cap), the trees there. Merged.

**Pull request 83, the console's contract** (seven fixes: layout values, sampler modes 7
and 8, sampler heap type 4, subobjects 25-29, masked 32-bit waits `VICTORY_WAIT_MASK`,
SuspendX/ResumeX `VICTORY_QUEUE_SUSPEND`, GameInput's 22nd slot). Town run 501, boat run
502, against 496-500: `a list waits for a memory value under a mask` 0, `the title
suspends a queue` 0, `pipeline subobject of unknown size` 0 before and after; the
warnings the same kinds and counts (270-272). The other four have no line of their own,
and nothing was logged as refused for them before. Town +0.40 ± 0.64 ms at the same draws
against 497/498; the boat close-up clean. The mechanism is not seen acting: closed, not
merged (suspend and resume, as at a sleep of the machine, were not tried).

**Pull request 84, depth planes drawn before their use** (`64d8460b`, `VICTORY_PLANE_NOW`,
on; `=0` at the list's close as before; A/B-able). It acts: town runs 503 and 504
(`VICTORY_AB=10`, both orders) drew 5,105 and 5,136 planes at once before a use, about one a
frame while it was on; at the boat (505-508 by turns) `times used before the pass` is
7,747/7,791 with `=0` and 0 with it on, `drawn at once` 0 and 7,735/7,781. Cost in town at
the same draws: +0.12 ± 0.40 ms and -0.08 ± 0.38 ms (residual sd 0.7); boat 31.3 ms on both
sides. Pictures: the boat series by turns (2 a side, frames 8192, 8500, 8700: close-up, the
toast, the drive) and the town frames taken in phases with it on (503 frame 8192, 504
frame 4096) show no draw in the wrong place or size after the pass, which the restore of
the title's state (`State::replay`) could have caused; the close-up clean in all four. The
fix's own effect, lighting classes no longer a frame behind where pixels change, was not
told apart at this size. Merged under the rule for neutral changes: it acts, no cost, the
picture clean, `=0` kept.

**Pull request 88, the title's cache-flush list in the call of the lists around it**
(`59143e23`, `VICTORY_TITLE_SUBMIT_MERGE=1`, off by default, read at load). Town, one build,
on/off/off/on (runs 509-512): the patch applies (its line in both on-runs, title 1.0.2.1)
and nothing hangs, in the first frames or after. But submissions a frame do not fall: 35.0
and 38.1 on, 35.3 and 35.2 off; joined 17.9/20.4 against 18.1/18.0; the submitting thread
18.9/19.9 ms against 19.1/18.8. Frame on against off at the same draws +0.17 ± 0.34 ms
(residual sd 1.85), the card 96 % busy. The stub counts nothing of its own, so it is not
seen acting: closed (ReVIctory's 29.0 against 27.8 fps was on Windows; the boat mission,
where the submitting thread sets more of the pace, was not tried).

**Pull request 89, `VICTORY_LEGACY_MUL=data`** (`48186c67`, off by default, its own set in
the shader cache). Unit tests under Wine: 1,184 pass, the 9 of the branch fail, its own
passes. `victory.exe shaders shaders.rpf` in a fresh cache: the branch 25,694 translated and
195 refused; with the pull request unset the same, and 0 of the 25,694 translated again over
the branch's came out different, so `TRANSLATOR_VERSION` needs no bump; with `data` 195
refused too (the play warm: 25,790 translated, 195 refused). Town by turns (unset 513/516,
`data` 514/515, caches warm): 25.0 and 25.7 ms against 27.8 and 26.7; `data` at the same
draws +1.13 ± 0.40 ms, by pair +0.17 ± 0.62 and +1.84 ± 0.54. No gain shown: our fused
multiply-add (pull request 74) had already taken most legacy products away. Closed; the
boat pictures (its risk, black or flashing pixels) were not looked at.

What stays from the five: 85 and 84. Not tried: the boat mission for 88's submitting thread,
a suspend and resume for 83's queue change.

### ReVIctory's last two ports, and the mesh split (issue #91, runs 517-530, 2026-12-01)

Measured as in #90 (above): town from Gapfels' save, 300 s read from 150 s, `VICTORY_AB=10`
in both orders, `tools/ab-fit.py <log> 150`, fitted on the draws; boat from a copy of our
save, frames kept. Scripts in `~/.local/share/victory-watch/i91/`, sheets in
`~/Games/victory-logs/i91-pictures/`.

**Pull request 92, `VICTORY_JOIN_BARRIERS_MORE`** (ReVIctory `7be73c1a`; only acts with
`VICTORY_JOIN_BARRIERS=1`, which the play line does not set). `VICTORY_JOIN_BARRIERS` is read
through `ab::pick`, so it switches within a run too. Alone: +0.20 ± 0.60 ms (run 517) and
+0.11 ± 0.32 ms (519) at the same draws, about 1,280 calls asked a frame and 1,080 made: still
neutral, as in run 45. With it on both sides, `VICTORY_JOIN_BARRIERS_MORE` acts: 36 state
changes folded a frame, calls made 1,093 to 929 (run 520) and 1,081 to 917 (521). The frame
+0.40 ± 0.28 and +0.11 ± 0.24 ms (residual sd 0.5), the card 94-95 % busy. ReVIctory's 1.34
ms came from ~280 calls joined in their capture; here 165 fewer calls cost nothing measurable
either way. No gain shown: closed. (Run 518 ended after 81 s on Xwayland's `BadRRCrtc`: a
display change, not the card; the kernel had only the `dcn32_program_compbuf_size` REG_WAIT
line, which stops `perf-batch.sh`. Its order was run again as 519.)

**Pull request 94, `VICTORY_CLAMP_SCAN`** (ReVIctory `a2da39a3`, the scan alone). It acts:
`batched argument clamps per frame: ~245 passes, all of them one group with a prefix sum` in
its phases (about 274 at the boat), no `no batched argument clamp of one group` warning.
Records refused (`indirect records a frame ran empty`) 0.00 in every line, both sides. Town at
the same draws: **-0.49 ± 0.17 ms** (run 522, off first; residual sd 0.31) and **-0.32 ±
0.21 ms** (523, on first; 0.39); pairs -0.25 ± 0.24 and -0.54 ± 0.31. Boat, by turns, off
524/526/528 and on 525/527/529: the banks keep their sand; the lead's close-up clean in 524,
525, 527 and 528. The branch's own flakes, one a side: the scaly shirt in 526 (off), the
shiny skin in 529 (on). The tattoo on the bare back of the man at the whale (frame ~5700) is
there in 524-526 and missing or faint in 527-529. In #90's boat runs, without this pull request,
it is missing in 3 of 6 (500, 506, 507): a flake of its own, not this switch's. Merged, and
`VICTORY_CLAMP_SCAN=1` set in `play-1080p.sh` (`=0` as before).

**The mesh split (ReVIctory `6c1670ac` + `09ca6280`): not needed here.** `victory translate
--list` over `shaders.rpf` with `VICTORY_MESH_OUTPUT_STRICT=1` (the test prefix, the play
line's `VICTORY_PORT_CBV=1 VICTORY_NAN_SCRUB=1`, wave 64) refuses **71 of 8,765 mesh
programs**: "a mesh shader whose outputs pass the host's 32 KiB", all characters' variants
(`MS*_VS_PedTransform*` decals, fire, skin; `MS*_VS_Transform*` skin, spatter, fire
prepasses, mirror reflections, one `MS_VS_TransformD`). Unset, they are emitted as they are.
In play, by `first bind`: `MS_VS_TransformD` (`72da0ba1`) in every town run (frames 950-10,300),
`MSNC_VS_PedTransformSkin_Decals` (`8a621a22`) in 5 of 6 boat runs (frame ~5,700, the
whale), both also at the boat in 525. Their host mesh pipelines are made (0 `pipeline
refused`), no hang, no lost device, and nothing of a broken mesh output (stray long triangles,
characters torn) in any frame looked at. A boat run with `VICTORY_MESH_OUTPUT_STRICT=1` (530,
cache warmed with it: 25,719 translated, 266 refused = 195 + the 71) logs those three as "its
pipelines' draws are dropped", and every character is still there whole, the close-up and the
tattoo too. vkd3d-proton and the driver take these programs past the cap and draw them, and
what they draw is small enough that dropping it shows in no frame we kept. The split would
change nothing visible here: the WIP branch `revictory/mesh-split` (`b5c698ab9`, never
compiled) and its worktree were deleted. The DXIL validator was not run on them (the
`--validate` pass printed nothing under Wine), so "valid DXIL" is not claimed, only "drawn".

What stays from issue #91: pull request 94, on in play. Not tried: the boat series for 92 (not
merged), six runs a side at the boat (three a side here, with #90's six for the tattoo).

### Stale data across flights: seven points, two kept (issue #81, runs 531-547, 2026-12-02)

Measured as in #90 and #91 (above): town from Gapfels' save, 300 s read from 150 s,
`VICTORY_AB=10` in both orders, `tools/ab-fit.py <log> 150`; boat from a copy of our save,
frames kept. `VICTORY_CLAMP_SCAN=1` on both sides of everything. Scripts, the patches of
what was left out and the test logs in `~/.local/share/victory-watch/i81/`, sheets in
`~/Games/victory-logs/i81-pictures/`. Nothing of this was published (GitHub's blocks of
2026-12-01): the commits are on the local branch `i81`.

**Point 7, 8 MiB stacks for the `victory-list-*` threads** (VIctory-NVIDIA pull request 4837,
its stack size alone; no switch). Kept. The game starts and plays in all 17 runs, no
"overflowed its stack" and no panic in any log; that it prevents anything here is not shown
(the overflow was on another machine).

**Point 5, `VICTORY_CUT_TABLES`** (ReVIctory `c32a38df`, on; `=0` as before; A/B-able). Kept.
It acts: `descriptor tables made ahead of a cut of their list and asked for behind it` is
3.00 a frame in town and at the boat (runs 531, 532: three tables a frame made again); with
`=0` 12.00 uses a frame read a table of another part (runs 546, 547). Town at the same
draws: -0.06 ± 0.22 ms (546, off first; residual sd 0.42) and +0.03 ± 0.37 ms (547, on
first); tables asked 19,100 against 19,000 a frame, 0 refused. The town frames kept in its
phases, on and off, are whole. Preventive, as in ReVIctory: no wrong constants were seen
with `=0`, and the boat was not run with `=0`.

**Point 6, the check: non-zero.** `VICTORY_FETCH_CHECK=1`: of 150 pieces fetched a frame in
town 2.36 were not what their flight ended with, 2.33 found whole when fetched again (run
531); at the boat 2.60 and 2.56 of 169 (run 532). So Vortr3x's guard was ported
(`d31397b5`, `host/fetchguard.rs` and seven blocks in `host.rs`, `VICTORY_FETCH_GUARD=1`,
A/B-able). It acts: 1.5 fetches a frame stay on the copy queue, 2.4 go to the drawing queue
behind a submission that writes the same copies, 0.00 to 0.03 waits of the drawing queue;
the card test `a_result_caught_in_between_is_put_right` is wrong 12 times of 12 without it
and 0 of 12 with it. **It costs +4.08 ± 0.40 ms and +3.49 ± 0.52 ms a frame in town** (runs
542, 543, with `VICTORY_PORT_RT` as the second switch): the submitting thread +6.7 and +5.5
ms, the card 13 points less busy, 140 fills a frame done on the card against 205, and the
waits for flights the frame lines name (a report's five largest, summed:
`~/.local/share/victory-watch/i81/waits.py`) 16.0 and 19.7 ms a frame in 1.6 and 1.7 waits
against 3.9 and 6.4 ms in 0.5 and 0.6. Left out (`point6-fetch-guard.patch`). The same
card test is right 12 times of 12 with `VICTORY_FETCH_CHECK=1` and no guard, and run 531
with the check against 546 and 547 without is +0.39 ± 0.55 ms at the same draws: separate
runs, not an A/B, so not a verdict.
No device reset was seen with or without (the motive on RDNA 2).

**Point 1, `VICTORY_SWEEP_FIRST`** (ReVIctory `b2a3e09a`). Ported whole (5 blocks, its unit
test passes). It acts: the frame's first list submitted that picks from the heap is given
the pass's refreshes 1.00 times a frame, some 4,450 of them, and in 0.30 to 0.45 of the
frames in town and 0.74 at the boat it is not the list that began the pass. Town at the
same draws: +0.26 ± 0.23, +0.21 ± 0.29 and +0.08 ± 0.27 ms a frame (runs 533 to 535), but
**the submitting thread works +0.94 ± 0.48, +1.06 ± 0.60 and +1.04 ± 0.54 ms more**, of
which 0.5 to 0.6 ms a frame is giving the refreshes (timed in run 535 and at the boat):
here a list's steps are summed up when it is closed, on the recording threads, and steps
put in at the submission make that sum again on the submitting thread. Boat by turns, on
536/538/540 and off 537/539/541, frames kept two apart over the shore shots and the talk
(`VICTORY_CAPTURE_WORLD_ALSO`): the frame +0.25 ± 0.92 ms; `flicker.py` finds as many frames
standing apart from both neighbours on either side (87, 88, 87 against 86, 82, 86 of 201
over the shores; 54, 50, 50 against 53, 54, 51 over the talk), and the highest are the
camera's own moves, with every tree and prop there in the frames looked at. The close-up is
clean in five of the six (shiny skin in 539, off: the branch's flake). The fault it mends,
objects missing for one frame, was seen on neither side. A cost on the thread that sets the
pace at the boat, nothing shown for it: left out (`point1-sweep-first.patch`, off by
default in that form).

**Points 2 and 3, `VICTORY_PLACED_STEPS` and the copies fills went through** (ReVIctory
`1e1bedb1`; `ed1594ee`'s `through` part, written on our `forward_fill` as
`VICTORY_PORT_RT_THROUGH`). Both ported, each with a card test that has a failing control:
the fill on the CPU had what stood there before the copy 8 times of 8 with
`VICTORY_PLACED_STEPS=0` and 0 of 8 with it; the read through another host copy was stale 8
of 8 with `VICTORY_PORT_RT_THROUGH=0` and 0 of 8 with it. The first of these fails under
`VICTORY_RELAY=2 VICTORY_RELAY_COPY=1 VICTORY_CARD_STEPS=2` alone, which is what play sets:
the hole of point 2 does not need `VICTORY_PORT_RT`, as the issue had it. In the game
neither fires: submissions refused for point 2 are 0.000 a frame in every line of runs 542
to 545 (town and boat, `VICTORY_PORT_RT` on and off), and no copy is marked for point 3,
as no fill goes through one (below). Not seen acting: left out, by the rule for neutral
changes (`point2-placed-steps.patch`, `points2and3.patch`).

**Point 4, `VICTORY_PORT_RT=1`: no gain, stays off.** Town, on the build with points 1, 2,
3 and 6 together (point 1 on in every phase, the guard as the other switch): -0.08 ± 0.41
ms and -0.07 ± 0.52 ms a frame at the same draws (runs 542, 543). What it
changes: the 0.20 to 0.31 submissions a frame `refused with the switch off` become as many
`left to wait (the step in the copy's own list)`; 0.00 are let through by the order, 0.00
to 0.03 cut behind the copy, and **0.0 fills take a copy's bytes out of its source**. The
wait it was to remove stays: `waited for flights ... for a fill of upload memory`, summed
over a report's lines, 1.85 and 3.20 ms a frame without (0.12 and 0.23 waits), 2.20 and
4.00 ms with (0.15 and 0.22). (Run 472's "0.5-1.2 ms" was one such line of several.) The
reason is in the copies' own line: all
26 to 27 copies at their place a frame are `out of what shaders wrote` (26.3 of 26.3; with
renderer port 1 the card copies them out of memory in place), and a fill only goes through
a copy that takes its source's bytes on the CPU. Boat, one run a side, on the branch with
points 2 and 3 alone: +0.63 ± 0.82 ms
(544 on, 545 off), 0.60 submissions a frame left to wait against 0.63 refused, the fill
waits 10.2 against 10.25 ms a frame in 0.51 and 0.54 waits: the boat's largest wait, and
the switch does not touch it. The close-up of 544 has the wrong shirt (a camouflage pattern),
545 is clean and 532 has a striped one: with one run a side this is not told apart from the
branch's flake, and it was not run again, the switch staying off either way. Should it be
turned on one day, points 2 and 3 go in first.

Unit tests under Wine (the tests' own prefix) on the branch `i81`: 1,184 pass and 10 fail
by default, 1,252 and 10 with all features, the same ten names as `linux-wine`'s
(`failing-on-linux-wine.txt`'s nine and `emit::tests::stub_pipeline_is_created`). No amdgpu
ring timeout or reset in the kernel log over the 17 runs.

What stays from issue #81: points 7 and 5. Not tried: the boat with `VICTORY_CUT_TABLES=0`;
six boat runs a side for point 1 (three here) and three for `VICTORY_PORT_RT` (one here);
`VICTORY_FETCH_CHECK=1` as the cheaper answer to point 6's count, in one run by A/B; a form
of point 1 that does not sum the list's steps again on the submitting thread.

### Residency wait, frame pacing, DirectStorage cache: one lead kept (issue #79, runs 548-555, 2026-12-02)

Measured as in #81 (above), on the local branch `i79` stacked on `i81`; `VICTORY_CLAMP_SCAN=1` on both
sides. Scripts and the patch left out in `~/.local/share/victory-watch/i79/`. Nothing published.
Pacing is judged on the spread from one frame to the next (the share of frames 10 ms or more from the
one before, the mean jump), p95/p99, the slowest hundredth and the frames of 50 ms or more; the A/B
phase line gives these since `3b2fdf54b`.

**Point 1, `VICTORY_WAIT_RESIDENT` (no code).** What it costs here today: its own line counts 4.5 and
4.9 ms of waits a frame (24,200 and 35,200 waits over the `=1` phases, runs 548, 549; ~59,000 in a
300 s town run, 46 s in all). But the frame does not move: `VICTORY_AB=10,VICTORY_WAIT_RESIDENT` in
town, -0.12 ± 0.36 ms (548, off first) and -0.16 ± 0.44 ms (549, on first) at the same draws, the card
93 % busy: the waits fall on threads that make textures, not on what paces the frame (my reading; the
thread was not sampled). No GPUVM fault and no lost device with it off (about 5 min over the two
runs). SlaktarnVI's 6.7 → 12.6 fps was a CPU-bound RX 6900 XT. Not changed: the wait stays on (no gain
to set against the 2026-11-25 device losses it guards against); the boat was not run with it off.

**Point 4, `VICTORY_PRESENT_PACE` (VIctory-NVIDIA pull request 4635, `0484229c`): kept, on**
(`6dafc58ec`, `host/pace.rs`, written again on our `Presenter`; every present here goes through our
own swap chain, FidelityFX being the upscaler only, so none is left out). Boat by turns, MangoHud per
frame (`log_interval=0`), seconds 60-290 of each run:

| Run | Pace | Mean ms | Frames ≥10 ms from the one before | Mean jump | p95 | p99 | 1 % low | ≥50 ms |
|---|---|---|---|---|---|---|---|---|
| 552 | on | 24.67 | 12.3 % | 4.62 ms | 34.9 | 41.8 | 18.4 fps | 38 |
| 553 | off | 24.55 | 38.6 % | 9.24 ms | 37.0 | 45.3 | 16.7 fps | 60 |
| 554 | on | 24.61 | 10.1 % | 4.26 ms | 34.3 | 41.5 | 18.5 fps | 39 |
| 555 | off | 24.61 | 42.2 % | 9.95 ms | 37.4 | 46.0 | 16.4 fps | 62 |

Town, `VICTORY_AB=10,VICTORY_PRESENT_PACE,VICTORY_DSTORAGE_CACHE` both orders (550, 551): the frame
+0.01 ± 0.46 and -0.13 ± 0.28 ms at the same draws; by the pace line (presents as our swap chain
shows them) 4.1 and 4.0 % of them 10 ms or more from the one before against 37.6 and 35.5 % off, the
mean jump 2.5 against 8.3-9.2 ms; 76-78 % of presents held, 9.6-9.8 ms each. The A/B phase line times
the title's present call, which the pace does not touch, so it shows no change (9-11 % either way).
What it costs: a held frame is shown up to 0.6 of a frame later (latency, not measured). The boat
frames at 4096 and 8192 are whole on both sides (`i79-pictures/pace-552-553.png`); it changes nothing
the card reads.

**Point 3, `VICTORY_DSTORAGE_CACHE_MB=2048` (zocram4cc `30ed45bd`): left out.** Ported, with an A/B
switch (`dstorage-cache-ab.patch`). It acts: 360-1,280 requests a second copied from the cache
against 110-740 decoded. But decoding is small here: the staged line counts 13.9 s of copying for
15.3 GB in 200 s of town, on 24 workers, beside the frame. Frame at the same draws -0.49 ± 0.41 (mean;
median +0.02) and +0.08 ± 0.29 ms; frames of 50 ms or more 10 in 5,402 with it against 22 in 4,650
without (runs 550-551; few, and the phases' places differ), none of 100 ms; the process 18.2-18.3 GB
against 16.8 GB (run 546). No gain shown worth 1.5 GB.

**Point 2, `VICTORY_SCOPED_WRITES` (VIctory-NVIDIA 4206, `5bfd3268` + `6c017f98`): not ported.**
`5bfd3268` gives four conflicts in our `HostList` steps (we have `Step::Texture(upload)`, the front
pass, `refresh_textures` before writes), and `6c017f98` is 365 more lines on that path. What it would
take away: refreshes 7.2-8.5 ms a frame in 30-31 flushes on the submitting thread (546, 547), a
processor-side cost in a town paced by the card (93-96 % busy), where seven such changes measured
nothing (#90, #91, #81). Not worth the port's risk (stale textures) here.

**Points 5 and 6 (foxhound 287, 296): skipped.** The texture refresh, all threads: 2.4-2.6 ms a frame
in town, 1.0 ms of it asking the write watch and the guards (546, 547), the part both would shorten;
processor-side again, and the issue puts them after #66, still open.

No amdgpu ring timeout or reset over runs 548-555. Unit tests: `host::pace` (3) and `ab` pass under
Wine; the whole suite was not run. Not tried: the boat with `VICTORY_WAIT_RESIDENT=0`; the pace's
latency; a camera turn for the cache.

### Plastic skin on a whole group of characters: mesh root views cut at a 4 MiB line (issue #80, runs 575-609, 2026-12-02)

What was seen: in the opening cutscenes (boat save: Lucia's arrest, the diner with the baby, the
counsellor's office), the skin of a whole group of characters came out flat, pale and glossy, with
hard white highlights, for the whole run: either all the women (the policewoman, Lucia, the
counsellor, the baby) or all the men (the male cop, the man in the pink shirt), never one character
alone. It was decided at load: about one load in two with `VICTORY_TEXTURE_NO_WAIT=1` (runs 576-590:
4 of 6 on the branch itself), about one in twelve without it (`120709ea9` took it out of `play.ps1`).

How it was found: a frame of the diner recorded in a run with the men shiny (591) and in one with
everyone matte (593), then followed back from a pixel of the man's forehead with `victory replay`
(`--pixel`, `--split`, `--slots`, `--watch`, and the shaders disassembled with DXC):

- The same pixel shader (`6695d7f5e3f6d351`) writes another base colour: `[d9,af,97]`, beige and
  even, against `[97,68,53]`.
- Its textures are byte for byte the same in both runs (the face's own three and the three shared
  by the group, levels 0 and 4), and so are its material's 64 words.
- Its texture coordinates come from the mesh shader (`eb5181f8d44e2e2d`), which reads every vertex
  stream from one root shader resource view (bound as a one-view table, `draw.rs`
  `root_srv_table`); the coordinates lie 610,972 bytes past the view's address.
- A root view has no length: the host's raw view went from its address to the end of the title
  memory's 4 MiB cell (`shadow::find_root`). With `VICTORY_ROOT_REACH_KB` at 256, only an address
  less than 256 KiB from the cell's end got a window over the line. In run 591 the mesh began 448 KiB
  below the line (cell offset `0x390000`): no bridge, its coordinates read zeros, the face sampled one
  texel of its textures, flat colour and flat normal. In run 593 it began at `0x190000`, 2.5 MB of view.

Where the title puts its meshes is decided at load, one block for a group of characters: hence the
whole group, the whole run, and the odds that change with how loading went (`NO_WAIT`).

**`VICTORY_ROOT_REACH_KB` is now 2048 by default** (`=256` as before, `=0`: to the cell's end).
The face's mesh block reaches 790 KiB plus its last stream: 2048 covers it from anywhere in a cell.
With `VICTORY_TEXTURE_NO_WAIT=1`, everyone matte at 4096 in runs 597-602 (6 of 6) and at 2048 in runs
606-609 (4 of 4), against 4 of 6 shiny without. Cost in town: 4096 grew the windows outside buffers
from 8.9 to 14.2 GB (runs 603, 604) and was left; 2048 holds 8.4 GB (run 605), and its frame time was
already measured with no cost (runs 481-482: 26.4 against 26.8 ms; 603-605 ran with load 7-18 from
other work, their frame times not judged).

Tried before the cause was found, none of them a fix, none kept: the decoration bake's buffer
sources brought up first (fxceless `b3d49db3`, runs 577-578), a texture read through the kernel
during a remap looked at again by the next pass (579-587), a census of stale textures (588-590),
the bake's texture sources waiting for remaps (594).

### A glass object glowing white in Lucia's interview: the alpha layer's reflections (run 610, 2026-12-02)

In the interview of Lucia by her counsellor (the boat save's first cutscenes), a small
glass object on the shelf behind Lucia shone white in an otherwise dark room. Run 609's
log tells why: no dispatch of `CS_RayMiss` there has a depth of the picture among its
tables, and the 10-s lines count 250 to 430 of the alpha layer "left as the title had
them", i.e. with the sky's light. Glass and lenses are that layer; it had been left out
after VIctory-NVIDIA 9f6fb77 (dark patches on open water, where the depth read is the
bottom's), `VICTORY_AMBIENT_SPECULAR_ALPHA=1` putting it back.

That switch can now be flipped inside a run (`VICTORY_AB`). Run 610, boat save,
`play-1080p.sh` settings, `VICTORY_AB=8,VICTORY_AMBIENT_SPECULAR_ALPHA`, frames kept: the
object is there in every phase off where its shot comes (frames 1953, 2017, 3161, 3737,
4241, 4305) and in none on (3609, 4177: the same shots, the object as dark as the wall).
On, those dispatches take the light around (without a depth: 400-700 every 10 s against
200-300). The boat cutscene that follows, on: water and glass as off, no dark patch; the
boat stands still there; in run 611 (on, no turns) Carlos then drove the boat himself:
no dark patch in its wake (9f6fb77's case). `play-1080p.sh` sets it. The counsellor's glasses were not white in this run either way
(they were in 609): not judged from it.

Other forks' answers to the same symptom, not ported: the reflections held after their
resolves (`VICTORY_AMBIENT_REFLECT`, avatarmanz #314, VIctory-NVIDIA 52852f7d, anoyarou
620b0af), see-through surfaces held after `CS_DeferredFallbacksAlpha_SkyProbe` (zocram4cc
d4a209f), `VICTORY_REFLECT_SKYLIT` (ReTerryDavis 2e6f4c5).

### Black skin and black walls after each cut of the pool scene: the texture room line (runs 622-629, 2026-12-02)

In the boat save's pool scene (after Lucia's interview), a seated blonde and the man beside her
in the water went black for 3 to 6 frames a few frames after each cut, and the house walls
behind the bar black then green. Every run (619, 622-626), at 60 and 30 fps, with or without
the reflections stand-in.

Followed back with `victory replay` in two recordings (run 622 armed on the black frame, run
627 on a good one, `tools/arm-at-shot.py`): the skin's G-buffer draw writes base colour 0,0,0.
Its pixel shader picks its textures by index from the material; of the black frame's eight
slots, one (a 64x128 BC7 texture, material word 7) was a null view of our own (format 28,
`null_like`), where the good frame's has its texture. The log says why: the whole scene ran
with the card "full" by our line, `no room for new ones` (budget 15,351 MB, in use 13,800 to
13,900 MB: 90 % is 13,816), and a new texture picked by index is then refused and its slot
left null until there is room.

`VICTORY_TEXTURE_ROOM_PERCENT=97` (`play-1080p.sh`): none refused, the blonde, the man and the
walls right in every frame of both shots (run 628 at 60 fps, run 629 at 30 fps), the card's
memory in use the same at the end (13,931 MB). The bar's purple lamps and the plant behind
the counsellor were not looked at.

### Black grainy stains on skin, doors and a tailgate: `VICTORY_NAN_SCRUB` off in play-1080p.sh (runs 637-638, 2026-12-02)

In the boat save, at 30 frames a second, black grainy splashes like a dirt mask gone black: on a
man's forearm and the door trim beside him in the car (about 125 s), a long diagonal streak on a
pick-up's tailgate, a car door's lower edge. Run 637 recorded the forearm shot
(`VICTORY_RECORD` armed by `arm-at-shot.py` on the shot before). Its replay with the shaders
retranslated without `VICTORY_NAN_SCRUB` has no black pixel on the forearm (200 with it), and the
picture changes nowhere else: 17,018 pixels lighter, 105 darker, none white. The first pass that
differs is a compute dispatch (157:199) that writes 0xffffffff into a 960x540 R32_UINT texture,
and later one (206:175) that writes 0x7fffffff into an R32_FLOAT one. The scrub zeroes every
image store that reads as NaN or infinity, but an image store does not know its view's format:
a mask of all ones in an integer texture is such a pattern. The skin and door passes later read
those 0s, and the colour at those pixels comes out 0. `play-1080p.sh` set the scrub from
83bfcaa7c with three other switches; no gain of it was ever measured here. It is no longer set
(the code's default is off; `VICTORY_NAN_SCRUB=1` as a KEY=VALUE brings it back). Its cache set
was already full: 0 shaders to translate, 195 refused as before. Run 638 (30 fps, frames kept,
scrub off): the forearm, the door trim and the tailgate are clean. Not checked: the night car
door of run 622 (its frame is not at the same number at 30 fps).

### A pixel program's kill as a discard, every lane going on: `VICTORY_KILL_CONTINUE=1` in play-1080p.sh (issue #67, runs 669-672, 2026-12-03)

lobomfz/VIctory-xmem 3a05601 (kyle41313; also zocram4cc/victory-linux-perf 3ad0df79): a lane
branch whose one side ends a pixel program with no export (the console's kill) becomes a discard
of the lanes that take it, and every lane goes on down the other side as a helper, so that what
its quad reads from it after the kill is a value it computed. On their RX 9070 XT (RADV) the
blinking grey lines and dot grids on frosted glass in the house went. Ported by hand:
`VICTORY_KILL_CONTINUE=1`, off in the runtime unless set, on in `scripts/play-1080p.sh`
(`VICTORY_KILL_CONTINUE=0` as a `KEY=VALUE`: as before). In the shader cache's key only when
on, so unset and `=0` are one set of translations; `TRANSLATOR_VERSION` 0x4c00_0008. **No
glass we can reach shows a gain: merged as a change that acts, costs nothing and leaves the
picture as it was** (the four conditions below).

What differs from theirs, because this tree differs:

- Our glass already keeps its killed lanes where the program widens the live mask with `s_wqm`
  (anoyarou d8d7473, "Killed lanes go on with their quad" above): that branch is never taken,
  the final export discards. 9,092 such branches are left as they are. The lantern glass lobomfz
  measured (`PS_Textured_Eight` b37565055f2f7d3b) is one of them: the switch does not touch it.
- A branch the whole wave takes on a scalar keeps leaving (no quad is left to read from).
- A kill block must discard every lane that arrives: its final null export's guard is false, or it
  has none. 143 ends by a null export whose lanes are still in EXEC keep their pixels on the
  console; their rule would discard them.
- The branch stays, with a constant condition, in place of dropping the edge from the joins: no
  new way to refuse a program.

Counted over `shaders.rpf` (`victory shaders`, `VICTORY_PORT_CBV=1`, a fresh cache, the tests'
own prefix): 25,694 translated and 195 refused on linux-wine, the same with the switch unset
(0 of 25,694 came out different) and with `=1`, where **1,149 programs change**:
`PS_CascadeShadows_fade` 365, `PS_AlphaTransmission` 167, `PS_TrailmapDeformData` 95,
`PS_PedAlphaTransmission` and its decals 122, `PS_MirrorReflectionTextured_Eight` 60,
`PS_Textured_Eight` 53 (of 346), entity masks 121, alpha prepasses 33, 22 breakable-glass
programs, depth and deferred resolves, water. The 13 programs translated without the quad
helpers (9 mirror, 2 `PS_Textured_Eight`, the 2 red-dot sights) are all among them.

What our runs load: the 765 run logs kept (the prison, the boat mission, free roam in town,
the runs of 2026-12-03) name 35 of the 1,149 between them, 32 or 33 in a long run: entity
masks, water, depth and deferred resolves, shadow masks, the hair buffer. Of the
`PS_Textured_Eight`, mirror, `PS_AlphaTransmission` and breakable-glass variants they name,
none is a changed one. The glass this switch would change is not in reach of our saves.

Picture and cost, on seven recorded frames replayed with the shaders translated without and with
the switch (`replay --retranslate`, then `--shaders`; pool by day twice, the town's shop front,
a car's interior by day, a street and two car interiors at night): 6 to 14 of a frame's 1,500 to
1,600 programs change. Pixels that differ by more than 8 between the two sets: 0 in three frames
(greatest difference 1), and in the other four no more than between two replays of the same set
(pool 1 to 19 against 0 to 18; town 48 to 96 against 50 to 64; a dark car interior 9,699 to
14,027 against 7,039 to 15,642: that frame's own noise). One thing follows the switch: in one
pool frame 12 pixels at the edge of a woman's hair (`PS_HairStrandVBuffer` is a changed
program) take another value in 2 replays of 3 with it, in none of 3 without; not seen at
the picture's size. The frame's time on the card, the sets
by turns, nine loops: +0.08, -0.01 and +0.01 ms on three frames (the same set against itself:
+0.01, -0.05, -0.05); on the pool and town frames the second set reads +0.7 to +1.1 ms slower
even when it is the same set, and the switch adds nothing to that. Pictures in
`~/Games/victory-logs/i67-kill-pictures/`.

Unit tests (`emit::tests::a_killed_pixel_stays_in_its_quad`, theirs in our programs' form, and
`a_lane_killed_before_a_derivative_is_read_by_its_quad`, one lane of a quad killed before its
neighbour's difference across x) pass on the card under Wine, and check that the switch changes
the translation where the kill is the lane's own branch and not where the quad helpers hold.
With the switch off the same texels come out right as well, even with 48 instructions between
the kill and the read: these small programs do not show the defect on RADV, as their author
found on his. The crate's suite under Wine: 318 pass, 1 fails
(`stub_pipeline_is_created`, which fails on `linux-wine` too); clippy as the CI runs it, with
and without all features: clean.

In the game, by turns (runs 669-672, both sets warmed first: 25,790 translated and 195 refused
each): the boat save 27.2 ms a frame with it (run 671) and 27.0 without (run 672), the card 95
and 94 % busy, the interview's pictures the same to the eye; town 24.5 ms with it (run 670),
where that morning's runs without it read 24.8 to 26.7 (runs 665-666, the late-fence
build). Run 669, town without it, does not count: the walk of `town-keys.txt` took the character into the tattoo parlour and the
police arrested him (the walk starts at the shops' doors and drifts from run to run; it was
the run without the switch). No hang or reset of the card.

The four conditions for a change that is neutral on the frame:

1. It acts: 18 or 19 of a run's 665 pixel programs are changed ones, and the boat run with it
   made 37 new host pipelines where the run without made 1.
2. Nothing costs: the card's time on replayed frames, the frame in the two saves.
3. Picture as it was; the code keeps every branch and every join, and refuses nothing new.
4. `VICTORY_KILL_CONTINUE=0` on the command line undoes it, on translations already cached.

Not checked: the house's frosted glass, a mirror, the red-dot sight, where the glass programs
it changes would be drawn; glass at night in town (the shared save starts by day) and the
prison's windows (no log from either names a changed glass program); town without it on the
same walk (run 669 lost, not run again); `VICTORY_QUAD_GUARD` and `VICTORY_DPP_INACTIVE` are
not in this tree, so it was not tried against them.

### HDR light textures share one host copy: `VICTORY_ALIAS_SHARE=1` in play-1080p.sh (issue #96, runs 673-681, 2026-12-03)

The title packs HDR light as R9G9B9E5_SHAREDEXP into R32_UINT textures with compute shaders
(which cannot store R9G9B9E5) and samples the same memory through an R9G9B9E5 texture placed
over it. We gave the placed texture a host copy of its own, filled by `texture::alias` through a
buffer each time a list read it after a write: 59 such pairs in town and in the boat save
(runs 670-671), from 60x34 to 2048x2048, eleven of 1920x1080, all R32_UINT under R9G9B9E5.

With `VICTORY_ALIAS_SHARE=1` (Darner ee4bfd2b, `DARNER_ALIAS_SHARE`; ported by hand in
`crates/victory-gpu/src/resource/alias_share.rs`) a host texture shaders write in a 32-bit
format is made with `CreateCommittedResource3`, in the common layout, castable to R32_UINT,
R32_SINT, R32_FLOAT and R9G9B9E5; the placed texture takes that same host copy, and its views keep
the title's format. The lists already keep their states by host copy, so a barrier for either
title texture moves the one texture. Nothing is copied. Off in the runtime unless set; on in
`scripts/play-1080p.sh` (`VICTORY_ALIAS_SHARE=0` as a `KEY=VALUE`: as before). The card must
report relaxed format casting (D3D12 OPTIONS12): vkd3d-proton does on the RX 7900 GRE, and
Darner's `examples/cast_probe.rs` (now `crates/victory-gpu/examples/cast_probe.rs`) makes the
texture all six ways there and reads words written as R32_UINT back through R9G9B9E5 exact in
256 of 256 texels, filtered within 1 % in 240 of 240.

- **It acts.** With it: 57 host textures made castable, every pair shares, no alias copy, no
  castable creation refused, no pair left apart (runs 674, 675, 677, 680). Without: 59 pairs
  copied (673, 676, 678, 679).
- **Town, Gapfels' save, standing still (`town-keys-still.txt`), eight runs in two batches of
  opposite order (off on on off, on off off on).** The idle camera picks its shots at random,
  and the title's draws a frame went from 2,700 to 8,700 between shots, so the frame lines of
  all eight runs are fitted together on draws with the switch as a term: **-2.33 ± 0.25 ms a
  frame** from second 130 (-2.46 ± 0.20 from 100, -2.94 ± 0.17 from 60; residual sd 1.4 ms;
  the second batch alone -2.55 ± 0.22). By thousands of draws, the median frame with it is
  lower in every bin (-1.0 to -4.2 ms; 7k draws: 28.4 against 25.6). Card 95-98 % busy either way.
  These eight runs were all in the idle cinematic camera (black bars in the captures; see
  "Town figures redone with the view held" below): in fps about **+4 fps** (~46.4 -> ~49.8 at
  4,000 draws). The gain holds; its size in the normal view was not measured again.
- **The picture.** The second batch's frame 2048 is one shot in its four runs: the same with
  and without (sky, light, shadows, skin). A replayed frame (`victory replay`, `rec/town`) does
  not go through the alias copy, so it cannot tell. Boat save with it (run 681, every frame from
  100 to 175 s kept): the interview, the chapter card, the iguana, the pool and the boat on the
  water as before; every pair shared, no copy, no fault. No hang or reset of the card in the nine
  runs.

### Issue #96's other points: the translator's native bit-field extract left out; two small preventive fixes kept (runs 682-685, 2026-12-03)

- **`v_bfe_u32/i32` as DXIL `Ubfe`/`Ibfe` and integer min/max/min3/max3/med3 as
  `IMax/IMin/UMax/UMin`** (readmet3xt-lab/foxhound PR 381; their RTX 3060 under Windows: card
  95 -> 84 % busy). 18,565 of 25,694 programs change, 195 refused as before; `valu_tests` 40 of 40
  on the card (WARP is not there under Wine), with the bit-field edges (offset + width past 32,
  width 0 and 32). Town, standing still, old and new build by turns with `seq-runs.sh` (both with
  `VICTORY_ALIAS_SHARE=1`): **+1.10 ± 0.23 ms a frame with it** fitted on draws from second 100
  (+0.90 ± 0.22 from 130, +1.20 ± 0.28 from 60); by thousands of draws +0.9 (3k), +1.0 (4k),
  -0.3 (7k). Slower here: not merged, kept as tag `archive/i96-bfe-held`. Not split: min/max
  alone was not measured (on RADV, NIR likely made `imin`/`imax` of the compare and select already).
- **`bury()` drops nothing before `lag` submissions have finished** (pablogonz12/Scarlight PR 372):
  `checked_sub` instead of `saturating_sub`, so an object retired before the first submission
  (stamped 0) waits `lag` like the others. Unit test; runs 683-684 started and ran with it, no
  fault.
- **`victory warm` puts only a crash or a hang of the compiler in `warm-bad.txt`**
  (lobomfz/VIctory-xmem PR 81): an ordinary exit code (a full disk gives 2) is no longer written,
  and such lines already there are passed over by the warm and by the runtime
  (`known::bad_line_key`). Unit tests. No `warm-bad.txt` on this machine.

### Preventive fixes: crashes, freezes and stale bookkeeping (issue #97, runs 686-687, 2026-12-03)

Eight fixes from other lines, none seen failing here; kept because they act where they should,
cost nothing on the frame and leave the picture as it was. One commit each.

- **A console instruction rewritten under another thread's fault** (`console_insn.rs`,
  readmet3xt-lab/foxhound b83bf21b): every place the module rewrites is noted (`REPLACED`, 256
  places) before its compare-and-swap; a fault at a noted place whose bytes are by now the new
  ones resumes there instead of crashing. CLWB goes through the same aligned 16-byte store (NOPs,
  or a short jump over it where it crosses its 16 bytes) instead of byte by byte.
  `readable()`/`writable()` no longer overflow past the top of the address space (mandy 3cd5de60).
  **Not reached on this machine:** the Ryzen 9 9900X (Zen 5) has CLWB, CLZERO, MONITORX/MWAITX
  and RDPRU, so nothing faults; this is for Intel processors. Unit tests only.
- **A panicking job spread over threads** (`shadow::wide`, `wide_each`; foxhound 889e88a7): caught,
  said as an error and counted done, so the submitting thread no longer waits for ever holding the
  submission lock.
- **One-place fixes:** a section let go takes its size with it (`inplace.rs`, foxhound f6150850);
  `buffer_bytes` leaves out a copy that names no plausible object (above 47 bits or off 8 bytes),
  once warned (Darner 8d4ca164); the 32-bit `XMemFreeDefault` tells the GPU side before releasing
  (mandy 1341d658); port 1's `arrange` forgets the slice a page leaves for an unowned one (mandy
  3b5e702f); `XTaskQueueTerminate` on a composite queue cancels only its own tasks (mandy
  156827c1); a `HostHeap` that goes takes its queued flips and held-back slots with it
  (Androtim/MiniVI 3c0d9247, the `FLIPS`/`NEW_PENDING` half).
- **Runs.** Town, Gapfels' save standing still, the line of runs 682-685: 21.8 ms median frame
  (682-685: 20.4 to 24.0), card 95 % busy. Boat save to the boat (run 687, frames from 100 to
  175 s kept): interview, iguana, pool and boat as before. No fault, no device lost, no amdgpu
  timeout; none of the new warnings came up, and no shader-visible heap went in either run (the
  heap fix sleeps here). Unit tests of the fixes pass under Wine; the 7 tests that fail in
  `victory-gpu`, `victory-hle` and `victory-loader` fail the same at 12ad82576.
- **Redone with the view held (runs 738-745).** Run 686 sat 3-4 fps under 682-685 at the same
  draws, but all of them were in the cinematic camera. Four runs of the i96 build of 682/685
  against four of the i97 build with every later switch off: **43.8 -> 43.1 fps** (-0.7 ± 0.4 by
  run, -0.5 ± 0.2 at equal draws). The #97 fixes and the code that came with them cost at most
  half a fps; kept.

### Particles, smoke and dust indoors no longer lit by the sky: `VICTORY_AMBIENT_ALPHA=1` in play-1080p.sh (issue #99, runs 688-690, 2026-12-03)

- **What.** The title lights transparent surfaces and particles from a volume its rays fill
  (`CS_SpatialFilterAlpha`, 32x16x64, R11G11B10, table 1 dword 24). Without rays it keeps the
  sky's light everywhere. Right after that program, `ambient::Role::Alpha` bounds it to
  `VICTORY_AMBIENT_ALPHA` times the light around, with the same pass as `VICTORY_AMBIENT_AIR`
  (lobomfz/VIctory-xmem PR 186 by Spel0, e5a00326a; zocram4cc 5477bfd8; after KyleS98/VIctory-Neo
  a6e85c6). Reimplemented (our `ambient.rs` lacks their reflection roles); A/B-able.
- **Do we see it? Yes.** Boat save, the same frames at 0 and 1 (runs 688, 689): over Lucia's
  interview room a pale violet veil covers the whole background at 0; at 1 the room is dim and
  the window's light beam shows (frame 4096, mean brightness 0.159 -> 0.075). A slight haze in the
  car at night goes too (frame 1024). Outdoors (chapter card, iguana, road, pool, boat), matched
  frames move by -0.003 to +0.000 in mean brightness. The pass found its volume (32x16) and ran.
- **Cost.** Town, Gapfels' save standing still, `VICTORY_AB=10,VICTORY_AMBIENT_ALPHA` (run 690):
  +0.19 ± 0.39 ms a frame fitted on draws, nothing measurable. The log does not show whether the
  title ran that program in town. No fault, no amdgpu timeout. Redone with the view held
  (754-755, 10 min A/B, both orders): **43.3 -> 43.4 fps** (median at equal draws +0.0 ± 0.2, mean -0.0 ± 0.2).
- **Not checked.** The prison's interiors, and indoor emissives (phone screens) without the
  irradiance cache's rooms (kcdev1 `VICTORY_CACHE_ROOMS`, a separate and larger port).

### The guards' protection changes without Wine: `VICTORY_DIRECT_PROTECT=1` in play-1080p.sh (issue #59 source 7, runs 691-696, 2026-12-03)

- **What.** The guards made title pages read-only and writable again with `VirtualProtect`, which
  under Wine takes the lock of all memory that every write fault, query and write-watch asking of
  the process takes too. Pages shown with the host's `mmap` (`wine_map`) now change with the C
  library's own `mprotect`, found as `mmap` is (LloydNicholson/VIctory-Linux e8bf2982, re-done on
  our `wine_map` instead of a unix library). Wine's books keep them read-write: those reservations
  have no write watch, so a write fault reaches our handler as before (unit test
  `a_page_made_read_only_without_wine_faults_to_our_handler`). Only for a range wholly in one
  `VIEW_SPACE` reservation and shown as views; opened the way it was closed (`DIRECTLY`), and
  forgotten where Wine sets the protection again (remap, unmap, free). Two guards theirs lacks:
  `writable()` never trusts Wine for such a block (else a fault that finds nothing to open would
  be resumed for ever), and nothing outside those reservations goes the direct way (a write-watched
  page made read-only behind Wine's back loops in Wine's fault handler). Read once, not A/B-able.
- **It acts.** 2.9 million changes the direct way against 16,000 through Wine in 150 s (run 695).
- **Town**, Gapfels' save standing still, four runs off/on/on/off (691-694): fitted on draws,
  **-0.77 ± 0.48 ms a frame**; protection changes 5.8-6.2 -> 4.7-5.7 ms a frame (all threads),
  waiting for the guards 17.9-19.4 -> 13.7-17.0 ms, submitting thread the same. A change costs
  about as much as before: the kernel's `mprotect` of a 64 KiB block in a large mapping, not Wine's
  lock, is most of it here. Run 691 (off) ended at 238 s on the title's own breakpoint
  (`0x80000003` at image+0x2215c40, seen 7 times before, in runs 556-566).
- **Boat** (696, on): 28.4 ms as run 687, guards 4.8 ms; frames 140-160 s the same as run 689's
  (mean brightness within 0.01). No fault, no device lost, no amdgpu timeout in five runs on.
- **Redone with the view held (746-753, eight runs, opposite orders).** 691-694 were in the
  cinematic camera (+1.8 fps by run there). Now **45.9 -> 45.6 fps** (-0.3 ± 0.6 by run, the
  same at equal draws): neutral. Protection changes 4.0-4.4 -> 3.0-3.6 ms a frame, waiting for the
  guards 5.4-6.4 -> 4.2-4.8 ms; the card 99-100 % busy either way.
- Kept on by the rule for neutral changes (acts, costs nothing, same picture); `=0` as before.

### Spinning on the guards' lock: `VICTORY_GUARD_SPIN=200` in play-1080p.sh (issue #59 source 5, run 697, 2026-12-03)

- **What.** A thread that finds `GUARDS` taken (`guards()`, `guards_shared()`) tries it again,
  awake, for up to `VICTORY_GUARD_SPIN` microseconds (at most 1000) before sleeping on it: asleep,
  a waiter under Wine pays a futex round trip each way, and most holds last a few microseconds
  (trustno1-coder/VIctory-NVIDIA PR 3523; dankxylese/leotux 766afdb5). Unset or 0: as before.
  A/B-able (`VICTORY_AB=10,VICTORY_GUARD_SPIN`, 200 us in the phases that have it).
- **Town**, Gapfels' save standing still, with `VICTORY_DIRECT_PROTECT=1`, 44 phases of 10 s:
  waiting for the guards (tally) **19.5 -> 12.0 ms** a frame on all threads, time in the waits
  58.6 -> 51.9 ms, waits 563 -> 677 (a spin that gives up is counted too); changing protections
  6.0 -> 6.7 ms, kernel askings 2.2 -> 2.6 ms; **frame -0.08 ± 0.61 ms** (pairs -0.08 ± 0.22).
  The card paces town, so the waits it saves give no frame. CPU time spent spinning not measured.
- **Redone with the view held** (756-757, 10 min A/B, both orders, with `WRITE_SITES=auto`):
  median 43.7 -> 43.6 fps (-0.2 ± 0.2 at equal draws), slowest tenth (p90) 40.2 -> 39.7 fps (**-0.4 ± 0.2**, -0.37
  and -0.43 in the two orders). A possible small cost on the slow frames, at two standard errors.
- Kept on, on the owner's word (2026-12-03); `=0` as before.
- With it, `guard()`'s test that a range is clean whole reads the clean set's words
  (`Bits::all`) instead of counting its blocks one by one (TaynanGT/Vice-Tay 20c5818d), the empty
  range kept true as the count had it (unit test `all_says_what_the_count_said`).

### The flag stores that change nothing: `VICTORY_WRITE_SITES=auto` in play-1080p.sh (issue #59, runs 698-703, 2026-12-03)

- **What.** The title raises "drawn this frame" flags in its objects at nearly every use
  (`or byte [r9+9eh], 1` at image offset `0x4e9d2ae`, `or byte [r9+31h], 80h` at `0x4e9d821` in
  the retail build), in memory the guards keep read-only: a guard fault, a copy and a guard again
  for a byte that mostly stays as it was. `write_sites` (in the tree since #8, never measured here)
  makes such a store look at the byte first. `VICTORY_WRITE_SITES=auto` gives it those two places
  when the image's hash is the retail build's (`RETAIL_FLAG_STORES` in `apps/victory/src/run.rs`;
  per-build offsets under our name, docs/asset-policy.md), without a file and without learning;
  `=<file>` as before. After TrustNo1-Coder/Darner 5f72767b (`DARNER_WRITE_SITES=auto`): write
  faults above 4 GiB 53-63k -> 16-23k per 10 s on their Windows machine.
- **Town**, Gapfels' save standing still, four runs off/on/on/off with the two places in a file
  (698-701, `places=2`): guard faults **310 -> 145** a frame, waiting for the guards
  **14 -> 5.4 ms** a frame on all threads, changing protections 7.0 -> 4.0 ms, blocks made
  read-only 335 -> 167; fitted on draws, **frame -1.73 ± 0.40 ms**. These runs were in the
  cinematic camera (+3.5 ± 1.7 fps by run, mostly run 698's slow shot).
- **Redone with the view held** (730-737, `auto`, eight runs in two batches of opposite order):
  **43.9 -> 45.3 fps** (+1.4 ± 0.6 by run; +0.9 at equal draws, the off runs drew a little more);
  waiting for the guards 12.4-13.1 -> 4.6-6.1 ms a frame, card 97-99 -> 99-100 % busy. About
  **+1 fps**. Kept on.
- **Boat** (703, `auto`): `places=2`; 29.0 ms against 28.4 (696), guards 3.6 against 4.8 ms;
  frames 140-160 s the same as 696's (median rmse 0.017 at 240x135). No fault, no amdgpu timeout.

### A fault asks about its one page: `VICTORY_PAGE_ASK` (issue #59, run 702, 2026-12-03)

- **What.** `writable()` (the fault handler, when another thread may have opened the block) and
  `readable_view()` ask `QueryWorkingSetEx` about the one page first, `VirtualQuery` about its
  region only when the page is not in memory (readmet3xt-lab/foxhound a4354ff, from
  ProjectLeonida/mandy 8361d0374). Wine fills the page's protection and its shared bit (unit test
  `a_fault_asks_about_its_one_page` passes under Wine). On in the code, `=0` as before; A/B-able.
  Its `VICTORY_SECTION_MB` half is not ported (not with port 1, not under Wine).
- **Town** (702, A/B, with the three above): about half the questions answered by the page
  (132,000 against 131,000 in 600 s, some 15 a frame); **frame -0.07 ± 0.08 ms**, guards the same.
  Too few questions here to show; kept by the rule for neutral changes.

### Joined parts in one call to the queue: `VICTORY_PARTS_ONE_CALL` (issue #60, runs 704-707, 2026-12-03)

- **What.** The joined parts of a submission (`VICTORY_JOIN_PARTS`) went to the queue a call
  each; now in one call, each part's first list behind a wait for all work at the start of its
  prelude (after mich0206/AntoninMichelq 2cc6fa38, `VICTORY_PART_CALLS`; merged as
  `9c6307d8b`, measured now). On in the code, `=0` as before; A/B-able.
- **Town**, Gapfels' save standing still, two A/B runs in both orders (704, 706; 705 lost to
  other load on the machine, residual sd 11 ms): calls to the queue **40 -> 18** a frame for ~310
  lists, 22 waits for all work; frame **-0.24 ± 0.07** and **-0.24 ± 0.14 ms** (medians fitted on
  draws), about **+0.6 fps** at ~49 fps; the submitting thread waits for the card 4.3 -> 3.65 ms;
  the card 99 % busy either way.
- **Boat** (707, on): 28.7 ms as 703 (29.0); frames 140-160 s the same as 703's (median rmse
  0.010 at 240x135); no device lost, no amdgpu timeout. One run, not a series by turns (#77).
- With it, `descriptor::in_shader_heap` takes no empty range and saturates its end
  (ProjectLeonida/mandy cb30a595, after TaynanGT/Vice-Tay 0f102de): a copy of 0 bytes into a
  placed shader-visible heap no longer makes the next submission wait a heap sync; unit test.

### A list fills the same table constants once: `VICTORY_CONSTANTS_ONCE` (issue #60, runs 714-715, 2026-12-03)

- **What.** A table's constant buffer is filled at submission into scratch memory its slot shows
  (`HostList::constants`, was `defer_constants`). Now, until the list next writes title memory, a
  second slot showing the same bytes joins the first fill (`FillTo::Slots`) instead of a fill of
  its own; on the card each slot is pointed at the bytes read once (ProjectLeonida/mandy 357c7102,
  TheGeogeo). Ours keys on the source the fill reads after `forward_fill` too, and moves the
  remembered steps when refreshes are put among the steps (`take_coming`'s splice), which theirs
  does not. On in the code, `=0` as before; A/B-able; a frame line counts asked and filled.
- **Town**, Gapfels' save standing still (714, stopped after 38 phases; frame interval 8.333 ms
  and MangoHud's own 60 fps limit lifted, `MANGOHUD_CONFIG=read_cfg,fps_limit=0`): 822 constant
  buffers asked a frame, **309 filled** (62 % joined); frame **-0.13 ± 0.09 ms** (about +0.3 fps,
  not significant); the submitting thread waits for the card 6.5 -> 5.8 ms; card 98 % either way.
  That run's idle camera wandered (5,987 draws a frame): judged within the run only.
- **Boat** (715, on): 556 asked, 219 filled; frames 140-160 s the same as 707's (median rmse
  0.012), light and skin unchanged. Kept by the rule for neutral changes.
- **Redone with the view held** (758-759, 10 min A/B, both orders): **43.3 -> 43.3 fps** (median
  +0.0 ± 0.2, mean +0.0 ± 0.2). Neutral; kept.

### The title's present goes once the frame ahead is nearly sent: `VICTORY_PRESENT_RELEASE=2` in play-1080p.sh (issue #60, runs 716-723, 2026-12-03)

- **What.** The title waiting at its present goes on once the present ahead of it is being done
  or has at most `n` submissions in front of it in the line, never with two presents ahead
  (Androtim/MiniVI 405926d6, PiloteCode; 2 in their play line). Unset: as before. A/B-able.
- **Town**, Gapfels' save standing still, `=2`, two A/B runs in both orders (120 fps cap,
  MangoHud's limit lifted; 717 with the awake keys, draws steady at ~7,700):

  | | 716 | 717 |
  |---|---|---|
  | median fps | 39.4 -> 39.1 (-0.3 ± 0.2) | 40.3 -> 39.4 (**-0.9 ± 0.1**) |
  | mean fps | the same | the same |
  | p90 (the slowest tenth) fps | 34.7 -> 36.5 (**+1.7 ± 0.3**) | 34.5 -> 36.0 (**+1.5 ± 0.1**) |

  Frames come more evenly; their mean does not change, and the median frame is slower.
- **Again, with the view held** (`town-keys-still-awake.txt`), and at the boat, runs 720-723
  (`VICTORY_TITLE_FREE=0`):

  | | median fps | slowest tenth (p90) fps |
  |---|---|---|
  | 720, town | 43.8 -> 43.6 (-0.2 ± 0.2) | 39.5 -> 40.7 (**+1.2 ± 0.4**) |
  | 721, town | 44.1 -> 43.8 (-0.3 ± 0.3) | 39.5 -> 39.8 (+0.3 ± 0.2) |
  | 722, boat | 45.7 -> 48.3 (**+2.6 ± 1.0**) | (cutscenes: ± 5) |
  | 723, boat | 43.8 -> 47.5 (**+3.7 ± 0.9**) | (± 8) |

- **On in play-1080p.sh** (`VICTORY_PRESENT_RELEASE=2`), on the owner's word: steadier frames are
  worth a median under 1 fps lower in town, and the boat gains outright. Unset: as before.

### The title's threads on every processor: `VICTORY_TITLE_FREE` (issue #60, runs 718-719, 2026-12-03)

- **What.** The title's `SetThreadAffinityMask` / `SetThreadGroupAffinity` and
  `SetProcessPriorityBoost` are bound to ours: its threads run on any processor of the process and
  keep the boost when woken (Androtim/MiniVI 80c97d4f, after bigboss22869 and VIctory-NVIDIA PR
  2803). On unless `0`; A/B-able (its pins set again at each turn).
- **It acts under Wine:** with it off, 30 title threads are pinned (8 to CPUs 0-7, 11 to 8-12,
  3 to 8-13, 7 to 0-13, one alone on 13; some on the CCD of our list threads, 6-11,18-23); with
  it on all 55 run on 0-23 (`/proc/<pid>/task/*/status`, by phase).
- **Town**, two A/B runs in both orders (120 fps cap, MangoHud's limit lifted): median fps
  41.3 -> 41.4 (+0.1 ± 0.3) and 44.8 -> 44.7 (-0.1 ± 0.3); slowest tenth -0.1 ± 0.5 and
  +0.4 ± 0.6. Nothing: the card paces (98-99 % busy). Kept on by the rule for neutral changes.
  (718's view still wandered, 2,757-9,867 draws a phase; 719 with the stick pushes 5,360-7,305.)

### Town figures redone with the view held (runs 730-759, 2026-12-03)

Standing still in town with `town-keys-still.txt`, the title's idle camera takes over after a
while: cinematic shots with black bars at the top and bottom of the picture, 2,400-9,000 draws a
frame, close-ups at 3,500-4,500. **Runs 673-714 were all in that camera** (bars in the captures,
top and bottom 5 % of rows darker than 3 of 255; steady draws do not rule it out, run 704 was
steady and cinematic). Runs up to 713 also had MangoHud's own 60 fps limit (`fps_limit=60` in
its config); phases at 60 fps in 697, 705, 706 and 708. The normal view standing still is
6,500-7,700 draws, 43-46 fps with today's line.

`town-keys-still-awake.txt` (Enter at 30 s, then W 0.3 s and S 0.3 s every 4 s) keeps the normal
view: no bars in any capture of runs 719 and 730-759. With it, and with
`MANGOHUD_CONFIG=read_cfg,fps_limit=0` and `VICTORY_FRAME_INTERVAL_MS=8.333`, what was judged
from separate runs was redone, and the A/Bs that were small:

| Switch | Before (cinematic camera) | Redone (runs) | Normal view, fps | Verdict |
|---|---|---|---|---|
| `WRITE_SITES=auto` | +3.5 ± 1.7 fps by run (-1.73 ms) | 730-737, 4+4 runs | 43.9 -> 45.3 (+1.4 ± 0.6; +0.9 at equal draws) | holds, about +1 fps; on |
| i96 build -> i97 (#97 and the rest) | 686 3-4 fps under 682-685 | 738-745, 4+4 runs | 43.8 -> 43.1 (-0.7 ± 0.4; -0.5 ± 0.2 at equal draws) | at most half a fps; kept |
| `DIRECT_PROTECT=1` | +1.8 ± 0.5 fps by run (-0.77 ms) | 746-753, 4+4 runs | 45.9 -> 45.6 (-0.3 ± 0.6) | neutral; on |
| `AMBIENT_ALPHA=1` | -0.2 ± 1.0 fps | 754-755, A/B 10 min, both orders | 43.3 -> 43.4 (+0.0 ± 0.2) | neutral; on |
| `GUARD_SPIN=200` | +0.4 ± 1.5 fps | 756-757, A/B 10 min, both orders | median -0.2 ± 0.2, p90 40.2 -> 39.7 (-0.4 ± 0.2) | possible small cost on slow frames; on, owner's word |
| `CONSTANTS_ONCE` | +0.4 ± 0.3 fps | 758-759, A/B 10 min, both orders | 43.3 -> 43.3 (+0.0 ± 0.2) | neutral; on |

Not redone, judged sound: `ALIAS_SHARE` (+4 fps in the cinematic close-ups; its size in the
normal view not measured again), the native bit-field extract (slower, not merged), `PAGE_ASK`,
`PARTS_ONE_CALL` (+0.7 fps), `PRESENT_RELEASE=2` (717 was already in the normal view) and
`TITLE_FREE` (719). The "46 -> 50 fps in town" of the session was cinematic close-ups, and about
+4 of it was `ALIAS_SHARE`. In the normal view, today's full line is about +1.5 fps above the i96
build (45.3 in 730-737 against 43.8 in 738-745, two batches: less sure). No hang or reset of
the card in the 30 runs.

### The heartbeat watchdog's int3, and two preventive fixes from Darner (issue #102, runs 760-761, 2026-12-03)

- **The crash.** Runs 557-566 and 691 ended on `0x80000003` at image+0x2215c40, the heartbeat
  watchdog's thread. In the image the game runs (`fsr-native-4k-sdr/victory-image-b99f876b74d4a77f.dll`,
  the same bytes in the plain one) the 11-byte `mov dword [0], 0` we take out at +0x2215c35 is
  followed by an `int3` (`cc`), then the title's code goes on (`mov rax, r15` ...). So "goes on"
  fell on the breakpoint each time the watchdog fired. The site `HEARTBEAT` is now 12 bytes (store
  + `cc`, checked byte for byte), and `HEARTBEAT_CODE` is a 9-byte and a 3-byte `nop` over both.
  `VICTORY_TITLE_WATCHDOG=1` keeps the title's bytes as before. Unit tests: each code covers its
  site whole; the 12-byte write leaves the next instruction alone and refuses a build without the
  `int3`. The log line is now `patched site=0x2215c35 what="... and the int3 behind it"
  value="goes on"`. The watchdog fires rarely (7 runs since 2026-12-02): success is no `0x80000003` at
  +0x2215c40 in later runs.
- **Run 556** ended on another `int3`, +0x19f4f58: `call +0x2478440 ; test al, al ; jne +1 ; int3`,
  a title assert that failed 0.5 s after start, just after "unified memory: the driver did not
  bind physical pages there" (the `VICTORY_UM` series only). Not the watchdog; not patched.
- **`VICTORY_SKIP_TITLE_ASSERTS=1`** (off, in no play line; tyr0nsur/Darner 6ff7e83a): a
  diagnostic switch. The loader's handler steps over an `int3` of the title's image when the next
  byte is code (not `cc` padding), logged once per site. A skipped check can fail further on.
- **xmem `Pages::take`** (Darner 63986c37): once the page numbers in order ran out, the fallback
  counted the never-given numbers from `next_page` up as free, and a later take in order could give
  the same number twice; `next_page` now goes to `PAGE_LIMIT` at the first fallback. Preventive
  (that fallback's log line is in none of our logs). Unit test extended.
- **Indirect window** (`draw.rs`, Darner ff80a7a8, CodeFloe #190, the `draw.rs` hunk only): with no
  whole record left before the arguments' end, the window of one record at the longer step read
  past them; the plain stride is kept now. Preventive.
- **Town**, Gapfels' save standing still (awake keys), 600 s at 120 fps cap, read from 100 s:
  base (`6fbe19183`, run 760) 42.7 fps median, 42.9 mean, slowest tenth 41.3; with the four
  commits (run 761) 43.7 median, 43.7 mean, slowest tenth 42.4 (23.4 -> 22.9 ms median), draws
  7,245 / 7,179 a frame. Within the ~2 % between runs: neutral. Same picture (frame 8192).
  No `0x80000003` in either run. Merged under the rule for neutral changes.

### The translator's fixes from the forks, counted (issue #61, 2026-12-04)

Step 0: the 195 refusals over `shaders.rpf` are all `GS_VoxelizeGeneric` ("a container without a vertex, pixel, compute or mesh program"), as before, so the work went to wrong translations. Baseline 57571b997: 25,694 translated, 195 refused. The fixes come from DexNom/VIctory (its PR heads 208, 211, 216, 227, from the local mirror: GitHub blocks the repo since the DMCA of 2026-12-01) and from VIctory-NVIDIA's open pull requests (its mirror too). Counted one at a time, each on top of the last kept one; "changed" is the number of programs whose text changes against the cache of the step before (same translator version).

| commit | what | refused | changed |
|---|---|---|---|
| 9b974393f | DexNom #227: LDS past the program's allocation reads 0, drops writes | 195 | 490 |
| c01e3f70f | DexNom #216: v_cndmask takes uniform and constant masks (its pixel DPP8 test dropped) | 195 | 0 |
| 97032fdad | DexNom #211: a lane mask a skipped compare region leaves 0 | 195 | 0 |
| 52ec167a1 | NV #2678: no double rounding in float-to-integer | 195 | 0 |
| 3ccfb92ba | NV #2484: centroid reads with evalCentroid (adds one refusal path, unused here) | 195 | 0 |
| 91369b202 | NV #3759: VCCZ from the scalar VCC at the guest wave width (adds one path, unused here) | 195 | 0 |
| f3892a3fd | NV #1972: s_lshl<n>_add sets SCC to its carry (code only) | 195 | 0 |
| 09c647224 | NV #2365: v_mov and v_cndmask abs/neg bitwise (code only) | 195 | 14,427 |
| 33e6a83eb | NV #2462: v_cmp_class source modifiers bitwise (code only) | 195 | 507 |
| 140dd2954 | NV #1421: SCC on signed add and subtract (merged upstream) | 195 | 7 |
| f9b6c104a | NV #1285: byte and halfword CBV loads at their byte addresses (merged upstream, code only) | 195 | 0 |
| 44f5175a6 | TRANSLATOR_VERSION 0x4c00_0009, test fixes | 195 | - |
| 9cf5986c8 | xmem fe13f182 part: early depth of the cell-window prepass (one program, by blake3); a v_cvt_f32_u32 edge test (NV #2018 test) | 195 | 1 |
| 74812ca8d | VIctory-NVIDIA 6bbb6bca: mesh groups in whole console waves, mesh loops left through their exit at the limit, 16-bit writes over registers the host lacks (its oracle tests not taken); TRANSLATOR_VERSION 0x4c00_000a | 195 | 291 |

Already in linux-wine, not ported: DexNom #208 (a first interpolation half, `io.rs` `first_halves`, 15cc76c39 and 81a8e2e31 do it), DexNom 47810889 (a branch to the next instruction is one edge, `ir.rs` with its own test), DexNom a96cf87f (normalised buffer codes, `norm_quotient`, 9a6c829d6). Ported later in the same issue: xmem fe13f182 (the early depth of the cell-window prepass, by the blake3 of its container, `ForceEarlyDepthStencil` in the shader flags) and VIctory-NVIDIA #2018 (only its test, rebuilt as `v_cvt_f32_u32_rounds_once_at_the_edges`, since the probe it extends is not in this tree). VIctory-NVIDIA 6bbb6bca: all of its translator code (`lower.rs`, `mod.rs`, the same lines as upstream), but for its `end_exit` helper: it sets the block's tail and ends the block, and here the tail is set before `exit()` runs (the exit cap's arm does not move the current block), so the arm ends the block itself. Not taken: its oracle tests (`diff_tests.rs`, which need the GDK compiler). (The commit message of 74812ca8d says "part" and names `every_thread_blocks` and `meet_refuse`: 6bbb6bca has neither; and its "318 pass" came from a stale test binary, the run of the commit's tree is below.)

Pictures: nine recorded frames (`rec/`) replayed with the baseline exe (57571b997), the stack's (44f5175a6), the xmem part's (9cf5986c8) and the mesh part's (74812ca8d), `victory replay --image`, fresh caches, one loop. Faces, pool, legacy: 0-2 pixels apart. Arm captures: under 80 pixels, the largest cell (a hand, a tray) the same side by side. Fast: 1,417 pixels apart (stack against mesh), 1,748 between two replays of the baseline. Town, replayed again and again (2026-12-04 audit), pixels apart by 2 levels or more between two replays of the same exe: baseline 3,700-5,400 (4 replays), f3892a3fd 10,500-12,900 (3), 09c647224 15,800-29,700 (3), 44f5175a6 18,300-33,100 (3), 74812ca8d 15,200-28,500 (3); between the stack and the mesh part, 26,600; the largest difference 15-36 of 255 in every pair, mostly 1-3 levels, nothing seen by eye (the car park crop the same side by side). So every step is within the noise of its own replays, but those replays grow less reproducible: the LDS bound (9b974393f, the one step before f3892a3fd whose translations change) doubles the baseline's spread and the bitwise abs and neg (09c647224) doubles it again, in tiles over the ground and along edges. Not found why: both add ALU work, and the baseline's own spread shows the title has races whose outcome follows timing (a guess, unchecked). (An earlier count here gave the baseline 147 pixels and the stack 18,997: ImageMagick's AE and one bucket of a histogram, not pixels by 2 levels or more.)

Tests: `victory-shader` under Wine in the test prefix. At 44f5175a6, 319 tests: 318 pass. At 74812ca8d, 331 tests (4 ignored): 330 pass, `v_cvt_f32_u32_rounds_once_at_the_edges` among them; `stub_pipeline_is_created` fails, on 57571b997 too (this runtime accepts a zero digest).

Timing, 082cb1591 (before the xmem and mesh parts) against 6be4ef944, `play-1080p.sh`'s settings at 120 a second, runs `i61-*` of 2026-12-04 in order ABBA, two a side, read over seconds 140-240 (fps of the median frame). Boat save: 37.3 and 35.5 before, 37.4 and 36.2 after: no change (the cutscene's shots fall at other moments run to run). Free roam, the car park of `town-keys-still-awake.txt`: 43.9 and 44.3 before, 46.3 and 46.5 after (+2.3 fps, +5 %), the card 99 % busy on both; the after runs drew 6,800-6,900 draws a frame against 7,175-7,260, at the same framing (frames 4096 and 8192 of run 1 of each side look alike, and of run 2): the game draws less, not the same faster. Not found why; one guess, unchecked: occluders drawn by mesh programs had lost the triangles of lanes 32-63 before 6bbb6bca.

### More ranges remembered as taken whole: `VICTORY_SHADOW_WHOLE` (issue #106, runs 762-765, drives 5-6, 2026-12-04)

Host copies of title buffers (`shadow.rs`) refresh the 64 KiB end pages of a view unless the view
is remembered as taken whole since its last change. The 2 slots of `CopyNotes::ranges` (the last
and the longest) are kept, with their lock-free mirror, and next to them a `Whole` list of up to 16
ranges (xmem PR #368, lucamzanon, 5b966716a and 8e1368c60): a range inside a newer one is dropped;
past 16 the smallest goes (of equal sizes, the highest in memory). `ranged()` answers the later of
the two rules. `VICTORY_SHADOW_WHOLE=0` keeps the 2 slots alone, and then counts, in the
"recording per frame" line, the MB copied again that the 16 would have kept. Unit tests (4, run
natively: the Wine test prefix hung on gamescope): never later than taken, sixteen views all
known, inside a later one goes, past sixteen the same ones left out.

Timing, `VICTORY_AB=10,VICTORY_SHADOW_WHOLE`, fitted on draws (`tools/ab-fit.py`), frame with the
16 against without: town car park still (762, 763) -0.05 ms (se 0.15) and -0.04 (0.14); boat save
(764, 765) +0.64 (0.72) and +0.10 (0.64). Copies avoided: 0.5-1 MB a frame in the car park,
0.1-1.8 at the boat, about 1 % of the bytes copied. Driven in town by hand (Gapfels' save, 11.5
min, 68 phases, ~30 fps, 6,000-13,000 draws): median +0.12 ms (se 0.64), mean -0.50 (0.87), 1.1 MB
a frame avoided; a first drive of 2 min gave -0.73 (1.74). Neutral in fps (30 fps ± 0.6); in town
each 1,000 draws cost ~1.5 ms a frame, not these copies. Boat picture checked by eye by Carlos.
Merged under the rule for neutral changes, on by default.

`VICTORY_KEYS_DRIVE=1` (`gameinput.rs`, off by default), for these drives: W and S also press the
right and left triggers.

### The graphics heap's twin in the card's memory: `VICTORY_HEAP_TWIN`, held (issue #104, runs 766-770, 2026-12-04)

- **What.** Darner's heap twin (TrustNo1-Coder/Darner `ea36ba94`, follow-ups to tyr0nsur/Darner
  `ef01f05d`; on by default there since `f6e84ff9`, +15-18 % in town on an RTX 5070 under
  Windows). Re-done on our tree behind `VICTORY_HEAP_TWIN=1`: `xmem` makes the title's 185 MB
  graphics heap (0x4ddf0000+0xb900000, kind 0x42000, flags 7) private memory below 4 GiB with
  `MEM_WRITE_WATCH`, the title's splits and page mappings in it do nothing; its last 174 MB get a
  twin in a `GPU_UPLOAD` heap; title buffers there are placed in the twin (`port::place_in`), and
  the 4 KiB parts written are copied up before each submission (`heap_twin::sync`, from our
  `watch` journal: `writes_after`) and by a thread ahead. The layout is given for the retail
  build only (`RETAIL_GRAPHICS_HEAP` in `apps/victory/src/run.rs`). Its `CBV_ALIGN` half
  (`48dab5c9`, `0f8f872a`) was not taken: renderer port 5 already reads constants where the title
  has them. Read once at the start: not A/B-able. Kept as tag `archive/i104-heap-twin-held`
  (`cf47787ca`), not merged.
- **Under Wine.** `VirtualAlloc2` with `MEM_WRITE_WATCH` below 4 GiB works, and `GetWriteWatch`
  gives the 4 KiB pages written (unit test `the_private_heap_is_watched_below_4_gib`); Proton's
  write watch is the kernel's (userfaultfd and `PAGEMAP_SCAN`), not a fault handler of Wine's.
- **What differs from Darner.** On their Windows line port 1 places nothing ("not one stretch of a
  section"), so the heap was copies kept by guards: ~87,000 write faults per 10 s that the twin
  takes away. Here port 1 (`VICTORY_PORT_CONSTANTS=1`) already places the whole 185 MB in place
  with no guard and no copy: the twin only moves where the card reads (its memory instead of the
  PC's through the bus), against copies on the CPU.
- **It acts.** Run 770: ~10 MB a frame copied up (2,500 parts), 16 of 17 submissions' syncs
  already covered by the thread ahead (that thread 3.7-4.0 ms a frame, 2.6 ms of it asking the
  write watch); guard faults 204 -> 143 a frame, blocks made read-only 799 -> 149, waiting for
  the guards 38.9 -> 6.4 ms (all threads). The per-thread fault sampler took one sample only.
- **Town, driven by hand** (Gapfels' save, Carlos through Sunshine; run 770 against
  i106-drive6, the same line without the twin): **30 -> 18 fps** (fitted on draws, 0.75 ms per
  1,000: +25.0 ± 1.8 ms a frame at equal draws), the card 87 -> 58 % busy. With the twin port 1
  has no region left (the heap is no longer view memory: "0 regions in place"), the heap's first
  11 MB are copies again, and the thread that copies back went from 3.3 ms and 0.3 MB to
  20-24 ms and 10 MB a frame (fetches of card copies 4 -> 12 ms, looking through copies in the
  PC's memory 0 -> 10.8 ms); renderer port 2 no longer adopts the title's view heap (178 records
  found by the fallback). The one drive was enough: a loss of this size is no noise.
- **Verdict.** Not merged. To gain anything here the twin would have to keep port 1's region and
  port 2 over the heap's first parts, and then only the card's reads move; the town is limited by
  the processor (~1.5 ms per 1,000 draws), so little to win. Runs 766-769 were starts to get the
  drive keys right.
- **Drive keys.** Under Wine's French layout the key at W's place is Z: with
  `VICTORY_KEYS_DRIVE=1` it pressed the brake and the accelerator at once, and A's place was Q
  (a shoulder). Now the four places (scan codes) move and drive and press nothing else
  (`5481d8e45`, unit test).

### Long frames, part one: upload ahead measured, DirectStorage through libdeflate (issue #105, runs 771-773, 2026-12-04)

Town drives by hand (Gapfels' save, Carlos through Sunshine), each switch turned every 10 s
(`VICTORY_AB=10,<switch>`), phases under 1,000 draws left out, fitted on draws.

- **`VICTORY_UPLOAD_AHEAD` off** (run 771; kroeeee-eeee/RDNA-proton-line `622eac3` and zocram4cc
  `6e3f997ec` found fewer long frames off): at equal draws the same, median -0.3 ± 1.1 ms with
  it on, p90 -0.2 ± 2.3, p99 -1.2 ± 3.5. By side: off 29.5 fps, 79 frames of 50 ms or more
  per 1,000, 4 of 100 ms; on 31.2 fps, 59 and 0 (on drew a little less). Their gain off is not
  found here; it stays on (`scripts/play.sh`).
- **`VICTORY_DSTORAGE_LIBDEFLATE=1`** (kroeeee-eeee/RDNA-proton-line `560437d`): each zlib stream
  of DirectStorage inflated by libdeflate in one call into the whole destination, instead of
  zlib-rs; the same bytes (their tests). Made A/B-able here, and the streams and MB/s of each way
  logged. It acts: 779 against 603 MB/s a thread (run 773: 630,551 streams, 42.7 GB in 54.8 s,
  against 532,713, 36.5 GB in 60.5 s), about a fifth less of the workers' time. The frame:
  run 772 (3 min) +1.0 ± 2.0 ms, 34.3 -> 35.3 fps, p99 55 -> 47 ms; run 773 (longer)
  -0.2 ± 1.0 ms, 31.7 -> 31.5 fps, p90 37 -> 44 ms: the tails went opposite ways, neutral.
  Merged under the rule for neutral changes, on in `play-1080p.sh` (`fd6c77cac`); `=0`: zlib-rs.
  libdeflate (C, MIT) through `libdeflater`/`libdeflate-sys` 1.26.1 (Apache-2.0), pinned; its
  `build.rs` only compiles libdeflate's C files with `cc`.
- **Four lock and order changes, one drive** (run 792, 10 min, the four switches turned every 10 s
  in all combinations, 68 phases fitted on draws, 42 fps): DirectStorage's oldest batch first
  (`VICTORY_DSTORAGE_ORDER`, PRBC `49aacaa` after ReVIctory `f49e421`) -0.32 ± 0.51 ms; one worker
  woken per read (`VICTORY_DSTORAGE_WAKE`) +0.15 ± 0.51; the placed texture made outside the
  table's lock (`VICTORY_PLACED_UNLOCKED`, lobomfz/VIctory-xmem PR 355 `4e6ec00a`) -0.08 ± 0.51;
  pipeline loads waiting only for the same exact name (`VICTORY_LIBRARY_NAME_GATE`, PR 335
  `1d234cc0`) -0.29 ± 0.51. The same warnings as runs 772-773, no error. All neutral, all
  merged on (`15e9d43d7`, `b1ac1dfde`); `=0` (`fair`, `all` for the first two) as before.

### Textures placed at tight alignment: `VICTORY_POOL_TIGHT`, on (issue #87, runs 792-803, 2026-12-04)

Pooled textures (`pool.rs` `texture()`) were each given a 64 KiB multiple of a block. Now, where the
host says it has tight alignment (`D3D12_FEATURE_D3D12_TIGHT_ALIGNMENT`, tier 1 or more), a texture
is asked with `D3D12_RESOURCE_FLAG_USE_TIGHT_ALIGNMENT` and its piece takes the size at the alignment
the host answers (4 KiB for most). Port of lobomfz/VIctory-xmem PR #306 `9bba82dbbc` (Jenslee
Dsouza; RX 9070 XT: rounding 1,161 -> 108 MB). Unlike `VICTORY_POOL_SMALL`'s 4 KiB ask (two device
losses on 2026-11-25), the host lays the texture out for the alignment it gives. `=0`: as before.
The log says the tier once and counts the textures every power of two.

- **Our vkd3d-proton** (Proton Experimental 11.0-20261112) answers tier 1. In town, of 65,536
  textures asked, ~61,700 come out under 64 KiB (2.9 GB of them).
- **16 GB, no ballast** (town, still-awake keys, 240 s): the card held by the game 13.0 GiB off
  (run 799) -> 11.8-11.9 GiB on (798, 800-803); median frame 43.0 off, 43.0-43.7 on (separate
  runs, not an A/B); the same picture at frame 4096.
- **A simulated 8 GB card** (`tools/vram-ballast.py 7680`: a Vulkan process holds that much VRAM
  beside the game, which then sees a 7.4-7.8 GB budget): PC memory the card uses in its place
  (GTT) 12.6 GiB without (run 795) -> 8.9 GiB with (797); clean picture.
- **Device losses:** none in the six runs on (797, 798, 800-803), none in the kernel log.
- Merged on, under the rule for neutral changes (memory gained, no frame cost, same picture).

**Also tried for #87, not taken** (runs 792-795, ballast as above): BoyfriendOfMandy's
`VICTORY_ROOM_REAL` (cc44c44d: no room for textures by free space in blocks with the card within
256 MiB of its budget) leaves a shop wall and the lead black at 8 GB, where the count before shows
them; `VICTORY_TEXTURE_RETRY` (a1244386: a texture refused for want of memory tried again after
500 ms) never acted, no texture being refused at 12 or 8 GB. Patch kept in
`~/Games/victory-logs/i87-room-real-retry.patch`.

### Three crash fixes from other lines (issue #107 points 2-4, run 805, 2026-12-04)

Each in its own commit, under the rule for neutral changes (the mechanism acts or is checked by its
test, nothing measured against it, clean picture):

- **The heartbeat watchdog's second loop** (`HEARTBEAT_2`, `+0x2215d9b`). The title picks one of
  its two heartbeat loops per run; #102 covered the first (`+0x2215c35`). In the second, the hook
  call and the store to address 0 (`+0x2215da9`) are jumped over: `xor eax, eax ; jmp` to
  `+0x2215db7`, over the 7 original bytes `48 8b 05 a6 05 fa 04` (checked first; the same in our
  image). From kcdev1/victory-linux-native `watchdog()` (main after `f941f58`, which had only the
  first loop). `VICTORY_TITLE_WATCHDOG=1` keeps the title's bytes. Unit test: landing address and
  hook pointer (`0x71b6348`). Run 805: `resolution: patched site=0x2215d9b`, `Done`.
- **APU heap blocks held while the XMA decoder uses them** (`crates/victory-hle/src/modules/audio.rs`):
  `heap_bytes` returns a `HeapSlice` holding the block's `Arc<Allocation>`, so an `ApuFree` during a
  decode no longer frees memory under it. zocram4cc/victory-linux-perf `8d1bd745`, applied as it
  is, with its test. Found by reading; no known audio crash goes with it.
- **16 MiB stacks** for `victory-aside` and the pool threads (`victory-land` and the others of
  `land.rs`): under Proton, Wine ended them with "virtual_setup_exception stack overflow" on the
  2 MiB default (PRBC/RDNA2-proton-cherrypick `d6a92d1`, after zocram4cc `776fa814`). Preventive:
  no "stack overflow" in run 805 or in our earlier logs.

Unit tests (victory-loader, victory-hle, own prefix): the two new ones pass; the 3 failures are on
the known list (`net::only_loopback_is_reachable`, `xgamesave::a_kept_blob_past_the_link_limit_is_copied`,
`load_probe`). Run 805 (town, Gapfels' save, `VICTORY_KEYS_DRIVE=1`, ~4 min): no crash, no
device loss, no amdgpu timeout, picture as before. Its frames (median 44.6 fps over the run) do
not compare with drives 774/792 (43.4/43.3): part of it is in the cinematic camera, and no switch
lets an A/B in one run.

### Held changes merged off: issues #56 and #58's branches (2026-12-04)

`i56-held` and `i58-held` were merged onto linux-wine and the branches deleted. What they hold
was measured neutral here (the card paces) and judged in the table above; it is kept for a
machine whose processors set the pace. Merged **off by default**, `=1` turns each on:
`VICTORY_SKIN_FILL`, `VICTORY_TEXTURE_IDLE_BACKOFF`, `VICTORY_MAPPED_BATCH` (its view-before-mapping
risk above stands: do not turn it on without a series), `VICTORY_NARROW_BARRIERS` (on by default
since 2026-12-13, `=0` turns it off; `1`, or
`place`, `groups`, `buffers`). On by default as on the branch, since they never fire here (0 a
frame): `VICTORY_COPY_CLIP`, `VICTORY_FILL_PLACED_SOURCE` (`=0` as before). Not taken:
`VICTORY_PORT_LATE` (never run; its places in `card_steps.rs` and `watch.rs` were rewritten since).
Unit tests: the four known failures, plus `watch::rearm_tests` flaky on linux-wine itself (one
failure in three runs at `24fd01309`, six passes of six with these commits). Branches with
measured costs (`i55-held`, `i96-bfe-held`, `i104-heap-twin-held`) and pull request 100's
`i60-late-fence` are kept as tags `archive/<name>`.

### A car's paint light and dark by turns after a load: `VICTORY_AMBIENT_SPECULAR_BOUND_ALONE` (issue #108, 2026-12-04)

In Gapfels' save, the dark pickup on the car park (TAPXR on the tailgate) went light and dark from one frame to
the next for a few seconds after the player was first seen. Runs 807-830 (the save at the start, filmed with
`tools/film-park.sh`, watched by Carlos):

- Steady with `VICTORY_AMBIENT_SPECULAR=0` (809, 814, 815), with `=20,1` (822: the title's value kept almost
  everywhere) and with `VICTORY_AMBIENT_SPECULAR_BOUND=0` (827, 828).
- Flickering with every other form of the reflections' stand-in: no direction (`DIR=0`), a wider normal, buffers
  of its own, the alpha layer off, the estimate 2, 3, 8 and 20 times as bright, the sky kept (`1,1`, `1,0.5`),
  and the title's value kept for 3 or 6 s.
- The stand-in's line says why. In the 10 s when the player appears, 115 to 144 of about 520 dispatches of
  `CS_RayMiss` have no depth among their tables (0 before and after). `without_depth` gave those the light
  around, the same everywhere, while the others got the estimate along the reflected direction.

`VICTORY_AMBIENT_SPECULAR_BOUND_ALONE` (on; `=0` as before; A/B-able) leaves a dispatch without a depth as
the title had it when one with a depth was followed in the last half second. Where no dispatch has a depth (the
boat mission's rooms) it stands in as before: run 830, 800 to 1,140 every 10 s, none left. Run 829 (the car park,
`play-1080p.sh`'s line): 101 still stood in (a stretch with no dispatch with a depth), 28 left; Carlos: the
paint changed colour once, no flicker. The line gives the count left.

The trees in the background on the left also dropped out for one frame in these runs, not often (run 809,
69.9 s of its film: the whole tree and the palms gone, the buildings there). Not this cause: still open
in #108 (`VICTORY_THIN=0`, `VICTORY_PORT_CONSTANTS=0` were too short to say).

`VICTORY_TEXTURE_LOOK_MS=4000` (#108 point 1, lobomfz/VIctory-xmem PR #496: the longest wait between two
looks at a texture slot whose memory is away counted by the frame's time, not by passes) was tried on the car
park and not taken (runs 840-843, 2026-12-05, two pairs, ~65 s each). The `texlate` line's "last look that
found the memory away to the upload" came later with it, not sooner: mean 326/375 ms without, 535/708 ms with;
90 % <250/<500 ms without, <250/<4000 ms with. Carlos saw the trees go blurry and sharp in both. 41.1 -> 41.1 fps.

### Floors and the aquarium frosted white-blue in Jason's house: the miss program left out for opaque and transparent surfaces (`VICTORY_RAYMISS_KEEP`, issue #140, runs 1308-1317, 2026-12-10)

Carlos's screenshots of 2026-12-09 and 12-10 (`~/Games/victory-logs/frosted-floors/`; the launcher window:
`play-1080p.sh --release`, Series X, 1080p out, FSR 3.1.6 quality, distance "middle"): in Jason's house the
parquet, the bed, a door and the aquarium's glass were covered in a white-blue grain where the sun came in.

- Not `VICTORY_AMBIENT_SPECULAR_BOUND_ALONE` (5145a2b0): in his own log of 13:19 and in run 1308 (A/B by 8 s)
  the stand-in's line counts 0 dispatches left as the title had them, on and off, except during the load.
- Port of trustno1-coder/VIctory-NVIDIA `e2d7854e` (PsyloZ, read from the mirror): a dispatch of
  `sr_tracing:CS_RayMiss` whose first root constant is 0 or 1 (opaque, transparent) is not run, so those rays
  keep what the screen-space passes found instead of the sky's light; water's still runs (left out, water
  holds earlier frames' bytes). `VICTORY_RAYMISS_KEEP=1` runs it as before, with
  `VICTORY_AMBIENT_SPECULAR(_ALPHA)` after it; with it left out the stand-in no longer applies to those
  surfaces. Under `VICTORY_AB` naming `VICTORY_RAYMISS_KEEP` (diagnostics builds), A/B-able. Default on, in
  `play-1080p.sh` and the launcher alike (it is the code's default).
- Car park (run 1310, A/B of `VICTORY_RAYMISS_KEEP` and a diagnostics-only `VICTORY_AMBIENT_SPECULAR_OFF`):
  the pickup's hood clean with the port, a light grain with the miss program and the stand-in (as before), and
  frosted with the title's sky alone (= `VICTORY_AMBIENT_SPECULAR=0`).
- Jason's house, played by Carlos (the save does not start there; `tools/i140-hand.sh`): in run 1311 (four
  phases by 8 s) the grain stayed in every phase; the title's temporal filters seem to carry it from the phases
  with the miss program into the others. In runs 1312 (the miss program never run for opaque surfaces) and
  1313 (no miss program at all, water's too), Carlos: **parquet and aquarium clean; the bed and a door still
  frosted**, with no miss program at all. Their grain is another pass's: in an F9 capture (run 1314, frame 5080,
  `VICTORY_DUMP_TARGETS=1`) the bed is white-blue in three 1280x720 R11G11B10 targets written after the
  reflections (dispatches 10345, 10354 and 10390 of that frame, 160x180 groups); maybe the probes'
  light on rough surfaces (not checked). Left open in #140.
- Boat save (run 1317, A/B by 8 s): water, the boat's wake and Lucia's interview the same in both phases; no
  black or stale water.
- Cost, car park, `VICTORY_AB=10,VICTORY_RAYMISS_KEEP`, two runs (1315, 1316, frame interval 8.333 ms):
  68.6 -> 69.1 and 69.5 -> 69.6 fps, p90 low unchanged (~64 fps); `ab-fit.py`: the miss program costs
  +0.03/+0.11 ms (se 0.06). Free.

Square blocks on glass, the follow-up (2026-12-10 afternoon): with the miss program left out, its image
(R11G11B10, half the picture's size) was no longer written, so the texels the screen-space passes resolve
nothing for kept what the memory held; with targets sharing memory (`VICTORY_ALIAS_SHARE`), another target's
bytes: blocks of sky on a glass coffee table and on car windows (Carlos's screenshot of 14:26, his run of
14:24). Port of trustno1-coder/VIctory-NVIDIA `ab37f19a` (diego, PR #3411, open there; Darner has the same as
`DARNER_RAYMISS_CLEAR`, off): where the program is left out it is bound and its image cleared by a pass of
ours (`ambient::clear_miss`), direct and indirect; `VICTORY_RAYMISS_CLEAR=0` leaves the image as it was
(A/B-able). Run 1318, played by Carlos from the car park, the clear on the whole run: "c'est fixé". Not
measured for cost (NV: 71.3 against 71.0 ms, within the noise; one 8x8-group clear of a half-size image).

Diagnostics added with it (diagnostics builds only): F9 with `VICTORY_CAPTURE` captures the frame after the
press as if listed in `VICTORY_CAPTURE_FRAMES` (its ops, and its targets with `VICTORY_DUMP_TARGETS=1`; from
the same commit), and `VICTORY_AB=<s>,VICTORY_RAYMISS_ALL` leaves the miss program out for water too.
`tools/ab-frames.py <log> <capture folder>` says which A/B phase each saved frame was in.

### The title's range allocator under its own lock: `VICTORY_TITLE_RANGE_LOCK` (issue #109 point 1, runs 846-849, 2026-12-05)

From lobomfz/VIctory-xmem PR #466 (vMohammad24, `a8df01c`; their xmem #436 "allocator freeze" and #142, a
crash on a -1 link), in `crates/victory-loader/src/range_allocator.rs`, applied at load time in
`apps/victory/src/run.rs`:

- The title's 16-bit range allocator (array at `+0x908f020`) has a slot ensure at `+0xbc0380` that reads a
  slot's sizes without the allocator's recursive lock (`+0x76b8e70`), then calls the free and alloc helpers,
  each taking the lock alone. Two workers on one slot can both fail the check and break the linked lists: a
  cycle hangs a worker (with our heartbeat sites, #102/#107, an endless freeze, not the title's watchdog), a
  dangling -1 link faults. The 15-byte prologue (checked) becomes a 14-byte jump to a wrapper that takes the
  lock (`+0x4b40`), calls the original through a trampoline and releases it (`+0x4d9dab0`).
- `is_free_node` (`+0xad52d0`) let index 0xffff through: `je` -> `jbe` at `+0xad52e2` (9 bytes checked).

Checked in our image (`victory-image-b99f876b74d4a77f.dll`): the bytes are those the patch checks; the
function takes three arguments (rcx, edx, r8; r9 is not read) and tail-calls `+0xbc0750`, which then runs
under the lock too; the helpers take the same lock object. `VICTORY_TITLE_RANGE_LOCK=0` leaves the title as
it is. Each part logs a line ("range allocator: slot ensure wrapped with lock", "is_free_node sentinel check
patched"), or a warning when the bytes differ. Their unit tests kept.

Runs 846-849 (Gapfels' save standing in town with the still-awake keys, `play-1080p.sh`'s line, the same
exe, lock / `=0` / lock / `=0`, no bars in any capture, ~6,800 draws): **47.1 / 47.1 / 47.1 / 47.2 fps**,
21.2 ms each. No cost. Whether the freeze is gone takes long sessions by hand (it came after 40 min and
more in xmem's reports); none of our logs had a fault at `+0xad533c` or `+0x2626911` before. Merged on,
under the rule for neutral changes.

### The house-repairs freeze, and two small descriptor fixes (issue #109, issue #113 points 6-7, runs 1029-1033, 2026-12-06)

**The tint lookup that never ends (`VICTORY_TINT_LOOP_FIX`, on).** From gamingwithhomie/larp PR 553 by way of
ReTerryDavis/ReVIctory PR 194 (`crates/victory-loader/src/tint_lookup.rs`, their tests kept). The retail
build's per-object tint lookup (`+0x50eb750`) probes the global tint table (`+0x876fc50`, groups of 16
one-byte tags and 16 eight-byte records, 0x90 bytes) one group after another and never stops: an object
whose key is not in the table spins a render worker forever, and no frame begins again (larp saw it when
the house repairs task completes). The step to the next group (`+0x50eb9d1`) now jumps into the int3
padding at `+0x55e824d` (51 bytes free, 39 used), which leaves through the function's own exit
(`+0x50eb910`) when the group has an empty slot, and steps on otherwise.

Checked in the title before taking it, because stopping there is only right if a key is never stored past a
group that has an empty slot: the title's own find on the same table (`+0x56c6340`, which returns -1 for a
missing key) stops exactly so (`vpsignb` of the tags by themselves, then `vpmovmskb`, `+0x56c63e1`); the
table has no single-entry erase, only a clear of every slot to `0x80` (`+0x55bfa00`) and a rehash that
moves full slots alone into fresh groups (`+0x1d5cc70`). The cave uses the title's `vpsignb` test (larp and
ReVIctory tested bit 7 alone: the same on this table, which has no other tag with bit 7). The function
returns nothing; its exit is the one it takes when an object has no record to tint, so the object draws
untinted for that frame. Both sites' stock bytes and the build's hash are checked before anything is
written; a unit test checks them against the retail executable (`VICTORY_TINT_LOOP_TEST_IMAGE`).

**A sampler record left in a view heap.** From lobomfz/VIctory-xmem PR 668 (larp PR 665, ReVIctory c8e29fa):
`make` now knows the heap it writes into, and a `View::Sampler`/`ConsoleSampler` record found in a
CBV/SRV/UAV heap's slot is not made (a sampler descriptor where the card reads an image or buffer one);
the caller's null view goes there, and a warning says so (`skipping a sampler record left in a view
heap`). No switch: it acts only on that record.

**The array stand-in has 256 slices (`VICTORY_NEUTRAL_SLICES=0`: one, as before).** From ReVIctory 985d218 (that
part only): the gray stand-in of a `Texture2DArray` view not there yet was one slice, so a load of slice 1
or more read black; it is now a 1x1 texture of 256 slices, the view `ArraySize` 256.

Runs 1029-1033 (Gapfels' car park with the still-awake keys, `play-1080p.sh`'s line of the day: FSR 4.1.2
balanced, `UNCLAMPED`; the same exe, on / `TINT_LOOP_FIX=0 NEUTRAL_SLICES=0` by turns): **57.5 / 56.8 / 57.1 /
57.1 fps**, card 135-137 W, no error. Each run logs `tint lookup: Done`. The sampler warning came in none
of the five runs (car park and boat save): a guard for a case not seen here. The boat save (run 1033,
75.5 fps from 65 s) and the car park look as before in the captures. The freeze itself needs a save at the
end of the house repairs task, which we do not have. All three merged on, under the rule for neutral
changes.

### The indirect light's depth plane, card-written windows kept, and three small fixes (issue #113 points 1-5, runs 1077-1090, 2026-12-07)

**The indirect light's stand-in reads the depth plane (`VICTORY_AMBIENT_DEPTH_PLANE=0`: the stencil's, as
before).** From Slaktarn700/SlaktarnVI 5177642 (found by ReVIctory f7126d9), the depth part only. The resolve's
stand-in read the scene's depth at table place `(0, 464)`. That view is the stencil plane of the depth texture.
Every run logs both formats once (`the indirect light's resolve: view formats at (0, 464) and (0, 688)`), and
in all 14 runs it read `stencil_slot=Some(22) depth_slot=Some(21)`: format 22 is `X32_TYPELESS_G8X24_UINT`,
format 21 is `R32_FLOAT_X8X24_TYPELESS`. It now reads `(0, 688)`, after checking that the view there is 21 or
41. Otherwise it does nothing and logs `the depth slot holds another view`; that line came in no run.
SlaktarnVI's other changes in that commit (`AMBIENT_MOST` 8, no jump in `AMBIENT_SETTLE`) were not taken.

**An idle window the card wrote stays (`VICTORY_KEEP_CARD_OWNED=0`: let go as before).** From
VGLALALA/ReVictory-RDNA3 a131f17 (ReVIctory 627da77). With `VICTORY_WC_NO_BACK=1`, what shaders write into
write-combined title memory stays only in the copy (`card_owned`). `let_go_idle` now keeps a loose window
that has such ranges while its title memory is committed. We have no EXACT eviction, so this one place is
all. The memory line counts them: `idle windows kept for what the card wrote in them`. That count was 0 in
every run. The boat runs let 445-2,829 windows go (2-14 GB), and none had a range the card owned.

**A table made with an entry that had no view is made again (`VICTORY_FORGET_VIEWLESS=0`: kept).** From
Caionickpi/KaynVI 45f70fb0, where a `0xc0000005` followed the warning `a table entry without a view`. Our
version clears that table's `fresh_tables` entry once the table is made, not inside the loop. The warning
came in no run.

**Every view heap a list binds keeps its stride table.** zocram4cc/victory-linux-perf 2d87acf6 (larp PR
277), cherry-picked as is. The `list.keep()` moves before the `first_use(ONCE)` test, keyed per table, so a
second heap bound later in a list is kept too. No switch: it only keeps an object alive longer.

**`Wait32BitValueX` takes its mask (`VICTORY_WAIT_MASK=0`: all ones, as before).** From larp PR 259. The call
has a mask and flags after the reference. A 32-bit wait now compares `value & mask`, both for title memory
and for writes still pending (`holds_for`). Waits whose mask is not all ones are counted (`a 32-bit wait
with a mask`). The title made only 64-bit waits in these runs (`wide=true`, 161 in run 1087's ops).

Runs 1077-1084 at Gapfels' car park, still-awake keys, `play-1080p.sh`'s line of the day (FSR 4.1.2
balanced, `UNCLAMPED`, preset B), the same exe by turns. Mean fps from 55 s: on 59.0 / 56.6 / 57.1 /
59.1 (mean 57.9); the four switches at 0: 62.3 / 56.0 / 57.4 / 57.7 (mean 58.3, spread 2.7); no error. Runs 1085-1090,
boat save by turns (on / `AMBIENT_DEPTH_PLANE=0`), every frame from 95 to 97 s (`VICTORY_CAPTURE_SECONDS`,
the counsellor in the interview room). Runs 1088 and 1089 caught another shot and are left out. On the same
shot, two on runs differ by 58k pixels at 4 levels and 8.0k at 16, two depth-plane-off runs by 55k and 6.4k,
and on against off by 47k-61k and 6.1k-11.4k. The room's brightness is 27.35 / 27.36 against 27.33 / 27.40.
The change stays within the runs' own noise. A dark room seen when the camera turns from a window
(SlaktarnVI's case) was not filmed. No unit test fails beyond the four known on `linux-wine`; two are new
(`a_32_bit_wait_compares_the_value_through_its_mask`, `an_idle_window_the_card_wrote_stays_while_its_memory_is_there`).
All five merged on, under the rule for neutral changes.

### Null buffer UAVs of the view's kind, the audio mix's lock, the queue's suspend, and three switch and crash traps (issue #109 points 2-4 and later, runs 1113-1132, 2026-12-07)

**Null buffer UAVs of the view's kind (`VICTORY_NULL_UAV_KIND=0`: typed `R32_UINT` for every buffer, as before).**
From lobomfz/VIctory-xmem PR 671 (`a4a66af`). When the host cannot make a buffer UAV, `null_for` wrote a
typed null whatever the title's view was. Translated shaders read raw and structured buffers through raw
handles, and vkd3d-proton makes a raw view a storage buffer and a typed one a texel buffer. `null_buffer_uav_desc`
now writes `R32_TYPELESS` with `D3D12_BUFFER_UAV_FLAG_RAW` unless the view is typed (stride 0, not raw, a
format). The typed null is the old one, byte for byte. Raw nulls are counted at powers of two (`a null buffer
UAV made raw`). The count reached `n=16384` in every car park run and `n=32768` in every boat run, so
16-65 thousand nulls a run were of the wrong kind before. Two unit tests from the PR
(`null_buffer_uavs_encode_the_handle_kind`, `null_buffer_uavs_are_accepted_by_the_device`).

**The audio mix gives the stream lock back when it has no output (`VICTORY_AUDIO_MIX_UNLOCK=0`: left as
the title has it).** From iceboerg00/larp-amd 434b085b (gamingwithhomie/larp PR #211). `aud_mix_output_streams_q`
(+0x5267720) takes the stream manager's lock and, with no output stream, returns by the `je` at +0x5267747
without releasing it. When the title cannot open the default playback device, the audio thread then waits
forever and the title stops at the `int3` of +0x4dcbc9d, which `VICTORY_ASSERT_NOP` only hides. The `je`
(`0f 84 ae 05 00 00`) becomes `0f 84 32 05 00 00`, to the function's own exit that releases the lock
(+0x5267c7f, its 30 bytes checked first). A `resolution.rs` site, no hook. Every on run logs
`audio mix: the early return gives the stream lock back ... done=Done`. Not tested with no audio output (a
launch with the PipeWire sink missing): preventive.

**The command queue's Suspend and Resume (`VICTORY_QUEUE_SUSPEND=0`: `E_NOTIMPL`, as before).** From
gamingwithhomie/larp PR 1492. Slots 21/22 (0xb8/0xc0 in the title's newer layout) were empty. Suspend now
settles what was sent to the card (`settle_for_suspend`, `WHY_SYNC`) and returns `S_OK`; Resume returns
`S_OK`. Runs end by a kill, which never reaches it, so two runs closed the window instead, as the close
button does (`tools/close-window.sh` as a `SIDE=` tool, through `tools/x-close.py`: `WM_DELETE_WINDOW`, which
Wine turns into `WM_SYSCOMMAND SC_CLOSE`; a bare `WM_CLOSE` from `taskkill` is ignored by the title, runs
1127-1130). Run 1131 (on): `queue: suspended by the title (0xb8), its submissions settled ms=5.649`, then
`title suspended; ending the title` 25 ms after the close. Run 1132 (off): the warning, then the end 31 ms
after the close. The exit is no longer.

**Switches read by their presence.** From tyr0nsur/Darner c75b8c58 and b89f06df. `VICTORY_STRICT_JOINS` and
`VICTORY_MESH_OUTPUT_STRICT` are on only at `1`; `VICTORY_ROOT_SRV_DIRECT` through `switch::on`. Each was on
whenever its variable existed, so `=0` turned it on (40 programs stop drawing with strict joins). The grep
the issue asked for found one more: `VICTORY_CAPTURE_WORLD`, which kept frames at `=0` (and a run that keeps
frames does not compare). Unset is as before for all four; the shader cache key already holds the value, so
no translation changes. The translator's refusals were not counted again.

**Two ws2_32 exports Proton lacks.** From tyr0nsur/Darner 3c12163b. Proton Experimental's `ws2_32.dll` has
neither `WSAConnectByList` nor `GetAddrInfoExA`, and `host!` panics when an export is missing. Both now fail
with `WSAEOPNOTSUPP` and log once per name (`ws2_32: the host lacks this export`). The title called neither in
these runs (the line came in none). `net::only_loopback_is_reachable`, one of the unit tests that failed on
`linux-wine`, failed on exactly that (`ws2_32.dll lacks WSAConnectByList`) and passes now.

**The render target count is bounded at eight.** From tyr0nsur/Darner e233b4d5, in our form. `state::targets`
sized a `Vec` with the title's count; `target_handles` fills a fixed 8-entry array. Counts past eight are
logged at powers of two (`render targets past eight`): none in any run. Unit test
`render_target_counts_past_eight_take_the_first_eight`.

Runs 1113-1120 at Gapfels' car park, still-awake keys, `play-1080p.sh`'s line of the day (FSR 4.1.2
balanced, `UNCLAMPED`, preset B), the same exe by turns, the three switches at 0 for off. Mean fps from
55 s: on 63.2 / 64.7 / 65.8 / 64.1 (mean 64.4, p90 low 62.6); off 65.2 / 62.8 / 61.8 / 61.9 (mean 62.9,
p90 low 59.4). Runs 1121-1126, boat save by turns, from 65 s: on 64.6 / 65.9 / 63.2 (mean 64.6, p90 low
45.5); off 65.9 / 64.0 / 62.5 (mean 64.1, p90 low 44.5). No error, no amdgpu timeout or reset. Unit tests
(own prefix, `--no-fail-fast`, victory-gpu, victory-hle, victory-loader): the five new ones pass; only the
six already known on `linux-wine` fail (four in victory-gpu, `a_kept_blob_past_the_link_limit_is_copied`,
`load_probe`). All six merged on, under the rule for neutral changes.

### Title lists with nothing for the card left out of their submission: `VICTORY_SKIP_EMPTY_LISTS` (issue #116, runs 1091-1093, 2026-12-07)

ReVictory-RDNA3 f4643bdc with its follow-up 7fa3d9b9 (larp generation, re-done by hand): on Windows, on someone else's RX 7900 XTX, ~190 lists a frame with no work were left out, and the ~6 µs gaps between them gave +6.5 % fps. Here, a title list sent ahead is left out of `ExecuteCommandLists` when `HostList::untouched()` is true and no barrier was recorded into it. `rec::Rec`, which every host list goes through, notes each `barriers()` call and each `list7()` use (the newer kind of barrier, depth bounds); `Host::execute`, `execute_own` (the present's copy) and the unclamped wait mark their lists; our steps' list always goes; a part left with no list gets no queue call. Off with `VICTORY_GPU_TIMING`. A diagnostics line counts the lists a frame.

- **Count** (car park): ~307 lists a frame, 118-125 with no work, 40-46 of them with no barrier either; the rest carry the title's buffer barrier (a global barrier), which must run.
- **Frame** (run 1091, `VICTORY_AB=10`, 24 phases, ~4,400 frames a side): median +0.02 ms (se 0.16), neighbouring pairs -0.05 ms (se 0.05); 61.0 -> 61.5 fps mean, p90 low 54.9 -> 55.6: neutral. An empty command buffer costs next to nothing under vkd3d-proton.
- **Picture**: pause menu opened and closed at the car park, filmed (run 1092): it moves, no freeze of 2 s or more (ffmpeg `freezedetect`); boat interview (run 1093): clean, 0 errors.

Merged as neutral (the mechanism acts, no cost, clean picture, `=0` kept). `VICTORY_SKIP_EMPTY_LISTS=0` sends every list.

### Every pipeline made ahead, and a count on the picture (2026-12-08)

The title creates some 84,000 pipelines while it loads and draws with a few thousand of
them. A run makes the host pipelines of those earlier runs drew with during loading
(`early-pipelines.txt`), and any other at the first draw that wants it: a place never seen
stutters, and the first run after a change of the translator or of the driver compiles a
world's pipelines at the world's first frames. lobomfz/VIctory-xmem (f31bd1a5db) makes all
of them once, outside a run (`./run.sh warm`: 94,196 pipelines); iceboerg00/larp-amd
(122dec1db7) loads them at every start behind a count on the picture, and holds the title's
input until it is through. Here:

- **The book is kept** (`VICTORY_PIPELINE_BOOK=1`, now in `scripts/play.sh`): every
  pipeline the title creates is written down beside the pipeline library
  (`known-pipelines.bin` 50 MB, `known-shaders.bin` 199 MB after one start: 83,561
  pipelines), on a thread of its own. On the frame: nothing measurable (the boat save with it, run pipe-book1: cafe 36.8 fps, interview 45.6, boat 33.5; without, runs
  cmp-k1/k3/k4-keep: 36.8 to 37.0, 44.6 to 44.8, 33.0 to 33.2).
- **`scripts/play.sh --warm`** (and `play-1080p.sh --warm`, `play-lab.sh --warm`): no run;
  `victory warm` makes the host pipeline of every pipeline in the book, in processes of their
  own (a compiler that crashes or hangs costs one pipeline, named in `warm-bad.txt`), with the
  settings a run of the same line would have, which are part of what a pipeline is made from.
  A line every two seconds says how far it is: `pipelines 21000 / 84000 (25 %), 60 s, about
  180 s left`. It goes on where it was stopped. `WARM_ARGS="--used"`: only those earlier
  runs drew with; `"--jobs 8"`; `"--again"`.
- **Mesa's cache in a folder of the title's own** (`MESA_SHADER_CACHE_DIR`,
  `~/Games/victory-cache/mesa`, `MESA_SHADER_CACHE_MAX_SIZE=16G`; set by `play.sh` unless
  the environment names one). What the warm makes is kept by the driver, in Mesa's cache on
  disk; in `~/.cache/mesa_shader_cache` that is 1 GB shared with every program that draws,
  and whoever writes past it throws the oldest entries out. After the warm of all 83,561: 1.3 GB in
  107,920 files (1.1 GB before, the old folder at its limit). The folder begins as a
  copy of the old one, so that the first run from it is not a cold one.
- **A count on the picture** (`crates/victory-gpu/src/host/count.rs`): while 32 pipelines or
  more wait at once, a small box at the top of the picture, in its middle, says `PIPELINES
  830 / 1024` over a bar, and goes a second and a half after the last one. It does not depend
  on `VICTORY_PANEL`; `VICTORY_PIPELINE_COUNT=0`: never shown. The title is not held, and
  neither is its input (larp-amd's hold swallowed the scripted presses of its runs here for 13
  to 90 s). With nothing waiting a frame costs one load of a counter.

The warm, 16 processes, RX 7900 GRE, Mesa 26.3.1, the settings of the runs below:

| | time | each, ms: median / p90 / p99 / most | sum |
|---|---|---|---|
| first time, 83,561 pipelines (8,000 then 75,561) | 12 s + 132 s | 1.6 / 45.2 / 234.2 / 7,916 | 1,586 s |
| again (`--again`) | 67 s | 1.4 / 8.5 / 104.8 / 285 | 470 s |

None without a host pipeline, none ended its process. The second time Mesa's cache did not grow
by a file: what the first made is found, not compiled again (the 7.9 s one comes back in
0.3 s at most).

**All of them at every start (`VICTORY_EARLY_ALL=1`): a switch, not the default.** With
everything warmed, runs by turns (pipe-base1/all1/base2/all2 on the boat save, 215 s;
pipe-pbase1/pall1/pbase2/pall2 at the car park, 110 s; 4K from 1440p, FSR 3.1.6 quality, the
title's own detail, the frame limit lifted):

| | early list (default) | `VICTORY_EARLY_ALL=1` |
|---|---|---|
| pipelines loaded during loading | 4,263 to 4,315 | 84,230 |
| the last of them, after the first present | 16 s | 16 s (24 s the first time, below) |
| the world's first frame, boat / car park | 32, 32 s / 27, 27 s | 31, 32 s / 27, 27 s |
| cafe, fps (p90 low) | 37.7 (31.1), 37.6 (30.9) | 37.0 (29.9), 37.8 (31.6) |
| interview | 45.8 (40.2), 45.8 (41.4) | 45.8 (40.7), 45.8 (41.2) |
| pool | 21.8 (15.1), 12.3 (6.8) | 24.8 (19.4), 23.3 (17.5) |
| boat | 33.5 (28.9), 32.5 (27.9) | 33.7 (29.0), 34.1 (29.6) |
| car park | 38.3 (32.7), 38.0 (32.3) | 38.2 (31.8), 37.4 (31.9) |
| frames over 50 ms, the world's first 60 s, boat / car park | 5, 5 / 8, 7 | 10, 8 / 11, 4 |
| draws left out for a pipeline not made | none but the ray-tracing builder's, off | the same |
| process memory at its peak, boat / car park | 20.5, 19.8 / 17.5, 17.9 GB | 23.3, 22.9 / 19.0, 19.1 GB |
| card memory at its peak, boat / car park | 14.3, 14.5 / 13.2, 13.3 GB | 14.2, 14.2 / 13.5, 13.5 GB |

Nothing on the frame, the start as long, and 1.2 to 3.1 GB more of the PC's memory for
80,000 pipelines these scenes never draw with: the early list already holds what a place
seen before needs, and the warm makes a pipeline met for the first time a matter of
milliseconds. (The pool's 12.3 is a run of its low kind, as cmp-g1-budget's 11.6: two runs a
side do not tell the pool's two kinds apart, and no gain is claimed there.) The first of
these runs made 71,159 host pipelines the library did not hold yet, out of the driver's
cache, in 24 s of loading with no fault: unwarmed, the same switch once ended the title
inside the driver's compiler (`pipeline/known.rs`). With the switch the count on the picture
says `29351 / 60568` at the title's first frames and `15261 / 23356` under the loading
picture, and is gone before the world.

Not checked: a place never drawn before (an empty early list beside a warmed driver cache),
where `VICTORY_EARLY_ALL=1` could spare the first draw's wait: runs prepared, not made; the
warm with `play-1080p.sh`'s own settings (those above are `play-lab.sh`'s; another upscaler
or detail setting may be other pipelines, to warm once more); a change of the driver, which
empties Mesa's cache and makes the first warm a first time again; how large Mesa's folder
grows over weeks of play (16 GB allowed, 1.3 used); the count on a picture other than
3840x2160; play by hand.
### Idle copies given back: `VICTORY_KEEP_FREED=0` in the play line (2026-12-08)

Asked after the comparison with other builds at a 4K output (3840x2160 from 2560x1440, FSR 3.1.6 quality, the title's own detail, ray tracing off): our process showed 17.6-19.8 GB resident, xmem's 4.4, larp-amd's 7.9, and our pool scene of the boat save ran at 12-16 fps in two runs.

**What the 20 GB are** (`/proc/<pid>/smaps` summed by kind of mapping, every 5 s through a boat run):
- 10-14 GB are the title's page pool, Wine's shared memory. The pool is 6,236 MB; it is mapped twice (the title's views, and our own whole view of the section, `Section::kept`), and the kernel counts a page once for each mapping: about 6.5 GB of pages. The memory map line says the same (12,472 MB mapped, where run 1073 of 2026-12-06 had 6,236).
- 6-7 GB are private: about 3 GB of the title's heaps, 3 GB below 4 GB, 0.9 GB elsewhere. larp-amd's process has as much (6.9 GB).
- The resident set is a poor measure across builds: memory lent to the card's driver is in no process's count. xmem's 4.4 GB leave out 9.6 GB of it (its unified memory puts the title's graphics memory there). What the PC loses in a boat run (`MemAvailable` before the launch minus its lowest): ours 19-22 GB, xmem about 14, larp-amd about 10.

**What grows.** The host copies of windows of title memory outside buffers (`shared_buffer`: the PC's memory, the card's driver's): 9.5 GB at the interview, 12.9-16.7 GB at the pool, over 6.2-7.5 GB of title memory. 4,096 MB of them are in the card's memory (`VICTORY_WINDOWS_BAR_MB`), the rest in the PC's. With `VICTORY_KEEP_FREED` (on since 2026-11-25) a window nothing uses stays five minutes while 12 GiB are free, so in a run of a few minutes none goes. At the pool the driver's memory passes 13 GB and the kernel swaps the game out (zram): 2.6-3.4 GB of the process in a minute in the runs that collapsed.

**Measured, boat save at the 4K output, by turns, four runs a side** (fps / p90 low by scene, scenes lined up by the films' cuts):

| | Pool | Boat | Swapped out (peak) | Driver's memory at the end |
|---|---|---|---|---|
| Kept (default) | 22.3 / 16.3, 12.3 / 6.2, 23.9 / 19.0, 21.8 / 15.4 | 32.9, 31.4, 33.0, 32.9 | 0, 2.6 GB, 0, 1.1 GB | 10.8-14.6 GB |
| `VICTORY_KEEP_FREED=0` | 24.0 / 18.3, 24.2 / 18.9, 23.6 / 17.7, 23.5 / 19.4 | 33.1, 33.0, 33.2, 33.2 | 0 | 4.8-5.3 GB |

- The café (37 fps) and the interview (45) are the same on both sides. The peak of what the PC loses is the same too (about 20 GB at the pool): the windows in use at once are what they are.
- Car park, same output, two runs a side: 39.7 and 38.0 fps kept, 38.2 and 39.0 given back (p90 low 32-33 on both sides); the PC loses 17.7 and 16.9 GB kept, 14.7 and 14.2 given back.
- `play-1080p.sh`'s own settings (1920x1080, the driver's FSR, reduced detail), boat save, runs 1238-1240: pool 31.6 fps kept, 33.9 and 34.2 given back; café 65.8 / 66.2, 65.9; interview 95.1 / 96.2, 96.5; boat 55.2 / 56.0, 56.2. The process holds 10.7 GiB of the driver's memory kept, 3.7 and 3.8 given back.
- Pictures: eight shots of the films at 4K and three captured frames at 1080p look the same on both sides.

**The safety it gives up.** The keeping was added after two lost devices of 2026-11-25, on Windows: a shader read memory given back seconds before, a page fault there. Here, with it off: no lost device, no line of the card in the kernel's log (no GPUVM fault, no timeout) in 4 boat runs and 2 car park runs at 4K, 2 boat runs at 1080p, and one boat run of 8 minutes (the driver's memory 10.2 GB at the pool, then 5.1 GB to the end; 43 fps in its last three minutes). That is about 35 minutes of two saves, not a proof. `VICTORY_KEEP_FREED=0` goes into `scripts/play-1080p.sh` (and so `play-lab.sh`); the code's default and Windows are as before. `VICTORY_KEEP_FREED=1` as a KEY=VALUE keeps them. It also lets empty texture blocks and scratch chunks go sooner (`pool.rs`, `host.rs`), which these runs include.

**Tried and left:**
- `VICTORY_WINDOW_BUDGET_MB=2048` (idle windows capped, the rest kept), three runs: pool 11.6, 22.9, 23.5 fps, swap in two of them (1.2 and 0.4 GB). The first of the three overlapped another session's disk work.
- `VICTORY_WINDOW_KB=1024`, and `VICTORY_WINDOW_KB=256 VICTORY_WINDOW_TAILS=1`, one run each: the windows shrink (11.1 and 6.9 GB at the end against 12.9) but the driver's memory does not (12.5 and 12.2 GB), and the pool gains nothing (22.4 / 17.7 and 21.2 / 14.9).
- **Windows over the same memory.** With the debug line of each window made (`VICTORY_LOG=victory_gpu::shadow=debug,info`): 2,648 windows, 13,208 MB, over 6,164 MB of title memory: 1,180 of one 4 MiB cell (4,720 MB), 654 of two cells (5,232 MB), 814 bridges over a cell's line for root views (3,256 MB). A cell lies under up to five windows; held once each, the 1,670 cells touched are 6,680 MB. Simulated on that list: an ask taking an earlier window that holds its bytes saves 5-15 %, because the longer windows mostly come after the shorter ones. Halving it needs windows that grow or are merged, with the slots and lists that hold the shorter ones brought along. Not done.
- Not looked for: which commit mapped the page pool a second time, and why our pool scene stays at 24 fps at this output without any swap (xmem 28, larp-amd 37).
### The title's ray-tracing passes that find nothing, left out: `VICTORY_NORT_PRUNE` (issue #120, runs 1241-1252 and 1268-1271, 2026-12-08: darker, off by default)

ReTerryDavis/ReVIctory PR #288 (Zalthor, `e782bf35`), ported as `crates/victory-loader/src/nort_prune.rs`: with `VICTORY_BVH_BUILDER` off the title's rays find nothing, yet its `IsRtEnabled(0)` (`+0x4fd8550`) still says yes, so every frame runs the shader-bin offsets and passes, six material-bin loops with no hit (screen probes, reflections twice, the world radiance cache's three parts) and the traced gather of the tiled local lights. Fifteen load-time sites of retail 1.0.2.1 (each checks its whole surrounding bytes first) make those calls answer no, skip the bin loops, and switch `CS_Gather_Classified_1` to `_0`. Kept: `CS_ScreenProbe_RayMiss`, the screen-space reflections, `CS_RayMiss` and the screen probes' temporal resolve, which the ambient stand-in follows. Their `Preset::NoRt` part (`rt_preset.rs`) has no counterpart here and is left out.

- **Announced** (Zalthor, RX 9070 XT, Windows, FSR 4.1.2 performance 1080p to 4K, `builtin:cruise`): tier 2 36.0 -> 41.2 fps standing at the spawn, +2.6 and +2.1 fps driving, the card -0.84 ms a frame; tier 3 -1.19 ms on the card.
- Off by default. `VICTORY_NORT_PRUNE=1` leaves out the three groups that darken least (screen probes', reflections' bin loops, tiled local lights' gather), `=2` is tier 2 (the 15 sites, the radiance cache's too), `=3` adds tier 3 (the screen probes' traced binning and trace take the fallback, the reflections' traces after the screen-space march are skipped); never with `VICTORY_BVH_BUILDER=1`. `VICTORY_NORT_PRUNE_SITES=<group>,...` keeps only the sites of those groups (`screenprobe`, `reflections`, `wrc`, `deferred_tiled`). The log line `nort prune: ... left out` gives how many sites were patched.
- **Measured here** (car park of the shared save, `i111-batch.sh park`, 2026-12-08, RX 7900 GRE):
  - Tier 2, all 15 sites (runs 1241/1242): 15 of 15 patched, no error; **the picture is darker in shade** (Carlos saw it live): captures at the same frames -4 to -9 of 255 in mean brightness, pixels below 20 from 10-18 % to 21-28 % (road in shade, cars, clothes).
  - By group, one run each against run 1242 (runs 1243-1246): screen probes, reflections and tiled local lights leave the picture as it is (within ±0.5); **the world radiance cache's 12 sites alone make all the darkening** (-5 to -11, pixels below 20 doubled): with no structure its traces miss and still bring the sky's light into the cache, so they are not "zero-hit" work here.
  - The three harmless groups (`VICTORY_NORT_PRUNE_SITES=screenprobe,reflections,deferred_tiled`), by turns 3+3 (runs 1247-1252): off 59.2 / 58.6 / 57.7 fps, on 58.0 / 58.8 / 60.1; mean 58.5 -> 59.0, p90 low 48.9 -> 49.5: within the noise. Captures -0.4 to -2.4.
  - The three groups as `VICTORY_NORT_PRUNE=1` on main e547135318 with `VICTORY_PUBLISH_RANGE` (runs 1268-1271, by turns 2+2): 59.5 / 63.2 fps against 61.0 / 60.0 off. Over the five runs with these three groups and the ten without, the lower half of frame 4096 (the one frame whose framing does not move from run to run) is 53.3-54.4 of 255 with them and 54.3-58.0 without: **they darken the shade too, by about 2 of 56**, in every run. Frame rate over the five pairs: 59.3 -> 59.9 fps, within the noise.
- **Verdict**: off by default, at Carlos's word (merge it if it does not darken the picture): every group darkens, the radiance cache's a lot, the others a little, for no measurable gain at the car park. The code stays for another scene or another card (`=1` to try it).
### An asking that went to the guards publishes its whole range's clean blocks: `VICTORY_PUBLISH_RANGE` (issue #59, runs 1253-1258, 2026-12-08: idle here, on by default)

ReTerryDavis/ReVIctory PR #297 (Zalthor, `e02d950a`) with the `watch.rs` half of their `ad297b1`, by hand: after an asking that went to the guards, `writes()` set `PUBLISHED` only for the blocks it found written and made clean again, and nothing when none was written. The other blocks of the range, clean all along, were then walked one by one at every later asking as long as one block of the range stayed open. With the switch, `publish_range` sets the bit of every clean or placeholder (`held`) block of `[first, last)` not yet published, 64 blocks a word, in both cases (renderer port #6's claims kept when `VICTORY_PORT_GUARD=1`). It holds for the same reason `publish` does: a clean block is read-only since the asking that made it clean noted what it found, a write opens it and clears its bit first, and the asking publishing it has just answered "not written" for it. The rest of their PR is for their software table (`soft.rs`, `xmem/soft.rs`), which we do not have.

- **Announced** (Zalthor, RX 9070 XT + 9950X3D, Windows, `builtin:cruise`): the submitting thread's refresh wait 2.19 -> 1.49 ms a frame (-32 %), write-watch asking time -56 to -61 %, view ranges block by block 47-59 -> 6-12 a frame; mean fps unchanged, p1 low +7 to +11 %; the share of `publish_range` alone is not separated from their software table's.
- **Measured here** (boat save by turns, `i111-batch.sh boat`, 3+3 whole runs, runs 1253-1258, 2026-12-08, RX 7900 GRE): café 63.4 -> 63.3 fps (p90 low 46.2 -> 46.3), pool 31.5 -> 32.1 (sd 1.9 off, the pool's usual spread; p90 low 23.3 -> 23.6), interview 91.6 -> 92.2, boat 51.5 -> 51.5: neutral. **The mechanism does not act here**: view ranges asked block by block a frame (medians) café 84-92 off / 81-95 on, pool 194-208 off / 193-208 on; answered by their bits unchanged (~280 / ~480); guards' wait unchanged. Why: `published()` answers by the bits only when *every* block of the range is published, and no range asked at the boat is ever clean whole (0 "by the guards whole" on both sides): each keeps an open or absent block, so publishing its other blocks changes no answer. In ReVIctory the gain went through their software table (`nothing_new_soft`, block by block), which we do not have.
- **Verdict**: on by default (`VICTORY_PUBLISH_RANGE=0`: as before), at Carlos's word: idle at the boat save here and costs nothing measurable there, it may answer where a range asked does end clean whole (another scene, another machine). Car park with it on (runs 1268-1271): no error, the frame within the noise.

## Draw counters per host list (`VICTORY_DRAW_COUNTS_PER_LIST`, issue #151)

The totals of draws, dispatches and drops run on the host (`crate::draw::drawn`, `dispatched`,
`take_dropped`) were bumped with a locked add at every draw, dispatch and drop: one cache line
that every recording thread pulls back and forth, with `VICTORY_THIN=1` the eight
`victory-list-N` threads (53,400 list calls a frame at the pool, 2.65 us each). Each host list
now keeps its own counts on a 64-byte line of its own (a load and a store: one thread records a
list at a time) and adds them into the totals when it closes, and at its reset or drop if it was
not closed (`crates/victory-gpu/src/drawcount.rs`). Ported by hand from larp PR #6453
(larpcity/larp `0761c8d9`, `crates/larp-gpu/src/draw.rs` and `host.rs`; their figure is a
synthetic bench only). `VICTORY_DRAW_COUNTS_PER_LIST` is on; `=0`: every draw bumps the totals,
as before. Read once, kept in each list when it is made: no draw reads it.

What the readers see: the same totals, a list's counts from its close on. The present's readers
(`frame_drew` for `VICTORY_JOIN_PARTS_DRAWS` and `VICTORY_FRAME_INTERVAL_DRAWS`, the capture's
first world frame, `VICTORY_AB`'s draws, the frame line, the panel) already counted a list still
being translated at the present into the frame after in part; now all of such a list goes into
the frame after. Sums over frames are exact. Not measured in game yet: the series is
`cd ~/.local/share/victory-watch && wc/turns.sh dpl 3 ~/Code/VIctory-7900XTX-v151d
"VICTORY_DRAW_COUNTS_PER_LIST=0" ""` (boat save, pool and cafe, ray tracing on), expected neutral
or a small gain in the list threads' time per call.

## Mesh programs' own output counts (`VICTORY_MESH_EXACT`, on; issue #151 point 1)

A console mesh program asks for its outputs with one allocation request (`s_sendmsg` 9,
`GS_ALLOC_REQ`, `m0 = vertices | primitives << 12`), sent by one lane in a branch of its own.
DXIL wants one `setMeshOutputCounts` that dominates every output write, with the same values in
every thread, so the translation gave the host the declared maxima at the entry and culled every
primitive first (`mesh_prologue`): the host was promised every vertex and primitive slot of the
declaration, used or not. Now `crates/victory-shader/src/emit/meshexact.rs` finds a plan for each
mesh program: the one request, its `m0` an `s_or_b32` of the vertex count and of the primitive
count shifted by 12 (through `s_mov_b32` copies), both made outside the request's block; the call
goes at the exit of the request block's immediate dominator D, which must hold no export, stand
between the entry and every export and every end of the program (every lane runs it), and not be
in a loop. `emit/meshcounts.rs` makes there `setMeshOutputCounts(min(v, max v), min(p, max p))`
(both 0 when either is 0), culls the primitives below that count first, and bounds the vertex,
primitive and index writes by the same counts (a lane at or past them writes nothing; a primitive
naming a vertex at or past the vertex count is culled). A program without a plan keeps the
maxima, counted by reason.

Ported by hand from VictoryX-dev/Revive PR #138 (`70b5a4b`, Szabolcs05, merged 2026-12-13), itself
from iceboerg00/larp-amd 4.7 `5414ec2a` (`crates/larp-shader/src/emit/meshexact.rs` and
`meshcounts.rs`, `LARP_MESH_EXACT`; the same files up to larp-amd 4.7.3, `3b762b79`). Revive's other
half (`v_interp_p2_f16`'s high half) has been ours since b9c18b0685. Not taken: larp-amd's report
buffer (per-group counts written by the card, its `report` mode and verify's card-side counters,
which need a host buffer and a reader). Not taken either: larp's own form (`MeshAllocPlan`, larp
`eba0bf25`, in the main #148 compares with). It hoists a cone of up to 16 operations to the
earliest place every lane runs, broadcasts the counts through LDS when it cannot prove them
uniform, leaves the first culls out when every primitive is proven written and returns early from
empty groups. It is part of a 3,982-line change of larp's lowering and leans on other parts of it,
while Revive's form sits on the same lowering as ours and finds a plan for every mesh program of
the archive (below). Only its rule for empty groups (`(0, p)` or `(v, 0)` made `(0, 0)`) was taken.

**Switch.** `VICTORY_MESH_EXACT`, read once, in the shader cache's key when not on: unset, `1` or
`on`: the programs' own counts; `0` or `off`: the maxima, as before; `verify`: the maxima stay, and
each mesh program is lowered a second time with its own counts and the two forms compared (the
same outputs, maxima, wave size and numbers of vertex, primitive and index writes, one count call,
and the exact form's call dominating every output write in the host's blocks), with one line a
program on stderr (`MESH-EXACT-OK`, `MESH-EXACT-MISMATCH` and how, `MESH-EXACT-NOPLAN` and why).
`victory shaders` and `victory translate` print the tally (`mesh exact (VICTORY_MESH_EXACT=...)`).

**Archive** (`shaders.rpf`, `victory.exe shaders`, `VICTORY_HWRT=1`, test prefix, diag builds of
the branch before the version bump, 2026-12-14): base 25,694 translated, 195 refused (all "a
container without a vertex, pixel, compute or mesh program"), 405 traversal loops lifted. On: the
same 25,694 and 195; 8,765 came out different, all of them mesh programs (every mesh program of
the archive: 8,765 of 8,765 with a plan); the 16,929 others (12,056 pixel, 2,191 vertex, 2,682
compute) are the same byte for byte. `verify`: 8,765 forms compared, 0 shape mismatches, 0
programs without a plan, its translations the base's byte for byte. `=0`: all 25,694 translations
the base's byte for byte. DXC's validator (`dxv`, Linux build) on the 8,765 mesh programs, both
forms: 8,694 validate, and the same 71 fail the same way in both ("vertex plus primitive output
size is greater than 32768", the maxima past D3D12's 32 KiB that `mesh_prologue` keeps emitting);
no error new with the exact form. `TRANSLATOR_VERSION` is `0x4c00_0013` (`0x4c00_0010` before issue #68's change was merged under it); merged with issue #150's change under `0x4c00_0014`.

Not measured in game yet. The series: `cd ~/.local/share/victory-watch && wc/turns.sh mex 3
~/Code/VIctory-7900XTX-v151m "VICTORY_MESH_EXACT=0" ""` (boat save, pool and café, ray tracing
on, filmed), with the film for the eye (foliage and anything mesh programs draw: a wrong count
drops triangles) and the card's time on mesh pipeline `b7a81f5b96f4ca93` (0.29 ms a frame here
against 0.16 in larp, #148). Not checked: whether the counts are the same in every wave of a group
of several waves (the HLSL rule makes them so; in the program read, they come from a header the
group id picks; larp-amd's card-side check, not taken, looked within one wave only).

## Tools

In `~/Games/victory-logs/tools/`, outside the repository (its policy takes no Python files):

- `measure.py <name> [--seconds 200] [--from 100] [KEY=VALUE ...]`: one run, its log, and what
  `/proc` says of the process's threads over the window (processor time of each, and what
  they sleep in, 50 times a second), and of wineserver; and of the card: how busy it says it
  is, the watts it draws, how long each of its engines worked for the process and the memory
  the process holds on it. `VICTORY_REPO=<checkout>` in the environment: another checkout's
  `play.sh`.
- `perf-batch.sh <list>`: measured runs one after the other (`--seconds 240 --from 140`,
  `VICTORY_SCREEN=HDMI-1`), a line each: `<name> [REPO=<checkout>] [SIDE=<tool>] [KEY=VALUE
  ...]`; a dozen frames of each are kept (`cap-<name>/`), and it stops if the kernel's log
  says the card hung. `perf-1.txt` and `perf-2.txt` beside the logs are the lists of runs 30
  to 51 (`perf-3.txt` to `perf-6.txt` those of runs 52 to 79), `perf-<n>.out` what they printed.
- `ab-stats.py <log> [from]`: a run with `VICTORY_AB=<seconds>,<switch>[,<switch>]` (the
  layer's own: switches on and off by turns in one run, diagnostics builds), its phases by
  what was on. `turns-stats.py <log> [from] [card log]`: the same for
  `VICTORY_CARD_AWAKE=turns`.
- `ab-fit.py <log> [from]`: the same run's phases fitted on the draws a frame and the
  switches (the frame follows the scene's draws, which change from phase to phase): each
  switch's milliseconds with their standard error, and the pairs of neighbouring phases
  that differ by one switch.
- `phase-lines.py <log> [from]`: the same run's report lines by phase (askings and refusals,
  the guards' waits and protection changes, the submitting thread's stages and work, the
  locks' waits, guard faults, texture refreshes): each figure's median by what was on, and
  fitted on the draws and the switches as `ab-fit.py` fits the frame.
- `cpu-ticks.py` (as `SIDE=cpu-ticks.py` of a batch line) and `cpu-phases.py <log> <its side
  file> [from]`: the processor time of the title's process and of its threads by name, read
  from `/proc` every half second beside the run, then by `VICTORY_AB` phase in ms a frame and
  fitted the same way. The whole process is known to about ±3 ms of 270 a frame in a run of
  600 s, a thread group such as `victory-submit` to ±0.15 ms.
- `pop-phases.py <log>`: the pop watch's running counts turned into counts per stretch of a
  phase, and the share of frames with blips fitted on the switches.
- `thin-ab.py <log> [from]`: the microseconds a translated list call takes, by what
  `VICTORY_AB` had on (or over the whole run).
- `pin-turns.sh <log>` (as `SIDE=pin-turns.sh` of a batch line with
  `VICTORY_AB=10,VICTORY_NOTHING`): in every other phase the submitting thread has one core
  to itself, set from outside with `taskset`.
- `ccd-turns.sh <log>` (as `SIDE=ccd-turns.sh` with
  `VICTORY_AB=10,VICTORY_NOTHING,VICTORY_NOTHING2`), on a processor with two core
  complexes: by turns the translating threads on the second and our other threads on the
  first; with `CCD_MODE=others` in the environment the title's threads and our others on
  the first, the translating ones left to the layer.
- `card-log.sh <file> [seconds]`: the card's watts, clock, busy count, memory in use and
  temperature every second.
- `warm-set.sh [KEY=VALUE ...]`: every shader translated into the cache with those settings
  (a switch that is part of the cache's key, `VICTORY_PORT_CBV=1`, needs its set before a
  measured run), in a headless gamescope: no screen is touched.
- `profile-sym.py <profile> <victory.exe>`: a `VICTORY_PROFILE` file by function
  (`llvm-symbolizer` reads the build's `victory.pdb`; the exe must be the one that ran).
- `replay.sh [KEY=VALUE ...] -- <capture folder> [switches]`: `victory replay`
  (docs/replay.md) of a frame recorded with `VICTORY_RECORD`, in a headless gamescope: no
  screen is touched; not while the title runs. `replay-set.sh <capture> <out prefix>`: ten
  of them in a row.
- `frame-stats.py <log> [from]`: medians of the report lines.
- `profile-top.py <file>`: a `VICTORY_PROFILE` file by thread.
- `VICTORY_CAPTURE_SECONDS=<from>-<to>` (diagnostics builds, with `VICTORY_CAPTURE`): every frame
  between those seconds of the run, for a cutscene's shot: frame numbers shift by hundreds between
  runs with the load and with frames saved before, the time of a shot by a second or two
  (the pool shot of the boat save at 149-153 s in runs 613-621).
- `capture-run.sh <name> <seconds> [KEY=VALUE ...]` and `brightness.py <folder>`: a short run
  with the presented frames saved, and how bright they are.
- `frame-repeats.sh <folder> <first> <last>`: which earlier frame each captured frame repeats.
- `busy-run.py <name> <seconds> [KEY=VALUE ...]`: a capture run with, every second, the
  processors the title's process used, the bytes it read and its busiest threads.
- `peek-run.py <name> <seconds> [--also <address>+<length> ...] [KEY=VALUE ...]`: a capture
  run during which stretches of title memory are read from outside (`/proc/<pid>/mem`, as an
  ancestor of Wine's process) and written down each time they change: the buffer
  `CS_LaserLightShadowRaytracing` stores in, the structure it traces, its lanes in use.
- `side-by-side.sh <capture A> <capture B> <out.png> <offset> ...` and `sheet.sh <capture>
  <out.png> <first> <last> <step>`: the same moments of two captures side by side, and a
  contact sheet of one (offsets in frames after the first of the world).

- `heap-probe/` and `heap-probe.sh [megabytes]`: a program of 250 lines that opens host heaps
  on private memory and on a view of a section and asks the card what it reads there (no
  argument), or says what a heap of that many megabytes costs each submission and what a
  read-only page in it does; `repeat <rounds> <writers> <wait ms> <mode>` opens the title's
  185 MB committed in one call or piece by piece, again and again, and counts what the card
  reads. Run in a headless gamescope: no screen is touched. Its outputs are
  `heap-probe-views.txt`, `heap-probe-185mb.txt` and `heap-probe-pieces.txt` beside the logs.

In the repository:

- `tests/fixtures/wine-bench`: the table above; build with
  `cargo xwin build --release --target x86_64-pc-windows-msvc` in its folder, run with Wine.
- `WINEDEBUG=err+all,fixme-all` as a `KEY=VALUE` of `play.sh`: what Wine itself complains
  of. Worth a look in any run that is slow for no reason seen.
- `VICTORY_SCREEN=<output>` in the environment or as a `KEY=VALUE` of `play.sh` (an output's
  name as `xrandr --listmonitors` has it, `HDMI-1`): the title's window covers that monitor
  and not the primary one, which changes as monitors are switched on and off (`play.sh`
  hands the runtime its rectangle, `VICTORY_FULLSCREEN_AT`). A monitor switched on or off
  while the title runs ends it or leaves it frozen: Wine's X error `BadRRCrtc` on
  `RRGetCrtcInfo` (run Q1), no more frames and no word in the log (run Q3).

### The title's own detail settings: `VICTORY_LOD_SCALE`, `VICTORY_SHADOW_CASCADES` and others (issue #112 point 1, runs 1041-1056, 2026-12-06)

`crates/victory-loader/src/detail.rs` is lobomfz/VIctory-xmem's file as it is on their `main` (PR 211 and its follow-ups `df5e808`, `95966c7`, `2a63573`, `62bb91e`, `933f7ad`, `d15ccea`). It is called from `run.rs` after the range allocator's lock. Each switch is off without it, and it changes nothing when unset.
- Each place is compared byte for byte before it is written. It logs `Done`, or says it was left alone.
- All 19 places were checked in our image (`victory-image-b99f876b74d4a77f.dll`). They have the bytes the file expects, and none of them is near one of our own patches.
- Switches: `VICTORY_LOD_SCALE` (0.05-1: detailed models up to `s * 950 + 50` m; the title has 1.0), `VICTORY_SMALL_CULL` (0.25-128; the title has 1.0), `VICTORY_VEHICLE_LOD_BIAS`, `VICTORY_SHADOW_CASCADES` (1-3; the title has 4), `VICTORY_LOW_SHADOWS` (512-2048 px), `VICTORY_SHADOW_DIST`, `VICTORY_GRASS_SHADOWS`, `VICTORY_SHADOW_EXTRAS`, `VICTORY_LOW_VOLUMETRIC`, `VICTORY_VOLUMETRIC_QUALITY`, `VICTORY_TREE_TESS`, `VICTORY_TREE_QUALITY`, `VICTORY_FOLIAGE_TIER`, `VICTORY_TESS_LOW`, `VICTORY_ITER_TIER`, `VICTORY_WORLD_DIST_SCALE`.
- xmem announced 31.9 -> 38.7-40.6 fps on an RX 7800 XT, with draws going from 6,942 to 4,423-5,240.

**Car park, one setting a run** (`tools/detail-batch.sh`; play-1080p.sh's settings with FSR 4.1.2 balanced and `UNCLAMPED`; 120 Hz; 100 s runs read from 55 s; mean and p90 from the A/B phase lines; one run each). Separate runs of the same build differ by about ±1 fps.

| run | setting | fps | p90 low | draws/frame |
|---|---|---|---|---|
| 1041 / 1050 | base | 58.4 / 59.1 | 51.8 / 52.1 | 6,913 / 6,790 |
| 1042 | `SHADOW_CASCADES=2` | 59.8 | 53.2 | 6,632 |
| 1043 | `WORLD_DIST_SCALE=0.45` | 56.3 | 50.0 | 6,844 |
| 1044 | `LOD_SCALE=0.5` | 60.0 | 51.9 | 5,923 |
| 1045 | `LOW_SHADOWS=low` (1280 px) | 59.3 | 52.1 | 6,613 |
| 1046 | `SHADOW_DIST=low` | 57.6 | 51.0 | 6,698 |
| 1047 | `LOW_VOLUMETRIC=1` | 58.0 | 50.3 | 6,597 |
| 1048 | `TREE_TESS=0` | 56.9 | 50.9 | 6,632 |
| 1049 | `ITER_TIER=0` | 57.4 | 51.6 | 6,966 |

**Two presets by turns** (runs 1051-1056, base / A / B twice):

| preset | fps | p90 low | draws/frame |
|---|---|---|---|
| base | 58.0, 57.9 | 51.6, 50.9 | 6,718, 6,724 |
| A: `SHADOW_CASCADES=2 LOD_SCALE=0.5 LOW_SHADOWS=low` | 60.0, 61.1 | 52.7, 52.2 | 5,920, 5,768 |
| B: `SHADOW_CASCADES=2 LOD_SCALE=0.35 LOW_SHADOWS=low SMALL_CULL=2.5` | **65.2, 63.4** | **59.6, 54.6** | 5,289, 5,356 |

**What the numbers show:**
- Only the draws cut by the distance of detailed models (`LOD_SCALE`) and by the small-object cull (`SMALL_CULL`) pay at the car park. Preset B gives about +6 fps (58 -> 64) and about +6 on the p90 low.
- The other settings stay within the noise one at a time. The card is limited by its many small commands here (#111), not by shadow or volumetric pixels.
- At the car park, the last capture of preset B looks the same as the base. The view is short there: what `LOD_SCALE=0.35` (382 m instead of 1,000 m) and `SMALL_CULL=2.5` take away is in the distance and in small objects. **Not judged:** driving in town, distant pop-in.
- Everything stays off by default. A preset goes into `play-1080p.sh` only once Carlos has judged it by eye.

### Windows read over the bus: `VICTORY_CARD_WINDOWS_MB`, and narrow barriers again (issue #112 points 2-3, runs 1094-1112, 2026-12-07)

The memory line now says where the windows outside buffers went since the start: `windows made since the start: N MB in place, N MB mapped on the card, N MB on the card, N MB in PC memory alone`. With `play-1080p.sh`'s line, `VICTORY_WINDOWS_BAR_MB=4096` fills up, and many windows stay in PC memory alone. Shaders read those over the bus at every draw:
- at the car park, 806-872 windows (4.0-4.2 GB) in PC memory alone against ~1,000 (4.1-4.5 GB) mapped on the card;
- at the boat save, 2,370-2,545 windows (11.8-12.6 GB) in PC memory alone.

**Step 0: `VICTORY_CARD_WINDOWS_MB=2048` against 0** (the play line otherwise; same exe; by turns; mean fps from 55 s at the car park and from 65 s at the boat save).

| Scene | Runs | 0 | 2048 |
|---|---|---|---|
| Car park | 1096-1103 | 58.6 / 59.0 / 57.1 / 56.9 fps, mean 57.9, p90 low 55.7 | 59.0 / 60.2 / 57.9 / 57.4 fps, mean 58.6, p90 low 55.3 |
| Boat save | 1106-1111 | 61.6 / 62.1 fps (run 1106, 55.0, first of the batch and cold, left out) | 61.8 / 62.7 / 63.2 fps |

- With 2048, 357-379 windows (2.0 GB) go to the card at the car park, and 410-476 (2.0-2.2 GB) at the boat save. That leaves 411-509 at the car park and 1,923-2,158 at the boat save in PC memory alone.
- The card's time does not move. Car park, `VICTORY_GPU_TIMING=1`, run 1104 (0) against run 1105 (2048): the lists take 52.9-53.4 ms a frame against 52.9-54.3, and the title's lists 42.5-43.0 against 42.5-43.8.
- The ~1 fps lead stays within the spread between runs (sd 1.1-1.2 at the car park), and the card's time shows nothing behind it. The window copies' reads over the bus are not what limits the card here.
- `VICTORY_CARD_WINDOWS_MB` stays at 0. xmem PR 611's per-buffer copy (streamed geometry copied once to the card) is not ported: the issue asked for it only if the card's time went down.

**Point 3: `VICTORY_NARROW_BARRIERS` where the card is the limit.** Run 1112, car park, 300 s, `VICTORY_AB=10,VICTORY_NARROW_BARRIERS`:
- 59.6 fps without, 59.8 with; p90 low 54.2 against 54.3;
- fitted on draws: -0.02 ms (se 0.09); 22 pairs: +0.01 ms (se 0.03).

It is neutral now, where the card is the limit, as it was in runs 53/55 where the processor was. It stayed off then; **on by default since 2026-12-13** at Carlos's word (it acts: 743 group calls narrowed a frame, no cost measured, no defect found by reading; it may pay on a card that waits less), `VICTORY_NARROW_BARRIERS=0` as before. Picture: Carlos judged it good, no new series. Frames recorded for replay lose those waits (the recorder does not record `Barrier`): record with `=0` when a replay must match.

### The ambient light's compute passes rewritten for the card (issue #96 point 6, runs 831-832, 2026-12-04)

From Androtim/MiniVI `001702fc` (the `ambient.rs` half only; its `card_steps.rs` half is left out).
Ported by hand into `crates/victory-gpu/src/ambient.rs`, because our file has diverged (the `stats` buffer, the `Alpha` role).
- `mean`: 64 threads sum the 2,304 cells, then halve the sums in group-shared memory. Before, one thread summed them all.
- `gather`: groups of 8x8 points (20x12 dispatched, was 20x45 groups of 8x2) read the cells 64 at a time into group-shared memory; `rsqrt` for `1/sqrt`.
- `raise`: the golden-angle taps turned by a rotation, not a cosine and a sine each.
- Not ported: their `seen_fast`, since the compiler already takes the uniform part out of the loops, and their barriers naming one buffer, which change nothing under vkd3d-proton and could drop a dependency.

The result is the same up to float rounding: the order of the sum and `rsqrt` differ. No switch: the old shaders are not kept.

**Measured.** Town, Gapfels save, still-awake keys, `VICTORY_GPU_TIMING=1 VICTORY_D3D12_DRED=1`.
- For the card time of each pass, each ambient pass is now a noted command of its own in timing runs (`Ambient keep`, `mean`, `gather`, ...). Before, its time went to the title's command before it.
- Run 831 (before): ambient 1.7 ms of the card a frame in 16 of its 24 ten-second lines. In the last lines: gather 0.44, mean 0.23, raise 0.12 ms.
- Run 832 (after): ambient 0.3 ms a frame in 19 of 24 lines. Gather and mean are no longer among the 40 heaviest; raise stays at 0.12 ms.
- The whole card time dropped 20.5 → 19.2 ms a frame (means over the run).
- Picture: the same shot of the car park in both runs (frame 1024, daylight) looks the same. Run 835 (after, again) gives the same figures.

Point 5 of the same issue (`TAKE_BLOCKS`, mandy `d920d850`) was not ported. The bytes sent up a frame in town are already small here: 3.4-4.1 MB a frame on average (at most 10), in runs 806-829, against their 27-28 MB before the change.

### The legacy multiply in the one form Mesa makes a single instruction of (issue #96, xmem PR 257, runs 835-839, 2026-12-04)

lobomfz/VIctory-xmem PR 257 (prinzjo). In `legacy_mul` (`crates/victory-shader/src/emit/lower.rs`), when one factor is known finite, the zero test was on that factor alone. It is now always `min(|a|,|b|) == 0 ? 0 : a*b`, the only form Mesa's NIR recognises as `fmulz` (`v_mul_dx9_zero_f32`); the zero comes out +0 in every case, as on the console. `TRANSLATOR_VERSION` 0x4c00_000a → 0x4c00_000b. No switch: a translator change is kept or not by its version.

- **It acts.** At the same translator version, 15,668 of 25,694 programs come out different. Refusals: 195 before and after, all `GS_VoxelizeGeneric`.
- **Tests.** victory-shader's tests under Wine: 330 pass. The one failure (`stub_pipeline_is_created`) fails on the base too.
- **Card time.** Town, still, `VICTORY_GPU_TIMING`. Run 835 (without it) against 837 (with it, cache warmed by run 836): total 23.6 → 23.4 ms a frame (median of the last 15 lines), within the noise.
  - Two compute pipelines of one command a frame go down in every run: `2dc364df` 0.53-0.54 → 0.50 ms, `be6ce5d8` 0.16-0.20 → 0.14-0.15 ms.
  - `776d835d` swings 0.52-0.67 ms between runs without the change, so its 0.51 ms says nothing.
- **Picture.** Boat save, Lucia's interview, captured at 95-112 s: run 838 (base, i108 at 5145a2b0d) against run 839 (with it). The same shots; lips and skin look the same.
- Runs 833-834 (the first with it, slow) overlapped another session's runs and are void.

### Keyboard and mouse: the mouse, its 1:1 camera and `controls.ini` (`VICTORY_KBM_GTA`, `VICTORY_MOUSE_CAMERA`, 2026-12-08)

Until now the keyboard drove a stand-in pad and the mouse did nothing. With `VICTORY_KBM_GTA=1` the stand-in pad is a PC keyboard-and-mouse layer. Off by default; without the switch nothing reads, clips or hides the mouse, and the stand-in pad is the fixed table as before.

- **Capture.** A left click in the window (larp), or F2 (ReVIctory), captures the mouse: it is clipped to the window and hidden over it. The click that captures presses nothing.
- **Release.** F2 again, Esc or any key bound to the pad's Menu (`menu`, `pause`, `map`), Alt+Tab or any loss of focus. A host pad taking the stand-in (`VICTORY_ONE_PAD=0`) lets go too.
- **The mouse on the pad.** Left button RT (shoot), right button LT (aim), unless a binding names them. Wheel: away from you the D-pad left, towards you right (`wheel_invert` swaps them); each notch is held 50 ms, then 40 ms released, so the title sees it. Middle button: cover (RB) in the Classic PC layout, the right stick's press when nothing binds it. Side buttons: LB and RB when nothing binds them.
- **Look.** Motion turns the right stick (ReVIctory's smoothing, 45 ms half-life). I / J / K / L still turn it while the mouse rests.
- **Raw Input.** Motion is read as Raw Input counts (`WM_INPUT`, unaccelerated, no pointer warp), registered on the window's own thread. Until the first packet arrives, cursor deltas with a warp back to the middle are used. `VICTORY_MOUSE_RAW=0` keeps cursor deltas.
- **Sensitivity.** `sensitivity` and `invert_y` in `controls.ini`. `VICTORY_MOUSE_SENS` (0.05 to 10) and `VICTORY_MOUSE_INVERT_Y` (0 or 1) win over the file.

**`controls.ini`.** `%LOCALAPPDATA%\victory\controls.ini`, or the path `VICTORY_CONTROLS_INI` names. It is read once, at the first poll.
- Format: larp's `docs/controls.example.ini`. `key = value` lines, `;` or `#` comments, `[sections]` ignored, UTF-8 or UTF-16 with its byte order mark.
- Keys: larp's names and aliases (`move_up`, `sprint`, `jump`, `enter_vehicle`, `weapon_wheel`, `cover`, `crouch`, `focus`, `aim_key`, `shoot_key`, `dpad_*`, ...), and `profile`, `sensitivity`, `invert_y`, `wheel_invert`.
- Values: keys separated by commas (`F, E`, `Q, MOUSE3`), or `none`.
- Default: no file is larp's Classic PC profile. A binding the file leaves out keeps the profile's keys. `profile = modern` starts from larp's built-in Modern PC table instead; `custom` from Classic PC.
- Letters and digits name a key by its place on a US QWERTY keyboard (scan code), as `VICTORY_KEYS_DRIVE` does. So `W` stays above `S` under Wine's French layout. In larp a letter is the letter the layout gives.
- Errors: an unknown key is ignored and said (info). larp's own keys (`keyboard_driving`, `walk`, `horn`, `flight_*`, ...) are said to be larp's (info). A value that does not read is skipped with a warning, and the binding keeps its keys. The log line `keyboard and mouse: profile ...` shows what is in force.

**The 1:1 camera: `VICTORY_MOUSE_CAMERA=direct` (or `native`, `1`), with `VICTORY_KBM_GTA=1`.** Off by default.
- What it does: a hook on the title's look function (`+0xe4e3d0`) adds the captured mouse's counts to the camera's heading and pitch deltas, scaled by the title's zoom. No stick, no dead zone, no smoothing; the right stick then rests.
- When the mouse stays on the stick: the weapon or radio wheel, a pause, shop or front-end menu, no player, or the title not asking for the camera within 100 ms (the map, loading). It also stays there when a read of the title's globals fails.
- `VICTORY_MOUSE_CAMERA_SENS`: radians per count at sensitivity 1, default 0.0015 (0.00005 to 0.05). It is multiplied by `sensitivity`.
- Placed only on the retail build (`b99f876b...`, as `run.rs` knows it) and only if the 8 bytes are as expected.
- Checked against our `game_scarlett_master.exe`, through its section table: `+0xe4e3d0` is `41 57 41 56 56 57 55 53 48 83 ec 58`, after `int3` padding. Its only callers are two `call`s, at `+0x3220cd3` and `+0x420a142`. No `call`, `jmp` or `jcc` with a 32-bit offset lands inside the 8 bytes replaced. The HUD state function compared (`+0x4df8430`) is `lea rax, [rcx+0x18] ; ret` after padding. The title globals read lie in `.data`'s zero-filled part; what they mean is upstream's and was not checked. No other patch of ours touches these bytes.
- The hook (`crates/victory-loader/src/callhook.rs`) keeps the 8 bytes it replaces in its thunk. It puts its thunk and its after-stub in one block from `console_insn::near`.

**Sources** (all GPL-3.0-or-later):
- ReTerryDavis/ReVIctory d8d805e (`rawmouse.rs`, `mousehook.rs`, `callhook.rs`, the mouse look, capture and button edges of `gameinput.rs`) and f015b67 (rebindable keys; its `bindings.txt` format not taken).
- gamingwithhomie/larp 37fa8a2b (`gameinput/mouse.rs`, last changed in 43620b3f: key names, Classic PC and Modern tables, mouse button claims, wheel, click to capture; `docs/controls.example.ini`).
- tyr0nsur/Darner a0c31c40 (`darner-hle/src/mousehook.rs`), where the look hook comes from.

**Left out:** keyboard driving and the vehicle camera's auto-centre (ReVIctory `vehicle.rs`, larp's `keyboard_driving`; `VICTORY_KEYS_DRIVE` still drives with the fixed table, but not with the layer on), walking, puzzle drag, flight keys, the right-stick mouse hold, LMB melee, aiming sensitivity, key-cap prompts, the F1/F10 menus and writing `controls.ini` back, DualSense, SDL.

**Not checked:** neither compiled nor run. CI builds and tests it (parser, wheel, button and look tests in `gameinput`, the hook's tests in `callhook`).

### Keyboard and mouse: keyboard driving, flight keys and the vehicle camera's auto-centre (`VICTORY_KEYBOARD_DRIVING`, `VICTORY_VEHICLE_AUTO_CENTER`, 2026-12-08)

With `VICTORY_KBM_GTA=1` the layer now knows where the player sits and drives at the wheel, as larp's Classic PC does. Without the layer nothing of this is read or placed; with it and nothing asked (`profile = modern`, no flight keys, `vehicle_auto_center = 1`), nothing either.

- **Keyboard driving.** In the driver's seat of a car, boat or bike: W / S (the keys bound to `move_up` / `move_down`) are gas / brake (RT / LT), A / D steer, Shift / Ctrl lean (left stick up / down), Space is the handbrake (`handbrake`, A). `horn` (G, the left stick's press), `radio_wheel` (Q, D-pad left: radio, indicator or vehicle menu), `headlights` (H, X). Left button RB (fire from the vehicle; not while the weapon wheel is open), right button nothing. Each of those keys does only that at the wheel: Shift no longer sprints, Q no longer takes cover. A passenger keeps the on-foot keys.
- **Cinematic camera.** At the wheel with it rendering (larp's director read), the handbrake key does its on-foot action and the mouse buttons stay LT / RT, for its speed and auto-drive prompts.
- **Pilot's seat.** With `flight_*` keys bound (Classic PC binds larp's: W / S or Num8 / Num5 pitch, A / D or Num4 / Num6 roll, Q / E or Num7 / Num9 yaw as X / B, Num+ / Num- throttle as RT / LT, Space or Num0 fire as RB, G landing gear as the left stick's press). larp says this aircraft mapping is not verified in game; neither is it here.
- **Switches.** `keyboard_driving` in `controls.ini`: on in Classic PC (also `custom`, which starts from it here), off in `profile = modern`. `VICTORY_KEYBOARD_DRIVING=1` / `0` wins over the file.
- **Auto-centre.** `vehicle_auto_center` in `controls.ini`, `VICTORY_VEHICLE_AUTO_CENTER` winning over it: `1` (default) the title's own; `0` the camera stays where you left it while in a vehicle; `auto` it stays there 1.5 s after the mouse last moved, then the title brings it back. The follow camera's one call to its auto-centre update (`+0x7c5ee1: call +0xb69900`) goes through a thunk (`callhook::redirect_call`, new, from larp); held, the update's outputs are put back to the heading and pitch it was given and its springs set at rest. Placed only for `0` or `auto`.
- **`VICTORY_KEYS_DRIVE` with the layer on.** It no longer does nothing: where keyboard driving cannot know the seat (not the retail build) or is off, the move up / down keys also press RT / LT everywhere, as the fixed table does. With keyboard driving on and the seat read, it adds nothing. Without the layer it is the fixed table as before.
- **The seat read.** Every 30 ms on the input poll thread, outside the hub's locks, through `ReadProcessMemory` (a bad pointer fails the read instead of faulting): pause and front-end flags, the local player, the ped's vehicle component, the vehicle's seat component, the ped pool, the model's type. The camera hook reads only that cached answer (trusted 100 ms).
- **Checked against our `game_scarlett_master.exe`** (through its section table): `+0x7c5ee1` is `e8 1a 3a 3a 00` (call `+0xb69900`), after `mov rcx, rsi ; mov edx, ebx`, and is the only direct caller of `+0xb69900`. That function begins `56 57 53 48 83 ec 20 48 8b 81 d8 00 00 00 48 89 ce 48 8b 89 e0 00 00 00` (heading and pitch pointers at `+0xd8` / `+0xe0`, then its output pointer at `+0xe8`, as the hold assumes). The 16 globals read (pause flags `+0xabbe2e0/1`, `+0x7446278`, front end `+0x9848c01`, player `+0xab56e38`, component tables `+0xabbeecc`.., pools `+0xabb6918`, `+0xabbe7d8`, registry `+0xabbf3b0`, camera directors `+0x98c1470`, `+0x98c1478`, `+0x98c14e8`, `+0x99fece8`) lie in `.data`'s zero-filled part and are each read by the title's code (RIP-relative); their meaning is upstream's. No other patch of ours has an offset within 0x40 bytes of the call or the function.

**Sources** (all GPL-3.0-or-later):
- ReTerryDavis/ReVIctory `crates/victory-hle/src/vehicle.rs` (d8d805e, f015b67): the seat read, the auto-centre hold, the switch names.
- gamingwithhomie/larp 37fa8a2b: `crates/larp-hle/src/vehicle.rs` (last changed in 6410ff7e: the same, the cinematic director read, `auto`), `crates/larp-loader/src/callhook.rs` (`redirect_call`), `modules/gameinput/mouse.rs` (43620b3f: `eval_buttons`, `apply_driving_overrides`, `apply_flight_overrides`, `CLASSIC_PRESET`'s vehicle and flight keys), `docs/controls-and-input.md`, `docs/controls.example.ini`.
- tyr0nsur/Darner (`crates/darner-hle/src/modules/mnk/vehicle.rs`, 6bed6e7f), where the keyboard driving and seat read come from.

**Left out:** larp's F5 (on-foot keys in a vehicle) and F8 (cycle the auto-centre mode), `flight_mouse`, walking, the weapon read (LMB melee, aiming sensitivity), the map check larp adds to "in play" (no map reader here yet).

**Not checked:** neither compiled nor run. CI builds and tests it (the pad at the wheel, in the cinematic camera and in the pilot's seat, `VICTORY_KEYS_DRIVE`, the options' parsing in `controls`; the seat walk on a sparse arena and the hold in `vehicle`; `redirect_call` in `callhook`).

### Keyboard and mouse: the mouse on the world map (`VICTORY_MAP_MOUSE`, 2026-12-08)

With `VICTORY_KBM_GTA=1` the world map takes the mouse, as larp's does (from Darner). Without the layer nothing of this is placed; with `VICTORY_MAP_MOUSE=0` neither.

- **On the map** (unset, or anything but `0` / `wheel`): the layer lets the mouse go when the map opens and takes it back when it closes; no click or F2 captures meanwhile. The map's own cursor follows the Windows cursor; a left click (no drag) presses A (waypoint, or the blip under the cursor); a left or middle drag pans the map under the cursor (the map's own screen-to-world call, else a heading- and zoom-scaled step); the wheel zooms around the cursor, and in an interior's view wheel down goes back to the world map; a middle click presses X, a right click B, the side buttons LB / RB. Each press is held two polls and at least 60 ms, at most 150 ms.
- **`VICTORY_MAP_MOUSE=wheel`**: the mouse stays captured and moves nothing on the map (the keys move it); each wheel turn presses a trigger (RT in, LT out); the buttons press what they press in play.
- **`VICTORY_MAP_DRAG_SENS`** (default 2.5, 0.05 to 50), **`VICTORY_MAP_DRAG_INVERT=1`**, **`VICTORY_MAP_WHEEL_INVERT=1`**.
- **The keys on the map.** While it is open the stand-in pad counts the player as on foot: at the wheel, W / S move the map instead of pressing the pedals (larp's map check in "in play").
- **Hooks.** `MapInputHandler`'s update `+0x2322ea0`, bind `+0x2323df0`, unbind `+0x2322a20` and destructor `+0x2322dc0` (entry hooks: which handler is live); the call to the handler's `MapCam` getter at `+0x2322ec3` (redirected, its return goes through an after stub: the cursor, drag and zoom are applied there, on the title's map thread); the call that centres the map's cursor at `+0x2323392` (redirected: the cursor stays where the mouse is). Called title helpers: `MapCam::AddTargetDelta` `+0x22daac0`, the pivot zoom step `+0x22daf20`, screen-to-world `+0x22da8c0`, interior mode `+0x22da980`, the after-drag update `+0x22c9be0`, the cursor's set `+0x23246d0`, init `+0x2324060` and activate `+0x23240c0`, the "panned" mark `+0x2324120`, the map manager's idle reset `+0x22ddfc0`; the map manager global `+0x74fc260`, the handler's vtable `+0x61bae50`.
- **Where the map is read.** The hooks read the handler and its widget in place, on the title's thread, at objects it passed in. The input poll thread asks only when the handler updated in the last 250 ms, and then through `ReadProcessMemory` (larp reads in place from any thread), caching the answer for the window's procedure.
- **Checked against our `game_scarlett_master.exe`** (through its section table): every prologue larp checks is there byte for byte (update `41 57 41 56 41 55 41 54`, bind `56 57 53 48 83 ec 40`, unbind `56 48 83 ec 20 48 83 79 48 00`, destructor `56 57 48 83 ec 28`, and the ten helpers' 5 to 12 bytes); `+0x2322ec3` is `e8 58 11 00 00` (call `+0x2324020`, the getter, after `mov rcx, [rcx+0x30]`) and `+0x2323392` is `e8 39 13 00 00` (call `+0x23246d0`). The vtable's first entry is the destructor, `+0x38` the update, `+0xb8` the bind; no direct call reaches the update or the bind (virtual only), three reach the unbind, a jump the destructor. The map manager global lies in `.data`'s zero-filled part, read by 47 RIP-relative instructions. The entry hooks replace whole instructions (pushes and `sub rsp`). No other patch of ours has an offset within 0x40 bytes of any of these sites, and no other text of the tree names them.

**Sources** (all GPL-3.0-or-later): gamingwithhomie/larp 37fa8a2b `crates/larp-hle/src/mapmouse.rs` (last changed in 6410ff7e; the map's wheel-only mode from 248631e4) and its use in `modules/gameinput/mouse.rs` (`map_route`, `MAP_RELEASED`, the map's pad presses); itself from tyr0nsur/Darner (TrustNo1, release v2026.12.04.01, `crates/darner-hle/src/mousehook.rs` and `modules/gameinput.rs`).

**Left out:** the PlayStation touchpad's map pan and pinch, the virtual-HUD map hover hook (`+0x2323009`), the F10 menu check (no such menu here).

**Not checked:** neither compiled nor run. CI builds and tests it (the switch parsing, the routing of messages, the pulses, drags, the pad presses, the map check on a sparse arena).

### Keyboard and mouse: key caps in the title's button prompts (`VICTORY_PROMPTS`, 2026-12-08)

With `VICTORY_KBM_GTA=1` the title's Xbox button pictures ("press A", "hold RT") become white key caps naming the key or mouse button that presses that control in `controls.ini`, as larp and ReVIctory draw them. Without the layer nothing of this is read or placed, whatever `VICTORY_PROMPTS` says.

- **`VICTORY_PROMPTS`**, read once at start: `auto` (unset, or a word we do not know) key caps unless a host pad answers XInput at start; `keyboard` (also `keys`, `keycaps`, `kb`) key caps anyway; `xbox` the title's own pictures. larp's `playstation` is not drawn here (said in the log, then `auto`).
- **What a cap shows.** The bindings in force on foot: a control's named action first (`sprint` before `confirm` for A), then its other keys; the digits 1-4 after the D-pad's keys; the right / left button before `aim_key` / `shoot_key` for LT / RT; a side or middle button no binding names after the shoulders' / right stick's keys. A cap shows the first of these whose characters the fonts have, so with Classic PC: A `Space`, B `Ctrl`, X `B`, Y `F`, LB `Tab`, RB `Q`, LT `RMB`, RT `LMB`, the left stick's press `Shift`, the right stick's `C`, Menu `Esc`, View `V`, the D-pad the arrows (else `T` / `2` / `3` / `4`), the left stick W A S D. A letter is the one the layout prints at its place (`MapVirtualKeyW`): Z Q S D on a French keyboard. The right stick's directions (the mouse) keep their pad picture.
- **How.** The UI runtime asks one title function, through a pointer, for the address of every movie it loads. That pointer now leads to ours: when the streaming store hands over the icon movie (found by its structure: at least 20 `..._<number>` icon classes, the four face buttons among them), a copy is redrawn (each icon's back shape a rounded cap, the next its label, the label's glyph outlines from GDI) and a movie that then loads the icon movie by name gets the copy's address. Any other movie, or an icon movie that does not read, is left as it is, with one warning.
- **Fonts.** Letters: Segoe UI bold, which Wine does not have, so Tahoma bold (Wine's own `tahomabd.ttf`, in every Wine and Proton). The arrows, Enter's `↵` and Backspace's `⌫`, which Tahoma lacks: Segoe UI Symbol, DejaVu Sans, Adwaita Sans, Adwaita Mono, MS Gothic, the first the host has. Our prefix's `windows\Fonts` is empty (play.sh makes it, not the `proton` script, which links Proton's own fonts there), so MS Gothic is not there; what Wine sees through fontconfig on this PC includes Adwaita Sans and Mono (both signs and the arrows, TrueType outlines), no DejaVu; that Proton's Wine lists them was not checked. Nothing is fetched at run time; a control none of whose keys can be drawn keeps its pad picture.
- **Checked against our `game_scarlett_master.exe`** (through its section table): the pointer `+0x62f3388` lies in `.rdata`, entry 7 of a 17-entry table at `+0x62f3350` that one `lea` reads; it holds `+0x1a30040` and is the only place in the file that does. That function starts `41 57 41 56 56 57 53 48 83 ec 40` after padding, copies the request's name (`[r8+8]`) and then reads its kind (`[r8]`), as upstream's record has them; no direct call reaches it. The string assignment `+0xebba60` is `56 57 48 83 ec 28 48 89 ce 48 85 d2` after `int3` padding (it takes the text's length, then assigns), 8 direct callers. The title's text has `memory:$%p,%d,%d:%s` and `Main_Button_%d`. The hook checks the pointer's value and both functions' first bytes before writing; the retail build only. No other patch of ours (this tree, title-cheats, cheats-freecam, graphics-menu) names an offset within 0x40 bytes of these.
- **Code.** `crates/victory-formats/src/gfx.rs` (new: reads a GFx movie's shapes, sprites, placements and classes, writes solid shapes), `gameinput/prompts.rs` (the icons, labels, redraw, switch), `prompts/hook.rs`, `prompts/font.rs`; `controls.rs` gives each pad control its keys (`Controls::prompt_keys`).

**Sources** (all GPL-3.0-or-later): ReTerryDavis/ReVIctory afaf44d (SovietBearz0r: `apps/victory/src/prompts.rs`, `prompts/hook.rs`, `prompts/font.rs`, `crates/victory-formats/src/gfx.rs`, the offsets in `run.rs`) and f015b67 (key caps from the player's bindings); gamingwithhomie/larp b8c34eb5 (the same files in `crates/larp-game`, `LARP_PROMPTS`), 5c925a0a (Wine font fallbacks, more key labels), 0b159ffb (truncated movie headers refused), `bound_keys` in `modules/gameinput/mouse.rs` (37fa8a2b), `docs/controls-and-input.md`; larp has them from tyr0nsur/Darner (02c8969).

**Left out:** PlayStation symbols (`prompts/playstation.rs`), ReVIctory's live switch between Xbox, PlayStation and keys (6132897 and after: four more vtable hooks and sprite layout offsets), labels that follow the seat (at the wheel the caps still name the on-foot keys: RT shows `LMB` while W is the gas), a rebind seen before the next start, the punctuation keys' labels (their print depends on the layout).

**Not checked:** neither compiled nor run. CI builds and tests it (the GFx reader and writer in `gfx`; the redraw, labels, Classic PC's caps, the switch in `prompts`; the hook's answers in `prompts::hook`; the host font's outlines in `prompts::font`).

### Keyboard and mouse: walk, LMB melee and the aiming sensitivity (`VICTORY_WALK_SCALE`, `VICTORY_LMB_MELEE`, `VICTORY_ADS_SENS`, 2026-12-08)

larp's three extras on foot, under its `controls.ini` names. Without `VICTORY_KBM_GTA=1` nothing of this is read and nothing changes.

- **`walk`** (a binding; `G` in Classic PC, none in Modern PC; `none` unbinds it): held, the left stick is shortened to **`walk_scale`** (0.4 by default, clamped to 0.1-0.95; `VICTORY_WALK_SCALE` wins over the file), its direction kept, as an analogue stick pushed part way. Not in the driver's seat with keyboard driving nor in the pilot's seat with flight keys (there G is the horn and the landing gear). A mouse button bound to `walk` no longer presses its default control.
- **`lmb_melee`** (0 by default; `VICTORY_LMB_MELEE=1` wins over the file): on foot, with no wheel or menu up, the left button also presses X (melee) while the player is known to hold no weapon (`WEAPON_UNARMED`); it still presses RT. With the weapon not known (not read yet, out of play, paused) nothing more is pressed. Not on the world map.
- **`ads_sensitivity`** (1.0 by default, clamped to 0.1-2.0; `VICTORY_ADS_SENS` wins over the file): while a weapon is aimed on foot (the stand-in pad's left trigger held, a weapon known to be held, no wheel up), the mouse look is multiplied by it, on the right stick and through the 1:1 camera hook (`VICTORY_MOUSE_CAMERA`). It follows the pad's last poll, so the first counts of an aim use the plain sensitivity.
- **The weapon read.** Only when `lmb_melee` is on or `ads_sensitivity` is not 1, on the retail build, and only on foot: with the seat, every 30 ms on the input poll thread, through `ReadProcessMemory`. The local player's (`+0xab56e38`) weapon component (`0x4b` of the peds' component table at `+0xabbeecc` / `+0xabbeed8` / `+0xabbeee8`) holds the equipped weapon's hash at `+0x1714`, read only when the component's elements are that large; `0xa2719263` is no weapon.
- **Checked against our `game_scarlett_master.exe`:** the title's own getter of a ped's component `0x4b` (`+0x4f3a1d0`, 775 direct callers) indexes the same three globals as the seat read (`add ecx, 0x4b`, the pool at `+0x4b0`, its element size at `+0x4b8`); one of its callers (`+0xc170c0`) takes the local player's component, its weapon manager (`+0x1410`), and compares what is held with `0xa2719263` (`+0xc171b5`; the same constant stored as the default at `+0xc17292` and `+0xc172a1`). The field `+0x1714` itself (`+0x304` in that manager) is larp's, found at run time (larp #776): no instruction of the title was found reading it after that getter. Nothing is patched: no code byte of the title changes.
- **Code.** `gameinput/controls.rs` (the `walk` slot, the three options and their switches, the melee press and the walk stick in `pad_at`, the aiming flag and `Controls::look_sensitivity`), `gameinput/vehicle.rs` (the weapon read, `Situation::unarmed`), `gameinput.rs` (the stand-in pad notes the aim; the stick's mouse look uses it), `gameinput/mousehook.rs` (the 1:1 camera uses it).

**Sources** (GPL-3.0-or-later): gamingwithhomie/larp ab2b8f9c (larp #1207, "opt-in walk, LMB melee and ADS sensitivity"; weapon read from #776): `crates/larp-hle/src/modules/gameinput/mouse.rs` (`walk_keys`, `walk_stick`, `apply_lmb_melee`, `ARMED_AIMING`, `effective_look_sensitivity`, the options' parsing and clamps), `crates/larp-hle/src/vehicle.rs` (`PED_COMP_WEAPON`, `PED_WEAPON_HASH_OFF`, `WEAPON_UNARMED_HASH`, `equipped_weapon_hash_in`, `is_unarmed`), `docs/controls.example.ini`; at larp 37fa8a2b. ReVIctory and Darner have none of the three.

**Left out:** melee weapons (bat, knife): larp punches with the left button only when unarmed, and no list of the title's melee weapon hashes was checked, so a melee weapon in hand stays on RT; `LARP_WALK_KEY` (the binding is in the file); larp's order (there the file wins over its `LARP_*` variables; here the `VICTORY_*` switch wins, as for the other options); the F10 menu rows.

**Not checked:** neither compiled nor run. CI tests the options, the walk stick, the melee press and the aiming flag (`controls`), and the weapon read on a synthetic memory (`vehicle`).

### Story-mode cheats on key chords: `VICTORY_CHEATS=1` (from ReVIctory, 2026-12-08)

Ported from ReTerryDavis/ReVIctory `crates/victory-hle/src/title_cheats.rs` and `crates/victory-loader/src/queue_hook.rs` (GPL-3.0-or-later): b596997 (cheats by the game's own functions on its task queue 4), 8ba20c6 (the call-in on the threads with the game's queues), 8f99bd9 (code compared as our TLS pass leaves it), 5397318 (clock), c23f2fc (god mode), ca1a3a6 (infinite ammo), c56d0b9 (the teleport's wait for the ground), and their `main`. Their Cheats tab (338a15d, overlay `ui.rs`, `feed.rs`, `live.rs`) is replaced by key chords and log lines.
- Off by default. Without `VICTORY_CHEATS=1` nothing of the game is hooked or read, and the keys are the game's alone. With it, and the retail build only (`b99f876b…`), `crates/victory-hle/src/title_cheats/` compares 58 pieces of the game's code (47 functions, and 11 for the free camera, below), hooks the task-queue function `+0x2e5b80` (`victory_loader::queue_hook`: five bytes, its first 14 compared), and starts a thread that reads the keys.
- How a cheat reaches the game: the task-queue function calls ours first, on whichever game thread calls it (about 2,300 callers). On a thread whose TLS block has its queues, a waiting cheat is handed to queue 4 as a closure whose 4-byte capture is a ticket (`+0x13b41f0` copies it), and the game runs it on its update. The toggles are kept on the same way, every 120 ms while one is on. ReVIctory's other call-in (the settings update, 7776588) is not ported: by their 8ba20c6 it does not run every frame in play.
- The loader now keeps the TLS index the OS gave the image (`victory_loader::image_tls_index`); the image's own `_tls_index` reads 0 once redirected.
- Keys: hold Ctrl and Alt (either side) and press a digit of the top row. The digits are read by virtual key, which Wine gives by place, so they work on AZERTY too. While Ctrl and Alt are both held, the game sees no keys at all, so a chord never reaches the game's own bindings. Taken only with our window in front. Ctrl+Alt+F-keys are not used: on Linux they switch virtual terminals.

| Key | Cheat | Game functions |
|---|---|---|
| Ctrl+Alt+1 | invincibility on/off (proofs, invincible flag, health layers; health topped up) | `+0x151a850`, `+0x4bec890`/`+0x4bed150`, `+0x4bbc750`, `+0x1a596c0`, `+0x2b83c90` |
| Ctrl+Alt+Shift+1 | vehicle invincibility on/off (this and the next vehicle) | `+0x157b710`, `+0x1a61c00`, `+0x5049640`, `+0x1d1b1c0` |
| Ctrl+Alt+2 | infinite ammo on/off (the game's own infinite clip and ammo flags; clip refilled) | `+0x50ab0d0`, `+0xb19180`, `+0xb19100`, `+0xdfa360` |
| Ctrl+Alt+3 | never wanted on/off (most stars 0, cleared) | `+0x582f080`, `+0x2367480`, `+0x4f68b80` |
| Ctrl+Alt+4 | clear the wanted level now | `+0x2367480` |
| Ctrl+Alt+5 | teleport to the map waypoint (vehicle with it; held at 60 m until the ground streams in, at most 4 s) | `+0xd8a760`, `+0xfdba70`, `+0x52ae150`, `+0x1a57430` |
| Ctrl+Alt+6 / Shift+6 | clock +1 hour (the game's clock skip) / -1 hour | `+0x30139e0` / `+0x1ab9b20` |
| Ctrl+Alt+7 / Shift+7 | next weather type, at once and locked (the type after the one coming, wrapping at the count) / dynamic weather again (forced type, override, lock and hold cleared) | `+0x2371e60` (index, flags 1); count `+0xab45e80`, table `+0xab45eb8` / `+0x2370e70`, `+0x2372030`, lock `+0xab461ac`, hold `+0xab461c8` |
| Ctrl+Alt+8 | stop / start the clock | pause byte `+0x7f028ea` (read by `+0x15120b0`) |
| Ctrl+Alt+9 | heal (behind the heal cheat's guard) | `+0x4e3fa30`, `+0x2b83c90` |
| Ctrl+Alt+0 | repair the vehicle | `+0x1d1b1c0`, `+0x3d2e580` |
| Ctrl+Alt+Shift+2 | free camera on/off (below) | camera hook `+0x4a247e0`; focus `+0x275ff60`, `+0x275ff90`, `+0x275ffc0`, `+0x5885500` |
| Ctrl+Alt+Shift+5 | teleport the player (or the vehicle) to the free camera | `+0x52ae150` / `+0x1a57430` |
| Ctrl+Alt+minus / equals | vertical field of view 5 degrees narrower / wider (25 to 120) | the frame's `+0x50` |
| Ctrl+Alt+Shift+minus or equals | the game's own field of view again | |

- `VICTORY_CHEATS_ON=invincible,vehicle-invincible,ammo,never-wanted`: those toggles on from the start (made once the game has a player).
- Each key press logs `title cheats: asked`, then `handed to the game's task queue 4`, then `made by the game` with what was read back (health, stars, clock, weather types), or `not made` with the reason. The next weather logs the types before and after, the index set (of the count), its name's hash in the table and whether the lock byte reads 1; the weather types are not named in the log (ReVIctory names them by matching the hashes against a list of about 220 names, not ported).
- Sites: the 47 functions and 13 globals were checked in `game_scarlett_master.exe` (imagebase 0x140000000, RVA to file offset by the section table): all 47 byte strings equal the file's, the globals (`+0xab56e38` player, `+0xab760c8` vehicle, `+0xab5cdd0` clock, `+0x7f028ea` pause, `+0xab46190`/`+0xab46194` weather types, `+0xab45e80` weather count, `+0xab45eb8` weather table, `+0xab461ac` weather lock, `+0xab461c8` weather hold, `+0xa0206cc` most stars, `+0xab56e30` ECS manager, `+0xab56e40` phase fallback) are the ones those functions address. No offset of our loader's or runtime's patches falls within 0x40 bytes of any of them (the queue hook at `+0x2e5b80` aside, the cheats' own). A cheat whose functions differ at load is not offered (its key logs why).
- Left out: vehicle and ped spawning, weapons, clothing and cash (catalog code, streaming requests), weather by name, snow, blackout, time scale, gravity, super jump, the speedometer, tunables.
- Next weather, 2026-12-08: the first version called the game's own next weather (`+0x23720a0`); in a run it read `weather types 59/48 -> 17/21`, but 11 presses in a row all read 59/48 before, nothing changed on screen: the weather update and its dynamic calendar put the weather back at once. Now the key sets the next type with the game's immediate set and its lock bit (ReVIctory's `set_weather_immediate`, locked), and Shift+7 clears it (`clear_weather_override`: the forced type first, then the override, lock and hold zeroed). The old function's check is dropped.
- Not checked: neither compiled nor run. Not checked either: the entity frozen byte `+0xe8` the teleport uses (a data offset; no function of it is compared).

#### Free camera and field of view (from ReVIctory, 2026-12-08)

Ported from ReTerryDavis/ReVIctory `crates/victory-hle/src/title_cheats.rs` and `crates/victory-loader/src/camera_hook.rs` (GPL-3.0-or-later): 36463ab (the camera hook), ca1a3a6 (free camera, live field of view, teleport to the free camera), 0b64e1e (the streaming and detail focus follows the free camera), 985d218 (the game's active camera and its motion kept with it), and their `main`. Their overlay feed (`freecam_enabled`, `camera_fov_override`, speed, position) is atomics in `crates/victory-hle/src/title_cheats/freecam.rs`; their Cheats tab slider and toggle are the keys above.
- With `VICTORY_CHEATS=1` only, and only when the code below is the expected one, `victory_loader::camera_hook` makes the camera-frame function `+0x4a247e0(frame, camera manager, viewport)` call ours first (five bytes, its first 16 compared; the stub keeps `rcx`, `rdx`, `r8`). `+0xa81940` calls it once a frame with a frame it has just copied from the active camera `+0xa02cf40`. Ours writes the field of view asked for into the frame's `+0x50`, and, while the free camera flies, the free camera into the frame's rows (right, forward, up, the position with its 32 m sector in the fourth float), into `+0xa02cf40` (which the next frame starts from and other code reads), into the camera's move and speed `+0x98c1460` / `+0x9e58200`, and into the streaming focus by the game's own functions (position and speed in place of the player's, and the same at priority 3), so the world streams around the camera. When it is given back the move and speed are zeroed, the focus is the player's again, and bit 3 of the viewport's `+0x8a0` (blend with the previous frame) is cleared, as on taking over.
- The player is held still meanwhile (bit 0 of the entity's `+0xe8`, as ReVIctory), and let go when it is off. The teleport warps the player (or its vehicle) to the camera with the game's world-position setters; the player stays held there until the free camera is off, then falls.
- Flying, by key place whatever the layout (Z/Q/S/D on AZERTY): W/S forward and back, A/D sideways, E or Space up, Q or Ctrl down, Shift four times as fast, Alt a fifth (and slower turns); the mouse, the arrows or I/J/K/L turn; the two keys left of Backspace halve and double the speed (2 to 150 m/s, 18 at the start). Only with our window in front and Ctrl+Alt not both held.
- What the game gets meanwhile: no keys (as when the chord is held) and every pad at rest (`modules::gameinput`: the keyboard device, so the stand-in pad too, and the host pads). The title gets no mouse from us at all. The mouse is read with `GetCursorPos` and the pointer put back to the window's middle with `SetCursorPos` each time it moved, as ReVIctory does; where that does not hold (the pointer is found back where it was, as can happen under Xwayland), it is said once in the log and the pointer is left free from then on (it turns the camera until it reaches the screen's edge).
- Sites, checked in `game_scarlett_master.exe` (11 more compared at load, 58 in all, all equal): ReVIctory's five (`+0x4a247e0` 48 bytes, the four focus functions `+0x275ff60`, `+0x275ff90`, `+0x275ffc0`, `+0x5885500`), and six of ours that tie the data they write to the code that uses it: `+0x4a248c0` (the frame's position row and its sector halves times 32, constant `+0x6159c90` = 32, 32, 0, 0), `+0xa81b08` (the frame filled from `+0xa02cf40` by `+0x53af8b0`, then the hooked call with `[+0x98c1580]` and `[+0xa94d9f0]`), `+0x53afaa0` (the field of view at `+0x50`, taken when 1 to 130 degrees), `+0xf51ffe` (`+0xf51cb0` storing the move and the speed), `+0x875346` (the viewport's update testing bit 3 of `+0x8a0` before it reads the previous frame's values; `rsi` is the viewport there), `+0x7ecec9` (the frozen bit, below). Priority 3: the game's scene streamers take it, and clear it as we do (`+0x2650a5e`: the default focus, then priority 3). No offset of our patches is within 0x40 bytes of any of these.
- The entity's `+0xe8` (also used by the waypoint teleport): the game's own freeze of a group of entities, `+0x7ecdc0`, sets bit 0 of `+0xe8` when it freezes one (`or byte [rsi+0xe8], 1` at `+0x7ece21` and `+0x7ecec9`) and clears it when it lets one go (`and byte [rsi+0xe8], 0xfe` at `+0x7eceb7` and `+0x7eceec`); about 25 places test that bit and skip their work. But the game also freezes the entity's physics (a virtual call on its kind-52 component, and on a ped `+5` of another component; on other entities a call through the entity's own table) where we set the bit alone, as ReVIctory does. Those 42 bytes are now compared for the waypoint teleport and the free camera.
- Not ported: ReVIctory's hidden cursor (their window procedure answers `WM_SETCURSOR`; ours stays drawn), their speed slider (the minus and equals keys instead) and their "freeze the player" option (always on here).
- Not checked: neither compiled nor run.

### The title's hidden settings tabs and Exit Game (`VICTORY_GRAPHICS_MENU`, `VICTORY_EXIT_GAME`, on; not yet run, 2026-12-08)

From ReTerryDavis/ReVIctory (`graphics_menu.rs` at 663aedc, commits 36463ab and 32ee289; `exit_game.rs`
861af2f, itself gamingwithhomie/larp #613), their tests kept. The retail build registers the settings tabs
Controls, Controller, Gameplay, Display, UI, Camera, Audio and Account, and leaves out **Graphics** and
**Dev**. The loader now hooks the Display tab's registration (`+0x23a5665`) to register both, wraps the
text lookup (`+0x37580d0`) with English labels for the entries the title has no text for, and its widget
visibility check (`+0x23a36d0`) to show the console-gated **mouse sensitivity** sliders, the
**first-person** settings and the **HDR** toggle. The Dev tab gets two toggles: the title's own **FPS /
CPU / GPU counter** (`+0xcac030` / `+0xcabe40`; off at start, `VICTORY_FPS_COUNTER=1`) and **Enable First
Person** (the View button cycles Close, Medium, Far, First Person; on at start, `VICTORY_FIRST_PERSON=0`);
both are saved in `%LOCALAPPDATA%\victory\dev_settings.ini`. The pause menu shows **Exit Game**
(`+0x2356cc5`), and choosing it ends the title the way the window's close button does (the
`StateDispatchScriptEvent` vtable slot `+0x62f1010`), not with the scripts' load-last-save.

All 12 sites and the vtable slot were compared with our image (`b99f876b…`): same bytes, same call
targets, none shared with another patch of ours. ReVIctory's Ultimate Edition toggle (`+0x22d1520`,
which grants the title's paid edition entitlements) is left out. `VICTORY_GRAPHICS_MENU=0` and
`VICTORY_EXIT_GAME=0` leave the title as it was.

### The statistics panel from xmem: `VICTORY_PANEL=1|compact|fps`, off by default (2026-12-08)

`crates/victory-gpu/src/host/panel.rs` is lobomfz/VIctory-xmem's panel (7bfa6cdd, e559fb32, 483ec5cb and later) in place of the 5x7-dot one. It has TrueType text drawn by GDI (DejaVu Sans Mono, or the nearest monospace font Wine finds) and a translucent rounded box blended over the swap chain's buffer by a small shader.

- **Modes.** `VICTORY_PANEL=1` (or `full`) shows the full panel at the start, `compact` a two-line strip, `fps` the frame rate alone. Unset, it is hidden until `F3`, as before.
- **Keys** (game window in front). `F3` hides and shows it, `Shift+F3` goes to the next mode. `F3` held with an arrow moves it to that corner, with `+`/`-` makes it a step bigger or smaller, with `0` puts the size back. `VICTORY_PANEL_SCALE` (0.25 to 4) is the starting size. While `F3` is up, a frame asks for one key's state, as before.
- **Contents.** Frame rate and time, 1 % low, worst frame, hitches, and a frame-time graph. The CPU and GPU names and the machine's RAM. Our process's and the machine's CPU. The submitting thread's time, the card's busy time and our waits, copies and texture refreshes. Draws a frame and dropped draws. VRAM used against budget, split into render targets, textures (tiles included), buffers, BVH and the rest. The texture queue, staging and live host lists. Private bytes, working set, system RAM and commit left. The render size is shown only when `VICTORY_FFX_SCALE` or `VICTORY_RENDER_SCALE` gives it.
- **Left out of xmem's.**
  - The `F1` settings menu (`VICTORY_MENU`): it edits xmem's `run.conf` for its `run.sh`, which we do not have.
  - The first-run notice, which belongs to xmem's pipeline learning.
  - Its rows for its unified-memory port (not merged here, PR #95), replaced by the card's idle time behind the submitting thread and the VRAM no kind accounts for.
  - Our per-core CPU bars, which xmem's panel does not have.
- **Our changes.** The shaders' root signature is built in Rust, as in `compose.rs`, not embedded in the HLSL. The shaders are compiled as 5.0.
- **Tests.** Mode parsing; counters and short names; the render size; every mode paints text through GDI; the counters reset. `panel::tests::preview` (ignored) writes BMPs into `VICTORY_PANEL_PREVIEW`.
- **Not checked.** Neither compiled nor run when written. On an HDR10 output (PR #118) the box would be drawn in SDR values: not handled yet.

### AMD frame generation on the upscaled frames: `VICTORY_FIDELITYFX_FRAMEGEN=1`, off (2026-12-08, first runs 2026-12-09)

One frame generated by AMD's FidelityFX frame generation between each two of the title's, for more frames shown. The title asks for none: each host FSR upscale (FSR 4K or `VICTORY_PC_FSR=1`) hands its depth, motion vectors and constants to the next present.

- **Sources.** lobomfz/VIctory-xmem `c1cd825f` (inputs taken at the upscale, the generator), `4549b908` (debug flags, replaced and missing inputs counted), `66247630` (a failure turns it off, presenting goes on), `883f598a` (generated without AMD's proxy swap chain, their `VICTORY_FIDELITYFX_FRAMEGEN_DIRECT=1`), `6aeffac2` (rendered and generated frames counted apart). Code in `crates/victory-gpu/src/framegen.rs`; the hooks in `host.rs` (`present_planes`, `Presenter::show_generated`), `external.rs` and `victory-hle`'s `fidelityfx.rs`.
- **Mode.** Only xmem's direct path, and no switch for it. On RADV the proxy swap chain presents on a queue of its own, which vkd3d-proton fits onto our one graphics queue by staggering ours: about 6 ms a real frame in xmem's measurements. The proxy would also replace our swap chain, our pace and our presents sent ahead.
- **How.** The present's own list prepares the generator (depth, motion, jitter, camera planes), copies the frame into a texture, generates the frame before it into another, and puts that one into the current back buffer, with the interface plane (`VICTORY_UI_PLANE_720`) composed over it, not interpolated. The real frame goes into the next back buffer, as without it. The generated frame is presented at once; the real one is held for the pace's thread (`host/pace.rs`), which presents it half the real frames' mean time later.
- **Switches.** `VICTORY_FIDELITYFX_FRAMEGEN=1` turns it on (off unless set; without it nothing changes: two buffers, the same presents). `VICTORY_FIDELITYFX_FRAMEGEN_REAL_AT=0.5`: when the real frame is presented, as a share of the mean frame time (0 to 1). `VICTORY_FIDELITYFX_FRAMEGEN_DEBUG=<n>`: AMD's debug drawing (1 tear lines, 2 reset indicators, 4 debug view). With it on, the swap chain has 4 buffers, and `VKD3D_SWAPCHAIN_LATENCY_FRAMES` is set to 6 unless set (two presents a frame).
- **Falls back.** Without the DLL a line says so at the start (`VIctory: no frame generation: ...`). A frame that is not RGBA8, a present with no upscale's inputs (menus, videos), one read back at once, or any present without presents sent ahead (`VICTORY_RELAY=0`, `VICTORY_LATE_WAIT` below 3) is shown as before. A failure (configure, prepare, generate, present) gives real frames only for 2 s, then a new generator; after three, off for the run. A DLL that refuses to generate without its swap chain: off for the run.
- **The DLL.** `amd_fidelityfx_framegeneration_dx12.dll` from the FidelityFX SDK v2.4.0 (its built-in 3.x provider), in the upscaler's folder, `~/.local/share/victory/fidelityfx` (`VICTORY_FIDELITYFX_DIR`):
  `curl -L -o ~/.local/share/victory/fidelityfx/amd_fidelityfx_framegeneration_dx12.dll https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/v2.4.0/Kits/FidelityFX/signedbin/amd_fidelityfx_framegeneration_dx12.dll`
  sha256 `e6843252f58b0341a0d80f6a20bc0d840643ee95bc48c22cac08745344577bb6` (xmem's `setup.sh`).
- **Measuring it in fps.** `scripts/play-1080p.sh VICTORY_FIDELITYFX_FRAMEGEN=1` against the same line without it, with `MANGOHUD_CONFIG=read_cfg,fps_limit=0` (MangoHud's limit of 60 counts every present, generated ones too) and, for the ceiling, `VICTORY_FRAME_INTERVAL_MS=8.333`. The meter's line every second, `frame generation (VICTORY_FIDELITYFX_FRAMEGEN): N frames shown a second, R rendered and G generated; ...`, gives shown (what MangoHud counts) against rendered. The meter's own `fps` line and the F3 panel count rendered frames only, with it on and off alike. The pace's line every 5 s (`presents shown at an even pace ...`) counts both kinds of present: how even the shown frames are.
- **In the launcher's window** (`scripts/launcher.sh`, "Génération d'images (AMD FidelityFX)", off): it adds `VICTORY_FIDELITYFX_FRAMEGEN=1` and lifts MangoHud's limit; greyed without host FSR; a line warns when the chosen screen is under 100 Hz. As it starts it for 2560x1440 with FSR 4.1.1 `performance` and the title limited to 60 (car park, run cmp-i131-fgl1-60): 54.5 rendered, 109 shown; the limit counts the rendered frames.
- **Left out.** The proxy swap chain and its interface plane registration; xmem's timing of the real frame's present by the next frame's submissions (`framegen/slot.rs`, `queue/behind.rs`) and the card timestamps of its `fg_direct` line; the title's camera axes (`31eec0c6`, which needs their title hooks: the generator gets fixed axes); HDR swap chains; `VICTORY_PRESENT_TIMING`; an F3 panel tag (another pull request replaces that file).
- **First runs (issue #131 suite 2, 2026-12-09).** It generates: one frame between each two rendered, from the first second to the last, no failure, no real frame dropped, 2 to 13 generations started anew a scene (cuts). RX 7900 GRE, 1920x1080 from FSR 3.1.6 `balanced`, preset B, patched RADV, no frame limit, one filmed run a side on the boat save (runs cmp-i131-fg1-off, -on) and one a side at the car park (cmp-i131-fgp1-off, -on), the DLL of `fidelityfx-sdk240` on both sides:

  | | rendered, off | rendered, on | shown, on | shown 10 ms or more from the time before |
  |---|---|---|---|---|
  | cafe | 71.2 fps (p90 low 58.1) | 58.5 (48.3) | 116 | 7 % |
  | interview | 99.7 (89.8) | 86.9 (72.6) | 174 | 1.5 % |
  | pool | 40.5 (29.3) | 37.8 (22.8) | 75 | 32 % |
  | boat | 59.4 (54.7) | 56.3 (50.0) | 113 | 1.6 % |
  | car park | 70.6 (65.4) | 60.1 (52.7) | 120 | 0.4 % |

  The generation costs 3 to 13 rendered frames a second (the card is 96 to 100 % busy in these scenes but the pool; at the pool, where the card has room, 2.7), and the title answers the pad at the rendered rate. A 60 Hz screen shows no more than 60 of the frames: it gains nothing there where the game renders 60 already, and loses the rendered frames. It is for a 120 Hz screen (the pool: 40 rendered, 75 shown; the car park: 71 rendered, 120 shown), and at the pool a third of the frames shown come 10 ms or more off the pace, the rendered frames there being uneven themselves. The film is taken at the screen's 60 Hz and shows one frame of two: no torn or doubled picture in it, and fewer frames out of their turn than in the film without (`film-jumps.py`: 94 against 170). In both films, with it and without, a dark red and black shape crosses the sky of the last boat shot (193 to 195 s) for single frames or for a third of a second; the three films at 3840x2160 of that day do not have it (see the pool section). Not checked: the picture by eye on a 120 Hz screen (generated frames around the interface, the mouse camera), a session by hand, 3840x2160, the latency.

### The pool of the boat save at a 4K output: what the submitting thread and the title wait for (issue #131, runs cmp-i131-*, 2026-12-08)

RX 7900 GRE, 3840x2160 from 2560x1440 with FSR 3.1.6 quality (and 1920x1080 where said), RT off, boat
save, 215 s, scenes by seconds since the first present (cafe 30-63, interview 65-131, pool 146-154,
boat 165-195). Every run with `VICTORY_KBM_GTA=0 VICTORY_MOUSE_CAMERA=0 VICTORY_PROMPTS=xbox
VICTORY_CHEATS=0`: with the launcher's keyboard and mouse defaults a scripted run stops at a prompt until
a key is pressed. Tools beside the logs' own: `~/.local/share/victory-watch/i131/` (`i131-batch.sh`,
`engines.sh`).

**Detail or output size (the issue's first question): the output size.** By turns, two runs a side,
mean fps (p90 low):

| | cafe | interview | pool | boat |
|---|---|---|---|---|
| 3840x2160, preset B, before | 38.6 (32.6) | 45.6 (40.2) | 23.6 (18.3) | 33.4 (28.6) |
| 1920x1080, preset B, before | 64.9 (48.6) | 88.2 (75.9) | 32.8 (23.7) | 52.3 (42.1) |
| 1920x1080, the title's own detail, before | 64.7 (48.5) | 86.8 (75.0) | 31.5 (22.7) | 51.4 (41.5) |

Preset B gives the pool nothing (32.8 against 31.5 at 1920x1080, within the pool's noise). The
pool is 5,800 to 9,300 draws a frame and 55,000 to 65,000 list calls whatever the size, the card 70 to
77 % busy at both sizes: the processor's side paces it, and the larger output adds card time to a chain
that waits for the card several times a frame.

**1. A copy at its place held every submission: `VICTORY_PLACED_ORDER=1`, now the launcher's default,
with `VICTORY_CONSTANTS_FROM_COPY`.** A frame of the boat save is one submission of 18 lists; a list in
its middle copies two to six stretches at their place (`VICTORY_COPIES_IN_PLACE`), and table constant
buffers of the same list and of lists around it read two of the destinations. What is done on the card
in front of the lists (`VICTORY_CARD_STEPS=2`) refused the whole submission for it, which then waited
for every flight in the air: the submitting thread's largest wait in every scene, 6.7 to 19 ms a frame
("a fill of upload memory"). `VICTORY_PLACED_ORDER=1` lets the readers ahead of the copy through and
cuts the submission behind the copy's list, but left a reader in the copy's own list to wait
(issue #81). `VICTORY_CONSTANTS_FROM_COPY` (on with the order, renderer port 5 needed; `=0`: off) makes
those readers raw views of the destination's host copy, where the copy has just put the bytes: about
10 a frame, and no wait for a fill is left. By turns, two runs a side (runs cmp-i131-h1/h2), before ->
after, mean fps (p90 low):

| | cafe | interview | pool | boat |
|---|---|---|---|---|
| 3840x2160, preset B | 38.6 (32.6) -> 39.1 (32.6) | 45.6 (40.2) -> 47.5 (41.4) | 23.6 (18.3) -> 23.4 (17.5) | 33.4 (28.6) -> 35.9 (29.9) |
| 1920x1080, preset B | 64.9 (48.6) -> 66.9 (49.7) | 88.2 (75.9) -> 91.6 (85.6) | 32.8 (23.7) -> 31.3 (22.7) | 52.3 (42.1) -> 54.4 (44.2) |

With the title's own detail at 3840x2160, filmed, three a side (runs cmp-i131-w1 to w3): interview
44.3 -> 46.3, boat 32.5 -> 34.9, cafe 37.8 -> 37.6, pool 23.0 -> 20.9 (p90 low 17.9 -> 15.0): the pool
loses there. `VICTORY_LATE_WAIT_LISTS=512` on top gives the pool nothing and costs the boat's p90 low
(29 -> 25.4): left at 256. Eight points of a film with it and without look the same.

**2. What the pool waits for.** With the fill's wait gone the submitting thread no longer paces the
pool: frames come in pairs of 55 to 98 ms and 12 to 20 ms (timeline cmp-i131-t2, the title's own
detail), and the chain behind each present is the title's own thread.
- The title's render thread stands in a wait of its own for a memory value that a list writes when it
  has run (`monitorx`/`mwaitx` on the value, image `+0x4fb0bd0`, twelve callers at `+0x75de4cc` and
  every 0x90 behind): in 20 of 36 stack dumps, 9 of 12 at the start of the scene before the pool (the
  dog at the wheel: 29 to 45 fps over 141-145 s at both sizes) and 11 of 24 in the pool (run
  cmp-i131-q4-stacks, `VICTORY_STACKS`). We write that value when the flight has landed.
- A landing waits for its fetch: the pieces the flight's compare flagged come down by a list of the
  relay's on the card's copy queue (`VICTORY_RELAY_COPY=1`), which was to run beside the draws. Most do
  (median 0.19 ms, 6 to 23 submissions queued behind them), but about one a frame ends only when the
  last drawing submission sent before it ends: 20 to 34 ms, 18 of 93 fetches in 600 ms of the pool, 18
  to 23 ms a frame of the relay's time (timelines cmp-i131-q1-none; `fetch.py`, `fifo.py`, `bound.py` of
  the session). Every landing behind it waits, and the title with them.
- Not the cause, each tried in one run with a timeline: RADV's transfer queue
  (`radv_enable_transfer_queue=true`: the DMA engine 1.5 % busy, the long fetches as before),
  vkd3d-proton's clears of new memory (`VKD3D_CONFIG=memory_allocator_skip_clear`), renderer port 1's
  memory opened in place (`VICTORY_PORT_CONSTANTS=0`), freed copies kept (`VICTORY_KEEP_FREED=1`).
  vkd3d-proton's source (master 91320c71) adds no wait between a copy queue and the direct queue here:
  the copy queue is RADV's compute family, or its transfer family when there is one. The game's
  compute engine is busy 80 to 88 % of the time by the kernel's count (`drm-engine-compute` of its
  fdinfo) against 87 % for the drawing engine. What holds those fetches below vkd3d-proton was not
  found (no kernel tracing here).

**3. The flagged pieces come down with the flight: `VICTORY_FETCH_IN_FLIGHT=1`, now the launcher's
default** (`crates/victory-gpu/src/host/inflight.rs`). The flight's own compare list ends with copies,
into a ring of 64 MiB of the PC's memory, of the pieces of its declared ranges that a compare flagged in
the last 512 landings (1.5 to 2.2 MB a frame); the landing takes its pieces from there, as they were
when the flight ended, and fetches as before only when one is missing (0.5 to 1.1 landings a frame of
6.5 to 10). The relay's wait for fetches: cafe 4.2 -> 1.1 ms a frame, interview 3.1 -> 0.1, pool
17.6 -> 11.4, boat 11.5 -> 1.0. By turns, three runs a side at 3840x2160 with preset B, both sides with
part 1 (runs cmp-i131-g1 to g3), mean fps (p90 low):

| | cafe | interview | pool | boat |
|---|---|---|---|---|
| without | 40.2 (32.5) | 49.1 (42.8) | 23.6 (17.6) | 36.5 (30.8) |
| with | 40.7 (35.3) | 49.1 (42.7) | 24.6 (17.9) | 38.0 (33.9) |

At 1920x1080 with the title's own detail, filmed, by turns, two runs a side (runs cmp-i131-j1, j2):

| | cafe | interview | pool | boat |
|---|---|---|---|---|
| without | 65.1 (48.2) | 92.0 (84.4) | 30.9 (22.8) | 56.6 (45.1) |
| with | 66.1 (51.4) | 92.3 (84.9) | 33.7 (24.3) | 56.4 (49.7) |

Eight points of a film with it and of one without (cafe, interview, the dog's scene, pool, boat) look
the same.

`VICTORY_FETCH_IN_FLIGHT=2` brings every piece down, lately flagged or not (6 to 9 MB a frame): no
fetch is left (the relay's wait for them in the pool 0.2 ms a frame) and nothing is faster for it.
Filmed, by turns, two runs a side at 3840x2160 with preset B (runs cmp-i131-k1, k2), `=1` against `=2`:
cafe 39.6 (33.3) against 39.3 (32.7), interview 48.0 (42.1) against 47.5 (41.6), pool 24.1 (18.3)
against 22.5 (17.1; 20.7 and 24.2), boat 36.6 (32.0) against 35.8 (31.4). The fetches `=1` leaves in
the pool are therefore not what holds it.

**Left.** The pool at 3840x2160 is at 24.6 fps, not xmem's 28: with every fetch gone it is no faster,
its submitting thread works 20 ms a frame (12,800 refreshes, 6 ms; the write watch, 3 ms), the title's
thread still waits for its value 6 to 8 ms a frame, and in one of three timelines of the run with `=2`
18 ms a frame of the chain are the sweep's thread (cmp-i131-f1-flight, 152 s): not looked into. Why a
copy-queue fetch waits for the drawing queue at all is the driver's or the kernel's and open.

**Against xmem, and the window copies (the issue's questions 4 and 5).** At the issue's own conditions
(the title's own detail, filmed; runs cmp-i131-x1-own, x2-own) we are now at cafe 39.3 (33.1), interview
47.7 (41.8), pool 22.8 and 25.1 (18.0), boat 36.4 (32.0) against xmem's 34.4, 41.5, 28.0 and 32.7 of
the morning: 11 to 15 % ahead where the card paces the frame, 14 % behind in the pool. xmem's pool is
paced by the card (20 to 21 ms a frame waiting for it, 3 to 4 preparing); with the title's memory being
the card's own it has none of what fills our frame there (cmp-i131-g3-on at 150 s, a 40.7 ms frame):
host copies brought up to date (34.6 MB in 6.1 ms of buffers and windows, 20.0 MB in 7.7 ms of
textures, 2.7 ms asking the write watch), what shaders wrote landed and told to the title (12.1 ms of
the relay), and the guards (list threads wait 9.6 ms a frame for them, 0.2 to 3.4 in the other scenes;
0.7 settles a frame for pages remapped under flights' writes, 1.2 for the 256 lists in the air).
`VICTORY_UM` (pull request #95) stays parked: unified memory wins this scene only, and our port was not
run at the pool (it needs the patched RADV, a prefix of its own and Enter by hand). The window copies
are part of it: between 142 and 158 s 1,981 shared buffers are made, 6.3 GB, about 16 MB a frame, so
nearly half of the 34.6 MB refreshed a frame is the first fill of copies being made; windows alive go
from 1,442 (6.4 GB) to 2,252 (10.2 GB). Over all threads a copy's refresh is 45 ms of thread time a
frame, 1.5 ms of it on the chain that paces the frame; the title's `CopyPageMappings` beside it takes
10.7 ms a frame in 3.2 calls (one of 36.7 ms). Not measured: how much of what is made is a window over
memory another window already holds.

**A page remap waits only for the landing that writes its pages: `VICTORY_REMAP_WAITS_WRITERS=1`, the
launcher's default since 2026-12-09.** The title's `CopyPageMappings` waited for any landing under way;
at the pool its long calls, 16 to 25 ms, were each the wait for one landing fetching pieces on the
card's copy queue. With the switch a remap waits only if what is being landed writes the pages it
remaps. Boat save at 3840x2160 from 2560x1440, preset B, by turns, four runs a side, not filmed (runs
cmp-i131b-t1 to t4, fps and p90 low): pool 24.4, 23.6, 24.5, 24.0 (18.3, 18.2, 18.2, 17.1) without
against 25.2, 25.4, 26.1, 26.2 (18.6, 20.0, 20.5, 19.7) with, so 24.1 -> 25.7 (18.0 -> 19.7); cafe 40.7
-> 40.8, interview 49.2 -> 49.2, boat 37.3 -> 37.2. What the guard protects is a texture read from pages
on their way: the frame line now counts the textures "found changed after their upload and uploaded
again" exactly (the warning itself is written for the first 200 and every 1000th), and at a run's end
they are 783, 772, 883, 640 without and 1046, 640, 726, 786 with; over the pool's seconds 13 to 26
against 17 to 32. A filmed pair (cmp-i131b-f2-off, -remap: pool 23.7 (17.7) against 24.5 (19.3)),
looked at from 140 to 154 s: the same pictures; each film shows once, near a cut (the car
and the truck's underside at 143 s), one frame of the following shot ahead of its turn: on both sides, so
not the switch's. Not checked: free
roam, and a 1920x1080 output.

**What still holds the pool is below our layer: an unmap waits for the jobs in flight, and RADV unmaps
command-stream chunks (2026-12-09).** A kernel trace of the pool (tracefs, 25 s from 140 s of run
cmp-i131-k1-ktrace: `gpu_scheduler:drm_sched_job_queue`, `_run`, `_done`, `_add_dep`,
`amdgpu:amdgpu_cs_ioctl`, `amdgpu_vm_bo_map`, `_unmap`, `dma_fence:dma_fence_wait_start`, `_end`) shows
it. Every change of the process's page tables is a job of one kernel queue, run in order. A map depends
on nothing; an unmap is made to wait for the jobs of the process in flight on the card
(`AMDGPU_SYNC_EQ_OWNER` in `amdgpu_vm_bo_update`), every later page-table job waits behind it, and
every submission of the process, on any ring, waits for the last page-table job. Between 146 and 154 s
593 jobs of our side queues (the small copies whose end a thread waits for: a new buffer's first use,
the landing's fetch) were last held, 12.9 ms each, by a page-table job, and started 7 microseconds
after it ended: 18 of the 18 such waits of 2 ms and more in a timeline of that run end that way. 88 % of
that hold starts at an unmap of 80 or 160 KiB made by the thread that resets the lists that have run:
RADV's command-stream chunks. A command buffer starts with 80 KiB of command stream and doubles it when
it runs out (`radv_amdgpu_cs_grow`); at the buffer's reset every chunk but the last is destroyed
(`radv_amdgpu_cs_reset`), and that is the unmap. About 100 a second all through the run (60 of 80 KiB,
40 of 160), since the host lists, some 2,100 alive, are taken again in no order and each grows in its
turn. The windows we give back are 3 % of the hold.

A RADV that keeps those chunks for the next command stream that asks for one of that size
(`patches/radv-keep-command-stream-chunks.patch` on Mesa 26.3.1, `RADV_KEEP_IB_CHUNKS=1`; built beside
the system's driver by `scripts/build-radv-keep-chunks.sh`, and used by the launchers when it is there)
unmaps none. Boat save at 3840x2160 from 2560x1440, preset B, by turns, the same library on both sides,
two runs a side (runs cmp-i131-ib3, ib4; fps and p90 low): pool 24.1 and 23.3 (19.0, 17.1) with the
chunks destroyed against 29.1 and 29.1 (22.5, 23.3) with them kept; cafe 40.8 and 40.7 (34.6, 35.4)
against 42.0 and 41.9 (39.6, 39.5); interview 49.0 against 49.2 and 49.3; boat 37.5 against 38.3 and
38.4 (33.0 against 35.2). A run keeps about 3,100 chunks, takes 2,100 of them again and has about 1,000
idle at its end (some 120 MB, never given back before the process ends). xmem's pool was 28.0.

The library as the script builds it, against the system's driver (Mesa 26.3.1 too), on the build that
has `VICTORY_REMAP_WAITS_WRITERS=1` (6116e8d121), by turns, two runs a side after a warm-up run (runs
cmp-i131-rk1, rk2): pool 25.8 and 25.7 (19.5, 20.7) against 30.6 and 30.4 (25.3, 24.3); cafe 40.7 and
40.7 (34.9, 35.5) against 42.1 and 41.9 (39.8, 39.4); interview 49.2 and 49.4 on both sides; boat 37.5
and 37.3 (32.8) against 38.7 and 38.7 (35.4, 35.3). A filmed pair (cmp-i131-rkf-sys, -keep: pool 24.7
(18.5) against 29.3 (23.1)), looked at each second from 140 to 153 s and at seven instants of the other
scenes, side by side: the same pictures; `film-jumps.py` over 138 to 156 s counts 60 against 75 frames
out of their turn (58 and 61 in the two films of the remap pair above) and the frames it names are cuts
and camera moves. No fault of the card in the kernel's log over the six runs with the chunks kept.
Not run with it: a session longer than four minutes, driving.

At a 1920x1080 output (FSR 3.1.6 `balanced`, the launcher's size), the same build, after a warm-up run,
two runs a side by turns (runs cmp-i131-hd1, hd2): pool 36.6 and 37.3 (26.8, 26.5) against 42.0 and 43.2
(30.6, 31.2); cafe 69.8 and 72.6 (56.2, 56.2) against 74.2 and 74.8 (61.9, 62.1); interview 101.4 and
99.3 against 100.4 and 101.8; boat 59.6 and 59.2 (52.8, 51.9) against 61.0 and 61.4 (55.3, 56.0). The
car park of the shared save, standing with a step every 5 s (runs cmp-i131-pk1-sys, pk1-keep, pk2-keep,
after a warm-up): 66.9 (62.7) against 69.1 and 67.2 (64.2, 62.4); the card is 100 % busy there on both
drivers, so nothing of ours holds it and the patch changes nothing. No fault of the card in the
kernel's log.

The first form of that patch hung the card (run cmp-i131-ib2-keep, 30 s in: "Illegal opcode in command
stream", the ring reset, the session kept): it also kept the chunks of command streams RADV destroys,
and RADV destroys streams of its own while submissions that read them are in flight. The form in the
repository keeps only what a reset leaves, which no job reads (an application may not reset a pending
command buffer), and asks the kernel that a chunk is idle before giving it out; it passed over none in
the runs made. Not found: a way to the same on the system's driver. What was looked at: the kernel's
`amdgpu.vm_update_mode=1` (page tables written by the processor: the unmap would then wait in the
thread that asks for it and hold no queue; tried later that day and slower on both drivers, see
below), and host lists taken
again by the size of what they recorded, so that fewer grow (`VICTORY_LIST_BY_SIZE=1`, written that
evening and on: most of the patch's gain on the system's driver, see the end of this section). Upstream, the change
belongs in RADV (chunks kept over a reset) or in the kernel (an unmap that holds only what reads the
range).

**After the patch: what still holds, and the card at 3840x2160 (issue #131 suite 2, 2026-12-09 afternoon).**
linux-wine fc96b78345 to 4ea7d3dcfd (the same game code), patched RADV unless said, boat save, preset B.

- **A second kernel trace, at the pool with the chunks kept** (run cmp-i131-k3-keep, 146 to 154 s; the
  first, on the system's driver, is run cmp-i131-k1-ktrace): unmaps 96 -> 36 a second, none of them a
  command-stream chunk; compute jobs last held by a page-table job 593 (7.6 s summed) -> 69 (0.8 s),
  graphics jobs 287 -> 30. What is left is ours: `victory-bury` giving back windows of title memory of 4
  and 8 MiB (33 a second) and `victory-submit` unmapping small buffers (3 a second); summed over the
  jobs they hold, 3.6 ms a frame at the most. New card memory waited for until it is mapped: about 1,350
  waits in those 8 s on both drivers, 2.0 ms each on the system's, 0.35 to 0.4 ms with the patch. That
  run's own frame rate does not count (the trace, and a load of 39 on the machine at its end).
- **Freed copies kept (`VICTORY_KEEP_FREED=1`) against given back, one pair** (runs cmp-i131-kf1-off,
  -keep): pool 28.3 (p90 low 22.0) against 28.5 (22.5), cafe 41.9 against 41.8, interview 49.3 against
  49.1, boat 38.8 (35.3) against 39.2 (36.2); the mapping waits of the pool 1,347 (551 ms) against 1,271
  (508 ms); 1.4 GB more of the card's memory in use at the cafe. Inside the pool's spread: the windows
  given back are not what holds the pool, and the default stays `0`. `VICTORY_COPIES_PLACED` is closed
  with it for the patched driver: the hold that is left is under 1 ms a frame on the frame's chain.
- **The pool's frame with the patch** (timelines cmp-i131-s5-tl at 148, 150 and 152 s, frames of 23 to
  25 ms; sampled stacks cmp-i131-s5-prof, 149.2 to 155 s every 4 ms, `tools/profile-sym.py`): the wait
  of 4 to 10 ms in `WaitForSingleObject` that the system's driver left on the chain is gone. The chain
  is the card running the submissions (5 to 11 ms), 10 to 13 ms "outside our spans" on the title's
  render thread, and 2 to 5 ms of recording in our list calls. The sampled stacks say what the render
  thread does there: 34 % of its samples, about 8 ms of a frame, are in the wait of section 2 above for
  the value a list writes when it has run (`mwaitx` at image `+0x4fb0c00`, 11.5 %, then `Sleep(0)`,
  22.7 % in `NtDelayExecution`: neither is a wait the timeline sees), 51 % in `WaitForSingleObject`
  called by the title's code (on what, not looked at), and what is left, about 15 %, runs. So that item
  is mostly the title waiting for its flight to land, that is for the card, not processor work to
  shorten: at
  this size the pool is the card and the title taking turns, which is why fewer pixels gain there too
  (below) with the card 82 to 88 % busy. The 94 ms frame at 147.6 s in earlier timelines, with 4,096
  new Vulkan command buffers on `title-main`, is the timeline's own: it makes 2 x 1,024 lists for its
  card timestamps when it starts (`host/stamps.rs`). Leave a timeline's first two frames out.
- **Bursts of windows mapped by one list thread** (ten or more of 2 MiB or more with under 30 ms
  between them, the two traces): 7 in the 8 s on the system's driver, 12 with the patch; most take 14
  to 52 ms, the longest about 100 ms with two list threads at once (153.2 s), 155 ms on the system's
  driver. About 85 windows a second are mapped new at the pool on both.
- **Chunks left by resets over a run** (the patched driver's count lines, `RADV_KEEP_IB_CHUNKS=2`): they
  come in bursts when a scene gets heavier, not all through: the boat save's 3,072 in three bursts (137,
  152 and 179 s in run rk1-keep), the standing car park's none after 51 s. In 18 minutes of free roam by
  hand (2560x1440, FSR 4.1.1 `performance`, no frame limit, log i131-long-20261209-160928): 6,144, the
  last at 9 min 54 s, under 1,750 idle at any line, no fault of the card in the kernel's log, 56 fps in
  the mean with the card 100 % busy in the median line. On the system's driver that play would unmap
  about 6 chunks a second in the mean against a hundred at the pool.
- **FSR 3.1.6 `balanced` (drawn at 2259x1271) against `quality` (2560x1440) at 3840x2160**, two runs a
  side by turns and a filmed pair (runs cmp-i131-fs1, fs2, fsf; fps and p90 low, the filmed pair last):
  cafe 41.9, 40.8, 40.7 -> 46.9, 47.0, 45.6 (39.4, 37.7, 37.9 -> 43.9, 44.0, 42.0); interview 49.1,
  49.0, 48.0 -> 56.2, 56.0, 54.8 (42.8, 42.9, 42.0 -> 49.5, 49.6, 48.7); pool 25.1, 27.6, 26.3 -> 32.2,
  31.8, 31.8 (17.6, 19.1, 19.8 -> 24.0, 25.2, 24.6); boat 38.7, 38.8, 37.8 -> 42.1, 42.0, 41.6 (35.3,
  35.4, 34.8 -> 38.6, 38.0, 38.2). The launcher window's "Auto" is `balanced` at this size since
  4ea7d3dcfd (the owner's choice); `--lab` keeps `quality`, the Lab's conditions. The films are taken at
  the screen's 1920x1080 and cannot judge sharpness. In them the boat's shots are clean on both sides
  (no dark shape in the sky at 193 to 195 s, which both 1920x1080 films of the same afternoon have, see
  the frame generation's section); the `balanced` film has one frame of another shot shown inside a shot
  at 177 s (the cooler seen from above, between two frames of the man at the wheel), seen once.
- **The card's time by command at 3840x2160 `quality`** (run cmp-i131-gt1-quality: `VICTORY_GPU_TIMING=1`
  with `radv_flush_before_timestamp_write`, 7 to 11 fps that way, so shares and not milliseconds):
  interview, 39.6 ms timed a frame: compute dispatches 47 % (1,016 of them), indirect draws 40 % (1,741),
  other draws 10 %, the ambient pass 4.5 %, the FSR upscale 3.8 %; boat, 72.7 ms: indirect draws 44 %
  (3,277), compute dispatches 26 % (1,353), mesh draws 8 %, other draws 6 %, the upscale 2.2 %. No
  command takes 5 % by itself (the largest: one compute dispatch of 1.8 ms at the interview, the upscale
  of 1.7 ms at the boat): the card's time is spread, and what cuts it is the number of pixels.
- **The system's driver against the patched one once more, before a trial of the kernel's
  `amdgpu.vm_update_mode`** (it is -1 here: the default; runs cmp-i131-vmm1-1, -2, two a side by turns,
  3840x2160 `quality`): pool 23.3 and 25.7 (17.2, 20.3) against 29.6 and 30.3 (23.4, 25.0); cafe 40.8
  and 40.5 (35.5, 34.7) against 40.8 and 41.7 (37.4, 39.1); interview 49.0 and 49.0 against 47.9 and
  49.4; boat 37.2 and 37.2 (32.6, 32.4) against 38.4 and 38.6 (35.0, 34.9).
- **`amdgpu.vm_update_mode=1` (kernel parameter, page tables of graphics contexts written by the
  processor): slower on both drivers, taken out.** The same series after a reboot with it (runs
  cmp-i131-vm1-1, -2; the system's RADV, then the patched one; before -> with it, means of two runs):
  pool 24.5 -> 18.6 (p90 low 18.8 -> 11.6) and 30.0 -> 26.3 (24.2 -> 18.3); boat 37.2 -> 29.8 and
  38.5 -> 31.6; cafe 40.7 -> 35.5 and 41.3 -> 38.5; interview 49.0 -> 45.8 and 48.7 -> 46.1. The boat's
  loss is stalls where a scene brings its memory: seconds of 5 to 10 frames at 166 to 172 s in the
  four runs with it (gaps of 0.2 to 0.5 s between frames), none before. The unmap, and with it the
  thread that asks for it, then waits for the card's work in flight, and the patched driver's side
  shows that our own unmaps and maps pay it too. No fault of the card in the kernel's log. One series
  a side, the reboot between them; the warm-up run of the second ended at 64 s on an X error
  (`RRGetCrtcInfo`), not counted. So there is no way to the patch's gain by a kernel parameter.
- **The pool's level that afternoon.** The `quality` pools of the series above read 25.1 to 28.8 against
  the morning's 30.5 on the same driver. Not the build: `VICTORY_FILLED_LEVELS`, `VICTORY_RAIN_RANGE`,
  `VICTORY_RECORD_GUARD` and `VICTORY_TERMINATE_WAITS` (merged at midday) all `=0` against the defaults,
  by turns (runs cmp-i131-reg1-off, reg1-on, reg2-off): pool 30.6 and 30.2 (24.7, 25.7) against 30.6
  (25.1), the other scenes within 0.3 fps. The low pools were the machine's afternoon (a load average
  of 5 to 14 from other work at their starts, 39 once); the pairs by turns stand, the levels of those
  series do not compare with another day's.

**Host lists taken again by size: `VICTORY_LIST_BY_SIZE=1`, on; the system's driver gets most of the
patch's gain (issue #131 suite 3, 2026-12-09 evening).** linux-wine 7ad1880c99 and the branch
`i131-lists-by-size`, boat save, 3840x2160 `quality`, preset B, `amdgpu.vm_update_mode` back at -1.

- **What was read, and checked.** RADV's command stream (Mesa 26.3.1, `radv_amdgpu_cs.c`) starts with
  one piece of 80 KiB, `radv_amdgpu_cs_grow` asks for twice the current piece when a recording
  overflows it, and `radv_amdgpu_cs_reset` keeps the last, largest piece and destroys the others: a
  command buffer only grows, and each step is one piece unmapped at the next reset. vkd3d-proton (read
  in another build's tree of 2026-11-25, not Proton Experimental's own) gives a list's Vulkan command
  buffers out again from a stack at the allocator's reset, the last given back first, so the two or
  three buffers of one allocator take the large role in turn and each grows once. On our side a host
  list is one allocator and one list. With written-down lists a recording is translated into a list of
  ours, and the host list it recorded into was the one left in that list at its previous submission
  (`detach`: the last of `IDLE`): chosen a recording earlier, for nobody in particular. A list of ours
  kept that spare host list for as long as the title's list kept its recording. About 205 recordings a
  frame in the scenes, 2,100 host lists alive, none ever thrown away.
- **The count before** (the patched driver's lines, one per 1,024 pieces left at a reset, which is what
  the system's driver unmaps): 3,072 in a run, the lines at 136 to 139, 152 to 155 and 177 to 187 s (runs
  cmp-i131-s8-count0-keep, s8-c1-off, s8-c2-off, s8-k1-off, s8-k2-off; 3,072 in each).
- **What did not work: guessing from the title's list.** The plan was for a recording to take a host
  list of the size its title list recorded last. The title takes its lists in turn: of 23 recordings
  of 2,048 words and more a frame at the pool, 21 followed a smaller one on the same list, and the
  largest of a list's last four is no better (16 too small, 72 too large; run s8-c1-off). With that
  guess the count stayed at 3,072 (run s8-c1-size), and with the lists of ours merely left without a
  spare host list, sizes not looked at (`=2`), too (run s8-c1-bare; 1,839 host lists alive for 2,101).
- **What acts.** A recording under 1,024 words is handed to the translating threads in one piece, when
  it closes, so its size is known before its host list is chosen: nine recordings in ten (185 of 205 a
  frame at the pool). It takes an idle host list of the smallest class that suffices. A recording
  handed over in pieces is one of the large ones (at the pool about 9 a frame of 2,048 to 4,095 words,
  6 to 8,191, 5 to 16,383, 4 to 32,767), how large is not known yet, and it takes the largest idle host
  list. A host list remembers the most words one recording put into it, counted per part where a
  recording is cut at a wait (7 cuts a frame); idle host lists are told apart in six classes of that
  (2,048 words, doubling). For the choice to be made when a recording begins, a list of ours holds no
  host list from its submission to its next recording, and all idle ones are in one pool (up to 4,096
  kept; `crates/victory-gpu/src/list/sized.rs`, `list.rs` `fresh_list_of`, `thin.rs` `back_list`).
- **The count with it**: no line of the driver in a run, so under 1,024 pieces for 3,072 (runs
  s8-c2-size, s8-k1-size, s8-k2-size). By our own count, in words, 295 to 303 host lists went up a
  class in a run against 4,200 to 4,360, and 0 to 4 of them at the pool against 311 to 364; at the end
  some 240 to 300 idle host lists are still of the smallest class and 23 to 32 of the three largest,
  where without it every one had grown. (Our classes are words, not the driver's bytes: the cafe
  moves 2,800 host lists up a class without one line of the driver, so the driver's first doubling
  is around 8,000 words.)
- **The system's RADV** (`VICTORY_RADV_KEEP_CHUNKS=0`), a warm-up run then four runs a side by turns
  (runs cmp-i131-s8-j1 to j4), without -> with, the four runs, fps (p90 low): pool 24.5, 24.4, 25.2,
  24.8 -> 27.8, 28.5, 28.4, 28.8 (18.4, 19.2, 19.6, 19.7 -> 22.0, 22.6, 22.4, 22.1); cafe 40.6 four
  times -> 41.6, 41.2, 41.2, 41.3 (34.4, 35.0, 34.8, 34.9 -> 37.8, 37.1, 37.0, 37.9); boat 37.2, 37.2,
  37.1, 37.1 -> 38.5 four times (32.7, 32.6, 32.6, 32.6 -> 35.1, 35.2, 35.4, 35.0); interview 49.4,
  48.9, 48.9, 49.0 -> 49.2, 49.2, 49.0, 49.3. In the mean: pool 24.7 -> 28.4 (19.2 -> 22.3), cafe
  40.6 -> 41.3 (34.8 -> 37.5), boat 37.2 -> 38.5 (32.6 -> 35.2). At the pool (146 to 154 s, runs j1
  and j2) new card memory is waited for 1.0 and 0.9 ms a time instead of 2.2 and 2.4 (22.8 and 22.5 s
  of such waits in a whole run -> 8.6 and 9.0 s), the list threads take 149 and 124 ms a frame for
  182 and 171 (j1, j3), the card is 87 % busy for 79.
- **The patched RADV**, three runs a side (runs s8-c2, s8-k1, s8-k2): pool 28.1, 29.7, 30.4 -> 29.8,
  30.4, 29.8 (p90 low 20.6, 23.2, 24.0 -> 23.9, 24.5, 23.7); cafe 41.7, 41.7, 41.8 -> 41.9, 42.0, 41.9;
  interview 49.3, 49.2, 49.3 -> 49.6, 49.2, 49.3; boat 38.7, 38.7, 38.8 -> 38.3, 38.5, 38.4 (p90 low
  35.2, 34.9, 35.3 -> 34.9, 35.1, 35.2). Nothing gained, as expected (that driver keeps the pieces
  either way), and nothing lost that stands out of the spread; the boat reads 0.3 fps lower in the
  mean with it in the three pairs, its p90 low the same.
- **What the patch still gives over it**: pool 28.4 on the system's driver against 30.0 with the
  patched one, cafe 41.3 against 41.9, boat 38.5 against 38.4 (the runs above, the same evening and
  build). The pieces that still grow, the first time a scene gets heavier, are what is left.
- **Picture**: a filmed pair on the system's driver (runs cmp-i131-s8-f1-off, -size: pool 24.8 (18.8)
  against 27.7 (22.4) filmed). Each second from 140 to 154 s and nine instants of the other scenes on
  sheets side by side: the same shots and pictures (the two films are one to a few seconds apart in the
  cutscene, so what is on screen is compared, not pixels). `film-jumps.py` over the whole films: 324
  frames out of their turn, 69 patches, 31 dark patches without; 157, 28 and 18 with; the frames it
  names, looked at, are cuts and camera moves on both sides (the frame of the following shot at the cut
  of 143 s is in both, as in every film of this save).
- No amdgpu line in the kernel's log over the 21 runs. Unit tests of `victory-gpu` under Wine: 549
  pass, the 4 that fail are the 4 that fail on linux-wine.
- **Not checked**: free roam and a long session with it (the order host lists are taken in changes
  nothing they record, but only the boat save ran); `VICTORY_THIN=0` (the switch
  then only changes which idle host list a cut takes).
- **A 1920x1080 output** (`balanced`), the system's driver, one run a side after a warm-up, so an
  indication and no more (runs cmp-i131-s8-h1-off, -size; the series was cut short at the owner's
  word): pool 36.8 -> 41.3 fps (p90 low 26.5 -> 28.7), boat 59.0 -> 61.3 (51.9 -> 56.8), cafe 69.6 ->
  69.7 (55.3 -> 57.3), interview 93.9 -> 92.1 (72.9 -> 61.4; load average 15 when that run began).
  The driver's count is no help there (no line on either side); by our count 306 host lists went
  up a class for 4,667 (pool 7 for 360).

### Three picture fixes from Darner and xmem: `VICTORY_FILLED_LEVELS` and `VICTORY_RAIN_RANGE` on, the checkerboard resolve told apart (issue #134, runs cmp-i134-*, run1300-1301, 2026-12-09)

RX 7900 GRE, `play-1080p.sh`'s settings (1920x1080 out, FSR 3.1.6 balanced, render 1129x635, preset B detail),
RT off. Scripted runs with `VICTORY_KBM_GTA=0 VICTORY_MOUSE_CAMERA=0 VICTORY_PROMPTS=xbox VICTORY_CHEATS=0`.
Scripts in `~/.local/share/victory-watch/i134/` (`p2.sh`, `p13.sh`, `p1-series.sh`, `drive.sh`, `closeup.py`).

**Point 2: the checkerboard variant of the indirect light's resolve (lobomfz/VIctory-xmem PR #864).** xmem
writes the stand-in of `CS_ScreenProbes_TemporalResolve_CB_*` at (1, 184), not (1, 176). A one-time line
said which variant runs and what both slots hold: in the boat save (interview included, `cmp-i134-p2-boat`)
and the car park (`cmp-i134-p2-park`) only the plain resolve runs (shader `34fb51b8a0312e82`), and its
(1, 176) and (1, 184) are both R32_UINT 2D textures of the render size (1129x635, one level). So the
checkerboard variant never ran, and the stand-in's format and size check would not have told the two
slots apart if it had. Nothing of xmem's fix is ported: `ambient::role` tells `_CB` apart
(`Role::ResolveCheckerboard`, handled as `Resolve`) and a warning says so, with what the two slots hold,
should it ever run.

**Point 1: `VICTORY_FILLED_LEVELS` (on; `=0` as before; a `VICTORY_AB` switch).** Ported by hand from
tyr0nsur/Darner 09a8468e (from CNF-Larp's `LARP_FILLED_LEVELS`, from DropItLikeItsHot 827990626). A texture
the title has mapped only some levels of was uploaded with zeros for the rest, and its views showed them
(black or flickering textures) until it was read again, at most every 30 frames. Now the read notes, by
64 KiB block, the first level from which every level is there (`texture.rs` `complete_from`,
`level_runs`); the host copy takes that note when the upload is submitted (`note_filled`,
`HostTexture::filled_from`), its 2D and 2D-array views start there (`make_twinned`, before `from_base`),
and its slots are made again once that upload has run when the level changes. A texture lacking levels is
looked at every 8 frames and read as soon as the next finer level is there. Darner's
`DARNER_SLOT_REMAKE_SAME` (off there since 2ad3e3dc) is not taken. The count line ("reads that found
levels without bytes uploaded, views made again ..., reads made early"), last values of each run:

| Run | uploads with levels missing | views made again | reads early |
|---|---|---|---|
| Boat save, 240 s, six runs (`cmp-i134-s{1..6}-on`) | 82 to 128 | 128 to 144 | 0 |
| Car park, still, 110 s (`cmp-i134-p13-park`) | 64 | 94 | 0 |
| Town drive in rain, by hand (`run1300-i134-town-drive`, ~6 min) | 256 | 274 | 0 |

- Cost: the drive alternated it every 10 s (`VICTORY_AB=10,VICTORY_FILLED_LEVELS`, 14 phases a side): 61.6
  fps off, 62.9 on (p90 18.5 ms against 17.5), with fewer draws in the "on" phases; fitted on draws
  (`ab-fit.py <log> 150`) +0.11 ms (se 0.25) on the median: neutral.
- Picture: six boat runs a side by turns, every frame kept at 224-232 s, the #77 close-up found in each by
  likeness to run 397's (`closeup.py`): the twelve are clean, the man's beard, shirt and cap whole on both
  sides. #77's fault (about one run in four) came in none, so the series does not show the fix helping;
  `film-dark.py` gives ~2,000 "patches" a film on both sides in these moving shots (motion, not a fault).
  Carlos's eye on the town drive: nothing wrong.
- Merged as a neutral change (`merge-rule-neutral-prs`): it acts (above), no measurable cost, clean
  picture, `=0` kept.

**Point 3: `VICTORY_RAIN_RANGE` (on, as at the source; `=0` leaves the title alone; `=watch` counts only).** Ported by hand
from Darner 39f14dad (from CNF-Larp / larp `rainrange.rs`). The rain height map's build
(`pass_weathering_heightmap_build`) reads the phase's top and bottom (phase+0xf50) when the render thread
records it; the next tick may have written the next frame's by then, and a frame's depth would be read
with the wrong range (ground fog jumping for a frame). `crates/victory-loader/src/rain_range.rs`: an entry
hook on `pass_rain_collision_render_prepare_q` (+0x200e050) whose after stub copies the pair, and the
build's two getter calls (+0x359defd, +0x359df10) changed by the new `callhook::call_returning` into a stub
that loads the copy's address into `rax` and returns (the getter is `mov rax, [rip+x]; ret`: no other
register changes; Darner calls a Rust function there). Every byte is compared with our
`game_scarlett_master.exe` first (Darner's table is for the same build), retail build only.
- The height map is built only in rain: no count line in dry runs (`cmp-i134-p13-*`).
- In rain (`Ctrl+Alt+7`, the next weather locked), driving through town with `=watch` (the title reads the
  phase as it always did; run1300): **0 of 19,085 reads** came after the phase's range had moved on, and
  Carlos saw the fog steady: the case Darner fixes did not happen in that drive.
- On anyway, at Carlos's word ("si ça peut corriger un défaut que je peux voir plus tard"): it costs two
  small stubs a frame, and the range may move faster than in a town drive (flight, a fast climb, rain
  setting in). Checked on: a drive in rain with the build reading the copy (run1301, FSR 3.1.6 quality):
  rain and ground fog right to his eye, no crash. Not counted with it on: in that mode the copy is what is
  read, and the line counts the moved ranges it saved.

### Robustness from the watch: task queue termination, card waits that end and the record guard (issue #135 points 2-4; runs cmp-i135-*, run1302-1303, 2026-12-09)

RX 7900 GRE. Boat runs at a 3840x2160 output (`cmp-run.sh`, 215 s), town by hand at 1920x1080
(`play-1080p.sh`'s settings, Gapfels' save). Scripts in `~/.local/share/victory-watch/i135/`.

**Point 4: `VICTORY_TERMINATE_WAITS` (on; `=0` as before).** Re-implemented after oDEVU/larp-amd-linux
6f64d65e and d42779be (`crates/victory-hle/src/modules/xasync.rs`). `XTaskQueueTerminate` ignored `wait` and
called its callback at once, even while a pool callback of the queue still ran; now each queued task holds its
queue's count of outstanding callbacks (`Outstanding`, `Hold`), and the termination callback runs when it
reaches zero: before `XTaskQueueTerminate` returns with `wait`, else on the thread that ends the last callback.
A callback that terminates its own queue does not wait for itself; a task delivered after termination (a delay
run out) runs canceled. `XAsyncGetResult` now checks and removes the call under `CALLS`' lock, so two
concurrent callers cannot both ask the provider for the result, one after its cleanup. The rest of larp's two
commits was already here (`pending_with` in an `Arc`, delayed callbacks cancelled, `GetStatus` waiting for the
published result). Unit tests (own prefix): 18 of 18; the two new ones (`terminate_waits_for_a_running_callback`,
`two_get_results_take_the_result_once`) fail with the switch forced off.

**Point 2: card waits that end (`VICTORY_CARD_WAIT_LIMIT`, 60 s; `=0`: no limit, as before).** After
ReTerryDavis/ReVIctory PR #306 (from larp #3372). `host/cardwait.rs` `wait_card` replaces every
`WaitForSingleObject(event, INFINITE)` of a thread waiting for work it sent to the card (`host.rs`: the aside
copy, the card clock, the late helper, the relay worker, the landing fetches, the written-range fetch, late and
host submissions; the card-awake thread's last wait, the up-copy check, the test rigs). It wakes every second,
asks `GetDeviceRemovedReason`, and ends the run with the reason (`fail`) if the device is gone, or after the
limit: a hang without a reset was an endless freeze with no trace (the heartbeat sites quieten the title's
watchdog). None of these sites waits for a fence the CPU signals (the title's queue `Wait`s are held on our
side, never sent), so a legitimate wait is a frame's work; a wait over a second is logged with its length.
Unit tests: a fence never reached ends at the limit, a removed device at the first tick. Runs:
`cmp-i135-p42-boat` (4K boat, points 4 and 2), `cmp-i135-p3-boat`, run1303 (29 min in town): no wait over a
second, no termination that waited, no new warning (the "black frame" lines of the first second of a 4K run
are in older 4K runs too). Both merged as neutral changes (`merge-rule-neutral-prs`): they act only on a hang
or a racing termination, cost nothing measurable, `=0` kept.

**Point 3: `VICTORY_RECORD_GUARD` (on, as at the source; `=0` leaves the title's code as it is).** Ported by hand from
tyr0nsur/Darner e41113d2 (from Gimzzy-Larp 3.0.0): an entry hook at the title's type-0x1a record pusher
(+0x4e4e010) that kills a set's oldest records with the title's own kill and compacts it before a push takes
it past its 16-bit capacity (every one of the nine places' bytes is the same in our image). A line says when a
set of those records passes 0x8000, 0xC000 and 0xF000 bytes. In run1302 (27 min idle in town) and run1303
(29 min of Carlos's play in town, the guard turned every 10 s): the fullest set reached 0x8010 bytes (683
records, capacity 0x80e0) and never 0xC000; the guard never acted on either side. Cost fitted on draws
(`ab-fit.py <log> 150`, 158 phases): +0.00 ms (se 0.30) on the median; 56.7 fps off, 56.6 on. As the mechanism
was not seen acting, it would stay out under the merge rule; merged on at Carlos's word (as the rain range of
#134): it costs nothing, and a scene or activity not played here may fill a set (larp's figure is from a 2,000 s
run, the scene not said).

### Tree and palm sun shadows right in one frame of three: the culling's own textures brought up to date (`VICTORY_CULL_TEXTURES`, on; runs 1319-1449, 2026-12-10)

**Symptom.** In free roam the sun shadows of palms and trees flickered: right in 0, 1 or 2 game frames of a
cycle of 3, the share drawn at launch and mostly fixed for the run (cars, the player and the ground always
right). Not a regression (the 2026-12-06 exe has it). In the sun shadow atlas (640x2560 D16, four cascades of
640x640 stacked) the near cascade held no foliage in the bad frames: the title's culling chain on the compute
queue (91b10a73, 24317e78, 55679a05, 89d08e56, 17af15c4, fdd56d97, 9209777e, c1488f48) gave the foliage's
indirect draws zero instances.

**Cause.** Each view the chain's records name (their words +0 and +4, offsets into the whole-ring view s0+688)
holds at +924 the view heap index of a placed 128x72 R32F texture with 7 levels (55,552 bytes), and at +928
another (none for the shadow view, the 512x256 depth pyramid for the main view). The title rasterises that
128x72 texture on the processor just before it records the chain, one of three textures in turn for each view.
Nothing tells the host of those writes (no descriptor write, no notice from the runtime), so the host copies
were brought up to date only by the looks of the pass for textures picked by index (`RECHECK_FRAMES`: 4, 12,
40, 120, 400 frames after an upload, then never; the log's "a texture picked by index changed after its upload
with nothing to tell of it" named these very slots). Each of the three copies kept what its last look had
found, right or wrong, hence a verdict by frame of three.

**Fix.** Before each dispatch of 55679a05, 89d08e56, 17af15c4, fdd56d97 and 9209777e (`State::cull_textures`,
`draw.rs`), the placed textures the list's views name at +924 and +928 go through `readable` as the textures
of a table do: staged, compared with title memory at every submission that reads them, uploaded by the list's
prelude when they changed. `VICTORY_CULL_TEXTURES=0`: as before. The programs are matched by their hash and the
offsets are the title's: a general rule for textures the title repaints with nothing to tell of it was not
tried.

**Runs** (`tools/palm-atlas-run.sh`: the atlas dumped every 7th frame from 30 to 50 s at the free-roam car
park, the share of frames with foliage in the near cascade by frame number modulo 3). Reference, twelve
launches (1418-1442): 0/3 to 2/3, never 3/3. With the fix, five launches (1443-1446, 1448): 3/3 each, 95-96 %
of the dumped frames (the first four dumps after loading are without foliage with or without it). 1447 with
`=0`: 1/3. Carlos by hand (run 1449): "fixed". No amdgpu timeout or reset in the kernel log.

**Ruled out on the way** (none changes the share): the table s0+712 put back as recorded or as submitted
(`VICTORY_PALM_SNAP`, three launches each), every new descriptor mirrored at once (`VICTORY_HEAP_SYNC=all`),
the instance buffers the records pick by index at +40 (slots, raw twins, strides and copies were right, and
making them again before each dispatch changed nothing), the zero-width unordered view at s1+16.

**Cost: none measurable.** Four launches standing still at the car park, by turns, no frames saved,
`VICTORY_FRAME_INTERVAL_MS=8.333` (runs 1451-1454, the 5 s report lines from second 50 to 110, twelve a run):
on 74.1 and 71.9 fps, `=0` 72.5 and 71.7 fps; slowest line 71.9 and 69.9 fps on, 69.9 and 70.4 fps off. The
draws drifted up from run to run (4,276 to 4,732 a frame), so the 48 lines fitted together on draws with the
fix as a term: -0.10 ms a frame with it (se 0.04, residual sd 0.15 ms). Carlos asked for four launches, not
the eight planned. A p90 low was not read (the report lines are 5 s means).

**The boat save by scene** (runs 1455-1458, on off off on, `play-1080p.sh` as the launcher sets it, FSR quality,
120 Hz, every present timed, no frames saved; mean fps and p90 low of two runs a side): café 73.0 / 61.8 on,
72.9 / 62.1 off; interview 99.1 / 91.3 on, 98.3 / 90.6 off; pool 41.7 / 30.0 on, 42.2 / 29.9 off; boat
60.7 / 55.4 on, 60.6 / 55.2 off. No difference beyond the runs' own spread; the fix's line is in both "on"
logs, no error, no amdgpu timeout. The picture of these runs was not looked at.

**Not measured:** the far cascades (cascade 1 is empty in every frame, with or without the fix); the picture
at other places than the car park.

### Native at a 3840x2160 output: the title's render-target memories sized for the scene (issue #135 P1; runs 1459-1464, 2026-12-11)

RX 7900 GRE, Gapfels' save at the car park (`i140-run.sh`, his launcher settings of 2026-12-10), ray tracing
off.

**The fault.** `VICTORY_OUTPUT=3840x2160 VICTORY_FSR_4K=native` (the launcher's "Natif" at 4K) stopped two
seconds in, before the first frame: `int3` at `+0x2219650` (run 1459), the title's own check that its
render-target pool holds the targets asked of it. Two of its render-target memories are sized for the Series X
scene, 2560x1440; native at 4K draws 2.25 times its pixels.

**The fix (on whenever the scene is larger than 2560x1440).** Ported from ReTerryDavis/ReVIctory#474
(arthur-beelen, 8711808e), its Series X part (`apps/victory/src/fsr_4k.rs`, `size_render_memory`, called after
`prepare_fsr_4k`): the render-target pool, an entry of the memory layout table (`.rdata` +0x61862b8), from
2199 MiB to 4095 MiB (scaled with the pixels, capped where the title's 32-bit allocator stops;
`VICTORY_RENDER_POOL_MB` sets it); the physical pages each frame's targets share (an immediate of +0x1d488a0)
from 710 to 1597 MiB, their page-number array (room for 0x4000 at +0x75eaee0) moved into a zero-filled section
`.vpages` appended to the image's headers, the four `lea` that take its address pointed there. Each patch
checks the stock bytes first. Our loader writes the prepared bytes to a file and maps it with
`LoadLibraryExW`: Wine's loader maps the added section.

**Measured.** Run 1460, the same launch with the fix: both "Sized the title's ..." lines, first frame, 3 min
20 s with no fault and no kernel message, card memory 13.2 GB in use of a 15.9 GB budget, the picture clean at
frame 4096. The frame rate was not measured (the run kept the 30 fps interval). At a 1920x1080 output (runs
1461-1464, quality) no "Sized" line: nothing changes there, nor (unit tests) at 2560x1440 or below, nor quality
and below at 4K. Unit tests with the retail image: the stock bytes checked, the section added and parsed.

**Not measured:** native at 4K at the boat save, a long session (ReVIctory's README warns a 16 GB card can
overflow in long sessions), the frame rate.

**Point 3 of the same day, set aside: `VICTORY_BARRIER_KEEP` (draft PR #144).** Aliasing and unordered access
barriers held their host textures until the list's reset (after larpcity/larp#4011 and lobomfz/VIctory-xmem
449b1e12). A diagnostics counter of the held textures only their list still held at its reset (those the hole
would free) never fired at the boat save (runs 1461 and 1464); cost about -0.7 fps (café 71.9 / 72.2 on,
72.7 / 72.8 off; all scenes 78.0 / 78.3 on, 78.7 / 79.2 off). Not merged.

### Root views left unbound, counted (issue #135, veille of 2026-12-14; diagnostics builds; not measured in game yet)

gamingwithhomie/larp c0c3d19b (larp #6324) and ka1qux/clancy-larp 05231d08 bind a 64 KiB buffer of zeros
to a root CBV the title did not set or that has no host copy behind it, and give a shader that picks buffers
by index a stride table of zeros when no view heap is set. Ours leaves those root parameters as they were
(undefined: old contents or a fault); the `once!` warnings for the first and third case never show in the
recent logs, and the second case had no line at all. Before porting the zeros, diagnostics builds count the
three cases (`crates/victory-gpu/src/rootgap.rs`, counted in `State::bind` in `draw.rs` only in the branches
where a view is left unbound, relaxed atomics; root SRVs are not counted; the third case also counts a view
heap whose host heap has no stride table, as `heap_buffers` does not tell them apart). Every 5 s the frame report prints:

    root views left unbound, since the start: <n> root CBVs the title did not set (first: slot <s>, <program>), <n> root CBVs without a host copy, <n> stride tables without a view heap (issue #135)

The series to read it: the boat save with ray tracing on,
`cd ~/.local/share/victory-watch && wc/turns.sh rcz 1 ~/Code/VIctory-7900XTX-v135z "" ""` (the last such line of
`~/Games/victory-logs/rcz1-off.log` and `rcz1-on.log`), then the car park of Gapfels' save,
`cd ~/.local/share/victory-watch/hwrt && OURS=~/Code/VIctory-7900XTX-v135z ./turns-batch.sh rczp park 1 "on:ours:"`
(`~/Games/victory-logs/rczp1-on.log`). If all three stay at 0 the zeros are not ported; if one moves, a later
switch binds the zeros (on, `=0` as before).

### The title's render phases timed, and port-gellhorn's heavy-phase-first order (`VICTORY_PHASE_TIMES`, off; `VICTORY_PHASE_ORDER`, on; issue #143, runs 1465-1475, 2026-12-11)

**`VICTORY_PHASE_TIMES=1` (diagnostic, off).** An entry hook on `frame_render_phase_invoke` (+0x43c3890, bytes
compared; `crates/victory-hle/src/phase_times.rs`, after luannzin/port-gellhorn c4dd2f22) writes every 5 s,
per render phase and per frame: ms recorded, calls, longest call, when it begins and ends after phase 62 ("begin
of the frame's draws"), share on the render thread; and the span from 62's start to 64's end. Runs 1465-1466
(`play-1080p.sh`'s settings, 120 Hz uncapped): no phase reaches 8 ms on the 9900X (port-gellhorn's lighting: 16.9
ms on a 2016 Xeon; ours 1.4-1.7 ms). The one heavy, late parallel phase is 15, the scene's post effects: 4.2 ms
begun 4.8 ms in at the car park, 6.1 ms begun 4.5 ms in at the boat save's pool, the last parallel job to end,
right before the render thread's phase 64 (where it waits for the lists and sends them) begins.

**The order (`VICTORY_PHASE_ORDER`, on; `=0` leaves the title's order).** port-gellhorn's second hook (c4dd2f22 + a298260): the recording threads' call of the
job queue's lock (+0x43c42ac -> +0x4e9b640; ring of 128 at +0x9c3ba30, last taken +0x9c3be4c, count +0x9c3be50:
read again in our image, as theirs) returns through a stub that moves the heaviest queued job of the run to the
front, here at 4 ms or more, two a frame. The job's phase number at +8 matched the phase then called in every one
of 2.7 million takes (runs 1467-1472). It acts: at the pool the post effects begin at ~2 ms instead of 3.7-5.8 ms and phase 64 2-3.5
ms earlier. It gains nothing: car park by turns in one run (run 1467, `VICTORY_AB=10`) +0.10 ms (se 0.10), the card
100 % busy; boat save by scene, three runs on, four off by turns (1468-1474; mean fps / p90 low): café 75.2 / 62.7
on, 74.1 / 60.3 off (one off run at 72.0, without it 74.8 / 61.4); interview 102.3 / 93.3 on, 102.1 / 93.2 off;
pool 42.3 / 29.9 on, 42.6 / 30.8 off; boat 61.7 / 56.2 on, 62.1 / 56.6 off. The frame is not held by the
recording threads on this processor, so earlier lists change nothing here. **On by default all the same, at
Carlos's word** (a change that acts and may serve another scene or another machine goes on): on a slower
processor, where the recording holds the frame, it is what port-gellhorn measured (24.5 -> 27.1 fps on a 2016
Xeon). `VICTORY_PHASE_HEAVY_US` (4,000) and `VICTORY_PHASE_MOVES` (2) tune it; without the table a line every
minute gives the jobs moved a frame and the job-number check. `victory_gpu::ab_pick` reads `VICTORY_AB` for
switches outside that crate. No hang in 9 runs with the hooks; run 1475 (car park, defaults): 70.0 fps, p90 low
64.9, ~1.5 jobs moved a frame. Not looked at: the picture (no film; the lists' order does not change), town driven by hand.

### Square blocks in the sky: typed buffer views reach 4 KiB past their last element (`VICTORY_TYPED_VIEW_MARGIN`, on; issue #142, run 1476, 2026-12-11)

**The fault.** Square blocks in the sky and clouds while the camera turns; Carlos saw them in the boat save's boat
cutscene. **The cause, as larpcity/larp #5522 (Ortomanic, e9ff69c1) found it:** the fog's `CS_GenerateRayCoords`
(022eb4531da1421b) appends ray-tile blocks in 2x2 groups of tiles, so a grid with an odd number of rows has one
padding row: at 1280x720, 80 x 46 blocks into a two-class list of 80 x 45 entries a class (one R32 view of 7200
elements). When the whole sky is one class, 80 entries land past the view. The console does not stop a typed
access at the view's last element; the host does, so those writes were dropped and the reconstructions that read
the list back by group got zeros: those blocks were never rebuilt and kept the fog and clouds of two frames before.

**The fix.** `buffer_srv` and `buffer_uav` (`crates/victory-gpu/src/descriptor/host.rs`) give every buffer view that
is not a raw window of a structured one up to 4 KiB of elements more than the title's `NumElements`, bounded by the
host copy's width (`with_margin`); a view the host would refuse as it is keeps its count, and the raw twin follows
the widened count. Re-implemented by hand (no common history with larp, whose own copies are whole 64 KiB).
`VICTORY_TYPED_VIEW_MARGIN=0`: the title's count, as before (read once). The frame line counts the views widened and
those whose copy had no room past them.

**Run.** Run 1476 (`tools/i142-hand.sh`, boat save played by hand, `play-1080p.sh`'s settings with
`VICTORY_FSR_4K=quality`, the margin on the whole run): Carlos, "pas de carrés" through the boat cutscene, where he
saw them before on the same save. The mechanism acts: 56.3 million view writes widened by the end of the run
(descriptors are written again every frame), 9.3 million with no room past them in their copy. No panic, no device
loss, no amdgpu timeout. **Not checked:** the cost in fps (not measured; the change is a few integer operations a
view write, no extra card work beyond the wider ranges), an off run the same day (the squares were seen on the build
before it), whether the fog's own list was among the widened views (no per-program counter), larp #2998 (the same
fault fixed in the program itself, padding lanes kept from taking a list slot; not needed with the margin).

### Upload footprints aligned from the range's start, not from a rounded base (`VICTORY_FOOTPRINT_RELATIVE`, on; issue #121 point 4, not measured in game yet, 2026-12-14)

**What changes.** `copyable_footprints` (`crates/victory-gpu/src/resource.rs`, the device's
`GetCopyableFootprints`) laid the subresources out from the caller's `BaseOffset` rounded up to 512: with a base of
17, a 32x8 RGBA8 texture with 2 mips got offsets 512 and 2560. The host's D3D12 aligns each subresource to 512
*relative to* the start of the range and adds the base after: offsets 17 and 2065, total 2880 (the size of the
relative layout). Ours now does the same. A base that is a multiple of 512 gives the same layout as before; only an
unaligned base changes anything. No caller of ours inside the crate uses it (the vtable entry and the tests only;
`texback.rs` places its read-backs itself). Ported by hand from lobomfz/VIctory-xmem PR #1143 (delacor, open; no
common history with xmem). `VICTORY_FOOTPRINT_RELATIVE=0`: the base rounded up, as before (read once; one of the
switches `VICTORY_AB` can turn by phases in a diagnostics build).

**The count.** A diagnostics build says `footprint base: GetCopyableFootprints called with a base not a multiple of
512` at the first four such calls of the title and then at each power of two (`n`, the base, the first subresource,
how many, the description). No line in a run: the title never asks with an unaligned base there, and the change is
preventive.

**Not checked yet.** Whether the title ever passes such a base (the count has not run), and the picture where it
does. The series (diagnostics build of this tree, the boat save, then the sea shore):
`cd ~/.local/share/victory-watch && wc/turns.sh fpr 1 ~/Code/VIctory-7900XTX-v121 "VICTORY_FOOTPRINT_RELATIVE=0" ""`
and `grep -h "footprint base" ~/Games/victory-logs/fpr1-*.log`. If the count is 0: merged as neutral. Otherwise the
picture by turns at the places it counts.

### The title's limit on the camera's turn between frames taken out (`VICTORY_TURN_LIMIT`, off: the limit taken out; issue #121 point 5, not measured in game yet, 2026-12-14)

**What changes.** At title+0x8752d4 (`game_scarlett_master.exe` 1.0.2.1) a `ja +326h` (`0F 87 26 03 00 00`) jumps to
code that turns the last frame's camera towards the current one when the turn between them is above about 330
degrees a second times the frame's time. The motion vectors are made from that last camera, so a fast turn's are far
too short (105 pixels reported where the picture moved 530, at 30 degrees a frame, as SASKOMANDO measured it on
Windows), and the upscaler draws what the camera follows twice or tears it. Since `play-1080p.sh` plays with the
mouse camera (`VICTORY_MOUSE_CAMERA=direct`, 7e047ff47b), a turn past 330 degrees a second is common. The jump
becomes six `nop`s, the path of a slow turn (`crates/victory-loader/src/turn_limit.rs`, applied in `run.rs` before
the title runs), after its six bytes are compared; another build, or other bytes there, are left alone and said so.
The executable checked: our retail build's BLAKE3 (`fsr_4k::RETAIL_BUILD`, b99f876b74d4a77f...) is the one Darner's
entry names, and the file's bytes at that address (`.text`, file offset 0x8746d4) are the stock jump. Ported from
tyr0nsur/Darner 8d7b3f74 (trustno1-coder, on by default there; the same idea as larp PR #3362). `VICTORY_TURN_LIMIT=1`
keeps the title's limit. A line at load: `turn limit: taken out, ...` or why not.

**Not checked yet.** The picture in game (nothing has run). The test: Gapfels' shared save in town, Carlos drives and
turns fast with the mouse, short filmed runs with one setting each (the picture A/B leaks from a phase to the next),
the default and then `VICTORY_TURN_LIMIT=1`; what to look at is the character or the car doubled or torn during the
turn. No cost expected (one jump less); merged as neutral if it acts.

### The pager arena's arithmetic hardened (issue #138, not measured in game yet, 2026-12-14)

The arena that serves the title's resource maps (`VICTORY_PAGER_ARENA`, `crates/victory-hle/src/pager_arena.rs`) took
the title's chunk sizes in wrapping arithmetic: a corrupt size could wrap the map's estimate under the budget test,
and the title's used count could wrap below zero at a release. Ported by hand from gamingwithhomie/larp 308ebaca
(PR #6541, "Harden streamed pager bounds and counter arithmetic"; no common history): the estimate, the 64 KiB
rounding and the block order are checked (`order_for` bounded, the buddy refuses an order past its largest), a map
whose estimate overflows is refused and said as a broken invariant with nothing counted, the used count saturates
both ways, and a trim's address is checked. No switch: the results are the same for every size that does not
overflow. larp's memory-order part is not taken (our arena is published through a `OnceLock`), nor its commit and
`VirtualAlloc` code (larp only). Unit tests only so far (`cargo xwin test -p victory-hle pager`, under Wine).

**The small-page budget.** Then from larp 252bb4ff (PR #6584, pending blocks counted in the small-page budget): a
map's estimate can put its CPU and GPU small chunks in one 64 KiB page, which real pages cannot share, and our check
for a new small page refused it only with the used count at the budget exactly, so the count could pass the budget
and, once past it, no new page was ever refused. Now a new small page is handed out only if the used count, the map's
blocks not yet counted (they are counted when the whole map is handed out) and the page fit the budget; a map refused
there gives back what it was handed, as before. `VICTORY_PAGER_PENDING_BUDGET`, on; `=0`: refused only at the budget
exactly, as before (read once; the arena's opening line says which). Not measured in game yet. Run to do, one boat-save
run each way to the pool: `wc/turns.sh pgh 1 ~/Code/VIctory-7900XTX-v138p "VICTORY_PAGER_PENDING_BUDGET=0" ""`; the
"pager arena (since the start)" lines must keep 0 broken invariants and about the same counts (more refused for the
budget with the rule on would mean it acts). No fps expected.

### A hit's instance matrix read with the committed getter: ray-query ops 187 and 188 put right (`VICTORY_RQ_GETTERS`, on; issue #150, 2026-12-14; not measured in the game yet)

**The fault.** The translator's table of DXIL ray-query ops (`rq_op`, `crates/victory-shader/src/emit/shader.rs`) had
187 and 188 the wrong way round: `COMMITTED_OBJ_TO_WORLD_3X4` was 187, which DXIL numbers
`RayQuery_CandidateWorldToObject3x4`. So every lifted read of a hit's instance transform (the title's instance-node
rows at 0, 16 and 32, read after the traversal loop: `emit/rayquery.rs`, `AttrKind::ObjToWorldRow`) called a
candidate getter when there is no candidate any more. That is undefined in DXR 1.1, and where it does not fault the
matrix returned is the inverse one. On an RX 9070 XT under Windows (AMD's driver) it lost the device within seconds
at one saved spot (a page fault in `CS_RaytraceVBuffer_RayBinning_ShaderBinning_Mixed_WithFar`); here it is a
possible cause of issue #149's freezes, not a proven one.

**The fix.** From ReTerryDavis/ReVIctory PR #496 (arthur-beelen, 4ec36b69), written again here: the two constants
swapped, the four matrix getters pinned by a test (`the_matrix_getters_have_dxils_numbers`), and the getter of a
hit's object-to-world rows chosen in one place (`obj_to_world_op`, tested both ways). The whole table (35 ops) was
checked against what the Linux `dxc` 1.9.2609 emits for a `cs_6_5` program that calls every getter it names: the
other 33 numbers, and every op's name and signature, match. `VICTORY_RQ_GETTERS=0` reads the committed rows with 187
as before (read once; in the shader cache's key when off, with `VICTORY_HWRT` on). `TRANSLATOR_VERSION` 0x4c00_0012 (0x4c00_000f before issue #68's change was merged under it); merged with issue #151's exact mesh counts under 0x4c00_0014.

**Count** (whole archive, `VICTORY_HWRT=1`, before the version was raised, over the base build's cache): 25,694
translated and 195 refused (the same, all "a container without a vertex, pixel, compute or mesh program"), 405
loops lifted, none skipped; 6 of 25,694 translations come out different, all 6 among the 64 lifted programs. Their
`dxc -dumpbin` differs only in the matrix reads (216 calls of `rayQuery_StateMatrix.f32`, 187 before, 188 after),
and both sides pass `dxv`. With `VICTORY_RQ_GETTERS=0` all 25,694 translations are byte for byte the base's.

**Not done yet:** the game. The series to run (boat save, the pool and the café, ray tracing on, filmed; the
tree's diag build made at the pull request's head): `cd ~/.local/share/victory-watch && wc/turns.sh rqg 3
~/Code/VIctory-7900XTX-v150 "VICTORY_RQ_GETTERS=0" ""`, then Carlos's eye on the film (reflections and ray-traced
shadows of instanced objects) and issue #149 point 3's stability series (6+ runs a side, `card-faults.sh`), before
#149's witness series.

### Interpolation pairs kept in hardware where a first half's register is only overwritten (`VICTORY_INTERP_PAIRS`, on; issue #148, 2026-12-15)

**What was slow.** At the boat save's pool the heaviest kind of card work is the deferred mesh family (mesh
`b7a81f5b96f4ca93` with pixel `43e24028d4a1faef` and its siblings): 0.85 ms a frame here against 0.21 ms in larp
(`VICTORY_CARD_MARKS=1`, issue #148). Its pixel programs read two of their attribute rows per vertex: every pair
of those rows weighed by hand from three `attributeAtVertex` reads and `SV_Barycentrics`, rows declared
`nointerpolation`, where larp's translation of the same program interpolates them in hardware (22 `loadInput`,
against our 17 and 21 per-vertex reads; after the change: 22 and none).

**Why.** Every write of a VGPR in our IR also reads the register's old value: the console keeps it in the lanes
outside EXEC (`ir.rs`). The rule of 15cc76c39f (`io.rs`) takes a first half of an interpolation
(`v_interp_p1_f32`, `v_interp_p1ll_f16`) for one read as data, which must keep `P0 + i * P10`, when anything but its
own second half reads its value; one such half makes its whole row per vertex (`lower.rs`, `per_vertex`). The
console compiler reuses a first half's register as soon as its pair is done, so each reuse counted as a read.

**The change.** `io::raise_structured` is given the program's structure (`structure.rs`). The old value of a
register an instruction only overwrites no longer counts as a read of a first half when no lane can keep the
first half's value through that write: the write has no guard (every lane that reaches it runs it), or it has the
guard the first half ran under, in the same block (the lanes it leaves out never had the value). Operand reads
(`ir::operand_reads`), phis, and overwrites under a narrower guard still count, so every case 15cc76c39f protects
(a first half with no second half, one copied before its pair completes, one carried through a phi) stays per
vertex; its tests pass unchanged, and four new ones in `io.rs` pin both sides. The four translation paths of
`emit` and `victory translate` pass the structure; `io::raise` keeps the old reading. `VICTORY_INTERP_PAIRS=0`:
as before (read once; in the shader cache's key when off). `TRANSLATOR_VERSION` 0x4c00_0016 (0x4c00_0015: the
same without the guard rule, counted, never run).

**Count** (whole archive, `VICTORY_HWRT=1 VICTORY_KILL_CONTINUE=1 VICTORY_PORT_CBV=1`, over the base's cache,
before the version was raised): 25,694 translated and 195 refused on both sides; 4,648 translations change. In the
whole-archive DXIL dump all 4,635 files that differ are pixel programs that declared `SV_Barycentrics` before.
Over the 5,781 such programs, those that read per vertex go from 4,841 to 1,328, and the `attributeAtVertex` calls
from 171,867 to 27,564. With `=0` every translation is byte for byte the base's.

**Runs** (boat save, ray tracing on, 1920x1080, diag build of the branch, by turns, filmed; `wc/turns.sh pkg 3`
and `pkh 2 ~/Code/VIctory-7900XTX-pcard "VICTORY_INTERP_PAIRS=0" ""`; 10 runs, no card line). One run, pkg3-on, is left
out: another session's film decoding ran beside it the whole time (MangoHud's CPU load 81 % against 46 % in every
other run) and every scene lost a third. Means of the others, `=0` (5 runs) -> on (4 runs): pool 41.3 -> 41.3 fps
(p90 low 30.4 -> 30.1), its slowest 8 s 39.8 -> 40.1, café 62.2 -> 62.2 (p90 low 51.8 -> 52.2, the first `=0`
run's café, 54.7, left out), interview 89.2 -> 89.2; by turns the pool moved 0, -0.6, +0.8 and +0.5 fps. The
films' stills, side by side at the same moments (skin, hair, the pool's water, edges), show no difference. A marked
run each way (`pke1-off`, `pkf1-on`, `VICTORY_CARD_MARKS=1`) gives the deferred mesh family 0.42 -> 0.41 ms a
frame: the per-vertex rows were not what makes it twice larp's. Neutral, and it acts (three quarters of the
per-vertex reads gone): on by default.

### The pager arena's pages that hold no GPU chunk left out of the write guards (`VICTORY_ARENA_GPU_ONLY`, on; issue #148, 2026-12-15)

**What it cost.** Our pager arena (`VICTORY_PAGER_ARENA`) maps every page of its block at window A and at the same
place in window B. The title maps a CPU (virtual) chunk at A only and a GPU (physical) chunk at both, and the
allocator never puts the two kinds in one 64 KiB page. A copy's range over B is the hull of what the lists named in
it (`host::Batch::add`), and a buffer view's copy is the span over the views the heap pass picked; between GPU chunks
those take in CPU chunks' pages that nothing named. Guarding them made their views at A read-only, and the title
writes those all the time. At the pool of the boat save (counting run pcb1-cnt, `VICTORY_BY_RESERVATION=1
VICTORY_STREAMED_COUNT=placed`), 257 protection changes and 115 write faults a frame fell on CPU chunks' pages at A:
9.2 ms of all threads' time, a fifth of all the write detection. The title's render thread waited 1.5 to 1.9 ms a
frame for the guards' lock in its faults.

**What changes** (`crates/victory-gpu/src/arena.rs`, `watch.rs`). `victory_hle`'s `pager_arena` tells the GPU side
at each hand-out and release what every page holds (`arena_holds`: a GPU chunk, a CPU chunk or nothing). The guards
leave alone a page that holds no GPU chunk **and** that nothing read for the card named since its last hand-out or
release. Such a page is never made read-only and never told written, so it is never copied again. It is published
with the clean blocks, so a range over it is still known by its bits.

**Safe by construction.** It does not rest on what the title is thought to do. Everything that reads title memory
for the card names its range (`arena::named`): a refresh a list named (`HostList::defer_refresh`), a texture's
refresh, a page taken for the card's memory, and each buffer view of the heap shaders pick by index, its own range
(`draw::heap_buffer_pass`, with the switch on only; what it refreshes is the same span as before). A named page goes
back under the guards at once and stays there until its next hand-out or release. Its published bits are then
cleared in both windows, so its next asking goes to the guards.

**Counts.** Pool, then café; pcb1-cnt (off) against pcb4-cnt (on):
- Write detection, all threads: 44.3 → 24.8 ms a frame at the pool, 20.9 → 10.0 ms at the café.
- CPU chunks' pages at A, protections / faults: 257 / 115 → 38 / 10 at the pool, 158 / 77 → 9 / 3 at the café.
- Copies over B: 20.6 → 9.9 MB a frame at the pool.
- The guards' lock: 211 waits in 12.1 ms → 277 in 4.1 ms.
- Named: no list refresh, texture or card page touched such a page. The heap's buffer views did: 169 a frame at the
  pool (6.6 MB, 15.8 pages named anew) and 64 at the café (3.0 MB). These are views of memory no live GPU chunk holds,
  of released resources kept in their slots.
- The heap pass's own cost (pcb3-ab, `VICTORY_AB=5,VICTORY_ARENA_GPU_ONLY`, medians): +0.3 to 0.4 ms a frame on its
  thread, and the lists' wait for it at their close 0.2 → 0.2 ms (café), 0.2 → 0.5 ms (pool).
- An earlier form named the copies' spans in place of the views (pcb2-cnt). It left 23 blocks alone a frame and
  removed nothing.

**Measured.** Boat save by turns, ray tracing on, filmed, 3 rounds, linux-wine 6100f039e8 plus this branch
(`wc/turns.sh pcc 3 ~/Code/VIctory-7900XTX-pcpu "VICTORY_ARENA_GPU_ONLY=0" "VICTORY_ARENA_GPU_ONLY=1"`):

| | `=0` | on |
|---|---|---|
| pool, fps (p90 low) | 40.9 (29.5) | **42.9** (31.9) |
| pool, slowest 8 s | 39.9 | 41.6 |
| café | 61.5 (50.7) | 62.9 (53.4) |
| interview | 88.6 (72.6) | 89.2 (73.3) |
| submitting thread's preparation, pool / café (frame line, medians) | 12.7 / 7.6 ms | 11.0 / 6.8 ms |
| guard faults a frame at the pool (copystat) | 141 | 42 |

There were no card lines in any of the 6 runs. On each run's film, the café, the interview, the pool and the boat
were checked, with the pool at full width for one pair: no missing or frozen pieces, bodies or textures. The card's
wait, from one run each way with the gfx engine's share sampled beside it (run pcd): pool 4.2 → 3.5 ms a frame (busy
21.2 → 20.8 ms, 39.3 → 41.2 fps), café 0.9 → 0.5 ms.

**Switch.** `VICTORY_ARENA_GPU_ONLY`, on; `=0` guards these pages as any other, as before (read once; A/B-able by
that name). Diagnostics builds say per frame what was read for the card in pages holding no GPU chunk, and the
blocks left alone (`pager arena per frame` line). The arena's closing counts also give the blocks left alone since
the start.

**Turned by `VICTORY_AB`.** Turning it on during a run is safe as it is: a page read while the switch was off has no
mark, and the next reader names it, so it goes back under the guards before that reader's asking. Turning it off is
not safe without a fix, which came after the merge (branch `arena-ab`): nothing names pages while the switch is off,
so the pages it left alone would stay published, known by their bits, and an asking with the switch off would keep
the bytes it copied before. Now the first thread to see the switch off clears the published bits of every arena page
in both windows, and the other threads wait for it. A publisher that saw the switch on checks it again after setting
a bit. Diagnostics builds only: without `VICTORY_AB`, the switch never changes during a run.

### Where the recording's time goes: list calls by kind and by part (diagnostics, issue #148, 2026-12-15)

Counting runs only, all off by default, diagnostics builds:

- `VICTORY_CALL_KINDS=1`: each title list call counted with its whole time by kind (line "list calls by kind per
  frame"). Then, in the same run:
  - the host's indirect executions, binds and descriptor tables timed by part;
  - fresh tables by path (ready, walked again and why, made anew), and a new table's making by part;
  - the refreshes named, by who names them and whether the list had named them already;
  - the lists' epoch moves, by the line of `host.rs` that moved them.
- `VICTORY_MIP_TIMES=1`: the title's mip levels' routine (+0x28cb9b0) timed by thread, and the render thread's stretch
  from phase 64's end to phase 62's start (with `VICTORY_PHASE_TIMES`).

What they found at the pool, ray tracing on (runs pckt, pcmt, pcnt, pcot; 116 ms of list calls a frame on all
threads; 6.2 to 7.9 ms of them on the frame's chain):

- Indirect executions are 56 % of the recording: 6,250 a frame at 10.3 µs each.
  - 9.35 µs of each is the bind.
  - The lookup, `find_any`, the arguments' refresh naming and the clamp together take 0.3 µs.
- The bind's time is in the descriptor tables a list makes anew: about 14,000 a frame at 3.4 µs each, roughly 3 ms on
  the chain.
- A list's tables live for its recording only (`State::tables_done`), so every list makes its own each frame.
- Very few tables are the same (address, size, records) as one made earlier in the frame (36) or in the frame before (17).
- Tables walked again after the list's epoch moved: 119 a frame.
- The title's mip routine: 0.004 ms a frame.

### Descriptor tables made anew: where their making goes (diagnostics, issue #148, 2026-12-15)

With `VICTORY_CALL_KINDS=1`, the line "list views per frame" says how the entries of tables made anew find their view
in the thread's cache of views (`make_listed`): found in this recording, found and checked alive, made and kept, not
kept, with the time of each; and what became of the cache when its thread met another recording (kept, or cleared,
and why). The making's parts gain "the title's slot of a cached entry" (the noting and mirroring of the title's own
slots).

At the pool of the boat save (runs pta1, pta2, ptc0):
- `make_listed` takes 18-21 ms a frame on all threads, of which 14-16 ms are views made again after the thread's cache
  was cleared. `buffers_changed` clears it 15-16 times a frame, `texture_changes` 3 times.
- Checking that a record is still alive (`record_alive`, at its first use in a recording) costs 0.4 ms.
- Most of the views made again are views of placed buffers the title writes anew. Only about a tenth had been made by
  the same thread before its last clear: a cache kept per thread across lists and frames would find little.
- "The title's slot of a cached entry" takes 0.6 µs a table.

Tried and taken out: a table made anew noted ready for the reader that made it. It noted the tables, but took no walk
away: the "never made ready" walks fell from 5,300 to 1 a frame and the "this reader not among its four" walks rose
from 1,400 to 6,500, with the walks' time unchanged (6.7-7.1 ms). The reader that takes a table up again is nearly
never the one that made it, mostly another stage's plan.

#### Walks leave an entry ready at this epoch (`VICTORY_WALK_ENTRY_READY`, on)

When the making of a table finds an entry its recording made readable at the list's epoch, with the same tested depth
target, it leaves that entry alone. A walk of a known table (a table reused when it is not ready for its reader) used to
run `readable` on every entry again. Most walks at the pool are a table's reuse by another stage's plan, at the epoch
it was made in. With `VICTORY_WALK_ENTRY_READY` (on; `0`: as before), the walk applies the same rule as the making
(`entry_left` in `draw.rs`) and notes what it made readable itself. Unordered views, indexed entries and entries
outside the list's view cache are walked as before. The rule holds because what `readable` does to a shader view
either moves the list's epoch (a texture's first use or change of state, a twin, an alias copy) or is already done once
per epoch (refreshes named, keep-in-place, uploads the list asked for).

Walks get their own parts under `VICTORY_CALL_KINDS=1` (line "walks by part"): view found, made readable, left,
after. Pool of the boat save, ray tracing on, per frame on all threads (runs ptd1 with `=0`, ptd0 on):
- walks 9.11 -> 6.64 ms, about 7,500 of them either way;
- of which `readable` 6.98 -> 4.04 ms, and 0.37 ms for the entries left;
- café 6.36 -> 4.83 ms.

Series ptd (3 rounds by turns, filmed): pool 42.3 -> 42.1 fps, p90 low 31.8 -> 31.7. Café 62.9 -> 63.2, interview
87.5 -> 87.7. Films alike, no card line. The walks run on the recording threads, which the chain does not always wait
for at the pool, so the time saved there did not show as fps in this series.

#### A table's descriptor copies handed over as they came (`VICTORY_FLAT_COPIES`, on)

A table made anew batches its descriptor copies (views from the list's cache, null descriptors) and hands them to one
`CopyDescriptors` call when its entries are done. The copies used to be joined into ranges first, on both sides. The
sources are scattered, so the driver copied them one at a time anyway, and finding the ranges cost more than the copy.
With `VICTORY_FLAT_COPIES` (on; `0`: as before) the batch keeps its copies as two lists of handles and passes them with
no range sizes, which D3D12 reads as one descriptor a range: the same pairs in the same order.

Finer parts of a table's making under `VICTORY_CALL_KINDS=1` (line "tables made anew by finer part"). Pool of the boat
save, ray tracing on, per frame on all threads (runs ptg1 with `=0`, ptg2 on):
- the end of a table's batch 397 -> 335 ns a table (5.24 -> 4.64 ms a frame);
- `CopyDescriptors` itself 7 ns a descriptor either way (about 10.5 descriptors a table).

Series pth and pti (6 rounds by turns, filmed): pool 42.6 -> 42.8 fps, p90 low 31.9 -> 31.9. Café 63.8 -> 63.6 (lower
in the three pairs of pth, higher in the three of pti), interview 89.3 -> 89.2. Films alike, no card line. The time
saved is about 0.6 ms a frame on all recording threads, too little to show as fps.

### Raw twins copied from their view (`VICTORY_TWIN_COPY`, on; issue #148, 2026-12-15)

A buffer view that a shader may read raw gets a twin: a raw view of the same bytes, made in the slot beside it. The twin
was made with a second `CreateShaderResourceView` (or unordered view). When the twin's description is exactly the
view's own (a raw view, or a structured one made a raw window, that begins on 16 bytes and is not cut by its copy's
end), the twin is now copied from the view just made (`CopyDescriptorsSimple`). The copy is only made where D3D12 allows
it: from a slot of a heap the card does not see, here the thread's staged slots or its list cache (`ListViews`).
`VICTORY_TWIN_COPY=0` makes the twin as before. Typed views, and structured views off 16 bytes, keep a twin of another
description and are still made.

Counting runs at the pool of the boat save, ray tracing on, all threads, per frame (pvc0 before; pvc3 with the copy):
12,300 twins copied, 2,300 made. A raw or structured buffer view's making went from 439 to 388 ns, and its device
part from 214 to 157 ns: about 0.7 ms a frame on all recording threads.

Series pvs and pvt (6 rounds by turns, filmed, `VICTORY_TWIN_COPY=0` against on):
- Pool: 40.2 -> 42.3 fps, higher in all six pairs; p90 low 27.9 -> 31.1.
- Café: 62.8 -> 62.9 fps; 0.5 fps or more lower in 2 pairs of 6.
- Interview: 88.8 -> 88.2 fps; 0.5 fps or more lower in 4 pairs of 6.
- Films alike at the café, the interview, the pool and the boat; no card line.

Series pvr (3 rounds, order reversed: on first, `VICTORY_TWIN_COPY=0` second), 2026-12-16:
- Pool: 43.1 fps on, 43.1 off; p90 low 32.3 on, 32.2 off.
- Café: 63.0 on, 63.1 off. Interview: 88.6 on, 88.5 off.

So the pool's gain in pvs and pvt came from the order: `=0` always ran first, and the first run of a pair often ran
low at the pool. The twin copy removes thread time and shows no fps either way.

Wine test `twins_of_raw_views_are_copied_from_the_view`: the copied twin has the bytes of a twin made, and a typed or
off-16 structured view keeps its creation. It fails with `VICTORY_TWIN_COPY=0`.

vkd3d-proton's handles of heaps the card does not see carry, in their 5 low bits, the log2 of the offset of the
slot's metadata (`d3d12_desc_decode_embedded_resource_va`). The descriptor begins that many bytes below the handle:
18 for the staged heap, 19 for a list cache. Bytes read at the handle itself are partly the next slot's. Tests read
the descriptor below the handle, and its metadata at that offset. This is why
`views_are_made_beside_the_heap_and_copied_in` fails, and why `move_raw`, which reads at the handle, never finds its
view there (it is only used with `VICTORY_TWIN_EXACT=0`).

Tried and taken out: a cache of raw and structured buffer views shared by the recording threads. Its entries held the
pair made and the copy's resource. An entry was served only when the making's own lookup (`shadow::find`, then
`view_home`) gave the same copies again. Counting runs pvc2 (with it) and pvc3 (without), pool:
- A view served took 546 ns, against 388 ns for a making.
- A making kept for the other threads cost about 330 ns more.
- `make_listed` took 20.8 ms a frame on all threads with the cache, 18.0 without.

The proof of a served view is most of a making's cost; the device's part of a making is about 160 ns of 390. The code
is in the history of PR #169.

### Ray-tracing robustness from the watch: instances out of bound or flat, replaced structures kept, TLAS views checked again (`VICTORY_HWRT_INSTANCE_GUARD`, `VICTORY_HWRT_KEEP_REPLACED`, `VICTORY_HWRT_TLAS_RECHECK`, on; issue #165, 2026-12-15)

Three preventive fixes in our ray-tracing runtime (`hwrt.rs`, `descriptor/host.rs`), none in the translator. No fault
of ours is tied to them; they remove ways for a trace to walk into values or memory that are not there.

- `VICTORY_HWRT_INSTANCE_GUARD` (on; `0`: as before). In the instance pass before each TLAS build (`REMAP_HLSL`), an
  instance whose 3x4 transform holds a value that is no number, infinite or past 1e10 (`(bits & 0x7FFFFFFF) >
  0x501502F9`), or whose 3x3 part has no inverse (`|det| < 1e-20`: flattened along an axis or shrunk to a point), gets
  the identity and mask 0. It keeps its place in the array, so instance indices do not move, and keeps its id,
  contribution and structure; no ray meets it. The flags byte keeps its four D3D12 flags (the title can set 0xC0
  there). A decoded quantised vertex position past the same bound becomes a quiet NaN, an inactive triangle. From
  ka1qux/clancy-larp `fda86e86` and `520ef39`, and thehexieoss/soda `8288501d` (port of larp #2004). A Rust twin of
  the rule is tested against the pass run on the card.
- `VICTORY_HWRT_KEEP_REPLACED` (on; `0`: as before). A structure replaced at its title address (a BLAS built again
  with another shape, a refit given a new destination, a TLAS outgrown, a copy over another) is held by the list that
  builds or copies over it until that list is reset. Before, its buffer was retired after the submissions already sent
  or queued only, so a list translated before the replacement but submitted after it, tracing a TLAS built over the
  old BLAS, was not covered. A list dropped without a reset lets it go with the rest of what it kept. From
  iceboerg00/larp-amd PR #1364.
- `VICTORY_HWRT_TLAS_RECHECK` (on; `0`: as before). After a slot is noted as a TLAS view, the buffer it holds is
  compared with the TLAS at its title address now, and the view is made again if the TLAS moved to a new buffer between
  the reading of its address and the noting (a window `refresh_tlas_views` cannot see). From lobomfz/VIctory-xmem PR
  #1239, part 1 only.

Counters, in the TLAS log line (`hwrt: built native DXR TLAS`): `instances_out_of_bound`, `instances_flat`,
`instance_flags_cut`, `vertices_nan`, `kept_replaced_blas`, `kept_replaced_tlas`, `tlas_views_remade`, and `frame`.
Boat save, ray tracing on, 165 s (run rr0-count, about 10,200 frames): 0 out of bound, 226,876 flat instances masked
(most at the pool, about 75 a frame there), 0 flag bytes cut, 0 vertices made NaN, 13,946 BLAS and 5 TLAS kept by the
list that replaced them (about 1.4 a frame), 0 views made again. No card line.

Series rr (3 rounds by turns, filmed, ray tracing on; off = the three switches at `0`):
- pool 40.3 -> 41.7 fps, p90 low 28.8 -> 29.4 (pairs 42.9/43.3, 37.3/41.3, 40.6/40.5);
- café 63.4 -> 63.2, p90 low 53.8 -> 53.7; interview 88.3 -> 88.3;
- slowest 8 s 39.4 -> 40.1 fps, p90 low 28.8 -> 29.1;
- counters on the "on" side alike in every round: 220,000 to 230,000 flat instances masked, 8,400 to 10,700 BLAS
  and 5 TLAS kept, 0 out of bound, 0 flag bytes cut, 0 vertices made NaN, 0 views made again; host structures
  alive at the end 2,247 MB (off) and 2,291 MB (on) on average, the process at most 22.1 to 22.2 GB either way;
- no card line. Films compared side by side at the same moments, the pool (water, reflections, shadows) and the
  shore: nothing missing on the "on" side. The flat instances masked are most likely objects the title hides by
  scaling them to nothing.

On by the rule for changes that act and cost nothing. Not measured: a drive in town, where many more BLAS are built
again.

### The ray guard: t min brought to +0, rays that are infinite or go nowhere not traced (`VICTORY_HWRT_TMIN_CLAMP`, `VICTORY_HWRT_RAY_FINITE`, on; issue #166, 2026-12-15; same picture, fps within the runs' spread)

**What was there.** A lifted ray query's guard (`VICTORY_HWRT_RAY_GUARD`, `crates/victory-shader/src/emit/rayquery.rs`)
traced a ray unless one of its eight values was a NaN or its t min lay past its t max; a lane it refuses traces a ray
of no length against no instance. That left three kinds of ray a host query may not be given: a t min below 0 (D3D12
leaves it undefined; Vulkan's `OpRayQueryInitializeKHR` wants t min and t max at 0 or above), an infinite origin or
direction (Vulkan wants them finite, and Mesa's `radv_acceleration_structure.c` says the box test of our card's
generation can return garbage with infinities), and a direction of zero. Preventive, for the freezes of issue #149:
none of these rays has been seen to cause one.

**Step 0: nothing below us clamps t min.** vkd3d-proton's SPIR-V of two lifted programs (`VKD3D_SHADER_DUMP_PATH`,
`translate --pipelines`, the base build) gives `OpRayQueryInitializeKHR` the t min our DXIL gives `TraceRayInline`,
with nothing between: `%2631 = OpSelect %float %2622 %2587 %float_0` (our guard's own select) in
`CS_RTShadowTrace32HQ`, a constant `%float_0` in `CS_LaserLightShadowRaytracing`. RADV stores it as it comes
(`radv_nir_lower_ray_queries.c`) and accepts a triangle past it.

**Point 1, `VICTORY_HWRT_TMIN_CLAMP`** (on; `0`: t min as it is; after larp 67f33f49d, #3586, ExzoTikStyle, and its
follow-up 3c5225dc3, #4550, cjt42554-crypto). The chain is now a function, `ray_ok`:
- the ordered compare `t max >= t min` stays first, on the two values as they came: it is what refuses a NaN;
- then t min is clamped on its bits: read as an unsigned integer, `+0` up to `+infinity` is 0 up to infinity's
  bits, and everything above (a negative t min, `-0`, a NaN) becomes `+0`. A constant t min at `+0` or above goes as
  it is, with nothing emitted for its clamp (the fast path: 106 of the archive's 404 emitted sites; the other 298
  read their t min from a register);
- then the two ends are compared once more as signed integers, after the clamp: a ray from -5 to -1 passes the first
  compare and must not be traced from 0 to -1. A negative t max is refused, but for `-0`.

It is done on the bits, as larp's follow-up does it (larp's `main` still has that form), for two reasons found
here. A float compare on the card takes a subnormal for 0: with the clamp off, a t max of `-1e-45` passes
`t max >= 0`, and so do two subnormal ends the wrong way round (the test below records both). And Mesa has a rule
that makes a float maximum of a float compare and a select where it holds the sign of zero not to matter
(`nir_opt_algebraic.py`, `bcsel(fge(b, a), b, a)`); a maximum may give `-0` back. (The rule was not seen to fire on
our programs: a caution.) The first compare never refuses a ray the bit test takes, so nothing is lost by keeping it.

**Point 2, `VICTORY_HWRT_RAY_FINITE`** (on; `0`: only a NaN is refused, as before; after ka1qux/clancy-larp
34c733f0). Every coordinate of the origin and of the direction must lie strictly inside ±1e10, by two ordered
compares each, which fail for an infinity and for a NaN alike; and one coordinate of the direction at least must be
past 1e-20 from 0. clancy's other 59 files are its replacement shaders: not ours.

Both are parts of the guard (nothing with `VICTORY_HWRT_RAY_GUARD=0`), read once, and in the shader cache's key
when off. `VICTORY_HWRT_WHY=1` writes one `HWRT-RAY` line per emitted site. `TRANSLATOR_VERSION` 0x4c00_0020.

**Tests.** `the_guards_chain_answers_on_the_card` (Windows; here under Wine on RADV) builds a compute program around
`ray_ok` and runs 36 rays through it for each of the four settings and five kinds of t min (read, and the constants 0,
0.25, -0 and -1): 720 answers, each compared with a model written on the bits.
`a_constant_t_min_in_the_rule_is_told_from_the_others` checks the fast path's test on the host. The whole of
`victory-shader` under Wine with both parts on: 355 passed, 4 ignored, 1 failed (`stub_pipeline_is_created`, which
fails on the base as well: vkd3d-proton takes a container without its hash); in it the archive's 64 lifted programs
validate and compile to pipelines on the card (`lifted_gta6_rt_shaders_compile_to_d3d12_psos`), and
`lifted_gta6_laser_shadow_executes_on_rt_cores` traces its ray and reads the same hit as before (2.04).

**Count** (whole archive, `VICTORY_HWRT=1`, before the version was raised; the base build `e45eabd9bf` over an empty
cache, then this build): 25,694 translated and 195 refused on every side (all "a container without a
vertex, pixel, compute or mesh program"), 405 loops lifted, none skipped, no emit error.
- Both parts on, over the base's cache (the same key): 64 of 25,694 translations come out different, the 64 that
  declare inline ray tracing, and nothing else. Both sides of the 64 pass `dxv`.
- Each part alone, and both off, have keys of their own, so their caches were compared with the base's by content
  (the payloads past the translator's build): point 1 alone changes 61 programs (the three others have sites whose
  two ends are constants, 0 and 10,000: the optimizer folds the whole test away), point 2 alone 64, and with both
  switches at 0 all 25,694 translations are byte for byte the base's.
- `HWRT-RAY` lines: 404 sites emitted, 298 with a t min that is read and 106 with a constant in the rule, for 405
  `HWRT-LIFT` lines (the one of difference was not looked into).
- `dxc -dumpbin` of the smallest changed program (a constant t min) and of one with a read t min: the guard's lines
  alone differ, as written above (point 1: 4 instructions at a constant site, 7 at a read one; point 2: 18 compares
  where there were 6).

**Game** (series `rg`, 2026-12-16; boat save by turns, three rounds, ray tracing on, filmed, each run cut at 165 s;
off = both switches at 0, whose translations are the base's; `cd ~/.local/share/victory-watch && wc/turns.sh rg 3
~/Code/VIctory-7900XTX-v166 "VICTORY_HWRT_TMIN_CLAMP=0 VICTORY_HWRT_RAY_FINITE=0" ""`). The caches were warmed on
both sides first (`scripts/play-1080p.sh --warm`, then with the two switches at 0): 93,837 pipelines each, none
without a host pipeline. Six runs to their end, no error line, no card line. Means of the three rounds:

| scene | off | on |
|---|---|---|
| café | 64.2 fps (p90 low 54.7) | 63.8 (53.8) |
| interview | 89.1 (80.5) | 88.5 (79.8) |
| pool | 42.8 (31.2) | 42.6 (30.7) |
| slowest 8 s | 41.5 (30.0) | 41.9 (30.1) |

By pair the differences go both ways (pool -0.3, +0.4, -0.6 fps; café -1.1, -0.4, +0.3; interview -0.2, -1.4,
-0.1; slowest 8 s -0.3, +1.5, -0.1). On the scenes' means "on" is 0.2 to 0.6 fps under "off", which three pairs do
not tell from the spread between two runs of one side (the pool with both off: 42.0 to 43.6 fps). Other series'
runs came between ours on the card, one at a time. The run logs carry the same warnings on both sides.

Films, off and on side by side at the same instants of the last scenes, the three rounds (the sea and its bridge,
the road, the truck by the shore, the pool at three instants, the yard, the sculpture, the bridge's wall): the
shadows and the water are the same on both sides; nothing that was hit is missed. One run of the off side
(`rg1-off`) has dark blotches on the back of the man at the pool, fixed on his body through the shot: on the
base's own translations, and not a shadow, which would move over him; it looks like the decoration bake's fault
(issue #77: a stain or blotches for a whole run, about one run in four). The five other runs do not have it, nor
do eight runs of another series of that evening.

Since several trees shared the card that night, the first run of a pair often started cold at the pool (2 to 6
fps under its usual 42-43), which favours the side played second. Series `rgb` (three rounds, REVERSED: the guard
on played first, `NO_EARLY=1 wc/turns.sh rgb 3 <tree> "" "VICTORY_HWRT_TMIN_CLAMP=0 VICTORY_HWRT_RAY_FINITE=0"`):
pool 43.9 fps off against 43.0 on (p90 low 33.4 -> 32.3, lower in all three pairs), café 63.4 -> 63.5 (54.2 ->
53.7), interview 88.6 -> 88.6 (80.0 -> 80.2). Over the six pairs of `rg` and `rgb` the guard costs about 0.5 fps at
the pool, 0.3 in the interview, 0.1 in the café.

Point 1 alone (`VICTORY_HWRT_RAY_FINITE=0`) against both off, series `rgc`, `rgd` and `rge` (five whole pairs: in
`rgc1`, `rgd1`, `rgd2` point 1 alone played first, in `rge1`, `rge2` both off first): corrected for the order, the
café -0.5 fps (lower in four pairs of five, in both orders), the interview -0.1, the pool +1.1 with a 2.3 fps edge
for whichever run is second, so the pool does not tell. Point 1 alone costs about what the whole guard costs.
Merged with both parts on at Carlos's word (2026-12-16), for the freezes of #149, at about half a frame a second.
TRANSLATOR_VERSION 0x4c00_0021 with issue #68's handles: against 0x4c00_0026 the 64 lifted programs change,
nothing else, 195 refused as before.

**Not checked:** a ray of the kinds the two parts refuse was not looked for in the game (no counter on the card):
the series shows the cost and the picture, not that such a ray ever comes. The town, a night scene and the boat
itself were not run. `docs/fork-ray-tracing.md` does not name the two switches yet.

### The queue of textures picked by index read from an index by due frame (`VICTORY_TEXQ_INDEX`, on; issue #148, 2026-12-15)

At each texture pass, `HostHeap::texture_slots_due` walked every slot of the queue twice under the textures' lock:
once for the slots due (`all_due`), once for the counts of the frame line (`census`). The queue holds 5,000 slots on
average in the boat save and 14,000-23,000 at the pool and when the world loads (7,700 on average in town, 31,000 at
most). With `VICTORY_TEXQ_INDEX` (on; `0`: the two walks, as before, and no index kept) the queue keeps every slot in
an ordered set by its due frame, kept at each insert, take-out and change, with the census's classes counted as slots
come and go (xmem `00e353f7`, TreXito). Each entry carries what the pass needs of its slot: its write's number, the
frame it was written in and whether it was looked at before (the compact entry of xmem PR #1218, delacor and Tommie
Hansen; a written frame past 31 bits is read from the slot). The pass reads the due front of the set only. The slots
handed out and their order are the same: the order sorts by write number, which is each slot's own. A test compares
the index with a walk of every slot over 4,000 frames of random writes, looks, holds and removals. The switch may be
named in `VICTORY_AB` (then the index is always kept and read in its phases).

`VICTORY_CALL_KINDS=1` (diagnostics build) adds a line every 5 s, "texture queue's due slots per frame": calls, the
lock (with the inbox), the due slots, the census's walk and the order, slots queued and due, the longest call. Boat
save, ray tracing on, per frame on all heaps (counting runs tq0-count with `=0`, tq0-idx on):
- pool (14,000-17,000 slots queued, 370-500 due): 0.80-1.21 ms -> 0.046-0.069 ms;
- the whole run from the world on: 0.325 -> 0.025 ms (lock 0.055 -> 0.006, due slots 0.152 -> 0.010, census
  0.106 -> 0, order 0.012 -> 0.009).

The index's upkeep at each slot write is not timed on its own.

Two series by turns (boat save, filmed, ray tracing on, 3 rounds each, runs cut at 165 s). In `tq` the walk (`=0`)
played first in each pair, and the first run of a pair often started on cold caches that evening (several trees
sharing the card), so its pool fell to 37-40 fps; `tqb` played the index first:
- `tq`: pool walk 37.4 / 38.0 / 43.5, index 43.2 / 43.6 / 42.1 fps; café 63.2 / 63.7 / 64.1 against 63.6 / 63.2 / 62.9;
  interview 88.6 / 88.8 / 89.2 against 89.3 / 88.8 / 88.8;
- `tqb`: pool 42.8 -> 42.8 fps (p90 low 32.0 -> 32.1), café 63.6 -> 63.6, interview 88.6 -> 88.5, slowest 8 s 41.9
  -> 41.9 (walk -> index).

No fps lost, no card line, the films alike at the same moments of the café, the interview and the pool. The pool is
held by the card, so the thread time removed (about 1 ms a frame there) does not show as fps; on by the rule. In town
the queue reaches 7,700 slots on average and 31,000 at most: not driven yet.

### Immediate sampler handles made once in the entry block (`VICTORY_SAMPLER_ONCE`, on; issue #68, 2026-12-16)

A sampler the console gives as an immediate constant (four words in the program, not a heap entry) is bound as
`s<n>` in its own space. `Shader::sampler_handle` (`emit/shader.rs`) used to make its handle anew at every sample,
in the sample's block: one `createHandleFromBinding` and one `annotateHandle` each time. With
`VICTORY_SAMPLER_ONCE` (on; `0`: as before, and in the shader cache's key) the handle is made once in the entry
block for each (slot, comparison) and reused by every sample of the program, as the root views' handles already
are. Port of tyr0nsur/Darner d776246a (Jesper-Andersson), itself Paliton's PR #438 on the NVIDIA line, with its
unit test (`sampler_tests`). `TRANSLATOR_VERSION` 0x4c00_0026.

Whole archive (`VICTORY_HWRT=1`, counted on 0x4c00_0016 over the base's cache): 7,867 of 25,694 translations
change, the 195 refusals stay the same, no new one.

Series sa (3 rounds by turns at the boat save, filmed, ray tracing on, after a `--warm` of each side). **The
labels are reversed**: `saN-off` is the switch on, played first in each pair (the first run of a pair started
cold while other series shared the card), `saN-on` is `VICTORY_SAMPLER_ONCE=0`. From `=0` to on, means of the
three rounds:
- pool 43.2 -> 43.2 fps, p90 low 32.3 -> 32.7;
- café 63.3 -> 63.6 fps, interview 88.8 -> 88.8;
- slowest 8 s 41.9 -> 42.2 fps.

Films alike at the same instants (café, interview, pool; sa3 pair frame for frame), no card line. RADV's compiler most likely merged the repeated handles already, so the card runs about the same
code either way; on by the rule for a change that may help elsewhere and costs nothing here.

#### The hair's colour tables read when their copy is recorded (`VICTORY_HAIR_TABLES`, on)

Issue #66, after iceboerg00/larp-amd PR #1322 (its three commits: a847980d7, 1b679c163, 0785aff8d), itself after
larpcity/larp #3450. The title keeps the colours of the hair on screen in two small textures, a row for each, and
copies both whole from a buffer every frame. A copy out of title memory into a texture goes through an upload buffer
filled at the list's submission (`copy_texture_region`, `HostList::defer_fill_buffer`). By then the title can have
the next frame's rows in that buffer, and a hair whose entry still named its old row took another's colour for a
frame: hair, wigs and beards, most at a 30 fps cap (larp's #3450 and #4295).

The hair resolve (`CS_ResolveToGBufferTiled_0` to `_7`, eight programs known by their hash) names the two textures in
its first descriptor table, at bytes 31*32 and 32*32. Each of its dispatches, direct or indirect, notes them
(`crate::hairtables`). A buffer-to-texture copy into either is then read when it is recorded (`HostList::fill_now`);
with written-down lists (`VICTORY_THIN=1`) that is when our thread translates the call, still ahead of the
submission. Every other copy is as before. Two differences from larp:
- a copy whose list already holds a step that writes any of its source (a buffer copy, a copy at its place, shader
  writes, or title memory copied on the CPU) is left to the submission, as before, and counted apart;
- larp forgets a released texture at the resource's drop. Here each noted table keeps the serial of its host copy,
  and a copy counts as one into a table only if its destination still has that host copy. A texture made later at
  the same address is copied as any other.

`VICTORY_HAIR_TABLES=0` reads them at the submission as before (A/B-able with `VICTORY_AB` in diagnostics builds).
The log says when the first resolve names the tables, then at each power of two how many copies were read when
recorded and how many were left to the submission. No shader change, no new setting in the cache key.

Counted (boat save, ray tracing on): about 2 copies into the tables a frame, all read when recorded (16,384 by
165 s; none left to the submission), and 8 resolves a frame noting them.

Eye runs, the interview at a 30 fps cap (`VICTORY_FRAME_INTERVAL_MS=33.333`), filmed, one setting per run: ht0,
ht0b and ht0d, each on and `=0`. Read frame by frame (one-frame colour flashes counted by `hair-flash.py`, then the
worst looked at): 34 candidates on and 37 with `=0`, at the same cuts and motions, and no hair colour that jumps on
either side; the one-frame flicker of larp's #3450 did not show here. One fault did: in ht0 with `=0` the social
worker's face is white in every shot of the interview, the whole scene through; on in ht0, and in the five other
runs (ht0b and ht0d with `=0`, the three on), her skin is right, as in the six runs of the series. Seen once in six
runs with `=0` and never on: not enough to say the switch fixes it, worth watching.

Series ht (3 rounds by turns, filmed, ray tracing on), played in reverse because the series of other branches shared
the card and the first run of each pair started cold: `htN-off` is the switch on, played first, `htN-on` is
`VICTORY_HAIR_TABLES=0`. From `=0` to on, means of the three rounds:
- pool 41.6 -> 40.5 fps, p90 low 30.4 -> 28.4 (by round 40.2 -> 42.5, 42.2 -> 36.9, 42.5 -> 42.2: the median is
  42.2 on both sides, and the 36.9 is ht2-off, the first and cold run of its pair);
- café 63.9 -> 63.9 fps, p90 low 54.6 -> 54.8; interview 88.7 -> 88.9 fps, p90 low 80.2 -> 80.5;
- slowest 8 s 39.5 -> 39.4 fps.

No card line in these runs. Two small reads a frame cost nothing measurable; on by the rule for a change
that acts (the counter moves) and costs nothing here.

### Log counters of buffer view makings on each thread's line (`VICTORY_THREAD_VIEW_COUNTS`, on; issue #148, 2026-12-16)

Two counters are read only by log lines: the raw twins made (`TWINS`, the frame line) and the buffer views given a
margin (`VIEW_MARGINS`, the heap line). Every recording thread added to the same atomics, about 24,000 and 17,500
times a frame at the pool. Counting run pva1 (`VICTORY_CALL_KINDS=1`, each add timed by TSC) found one add on these
shared lines took about 200 cycles, a fifth of them 400 to 1,600 while the line came from another core. One add on a
line of the thread's own took 13.

With the switch on, each thread adds in a bank of its own, 128 bytes with 64 banks taken in turn, and the readers sum
the banks and the shared atomics. The lines say the same numbers both ways. `VICTORY_THREAD_VIEW_COUNTS=0` adds to
the shared atomics, as before. In counting run pva2, the adds took 167 and 102 cycles where pva1 took 265 and 229,
timer included: about 1 ms a frame less on all threads at the pool. Wine test `thread_counts_sum_to_the_shared_count`
checks that 70 threads' adds sum to what one atomic counts.

Nine pairs, filmed, ray tracing on: series pvu (3 rounds by turns, on first), pvm1 and pvn (`=0` first), then pvp
(3 rounds, `=0` first, so that a cold first run would weigh against `=0`):

| pair | pool on / `=0` | pool p90 low on / `=0` | note |
|---|---|---|---|
| pvu1 | 42.5 / 43.6 | 32.0 / 32.3 | |
| pvu2 | 43.2 / 43.5 | 32.5 / 32.0 | |
| pvu3 | 42.4 / 43.2 | 30.8 / 32.0 | |
| pvm1 | 43.5 / 43.6 | 31.0 / 33.2 | |
| pvn1 | 43.4 / 35.9 | 32.0 / 21.5 | `=0` cold: first run after 1 h 40 idle and the card's reset |
| pvn2 | 38.4 / 42.3 | 25.6 / 31.2 | on ran after a 420 s gap |
| pvp1 | 43.3 / 43.3 | 32.5 / 32.4 | |
| pvp2 | 39.0 / 43.9 | 27.5 / 33.4 | on ran after a 131 s gap, another tree's build ended 20 s before; frames of 100 to 180 ms at 148-154 s, the median frame the same |
| pvp3 | 43.1 / 42.5 | 30.9 / 29.6 | |

- Pool over the nine pairs: median 43.1 on, 43.3 `=0`; mean 42.1 and 42.4; p90 low median 31.0 and 32.0, mean 30.5
  and 30.8. On is lower in 6 pairs of 9, in 1 of 3 in pvp.
- Café and interview move up to 1.1 fps either way between the two slots of a pair, with no side: on minus `=0`
  averages +0.1 fps at the café and 0.0 at the interview over the nine pairs.
- On by the rule set before pvp: the pool not 0.5 fps or more lower in the median of the nine pairs, and pvp not
  lower in its three pairs. The two runs that lost 4 to 5 fps both had the switch on and both came after a long gap.
- No card line.

### Float arithmetic written with the `fast` flags on AMD cards (`VICTORY_FAST_FP`, on; issue #67, 2026-12-16)

The translator wrote a program's float adds, subtracts, multiplies and divisions without fast-math flags. For each
such instruction vkd3d-proton's dxil-spirv adds the `NoContraction` decoration (1,600,921 of the 1,601,209 float
binary operations of the 1,423 SPIR-V modules a real run dumped; the rest are dxil-spirv's own `1/w`), Mesa reads the
decoration as exact, and ACO then fuses no multiply with the add or subtract after it, and NIR reorders and
simplifies nothing.

With `VICTORY_FAST_FP` (on, on a host whose shaders run on AMD RDNA hardware; `0`: no flags, as before, told apart
in the shader cache's key) f32 adds, subtracts and multiplies are written with LLVM's `fast` flags, as DXC writes
them. Port of vodka's `FAST_FP` pass by way of iceboerg00/larp-amd PR #1386, which made it the default on AMD cards
(`Module::strict_fp_insts` and `Module::fast_fp_insts` in `emit/bitcode.rs`, set in `Shader::finish`). Left exact:
- everything the position, the layer and viewport indices, the depth and (ours only) the clip and cull distances
  are computed from, through thread-group memory too;
- everything a test for no number reads (`fcmp ord`/`uno`, `isSpecialFloat`);
- every division, and the add, subtract or multiply of what may be an infinity or no number (a division's result, an
  exponential, a logarithm, a reciprocal square root, such a constant);
- negations (`-0.0 - x`).

**The picture is not exact by construction**: the last bit of a sum can differ from the console's, and Mesa may
simplify what it could not before.

The other half of PR #1386 is not taken: it writes the legacy product (`0 x anything = 0`) as a bare multiply on AMD
cards, which saves a compare and a select on Windows. Under RADV the guarded form is one instruction already
(`v_mul_dx9_zero_f32`), so a bare product would save nothing and would lose the `+0` of a zero factor (`0 x inf`, and
`-3 x 0 = -0`; larp `236f4d10`). `legacy_mul` (`emit/lower.rs`) is unchanged.

What the card's compiler makes of five hot programs of the boat save (`RADV_DEBUG=shaderstats`, the SPIR-V
vkd3d-proton made and ACO's disassembly; base linux-wine ceba596298 against the pass on it; with `=0` the DXIL given
to vkd3d-proton is the base's byte for byte):

| program | `NoContraction` | fused multiply-adds | operations | RADV "Instructions" | latency |
| --- | --- | --- | --- | --- | --- |
| `8bbcbda6` compute, scattering gather | 941 -> 179 | 411 -> 445 | 4,572 -> 4,547 | 4,136 -> 4,140 | 60,474 -> 60,261 |
| `43e24028` pixel, deferred textured | 261 -> 62 | 41 -> 45 | 805 -> 793 | 805 -> 793 | 2,306 -> 2,300 |
| `2dc364df` compute, final gather | 473 -> 155 | 451 -> 455 | 3,763 -> 3,752 | 3,398 -> 3,395 | 10,322 -> 10,235 |
| `456f02b5` pixel, composite | 110 -> 19 | 35 -> 35 | 387 -> 387 | 387 -> 387 | 1,012 -> 1,011 |
| `92b4790e` compute, shallow water | 66 -> 20 | 10 -> 28 | 389 -> 386 | 370 -> 378 | 4,152 -> 4,152 |

("Operations" counts both halves of a dual instruction; RADV's "Instructions" counts a dual one once, and a fused
legacy multiply-add cannot be half of one, hence the two programs where it rises.) The legacy products stay legacy
products, alone or fused (`v_fma_dx9_zero_f32`). So the change acts, by 0 to 1.5 % of these programs' instructions.

Whole archive (`VICTORY_HWRT=1`), counted twice over the base's cache, each time before the number was raised: on
0x4c00_0026 against linux-wine ceba596298, then on 0x4c00_0021 against linux-wine afc87cd9c2, once issue #166's
guard had come in. Both times 22,399 of 25,694 translations change, the 195 refusals stay the same, no new one, no
emit error. `TRANSLATOR_VERSION` 0x4c00_0024 (0x4c00_0023 on the branch before that merge: the series and the first
four runs for the eye below ran on 0x4c00_0023).

Series ff (3 rounds by turns at the boat save, filmed, ray tracing on, runs cut at 165 s, after a `--warm` of each
side: 93,837 pipelines made each time, none without a host pipeline). **The labels are reversed**: `ffN-off` is the
switch on, played first in each pair (the first run of a pair starts colder while other series share the card),
`ffN-on` is `VICTORY_FAST_FP=0`. From `=0` to on:
- pool 42.8 / 42.7 / 43.1 -> 43.7 / 43.8 / 44.1 fps (means 42.9 -> 43.9), p90 low 31.9 / 30.0 / 31.1 -> 32.6 /
  33.2 / 32.7 (31.0 -> 32.8);
- café 63.2 / 62.3 / 62.9 -> 63.6 / 62.7 / 62.3 fps (62.8 -> 62.9), p90 low 53.2 -> 53.3;
- interview 89.1 / 88.2 / 87.9 -> 88.5 / 88.5 / 88.4 fps (88.4 -> 88.5), p90 low 79.8 -> 79.7;
- slowest 8 s 42.2 / 37.9 / 40.7 -> 42.7 / 39.6 / 43.1 fps (40.3 -> 41.8), p90 low 29.0 -> 31.4.

No fps lost; the pool is ahead in each of the three rounds with the switch played first. No round was played in
the straight order, so an effect of the place in the pair is not ruled out. No card line.

What the films show, read frame by frame (this is not Carlos's eye, and the switch stays on only if he sees no
difference on skin and water):
- sheets of the six films of the series (`~/Games/victory-logs/film-ff1-off.mkv` to `film-ff3-on.mkv`): café,
  interview, pool, alligator and whale look alike with and without the flags; no black or coloured square;
- frames of the six films at the same instants of the interview (lined up on a shot change, then on the instant
  within 6 frames): the mean difference of levels between one run with the flags and each of the three without is
  1.1 to 2.0 at film seconds 80, 95 and 103, and between that run and the two others with the flags 1.1 to 1.8,
  the same. Lined up on the shot change alone the runs without the flags sit 1 to 3 frames off, which reads as 2.4
  to 5.0 where the face moves: compare frames of two films only once the instant is matched;
- at the pool (film seconds 126 to 129 of the series) two runs differ by 5 to 13 whatever their settings (people
  walk), so the numbers say nothing there; side by side the walkers' skin and the water at the frame's edge look
  alike.

Runs for the eye, one setting each, films in `~/Games/victory-logs/`:
- `film-ffi-fast.mkv` (flags) and `film-ffi-exact.mkv` (`=0`): the boat save to 135 s at 30 frames a second
  (`VICTORY_FRAME_INTERVAL_MS=33.333`), faces of the interview at film seconds 44 to 103. At the same instants the
  two differ by 0.9 to 2.0 (at 103 s they are in two different shots);
- `film-ffw-fast.mkv` and `film-ffw-exact.mkv`: the "water" place of `rt-run.sh`, 130 s. **They show no water**:
  the character stands in a street beside cars for the whole film; only the loading view shows the sea, from far;
- `film-ffe-on.mkv`: the boat save to 165 s on the merged tree (0x4c00_0024, flags on, after a `--warm`). The pool
  is on screen from film second 125 to 129 (run seconds 150 to 154: a film starts 25 s into its run), its water at
  the right edge and in the bottom right corner; the sea under the bridge is at film seconds 117 and 118. That one
  run: café 63.3 fps, interview 88.5, pool 41.6 (p90 low 30.6; median frame 22.2 ms and one frame of 141 ms,
  against a median of 20.3 to 21.7 ms and no frame over 90 ms in the six runs of the series). That is under both
  sides of the series, on another base (issue #166's guard and issue #148's counters came in with the merge) and
  alone: the flags and the base are not told apart there.

Not checked: a round in the straight order (the flags' side played second); the pair with and without the flags on
the merged tree (0x4c00_0024 ran once, above, and its pool is 1.3 fps under the series' `=0`); water seen from
close with and without the flags (shore, sea from a boat); a town drive. The GPU test
`fast_float_flags_let_the_host_fuse_a_multiply_and_an_add` passes but printed "0 of 729 sums came out fused" on
this card: it shows the flags do no harm there, not that a fuse happens (the table above shows the fuses, on real
programs). larp `236f4d10`'s stricter rule for the bare legacy product is not ported: there is no bare product here
to apply it to.

### Black sand on beaches and banks: the indirect records clamped again (`VICTORY_UNCLAMPED=0` in `scripts/play-1080p.sh`; issue #115, 2026-12-16)

**What showed.** On beaches and banks in nature (never in town), large black patches on the wet
sand between the plants and the sea, rising up the bank where there is no water. An old fault:
it was there before the day's merges, with ray tracing off, at any detail setting.

**What the frame held** (F9 of run 1502, `cap-run1502-i115-plage/frame-3135`, read without
running the game). On the black, the depth target (`0x2ef0700`, 1129x635, reversed depth, the
test GREATER_EQUAL) holds a smooth ground, and every G-buffer target is 0. The depth pre-pass
(`MS_VS_Transform_PositionOnly_bda55aba`: `3ce73e45a9c34935`, `228150849658be29`,
`5e0541f501b3a036`) draws the terrain in series of 22, 7, 3 and 2 draws, the very series of the
tessellated terrain's colour draws (`MST_DS_TerrainTransform_81e6aabb`: `56a84ca73fca9a9c`,
`795eb95b2e490311`, `b9ed861b05394e93`, `1fa95eef5c15717d`). The stencil left at the frame's end
says which drew: 0 (the pre-pass's) on 169,826 texels, 4 (the tessellated terrain's) on 2,317,
for about 220,000 black texels. The tessellated terrain drew almost nowhere. That is why
skipping it (run 1487) or the other terrain (run 1488) changed nothing: it already failed.

**Cause.** The terrain tessellation's compute pass (`CalcChunkOffsets`) writes its mesh dispatch
records as `(x, 0, 0)`: a console mesh dispatch has one dimension. On the host the same 12
bytes are the three counts of `DispatchMesh`, `x * 0 * 0` groups. `VICTORY_MESH_ONE_DIM` (issue
#55, 2026-11-30, after ReTerryDavis/ReVIctory `f1654756`) runs such a record as `(x, 1, 1)`, but
only in the argument clamp's shader. Since 2026-12-06 `scripts/play-1080p.sh` sets
`VICTORY_UNCLAMPED=1` (issue #111): the executions read the title's own records, the clamp never
runs, and the beaches' sand went black again.

**Change.** `scripts/play-1080p.sh` sets `VICTORY_UNCLAMPED=0`. Nothing in the program changes,
and `VICTORY_UNCLAMPED=1` still reads the title's own records.

**Run.** Run 1506 (2026-12-16, the build of the v115u worktree at `44fc0add37` plus
diagnostics; the road save of run 1487; Carlos walked to the bank by hand): the log has 250
batched clamp passes a frame and no unclamped waits. Carlos: "c'est fixé, le sable n'est plus
noir" (F9 `cap-run1506-i115-clamped/frame-2823`). No card fault.

**Cost and what is not checked.** The clamp's passes cost what issue #111 measured for them:
the car park 55.0 -> 53.3 fps by turns (run 944). Not measured again today. The other side of
#111's trade comes back too: a record that asks for more than the card can run is bounded again.
What the earlier "ruled out" runs said holds only for the runs that faced the bank: runs 1489 to
1491 (the pre-pass skipped, the states) showed the road, not the beach, and prove nothing either
way.

**Next.** gamingwithhomie/larp fixes the record where it is written: in `CalcChunkOffsets`
(program `792af18f4ca4c474`), the two moves of 0 into v5 and v6 at 0x1c4 and 0x1c8 become moves
of 1, so the record is `(x, 1, 1)` with or without a clamp (`crates/larp-shader/src/emit/by_hash/code.rs`,
in their initial import `85b5b41a9`). Our translator has no rewrite of a title program's
instruction words by its hash yet. With such a rewrite, `VICTORY_UNCLAMPED=1` could come back
with the sand drawn. It needs one more walk to the bank to check it.

### The tessellated terrain's mesh records written (x, 1, 1) by their own program (`VICTORY_MESH_RECORD_AT_SOURCE`, on; `VICTORY_UNCLAMPED=1` back in `scripts/play-1080p.sh`; issue #115, 2026-12-16)

The section above fixed the black sand by clamping again, which costs the clamp passes. This one
fixes the record where it is written, after gamingwithhomie/larp (their `by_hash::CODE`, in
their initial import 85b5b41a9), so the records can be read unclamped again.

**Mechanism.** `victory_shader::emit::by_code` (new): stretches of single programs' console code
replaced before they are decoded, keyed by the code's length and FNV-1a (the bytes as stored).
`NativeProgram::patched_code`, which every translation path builds its program from, applies
the rules; what follows treats the program like any other. Each rule has its switch (`=0`: the
code as the title has it), in the shader cache's key. `victory shader-info --disasm` now lists
each program's code length and FNV-1a, the key of a rule. TRANSLATOR_VERSION 0x4c00_0028
(0x4c00_0025 to 0x4c00_0027 were given to other branches).

**The one rule.** `meshlet_tessellation:CS_CalcChunkOffsets_bef0f0d3` (792af18f4ca4c474, 768
bytes, FNV-1a 0x89a2528db86659d0 in our dump, the key larp gives): its store at 0x24c writes
v[4:7] = (the groups of the three chunk sizes summed, 0, 0, 0), the record of the tessellated
terrain's mesh draws. The two moves of 0 into v5 and v6 at 0x1c4 and 0x1c8 become moves of 1,
so the record is (x, 1, 1). The listing (`listings-i115/792af18f4ca4c474.txt`) shows the same
words at the same offsets as larp's reading, and no read of v5 or v6 between them and the store
(the stores at 0x230-0x240 take v[14:17], v[0:3] and v[10:13]).

**Run 1507** (2026-12-16, v115u diag build with the rule, `VICTORY_UNCLAMPED=1`, the road save
of run 1487, Carlos walking to the bank by hand): the log has the program's code replaced, and
230 waits a frame in place of clamp passes, no pass. Carlos on the beach: "tout est ok"; the
frame at 8192 (`cap-run1507-i115-atsource/frame-8192.png`) shows the bank's sand drawn. No card
fault. (In that run the log line said "code replaced" for 16 programs translated at the same
time on other threads: it read a counter they shared. Only 792af18f4ca4c474 has a rule. The line
now asks the rule of the translated program itself.)

**Default.** `scripts/play-1080p.sh` sets `VICTORY_UNCLAMPED=1` again: what issue #111 measured
for it (car park 53.3 -> 55.0 fps, run 944) comes back with the sand drawn. Not measured again
today; the first launch translates the title's programs again.

### The wait for new card memory's mapping off by default (`VICTORY_WAIT_RESIDENT`, off; `=1`: on as before; issue #148, 2026-12-16)

New memory was made not resident, made resident and waited for until the card had mapped it, before anything could
name it: the safety after the device losses of 2026-11-25 (a slot of the descriptor heaps showing a texture in a block
made that tenth of a second, read by a list already on the card). It is now off by default at the maintainer's word;
`VICTORY_WAIT_RESIDENT=1` brings it back.

What it cost (MEASURED): on the boat save with the system RADV (`VICTORY_RADV_KEEP_CHUNKS=0`) 8.0 to 8.4 s of waiting a
165 s run, 1.3 to 1.4 s of it at the pool; in runs with `VICTORY_CARD_MARKS=1`, 9 to 21 s, and one run (cz5-us) whose
pool fell to 14 fps behind single waits of up to a second. Who waits at the pool (`VICTORY_MAP_WHO`, wr3-who, 2,632
waits, 2.17 s): copies of title memory (`shadow.rs` exact views 775 ms, windows 559, buffer copies 445, their card
sides 221) and hash buffers (83; at the cafe they lead, 1.3 of 3.2 s).

Series `wn` (boat save, ray tracing on, 165 s, unfilmed, orders balanced, main checkout diag aa547ca51a; MEASURED,
`agents/wr/series-wn.sh`): ten runs, five with the wait off, no card fault, no amdgpu line.

| driver | scene | wait on | wait off |
| --- | --- | --- | --- |
| system RADV, 3 pairs | pool 147-157 s | 49.5 fps (p90 low 34.7) | 50.6 (35.1), higher in every pair |
| system RADV, 3 pairs | cafe 37-66 s | 67.3 (57.8) | 67.4 (58.1) |
| patched RADV, 2 pairs | pool | 50.9 (35.5) | 47.9 (34.2); without the cold first run wn4-nores 51.3 |
| patched RADV, 2 pairs | cafe | 67.9 (58.2) | 68.2 (59.1) |

The wait runs on our copy and list threads, off the frame's critical path, so taking it out frees little.

**The hazard is still in the code** (READ IN CODE, `descriptor/host.rs` `view_home` and `show_new_later`): copies of
title memory can be shown through descriptor slots that lists already on the card read by index, and only texture
slots are held back until their block is mapped. A lost device with the wait off is to be retried with `=1` first.

Tried and parked: buffers placed in 64 MiB heaps made and mapped ahead by a thread of ours (branch `wait-ahead`,
`VICTORY_MAP_AHEAD`): the waits went, but the cafe fell 67.4 -> 47.5 fps with the card 97-99 % busy (one run, cause
not found). larp makes these copies committed with no residency call and no wait (`larp-gpu` `host.rs`
`shared_buffer`; `made.rs`: under vkd3d-proton they are pieces of larger Vulkan allocations).

Not checked: the town, films of the picture with the wait off, more pairs on the patched driver.

### The title's quad sample mask honoured: the levels-of-detail cross-fade's checkerboard (`VICTORY_QUAD_MASK`, on; issue #148, 2026-12-16)

The title fades from one level of detail to the next by drawing both levels, each under a quad sample mask (newer
lists' slot 142, vt+0x470, a `u64`): sixteen bits of sample enables for each pixel of a 2 x 2 quad, from the low bits
up the pixels at (x even, y even), (x odd, y even), (x even, y odd) and (x odd, y odd) of the window (larp's
inference from the hardware's layout, not read in code), in place of the pipeline's sample mask until the next
pipeline set. The two levels' masks are complementary (counted with `VICTORY_QUAD_MASK_COUNT=1`, runs qm1-qm3: about
130 such draws a frame at the pool, 18 at the cafe, in pairs 0x6/0x9, 0x2/0xd, 0x7/0x8, 0x4/0xb by pixel). This
layer drew every one of them whole: both levels on every pixel, a checkerboard where they disagree.

Ported from larp (iceboerg00/larp-amd's `larp-gpu` `draw.rs`, `pipeline.rs`, `pipeline/make.rs` and `larp-shader`
`emit`; README Credits), by hand:

- The draw state keeps the mask until the next pipeline set (`draw::quad_mask`, `State::set_quad_mask`) and classes
  it against the host pipeline's sample count and sample mask: whole (every pixel as the pipeline has it), or the
  pixels it enables and whether one has some of its samples but not all (drawn as all of them).
- A draw that leaves out pixels is drawn with its pipeline's **quad mask variant**
  (`pipeline::quad_pipeline`): the pixel program translated again with a kill at its entry of the pixels whose bit
  of a user dword of ours (`victory_shader::emit::USER_QUAD_MASK`, 0x107) is clear, the position declared if the
  program reads none, early depth off (a killed pixel must not write depth); the sample mask all enabled. A pipeline
  with no pixel stage (the mesh-only `4c8d9b5bcc24f746`) is given one that reads the first stage's position, kills,
  and writes no colour (its targets' write masks 0). The variant's translation has its own cache entry
  (`shader-quad-mask.dxil`); the plain translation is unchanged. Variants are queued on first use and **never
  waited for**: until made, the draw is drawn whole, as before (counted).
- A draw whose mask enables no pixel and whose first stage stores nothing (buffers or textures) is not recorded:
  neither drawn nor dropped.
- The mask's method is written down by the thin lists and honoured in every build.

`VICTORY_QUAD_MASK=0`: the mask is not kept, every draw drawn whole, as before. `VICTORY_QUAD_MASK_COUNT=1`
(diagnostics builds): one line per log period with the masks set, the draws by the pixels they enable, how many were
drawn with the variant, drawn whole, partial or not recorded, and since the start the variants translated and the
variant pipelines made (with a pixel stage made) or refused. `VICTORY_QUAD_MASK_ALL=1` (`victory shaders`): every
pixel program's variant translated into the cache too, its failures listed with the others.

Archive count (MEASURED, `agents/qm/count.out` and `count-variants.out`, `agent-count.sh`, ray tracing on, counted on
0x4c00_0028 before the bump to 0x4c00_0029): the branch translates the 25,694 shaders of `shaders.rpf` again over
linux-wine's cache with 0 different, 195 refused as before (containers without a program), 0 emit errors; with
`VICTORY_QUAD_MASK_ALL=1` the 12,056 pixel programs' variants all translate (0 refused); 40 of them, drawn at random,
validate with `dxv` and kill by the dword.

Tests (`victory-shader` `emit::quad_mask_tests`, `victory-gpu` `draw::quad_mask::tests` and
`shader_cache::tests::the_quad_mask_variant_has_an_entry_of_its_own`): the variant's DXIL reads the dword and the
position and discards (dxil.dll validates it); on the card, through vkd3d-proton under Wine, a mesh triangle over a
16 x 16 target with ten bit sets writes exactly the pixels of the set bits, on the hardware adapter and WARP; the made
pixel stage makes a mesh pipeline; the state holds the mask until a pipeline set and classes anew after a second
mask. With the kill taken out the card test fails (192 texels too many for bit 0x1).

In the game (MEASURED, worktree diag 37fa2acd07, boat save, ray tracing on, no card fault and no amdgpu line in any of
the 9 runs below): run qa1-cnt (system RADV, `VICTORY_QUAD_MASK_COUNT=1`, unfilmed): 87 pixel programs' variants
translated, 126 variant pipelines made (2 given a pixel stage), 0 refused; of the masked draws, summed by frame over the
run, 99.3 % drawn with the variant and 0.7 % whole while variants were being made, none partial or skipped; 167 masked
draws a frame at the pool. Eye films `film-qe1-off.mkv` (`=0`) and `film-qe1-on.mkv` (default), patched RADV, for the
maintainer's eye; each log says `honoured false` or `honoured true`. The maintainer's eye accepted the default's picture
on `film-qe1-on.mkv` against `film-qe1-off.mkv` (2026-12-16). Every build says once at the host's start whether the
mask is honoured (`quad sample mask: honoured` or `not honoured`), the line that tells an arm of this switch.

Series qb by turns (patched RADV, 165 s, filmed for the scene cuts, orders balanced: on/off, off/on, on/off; the
"off" arms made no variant, the "on" arms 82 to 85: MEASURED, `agents/qm/run-series.out`):

| scene | `VICTORY_QUAD_MASK=0` | default | pairs (on - off) |
| --- | --- | --- | --- |
| cafe | 64.1 fps (p90 low 55.7) | 64.7 (56.0) | +1.7, +0.2, -0.3 |
| interview | 88.7 (72.4) | 88.7 (73.0) | +0.5, -0.5, 0.0 |
| pool | 42.6 (31.2) | 43.2 (32.8) | +0.4, -0.7, +2.0 |

No fps lost; the differences are within the runs' spread.

Not checked: a scene in town; the variants on
the system RADV over more than one run; the pipeline count on the picture while variants are made at a first launch
on the new version.

### Four small robustness fixes from clancy-larp (issue #179, 2026-12-17)

Read against ours from the watch's 2026-12-16 pass and ported by hand from ka1qux/clancy-larp (no common history;
README Credits). Their later commits on the same files (to `main`) were read: none changes the parts taken. One commit
per point.

**1. A DirectStorage read that panics ends as `E_FAIL`** (no switch: robustness only; from `424ce1bc`). Symptom
(READ IN CODE, not seen here): `work` (`crates/victory-hle/src/modules/dstorage.rs`) called `execute` with no
`catch_unwind`, so a panic inside a request ended its worker thread before `Lanes::finish`; the request stayed
`running` for good, its status entry and every later one of its queue were never written, the title waited on them
forever, and `close_lane` waited too. Now `execute_caught` runs it under `catch_unwind`: the request ends with
`E_FAIL` (0x80004005), its lane finishes, the worker takes the next one. The first panic is logged at ERROR with its
message (`dstorage: a request panicked`), later ones at each power of two (`panicked = n`). Only the panic part of
`424ce1bc` is taken: its retries of reads short of resources are left out, our `read_into` already tries failed
reads again. Test `dstorage::tests::a_request_that_panics_fails_and_the_workers_go_on`: 2 x workers + 1 requests that
panic (a test-only tag), then a read, each batch behind a status entry: the first entry ends `E_FAIL`, the second
`S_OK` with the right bytes. Without the fix the test fails (the status never completes).

**2. Crash reports written in one piece** (no switch: robustness only; from `98dbb10a`, clancy-larp #987). Symptom
(READ IN CODE, not seen here): `append_to_log` (`crates/victory-loader/src/crash.rs`) wrote each report with
`write!` on the file, which writes the format's pieces one by one; two threads failing at once (a panic and an
unhandled exception, or two panics) could interleave their pieces in the crash log. Now the report is formatted into
one `String` and written with a single `write_all` on a file opened for appending (`append_report`). That alone was
not enough under Wine: the test below still found two reports mixed (MEASURED, one test run) with one write each, two
handles appending at once; so this process's reports are also written one at a time, under a lock (an adaptation of
ours, not in clancy-larp). Test
`crash::tests::reports_written_at_once_stay_whole`: two threads append 300 reports of 2,000 bytes each at once; every
header is followed by its own whole text, 600 reports in all.

**3. A depth clear of no plane is left out and counted** (no switch: see the count below; from `d82cc405`, its one
part we lacked). `clear_dsv` (`crates/victory-gpu/src/list.rs`) passed `flags & 3` to the host's
`ClearDepthStencilView` even when it was 0, a clear of neither depth nor stencil that D3D12 calls invalid; it also
moved the texture to the depth-write state and made a view for it. Now, after `kind!` and before any state change, a
clear with `flags & 3 == 0` returns and adds to `EMPTY_DEPTH_CLEARS`, printed on the periodic counters line ("depth
clears of no plane left out: N"). The rest of `d82cc405` was already ours (self-copies, query and indirect bounds).
Test `list::tests::an_empty_depth_clear_is_counted_and_left_out`: flags 0 and 4 are counted, 1, 2 and 3 are not
(with no list they stop there, so no device is needed).

**4. A sampler's border colour clamped to 0..1** (from `d6e5fa8b`, its one part we lacked: address modes, finite
level bounds, the clamped bias and comparison only for comparison samplers were already ours). `Fields::host`
(`crates/victory-gpu/src/sampler.rs`) passed the console description's border colour (words 17-20) as it came; the
host takes components from 0 to 1. Now `border_color` clamps each to 0..1, a NaN giving 0, and says the first border
it changes once at INFO (`samplers: a border colour outside 0..1 brought into it`). Test
`sampler::tests::border_colours_are_clamped_to_what_the_host_takes`: (2, -1, NaN, 0.5) comes out (1, 0, 0, 0.5), a
border within 0..1 as given.

**Tests and the run.** Each new test was run under Wine in the tests' own prefix with its fix undone (red, as written
under each point) and with it (green). The three crates' full library tests (READ, `agents/fx179/f-*.out`):
victory-loader 132 passed; victory-hle 336 passed, 1 failed; victory-gpu 586 passed, 4 failed; victory-gpu with
`diagnostics` 655 passed, 5 failed. Those six failing tests (`xgamesave` `a_kept_blob_past_the_link_limit_is_copied`,
`views_are_made_beside_the_heap_and_copied_in`, `real_waits_are_recorded_with_who_ended_them` and three `watch` tests)
fail the same way on the base `b546db3ffc`. The translator's Windows-only modules and `tests/replay*.rs` were not
run. Clippy `-D warnings` for the Windows target, with and without `--all-features`: clean. xtask's tests pass.

One boat-save round through `wc/turns.sh` (diag build of this branch, ray tracing on, filmed, 165 s; MEASURED, runs
fx1791-off and fx1791-on, the same build twice since none of the four has a switch): no amdgpu line; no WARN or ERROR
message that the base runs wn1-nores and tx3-base lack; **0 depth clears of no plane** on every counters line of both
runs (so point 3 has no switch, and its count stays); no border colour clamped (the line is said once and never came,
so point 4 has no switch either); no request panicked. The pool varied 35.6 to 41.5 fps between the two runs of one
build, the first one colder: the run says nothing about fps. Not checked: a scene in town, a new game's first loading,
a real panic in a DirectStorage request (only the unit test makes one), a crash report written in the game.

### The console's 16-bit depth bias at the host's 24-bit scale (`VICTORY_D16_BIAS`, on; issue #180, 2026-12-17)

Ported by hand from ka1qux/clancy-larp `87084edf`, its first half only. That commit's second half, the sampler's
secondary level bias, is our `VICTORY_SECONDARY_BIAS` of #66, merged off. clancy-larp had it from ByBogdy/victory-bogdy
v2.4.0, which had it from hodenbaer's PR #1578 to VODKA (README Credits). Merged **on as a safety that acts nowhere
measured**: no pipeline in the two scenes counted needs it.

**What it does.** The console's 16-bit depth-stencil formats (118-120) are held in D24S8 on the host (`resource::pc_format`).
On a depth of N-bit unsigned normalized values, D3D12 adds `DepthBias * 2^-N`, so the title's constant bias would be
256 times too small here. `GraphicsState` keeps where the depth came from (`depth_d16`, set at subobject 16 before the
mapping). `host_rasterizer` multiplies `DepthBias` by 256, with saturation, at the three places the host's rasterizer
is given (the plain graphics description and both mesh streams). The slope-scaled bias and the clamp are in depth
units and are left as they are. The library's name for such a pipeline gains " d16 bias x256", so a pipeline stored
before is not loaded for it. `describe()`, the key a title pipeline has across runs, keeps the title's value.
`VICTORY_D16_BIAS=0` gives the host the title's bias as given. A line at the host's start says which
("16-bit depth bias: scaled by 256 ..." / "... as the title gives it").

The pipeline book (`known-pipelines.bin`) gets one byte after the input elements, only for a pipeline on 16-bit depth,
so that `victory warm` makes the same host pipeline:
- an older build's reader stops after the input elements, and entries are length-prefixed, so it reads a new entry as
  before;
- this build reads an old entry with no byte as not on 16-bit depth.

Either way the state and its key are unchanged, and no pipeline is made anew.

**Premise, READ IN CODE.**
- vkd3d-proton (source read: lobomfz/VIctory-xmem's `deps/vkd3d` at `71cae09`, 2026-11-25, after 3.1):
  - on AMD it holds D24S8 as D32F_S8 (`libs/vkd3d/utils.c:730-742`);
  - for a DSV of `D16_UNORM` or `D24_UNORM_S8_UINT` it asks for `VK_DEPTH_BIAS_REPRESENTATION_LEAST_REPRESENTABLE_VALUE_FORCE_UNORM_EXT`
    (`vkd3d_private.h:6962-6975`), at pipeline creation (`state.c:6070-6085`) and for dynamic bias (`command.c:8557`).
- RADV 26.3.1 (`radv_cmd_buffer.c:4651-4659`, the same in our patched RADV tree): `FORCE_UNORM` on a D32F attachment
  programs `POLY_OFFSET_NEG_NUM_DB_BITS(-24)`, a step of 2^-24. So the factor is 256.
- ASSUMED: Proton Experimental 11.0-20261203b has the same code. Its `d3d12core.dll` holds the extension's and the
  D24-to-D32F mapping's strings, but its exact commit was not read.

**Count, MEASURED, one run each, ray tracing on.** A diagnostics-only counter (`pipeline::host::d16_count`) counts
title pipelines on 16-bit depth where the title creates them, those with a non-zero `DepthBias`, and, against a
vacuous zero, those with a bias on any depth. Totals are logged at powers of two.

| run | scene | on 16-bit depth | with a bias on 16-bit depth | with a bias, any depth |
|---|---|---|---|---|
| `fx180c1-cnt` | boat save, 165 s | 512-1023 | 0 | (not yet counted) |
| `fx180p1-cnt` | car park, 110 s, `=0` | 512-1023 | 0 | 4096-8191, all on D32S8 (20) and D32 (40): `DepthBias 1`, slope 1.0, clamp 0 |

The title's biased passes draw into 32-bit float depth, which takes no scaling. Nothing else brings a rasterizer state
(READ IN CODE):
- the stream reader knows only subobject 10, and neither log has an "unknown size" line;
- plain-description pipelines refused 0 times in both logs;
- our lists have no dynamic depth bias.

So the shadow acne the issue expected cannot come from this cause in these scenes, nor #114's grain.

**Tests.** `pipeline::host::tests`:
- `the_16_bit_depth_bias_is_scaled_to_the_hosts_24_bits`: 4 -> 1024, -3 -> -768, 4 with the switch off; slope and
  clamp kept;
- `other_depths_keep_their_bias`: D24S8, D32, D32S8, D16, none;
- `the_scaled_bias_saturates`: `i32::MAX`, `i32::MIN`;
- `the_key_stays_and_the_library_name_changes`.

`pipeline::known::tests`:
- `the_16_bit_depth_comes_back_and_older_entries_read_as_before`;
- `an_old_book_reads_as_before_without_the_16_bit_origin`.

Red, then green: with the scaling undone, the three scaling tests failed (6 passed, 3 failed). With it back, 9 passed
of the 9 selected, under Wine in the tests' own prefix, one binary each, exit 0, with and without diagnostics.

**The merged build, MEASURED, one boat-save run** (`fx180m1-on`, 165 s, ray tracing on, system RADV, unfilmed):
- the start line says the switch is on;
- `created_d16` 512-1023, `created_with_bias` 0;
- "host pipelines all made made=0 loaded=4612", against tx3-base's 4612, so nothing was made anew;
- no WARN or ERROR line new against wn1-nores and tx3-base;
- 0 amdgpu lines.

**Not checked.**
- Other scenes: interiors, cut-scenes, the road drive of #114.
- A pipeline the title creates only outside the runs above.
- The exact vkd3d-proton commit of Proton Experimental.
- No film: nothing to see where nothing changes.

### The title's page-mapping copies, part by part (`VICTORY_REMAP_PARTS`, off; diagnostics builds; issue #148, 2026-12-17)

A diagnostic, no change of behaviour. The title's streaming maps pool pages into its windows with the queue's
`CopyPageMappingsBatchX` on a thread of its own, which the frame waits for after a shot cut at the boat save's pool
(1.4 to 2.1 ms more of a slow frame's chain than of a steady one's, timelines tx1-tlb and tx1-tlc). All of that call
is our code: the runtime's page mapper (`xmem::map_alias`: with `VICTORY_MAP_THREADS=1`, which `scripts/play.sh`
sets, the host takes each view away and shows each page with calls of its own) and what the GPU side forgets and
opens for each page (`watch::title_memory_unmapping`, `title_memory_remapped`, `inplace::title_memory_view`).

`crate::remapparts` times twenty parts of it where they run and counts their work (pages asked for, views taken away,
pages shown, read-back tickets looked at, ranges kept for the texture pass, guards by kind), on a thread that is
inside such a call and only while something reads them:

- a timeline (`VICTORY_TIMELINE`): a part's run of 5 us or more is a span `remap: ...` inside the call's, so the
  frame's chain names it; at each call's end a note (`"cat":"note"`) per part gives how often it ran (`a`) and its
  nanoseconds whole (`b`), one per count its number, and `remap: a call` the call's nanoseconds;
- `VICTORY_REMAP_PARTS=1`: a line with those of each second, `the title's page-mapping copies per frame`.

With neither, a call is two loads and a part or a count one read of its thread's flag; a build without `diagnostics`
has none of it. The parts are timed with the processor's counter (`crate::clock`), not the timeline's clock, which is
a system call under Wine.

MEASURED (worktree diag at b546db3ffc plus this, boat save, ray tracing on, system RADV, unfilmed, 165 s; runs
tx6-tlb, tx6-tlc and tx7-tlb, each `exit 0`, no amdgpu line, the switches read in each run's environment note and
its log's 147 lines; a 60-frame timeline at 150.0, 152.9 and 150.0 s). Frames of 30 ms or more against the others,
ms a frame on the title's thread, slow / steady:

| part | tx6-tlb (39 slow, 20 steady) | tx6-tlc (12 slow, 47 steady) |
| --- | --- | --- |
| the whole call | 2.84 / 0.90 | 3.26 / 0.91 |
| the host takes a view away (a decommit a view) | 0.50 / 0.15 | 1.50 / 0.23 |
| the host shows a page (`mmap`, then a commit) | 0.82 / 0.27 | 0.47 / 0.26 |
| the read-back tickets (all of them walked for each page) | 0.43 / 0.10 | 0.32 / 0.02 |
| readers in place end first (a wait for the mapping's lock) | 0.41 / 0.17 | 0.12 / 0.09 |
| the views told for in place forgotten | 0.08 / 0.02 | 0.17 / 0.03 |
| the lists of a page's addresses | 0.06 / 0.02 | 0.10 / 0.02 |
| the guards | 0.10 / 0.04 | 0.04 / 0.09 |
| the other parts together | 0.17 / 0.05 | 0.18 / 0.06 |
| between the parts | 0.28 / 0.09 | 0.36 / 0.10 |

Counts a frame, slow / steady: pages asked for 271 / 61 and 551 / 101; pages shown 213 / 50 and 196 / 73, each a
range of one pool page; views taken away 58 / 11 and 354 / 28, all by unmapping ranges (12 / 2 and 64 / 7 ranges,
some five pages each), none cut; read-back tickets looked at 55,909 / 12,207 and 47,631 / 3,939 (206 and 87 a page);
no ticket ended in any of the three runs' lines; in these windows every page's guards found nothing guarded there.
On the frame's chain the call holds 1.12 / 0.35 and
1.66 / 0.48 ms, of a chain of 50.0 / 24.7 and 47.2 / 21.8 ms; the wait for the mapping's lock is not on it. tx7-tlb's
window held 3 slow frames only (0.69 / 0.38 ms a frame on the thread). tx6-tlb was a disturbed run: 13 pool frames
over 100 ms (tx1-tlb: 4) and its threads on 10.5 processors where the other runs' were on 12.4 to 12.9; what
disturbed it was not found. Over the cuts' seconds (the lines of each second, 144 to 157 s) a frame's calls take
1.76, 1.26 and 0.90 ms on the thread in the three runs, against 0.44, 0.37 and 0.31 in the thirteen seconds before.

What it says. The host's calls are 46 and 60 % of the call (1.31 and 1.97 ms of 2.84 and 3.26), a view or a page
at a time: no page is shown over a shown one (the pages shown had nothing at their address, the views taken away are
those of ranges the title unmaps). The read-back tickets' walk is all for nothing here: every page looks at every
ticket alive, and none overlapped a remapped page in the three runs. The wait for the mapping's lock is taken once a
range, so some 225 to 260 times a slow frame.

A bench of the host's calls alone (a test of `wine_map` under Wine, not committed: 320 pages of 64 KiB of a section,
each written, eleven other threads busy; three runs): taking them away costs 3.6 to 4.0 us a page with one decommit a
page, 3.1 to 3.5 with one a run of five, 2.9 to 3.4 with one for all; showing one in a hole 1.0 to 1.4 us; showing
one over a shown page 3.8 to 4.1, against 4.8 to 5.4 for taking it away and then showing it. So the cost is the host
kernel's, a page, whichever call takes the old page away: one decommit a range would save about a seventh of that
part. In the game a view taken away cost 4.2 to 13.9 us and a page shown 2.4 to 5.4.

Tests (`remapparts::tests`, five, under Wine with `diagnostics`): a page-mapping copy through the queue's handler and
the watch keeps its parts and counts; nothing is kept outside a call; a timeline gets the spans and notes; the line's
text. Red, then green: without the handler's range counts, without the read-back tickets' part in the watch, and with
a part kept outside a call, the matching test fails each time.

Not checked: the cost of the diagnostics themselves on a frame (some forty reads of the processor's counter a page
while a timeline records or the line is on); whether the pages of one call are consecutive in the pool; a town scene.

### Read-back tickets asked by address at a page remap (`VICTORY_TEXBACK_BY_ADDRESS`, on; issue #148, 2026-12-17)

A texture of a kind copied back (`crate::texback`: the water's height maps and the like, 32 to 512 KiB of title
memory) has a ticket while a list holds its read-back, and a remap of the memory it tiles into ends the ticket. Every
page the title remapped (`watch::title_memory_unmapping`, `title_memory_remapped`) looked at every ticket alive,
under the tickets' lock: the section above counted 87 to 206 looks a page, 48,000 to 56,000 a slow frame at the boat
save's pool, 0.32 to 0.43 ms of the title's streaming thread, and no ticket ended in three runs.

With the switch on (the default) the tickets are kept by the address they start at as well (a `BTreeMap`), with the
length of the longest one. A ticket that holds a byte of `[at, end)` starts before `end` and less than the longest
ticket's bytes before `at`, so a remapped page looks at the tickets that start in that stretch alone. The same
tickets end: the same test of each ticket as before, on fewer of them. `VICTORY_TEXBACK_BY_ADDRESS=0` looks at all of
them for each page, as before; the map is kept either way, so `VICTORY_AB` can flip the switch. A line at the host's
start says which (`read-back tickets: asked by address at a page remap` or `all of them looked at for each remapped
page`): the line that tells an arm.

An ordered index, not the bounds of the live tickets: the bounds are right only while no remapped page lies between
the lowest and the highest ticket, which depends on where the title's allocator puts its textures against its
pager's windows; the index does not depend on it and costs one range lookup a page. (In run tx8-fin no page lay
inside the tickets' span either: the bounds would have told the same there.) Nothing is ported.

Tests (`texback::tests`, under Wine in the tests' prefix, one thread; six, of which
`only_readbacks_for_changed_allocations_are_invalidated` stood before and stays green): a remapped page ends a ticket
over its start, one over its end, those inside and one that holds it whole from eight pages before, and none of
those that end where it starts or start where it ends, asked by address or all looked at; a second page after the
first changed the tickets (one ended twice, a ticket made anew at an address the first page ended one at); a ticket
made after a remap is found by the next, a longer one than any before too, and after all of them went; 20,000 steps
of tickets made, dropped, released, replaced and pages remapped on both forms, the tickets' state compared after
each; `=0` looks at every ticket and the default at the one in the page (two child processes). Red, then green:
without the reach back before the page, with the last ticket's length for the longest, with one ticket an address,
and with the switch not read, tests fail each time (4, 2, 2 and 1 of them), and pass with the fix put back. With
`--features diagnostics` the 9 tests of `texback` and `draw::texback_test` pass, without it the 6 of `texback` (the
draw tests are diagnostics-only).

MEASURED (worktree diag of this commit, boat save, ray tracing on, system RADV, unfilmed, 165 s, a 60-frame timeline
at 152.9 s as tx6-tlc had; run tx8-fin: `exit 0`, no amdgpu line, the start line reads `asked by address`, 146 lines
of each second). Slow frames (30 ms or more) / the others of the timeline, a frame:

| | tx6-tlc (all looked at) | tx8-fin (by address) |
| --- | --- | --- |
| slow / other frames in the window | 12 / 47 | 14 / 45 |
| pages asked for | 551 / 101 | 591 / 55 |
| read-back tickets looked at | 47,631 / 3,939 | 0 / 0 |
| the read-back tickets' part, ms on the title's thread | 0.320 / 0.024 | 0.009 / 0.002 |
| addresses tickets start at, summed over the pages | not counted | 12,218 / 1,437 |

Over the whole run the tickets' part is 0.025 ms a frame in tx6-tlc (0.48 in its highest second) and 0.0008 in
tx8-fin (0.007). No line of tx8-fin has a look at a ticket, and 133 of its 146 have the count of the addresses the
tickets start at (19 a page on average): tickets were alive at every remap and none started near a remapped page.
Read-backs landed as before: 46,336 in tx8-fin (43,776 to 50,560 in tx3-base, tx6-tlc and tx7-tlb), none skipped
for a changed allocation in any of them. The WARN lines of tx8-fin are of the same kinds as tx3-base's (274 and 275
lines, 14 kinds with Wine's five `fixme` lines, pipeline descriptions' addresses left out), none new, and neither
log has an ERROR line.

No fps series: 0.3 ms of a 47 ms slow frame on a thread the frame waits for only in part is under what a boat run's
pool can show (47.6 fps, p90 low 31.2 in tx8-fin; 47.1 and 32.0 in tx6-tlc; runs of the same build differ by more).
On by the rule for a change that acts and costs nothing. Run tx8-tlc, of the build before the count of the
addresses was added, had the same zero looks but ran beside a Java build on the machine (pool 36.4 fps, 11 frames
over 100 ms): it judges nothing else.

Not checked: a remap that does end a ticket, in the game (none happened in five runs; the tests cover it); where
the tickets' addresses lie (the counts say only that no page was near one); a town scene; the patched RADV.

### The wave64 retry on a host of 64-lane waves, and `v_dot*c` accumulators (`VICTORY_WAVE64_RETRY`, on; issue #181, 2026-12-17; no program of the archive changes)

Two points from Mhyster/vodka-linux-amd 9159b25b (VODKA under Linux, RADV and GE-Proton on an RX 9070 XT), read in
its `crates/larp-shader/src/emit/mod.rs` and `lower.rs`, ported by hand. `TRANSLATOR_VERSION` 0x4c00_002e.

**The premise, checked first: there is nothing to win back here.** The source says about 14 compute dispatches a
frame, for faces and water, were dropped on its card because wave64 compute programs were refused "where not every
lane runs".
- MEASURED (whole archive, `agents/w64/count-base.out`, linux-wine deabb94fb0 at 0x4c00_0029, the count's own log
  line `host wave lanes min=32 max=64`): 25,694 shaders translate and 195 do not, all 195 "a container without a
  vertex, pixel, compute or mesh program", with `VICTORY_HWRT=1` and with `VICTORY_HWRT=0`. No refusal names a lane.
- MEASURED (game logs): of 1,630 logs in the runs' folder, 1,550 hold a `victory_gpu::pipeline` `shader translated`
  line (our build's, 2026-12-08 to 12-17, and a few builds of the same line compared here) and none holds its
  `shader does not translate` or `quad mask variant does not translate` line. The search can find such lines: 35
  logs of the larp build on this card hold 140 refusals of this family, 35 for each of four compute
  programs (`compute_graph_ops:CS_TransposeVecMatMulOperation` and `...AlignedOperation`, "a wave sum of 16-bit
  floats where not every lane runs"; `water_shading:CS_TransmissionVolumetrics` and `...Submerged`, "a lane mask
  holding lanes elsewhere read as data"). Ours translates all four: `victory translate --list` emits each as for
  64-lane waves, and the archive count refuses none. READ IN CODE: what lifts those two refusals on a 64-lane host is
  389db9efb2's 16-bit wave sum with lanes elsewhere and `translate`'s second try with mask operations on numbers;
  which form each of the four takes was not traced. ASSUMED: these four are the source's "faces and water".
- READ IN CODE, why the count is 0 and stays 0 for these messages: every "... where not every lane runs" refusal
  (`emit/lower.rs:2774`, `:2873`, `:2944`, `:4508`, `:5343`, `:5353`, `:10299`, `:10388`) stands behind `exchange`,
  the two host waves of 32 that stand for one console wave, which is made only when `host_max_wave() == 32`
  (`:2082`, `:2133`). On a host of 64-lane waves two refusals of that family are left: a lane mask holding lanes
  elsewhere read as data (`:4474`), which `translate` already tries again (`emit/mod.rs:614`), and a row permutation
  that fetches from lanes a host branch took elsewhere (`:10210`).
- READ IN CODE, other paths: `emit::translate` and `translate_quad_masked` are called from `shader_cache.rs` alone
  (and the app's replay tool), so a run translates what the count translates, through `host_shader`
  (`pipeline.rs:320`) and `host_shader_quad_masked`; the quad mask variants are pixel programs, and
  `VICTORY_HWRT_SKIN_HERE` moves when a dispatch is recorded, not how its program is translated. No counter of
  refusals exists beside the log line above.

By the issue's rule point 1 would stop there. It is written all the same, by the merge rule for a harmless fix
that may serve another card or a later title build: it changes no program that translates.

**Point 1.** `emit` (`emit/mod.rs:891`) keeps everything it did as `emit_forms`, and adds a last try: a console
wave64 compute program, on any host but one of 32-lane waves (which has its own tries), refused by everything before
for code that needs every lane of the wave where it stands, is tried without its early-outs, then without its skips,
then without its skips with scalars followed (`ir::without_early_outs`, `ir::without_skips`; the third not with
`VICTORY_WAVE_DEEP_SKIPS=0`). The first form that translates is taken; none: the first refusal, as before.
`VICTORY_WAVE64_RETRY=0` refuses as before, and is in the shader cache's key when off
(`shader_cache.rs:180`). The switch is read as the translator's other switches are (once, on unless `0`); the
`toggled!` macro is `victory-gpu`'s and `VICTORY_AB` cannot flip a cached translation anyway. `VICTORY_WAVE_WHY=1`
prints a `WAVE64-RETRY64` line for each program that gets there and each form tried.
Differences from the source:
- theirs runs before the 32-lane tries and before `translate`'s own; ours runs last, and for a mask with lanes
  elsewhere only once the second try with mask operations on numbers has failed too (the source has no such try):
  a program that translated before cannot come out different;
- the permutation's refusal counts too (`lower::every_lane_helps`): it is the one refusal of the family a 64-lane
  host gives without help, and what the tests run. Not in the source.
Left out, as the issue says: their forced 32-lane retranslation and its DPP fix, their native wave32 occupancy
switch, their replacement shaders.

**The source's own follow-up** (READ IN CODE, the mirror's first-parent history from 9159b25b to its `main`,
`agents/w64/follow.sh`): both passages are in the source from 9159b25b (2026-12-11) to f005407, and gone from
f071543 (2026-12-12, its merge of upstream skuza-oss/vodka v0.7.0) on: there `emit/mod.rs` and `emit/lower.rs` are
upstream's files, blob for blob. Upstream v0.7.0 keeps the forced 32-lane retranslation of a refused program (on AMD
hosts), and has neither this retry nor the accumulator rule. No message says why; the merge took upstream's side of
both files. So the source no longer ships either point, and nothing of it was measured there. That does not make
the two changes wrong (the tests below stand on the instructions' definitions), but it removes the one field report
behind point 1.

**Point 2.** `lane_uniform`'s `implicit_alike` (`emit/lower.rs:801`) counts the destination of `v_dot2c_f32_f16`
and `v_dot4c_i32_i8` among what they read, as it did for `v_swap_b32` and the `mac_` forms: both add a dot product
to what their destination held, so their result is alike across a console wave only if that was. Exactly the two
`c` forms: the three-operand dot products name their accumulator among their sources, which the proof already
checks. The proof is used only where two host waves of 32 exchange (`:2364`): never on our card.

**Counts** (MEASURED, `agents/w64/count-new.out`, the branch's diag exe still at 0x4c00_0029 over the base's caches,
same settings):

| | refused | translated again | came out different | programs at the last try |
| --- | --- | --- | --- | --- |
| base, `VICTORY_HWRT=1` | 195 | | | |
| branch, `VICTORY_HWRT=1` | 195 | 25,694 of 25,694 | 0 | 0 |
| base, `VICTORY_HWRT=0` | 195 | | | |
| branch, `VICTORY_HWRT=0` | 195 | 25,694 of 25,694 | 0 | 0 |
| branch, `VICTORY_WAVE64_RETRY=0`, empty cache | 195 | a set of its own | | 0 |

With `=0` none of the 25,694 entry names is one of the default's: the switch is in the key. Programs changed: none.
The committed tree at 0x4c00_002e over an empty cache (`count-final.out`; a new version, nothing to compare): 25,694
translate, 195 refused, the same message, 0 at the last try.
For point 2 on a host of 32-lane waves (`victory translate --list` with `VICTORY_HOST_WAVE=32`, a hash of each
emitted module, base against branch): 25,681 modules, 0 different; the override acts (the base's own 64-lane list
differs from its 32-lane one in 362 compute programs). `shader-info --disasm` over the archive finds no `v_dot`
instruction at all (4,203,713 `v_fmac_f32`, 250,033 `v_mac_f32`, 654 `v_fmac_f16`, 44 `v_swap_b32`, 9,021
`v_permlanex16_b32`), so point 2 has nothing to change in this title build.

**Tests** (under Wine in the tests' own prefix, `agents/w64/wine-tests-final.out`: one test binary and the doc
tests, two `test result:` lines, read):
- `lower::tests::a_dot_product_that_accumulates_also_depends_on_its_old_destination`: both instructions over the
  thread id (not alike) and over a constant (alike). Red, then green: with the condition taken out the test fails
  (`left: true, right: false`), with it back it passes.
- `permlane_tests::a_permlane_fetch_behind_a_skip_is_translated_without_the_skip_on_64_lane_waves`: a wave64
  program whose `v_permlane16_b32` / `v_permlanex16_b32` with fetch-inactive sits behind `s_cbranch_execz`. With
  the switch off it is refused as before; on, it comes out as the module of the form without its skip, byte for
  byte; and on the card (64-lane waves, 128 threads, five EXEC masks, 0 among them) each lane whose bit is set gets
  the lane its selector names whether that lane's bit is set or not, the others keep what they had (RDNA2 ISA
  12.12, FI: the expected values are the instruction's definition). The run printed its `ran on the hardware
  device` line. Red, then green: with the last try disabled the test fails at its `translated` step, with it back
  it passes.
- The whole `victory-shader` suite: 369 passed, 2 failed, 4 ignored, the Windows-only modules among them (valu 44,
  wave64 22, waterfall 5, size 8, intersect 7, diff 4, permlane 3, cube 1; probe is a tool, ignored). The two
  failures (`emit::tests::stub_pipeline_is_created`, `ray_query_tests::emitted_ray_query_validates_and_runs_on_rt_cores`)
  fail the same on the untouched base (`wine-tests-base2.out`): no `dxil.dll` under Wine, and vkd3d-proton takes a
  module without its hash.
- `victory-gpu`'s five `shader_cache` tests and the app's `translate_host_wave` pass; clippy `-D warnings` for the
  Windows target with and without `--all-features`; the xtask tests (9).

**Runs.** None: no program that runs changes (0 of 25,694 came out different, 0 at the last try), so there is no
new form to look at and no cost to measure. The picture and the fps are those of deabb94fb0.

The test's two modules, written out once, pass DXC's validator on Linux (`dxv`: "Validation succeeded", exit 0, for
both); under Wine the test's own validation step finds no `dxil.dll` and says so.

Not checked: the last try on a program of the title (none reaches it: the tests' program is synthetic); the
test's validation step on Windows (the CI's runner has `dxil.dll`, and no card); the `emit_with_retries`
path of `victory translate` beyond the 32-lane list; the archive as for a host of unknown wave size; a 32-lane card
(nothing of its path changes, by the list); the source's claim of 14 dispatches a frame on its card; whether a
later title build or another title's archive has such programs.
### Our span-less calls on the title's threads counted at the pool's cuts, and a title's thread that translates its own list instead of waiting for it (`VICTORY_WAITER_TRANSLATES`, off: tried and measured, no gain; issue #148, 2026-12-17)

**The question.** At the boat save's pool, the frames of the tail after each shot cut (33 ms and more) carried 8.1 ms
more than the recovered frames of "title threads outside our spans" on their chains (agent hk, timelines hk4/hk5).
Profiles of the same scene (`VICTORY_PROFILE`, tx2-pa/pb) put 11-12 ms a frame of our own code without a span on the
title's threads at cuts (4-5 after): the FidelityFX pass's wait in `list::thin::for_external`, views made
(`descriptor::record`, `mirror`), descriptor copies, and the look at the title's copies into its view heap
(`port_descriptors::copied`). How much of the +8.1 ms is ours, and in which part?

**The spans (diagnostics builds).** `timeline::ours(kind)` times our short calls made tens of thousands of times a
frame on a thread without a span each: calls of one kind less than 100 us apart are one run, put down as one event
with the calls and the time inside them by kind (`Kind::Ours`); a call of 50 us or more is a span of its own
("ours: a long ..."); a wait ends a run. Kinds: list calls written down (`Front::put`, `put_with`), views made
(`descriptor::record`), descriptor copies (`copy_simple`), the title's copies into its view heap looked at
(`port_descriptors::copied`). Real spans around the FidelityFX pass's wait ("ours: the FSR pass waits for the list's
earlier calls to be translated", with a note of the pieces left) and around `Recording::caught_up` (a skinning or bake
pipeline bound). The report shares a run's segment of a chain by the time inside each kind (the rest stays outside
our spans, or goes to a span around it), says per frame through which title thread's waits the chain went (`via <ms>:
<span or wait site>`), and adds a block of the short calls per frame and thread. Tests (`timeline::record`,
`timeline::report`, three new ones: runs and a long call, a run shared on a chain, the waits a chain went through)
fail with the code broken three ways and pass with it back.

**The count** (MEASURED, runs dq1-tlb and dq1-tlc of this build, boat save, ray tracing on, system RADV, unfilmed,
60-frame timelines at 150.0 and 152.9 s; dq1-tla at 145.3 s was abnormal, pool 45.5 fps with frames of 244 and 158
ms, and is not read). 19 tail frames (mean 41.3 ms) against 62 recovered ones (20.1 ms):

- Our span-less short calls on the chains: about +0.2 ms in all (views made 0.27 -> 0.55, the rest within 0.06).
  They are not the +8.1 ms.
- "Outside our spans" on title threads 10.16 -> 15.54 ms (+5.4): the leading title thread (the one that calls
  `CopyPageMappings`) +5.1, the five recording threads -1.4, others +1.6. That is the title's own code (its leading
  thread's title code 3.68 vs 2.98 ms a frame in tx2-pb's profile).
- Time inside our waits on the title's threads, a frame, recovered -> tail: the FidelityFX pass's wait 3.59 -> 8.03
  (+4.4), the binds' catch-up 3.11 -> 4.52 (+1.4); the title's `CopyPageMappings` 0.26 -> 3.58 (+3.3). These are
  waits: a chain goes from them to whoever ended them (the list threads' translation), so they show up as
  "recording: inside our list calls" and not as "outside our spans".
- Each FidelityFX wait waited for one piece of under 1,024 words (the upscaler's list's last calls, handed over at
  the call): 70 and 72 waits in 60 frames, 58 and 61 of them 2 ms or more, the longest 21.5 and 42.2 ms. Split at the
  moment a list thread took the recording: in the queue (all eight list threads busy, none idle at the wait's start
  in most waits) 3.48 ms a tail frame against 1.55 a recovered one, and translating 4.55 against 2.04. The binds'
  catch-up: queue 3.31 against 1.75, translating 1.13 against 1.30.

**The fix.** A title's thread about to wait for its own list's calls (`for_external`, and `Front::bind` /
`Front::bound` for its own recording) first looks for that recording in the queue of work (`READY`): if no list thread
has taken it, it takes it out and translates it itself (`Recording::run`, as a list thread would), and the wait
behind returns at once. A recording a list thread already runs is left to it; one parked by `VICTORY_THIN_GATE`
stays parked; other lists' recordings are not touched (the bake's bind still waits for them). Translation on the
title's thread is what the calls did before `VICTORY_THIN`, and what the bake and skinning spans still do.
Off unless `VICTORY_WAITER_TRANSLATES=1` (measured below: no gain, the lows worse). A line at the start says which
way ("... translates them itself ..." or "... waits for a thread of ours (VICTORY_WAITER_TRANSLATES unset or 0 ...)"),
and with it on a line beside each frame-rate line counts the recordings taken and the time. Nothing is ported.

Tests (`list::thin::tests`, under Wine in the tests' prefix, one thread): a waiter takes only its own recording out
of the queue, the others stay in their order, one a list thread holds is not taken, and nothing moves with the switch
off; what it translates ends as a list thread leaves it (all pieces translated, not scheduled) and a piece handed over
after that is scheduled and taken again (the second event); with the switch on, `for_external` returns the list of
ours without a list thread running (bounded at 10 s), the list's next piece goes to the queue as before, and the
switch reads off when nothing asks for it. Red, then green: with the help never done, with the queue's head taken in
place of its own, with the recording dropped untranslated, with the switch on by default, and with `for_external`
not helping, 2, 1, 2, 1 and 1 of them fail (the `for_external` test by its 10 s bound where it would wait), and all
pass with the code back. Diagnostics build: 93 passed, 2 failed; default: 85 passed, 1 failed, of `timeline::
port_descriptors:: list::thin:: descriptor::`; the failures
(`descriptor::host::tests::views_are_made_beside_the_heap_and_copied_in`,
`timeline::report::tests::real_waits_are_recorded_with_who_ended_them`) fail the same on the base commit deabb94fb0
under Wine (run there, unchanged). Clippy `-D warnings` with and without `--all-features`: clean. Not run: the
Windows-only test modules, the rest of the workspace.

**Measured** (MEASURED, the diagnostics build of this tree with the switch on, 17:55; boat save, ray tracing on,
filmed, 165 s, the patched RADV of `scripts/build-radv-keep-chunks.sh` (its line in each log); three pairs by turns,
two with the switch off first and one with it on first; each arm's start line read: `=0`/unset or `=1`). The pool and its p90 low (`cmp-scenes.py`), the frames of 33 ms and more after each cut
(`tail.py`), the slowest 8 s (`worst-window.py`), the café:

| pair (order) | off: pool fps (p90 low) | on: pool fps (p90 low) | tail frames off -> on | slowest 8 s off -> on | café off -> on |
| --- | --- | --- | --- | --- | --- |
| dqs1 (off first) | 43.9 (32.0) | 40.8 (28.8) | 7 -> 23 | 34.9 -> 30.5 | 63.7 -> 64.0 |
| dqs2 (on first) | 44.2 (33.2) | 44.6 (33.1) | 8 -> 12 | 43.4 -> 43.2 | 64.1 -> 64.2 |
| dqs3 (off first) | 42.8 (33.1) | 42.9 (31.0) | 14 -> 17 | 42.3 -> 41.7 | 64.6 -> 64.5 |

Both runs of pair dqs1 had frames over 100 ms at the pool (5 and 6, the longest 161 and 414 ms), as about one run in
five does on this machine; the two other pairs had none. Without dqs1 the pool is flat (+0.4 and +0.1 fps), and the
tail frames went up in all three pairs and the p90 low down in two. The switch acts (3.86 recordings a frame
translated by the title's threads, 0.42 to 0.48 ms a frame, in each "on" run) and costs the frames after a cut.

Why (MEASURED, timeline dq2-tlc of the same build with the switch on, system RADV as dq1, 152.9 s, normal: pool 47.6
fps; dq2-tlb at
150.0 s had a 622 ms frame and is not read): no FidelityFX wait is left (70 and 72 in dq1's windows), and 18 waits of
the binds (about 290); the title's threads translated 357 recordings in 60 frames, 0.74 ms a frame, the longest 8.1
ms. And the chain of a tail frame now goes through the present: "a present waits for the one before it to be sent"
carries 7.89 ms of a tail frame against 1.11 of a recovered one (+6.8; in dq1, -0.2). The line of submissions sends
a list when it is translated, so the present waits for the same backlog of the threads of ours that the FidelityFX
pass waited for. The pass's wait was where the title's thread stood while the list threads caught up, not what held
the frame; translating one list on the title's thread does not make the backlog shorter, and that thread's own
recording waits meanwhile.

So, of the +8.1 ms: about 0.2 ms is our short calls without a span; the growth of "outside our spans" is the title's
own code on its leading thread; and our share of the tail is the threads of ours that translate lists, which the
FidelityFX pass, the binds and the present all wait for at a cut. That backlog is the next lead (more translating
threads at a cut, or less to translate per list), not the waits in front of it.

Not checked: a town scene; the system RADV by turns (the series ran on the patched one, the timelines on the system
one); whether the title's threads that helped ran on another core complex than the list threads
(`cores::place_list_thread`), which could make each help slower than a list thread's; a help limited to the
FidelityFX pass alone; the picture (no change to what is drawn is expected: the same calls, translated in the same
order on another thread; no film was read frame by frame).

### The culling scan reads the title's records by copies, no kernel ask (`VICTORY_CULL_SCAN_READ`, on; issue #148, 2026-12-17)

**What fills the list threads' backlog at the pool's cuts** (READ in existing timelines and profiles, before any
code). In the five timelines hk4-tlb/tlc and hk5-tla/tlb/tlc (42 frames of 33 ms or
more after a cut's spike against 186 under 25 ms), a slow frame begins with the eight threads that translate lists
idle for about 10 ms (the title records nothing yet; 1 ms in a recovered frame), then all eight are busy for 15.4
ms (11.2 in a recovered frame). They are working, not waiting on each other: on a processor 131-135 ms a frame
against 97-111 ms (tx1-tlb/tlc procpoll), 11 ms in the run queue (5.6), lock waits between them 4.0 ms a frame
summed over the eight (2.7). Their work in a slow frame against a recovered one, thread time:

| part | slow | recovered |
| --- | --- | --- |
| list calls translated | 55,500 | 47,000 |
| ms in them (all eight threads) | 153.9 | 111.9 |
| a short call (under 50 us) | 1.90 us | 1.85 us |
| the heap pass for textures, on one of the eight | 16.0 ms | 4.1 ms |
| of it waiting for an upload ahead of the lists | 1.8 ms | 1.1 ms |
| other long calls with no wait inside | +3 ms | |

More calls at the same cost, and one heap pass of 15.6 ms on one thread, which ends 12.7 ms before the frame does
and so never holds the frame's last piece. The title's draws a frame go from about 3,500 to about 9,000 over the
cuts (log of tx2-pb). By function, all eight threads together (VICTORY_PROFILE tx2-pa and tx2-pb, cuts 143-155 s
against the recovered pool 155.1-158.5 s, ms a frame, inclusive): descriptor tables 50 against 21-24, the in-place
constant views under them 18 against 5-7, buffer copies looked up 10 against 3-4, and the culling scan below 2.7-3.0
against 0.25-0.4, 99 % of its samples inside `NtQueryVirtualMemory`, the call under `QueryWorkingSetEx`
(`texture::readable`).

**What larp does instead** (read only, larp 86f734ef4f): no backlog at all. Each list call is translated at the
call, on the title's thread, into a host list that lives as long as the title's (`larp-gpu/src/list.rs:8-9`,
`193-216`); there are no translating threads. A draw checks no texture and copies no title memory: textures are
uploaded at the title's own events (`texture.rs:8-11`, `texevents.rs`), buffer ranges are named at the draw and
copied at the submission (`shadow.rs:1-11`, `host.rs:15578`). The upscaler records into the live host list
(`fsr.rs:451-484`).

**The fix.** Of what grows on the list threads at the cuts, the culling scan is the one part that is pure overhead.
Before each dispatch of the title's culling chain (`State::cull_textures`, `VICTORY_CULL_TEXTURES`, the palm
shadows' fix) it walked up to 4,096 records of the culling list, asked the kernel whether each record's 8 bytes were
there (`crate::texture::committed`, one `QueryWorkingSetEx` each), one more for each new view's 8 bytes at +924, and
went on to the last record after the sixteen views it keeps. With the switch on, the list's words are read in one
copy that fails where a page is not there (`crate::host::read_into`, the fault-catching copy), each record and view
by one such copy (`VICTORY_SAFE_COPY=0` makes each a `ReadProcessMemory`, a kernel call again), and the scan
stops at its sixteenth view. The same slots come out, in the same order; a list not
all there gives none, as before (the old caller refused it). `VICTORY_CULL_SCAN_READ=0`: asked of the kernel first,
every record walked, as before. A line at the first culling dispatch says which, and the frame-rate report has the
records read by a copy or asked of the kernel a frame.

Tests (`draw::cull_scan_tests`, under Wine, one thread): a list, ring and views laid out in memory of our own with a
page that is not there (one record and one view in it, a view named twice): both scans give the slots the layout
says, in order, and the new one reads fewer records; a list that runs into the hole gives nothing; a second scan
after a page the first read from was taken away leaves those views out, alike in both. Red, then green: without the
stop at sixteen views, with a failed read of the list not refused, and with a failed read of a record used as zeros,
1, 1 and 2 of the 3 tests fail; they pass with the fix put back.

Why a kernel ask costs more than its time (READ in Wine's source, Proton experimental 11.0-20261112,
`dlls/ntdll/unix/virtual.c:6479`): `NtQueryVirtualMemory(MemoryWorkingSetExInformation)` takes the process's
`virtual_mutex` with signals blocked, walks the views, and reads `/proc/self/pagemap` with `pread`. Every thread's
memory call (allocations, protections, the write-watch askings) takes the same lock.

MEASURED (worktree diag build of this change, boat save, ray tracing on, system RADV, filmed, 165 s, by turns; 8
runs, logs `bks1-off` to `bks4-off`; `exit 0` and no amdgpu line in each). The start line was read in every arm (135 to
138 lines of the scan's count a run, each with the arm's value). Run `bks1-off` is set aside: pool 29.6 fps, 9 frames
over 100 ms at 142-154 s, no other load seen; its pair was replaced by `bks4`. The three readable pairs have the order
balanced: `bks2` on first, `bks3` off first, `bks4` on first. Pool (`cmp-scenes.py`, 146-154 s of the reference) and the
frame log's 144-157 s:

| pair | pool on | pool off | 144-157 s on | 144-157 s off | slowest 8 s on / off |
| --- | --- | --- | --- | --- | --- |
| bks2 (on first) | 44.3 fps, p90 low 33.9 | 43.3, 32.7 | 49.8, 35.6 | 47.3, 34.3 | 43.1 / 42.3 |
| bks3 (off first) | 44.3, 34.3 | 43.3, 31.7 | 49.5, 35.5 | 46.2, 33.2 | 43.3 / 40.2 |
| bks4 (on first) | 44.1, 33.4 | 43.8, 33.0 | 49.1, 35.7 | 48.2, 34.2 | 43.5 / 42.6 |

On is ahead in each pair, in both orders: pool 43.5 -> 44.2 fps (p90 low 32.5 -> 33.9), 144-157 s 47.2 -> 49.5 fps
(p90 low 33.9 -> 35.6), means of the three pairs. Frames at 144-157 s over 50 ms 5, 3, 6 on against 10, 7, 6 off; over
30 ms 42, 46, 49 against 54, 63, 56; the longest 76, 83, 74 ms against 123, 288, 74. The cuts' tails (`tail.py`,
frames over 33 ms after each cut's spike) 11, 12, 8 on against 13, 11, 8 off: unchanged. The café 64.0, 64.6, 64.5
fps on against 64.7, 64.4, 65.0 off (p90 low 54.6-55.6 against 55.8-56.5) and the interview 89.1-89.7 against
88.7-89.4: within what runs of one build differ by (the scan is run 8.5 times a frame at the café, 3.5 in the
interview, 10 at the pool, alike in both arms).

The scan's count a frame, alike in both arms: 2,930 records at the pool, 940 at the café, 90 in the interview. The
records read by copies are as many as those asked before: the stop at sixteen views shortens next to nothing in this
title, and the gain is the 2,900 kernel asks a pool frame. The picture: the films read at 2 frames a second over the
café (66 frames), the interview (132) and the pool (16), the shares of pixels darker than 16, 32 and 64 of 255 and
the mean luma at 480x270 are alike on and off (pool under 16: 11.10-11.13 % on against 11.11-11.32 % off; mean luma
116.6-117.3 against 115.7-117.0). The palm shadows' textures are still brought up to date (the culling's own warning
line, `textures=1` or `2` at its first dispatch, in every arm).

On by the rule, and the pool gains: before -> after, pool 43.5 -> 44.2 fps (p90 low 32.5 -> 33.9).

Not checked: the palm shadows of the town by eye (the films' dark-pixel shares are of the boat save only); a town
scene; the patched RADV; the whole workspace's tests (`draw::`, `list::thin::`, `texture::`, `shadow::`,
`descriptor::` and `timeline::` were run, with the two failures the base has); the release build; another title
build whose culling list could reach sixteen views early.

### The card starved behind our submit path at the pool's cuts, and the textures' pass beside the lists (`VICTORY_TEXTURE_PASS_BESIDE`, on since the stack below; issue #148, 2026-12-18)

**What was found (agent hd, six timelines hk4/hk5/dq1, windows at 150.0 and 152.9 s of the boat save).** In a frame
of the tail after a shot cut, the title's lead thread spins on our fence's value while the card sits idle: by fence
cycle, 41.5 ms against 20.9 once the cut is over, the card busy 21.9 against 19.4 and idle 19.7 against 1.6. Our
submit path is what idles it: the line prepares a submission only when every list of it is translated
(`queue/behind.rs`, `Ask::Lists`), and the pass that uploads textures picked by index (`State::heap_textures`, once a
frame, 25-40 ms at a cut) runs inside one list of the frame's first submission. The model, assumed: the title keeps
two frames in flight, so the tail's period is (record + our lag + card) / 2, and each ms of lag costs half a ms.

**The check (timing only).** Main checkout at `57135cd447`, diag exe, system RADV (`VICTORY_RADV_KEEP_CHUNKS=0`),
unfilmed, a warm-up run, then `VICTORY_HEAP_TEXTURES=0` against the default with a 60-frame `VICTORY_TIMELINE` at
150.0 and at 152.9 s, order off-default-default-off (runs svc1-wu/h0b/dfb/dfc/h0c). With the pass off the picture is
wrong: this arm is a measurement, never a proposal. Each arm is read in its own log ("textures picked by index: N
uploaded so far": 190,260 and 190,457 by default, 0 and 0 with the pass off). MEASURED, two runs an arm, ms a fence
cycle, tail | recovered:

| | default (20 \| 77 cycles) | pass off (3 \| 119 cycles) |
|---|---|---|
| cycle | 46.7 \| 20.9 | 34.8 \| 19.5 |
| card idle | 26.0 \| 1.7 | 13.0 \| 1.5 |
| card busy | 20.8 \| 19.3 | 21.8 \| 18.0 |

Frames over 33 ms after a cut's spike: 28 and 7 by default (23 in the warm-up), 2 and 1 with the pass off; the
slowest 8 s: 29.4 and 34.9 fps (p90 low 21.7, 26.2) against 46.0 and 50.3 (37.9, 41.6). What is left of the idle with
the pass off is the submit thread's own preparation (11.8 of 13.0 ms: 5.3 preparing, 3.3 refreshes ahead of writes,
3.1 other waits). The check cannot tell "the pass moved out of the list" from "the pass's work gone": it removes
both.

**The step: the pass beside the lists (`crate::texlist`).** The pass is asked for where it ran (the heap pass, and
the frame's first draw with a view heap), and runs on a thread of ours ("victory-textures") into a list of ours.
Nothing waits for it: the list of a pass that is over goes in front of the next submission the line prepares
(`Host::execute_parts`), as the card steps' list does; a pass asked for while one runs follows it. It needs
`VICTORY_SHOW_AFTER=1` (the launcher's: a slot shows a texture once the list holding its upload has run, whatever
list that is) and flights sent ahead; without them the pass stays in its list. A bake draw keeps its own pass in its
list, and a submission prepared while a pass a bake fell into still runs waits for it, 2 s at most, with a warning.
The title's heap is kept by a reference of ours for the pass (`descriptor::hold_heap`), not by the heaps' lock.
A line at the start says which way; a line at 1, 2, 4, ... lists sent gives the passes run, the lists sent, the
askings that found a pass running and the submissions that waited for a bake.

**Tests.** `texlist::tests` (five, on the pure part: one pass a frame and its list taken once; a pass asked for
while one runs follows it, with a third asking after the first pass ended; a pass that recorded nothing sends
nothing; a bake that falls into a pass holds submissions until that pass is over, and a second bake in the pass that
followed; the lists of ours run first and the parts keep their lists). Red, then green: with four places undone (a
frame's second asking begins a pass, a pass asked for meanwhile is forgotten, our lists run last, a bake holds with
no pass running) four of the five fail by name, and pass again with the file restored. Run under Wine in the tests'
own prefix, one thread, with and without `--features diagnostics` (one binary, one result line each); CI's two
clippy commands pass. The thread, the list of ours and `in_front` have no test with a device.

**Measured: no gain.** Worktree at the step's commit, one diag exe for both arms, each arm's line read in its log.
- First run (svf1-on, system RADV, a timeline at 150.0 s): exit 0, no card line, 11,303 passes, 8,192 lists sent,
  89 askings that found a pass running, 10 submissions that waited for a bake, none given up. The tail cycles are no
  shorter (one timeline, 16 cycles): cycle 54.8 ms, card idle 30.3. The 9.1 ms of idle that stood under "a heap pass
  runs on a list thread" are gone, and 13.8 ms stand under "list threads busy, the submit thread waits for lists":
  the list threads wait 13.3 ms a frame more in `shadow::lookup_reaching` and 5.9 ms where a list's close waits for
  the heap's buffer views, whose pass on the aside thread went from 3.0 to 9.1 ms a frame (74 ms at most). The
  textures' pass itself: 8.3 -> 10.7 ms a frame of its thread. Why these waits grow is not established.
- By turns, filmed, the patched RADV (svt1-off, svt1-on; the series stopped after the first pair by its rule): pool
  43.2 -> 38.1 fps (p90 low 31.2 -> 28.6), slowest 8 s 40.7 -> 35.6 fps (p90 low 28.3 -> 26.2), café 63.7 -> 64.7,
  interview 88.1 -> 88.7; frames over 33 ms after the cuts' spikes 5 -> 7, the spikes themselves longer (frames of
  266 and 352 ms). MEASURED, one pair: enough to refuse it as a default, not to state its cost.

Then off unless `VICTORY_TEXTURE_PASS_BESIDE=1` (on since the stack below). The lever stands (the check), this form of it does not: the pass leaves
the list, and the lists then wait on what the pass and the buffer views' pass hold. Next lead: what the list threads
wait for in `shadow::lookup_reaching` while the pass runs, and the submit thread's 11.8 ms of preparation with the
card idle, which the check left standing.

Not checked: the picture of the "on" films (`film-svt1-on.mkv` was not read frame by frame: late or missing
textures around the pool are possible and nobody looked); more than one pair; the town; the release build; the whole
workspace's tests; a timeline of the "on" arm with the patched RADV; preparing the first submission while its lists
are still translated, the other form of the step, which was not written.

#### Staging buffers made with the table let go (`VICTORY_STAGING_MADE_FREE`, on; issue #148, 2026-12-18)

What the list threads waited for when the pass ran beside them (timeline `svf1-on.150`, read by the waits'
call chains and by the thread whose wake ended each wait):

- `texture.rs` `staging`'s lock, 28.5 ms a frame: **one** hold. All eight list threads waited 208-209 ms together
  behind the textures' thread, inside one 226 ms pass that recorded no wait of its own. The textures' thread let
  go and woke the first list thread, which woke the next, and so on. MEASURED, one timeline. READ IN CODE:
  `staging()` kept the table of staging buffers locked from its look-up to its insert. That span covered
  `GetCopyableFootprints` and the staging buffer's making: `pool::staging` (a new 64 MiB block of upload memory,
  made resident and mapped, under the pool's own lock) or `Host::upload_buffer`.
- `shadow::lookup_reaching` (`loose` -> `Making::claim`), 12.9 ms a frame: seven list threads waited about 110 ms
  for a window list-4 was making. The textures' thread sat idle on its channel then. Not the pass.
- A list's close waiting for the heap's buffer views, 6.1 ms a frame: woken by the aside thread at the end of its
  views pass. No lock of the pass's is held there.

Now a staging buffer is made with the table let go (crate `texture::made`). The texture is marked as being made,
the table unlocked, the buffer made, and the table locked again. If the texture was released or its buffer let
go in the meantime, the new buffer still serves the upload that asked for it but does not go back in the table.
If another thread put a fitting one there meanwhile, that one is taken. `VICTORY_STAGING_MADE_FREE=0`: under the
lock, as before (its line in the log says which). Tests in `texture::made` show another thread's look-up running
during a slow make, a release during the make, a race won by another maker, and a make that fails. They fail with
the make back under the lock, or with the release ignored.

- One timeline with the pass beside the lists (`lkf1-on.150`, system RADV): the staging waits are gone (none
  among the list threads' top waits). The card idle of a tail cycle does not fall (46.6 ms, 22 cycles; one run).
  The aside thread's views pass is now the long one (16.6 ms a frame, landing jobs up to 214 ms), its workers
  waiting on one another's window makes while the textures' thread is idle. The kernel's memory calls take 6-33 ms
  each in that run (`VirtualQuery`, `VirtualAlloc`), against about 0.1 ms in the default arm. Not a lock of ours.
  The cause (ASSUMED): the process's memory map is contended when several of our threads make memory at once.
- By turns, filmed, patched RADV, 3 pairs in balanced order, `VICTORY_TEXTURE_PASS_BESIDE=1` against `=0`, both
  with this on (`lkt1`-`lkt3`): pool 38.2 -> 41.6 fps (+6.4, +1.6, +2.3 in the pairs), p90 low 29.2 -> 31.9;
  slowest 8 s 28.3 -> 35.1 fps (p90 low 21.6 -> 27.9); frames over 33 ms after the cuts' spikes 51 -> 32; café
  64.1 -> 64.2, interview 88.7 -> 88.7. MEASURED, 3 pairs. In this series the "off" arm reads lower than sv's
  single pair did (36.5-41.0 against 43.2).

Not checked: this change alone, with the pass in the frame's first list (the default); a timeline of the series'
arms; the films frame by frame beyond the pool's first second; the town; the release build; the whole
workspace's tests.

#### The stack against plain linux-wine, and on by default (2026-12-18)

Plain `linux-wine` at `57135cd447` against this branch with `VICTORY_TEXTURE_PASS_BESIDE=1` and
`VICTORY_STAGING_MADE_FREE` on: boat save, ray tracing on, filmed, the patched RADV, a warm-up run of each exe (the
machine had just restarted), then 3 pairs by turns in balanced order (`stk1`-`stk3`). Each arm read in its log: the
stack's runs say the pass runs beside the lists and `free=true`, with 5,922-5,966 passes, 4,096 lists sent and no
wait given up; the base's runs have neither line. MEASURED, 3 pairs, the stack ahead in each:

| | `linux-wine` | the stack |
|---|---|---|
| pool fps (p90 low) | 43.9 (33.1) | 45.7 (36.0) |
| slowest 8 s | 42.0 | 44.7 |
| café / interview | 64.3 / 88.5 | 65.4 / 89.7 |
| the cuts' spikes, excess over 16.7 ms | 252 / 282 / 200 ms | 147 / 205 / 131 ms |
| frames over 33 ms after the spikes | 8 / 6 / 14 | 8 / 6 / 7 |

The maintainer looked at the films and said go: `VICTORY_TEXTURE_PASS_BESIDE` is on by default (`=0`: the pass in
the frame's first list that needs it, as before). The tail is shorter, not gone: the submit thread's preparation
with the card idle is still there. Not checked: the town, the release build, `VICTORY_STAGING_MADE_FREE` alone with
the pass in the first list.

#### Preparing a submission's copies while its last lists are translated (`VICTORY_EARLY_REFRESH=1`, off: tried and measured, no gain; issue #148, 2026-12-18)

**The start point (agent pf, timeline `pfe1-df.150`, v0.4.0 `87a88c8357`, system RADV, unfilmed, a warm-up first).**
After a shot cut at the boat save's pool the card idles while our submit thread prepares a submission: ms a fence
cycle, tail (n=7) | recovered (n=53), cycle 39.35 | 22.40, card busy 24.67 | 21.42, card idle 14.71 | 1.02; of the
idle, on the submit thread 8.27 (rest of preparing a send 3.97, refreshes ahead of writes 2.56, other waits inside
the line 1.74), list threads busy 4.09, nothing of ours 2.29. By stage (pf/stages2.py): outside the line 6.37,
refreshes ahead of writes 3.74, the lists' steps 2.47, asking the write watch 0.79, copies in card memory 0.73. The
line asks for a submission only when every list of it is translated (`queue/behind.rs`, `Ask::Lists`), and only then
prepares it (`host.rs`: the write-watch ask, the guards, "title bytes under flights' writes", refreshes ahead of
writes, then `run_deferred` per list).

**The step (`crate::host::early`, and `Work::meanwhile` in `queue/behind.rs:80,383,560`).** While the line's oldest
entry is a `Job::Lists` not yet met and nothing is free to run, the line's own thread refreshes the front copies of
the submission's lists already translated: the done prefix before the first list that waits for a memory value
(`list::cut_list`), each list looked at once per submission (a memo keyed by the head's `Weak` identity, so an
address reused by another submission begins again), under a `try_lock` of the submission lock (skipped while another
submission is prepared; the real preparation holds it from prepare to copy-back, `host.rs:7673`). Left to the real
preparation, as before: a copy a flight in the air may write (`Shadow::writes_pending`, `shadow.rs:4293`; the pending
ranges are held until after the copy-back, `copy_back_done` `shadow.rs:4216`), a copy the card writes in an earlier
list of the same submission (remembered by address across looks), the lists from the first cut list on, the textures'
staging, and the whole submission when `late_blocked` names it (`host.rs:4132`; `late()` is on in game runs, the
relay being on by default, `shadow.rs:1295`). The write watch is asked (`watch::ask_once`, `guard_ahead`) and the
spans refreshed through the same `Batch::refresh_spans` the preparation uses, on a recycled batch (thread-local,
cleared on take and on drop, `host.rs:10560-10587`); nothing goes to the card from here and no list step runs. The
real preparation is unchanged: what was copied early and not written since is found unchanged by the write watch's
journal (`shadow.rs`, `copy_stale` :4882, `nothing_new_with` :4717), as for two submissions in a row that read the
same copy, and what the title wrote in between is copied again there. The back lists read are ours, the title never
sees them (`list/thin.rs:13-15`), and they are recycled only after their submission ran (`list.rs`, `recycle` :413,
`detach` at the unfold :656); `meanwhile` and the unfold both run on the one line thread (`behind.rs`, `step`: "Only
one thread calls this"), outside the lane's lock. `VICTORY_EARLY_REFRESH` is read through `asked_for!` (off unless
`=1`), with a line at the start that says which, and a line at 1, 2, 4, ... looks that refreshed something (looks,
lists looked at, spans refreshed, lists left whole for flights, looks put off).

**Tests.** `host::early::tests` (five, on the pure part: the translated prefix before a wait; each list looked at
once; a second submission begins again and what the card wrote in the first one's lists is not carried over; a copy
written in an earlier list is left out later, within one look too; spans joined per copy) and
`queue::behind::tests::the_oldest_wait_is_told_while_nothing_can_go` (the oldest wait is told while nothing can go,
not a younger one's, and not while another queue's work is free). Red, then green: with the fix undone, six fail by
name; restored, all pass. Run under Wine in the tests' own prefix, one thread, with and without `--features
diagnostics` (one binary, one result line each, 13 passed each over `host::early::`, `queue::behind::`,
`host::aside::`); CI's two clippy commands with `-D warnings`; xtask 9 passed including
`switches::documented_switches_are_read`; policy ok. The glue (`meanwhile` itself: gathering `front_copies` from
real summaries, the watch asks, the refresh on a recycled batch) has no test with a device; the game runs below
exercise it.

**Measured: no gain; the switch is left off.** One exe for both arms (the worktree at this step's commit), each
arm's own switch line read in its log, no run abnormal (frames over 100 ms 3-4 a run, over 33 ms 522-574).
- Timeline (system RADV, `VICTORY_RADV_KEEP_CHUNKS=0`, unfilmed, a warm-up, one 60-frame timeline at 150.0 s an
  arm, `pfe2-off` against `pfe2-on`): ms a cycle, tail | recovered, cycle 40.55 | 22.50 against 36.69 | 22.19, card
  idle 16.73 | 1.29 against 14.10 | 0.98 (n=3 and 4 tail cycles; the start point above had n=7); slowest 8 s 44.8
  fps (p90 low 35.7) against 46.1 (37.4). One timeline an arm: the idle falls, the fps signal is one run.
- Filmed, by turns (the launcher's default RADV, ray tracing on, 165 s, a warm-up of each arm unfilmed, then 3 pairs
  in balanced order off-on, on-off, off-on, `vab1`-`vab3`): pool fps (p90 low) 45.2 (35.5), 45.7 (34.9), 44.7 (34.6)
  with the early refresh off against 43.8 (35.5), 45.0 (35.1), 44.8 (35.5) on: means 45.2 against 44.5, on ahead in
  no pair; slowest 8 s 44.5, 44.7, 44.1 against 43.4, 44.1, 44.4 (means 44.4 against 44.0); café 65.7, 65.2, 66.0
  against 66.0, 65.3, 65.5; interview 90.5, 89.2, 90.6 against 91.1, 89.5, 90.3; the cuts' spikes' excess 149, 165,
  175 ms against 317, 170, 161; tails 9, 7, 6 frames against 4, 8, 8. MEASURED, 3 pairs. The early refresh acts
  (`pfe2-on`'s counters at the end: 256 looks, 187,071 lists looked at, 66,182 spans refreshed, 184,778 lists left
  whole for flights, 0 looks put off), yet no gain follows; why the timeline's idle falls without the fps following
  is not established.
- The films at the pool (film time 118-135 s) were read at 118, 124 and 130 s in `film-vab1-on.mkv`,
  `film-vab2-on.mkv`, `film-vab3-on.mkv`, with `film-vab3-off.mkv` as the witness: no stale or broken picture seen.

The arms were measured with the switch on (then the default) against `=0`; the switch is now off by default (`=1`
turns it on), and the flip changes only which env var selects the two code paths measured, so no run was redone.
Not checked: the town, the release build, the whole workspace's tests (only victory-gpu's lib tests, filtered to
`host::early::`, `queue::behind::`, `host::aside::`), more than one timeline an arm, the films frame by frame beyond
the window read above, a run of the flipped default itself.
