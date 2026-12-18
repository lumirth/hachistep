# What hachistep emulates

A firmware build can draw the right screen even when the emulator gets
the hardware wrong. The next build might read a register in a different
order or depend on an interrupt that the first build ignored.

That's why the core models the Pokéwalker board. Retail firmware is one
program the board runs. A custom image gets the same device behavior.

## Where the core ends

The frontend supplies physical inputs and decides how far to advance
device time. It also decides how to display the LCD and carry infrared
signals between devices.

A feature such as clock catch-up depends on what a particular firmware
does with elapsed time. Keeping that knowledge in `hs-retail` lets a
frontend offer catch-up without imposing retail rules on other firmware.
See [Embed hachistep](api.md).

## What a passing test establishes

Three different questions matter when a walker resumes.

- **Hardware fidelity.** Does the walker behave like the board? Component
  manuals, board investigations, and `pw` support the [hardware interpretations](hardware.md).
  When evidence leaves a choice open, the notes or the relevant code explain it.
- **Continuation.** Does hachistep give the same result after a save and
  load as it does without interruption? For a state it can capture, the
  same inputs must produce the same behavior across host call intervals,
  native builds, and WebAssembly.
- **Interchange.** What can another emulator reconstruct? The [file format](save-state.md)
  separates required device state from optional model details. A reader can
  load a file without reproducing every oscillator phase.

[hachiware](testing.md) keeps guest programs, complete firmware runs, and
expected results together so other emulators can run the same experiments.
This repository supplies the emulator and its adapter.

## How speed and complexity affect a change

The goal is one accurate execution path that runs at least ten times as
fast as PocketWalker on every hachiware workload. That's a target, not a
reason to compromise hardware behavior. Measurements need both everyday
walks and sustained device activity.

A growing patch is a reason to look for a simpler design. Several special
cases can signal a missing hardware rule. Extra code earns its place when
it explains a real distinction or prevents a demonstrated failure.
