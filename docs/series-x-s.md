# Series X or Series S, and which upscaler, on the RX 7900 GRE (2026-12-05)

The question: videos show the title run "as an Xbox Series X" and "as an Xbox Series S".
That is VIctory's console profile (`victory run --console series-x|series-s`, Series X by
default). The title reads which console it is on and sets itself by it:

| | Series X | Series S |
|---|---|---|
| Memory told to the title (`crates/victory-gpu/src/console.rs`) | 10 GiB GPU-optimal + 3.5 GiB | 7,776 MiB in one range |
| Output | 3840x2160 (here 1920x1080 by `VICTORY_OUTPUT`) | 1920x1080 |
| Upscaler | the title's own from 2/3 of the output, or here PC FSR 4.1.2 (`VICTORY_FSR_4K`) | the title's console FSR 4 (`amd_fidelityfx_upscaler_xbox.dll`) from 1280x720 |
| Interface | one plane (here `VICTORY_UI_PLANE_720`) | two planes, composed by the host |
| Texture swizzle | 32 pipes, 8 packers | 8 pipes, 4 packers |

`scripts/play.sh --series-s` now passes `--console series-s`; `scripts/play-1080p.sh
--series-s` then leaves out FSR 4 (it needs Series X), `VICTORY_OUTPUT` and
`VICTORY_UI_PLANE_720`. Under Series S the title's console FSR 4 asks for its ACO pipelines
(`DeserializeComputePipelineStateX`), is refused (`0x80004001`) and builds them from its other
form ("falling back to NewBE"): it runs, translated like any of its shaders.

## Runs

linux-wine cdb131815 (diag), `play-1080p.sh`'s settings at 120 Hz
(`VICTORY_FRAME_INTERVAL_MS=8.333`, MangoHud's limit lifted), town from the Gapfels save,
standing with `town-keys-still-awake.txt`, no capture but the power-of-two frames, one
setting a run, by turns. No letterbox (idle camera) in the captures checked. The card is busy
all the time in every run (100 % by its own count). Line generator:
`~/Games/victory-logs/tools/xs-batch.sh`.

fps of the frame report lines (one every 5 s), mean over the window:

| Setting | Drawn at | Runs | fps, 140-240 s | fps, 100-160 s | VRAM / GTT held |
|---|---|---|---|---|---|
| Series X, FSR 4.1.2 `native` (the default) | 1920x1080 | 851, 854 | 51.0, 50.5 | 50.9, 50.7 | 11.9 / 6.1 GiB |
| Series X, FSR 4.1.2 `quality` | 1280x720 | 857 (160 s run) | | 53.3 | 10.9 / 6.0 GiB |
| Series X, the title's upscaler (`FIDELITYFX_DIR=none`) | 1280x720 | 852, 855, 858 (160 s) | 52.6, 53.6 | 53.6, 54.4, 55.4 | 11.0 / 5.8 GiB |
| Series S | 1280x720 | 853, 856 (850 warmed its shaders: 51.9) | 51.6, 49.4 | | 10.3 / 4.9 GiB |

## What it shows

- **Series S is no faster than Series X** (50.5 against 50.8 fps), though it draws less
  (6,100-6,500 draws a frame against 6,700) and holds 1.5 GiB less of the card's memory and
  1 GiB less GTT. Its two runs lie 2 fps apart, more than the gap to Series X.
- **Drawing at 1280x720 instead of 1920x1080 is worth about 3 fps** (50.8 to 53-54).
- **At the same 1280x720, FSR 4.1.2 against the title's upscaler: 53.3 against 54.5 fps**
  (the mean of the three title-upscaler runs over the same window; one run of FSR 4, inside
  what runs of one setting differ by, 53.6 to 55.4). FSR 4 costs about 1 fps there, if anything.
- Picture: captures are 960x540; Series S looks a little softer, and the blocks of pixels on
  faces and arms seen in November did not show at that size. Not judged by eye at full size.

Not taken: Series X with FSR 4.1.2 `native` stays the default. Candidates if fps matter more
than sharpness: FSR 4.1.2 `quality` (`VICTORY_FSR_4K=quality` after `play-1080p.sh`'s
settings), about +2.5 fps; Series S only for machines short of memory.

## FSR 3.1 against FSR 4.1.2 and the title's upscaler, native to ultra performance (2026-12-05)

linux-wine 789858360 (diag): `VICTORY_FSR_VERSION=3.1.5` now gets FSR 3.1 or stops (before, a
version not offered fell back to any FSR 4 without a word), the log lists the versions offered
(`4.1.2 *, 3.1.5, 2.3.4` with Cyberpunk's `amd_fidelityfx_upscaler_dx12.dll` and the driver's
`amdxcffx64.dll` 2.4.0.4541), and `VICTORY_FSR_4K=ultra_performance` makes the picture at a third
of the output (640x360). Run 846's line (as above, 120 Hz), Series X; 11 settings, two runs each
in the car park (Gapfels' save, still-awake keys, 100 s, read from 55 s) and two from our own
save (the interview and the boat, 185 s), by turns: runs 860-903, all to their end, every
context the provider asked (`3.1.5` or `4.1.2 *`) at the size asked. Line generator and films:
`~/Games/victory-logs/tools/fsr-batch.sh`; side-by-side videos (`fsr-compare.sh`) in
`~/Games/victory-logs/fsr-compare/`: per preset the title's | FSR 3.1 | FSR 4 as 640x540 crops at
1:1, and every preset of one version in a 3x2 mosaic.

fps of the median frame, the mean of the two runs (each run's figure in the batch outputs
`batch-fsr-860/871/882/893.out`):

| Setting | Drawn at | Car park, 55-100 s | Boat save, 65-185 s | Boat scene, 140-185 s |
|---|---|---|---|---|
| The title's upscaler (`FIDELITYFX_DIR=none`) | 1280x720 | 51.7 | 68.0 | 40.9 |
| FSR 3.1.5 `native` | 1920x1080 | 48.2 | 56.3 | 39.1 |
| FSR 4.1.2 `native` | 1920x1080 | 47.1 | 56.3 | 40.8 |
| FSR 3.1.5 `quality` | 1280x720 | 51.0 | 64.8 | 45.2 |
| FSR 4.1.2 `quality` | 1280x720 | 52.8 | 67.0 | 43.3 |
| FSR 3.1.5 `balanced` | 1129x635 | 50.8 | 67.8 | 42.1 |
| FSR 4.1.2 `balanced` | 1129x635 | 53.0 | 69.4 | 47.4 |
| FSR 3.1.5 `performance` | 960x540 | 52.8 | 72.9 | 47.4 |
| FSR 4.1.2 `performance` | 960x540 | 52.7 | 72.3 | 47.3 |
| FSR 3.1.5 `ultra_performance` | 640x360 | 53.8 | 77.8 | 49.9 |
| FSR 4.1.2 `ultra_performance` | 640x360 | 52.5 | 79.2 | 49.9 |

- Two runs of one setting lie up to 2.6 fps apart in the car park and up to 5 in the boat
  scene: no difference between FSR 3.1 and FSR 4.1.2 at the same size is shown by these runs;
  at every preset they are within that.
- In the car park everything below native gives 51-54 fps, native 47-48: native costs 4-5 fps
  there and 11-12 over the boat save. (First written here as "held by the processor"; what
  holds it is measured in the next section: the card's work that does not depend on the size
  drawn, with the processor right behind.)
- Over the boat save, the size drawn sets the rate: native 56, quality 65-67, balanced 68-69,
  performance 72-73, ultra performance 78-79. FSR 4.1.2 `quality` against the title's own from
  the same 1280x720: 67.0 against 68.0.
- Picture: in ultra performance FSR 3.1's edges stair-step (the roof's, a cheek against the
  dark) and the shirt's print crawls where FSR 4's stay smooth; the two are different
  upscalers, not one served for the other. The rest is for the eye (the videos).

At 3840x2160 out (runs 904-907, the boat save, `quality`: drawn at 2560x1440, by turns), the card
draws 208-212 W (median; 273-313 W at its peaks) where it drew 130-170 W at 1920x1080, and FSR 4.1.2
still costs nothing over FSR 3.1.5: 42.8 and 42.8 fps against 42.7 and 43.2 over 65-185 s, 30.6 and
29.9 against 30.7 and 30.8 over the boat scene. FSR 4's INT8 build on RDNA 3 costs clearly more than
FSR 3 in other games on this card; why not here (or whether both contexts really run different
upscalers: the provider asked is confirmed, the pictures seem to differ, Proton's `amdxc64.dll`
logged "Replaced FSR3 with FSR4!" in runs 76-77) is not settled.

## Why the card is not at full work, and what "FSR 4.1.2" was (runs 908-928, 2026-12-05)

Short car-park runs of run 864's line (`quality`, 1920x1080 out) and replays of one frame recorded
in run 909 (`~/Games/victory-logs/rec/park-run909-idle-rec-f4`), linux-wine 1cf81a48d with two
notes around the host library's pass (`external.rs`), `VICTORY_FSR_DEBUG_VIEW=1` and a count of
upscalings without jitter (`fidelityfx.rs`). Tools beside the logs: `tools/idle-batch.sh` (the
runs), `tools/card-top.py` (amdgpu_top's blocks, clocks and power beside a run). Mesa 26.3.1.

**The provider "4.1.2 *" of AMD's driver DLL does not run FSR 4's network on this card.** The
card's time of the upscaling pass (`VICTORY_GPU_TIMING=1` with
`radv_flush_before_timestamp_write=true`: without it RADV's timestamps do not wait for the compute
shaders launched before them, and every pass reads 0.4 ms):

| Provider | DLL | 1280x720 to 1920x1080 | 2560x1440 to 3840x2160 | Runs |
|---|---|---|---|---|
| FSR 3.1.5 | the SDK's | 0.4 ms | 1.15 ms | 913, 915 |
| "4.1.2 *" | AMD's driver, `amdxcffx64.dll` 2.4.0.4541 | 0.3-0.4 ms | 1.2 ms | 914, 916 |
| "4.1.2 *" + `DXIL_SPIRV_CONFIG=wmma_rdna3_workaround` | the same | | 1.2 ms | 919 |
| "4.1.1 *" | Proton Experimental's, 2.3.0.2913 (INT8) | 1.2 ms | 5.2 ms | 926, 920 |
| "4.1.1 *" + the workaround | the same | | 5.2 ms | 921 |

AMD's DLL holds an FSR 3 upscaler of its own (`ffxProvider_FSR3Upscale`, the `FSR3-*` passes)
beside its INT8 providers; that it falls back to it here is the likely reading, not shown directly
(its picture is not FSR 3.1.5's: other edges in ultra performance). With the debug view both
"4.1.2 *" and 3.1.5 draw the same mosaic (captures of runs 909 and 910, frame 2048). So in runs
860-907 "FSR 4.1.2" was an upscaler at FSR 3.1's cost, and the table above compared two of those
(the same DLL and settings since 2026-11-30, so presumably every run since; not measured again). The real one, the boat
save, `quality`, one run each against the two of before:

| Out | "4.1.2 *" | FSR 3.1.5 | FSR 4.1.1 (INT8) |
|---|---|---|---|
| 3840x2160, 65-185 s | 42.8, 42.8 fps | 42.7, 43.2 | 35.7 (run 927) |
| 3840x2160, the boat scene | 30.6, 29.9 | 30.7, 30.8 | 27.8 |
| 1920x1080, 65-185 s | 67.0 (mean of two) | 64.8 | 66.9 (run 928) |
| 1920x1080, the boat scene | 43.3 | 45.2 | 45.0 |

FSR 4.1.1 costs 7 fps at 3840x2160 (4 ms a frame, the pass's own) and nothing seen at 1920x1080
(a pass of 1.2 ms, inside the runs' spread). `play-1080p.sh` still puts AMD's DLL there; without
it (`FSR4_LIBRARY=/none`) the prefix's 4.1.1 serves. The title sends a jitter with 94 % of its
upscalings (28-31 of 512 without). The watermark (`FSR4_WATERMARK=1`, GE-Proton's `amdxc64.dll`
beside `victory.exe`, `FSR4_UPGRADE=1`) was not got to work: that shim offered no FSR 4 at all
(runs 922, 924, 925 ended at once, as asked of a version not offered).

**What holds the car park at about 19 ms** (`quality`, 51-53 fps):

- The frame recorded, sent without the title and without a wait between submissions, takes
  20.6 ms on the card (median of 6 loops; with `VICTORY_CLAMP_SYNC=0`, all its barriers). In the
  title (timelines of run 908, 15 frames each) the card runs a frame's 17 submissions for
  17.2-17.4 ms and stands idle 2.2-2.8 ms, nearly all of it once a frame before the first large
  submission (66 lists, 5 ms), while our threads translate that submission's lists.
- Drawn at 640x360 (run 918) the card runs 16.1-16.2 ms and stands idle 2.9-3.6 ms: nine times
  fewer pixels than native take 1.2 ms off the card's work and nothing off the frame. The card's
  work that does not depend on the size is about 16 ms; the processor's chain to the frame's first
  submission is about 19 ms and is what the frame waits for below native.
- That work is 11,700 commands (4,606 indirect mesh draws, 1,575 draws, 2,504 dispatches,
  2,073 barriers, 237 clamps and 363 compares of ours), 1.7 microseconds each, no costly one: the
  costliest pipeline is our argument clamp, 1.2 ms in 237; ours together about 1.6 ms. Each command
  waited for alone (`radv_flush_before_timestamp_write=true`) they take 85 ms: about four are in
  the card's pipeline at a time.
- Replays: no barriers 20.5 -> 18.8 ms (a wrong picture: the bound of what barriers can give);
  no hash and compare passes 20.6 -> 20.4; barriers merged 20.6 -> 20.6; one submission 19.9;
  the awake program 20.1; RADV without binning (`radv_disable_binning_gfx11`) 20.5, `nohiz` 20.9,
  `nodcc` 20.7.
- The card's clocks are at the top throughout (2,425 MHz, 0.95 V, run 908) at 134 W; without the
  awake program the same (run 917: 2,428 MHz, 135 W), and the program by turns changes nothing
  (run 923: -0.07 +- 0.09 ms). amdgpu_top without it: graphics pipe 97 %, command processor 96 %,
  geometry engine 34 %, primitive assembly 31 %, depth block 33 %, colour block 9 %, texture pipe
  62 %, memory 9 %. The card is busy with many small commands, not with shading: hence the power.

So: no low clocks, no starving by the processor (13-15 % of the card's time), no single pass. A
smaller picture gives no fps in the car park because the frame there is commands, on the card and
in our translation of them; where the picture is the cost (the boat save, 3840x2160: 208-214 W) it
does. Not measured: the same frame on Windows' driver, what bounds the title's own loop (its
threads' code against our list calls in them), a capture at native size.

**Runs 929 and 930: 221 frames instead of 30** (the same line, timelines at 60, 66, 72 and 78 s;
a timeline's JSON holds about 28 frames of the card's submissions whatever its summary covers:
`tools/timeline-card.py`, `tools/timeline-chain.py` beside the logs). This corrects "idle once a
frame" above:

| A frame of the car park, on the card | Run 929 (111 frames) | Run 930, `radv_enable_transfer_queue=true` (110) |
|---|---|---|
| Frame, mean | 19.50 ms (51.3 fps) | 19.43 ms (51.5 fps) |
| The card running, mean | 17.12 ms | 16.90 ms |
| The card idle, mean | 2.39 ms | 2.54 ms |
| The first large submission, median | 4.88 ms | 4.76 ms |
| The 15 others, median | 12.25 ms | 12.10 ms |
| Idle between them, median | 0.81 ms | 0.99 ms |
| Idle before the next frame's large submission, median | 0.08 ms (most 8.6) | 0.06 ms (most 7.5) |
| Frames with under 1.5 ms idle | 53, of 18.0 ms (55.6 fps) | 55, of 17.7 ms |

- In half the frames the card goes from one frame's last submission straight to the next one's
  first: those frames are the card's work and nothing else, 18.0 ms. In the others the next
  frame's first submission comes 1 to 8.6 ms late. The chain of work each present came out of
  (16 frames a timeline) is the card running for 12.5 of its 18.8 ms a frame, then the relay's
  landing, our list calls, the title's own code and the submission, 0.2 to 0.7 ms each.
- So the car park is bound by the card's 17.1 ms of commands (58 fps if it never waited), and the
  processor's side is late in half the frames for 2.4 ms a frame in the mean. A change that only
  shortens the processor's side can give 51 -> 58 fps at most; beyond that the commands
  themselves have to go.
- RADV's transfer queue (the copy queue's read-backs on the card's DMA engine: 1.7 % of the time
  on it, run 930) changes nothing: 19.50 -> 19.43 ms. Left off.

**Our clamp passes, measured (issue #111, runs 931; 2026-12-05).**

- `replay --skip-clamps` now knows the batch (`VICTORY_INDIRECT_BATCH`, what the game records:
  the scratch buffer at root parameter 5, a place of 8,192 bytes a batch). The car-park frame
  with its 237 passes and without, arguments read from a first run: **20.67 -> 17.82 ms on the
  card** (medians of 6 loops), the same picture. That capture has the waits of
  `VICTORY_CLAMP_SYNC=0` (two full waits a pass), which the game does not: an upper bound.
- In the game, `VICTORY_UNCLAMPED=1` (new, off): the executions read the title's own records in
  their host copy, and where a batch's pass stood only its second wait is recorded (about 200 a
  frame). Run 931, the car park, `VICTORY_AB=10,VICTORY_UNCLAMPED`, 13 phases: **19.5 -> 19.0 ms
  a frame in the mean (51.3 -> 52.7 fps)**, fitted on draws -0.66 +- 0.11 ms, by pairs of phases
  -0.53 +- 0.07 ms. No card fault; the three frames kept in its phases are whole (looked at one
  beside run 929's).
- It gives up the bound on a record that asks for more than the card can run (a hang), for
  1.4 fps. In the 79 runs of that day no record ran empty for want of budget and the
  largest group count asked for was 2,754 of 65,535, but those are car-park and boat runs, not
  town driven. Not measured: town, the boat save, a long session. Left off that day; on in
  `scripts/play-1080p.sh` since 2026-12-06 (asked for; `VICTORY_UNCLAMPED=0` clamps), off in the
  program itself.

**Where the card's idle time at the car park comes from (issue #111, runs 932-939; 2026-12-05).**
The timeline's file now carries when each submission was sent (`sending`, `sent`) and the wall
clock at its start; `tools/sent-begun.py` (the logs' folder) splits the card's idle time before
each submission into the part before it was sent and the part after, and `QUEUE_SAMPLE=1` makes
`measure.py` sample vkd3d-proton's queue threads beside (about 140,000 samples a second).

- The card's work is the same in the frames whose first submission is late and in the others:
  17.12 and 17.13 ms in 17 submissions (runs 929-930, 26 and 72 frames). What differs is before
  the card.
- Three runs as they are (933, 936, 938; 230 frames each): the card stands idle 2.3 to 2.8 ms a
  frame. **About 1.0 ms** of it before the next submission was sent (the title and our
  preparation: behind the landing of the frame's large submission come the read-backs, 4 to
  5 ms of the title's own code, then 2 to 3 ms of the submitting thread before the next large
  one goes). **About 1.1 ms** is sixteen hand-overs of 0.06 to 0.07 ms each, a submission sent
  to an idle card and not begun yet. **About 0.5 ms** is long gaps before the large submission,
  1 to 7 ms in 16 to 26 frames of 230: sent, and the card idle.
- In those gaps vkd3d-proton's queue thread is asleep waiting for work 72 % of the time (its
  usual wait) and on a processor the rest in bursts of 0.3 to 0.5 ms (run 933): the submission
  has been handed to the kernel, and what holds it is below vkd3d-proton. Not seen further
  (no kernel tools on this machine).
- `VICTORY_CARD_AWAKE=0` (run 934; `play.sh` sets 1, a program counting on a compute queue):
  the long gaps in 9 frames of 229 (0.29 ms a frame for 0.38 to 0.55), the idle time in all
  2.3 ms and the frame 19.6 ms (51.0 fps) for 19.2 and 19.8 as it is: no gain to be had there,
  as run 923 said.
- `VKD3D_CONFIG=single_queue` (run 935): 3 fps, that counting program then stands in the
  drawing queue. Not tried with `VICTORY_CARD_AWAKE=0`.
- `VICTORY_JOIN_PARTS=16 VICTORY_JOIN_LISTS=96` for 8 and 48 (runs 937, 939 against 936, 938):
  52.1 and 50.0 fps against 50.5 and 52.1, about as many submissions a frame (16 to 17): the
  submissions are not waiting in the line to be joined.

So nothing here is worth a change: the idle time has no one cause, and each part is a
millisecond or less of a frame whose card work is 17.1 ms. The car park's fps is in that card
work (11,700 small commands); `VICTORY_UNCLAMPED` above is the one measured cut so far.


**The clamps removed by default, and three more things tried at the car park (issue #111, runs
940-953; 2026-12-06).** `scripts/play-1080p.sh` now sets `VICTORY_UNCLAMPED=1` (asked for). Every
run below has it; the frame times are those of 10 s phases after the 55th second
(`VICTORY_AB=10,<switch>`, with a switch nobody reads where nothing changes inside the run), a
phase's p90 being the frame time 10 % of its frames are slower than.

- The clamps by turns in the other order (run 944, on first, 13 phases): **18.76 -> 18.18 ms in
  the mean (53.3 -> 55.0 fps)**, the phases' p90 20.6 -> 20.9 ms (48.5 -> 47.8 fps). Run 931 over
  the same phases: 19.48 -> 18.81 ms (51.3 -> 53.2 fps), p90 22.25 -> 22.05 ms (44.9 -> 45.4 fps).
  So the mean gains 1.7 to 1.9 fps and the slow tenth of the frames stays where it was.
- What the card does without them (timelines of runs 940, 942 against 936, 938, 220 frames each):
  it works **16.0 ms a frame for 17.1** (the large submission 4.7 for 4.9, the others 11.4 for
  12.2) and stands idle **4.0 to 4.7 ms for 2.6 to 2.8**, 2.2 to 3.1 ms of it before the next
  submission was sent (1.1 before). The card's saving is 1.1 ms and the frame's about 0.6: at
  the car park the frame now waits for our side (the title's code and the submitting thread,
  14 ms of work a frame) as much as for the card.
- `VKD3D_CONFIG=single_queue VICTORY_CARD_AWAKE=0` (runs 941, 943 against 940, 942): the median
  frame 23.5 and 22.8 ms for 20.3 and 19.2 (**42.6 and 43.9 fps for 49.2 and 52.2**), the p90
  the same (39.7 and 40.1 fps for 39.0 and 40.0), the slowest hundredth a little better (35.5
  and 37.5 fps for 31.5 and 34.1; 128 frames a run). Not kept.
- The title's asynchronous compute off by its own switch (`VICTORY_TITLE_ASYNC_COMPUTE=0`, new:
  the store of 1 at title+0x19f4f78 stores 0, as larp's `subrender` does for a reason of its
  own). It acts: the title makes 9 submissions a frame for 35, the host queue is called 7.4
  times for 17.3, with 280 lists for 307 and as many dispatches; the picture is whole (runs 945
  and 946 side by side). **52.6 and 52.8 fps in the mean (runs 946, 948) against 53.5 and 56.2
  (945, 947)**, p90 44.3 and 45.0 fps against 45.9 and 48.3; in a timeline (run 949) the card
  works 78 % of the time, as with it on (79 %). Fewer and larger submissions give nothing: the
  hand-overs were not what the card waited for. Left as the title has it.
- larp-amd's second try for console wave64 compute programs a 64-lane host refused (its commit
  750aabb7c): nothing for it to do here. `victory translate` over `shaders.rpf` with
  `VICTORY_HOST_WAVE=64` (what RADV reports as the widest) emits 2,682 of 2,682 compute programs,
  and as many with 32; `victory shaders` in a fresh cache: 25,694 translated, 195 refused, all
  of them the `GS_VoxelizeGeneric` geometry shaders.
- `VICTORY_CARD_AWAKE=0` once more, for the p90 (runs 950, 952 against 951, 953, by turns):
  53.1 and 56.0 fps in the mean against 54.1 and 56.3, p90 45.7 and 48.4 fps against 46.2 and
  48.8. Nothing either way.
- The runs of that night fall in two states whatever is switched, about 53.5 fps (945, 950,
  951) and about 56 fps (947, 952, 953), with the same draws within 3 %: a difference of less
  than 3 fps between two runs says nothing, only turns inside a run or several runs a side do.

Not measured with the clamps removed: town, the boat save, a long session.

## Our own clock and the map of dynamic slots: the processor's side of the car park (issue #111, runs 954-966; 2026-12-06)

With the clamps removed the card waits 2 to 3 ms a frame for our side. A timeline (run 954) and a
sampling profile (`VICTORY_PROFILE`, run 955; `tools/profile-sym.py`, `profile-callers.py` and
`tl-gantt.py` in the logs folder) of the build `play.sh` launches (`diag`, with `diagnostics`):
the eight threads that translate list calls take 95 to 105 ms of thread time a frame for 48,700
calls and are all busy at the frame's peaks; the submitting thread works 12 to 14 ms. Three things
in them were ours to remove:

- **The clock.** `std::time::Instant::now` is `QueryPerformanceCounter`, which Proton's Wine
  answers with a call into its Unix side (`ZwQueryPerformanceCounter`, about 76 ns): the
  diagnostics' counts read it about twice a list call, 5.6 % of the list threads' samples and
  2.8 % of the submitting thread's. `clock.rs`: an `Instant` of the same calls that reads the
  processor's time stamp counter under Wine when it runs at one rate (CPUID 8000_0007h EDX bit
  8), scaled by a rate measured once over 10 ms; the standard clock anywhere else and with
  `VICTORY_TSC_CLOCK=0`. Every timing of the graphics crate reads it (the timeline keeps its own
  ticks).
- **The submitting thread's processor time**, `GetThreadTimes` twice a submission (11 us a call
  under Wine, 4.3 % of that thread's samples): read in one frame of eight, the report scaled.
- **The map of dynamic descriptor slots.** 17,500 tables a frame each took the heap's one lock:
  three quarters of the list threads' waits for locks (3.3 % of their samples). A thread now
  takes 512 slots at once and serves its tables from them without the lock
  (`VICTORY_SLOT_RUNS`, on unless 0; a table longer than 128 slots is taken alone as before, and
  every table when no such run is free; what a run has left goes back when the thread takes the
  next). Of a heap's 262,144 to 1,048,576 dynamic slots the eight threads hold 4,096 at most.

Measured at the car park, 1080p output, FSR pilote quality, clamps removed, mean of the phases
after 55 s and the p90 beside it:

| | mean | p90 low |
|---|---|---|
| before (commit d01911136; runs 960, 962) | 54.1 and 51.9 fps | 46.1 and 44.1 fps |
| the clock and the thread times (runs 961, 963, by turns with those) | **56.3 and 56.8 fps** | 48.5 and 51.5 fps |
| slot runs off / on by turns of 10 s (run 964) | 57.8 -> **58.7 fps** | 52.1 -> 52.8 fps |
| the same, the other order (run 966) | 54.7 -> **55.7 fps** | 47.7 -> 49.3 fps |

The list calls take 90.1 and 89.3 ms of thread time a frame for 98.9 and 100.8; the submitting
thread runs 4.2 to 4.9 ms user inside its submissions for 7.6 to 7.9; the search for dynamic
slots 0.5 to 0.6 ms a frame over the threads for 3.5 to 3.8, no table refused. The slot runs by
pairs of phases: -0.19 +- 0.07 ms (run 964) and -0.38 +- 0.08 ms (run 966). In the profile of
run 965 the clock's call is gone (1 sample of 74,000 on the list threads) and their waits for
locks are 1.4 % of the samples for 4.4 %. The picture is whole (captures of run 966), the
warnings the same as before.

Left on the submitting thread (run 965): `GetWriteWatch` is 11.2 % of its samples (409 watches a
frame over 10.9 GB for 24 MB changed), `watch::guards` 4.7 %. The list threads wait for work a
third of the time over the frame and are all busy at its peaks.

Not measured: town, the boat save, a long session; the `release` build (no scripted keys
without `diagnostics`: runs 957 and 959 sat at the start screen).

## The play build with release's thin LTO and one codegen unit (runs 969-977; 2026-12-06)

What a frame waits for with the changes above, from the timelines of run 969 (177 frames, the
chain back from each present, `tools/tl-chain-sum.py` in the logs folder): 5.5 ms inside our
list calls on the threads that translate them, 0.8 ms in long list calls, 4.8 ms in the title's
own code, 2.5 ms the card, 0.7 ms a woken thread not yet running, 0.5 ms looking at guard
faults; the submitting thread's write watch is 0.3 ms of it. So the translation of list calls
is the longest part of ours, and what it costs a call is what counts.

The `diag` profile (what `play.sh` runs) had `lto = false` and 16 codegen units; in the prison
at 30 fps release's settings had shown nothing (`docs/linux-wine.md`, runs 269-270). At the car
park, runs of 130 s by turns, mean of the phases after 55 s:

| build | mean | p90 low | list calls, thread time a frame | rebuild after a change |
|---|---|---|---|---|
| no LTO, 16 units (runs 970, 972) | 57.3 and 56.0 fps | 51.6 and 50.4 fps | 89.8 and 90.2 ms | 19 s |
| thin LTO, 16 units (runs 974, 976) | 58.1 and 58.1 fps | 52.6 and 52.8 fps | 88.2 and 87.2 ms | 21 s |
| thin LTO, 1 unit (runs 971, 973, 975, 977) | **59.8, 57.9, 59.0 and 58.1 fps** | 54.7, 53.4, 53.8 and 53.5 fps | 82.1, 82.4, 82.9 and 84.8 ms | 86 s |

`[profile.diag]` now takes release's settings: 56.7 -> 58.7 fps in the mean of the runs, the
p90 51.0 -> 53.8.

Also tried: the gap below which two ranges are asked of the write watch together
(`VICTORY_ASK_GAP_KB` 1024 and 256 for 8192, runs 967-968): 370 and 417 kernel askings a frame
for 282, over 1.6 GB for 1.9, 2.7 ms for 2.3. An asking costs about 4 us and 0.6 us a MiB:
8 MiB is where the two meet. Left.

Two more things tried on the translating threads, on the build above, neither kept:

- More of them (`VICTORY_THIN_THREADS=12` and `10` against 8 by turns, `VICTORY_THIN_FEWER`,
  runs 978-979): 8 are the faster, 58.7 -> 59.5 fps and 56.7 -> 57.1 in the mean (-0.11 +- 0.04
  and -0.12 +- 0.03 ms a frame), the p90 52.5 -> 54.5 and 50.9 -> 52.4. As in town
  (`docs/linux-wine.md`, runs 314-324).
- A profile-guided build (`-Cprofile-generate`, the counts cleared 55 s into a car-park run and
  written at 120 s by a call of ours, since a run is ended from outside; merged with rustup's
  `llvm-profdata`, the system's LLVM 23 does not read LLVM 22's raw profiles; `-Cprofile-use`,
  a build of 3 min 49 s). Runs 981-984 by turns: **59.4 and 56.9 fps against 58.4 and 58.8**,
  p90 53.3 and 51.0 against 52.6 and 53.3; a list call 1.65 us for 1.73. Nothing a run shows.

## The clamps back by default: stray shadows at the boat without them (runs 985-994; 2026-12-06)

**Wrong, see "The boat's flashing triangle and stray shadows are older than the clamps' switch"
below:** the clamped films have the stray shadows too. The table's last column came from the
frames `film-jumps.py` flags, and it misses a patch that is captured twice.

Carlos, after a boat run on the build above (run 985): artefacts when the boat is seen, in the
shot of the two men with a beer. In the film of that run (165 to 180 s) dark smears, shadows of
nothing there, lie across the seated man and the console for single frames, eleven times in a
quarter of a second; in other runs across the standing man's face.

`tools/film-jumps.py` in the logs folder counts the frames of a film in which a filled area is
darker than in both neighbours while those agree. The boat's film, one run a variant by turns,
twice (runs 987-994), with run 985 and eight films of 2026-12-05 (runs 874-877, 896-899, all with
clamps):

| | dark patches a film | films with a stray shadow, by eye |
|---|---|---|
| as `play-1080p.sh` was (985, 987, 991) | 11, 16, 4 | 3 of 3 |
| `VICTORY_UNCLAMPED=0` (988, 992) | 4, 3 | 0 of 2 |
| `VICTORY_SLOT_RUNS=0` (989, 993) | 3, 4 | 2 of 2 |
| `VICTORY_TSC_CLOCK=0` (990, 994) | 6, 3 | 2 of 2 |
| 2026-12-05, clamped | 1 to 4 | none (the frames counted, six films looked at) |

(What the clamped films count are jumps of a pose or of the whole picture for one frame, which
the boat's shots had before: 27 to 44 a film on 2026-12-05, 30 to 49 now; the count alone does
not tell a film with stray shadows.) The stray shadows are in all 7 films without clamps and in
none of the 8 looked at with: an execution that reads the
title's own record draws, in some frames, what the clamped record would not have. Which record,
and what the clamp changes in it, is not looked at. `VICTORY_UNCLAMPED=1` is out of
`play-1080p.sh` (it was in from commit d01911136, 04:00, to 08:10); the car park gives back the
1.7 fps it had from it.

## No record needs its bound at the boat; the picture needs the pass's copy (runs 995-1008; 2026-12-06)

**Its premise was wrong, see the next section:** the clamped runs it compared with have the same
stray shadows, so no variant here could be clean, and nothing says the pass's copy keeps the
picture. What stands: the clamp changes no draw record and no dispatch record at the boat.

Which record needs its bound, to keep the clamp only there. A trial build (not in the tree: the
patch is `patches/i111-unclamped-kinds-and-check.patch` in the logs folder) let chosen kinds of
record keep their clamp under `VICTORY_UNCLAMPED=1` (`VICTORY_UNCLAMPED_BUT=<kinds>`), and had the
card's check of `VICTORY_ORDER_EPOCHS_CHECK=1` count the records the clamp changes. The boat's
film (165 to 180 s), every frame `film-jumps.py` flags looked at enlarged:

| without clamps, but | runs | films with a stray shadow |
|---|---|---|
| mesh dispatch records clamped (`BUT=10`) | 995 | 1 of 1 (a stretched strip across the face, one frame) |
| draw records clamped (`BUT=0,1`) | 996 | 1 of 1 |
| dispatch records clamped (`BUT=2`: 210 passes a frame of 248) | 997, 1002, 1005 | 1 of 3 (two frames of run 1002) |
| the pass's first wait too, compute before compute | 1000, 1003 | 2 of 2 |
| compute root signature, pipeline and arguments bound anew | 1001, 1004 | 1 of 2 |
| a pass of no job where each pass stood, and bound anew | 1006-1008 | 2 of 3 |

In a clamped run with the check on every record (runs 998-999: 1,700 to 5,800 records a frame
compared) the clamp changes no draw record and no dispatch record in the whole run, and no
record differs between its pass and its execution but mesh dispatch records, `(n, 0, 0)` made
`(n, 1, 1)` (`VICTORY_MESH_ONE_DIM`); the budget emptied none (0.00 a frame, run 988). So no bound
is at work there, no kind of record carries the fault alone, and the pass's waits, its rebinding
and its mere presence do not keep the picture: what does is that the execution reads the pass's
copy of the record and not the title's buffer. Why (the card's own check reads the same words in
both through a shader) is not known. Nothing of the 1.7 fps is had back this way; a copy cheaper
than a compute pass is the lead left, not tried. One film a variant is little for a fault that
shows in one to several frames a run: the rows of one run say "not enough alone", not how often.

## The boat's flashing triangle and stray shadows are older than the clamps' switch (2026-12-06)

Carlos, after watching the boat with the clamps on (run 1009): the artefacts were there. From the
clamped film of run 999 he showed two: a black triangle that stands up from the boat in the still
title shot and flashes, and a dark patch across the drinking man's face. Both are in the films
with clamps: the triangle in run 999 (frames 10, 46, 66), 988 (4, 7), 992 (21, 78), the face's
patch in 999 (140, 152, 158), 988 (148-149, 163, 167), 992 (144-145). The game's frame with the
fault is often captured twice at 60 a second, and `film-jumps.py` asks that both neighbours agree:
it flagged none of those, and the verdict "in none of the clamped films" came from the frames it
flagged.

`tools/film-dark.py <last capture frame> <film>...` (logs folder) takes a capture's repeated
frames as one and counts the game's frames in which an area is darker than in the one before and
the one after. Over the title shot (the first 100 captured frames, 43 to 84 frames of the game):

| films | frames with a patch |
|---|---|
| 2026-12-06, clamps (988, 992; with the card's check 998, 999) | 2, 4; 9, 5 |
| 2026-12-06, `VICTORY_UNCLAMPED=1` (985, 987, 989, 990, 991, 993, 994) | 6, 20, 1, 0, 9, 1, 21 |
| 2026-12-05, clamps, FSR quality (874, 875, 896, 897) | 13, 16, 10, 18 |
| 2026-12-05, clamps, FSR balanced (876, 877, 898, 899) | 0, 0, 0, 0 |

(Looked at: the flagged frames of 874, 897, 988, 992 and 994 are the triangle; 876 and 990 show
none where sampled.) So the fault was there the day before, with the clamps, and it comes or not
with the run (as the boat's decorations of issue 77 do). Nothing here says the clamps change how
often. The stray shadow on the faces is likely that triangle's (not shown). `VICTORY_UNCLAMPED=1`
is back in `play-1080p.sh` at Carlos's word. The lead: none of the four balanced films has it.

Balanced against quality by turns, three runs a side (runs 1010-1015, `VICTORY_FSR_4K`, the
driver's FSR, clamps off), the same count over the title shot:

| | frames with a patch | fps of the median frame, 65 to 185 s |
|---|---|---|
| balanced (1010, 1012, 1014) | 0, 0, 0 | 49.8, 53.8, 53.2 |
| quality (1011, 1013, 1015) | 17, 2, 22 | 42.7, 51.3, 51.3 |

With the day before's, 7 balanced films of 7 without the triangle and 17 quality films of 18
with it (run 990 has none). By eye: every second frame of run 1010's title shot and every frame
of the drinking shot of runs 1010 and 1012 are clean, the face's patch too. Why the size drawn
at decides it is not known; `VICTORY_FSR_4K=native` (what `play-1080p.sh` asks for when the line
names none) is not filmed, nor another scene.

## RADV's L2 invalidate after shader buffer writes (issue 112, 2026-12-06)

VIctory-fir's patched RADV (`RADV_LAZY_L2_WRITEBACK`, `patches/radv.patch` there) stops
`radv_src_access_flush` from invalidating L2 after a shader writes a buffer when L2 is coherent
for buffers, and writes L2 back only before an access that does not go through it (indirect
arguments, index reads, copies) or at the end of the command buffer. Mesa 26.3.1 (ours, the
same file as their pin `fec8830e9c94`) invalidates L2 on the source side of every barrier after
a storage write with no image named, whatever the card; the destination side already skips it
when `can_skip_buffer_l2_flushes`. The RX 7900 GRE has `tcc_rb_non_coherent = 0`
(`RADV_DEBUG=info`), so the patch acts here.

Built: Mesa 26.3.1, RADV only, with only the patch's L2 lines and counters
(`~/.local/share/victory/mesa-l2/`, one run points at it with
`VK_ICD_FILENAMES=~/.local/share/victory/mesa-l2/install/share/vulkan/icd.d/radeon_icd.x86_64.json`;
`RADV_LAZY_L2_WRITEBACK=0` turns it off, `RADV_L2_COUNT=1` prints the counts at exit).

| | system RADV | patched, off | patched, on |
|---|---|---|---|
| town frame replayed (`rec/town`, 3 replays of 5 loops a side, by turns) | 45.4 ms | 45.4 | 41.2 |
| the same with `--skip-clamps` (2 replays a side) | 22.07 | | 21.96 |
| car park, fps of the median frame (runs 1021-1026, by turns) | 56.5, 57.5, 58.1 | | 57.1, 58.8, 58.5 |
| car park, the card's work a frame (timelines, runs 1027-1028) | 15.1 ms | | 15.4 |

In the replay the L2 invalidates go from 9,974 to 3,855 (6,137 become a write-back alone), and
the picture stays within the replay's own noise (3 pictures a side: 27-92 pixels off by more than
8 levels across, 30-84 between replays of the same side, none by more than 32). Nearly all of the
4.2 ms is in the barriers after our 2,569 clamp passes of that capture (recorded with clamps):
without them the patch gives 0.1 ms. Since `VICTORY_UNCLAMPED=1` there are no such passes in
play, and the car park shows nothing (the card's work even 0.3 ms more, within noise). Left as it
is; it would be worth 4 ms in town again if the clamps ever come back.
