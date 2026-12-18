# Run firmware with the CLI

Use the CLI to replay the same inputs against different firmware builds,
inspect a fault, or resume a saved walker. For interactive use, open the
[desktop app](frontend.md).

[Build the release CLI](build.md#build-the-core-and-cli) first. Run these
commands from the checkout. Use a new path for each output. Keep private
images in the ignored `inputs/` directory or supply paths outside the checkout.

## Capture the screen after ten seconds

Use a 49,152-byte firmware image and a 65,536-byte EEPROM image.
In the examples, replace `firmware.bin` and `eeprom.bin` with your paths.

```sh
mkdir -p out
./target/release/hachistep run --firmware firmware.bin --eeprom eeprom.bin \
	--milliseconds 10000 --out out/session
```

Open `out/session/report.json` to check the time reached, input identities,
execution counters, and any fault. The directory also contains the persistent
images and `frame.pgm`, the LCD's final pixel drive values.

To see the screen with a display tint, run the preview tool and open
`out/session.html` in a browser.

```sh
python3 tools/preview.py out/session/frame.pgm --out out/session.html
```

## Replay button presses

Save these two lines as `inputs.csv`. The center button goes down at one
second and comes up 100 ms later.

```csv
1000000,buttons,0,1,0
1100000,buttons,0,0,0
```

```sh
./target/release/hachistep run --firmware firmware.bin --eeprom eeprom.bin \
	--input inputs.csv --milliseconds 10000 --out out/buttons
```

CSV timestamps use **microseconds**. The run endpoint uses **milliseconds**.
Both start at device time zero. An event exactly at the endpoint belongs
to the next run.

Put rows in time order. Assign each property at most once per timestamp.
A value stays in effect until the next change. See the [input records](cli-reference.md#input-records)
for motion, power, infrared, and pin inputs.

## Capture audio and traces

Add `--audio` for mono, 48 kHz, signed 16-bit PCM.

```sh
./target/release/hachistep run --firmware firmware.bin --eeprom eeprom.bin \
	--input inputs.csv --milliseconds 10000 --out out/audio --audio out/session.wav
```

For timestamped events, add `--trace out/events.txt`. Set `--trace-limit`
to cap the number of records. Check `trace_complete` before assuming the
file covers the whole run. The text format can change between revisions.

For CPU accesses, [build with tracing](build.md#trace-bus-accesses) and
add `--bus-trace`. To stop at an address or inspect memory, see the
[debugger options](cli-reference.md#initial-conditions-and-inspection).

## Continue a saved session

Save at ten seconds, then run to twenty seconds. Use `20000` for the
second endpoint. Repeating `10000` would request a time you've already reached.

```sh
./target/release/hachistep run --firmware firmware.bin --eeprom eeprom.bin \
	--milliseconds 10000 --save-state out/walker.pwstate
./target/release/hachistep run --load-state out/walker.pwstate \
	--milliseconds 20000 --out out/continued
```

Check `save_state_time` for the actual capture time. Finishing the current
instruction can add a few hundred microseconds on the subclock.
To continue a replay, pass the same CSV to both runs. The second run skips
events the first already applied.

If the [state](save-state.md) omits flash, supply the matching `--firmware`.
Supplying only firmware and EEPROM starts a fresh device and loses the
saved RAM and clock.

## Connect two devices

Use a separate EEPROM and input timeline for each walker. Both start at
time zero with the same firmware.

```sh
./target/release/hachistep link --firmware firmware.bin --eeprom first.bin \
	--peer-eeprom second.bin --input first.csv --peer-input second.csv \
	--delay-us 1 --milliseconds 12000 --out out/link
```

Look in `out/link/peer/` for the second walker's captures. The optical
delay in microseconds also limits how far one walker can run ahead.
This keeps either walker from running past an incoming pulse.
