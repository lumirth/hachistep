# Embed hachistep

Use `hs-core` to run Pokéwalker firmware in your application. The core keeps
device time. Your application decides when to run it, how to display the
screen, and which inputs to send.

For C and other languages, see [the C interface](#use-the-c-interface).
For individual Rust methods, run `cargo doc -p hs-core --no-deps --open`
from the hachistep checkout.

## Run firmware and draw the screen

Start with a Rust binary project next to the `hachistep` directory.
Add this entry under `[dependencies]` in your project's `Cargo.toml`.

```toml
hs-core = { path = "../hachistep/crates/hs-core" }
```

Put two raw images beside `Cargo.toml`. Name the 49,152-byte flash image
`firmware.bin` and the 65,536-byte EEPROM image `eeprom.bin`.

Save this program as `src/main.rs`. It runs the device for ten seconds and
writes the screen to `frame.pgm`.

```rust
use hs_core::{Images, Machine, Time};
use std::{error::Error, fs, io::Write};

fn main() -> Result<(), Box<dyn Error>> {
	let firmware = fs::read("firmware.bin")?;
	let eeprom = fs::read("eeprom.bin")?;
	let mut machine = Machine::new(&Images::new(&firmware, &eeprom)?)?;

	machine.run_until(Time::from_micros(10_000_000), &[], &mut ())?;

	let mut pixels = [0u8; 96 * 64];
	machine.display(&mut pixels);
	let mut frame = fs::File::create("frame.pgm")?;
	frame.write_all(b"P5\n96 64\n255\n")?;
	frame.write_all(&pixels.map(|drive| 255 - drive))?;
	Ok(())
}
```

Run `cargo run --release` and open `frame.pgm`. A higher LCD drive value
means a darker pixel. PGM uses the opposite scale, hence `255 - drive`.
For a live display, map the same buffer to your texture's palette.

## Schedule input

`run_until` takes an **absolute device time**. After a run to ten seconds,
a run to eleven seconds advances the device by one second. The call is
synchronous. Pace the calls against the host clock if you want real time.

Insert this block after the first `run_until` call. It holds the center
button for 100 ms, then runs to the eleven-second mark.

```rust
use hs_core::{Buttons, Input, TimedInput};

let inputs = [
	TimedInput {
		at: Time::from_micros(10_000_000),
		input: Input::Buttons(Buttons {
			center: true,
			..Buttons::RELEASED
		}),
	},
	TimedInput {
		at: Time::from_micros(10_100_000),
		input: Input::Buttons(Buttons::RELEASED),
	},
];
let result = machine.run_until(Time::from_micros(11_000_000), &inputs, &mut ())?;
let remaining = &inputs[result.inputs_consumed..];
```

Keep inputs in timestamp order. Group changes at the same instant.
Each value stays in effect until another input changes it.

The endpoint is exclusive. An input at exactly eleven seconds belongs to
the next call. Pass only `remaining` to that call, even if the run stopped early.

For keyboard or touch input, keep one `hs_retail::LiveButtons` per walker
and call its `run_until` with the machine as the first argument. In C, pass
`HS_RUN_LIVE_BUTTONS` on every `hs_run_until` during play. The adapter lets
the retail firmware sample a short press or release before the next one.
It can hold one more tap for up to three scan periods. Chords, wake holds
and other firmware use the supplied levels directly.

On focus loss, discard the adapter and send released buttons through a raw
run. Use raw runs for recordings of the physical pins. A clone can keep
pending taps in memory. Save files contain only the device state.

## Save states

Choose what you need to keep.

| Goal | What to keep | What happens on resume |
| --- | --- | --- |
| Undo or look ahead in memory | Clone the machine and keep the input cursor | Execution resumes at the same instant, even during a transfer. Discard queued audio and recreate the audio renderer. |
| Close and reopen a running walker | Capture a [save state](save-state.md) | RAM, the clock, and supported work in progress survive. |
| Simulate a battery change | Pass `machine.images()` to `Machine::new` | Flash, EEPROM, persistent status bits, and sensor calibration survive. RAM and the clock reset. |

### Capture and resume

Insert this block after the input example. It saves the walker and resumes
it from disk before drawing the screen.

```rust
use hs_core::SaveOptions;

let (saved, state) = machine.capture(remaining, &mut (), &SaveOptions::default())?;
fs::write("walker.pwstate", state)?;
let machine = Machine::from_save_state(&fs::read("walker.pwstate")?, None)?;
println!("Saved at {:?}, consumed {} more inputs", saved.now, saved.inputs_consumed);
```

A run can stop halfway through an instruction. `capture` finishes that
instruction first. This takes microseconds on the main clock and up to a few
hundred microseconds on the subclock. Advance your input cursor by
`saved.inputs_consumed`.

If time must stay fixed, call `machine.save_state(&options)`. It returns
`Error::Busy` mid-instruction. Both methods can return `Busy` during power
or reset transitions, flash programming, or IIC2 transfers. To retry, let
the device run until the operation finishes.

On resume, use `machine.now()` as the time origin for new input. Check
`machine.inputs()` and apply the controls the user currently holds.
Otherwise a button held at capture can stay pressed.

### Share a state without firmware

By default, a state includes flash. If the firmware hasn't rewritten flash,
set `flash: false` in `SaveOptions` to omit it. To load the result, pass
`Some(&firmware)` to `Machine::from_save_state`.

Any firmware you supply must match the recorded hash, even if the state
includes flash. To try different firmware with the user's consent, use
`Machine::from_save_state_onto(bytes, flash)`. The saved PC can point to
different code and crash the walker. Later states include the replacement flash.

### Handle a file that won't load

Use `SaveStateInfo::inspect` to check the firmware hash, flash presence, and
capture time without starting a machine. `Error::Corrupt` indicates invalid
data. `Error::UnsupportedState` means the reader cannot interpret the format
or a required feature.

If the container and persistent data are intact, offer a fresh boot as a
separate choice. **Recovery loses RAM, the clock, and steps since the last
firmware save.** Pass the result of `Images::recover(bytes, firmware)` to
`Machine::new`. For different firmware, use `Images::recover_onto(bytes, flash)`.

To keep application data beside the walker, use `StateFile::parse` to check
the container and list its chunks. Write your own [ancillary chunks](save-state.md#ancillary-chunks)
with `StateWriter`. A valid container alone doesn't guarantee a loadable walker.

## Inspect and change the device

Inspect the walker between runs at `machine.now()`. Pick the address space first.

- For a guest address, use `peek` to see what the CPU would read without
  triggering side effects.
- For storage, use `read` with a `Domain` and an offset from its start.
  Domains cover flash, RAM, EEPROM, EEPROM status, sensor calibration, LCD RAM,
  and LCD icons. A read shows the current value of cells under programming.
- To borrow a buffer directly, use `ram` or `lcd_ram`.

Use `edit` for debugger changes. Edits take no device time and generate no
bus cycles or events. A fetched instruction keeps its old value. Flash is
read-only. An active nonvolatile write blocks edits it would overwrite.
Your application handles firmware-specific layouts and checksums.

### Set the clock

`rtc()` returns the calendar registers and the fraction of a second since
the last tick of the seconds counter. `set_rtc` sets both without raising
interrupts for the skipped interval. Passing the current reading changes nothing.

Firmware that tracks time itself can miss those hours. To advance retail
progress as well, use [catch-up](#advance-a-retail-walker).

### Debug a run

Use `machine.debugger()` with breakpoints or watched accesses. A stop
returns `StopReason::Breakpoint` or `StopReason::Watch` between instructions.
Resume to continue from that boundary.

Only debugger runs honor stops. They cost several times as much as normal
execution. Use `run_until` for normal playback. For changes made by devices,
listen for events such as `Event::NvByte`.

Treat `diagnostic::Internals` as version-specific. Its counters and positions
describe the executor and can change in any release.

## Connect devices

For a local optical link, deliver each emission to the peer before the peer
runs past its delivery time. Request exact output stops to regain control at
each emission. The [CLI link command](cli.md#connect-two-devices) uses this approach.

Use `infrared_emitting()` and `buzzer_drive()` to sample current output levels.
A sample cannot tell you about a pulse that began and ended between calls.

The desktop keeps each walker's clock independent. Local Link runs a copy
ahead to find the next optical transition. The peer receives each change at the next
representable instant, 2⁻⁶⁴ seconds after emission. Neither walker can run
past an incoming edge.

For a peer that accepts bytes, use `hs-ir`. Retail firmware treats silence
as a packet boundary. Splitting a burst across writes can insert enough
delay to end a packet early.

TCP sends raw 115200-baud 8N1 bytes without timestamps. The receiver
reconstructs pulses from the arrival time. Keep both peers local to avoid
network delays that exceed the firmware's timing limits.

1. Feed each `Event::Infrared { at, emitting }` to `Decoder::edge` in time order.
   Send any completed burst it returns in one write.
2. After each run, call `Decoder::burst(machine.now())` to collect a burst
   even if no new edge arrives. At 115200 baud, three idle bit times end a burst.
3. Pass incoming bytes to `Encoder::bytes` with the receive time and your
   pending input queue. Merge those inputs in timestamp order.

## Advance a retail walker

`hs-retail` requires the retail firmware with SHA-256 `f9e210a3…d15607`.
For other firmware, use `hs-core` directly.

Read steps, watts, days, the clock, and seven days of history with `walk(&machine)`.
To advance time, call `catch_up(&mut machine, clock, steps)`. It accounts
for hour and day boundaries, saves, diary entries, history, watts, and the RTC.

Use the walker's clock in seconds. Catch-up advances the retail clock without
advancing `machine.now()`. A target earlier than the current clock returns
`Error::Past`. A failed call leaves the walker unchanged.

To move the clock back, or forward without passing time, call `set_clock`.
It does what a link with the game does: the clock and RTC change, and no
hours or days pass.

### Wait for a safe time

A dark screen alone doesn't mean the walker is idle. The walker must be
between motion samples, with its clock up to date and no save or infrared
exchange in progress.
If `catch_up` returns `Error::Busy`, choose a way to wait.

- In a live display, keep running at normal speed until `at_rest` passes.
- In a batch job, call `run_to_rest(&mut machine, end)`. It runs without new
  input until the walker rests or reaches `end`. A held button or open menu
  can keep it awake.

Polling once per second can miss every idle period. Retail firmware does work
around each RTC second boundary. `run_to_rest` checks every 100 ms instead.

### Import steps once

Group new steps by hour on the walker's clock (`clock / 3600`). Keep a record of which counts
you sent. Sending the same hour twice adds its steps twice.

Steps for a completed hour count toward the current hour. If that day has
ended, they count toward it in the history. An hour after
the target hour returns `Error::Future`. An unregistered walker counts no steps.

## Use the C interface

Build `libhachistep` with `cargo build --release -p hs-ffi`.
The [C header](../crates/hs-ffi/include/hachistep.h) defines the interface.
The [walker example](../crates/hs-ffi/examples/walker.c) covers input,
display, audio, infrared bytes, state capture, copies, and catch-up.
See [how to run it](testing.md#check-retail-catch-up-infrared-bytes-and-the-c-interface).
