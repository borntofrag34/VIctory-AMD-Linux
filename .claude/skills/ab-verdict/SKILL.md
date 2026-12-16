---
name: ab-verdict
description: Plan, check and judge a VIctory measurement on Linux (fps A/B of a switch, before/after of a build, a picture check) so that the verdict holds. Use before launching any measured run or series, and before writing "gain", "neutral", "slower" or "fixed" in a commit, issue or report.
---

# A measurement whose verdict holds

These rules come from failures logged in several VIctory lines (leotux, larp, mandy, wine-city, xmem, NVIctory, Vice-Tay; read 2026-12-16) and in ours.

## Before the run: write the conditions down

Write this before launching:
- the commit of each side and its exe's date (a stale exe is the most common void run);
- the exact switches of each arm, and which launcher sets which defaults (a launcher's own default can override the arm, and a second `REPO=` on a series line wins);
- the scene and the seconds that will be read;
- whether the caches are warm or cold (shader cache, pipelines);
- **the prediction**, with the figures expected, after reading every earlier run that changed the same thing;
- what would void the run.

A diagnostic run (timing, DRED, captures saved) and a progress run do not compare, even when the line reads the same. `VICTORY_GPU_TIMING` and `VICTORY_D3D12_DRED` slow the frame. Saving frames costs several ms a frame.

## During the run

- Nothing else builds, copies or deletes on the machine. Another process's load spoils timings even when it is niced.
- Keep the window being measured free of pipeline creation: cold shader compilation invalidates an fps comparison. Read past the warm-up, or warm both sides first.
- Measure in the 3D world (thousands of draws, the camera moving), never in menus or while loading.

## Reading it

- **Void, not negative:** an arm whose switch's own log line is missing, or reads another value, is void.
- **Time classes apart:** bursts (card idle, pool busy), seconds when the title is asleep, and the sustained window. One median over all three says nothing.
- **Fit on the scene's load:** in town the frame follows the draws, which drift from phase to phase. Fit on draws plus the switch (`VICTORY_AB` within one run, both orders), not on the medians alone.
- **Lows:** a 1 % or p90 low comes from individual frame intervals. A summary built from logged per-window percentiles is a median of window p99s; say which one you report.
- **Hitches:** report the longest interval and the counts above 50, 30 and 15 ms. A run with a missing interval is incomplete, never passed.
- Noise: separate runs of the same thing lie a few % apart. A change under about 5 % needs the in-run A/B, or both orders balanced over several pairs.
- Record every excluded run and the reason it was excluded.

## Verdict

- Tag it **MEASURED (n runs, which logs)**. One run can refute a claim; three come before stating a duration or a threshold.
- In fps, before -> after, with the p90 low.
- The picture: the numbers have improved while the picture broke, twice in one line and once here (a black world that looked fast). Check the frames or a film of the scene, one setting per run.
- Say what was not checked.
- A neutral change that acts (its counters move, no fault, no fps lost) stays on. Never require a gain.
- A regression is reverted first. Do not stack speculative fixes on it.
