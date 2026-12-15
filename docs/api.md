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

## Save and resume

```rust
use hs_core::Snapshot;

fs::write("session.state", machine.snapshot().encode()?)?;
let saved = Snapshot::decode(&fs::read("session.state")?)?;
machine.restore(&saved)?;
```

Keep the matching core revision with saved sessions. Also retain your input cursor
and discard queued audio when restoring, so the application resumes at the same
point as the device. Recreate the audio renderer after restoration.

A snapshot holds the whole board. What survives removing the battery is smaller:
`machine.images()` returns the flash, EEPROM, EEPROM status bits and sensor
calibration, and `Machine::new` boots a walker from them. The EEPROM alone is the
portable save; the other fields differ from `Images::new` defaults only after the
firmware reprograms them. The RTC is not among them, since it stops without power.

## Inspect and change the device

Everything below happens between execution calls, at `machine.now()`.

Memory is addressed by `Domain` and an offset from the domain's start: flash, RAM,
EEPROM, EEPROM status, sensor calibration, LCD RAM and LCD icons. `read` has no
side effects. `edit` changes storage the way a debugger probe would, without bus
cycles, events or elapsed time; instructions already fetched keep their values.
Flash is read-only, and an edit is refused where a nonvolatile write in progress
would overwrite it. Your application handles firmware-specific save layouts and
checksums. `peek` reads a guest address as the CPU sees it, without side effects;
`bus_read` and `bus_write` perform a byte access as the CPU would, with its side
effects and events.

`inputs()` returns the level of every input, so a frontend can release held
buttons after restoring without remembering what it pressed. `infrared_emitting()`
and `buzzer_drive()` return the outputs' current state.

`rtc()` returns the calendar registers and the time since the last second
boundary. `set_rtc` replaces both, which lets an application catch the firmware up
on time spent away: setting each hour's last half second and running one second
lets the firmware's own hourly and daily bookkeeping run.

`set_stops` stops execution before an instruction at a breakpoint, or after an
instruction whose data access falls in a watched range. The run returns
`StopReason::Breakpoint` or `StopReason::Watch` with the CPU between instructions;
running again continues as if it had never stopped. There, or while the CPU
sleeps, `set_registers` replaces the registers. Stops are host settings: snapshots
don't carry them, and execution is several times slower while any are set.
Devices report their own memory changes as events, such as `Event::NvByte`.

Executor counters and positions are in `diagnostic::Internals`. They describe the
implementation, not the device, and may change in any release.

## Connect devices

For infrared connections, schedule each emission as input to its peer before that
peer advances past the delivery timestamp. Use exact output stops to regain control
at an emission.
The [CLI's link command](cli.md#connect-two-devices) provides a working implementation.

Run `cargo doc -p hs-core --no-deps --open` for the API reference, including event
handling, audio rendering, and physical conditions.
