# Check hachistep with hachiware

[hachiware](https://github.com/lumirth/hachiware) checks hardware behavior through
guest programs and complete firmware sessions. `tools/hachiware_adapter.py` connects
hachistep to it. Reuse existing coverage; add a check for a bug fix only when it
exposes a genuine behavioral gap.

CI runs the full diagnostic suite from a pinned hachiware revision when core or
adapter code changes. Each run retains its results in the `hachiware` artifact.
Desktop changes get native builds and runtime session tests on macOS, Windows, and
Linux.

## Check desktop sessions

Run the runtime session tests without retail firmware:

```sh
cargo test --manifest-path desktop/Cargo.toml --workspace --locked
```

They run small H8/300H programs through `hs-runtime`, the session layer the desktop
uses: an imported EEPROM left untouched while the session document carries the
work through a firmware rebuild, an earlier version's `.hachistep` file applied on
import, every session kept at quit and reopened without firmware, a current
document kept as a link, a document changed elsewhere never overwritten by a kept
copy or autosave, a quick-look launch keeping nothing, nothing held after opening,
a failed save leaving the walker open, a faulted walker still closing, and slots
with undo that leaves a linked peer alone and refuses other firmware.
Check windows, menus, audio output, and melonDS links by hand on each platform.

## Check hardware behavior

Build hachistep in release mode using the [build guide](build.md). From the parent of
that checkout, clone hachiware beside it and run the diagnostics:

```sh
git clone https://github.com/lumirth/hachiware.git
cd hachiware
uv run bench.py run --skip-workloads --out out/diagnostics \
  --target hachistep ../hachistep/tools/hachiware_adapter.py ../hachistep/target/release/hachistep
```

hachiware needs Python 3.10 or newer; `uv run` selects its configured version.
The report groups results by hardware block. For a narrower investigation, the
[diagnostic guide](https://github.com/lumirth/hachiware/blob/main/docs/diagnostics.md)
shows how to select a case and inspect its observations.

## Check a continuation

A session captured while the firmware saves has to continue exactly: the capture
holds the EEPROM transaction and write cycle under way, and the resumed walker has
to match one that never stopped. From the hachiware directory:

```sh
uv run session.py --firmware /path/to/firmware.bin --eeprom /path/to/eeprom.bin \
  --quick --chunk-us 1000 --out out/sessions \
  --target hachistep ../hachistep/tools/hachiware_adapter.py ../hachistep/target/release/hachistep
```

The runner compares state and event history with uninterrupted execution. The
[session guide](https://github.com/lumirth/hachiware/blob/main/docs/sessions.md)
covers image requirements and gameplay checks.

## Measure the affected work

The [benchmark guide](https://github.com/lumirth/hachiware/blob/main/docs/benchmark.md)
compares individual workload speeds with PocketWalker. Keep the whole table when
reporting a result, so a gain in one workload doesn't hide a cost in another. The
behavioral result stays beside each speed. Every command needs a new output directory.

## Check save states

`save_state_check` captures save states at twelve points through each hachiware
guest, and through its own guest that programs flash in pulses too short to
change a byte, loads them and runs both walkers on with the same inputs; RAM, display,
registers, flash, EEPROM, sensor calibration and every event must match, and
capturing the loaded walker must give the same bytes. CI runs it.
Build the fixtures with `python3 build.py out/fixtures` in hachiware, then:

```sh
cargo run --release -p hs-core --example save_state_check -- ../hachiware/out/fixtures
cargo run --release -p hs-core --example save_state_check -- firmware.bin save.bin
```

The second form does the same through a retail session with menus and a walk.
`--strip hosc,hbma,hlcd,hfla` first removes those [model refinements](save-state.md#model-refinements),
as a reader without them sees the state, and reports how continuations diverge
instead of failing. `refinement_check` measures the same on retail firmware
through a walk of a given length, comparing steps, watts, RAM, EEPROM and display
memory at the end:

```sh
cargo run --release -p hs-retail --example refinement_check -- firmware.bin save.bin \
  ../hachiware/sessions/retail/walking.csv 65
```

A capture may be refused only while a guest holds a test fixture or for the work
version 1 cannot hold (a power change, an IIC2 transfer, flash programming); any
other refusal fails the check.

`tools/pwstate.py` checks that the specification describes the format: after
changing the format, regenerate `tools/pwstate-fixtures` with the
`pwstate_fixtures` example, then judge and rewrite each fixture. Every fixture
must load and rewrite identically:

```sh
for f in tools/pwstate-fixtures/*.pwstate; do
  python3 tools/pwstate.py check "$f" && python3 tools/pwstate.py rewrite "$f" /tmp/out.pwstate
done
```

## Check retail catch-up, infrared bytes and the C interface

These run the retail firmware from your own images:

```sh
cargo run --release -p hs-retail --example rom_check -- firmware.bin save.bin...
cargo run --release -p hs-ir --example peer_bytes -- firmware.bin save-with-pokemon.bin 3
cargo build --release -p hs-ffi
cc -std=c11 -I crates/hs-ffi/include crates/hs-ffi/examples/walker.c \
  target/release/libhachistep.a -o walker && ./walker firmware.bin save-with-pokemon.bin
```

`rom_check` compares instant catch-up with the firmware running through the same
hours. `peer_bytes` carries peer play over bytes, then plays again replacing both
walkers by their loaded save states every 3 ms, mid-transfer included. `walker` is a frontend loop
over the C interface: peer play over bytes, a save state loaded and run beside the
original, and catch-up. Each exits nonzero on a mismatch.
