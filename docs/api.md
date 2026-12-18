# Embed hachistep

With a hachistep checkout beside your application, add this to `Cargo.toml`:

```toml
[dependencies]
hs-core = { path = "../hachistep/crates/hs-core" }
```

## Run firmware and draw the screen

You'll need a raw 49,152-byte firmware image and a 65,536-byte EEPROM image.
Put them beside your application's `Cargo.toml`. This program runs ten seconds
and writes the screen to `frame.pgm`:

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
    let image = pixels.map(|drive| 255 - drive);
    frame.write_all(&image)?;
    Ok(())
}
```

Use `cargo run --release`, then open `frame.pgm`. In a frontend, send the pixel
buffer to a texture instead. Higher values mean darker pixels; your renderer
chooses the tint.

## Schedule input

Your update loop decides how much device time to run. `run_until` takes an absolute
endpoint, so after running to ten seconds, running to eleven advances one second.
It runs synchronously; your application handles pacing against the host clock.

Input timestamps use that same device clock. Continuing the example, this presses
the center button at ten seconds and releases it at 10.1:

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
println!("Reached {:?}", result.now);
```

Keep inputs in timestamp order and simultaneous changes together. Each value stays
in effect until changed. The endpoint is exclusive, so input at exactly eleven
seconds belongs to the next call. Advance your input cursor by `inputs_consumed`
before passing the remaining inputs again.

## Save states

A save state keeps a walker in the format [save-state.md](save-state.md)
specifies, transfers and writes under way included:

```rust
use hs_core::SaveOptions;

let (result, state) = machine.capture(&inputs, &mut out, &SaveOptions::default())?;
fs::write("walker.pwstate", state)?;
let machine = Machine::from_save_state(&fs::read("walker.pwstate")?, None)?;
```

A run usually ends part-way through an instruction, so `capture` finishes it
first, as `run_until` would, and says how many inputs it consumed: on the main
clock it runs microseconds, on the subclock up to a few hundred.
`machine.save_state(&options)` captures without running and fails with
`Error::Busy` part-way through an instruction. Version 1 cannot yet hold a
supply or reset transition, flash programming or an IIC2 transfer: both fail
with `Busy` while one is under way. A frontend that wants to save anyway runs on
and tries again.

The flash is included by default; `SaveOptions { flash: false, .. }` leaves it
out, for sharing a state without the firmware, when the firmware hasn't
reprogrammed it. Loading such a state needs the firmware:
`from_save_state(bytes, Some(firmware))`. Firmware given with any state must
match the one it names. When the user chooses to try a state on other firmware,
`Machine::from_save_state_onto(bytes, flash)` skips that check; code that moved
makes the walker crash, and the machine includes its flash in later states. A loaded machine continues from the time the state was
captured, so schedule inputs from `machine.now()`, and apply the frontend's live
inputs as it resumes.

`SaveStateInfo::inspect` reads a state's firmware hash, whether it holds the
flash, and its capture time, without loading it. Inspecting or
loading fails with `Error::Corrupt` for a damaged file and
`Error::UnsupportedState` for an intact one this version cannot load.
`StateFile::parse` checks only the container and lists its chunks, and
`StateWriter` writes one, so a frontend can keep chunks of its own beside the
walker's. For either intact case, `Images::recover(bytes, firmware)` returns the
state's flash, EEPROM and sensor calibration, from which `Machine::new` powers on
a walker afresh. That loses RAM, the clock and the steps since the firmware's
last save, so offer it only as the user's choice. `Images::recover_onto(bytes,
flash)` does the same on other firmware.

For undo or lookahead within one run, clone the machine: a clone keeps the whole
board, work in progress included, and resumes at the same instant. Keep your
input cursor with it, discard queued audio when you switch back, and recreate the
audio renderer.

`machine.images()` returns what survives removing the battery: the flash, EEPROM,
EEPROM status bits and sensor calibration. `Machine::new` boots a walker from them,
as inserting a battery would. The RAM and the RTC are lost, along with anything the
firmware keeps only there. The other fields differ from `Images::new` defaults only
after the firmware reprograms them. A save state carries the RAM and clock as well.

## Inspect and change the device

Everything below happens between execution calls, at `machine.now()`.

Memory is addressed by `Domain` and an offset from the domain's start: flash, RAM,
EEPROM, EEPROM status, sensor calibration, LCD RAM and LCD icons. `ram` and
`lcd_ram` borrow their storage directly. `read` copies any range without
side effects, projecting cells that are being programmed. `edit` changes storage
the way a debugger probe would, without bus cycles, events or elapsed time;
instructions already fetched keep their values. Flash is read-only, and an edit is
refused where a nonvolatile write in progress would overwrite it. `peek` reads a
guest address as the CPU sees it, without side effects. Firmware-specific layouts
and checksums belong to your application.

`inputs()` returns the level of every input, so a frontend can release held
buttons after restoring without remembering what it pressed. `infrared_emitting()`
and `buzzer_drive()` return the outputs' current state.

`rtc()` returns the calendar registers and the time since the last second boundary.
`set_rtc` sets both as though the RTC had counted there, which is how a clock is
synchronized; `set_rtc(rtc())` changes nothing. It raises no interrupts for the
time skipped, so firmware that keeps its own time learns of the change only as the
RTC counts on.

`machine.debugger()` runs with breakpoints and watched accesses, returning
`StopReason::Breakpoint` or `StopReason::Watch` with the CPU between instructions.
Running again continues as if it had never stopped. Stops apply only to the debugger's run, which
executes several times slower; `run_until` never stops at them. Devices report their
own memory changes as events, such as `Event::NvByte`.

Executor counters and positions are in `diagnostic::Internals`. They describe the
implementation, not the device, and may change in any release.

## Connect devices

For infrared connections, schedule each emission as input to its peer before that
peer advances past the delivery timestamp. Use exact output stops to regain control
at an emission.
The [CLI's link command](cli.md#connect-two-devices) provides a working implementation.

To carry the link as bytes over a network instead, `hs-ir` decodes the walker's
light into bursts of 115200-baud bytes, ending each burst after three bit times of
idle line, and encodes received bytes back into light. A burst is the unit peers
exchange; splitting one across writes breaks the firmware's packet timing.

```rust
let mut decoder = hs_ir::Decoder::default();
// From your Output: Event::Infrared { at, emitting } => decoder.edge(at, emitting)?
if let Some(burst) = decoder.burst(machine.now())? { send(burst) }

let mut encoder = hs_ir::Encoder::default();
encoder.bytes(machine.now(), &received, &mut pending_inputs)?;
```

## Keep a retail walker

`hs-retail` knows the retail firmware (SHA-256 `f9e210a3…d15607`) and refuses
others. It is policy over hs-core's mechanism: a frontend that wants different
choices can use hs-core alone.

`walk(&machine)` reads the steps, watts, days, clock and seven-day history.

`catch_up(&mut machine, clock, steps)` brings a resting walker to `clock` at once,
as the firmware would have counted the time between: hour and day rollovers, saves,
diary entries, history, watts and the RTC. `steps` holds hourly step counts from
another counter such as a phone, keyed by hour of the walker's clock: steps the
walker hasn't seen, which it adds to its totals. A frontend keeps what it has
already delivered, so calling again with the same entries adds them again. Steps
for hours the walker has already finished count toward its current hour, an hour
after `clock` is refused, and an unregistered walker counts none.

A walker is at rest when its screen is off, it isn't sampling motion and nothing is
pending, which is where it spends nearly all of its life. `catch_up` refuses a busy
walker with `Error::Busy`. `run_to_rest(&mut machine, end)` runs it without input
until it rests, or until `end` if a held button or open menu keeps it awake. It
checks every 100 ms, since the walker is busy late in each RTC second and just after
it: a loop that checks once a second can land there every time. A frontend showing
the walker live may prefer to keep running it at normal speed until `at_rest`
passes, so the screen doesn't jump to sleep.

## Use hachistep from other languages

`crates/hs-ffi` builds `libhachistep` with the C interface in
`crates/hs-ffi/include/hachistep.h`: walkers, input, display, audio, infrared bytes,
save states, copies and catch-up. `crates/hs-ffi/examples/walker.c` uses
each of them.

Run `cargo doc -p hs-core --no-deps --open` for the API reference, including event
handling, audio rendering, and physical conditions.
