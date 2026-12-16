---
name: render-fault
description: Find the cause of a picture fault in VIctory on Linux (too dark, wrong tint, blocks, black areas, flicker, missing light or shadow) by measuring it, ruling out our own switches, walking the pass chain back from the bad pixels and reading values, not pictures. Use when a screenshot or report shows something the real game draws differently and nothing in another repository already fixes it.
---

# Investigate a render fault

The method comes from kcdev1/victory-linux-native's `investigate-render-fault` skill (read 2026-12-16), adapted to our tools. In that line, bounce light came out twice too dark because the translator cut `PS_IntegrateEnvBRDF`'s 1,024-sample loop at the stage's cap. A guess about tone mapping would never have found it. Its numbers did: bounce-lit walls in the prison cell went from 0.39-0.61 of the real game to 0.84-0.98 once the loop ran whole.

Do the steps in order. Each step either closes the question or names the next place to look.

## 0. Already seen elsewhere?

Search our issues and the other lines' fixes first (skill `victory-fix-bug`, step 2, if you have it). A fault that follows a recent port is most often the port itself, missing a follow-up commit.

## 1. Measure it

- Get a reference: the real game's picture of the same place and light, or our own picture from before the regression.
- Compare in **linear light**, by region, as a ratio (real / ours), not in L* or by eye. In L*, a gap of 30-50 % was really a factor of 1.6 to 2.6 in light.
- Split the regions into those lit directly and those lit by bounce or ambient light. The split separates "light is missing" (one class off) from "the tone curve is off" (both off by the same factor), and a scale error from a hue error.
- Write the numbers down: they are the verdict of step 8.

## 2. Rule out our own changes

- Read the run's log: the active `VICTORY_*` switches, the stand-ins, the refusals, and the passes reported dropped (a first-use pass whose pipeline was not ready in time is dropped and not run again; see `VICTORY_COMPUTE_WAIT_MS` and `VICTORY_SCREEN_WAIT_MS` in `crates/victory-gpu/src/pipeline/make.rs`).
- Make one short run per suspect switch with that switch at its other value, **one setting for the whole run**. A/B phases inside one run carry a picture fault across phases through the game's temporal filters.
- A switch whose log line is missing in a run makes that run void, not negative.

## 3. Walk the pass chain back

Record the frame (`VICTORY_RECORD`, `docs/replay.md`), then use `victory replay` on it:
- `--pixel <x>,<y>` names every command that changed that pixel, with its pipeline, shader hashes and the values before and after.
- `--listing` and `--flow` show what each dispatch or draw had bound.
- `--watch` and `--slots` show who wrote a buffer's words and which heap slots a command reads.

Start at the program that writes the bad pixels and go back through its inputs. A texture read with no writer in the frame is a table drawn once, earlier (often at load). Record a frame from early on too.

## 4. Read values, not pictures

For each input of the suspect pass, read numbers and check them against physics:
- a unit normal has length 1;
- a split-sum (DFG) table is about 1 at normal incidence;
- an exposure pair multiplies to about 1;
- a depth lies within the near and far planes.

The first wrong input moves the search one pass back. When every input is right and the output is wrong, the fault is in this program's translation.

## 5. Read the program

Disassemble the program (`docs/replay.md`'s `--shaders`, DXC on the captured DXIL, vkd3d-proton's SPIR-V). Known suspects in our translator:
- loops cut at the stage's cap (`loop_cap` in `crates/victory-shader/src/emit/lower.rs`), see issue #68 point 1;
- output modifiers;
- lanes outside EXEC;
- denormals;
- fast-math flags.

## 6. Run the console code on chosen pixels, if you can

When two readings of an instruction are both plausible, compute the pixel each way by hand or in a unit test, and see which one matches the dump. Do it before you change the translator.

## 7. Agents, if you use them

- Read-only agents can work in parallel: one per host mechanism (a refuter checks each verdict), or two blind tracers of the same shader term (one going back from the output, one forward from the inputs) whose results you reconcile factor by factor.
- Every agent cites `file:line`.
- No agent launches the game or opens the card.

## 8. Close

- The fix goes behind a switch, with a unit test that fails without it (red, then green).
- The verdict is step 1's ratios measured again, plus someone's eye.
- Write the cause and the numbers in `docs/linux-wine.md`. A dead end gets its line there too, so nobody walks it again.
