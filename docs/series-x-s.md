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

## Where a list call's time goes, and who limits each scene of the boat save (issue #111 with #60, runs 1133-1138; 2026-12-07)

The boat save by scene (seconds from the first picture: café and police to 63, interview 65 to
131, pool 146 to 154, boat from 165), `play-1080p.sh`'s settings at 120 Hz, commit 2e5ad98ff3,
the play build. Every present's time is in the log (`VICTORY_FRAME_TRACE=1`); `scene-stats.py`
and `scene-lines.py` in the logs folder read a run by scene, `profile-cats.py`, `profile-agg.py`
and `tl-waits.py` a sampling profile (`VICTORY_PROFILE`) and a timeline.

**Who limits** (run 1151, medians of the frame lines):

| | café | interview | pool | boat | car park |
|---|---|---|---|---|---|
| fps | 59.6 | 101.1 | 32.8 | 55.7 | 55.4 |
| draws | 3,206 | 1,475 | 6,687 | 4,210 | 5,618 |
| list calls | 29,500 | 15,400 | 59,800 | 32,500 | 42,800 |
| a list call, over the eight threads | 1.95 us | 2.13 | 2.42 | 2.05 | 1.85 |
| the card busy | 90 % | 98 % | 71 % | 95 % | 94 % |
| the card idle behind us, a frame | 1.1 ms | 0.2 | 7.2 | 0.5 | 0.7 |
| waiting for the guards, all threads | 3.9 ms | 0.2 | 22.1 | 0.6 | 4.1 |
| card memory in use | 11.1 GB | 12.4 | 12.8 | 12.8 | 10.5 |

The interview and the boat are the card's (busy 95 to 98 %): a change on the processor's side
reads near nothing there. The café is both. The pool is ours: the card waits 7 ms a frame, no
"no room" line, 12.8 of 15.9 GB in use. So the pool, then the café, judge a change of this kind.

**The list threads' running time by kind of work** (profiles of runs 1135 and 1136, % of the
samples in which a list thread runs):

| | car park | café | interview | pool | boat |
|---|---|---|---|---|---|
| descriptor tables (the record's hash, slots, views made and copied) | 43.5 | 41.4 | 40.1 | 40.2 | 42.4 |
| finding a buffer's copy (the tables, the thread's own memory of them) | 17.5 | 14.3 | 13.1 | 16.5 | 15.7 |
| a draw's set-up (binding, root views, the pipeline) | 13.6 | 14.0 | 12.3 | 11.8 | 13.4 |
| textures (which host texture, levels, states) | 7.1 | 8.7 | 9.7 | 8.7 | 8.3 |
| memory taken, given back, tables grown | 7.1 | 7.9 | 9.2 | 7.3 | 7.7 |
| reading the stream, lists opened, closed and reset | 2.9 | 4.5 | 5.6 | 6.2 | 3.7 |

Noting refreshes and writes is 3.9 to 4.8 %, the play build's own counts 2.3 to 2.7 %. By
module: ours 76 %, vkd3d-proton 9 %, winevulkan, the driver and the C runtime 14 %, ntdll half
a percent: no call into Wine's Unix side is left on this path. Half of a buffer lookup that the
thread remembers is `Weak::upgrade`, a `lock cmpxchg` on a count all eight threads share.

Of all their samples the list threads run 52 / 41 / 36 / 35 / 38 %, wait for work 41 / 51 / 59 /
40 / 56 % and wait for a lock or an event 6.2 / 7.8 / 5.0 / **25.2** / 5.7 %.

**The pool's waits** (timeline of run 1134, 13 frames): the list threads wait 244 ms a frame in
all, 36 ms of it to read the table of windows outside buffers (`shadow::LOOSE`), and the title's
own threads 3 ms a frame to write it. Two holders: a thread that makes a window holds the table
alone while the card maps the new memory (`host::mapped`, 0.5 to 20 ms: at 48,995.7 ms seven of
eight list threads, the view threads and a title thread stood 7.4 ms behind one such wait), and
the runtime's note of every range the title maps anew (540 a frame at the pool, 20 elsewhere)
took both tables alone, which also made every thread forget what it remembered of the buffers.

**New card memory waited for** (`host::mapped`, run 1133's log): 431 calls a second and 167 ms
waited a second at the café, 302 and 104 in the interview, 260 and 187 at the pool, 201 and 132
at the boat; 25.2 s over the run, the longest 22.8 ms. 45,000 shared buffers (15.2 GB) are made
in a 200 s run, most of them `HostList::upload`'s: one for each copy of a title buffer into a
texture and for each first zeroing of a texture's level, freed when the list is reset.

**The submitting thread**, a frame (timelines of runs 1134 and 1137, innermost spans):

| | café | pool | boat | car park |
|---|---|---|---|---|
| waits in all | 18.6 ms | 26.8 | 22.1 | 14.0 |
| of them for flights (the card) | 9.7 | 6.5 | 18.9 | 5.6 |
| of them for work (lists not closed yet) | | 7.3 | | 3.7 |
| asking the write watch | 3.2 | 5.1 + 1.8 in `GetWriteWatch` | 2.3 | 2.65 + 1.6 |
| a copy's refresh | 2.4 | 8.1 | | 3.5 |
| the lists' steps | 2.5 | 3.0 | 2.35 | 2.8 |

At the pool it also waits 3.7 ms for the wide threads' refreshes, 2.7 ms in 12 waits for the
guards' lock (`watch::guards`, which a refresh of view memory takes alone, `watch::writes` and
`watch::publish`: the wide threads wait for it 52 times and 15 ms a frame) and 2.0 ms in the
textures' refresh.

## The tables let go while a copy is made, and list uploads kept (issue #111 with #60, runs 1139-1201; 2026-12-07)

Five switches, each measured alone at the boat save by whole runs by turns (three a side,
200 s, the same windows of every run; `scene-stats.py --by-label`), after a first look at the
still car park by turns of 10 s (`VICTORY_AB`). Three are kept on (`=0` turns each off):
`VICTORY_LET_GO_LOOK`, `VICTORY_BUFFER_MAKE_FREE` and `VICTORY_UPLOAD_POOL`. One was in the tree
and off, `VICTORY_WINDOW_MAKE_FREE`, and is on since 2026-12-13 (`=0` turns it off; issue #148:
the list threads' waits at the windows' table at the pool, 39 to 58 ms a frame together, go
under 1 ms, the frame the same here, 40.1 -> 39.9 fps over 3 runs a side). One is not in the
tree.

- **`VICTORY_LET_GO_LOOK`**: the runtime's note of a range the title maps anew
  (`shadow::in_place_let_go`) looks first, both tables shared, whether anything is in place
  there, and changes nothing if not; before, it took both alone each time, and taking the
  buffers' table alone counts as a change that makes every thread forget what it remembered of
  it. 1,048,576 ranges in a boat run, none of which held anything in place.
- **`VICTORY_BUFFER_MAKE_FREE`** and **`VICTORY_WINDOW_MAKE_FREE`**: a title buffer's copy, and
  a window outside buffers, are made with their table let go; the thread holds the copy's key
  meanwhile (`shadow::Making`), so another that wants the same one waits for that one alone and
  finds it in the table, and the table is looked at again before the copy goes in (in place
  meanwhile, or the buffer gone: the copy made is dropped, nothing names it yet). In place
  stays under the lock. 4,096 buffer copies a boat run (57 asks waited for one being made, none
  dropped) and 2,048 windows (560 asks waited). The first form of the windows' switch had no
  key: half the windows were made twice (1,024 of 2,048) and it lost 2 fps at the café; that
  form is gone.
- **`VICTORY_UPLOAD_POOL`**: `HostList::upload`'s buffers (with `VICTORY_CARD_STEPS=2`: memory
  the card must map, waited for) go back to a pool when their list is reset, by sizes that are
  powers of two from 64 KiB to 64 MiB, 256 MiB kept at most, and only if the list alone still
  holds them; a list takes one from there. Shared buffers made in a boat run: 48,611 -> 11,588.
- `VICTORY_BUFFER_VIEW_ONCE` (not kept, not in the tree): a thread's memory of the buffer views
  it brought up to date for a list, by the view's words, the list's refresh epoch and the
  buffers' count of changes, to skip the lookup of the copy. 78 % of the asks were found there,
  and the frame was no better: see below.

The car park, off -> on, mean and p90 low of the phases (7 phases of 10 s, after 55 s), and
the fit's difference a frame:

| | mean | p90 low | fit |
|---|---|---|---|
| `VICTORY_LET_GO_LOOK` (run 1139) | 64.8 -> 65.5 fps | 58.3 -> 59.9 | +0.02 ms (se 0.23) |
| `VICTORY_BUFFER_MAKE_FREE` (run 1157) | 66.6 -> 65.7 | 59.5 -> 57.9 | +0.07 ms (se 0.07) |
| `VICTORY_WINDOW_MAKE_FREE` (run 1156) | 68.1 -> 66.4 | 61.2 -> 56.9 | +0.14 ms (se 0.11) |
| `VICTORY_UPLOAD_POOL` (run 1155) | 64.2 -> 64.7 | 57.5 -> 58.6 | +0.14 ms (se 0.18) |
| `VICTORY_BUFFER_VIEW_ONCE` (run 1154) | 64.5 -> 64.7 | 58.0 -> 58.5 | -0.10 ms (se 0.20) |

The boat save, each alone against all off, fps and p90 low, mean of three runs (the standard
deviation of the three runs' fps in brackets):

| runs 1142-1153 | café | interview | pool | boat |
|---|---|---|---|---|
| all off | 64.4 (0.3) / 47.1 | 95.0 (0.3) / 81.9 | 31.7 (1.5) / 23.2 | 55.7 (0.5) / 46.5 |
| `VICTORY_LET_GO_LOOK` | 64.1 (0.2) / 47.2 | 94.7 (0.3) / 82.1 | 32.8 (0.3) / 23.9 | 55.6 (0.1) / 46.3 |
| `VICTORY_BUFFER_MAKE_FREE`, first form | 64.9 (0.3) / 47.7 | 94.5 (0.8) / 81.5 | 32.3 (0.3) / 23.6 | 56.0 (0.5) / 46.9 |
| `VICTORY_WINDOW_MAKE_FREE`, first form | 62.4 (0.5) / 45.6 | 94.3 (0.4) / 81.6 | 30.5 (0.4) / 21.9 | 54.9 (0.4) / 45.8 |

| runs 1158-1172 | café | interview | pool | boat |
|---|---|---|---|---|
| all off | 64.6 (0.2) / 47.8 | 94.9 (0.3) / 82.0 | 32.0 (1.1) / 23.7 | 55.3 (0.6) / 46.0 |
| `VICTORY_UPLOAD_POOL` | 65.0 (0.4) / 47.9 | 95.1 (0.3) / 82.2 | 32.9 (0.5) / 23.6 | 55.9 (0.9) / 46.9 |
| `VICTORY_WINDOW_MAKE_FREE` | 64.7 (0.3) / 47.8 | 94.7 (0.1) / 82.0 | 32.9 (0.4) / 24.5 | 55.5 (0.1) / 46.3 |
| `VICTORY_LET_GO_LOOK` and `VICTORY_BUFFER_MAKE_FREE` | 64.9 (0.4) / 47.9 | 94.5 (0.4) / 81.4 | 32.6 (0.6) / 23.6 | 55.1 (0.2) / 46.3 |
| `VICTORY_BUFFER_VIEW_ONCE` | 64.0 (0.3) / 47.5 | 93.8 (0.5) / 80.7 | 32.6 (0.2) / 23.3 | 54.9 (0.2) / 45.5 |

The view memory loses half a frame a second at the café and one in the interview, three runs
of three below every run without it: its table of 512 views a thread costs more than the
lookups it saves. Its change is kept beside the logs
(`~/.local/share/victory-watch/i111/buffer-view-once.patch`).

Stacked, without the view memory (runs 1174-1182, three runs a side by turns):

| | café | interview | pool | boat | the whole run |
|---|---|---|---|---|---|
| all off | 64.6 (0.1) / 47.2 | 95.2 (0.0) / 82.1 | 31.6 (1.0) / 22.9 | 55.1 (0.4) / 45.9 | 73.1 / 49.5 |
| look, buffers, uploads | **65.4** (0.3) / **48.4** | 95.3 (0.5) / 82.3 | **33.1** (0.4) / **24.1** | 55.5 (0.0) / 46.1 | 73.6 / 50.0 |
| those and the windows | 65.7 (0.4) / 48.9 | 95.2 (0.4) / 82.4 | 33.2 (0.6) / 23.9 | 54.9 (0.1) / 45.8 | 73.5 / 49.9 |

The pool's worst second: 18, 22 and 22 frames with all off, 25, 24 and 24 with the three. The
three together are above every run without them at the café (65.2 to 65.7 for 64.5 to 64.7)
and at the pool (32.8 to 33.5 for 30.6 to 32.6); the interview and the boat, where the card
sets the pace, do not move. The windows' switch adds nothing to them at the boat save, and the
still car park read 0.13 and 0.15 ms a frame more with it in both orders (runs 1156 and 1173:
68.1 -> 66.4 fps and 64.9 -> 64.1, p90 low 61.2 -> 56.9 and 58.0 -> 56.8): off.

Why the gain is this small: at the pool the frame is the submitting thread's (23.4 ms of work
and 8.6 ms waiting for the card in a frame of 30.5), and the list threads wait for work 40 % of
the time. What these switches take away is the list threads' standing at the two tables.

**The guards' lock shared** (`VICTORY_PORT_GUARD=1`, renderer patch 6, in the tree since
November and off: nothing in the prison nor in town, run 321), on top of the three, because
the pool is where all threads wait 22 ms a frame for that lock. Runs 1184-1192, three a side
by turns (the three switches off, the three, the three and the guards shared):

| | café | interview | pool | boat |
|---|---|---|---|---|
| all off | 64.3 (0.4) / 47.0 | 94.8 (0.4) / 81.9 | 31.2 (2.1) / 21.7 | 56.7 (2.2) / 47.9 |
| the three | 65.4 (0.4) / 48.0 | 94.7 (0.2) / 82.0 | 33.2 (0.5) / 24.2 | 55.5 (0.3) / 46.5 |
| the three, guards shared | 65.7 (0.3) / 48.3 | 95.3 (0.3) / 82.4 | 33.9 (0.9) / 24.7 | 56.7 (2.1) / 47.3 |

At the pool the waits for the guards go from 23.2 to 0.6 ms a frame over all threads and the
time in changes of protection from 6.7 to 21.7 ms (runs 1185 and 1186), the submitting thread's
work from 23.9 to 22.5 ms: what was a wait for the lock is now a wait in the kernel, as under
Wine before. Still car park, by turns of 10 s (run 1183): 67.9 -> 69.1 fps, p90 low 60.3 ->
62.4, -0.15 ms a frame by pairs of phases (se 0.03). At the boat save it is inside the runs'
spread: left off, a candidate for a drive in town. (The boat scene itself ran at 59.1 fps in
runs 1184 and 1187 and at 54.8 to 56.3 in the seven others, whatever the side: its spread is
the scene's, see issue #77.)

**Picture.** The same nine runs again, each filmed from 140 to 236 s (the map, the pool, the
boat and the close-up at 228 s; runs 1193-1201, `i111-film.sh`). By eye, the same moments of
every side next to each other (the pool at 10 s of the film, the whale, three shots of the
boat, the close-up of all nine at full size): nothing differs between the sides, no black
skin, no missing decoration. Frames out of their turn (`film-jumps.py`): 143, 154 and 193 with
the three off, 201, 173 and 161 with the three, 160, 175 and 154 with the guards shared;
one-frame patches 16 / 24 / 32, 26 / 24 / 16 and 16 / 31 / 25: the same on every side. One
thing seen once: in run 1199 (guards shared) the cut from the bridge to the iguana shows the
bridge once more after the iguana's first frame; the eight other films cut clean. Not enough to
blame the switch, enough to look at the cuts when it is tried in town. Filmed, the fps were
(café / pool / boat, three runs a side): 64.2 / 30.9 / 54.2 with the three off, 65.6 / 31.8 /
53.8 with them, 65.8 / 32.5 / 55.7 with the guards shared.

No error and no reset of the card in the 69 runs of the day (1133-1201). Not measured: town (Carlos's drive,
`~/.local/share/victory-watch/i111/drive.sh <run> <switch>`), a long session, the `release`
build. Looked at and left: the descriptor tables themselves (40 % of a list thread's running
time, in pieces of one to three percent each); `Weak::upgrade` in the buffer lookup; waiting
for new card memory (`VICTORY_WAIT_RESIDENT`, `VICTORY_MAPPED_BATCH`) stays as it is, for the
device losses of 2026-11-25 and because a view of a new buffer can reach the heap before its
mapping is waited for.

## The pool's protection changes: what the runtime brings in and maps leaves the guards in place (issue #111 with #60, runs 1202-1237; 2026-12-07)

The pool of the boat save is limited by our submitting thread (above). This section says what
that thread's time there is made of, by the scene's timeline (runs 1134 and 1204), a profile
(run 1205) and the guards' book of faults (`VICTORY_FAULT_BOOK`, 40 frames from second 149:
runs 1206, 1225, 1226, 1236; the book notes the title's mappings and unmappings now), then
what was changed. Three switches are kept on (`=0` turns each
off): `VICTORY_STREAM_BESIDE`, `VICTORY_MAP_KEEP_GUARDS` and `VICTORY_ALIAS_RUNS`.

### What a frame of the pool asks and refreshes

By second of the scene (`pool-table.py`, runs 1178, 1205, 1216, 1222), in seconds 149 to 154
the submitting thread works 23 to 31 ms a frame: 2.5 to 6.3 ms asking the write watch, 11 to 16
in the lists' steps, of which 7 to 12 are refreshes of copies, 1.2 for copies in the card's
memory; it waits 2 to 12 ms for flights.

- **The write watch.** The submitting thread makes 24 to 32 `GetWriteWatch` calls a frame in as
  many waves, over 1.1 to 1.25 GiB (the median call 16 MiB, the largest 131 MiB; timeline of run
  1204). All threads: 290 to 320 askings over 1.8 to 2.3 GB, which find 1,800 to 2,150 pages of
  4 KiB written; 7 to 31 are refused; 140 more ask about 280 to 340 ranges alone. The calls are
  grouped already. Their time is the pages found, not the calls: 95 to 99 % of
  `watch::kernel_written`'s and `ask_once`'s samples (14.0 % and 7.9 % of the thread's running
  time, run 1205) are inside Wine's ntdll, which resets each page it reports. How many calls
  find nothing is not counted (the timeline's spans do not carry it).
- **The refreshes.** 11,400 to 13,000 spans a frame in 28 to 33 flushes (6,500 to 9,000 in the
  seconds around). 89 to 91 % are known to copy nothing before any thread is woken (11,549 of
  12,844); 700 to 1,300 go as far as `Shadow::update` (713 a frame on all threads in run 1134's
  timeline, 108 of them on the submitting thread, 45 us the median). 10.3 to 10.5 GB are checked
  a frame and 32 to 54 MB copied: about one block of 64 KiB for each refresh that copies.
- **What the refreshes wait for.** The submitting thread's refresh time is the time all threads
  spend changing protections, plus 1.3 ms, in every second looked at (run 1205: 11.2 against
  9.5 ms, 8.7 against 8.7, 7.2 against 6.7, 11.3 against 9.2, 11.4 against 10.0; before the
  pool 3.6 against 2.3). A refresh of view memory makes the blocks it takes read-only, each
  change with the guards' lock held alone (`watch::guards`: 10.6 % of the thread's running
  time is the spin for it), so the refreshes on several threads take as long as the changes
  one after the other. A change is 9 to 12 us, whatever it covers.

A frame of the pool, by the book of faults (run 1206; the title's memory is one section of pages
shown at four ranges of addresses):

| Addresses | What they are | Mapped anew | Taken for a copy | Other views made read-only | Write faults | Opened for the runtime's writes |
|---|---|---|---|---|---|---|
| 29-32 and 45-53 GiB | the views the card's buffers and textures are read at | 366 | 379 blocks in 85 changes | 1 | 0 | 49 |
| 5-8 and 21-29 GiB | the views the title's processor writes through | 228 | 0 | 460 | 203 | 0 |
| 56.75-63 GiB | one view of all the pages, never mapped anew, where DirectStorage's writes are told too | 0 | 0 | 265 | 0 | 53 |

594 views of 64 KiB mapped anew and 382 unmapped a frame, by two threads of the title: it is
streaming, 11,146 different blocks made read-only in 40 frames, nearly all once. The 379 blocks
a frame the refreshes take go in 85 changes; the other views of the same pages take 726, one
each. Of the changes in the one view of all the pages, 45 a frame followed an opening of ours
and 219 nothing the book had noted.

So, of the leads: grouping the write watch's questions gains nothing (they are grouped, and the
cost is the pages); the refreshes that copy nothing are found at 89 to 91 % before a thread is
woken; moving refreshes off the submitting thread does not shorten them (they wait for the
changes of protection, which are done one at a time on whatever thread); fewer changes of
protection under the guards' lock is what there is to gain.

### The three switches

- **`VICTORY_STREAM_BESIDE`**: what DirectStorage brings into title memory no longer opens the
  guarded views of its pages. A request decoded in the worker's buffer
  (`VICTORY_DSTORAGE_STAGED`: 1,750 a second in a boat run, 67 KB each) was copied to its
  destination with the guards opened under it (`watch::kernel_writing`), and the title's views
  of a page list's pages, written through the runtime's own window, were opened when told
  (`xmem::pages_written`); each block was then made read-only again when its page was next
  taken, and each other view of it. Now the copy goes through our own view of the same pages
  (`watch::put_in_beside`, up to 4 MiB, the runtime not changing a mapping meanwhile; else as
  before) and both tell the guards as bytes put in beside them are told (`watch::BESIDE`): the
  blocks stay read-only, and the next asking at each view takes them as written, once. In a
  boat run the copies of 262,144 requests (17.6 GB) take 8.2 s in place of 20.2 (0.9 -> 2.1
  GB/s), and a frame of the pool opens 1 to 6 blocks of ours in place of 13 to 77.
- **`VICTORY_MAP_KEEP_GUARDS`**: a view the runtime maps leaves the guarded views of the same
  pages read-only (`watch::views_mapped`). They were opened, each with a change of protection
  under the guards' lock on the title's mapping thread, because the new view is writable and
  theirs must be looked at again; they are now noted not clean, and not known by their bits,
  which is what a write fault leaves of a page's other views (`VICTORY_OPEN_ONE_VIEW`): the
  next asking at each tells it as written and guards the new view with it. These were the 219
  changes a frame the book had no cause for, in the one view of all the pages (still 183 with
  the two other switches on, run 1225, and 177 with raw reads staged too, run 1226:
  `VICTORY_DSTORAGE_STAGED=all` is not their cause; 72 with this one, run 1236).
- **`VICTORY_ALIAS_RUNS`**: the other views of the pages a refresh takes are made read-only a
  run of neighbouring blocks at a time (`watch::cover_by_runs`): what `protect_alias` looks at
  is looked at for each first, then each run goes in one change, block by block if it cannot
  (never, in these runs). In a boat run 196,058 blocks go in 32,768 changes (1.5 us a block)
  and 482,683 alone (11.7 us each): the title shows its pages in no order that keeps the other
  views of a run together, and even merged over a whole frame the 728 blocks of the book would
  be 352 runs.

### Measured

Whole runs at the boat save by turns, 200 s, three a side, the same windows of every run
(`i111-batch.sh`, `scene-stats.py --by-label`); mean fps (sd of the runs' means) / p90 low.
"All off" is the three switches at `0`.

| Runs 1216-1224 | Cafe | Interview | Pool | Boat |
|---|---|---|---|---|
| all off | 65.0 (0.5) / 47.7 | 94.9 (0.2) / 81.9 | 30.4 (1.8) / 21.3 | 55.2 (0.2) / 46.0 |
| `VICTORY_STREAM_BESIDE` | 65.3 (0.9) / 47.9 | 95.8 (0.2) / 82.2 | 33.6 (0.6) / 24.6 | 55.3 (0.3) / 46.4 |
| and `VICTORY_ALIAS_RUNS` | 65.7 (0.3) / 47.8 | 95.5 (0.2) / 82.2 | 34.1 (0.2) / 23.9 | 55.5 (0.4) / 46.4 |

| Runs 1227-1235 | Cafe | Interview | Pool | Boat |
|---|---|---|---|---|
| all off | 65.1 (0.1) / 48.2 | 95.2 (0.4) / 82.3 | 31.2 (2.1) / 22.0 | 55.0 (0.6) / 45.8 |
| `VICTORY_STREAM_BESIDE` and `VICTORY_ALIAS_RUNS` | 65.4 (0.3) / 48.3 | 95.4 (0.2) / 81.7 | 33.6 (0.6) / 24.5 | 55.0 (0.4) / 45.6 |
| the three | 65.7 (0.5) / 48.0 | 95.9 (0.4) / 82.3 | 34.4 (0.2) / 24.5 | 55.4 (0.2) / 46.3 |

The pool gains 3 fps and its spread goes: with all off three runs of six have it at 28.8 to
30.0 fps and three at 32.3 to 32.6, with the switches on every run has it at 33.0 to 34.6. The
worst second of a run is 18 to 25 fps with all off (20.0 and 22.7 the batches' means) and 22 to
25 with the three (23.3 and 24.0). The cafe, the interview and the boat are equal or a little
better (the interview by 0.6 to 0.9 fps with sd 0.2 to 0.4); none loses. `VICTORY_ALIAS_RUNS`
alone moves nothing that can be read (runs 1208-1211, two a side: pool 32.6 (1.0) / 23.6 ->
32.1 (0.2) / 22.4, cafe 64.4 -> 65.7); it is kept as neutral, its mechanism acting.

What changes in a frame of the pool, seconds 149 to 154 (runs 1233 and 1235), and by the book
of faults (runs 1206 and 1236):

| | All off | The three |
|---|---|---|
| The submitting thread works | 23.5 to 32.2 ms | 21.7 to 27.9 |
| of which refreshes of copies | 6.7 to 11.2 ms | 5.6 to 9.8 |
| Waits for the guards' lock, all threads | 19 to 43 ms | 5 to 16 |
| Changing protections, all threads | 5.9 to 9.5 ms | 4.2 to 7.0 |
| Blocks opened for the runtime's writes | 17 to 81 | 1 to 5 |
| Blocks taken for a copy (book) | 384 in 85 changes | 290 in 47 |
| Other views made read-only (book) | 728 | 440 |
| of them in the one view of all the pages | 265 | 77 |
| Write faults, and their waits for the lock (book) | 203, 6.1 ms | 192, 3.4 ms |
| DirectStorage's copies, a boat run | 20.0 s (0.9 GB/s) | 8.1 s (2.2 GB/s) |

The picture: one boat run filmed with the three on (run 1237, `i111-film.sh`, 174 s from second
60) beside today's film of the tree before them (run 1200, 96 s from second 140). Forty frames
at the same seconds of the run, ten a shot (the pool, the whale and the title, the boat, the
close-up at 228 s), show the same pictures: skin, the shirts' prints, the console's stickers,
the water. `film-dark.py`'s count of frames with a patch that is there for one frame is the
same by shot (pool 251 against 243, whale and title 291 against 276, boat 1,101 against 1,119,
close-up 12 against 11; it counts movement too, in both). One film, and the boat's decorations
are wrong in about one run in four on the branch itself (issue #77): a series by eye is not
done.

Unit tests (`watch::`, under Wine): the three switches' own
(`the_other_views_of_a_run_are_guarded_as_runs`,
`what_the_runtime_brings_in_beside_the_guards_is_told`,
`a_view_mapped_beside_guarded_ones_leaves_them_read_only`) and the 60 that passed before pass;
the three that fail are those that failed before.

### Not kept, and not looked at

- `VICTORY_GUARD_REST=10000` and `30000` (a block the title has just written left open 10 and
  30 ms, 3 by default) and `VICTORY_GUARD_BATCH=1`: one run each beside the default's (runs
  1212-1215), pool 34.1 fps (p90 low 23.9) by default, 33.0 (24.2), 34.4 (25.6) and 33.4 (23.7):
  inside the pool's spread, left as they are. The longer rest halves the changes of protection
  of seconds 151 and 152 (7.3 -> 4.1 ms a frame) and the refreshes take as long.
- Run 1207 (`VICTORY_ALIAS_RUNS` alone, with the book of faults, 190 s) had the pool at 20.3 fps:
  from second 152 the textures' refreshes waited up to 765 ms a frame for the runtime to finish
  a change of mapping. It did not come back in the sixteen later runs with the switch on
  (three of them with the book); a run with all three off has seconds at 18 fps too (runs 1216, 1219).
  Not explained.
- What is left of a pool frame's changes of protection is the title's own: 195 write faults a
  frame through the views its processor writes by, each of which opens a block that the next
  taking makes read-only again. Linux can track writes without a fault to user code
  (`userfaultfd` write protection in its asynchronous form with the `PAGEMAP_SCAN` ioctl, which
  Proton's ntdll uses for the write watch of private memory already); it tracks them by
  mapping, so every view of a page would have to be asked. Not tried.

## The title's streamed chunks counted, and root views refreshed to their chunk's end (issue #138 with #148; 2026-12-13)

gamingwithhomie/larp hooks the title's functions that say when streamed memory is final where we
watch its writes. Two of its hooks were counted before anything was ported, at the boat save
(1080p, ray tracing off), per frame and summed over all threads.

**The write-combined heap** (`VICTORY_BY_RESERVATION=1`, diagnostics builds, off): 4.7 of the
44 ms a frame of refreshes, kernel askings, guards and faults at the pool (11 %), with no guard
and no fault; the physical pages' two windows hold 87 %. The hook on the title's unlock of that
heap is not ported.

**The streamed chunks** (`VICTORY_STREAMED_COUNT=1`, diagnostics builds, off): the place
functions' end, the release of one chunk and the release of a map are hooked (and, for the
counts, the pager's allocation and release of a map), and the chunks kept from their placement to
their release. At the pool 10,400 chunks are placed (1.1 GB), 34 to 41 placements and 14 to 22
releases a frame.

| pool, per frame | in placed chunks | all |
|---|---|---|
| MB copied out of window B | 3 a chunk's first copy, 6 a chunk's again | 31-39 |
| the title's write faults, window A | 4 | 157-179 |
| guards' protection changes, window A | 220-255 | 387-430 |

The title keeps its statement (4 faults a frame in placed chunks), but placed chunks are a
quarter of what is copied: taking a placed chunk as final, as larp does, is some 6 of the 44 ms.
Not ported. Outside placed chunks, by what the pager handed out (one run): 121 write faults a
frame are in virtual chunks, the CPU's side of a resource, and 43 in physical chunks not placed
yet; 9.2 MB a frame are copied out of virtual chunks where 5 named refreshes start.

**What the counts gave: `VICTORY_ROOT_VIEW_CHUNK`, on (`=0`: as before).** 10,035 of the 10,062
refreshes the lists name a frame in window B at the pool start in a placed chunk, and they name
13.7 GB where the chunks they start in hold 1.0 GB from those addresses on (café 6.9 GB and
0.73, interview 2.7 and 0.39): a root view has no length, so its copy was refreshed from the
view's address to the end of its 4 MiB window. With the switch a root view that starts in a
placed chunk is refreshed to that chunk's end; one that starts in none, as before (every view,
when the hooks cannot be placed). 1,700 to 6,900 views a frame are cut at the pool and 5 to
21 GB a frame of their windows left out.

| boat save, fps (p90 low), slowest 8 s of the pool | `=0` | on |
|---|---|---|
| ray tracing off, 3 runs a side by turns | 41.2, 39.7, 38.6: 39.8 (28.6) | 41.0, 40.7, 40.9: 40.9 (28.9) |
| ray tracing on, 4 runs a side by turns | 28.6, 36.1, 35.8, 35.4: 34.0 (24.6) | 35.7, 37.0, 35.6, 36.4: 36.2 (25.9) |

Café and interview the same on both sides. The ray-traced mean of `=0` holds one low run (28.6);
without it the two sides are 35.8 and 36.2. The picture of a filmed pair is alike at 23 moments
and was judged good by the owner; no line from the card in 14 runs with the switch on.
Counted with it on (one run): the refreshes named in window B at the pool go from 13.7 to 2.2 GB a
frame, the bytes copied out of it from 31-39 to 21 MB, its spans from 21-27 to 18 ms on all
threads; the title's write faults stay (138 a frame, 115 of them in virtual chunks), so those
are not from the views' reach. It holds
only if no root view reads past the chunk it starts in. Not checked: the town, the boat scene's
end on film, a machine with fewer threads.

## Hashes of the card's copies made when a compare needs them (`VICTORY_CARD_HASH_LAZY`, on; issue #148; 2026-12-14)

A host copy in the card's memory that shaders were once declared to write keeps a hash of each
64 KiB piece of its card side; after a submission's lists, a pass of ours hashes the pieces the
submission declared and flags those whose hash changed, which is what the shaders wrote. Every
piece sent up to such a copy was hashed again in the list ahead of the submission, a pass of one
group per run of pieces, whether or not a compare would ever look at it. With the switch a piece
sent up is only marked, and the marked pieces a submission's compare will look at (its declared
and looked ranges) are hashed in the list ahead of it, sent now or earlier; a copy hashed whole is
unmarked whole. The hashes the compare reads are those of the bytes the lists start from, as
before. `=0`: every piece sent is hashed again, as before.

Boat save, ray tracing on: 58-61 hash passes over 75-78 pieces a frame at the café become 17 over
17-18, and 111-136 over 133-166 at the pool become 28-44 over 32-49. (A timing run,
`VICTORY_GPU_TIMING=1`, counts 655 at the pool: it is not a measure of normal frames.)

| boat save, ray tracing on, 3 runs a side by turns, filmed; fps (p90 low) | `=0` | on |
|---|---|---|
| café | 60.6 (51.7) | 60.3 (51.5) |
| interview | 85.1 (64.7) | 84.6 (66.6) |
| pool | 38.1, 39.2, 38.9: 38.7 (29.2) | 38.6, 38.6, 38.6: 38.6 (28.6) |
| pool, slowest 8 s | 37.5 | 37.8 |
| boat | 51.5 (47.4) | 51.4 (47.2) |

No fps either way: one-group passes were not what holds the pool's card. The films of both sides are
alike at 16 moments from the prison to the boat; no line from the card in 6 runs. On by default as a
change that acts at no cost. Not checked: ray tracing off, the town.

## The pool's card time split, ours against larp's (issue #148; 2026-12-14)

Boat save, ray tracing on, the pool (143-157 s). On the same driver (the system's RADV 26.3.1 on both sides,
`VICTORY_RADV_KEEP_CHUNKS=0` on ours, runs bs1; fdinfo): ours 36.7 fps, the graphics engine 83 % busy, 22.6 ms of
card a frame; larp 86f734 49.8 fps, 93 %, 18.7 ms. About 3.9 ms more card work a frame, and the card idle about
4.6 ms a frame against 1.4.

`VICTORY_RT_STAMPS=1` now also stamps the structures' builds and our own lists (diagnostics builds): a pair of
timestamps around each bottom-level batch, each top-level build, each prelude (textures sent up, twins, states),
each list that sends card copies up and hashes them, and each compare (runs bv1, bw1; the stamps slow the run, the
shares hold):

| at the pool, per frame | ours | larp (`LARP_CARD_TIMES=1`) |
|---|---|---|
| structures' builds | 1.0-2.2 ms (4-5 top-level 0.6-0.8, bottom-level 0.2-1.6) | 0.96 ms |
| card copies sent up and hashed | 0.25-0.34 ms in 8-11 lists | |
| preludes | 0.15-0.41 ms in 64-81 lists | texture uploads 0.18, mip handles' copies 0.25 |
| compares of card copies | about 0.12 ms in 14 lists | |

So our own lists are well under 1 ms of the 3.9, the builds about 0.6 ms more than larp's; the rest is the title's
own work as translated. Our stamps are a pair around every dispatch, larp's a mark where the kind of work changes,
so their figures by program do not compare: that needs the same measure on both sides. Two ways of sending our
bytes up that were tried the same day did not gain, as this says they could not much: `VICTORY_UP_QUEUE=1` (the
card copies' bytes on the copy queue; pool 38.6 -> 38.5 fps, cafe 60.6 -> 60.0) and larp's placed chunks taken once
(branch `finals`, not merged; pool 38.8 -> 38.0).

The submitting thread prepares a pool frame in about 12 ms (larp: 3), mostly beside the card's work: the card waits
for it about 2 ms a frame by the frame line's clock. Its largest part is the refreshes of copies (about 5.4 ms: write
watch askings over about 7.6 GB of title memory a frame for about 27 MB found written, 11.7 ms on all threads;
waiting for the guards' lock 8.3 ms and changing protections 5.5 ms, all threads).

## Draws that write no depth given a read-only depth view (`VICTORY_DEPTH_READ_PSO`, on; issue #148; 2026-12-14)

The card's time marked larp's way (one timestamp wherever the kind of work changes, no waits) at the
boat save's pool, ray tracing on, same driver on both sides: one draw pipeline, vertex
`ea1100d0f8564245` and pixel `fef8be53b868d7db`, ~187 small draws a frame (14 vertices, 128-620
instances) into a 1280x720 target with the depth test on, depth writes off and the stencil off,
took 1.63 ms of card a frame against larp's 0.11. Its pixel shader reads the depth texture the draw
tests, and the title's depth view is a writable one: every draw moved the texture to the shaders'
read state (for the view the shader reads) and back to the depth write state (for the bound view),
two barriers a draw. larp passes the title's own layouts and records none there.

With the switch, a draw whose pipeline writes neither depth nor stencil (no depth test that writes,
no stencil test with a write mask and an operation that changes the value) and whose shaders read
the depth texture it tests gets the title's depth view made read-only (read-only depth, and
read-only stencil for a format with a stencil plane) and the texture both read states, as a
read-only view of the title's own already gets. The draws after it that write nothing keep that
view; the first draw that writes takes the writable view back; another depth view decides again.
Every draw checks its pipeline, so no draw that writes depth or stencil sees the read-only view.
`=0`: as before. The pipeline's card time: 1.63 -> 0.19 ms a frame.

| boat save, ray tracing on, 3 runs a side by turns, filmed; fps (p90 low) | `=0` | on |
|---|---|---|
| pool | 38.9 (29.5) | 40.5 (29.7) |
| the pool's slowest 8 s | 37.7 | 39.1 |
| café | 60.5 | 60.7 |
| interview | 85.4 | 84.0 (one run 81.6, the others 84.5 and 86.0) |

Ahead at the pool in each of the three rounds (39.6 -> 40.0, 38.7 -> 41.7, 38.3 -> 39.8); no line
from the card; the films' frames alike at the pool and after it.

## The top-level structures of one call built back to back (`VICTORY_HWRT_TLAS_BATCH`, on; issue #148; 2026-12-14)

At the boat save's pool the title builds four TLAS a frame (1294, 818, 1 and 1 instances) in one
call. We built them one at a time, each behind its own instance pass (the pass that puts the host
BLAS addresses into the instances), its barriers and a UAV barrier, so vkd3d-proton handed each
build to RADV alone; larp records every instance pass, one barrier, then every build (its
`record_jobs`), and vkd3d-proton joins builds of one kind that no barrier, dispatch or copy parts,
so the driver runs each stage once for all. With the switch the TLAS of one call are built that
way: each instance pass writes its own part of the instance buffer and of the sampled-address
buffer, one table of the live BLAS serves the call, one barrier, then the builds back to back,
each with its own part of the scratch buffer; the sampled addresses are copied after the builds.
A call that names one destination twice is built one at a time, as before. `=0`: as before.

The same build counted why an update the title asks for becomes a full build: of 110 in a run,
107 had other geometries, 3 differed only in the host index buffer's address (the key larp leaves
out): nothing to gain there. Compacted-size requests: ~3 a frame.

| boat save, ray tracing on, 3 runs a side by turns, filmed; fps (p90 low) | `=0` | on |
|---|---|---|
| pool | 38.5 (28.0) | 38.9 (28.8) |
| the pool's slowest 8 s | 37.2 | 38.0 |
| café | 58.8 | 59.8 |
| interview | 81.7 | 82.5 |

The café and the interview ahead in each round, the pool in two of three; films alike, no line
from the card.

## The record guard kills type-0x1a records only (`VICTORY_RECORD_GUARD_ANY_TYPE=1`: as before; issue #135 point 1; 2026-12-14)

The record guard (`VICTORY_RECORD_GUARD`, on) hooks the pusher of the title's type-0x1a records and,
before a push takes a set past 0xFF00 bytes, kills the set's oldest live records and compacts it.
It killed the oldest live records of any type down to 0x8000 bytes. A set can hold other types too
(other systems' records, which the title's compaction drops as dead or duplicate as usual), so it
now kills type-0x1a records only, the oldest first, and counts the other types' bytes as kept, as
gamingwithhomie/larp db0d228a (#6203, `LARP_RECORD_SET_GUARD`) does. When the other types alone
pass 0x8000 bytes the kills stop at room for the push under 0xFF00, and when they pass even that,
at room for it under 0xFFE0 (the most a set holds before its 16-bit capacity wraps); a set of
other types only is compacted and nothing of it killed. The check after the remedy takes that room
as its bound. `VICTORY_RECORD_GUARD_ANY_TYPE=1`: any type down to 0x8000, as before.

Preventive: the guard has never acted here (the fullest set seen held 0x8010 bytes in 29 min of
play in town; which types it held is not logged), so no run tells the two apart; unit tests on
mixed sets (larp's cases: a mixed set, other types past 0x8000, other types past 0xFF00, other
types only). larp's table of the set's owners by thread and its lock around the remedy are not
taken.

## The title's 1D tiling probe given a texture computer (`VICTORY_XG_1D_PROBE`, on; issue #135 point 2; 2026-12-14)

gamingwithhomie/larp #6242: the title asks `XGCreateTextureComputer` for a 1x1 1D texture with no
format (0) and no mips (0), in the 64 KiB display mode (layout 0x10a), flags 0x300000, and calls
the computer's 64 KiB tiling (slot 0x50) without looking at the result; we refused it
(`E_INVALIDARG`, the pointer not written), so the title would call through a pointer it never got
(larp: a crash at +0x344283 about 19 s in). As larp 342140d2 (#6248): that exact description gets
a computer of a one-byte element (`R8_UNORM`) and one mip, its mode kept, said once in the log;
any other description is as before (a unit test: the probe tiles in one 64 KiB tile; width 2,
format 0xFFFFFFFF or one mip are still refused). `=0`: refused, as before. Preventive: never seen
here.

## The console sampler's secondary level bias (`VICTORY_SECONDARY_BIAS=1`, off; issue #66 point 2; 2026-12-14)

The console's sampler description (`CreateSamplerX`, 27 words) has two level biases: word 11
(`LOD_BIAS`) and word 12 (`LOD_BIAS_SEC`, -2 to 1.9375), both added to the computed level on the
console. We took word 11 alone. iceboerg00/larp-amd 4.7 (5414ec2a, `LARP_SECONDARY_BIAS`, on there;
from SousaTrashBin/larp 6827d49) reads the title's upscaler bias in word 12 (about -1.58 at two
thirds of the output, -2 at half): without it textures are sampled for the render size, not the
output's, so they come out softer. With the switch the host sampler's bias is word 11 plus word
12 (the second held to its field's range, a word that is no number taken as 0, the sum to the
host's -16 to 15.99). Off by default: it changes the picture, to be judged by eye. Each new pair
of the two words (the first 16) is said in the log, with the switch off too ("samplers: the
title's level biases", `first`, `second`, `host`), which says whether the title writes word 12 at
all.

No cache keeps a sampler made the other way: a view keeps the title's 27 words (the view table
and its lock-free copy store words), the host sampler is made from them when the view is, and the
switch is read once a run. The static samplers of shader code are decoded from the shader's own
words (their bias stored in the shader cache) and do not go through this; their own secondary
bias (bits 14-19 of word 2) is still left out. To judge: the same save and settings with and
without `VICTORY_SECONDARY_BIAS=1`, at the prison and on the shores, by eye (texture sharpness),
with the log's bias pairs at hand. Done on 2026-12-14: the title writes word 12 = -1.585 at the
boat save; the films with `=1` came out 2-9 % sharper (Laplacian), and Carlos, watching both runs
on his sea-shore save, preferred the picture without it: left off.

## Processor-side switches for the pool (issue #148; 2026-12-14)

Leads from other lines for what larp does differently on the processor side, each behind a
switch, to be measured at the pool by turns.

- **`VICTORY_DSTORAGE_WORKERS=<n>`** (1 to 64; unset: 4, or one per logical processor when
  fewer; `=0`: one per logical processor, 24 here, as before): how many DirectStorage workers
  start. At the pool they compete with the list threads (142 ms of processor time a frame);
  iceboerg00/larp-amd 4.7 (`5414ec2a`, `LARP_DSTORAGE_WORKERS`) starts at most 4. The log's
  `dstorage: workers` line gives the count started. Measured (series dsw, boat save by turns,
  ray tracing on, 3 runs a side, filmed, `=4` against 24): pool 38.7 -> 39.4 fps (p90 low
  28.4 -> 28.8), its slowest 8 s 36.6 -> 37.9, café 59.4 -> 59.8, interview 83.0 -> 83.2 with
  its p90 low 65.2 -> 69.8 in each round; the films' sharpness by 10 s windows alike (no late
  textures). On by default since then.
- **`VICTORY_STREAM_PRIORITY_ONCE`** (on; `=0`: as before): the thread that maps a batch of
  pages (`XMemMapPhysicalPagesScatter`, the many-page mapper of tile mappings) asked its own
  priority at every batch, to lift it from below normal (`VICTORY_STREAM_PRIORITY`); that is a
  wineserver round trip, and the pool maps 590 blocks and unmaps 380 a frame (#111). Now a thread
  asks once, and again only after the title has set a priority since (every `SetThreadPriority`
  of the title goes through ours and counts), so a thread the title lowers again is lifted again
  at its next batch, as before; our own threads set theirs once, when they start. After
  lobomfz/VIctory-xmem `86b74851` (PR #1009), whose flag does not fall. On by default as it
  cannot change a priority the old way would have set. Measured (series spo, the same protocol,
  `=0` against on): pool 40.3 -> 40.1 fps, café 60.3 -> 60.6, the pool's slowest 8 s 36.8 ->
  37.9: neutral, kept on (a wineserver round trip less a batch).
- **`VICTORY_VIEWS_COUNT`** (diagnostics builds, on; `=0`: not counted), a count, nothing
  changes: the runtime keeps, for each physical page, the list of the addresses that show it, and
  each view that goes is searched for in its page's list under the views' lock
  (`inplace::views_gone`). The page the title shows where it has nothing is shown in more than
  64 places (`MANY_VIEWS`); lobomfz/VIctory-xmem `8c5a1dbe` (PR #1009) makes such a list a set past
  16 views (`CopyPageMappingsBatchX` fills: `job_map_ms` -5.3 % there). Every copies line (5 s)
  now says `views of physical pages let go per frame (VICTORY_VIEWS_COUNT): <n> calls <ms> ms
  (<ms> ms holding the views' lock), <n> pages' lists of views searched, <n> entries in them; the
  longest list of views of one page <n> since the last line, <n> since the start`. Read in the
  dsw runs at the boat save: 15-89 calls a frame, 0.01-0.07 ms, the longest list 9 views since
  the start: `8c5a1dbe` not ported.

## Issue #68's translator leads counted over the archive (`VICTORY_SHADER_LEADS=1`, off; 2026-12-14)

Six translator fixes from other trees waited in issue #68, each behind a count of the programs
it would change. With `VICTORY_SHADER_LEADS=1` a translation notes which of the kept cases its
program meets, once a program however often its stages run; nothing in what is translated
changes. The switch is not part of the shader cache's key, so the count runs over an empty
cache or one another build made (whose entries `victory shaders` translates again; a cache of
the same build serves them untranslated). `victory shaders` prints after its own count one line
a case, `  <programs>  programs #68.<tag> <case>  (e.g. <hash>)`, zeros included, and the first
time a program meets a case `SHADER-LEAD <tag> <hash>` on stderr:

| tag | case |
|---|---|
| 5a | a compute program without `s_barrier` where a numeric SGPR set by a straight-line arm under `s_cbranch_execz` is read by a vector instruction after EXEC is restored |
| 6a | `norm_quotient` (UNORM and SNORM codes of 2 to 16 bits) |

Counted over `shaders.rpf` (`count.sh`, `VICTORY_PORT_CBV=1`, 2026-12-14): 5a 1 program
(`e6ac855a4cddb16d`), 6a 9,764 (`ec396a1835040cda`); 195 refusals with the counters as without,
and no translation changed by them. Leads 1 to 4 were counted at 0 programs over the archive
(1: `widen` taking a branch wave-wide around an `s_barrier` in a group of several console waves,
larp #5980; 2: blocks the entry does not reach left by `ir::build`, `thread_edges` and the
second forms, xmem bf0cb2a7; 3: inline floats in 64-bit operands and in 16-bit integer
operations, xmem #1072 and #1088; 4: `image_sample_d` with A16 and `_g16` samples, xmem #1102),
and were not ported, by #68's rule (a count of 0 is noted and the lead stops there).

Lead 5 as ported: in a compute program without `s_barrier`, the skips 5a finds are taken
wave-wide from the first try (`widen` from those branches), so the arm's scalar code runs for
the whole console wave once a lane enters, as on the console; where that does not translate,
the per-lane form as before. `VICTORY_WAVE_WIDE=0` turns it off; a console wave run as two
host waves goes this way only with `VICTORY_WAVE_WIDE=1` (the form with group barriers in
branches). Lead 6: `VICTORY_NORM_SPLIT`, below.

### `VICTORY_NORM_SPLIT` (on; `=0`: as before)

A normalized buffer code of 2 to 16 bits (UNORM, and SNORM to 17 bits) becomes the float
nearest to `code / (2^w - 1)`, which the title truncates back to the code. That quotient was
built in integers (`norm_quotient`, and `exact_norm` for 11 and 12 bits: multiplies,
divisions and remainders); with the switch on it is `fma(f, hi, f * lo)`, `hi` being
`1 / (2^w - 1)` with its low `w` significand bits cleared so that `f * hi` is exact (larp
PR #5515, fd9ea6be). Every code of every width gives the same float, fused or not
(`norm_quotient_tests`, all 131,068 codes). Our DXIL carries no fast-math flags, so
dxil-spirv marks the multiply `NoContraction` and makes the multiply-add `GLSL.std.450 Fma`;
the two `normalized_*` readbacks of `valu_tests.rs` are the check on the card. The shader
cache keys on `=0`. Measured on 2026-12-14: the three `normalized_*` tests pass on the card
(RADV) with the split and with `=0`; boat save by turns, ray tracing on, filmed, warm caches,
`=0` against on, 6 rounds (series nrm 2-4 and nrn): pool 40.8 -> 41.0 fps (p90 low 29.9 ->
30.3), café 61.3 -> 61.0, interview 86.1 -> 85.6, the films alike: neutral, on.

## Guards for more recording threads (`VICTORY_PHASE_QUEUE_WAIT`, on; `VICTORY_CHUNK_TIMES`, off; issue #149; 2026-12-14)

After Edynu/larp-amd-rdna (e8a86d35f, 790d789bf, 03205382c), whose phase order froze the frame
with more recording threads. Three guards in `crates/victory-hle/src/phase_times.rs`, every
byte they rely on compared with the image first:

- The heavy-phase-first order (`VICTORY_PHASE_ORDER`) reads the title's spare command-buffer
  tokens (the word +0x9c3d7ec that `cmd_chunk_new` reads at +0x49ed) at each take, and moves no
  job while fewer than 16 are left: a moved job that finds no chunk waits for one the jobs behind
  it hold. The least seen, the moves left out, the ring's highest count and the full waits are
  written with the order's line every minute.
- A push onto the ring of 128 render jobs (+0x9c3ba30, count +0x9c3be50) found full by the
  title's three checks (+0x43c3155, +0x43c3b46, +0x43c3c7c) drops the job in the title; here the
  check calls a stub that lets go of the ring's lock, yields, sleeps 1 ms after 64 turns and takes
  the lock again until there is room (`VICTORY_PHASE_QUEUE_WAIT`, on; `=0` leaves the drop). A
  line says when the ring passes 96, 112 and 120 jobs.
- `VICTORY_CHUNK_TIMES=1` (off): every call of `cmd_chunk_new` timed on its thread, with the
  spare tokens at its entry, written with the order's line.

At the boat save, ray tracing on, 5, 6 and 8 threads (the runs of the next section): the spare
tokens fell to 6 to 12 in every run, with five threads as with eight; no move was left out (none
was due then); the ring held 77 jobs at most and was never full. The guards are on in every run
below, on both sides.

## More recording threads than the title's five (`VICTORY_RECORDING_THREADS`; issue #148; 2026-12-14)

The title records its render phases' lists on five threads (`frame_subrender_worker_main`),
and some fifty static arrays have an element per thread, addressed by an index byte in the
thread's TLS block. larp starts eight, and its eight against five were about 3.5 fps of its lead
at the boat save's pool on this machine (47.7 -> 51.2 fps). Its form is ported here as it is
(`crates/victory-loader/src/recording_threads.rs` and the loader's `relocate.rs`, `replay.rs`,
`after.rs`, `detour.rs`): the 52 arrays moved near the image with room behind them and every
instruction that addresses one aimed there (each array's count of instructions compared with
the table), the 100 setters that change the five elements detoured to run again for the added
threads, the objects with arrays by thread made longer, the contexts' slot mask, the rank
bounds, the waiter's tag and the index byte given widened, and the count patched last; a step
that fails leaves the count at five. Async compute is turned off by the title's own switch, as
larp does: its contexts would need more track slots than the title has. The retail build only.

`VICTORY_RECORDING_THREADS`: unset or `5`, the title's five; `6` to `8`; `auto`, 8 from 24
logical processors, 6 from 20, else 5 (after lobomfz/VIctory-xmem 5f7d73b9, where eight on 16
were worse). The guards above (issue #149) come first. With more threads, the minute line of
the phase order also gives the count and how many times the setters ran again.

Boat save, ray tracing on, filmed, by turns; fps (p90 low), each round's numbers:

| | pool | café | interview |
|---|---|---|---|
| 5 threads, async compute off | 40.5, 40.4 (30.3, 29.7) | 61.5, 62.0 | 88.0, 88.5 |
| 8 threads | 39.4, 39.2 (27.9, 28.4) | 61.1, 61.9 | 87.5, 88.2 |
| 5 threads, async compute off | 39.6, 40.4 (28.9, 30.2) | 61.0, 62.0 | 87.9, 88.0 |
| 6 threads | 40.2, 39.9 (29.8, 28.2) | 61.8, 62.1 | 87.8, 88.9 |

Eight threads lose about 1 fps at the pool (its p90 low 2 fps) in both rounds, six change
nothing; the café and the interview do not move. The pool is held by the card here (99-100 % in
the films' overlay), and so is not the recording. Against the title as it is (5 threads, async
compute on), one round: pool 36.6 -> 29.1, café 59.3 -> 61.4, interview 82.9 -> 87.0. What
moves the café and the interview is async compute off, the same switch alone, five threads, three
rounds (`VICTORY_TITLE_ASYNC_COMPUTE=0`): pool 35.9 (23.7) -> 37.8 (25.8), ahead in two rounds
of three; café 61.0 -> 62.0 and interview 85.9 -> 88.1, ahead in all three, but the interview's
p90 low 70.1 -> 65.4 in all three. Films alike. VRAM (sysfs): at most 14.2 GiB with eight
threads, 13.6 with five, the median 11.5 for both. Eight loads with more threads (six at eight,
two at six), no hang, no line from the card. Left at five: unset, the title is untouched. Not
looked at: the recording threads' own times at the pool, and the town driven by hand, where the
frame may wait on the processor more.

## The title's asynchronous compute off by default (`VICTORY_TITLE_ASYNC_COMPUTE=1`: on, as the title has it; issue #148; 2026-12-14)

The store of 1 at title+0x19f4f78 stores 0 (see issue #111 above, where it was tried with ray
tracing off at the car park and found slower): the title records its lighting and other compute
work in the drawing queue's lists instead of a second queue that waits on the first's fences.
With ray tracing on, at the boat save, five recording threads, filmed, by turns, three rounds
(series asy), fps (p90 low) per round:

| | pool | café | interview |
|---|---|---|---|
| on, as the title has it | 35.2, 31.1, 41.3 (23.0, 18.5, 29.5) | 60.6, 61.2, 61.1 | 85.6, 85.6, 86.4 (70.7, 71.5, 68.2) |
| off | 40.3, 33.8, 39.4 (29.6, 19.7, 28.2) | 61.6, 62.1, 62.4 | 88.0, 88.2, 88.2 (65.3, 65.1, 65.9) |

The café and the interview ahead in every round, the pool in two of three (the other sessions'
load moved it most); the interview's p90 low lower in every round. Off by default at Carlos's
word. More recording threads (`VICTORY_RECORDING_THREADS`) turn it off in any case.

