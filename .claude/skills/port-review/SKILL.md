---
name: port-review
description: Judge, port and review a change taken from another VIctory line (larp, Darner, foxhound, xmem, ReVIctory...) or a pull request into linux-wine. Use before porting a commit, when reviewing a diff or a PR, and before merging a long-diverged branch.
---

# Port and review a change

Gathered from the review rules of larp, Darner, ReVIctory and Revive (read 2026-12-16) and from our own ports.

## Should it land? (before reading line by line)

- Is it needed here: our platform (Wine, vkd3d-proton, RADV, 64-lane waves), our scenes? NVIDIA-only or Windows-only changes stop here.
- Is it already here under another name? Search the mechanism (the symbol, the file, the pass), not only the switch: rejects and reverts get renamed.
- Is there a smaller fix? Does it overlap an open issue or another branch?
- Its shader-cache effect: none, partial, or all. A `Cargo.lock` change empties all of it.
- Verdict: **port**, **port with changes**, **park** (it works but costs, or waits for a measurement), or **decline** (with the reason, in the issue).

## Porting

- Work in a worktree of your own, never in the main checkout or another session's.
- Read the other repository; never build or run its tree. Its `build.rs` and scripts would run on our machine.
- Keep our code and add their mechanism. Adapt the calls, and keep a switch back to the old behaviour.
- Their docs stay theirs. Our README Credits get their line in the same commit.
- Look for the follow-ups of a ported commit: a later message that cites its sha, or the same pass a few days later in the same repository and in the lines that copied it.

## Merging long-diverged branches

- Resolve with `git -c merge.conflictStyle=zdiff3`, hunk by hunk against the base. A side that compiles is not thereby right.
- A merge with no conflicts is not proof: read both sides of every file both changed.
- Run destructive git alone, after reading the previous command's result. Save `git diff HEAD` before removing a worktree by force.
- Commit with explicit paths (`git commit -- <paths>`): other agents may have staged files.

## Reviewing

Findings come in four levels:
- **blocker**: wrong output, a card fault, a hang, data loss;
- **should**: a real cost or risk worth fixing now;
- **nit**;
- **latent**: unreachable today. Name its trigger. It never holds the change.

Questions to ask:
- Does a fast path that can fall back count its fallbacks, and does the log show which path ran?
- Does every wait on the card have a bound and a log line?
- Does arithmetic that sizes or addresses memory use `checked_*`, while the title's own arithmetic is reproduced with `wrapping_*`? A saturated offset is a plausible wrong address.
- Does a resource outlive every submission that can reference it, enforced in code and not in a comment?
- Do shared `repr(C)` structs carry const asserts on size and offsets?
- Does a replacement shader keep the original's types, view formats and arithmetic, with every deviation stated?
- Does the test fail without the change? For queued, cached or deferred state, is a second event tested?

Separate problems the change brings from those that were there before it. End with what you did not check.
