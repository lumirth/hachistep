# Check a change to hachistep

Choose the smallest check that can expose the failure. Reuse completed
checks unless the change or a new observation invalidates them.

## Check desktop sessions

Run the desktop tests without retail firmware from the hachistep checkout.

```sh
cargo test --manifest-path desktop/Cargo.toml --workspace --locked
```

Use these tests for save and recovery behavior, firmware changes, linked
walkers, slots, and undo. The runtime tests run small H8 programs. They
don't drive native windows.

For a change to file opening, use copies of two saved walkers on each
affected platform.

1. Open the first `.hachi` file from the file manager. Check that the walker runs.
2. Reopen it from **File → Open Recent**. Check that the same window comes
   forward without a second walker or an empty launcher.
3. Open the second file. Check that both walkers remain open.
4. Close both walkers. From a new window, select the first file under **Recent**.
   Check that the launcher becomes the walker.

Check native menus, audio, installers, and melonDS links on the platforms
a change affects. CI builds and tests the desktop on macOS, Windows, and Linux.

## Check hardware behavior

[Build the release CLI](build.md#build-the-core-and-cli).
From the parent of the hachistep checkout, clone [hachiware](https://github.com/lumirth/hachiware)
beside it. Use Python 3.10 or newer. `uv run` selects the configured version.

```sh
git clone https://github.com/lumirth/hachiware.git
cd hachiware
uv run bench.py run --skip-workloads --out out/diagnostics \
	--target hachistep ../hachistep/tools/hachiware_adapter.py ../hachistep/target/release/hachistep
```

Find the affected hardware block in the report. To isolate a case, follow
the [diagnostic guide](https://github.com/lumirth/hachiware/blob/main/docs/diagnostics.md).
For changes to the core or adapter, CI runs a pinned revision of hachiware.
Download the `hachiware` artifact for the results.

## Check a continuation

From the hachiware directory, compare a resumed walker with an uninterrupted
run. For example, saving during an EEPROM write must preserve the transaction
and the remaining write time.

```sh
uv run session.py --firmware /path/to/firmware.bin --eeprom /path/to/eeprom.bin \
	--quick --chunk-us 1000 --out out/sessions \
	--target hachistep ../hachistep/tools/hachiware_adapter.py ../hachistep/target/release/hachistep
```

Compare both state and event history. See the [session guide](https://github.com/lumirth/hachiware/blob/main/docs/sessions.md)
for image requirements and gameplay checks.

## Measure performance

Follow the [benchmark guide](https://github.com/lumirth/hachiware/blob/main/docs/benchmark.md).
Use a new output directory for each run. Report the complete table with
each workload's speed relative to PocketWalker and its behavioral result.
A faster workload can hide a regression elsewhere.

## Check save states

In hachiware, run `python3 build.py out/fixtures`. Return to the hachistep
checkout and run the guest comparison. For a retail walk with menus, use
the second command with your own images.

```sh
cargo run --release -p hs-core --example save_state_check -- ../hachiware/out/fixtures
cargo run --release -p hs-core --example save_state_check -- firmware.bin save.bin
```

The guest check captures at twelve points per guest. It also covers short
flash pulses that leave charge without changing a byte. CI runs this check.

After loading, the original and restored walkers must agree on RAM, display
RAM, registers, flash, EEPROM, sensor data, and every event. A second capture
must reproduce the same bytes. Only an active test fixture, power change,
IIC2 transfer, or flash operation can excuse a refused capture.

To check a reader that skips [model refinements](save-state.md#model-refinements),
insert `--strip hosc,hbma,hlcd,hfla` after `--` and before the file paths.
This mode reports divergence instead of failing on it.

### Check the file format independently

After a format change, generate new fixtures in a fresh directory. Keep
[released fixtures](../tools/pwstate-fixtures/README.md) for compatibility checks.

```sh
mkdir -p out/new-fixtures
cargo run --release -p hs-core --example pwstate_fixtures -- ../hachiware/out/fixtures out/new-fixtures
```

Check both sets with the independent Python reader. Each file must pass
validation and reproduce the input byte for byte.

```sh
mkdir -p out
for f in tools/pwstate-fixtures/*.pwstate out/new-fixtures/*.pwstate; do
	python3 tools/pwstate.py check "$f" || exit 1
	python3 tools/pwstate.py rewrite "$f" out/rewrite.pwstate || exit 1
done
```

## Check retail catch-up, infrared bytes and the C interface

Use your own retail images. For the infrared and C examples, use a save
with a Pokémon on a stroll. Each check exits nonzero on a mismatch.

```sh
cargo run --release -p hs-retail --example rom_check -- firmware.bin save.bin
cargo run --release -p hs-retail --example input_check -- firmware.bin save-with-pokemon.bin
cargo run --release -p hs-ir --example peer_bytes -- firmware.bin save-with-pokemon.bin 3
cargo build --release -p hs-ffi
cc -std=c11 -I crates/hs-ffi/include crates/hs-ffi/examples/walker.c \
	target/release/libhachistep.a -o walker
./walker firmware.bin save-with-pokemon.bin
```

- `rom_check` compares catch-up with the firmware running through the same hours.
- `input_check` needs a registered walker with sound on. It checks the
  menu selections after short taps and short releases across a full redraw
  period, then compares the device output across host call intervals.
- `peer_bytes` compares peer play with a run that reloads both walkers every
  3 ms, including during a transfer.
- `walker` exercises peer play, a restored walker alongside its original,
  and catch-up through the C interface.
