# Pokéwalker save states

A save state holds one running Pokéwalker as its chips define it: CPU registers,
RAM, peripheral registers, the counters the datasheets describe, the flash, the
EEPROM, the sensor, the display, and the levels on its inputs. It holds nothing
about how an emulator models them, so any emulator, hachistep version or
hardware recreation can read and write it, whatever firmware runs.

hachistep keeps a walker two ways:

| Form | Holds |
| --- | --- |
| `Images` | Flash, EEPROM, EEPROM status, sensor calibration: what survives removing the battery |
| Save state (this document) | Everything the hardware defines, captured with nothing in flight |

## Container

Integers are little-endian unless a field says otherwise. The file starts with a
12-byte header:

| Bytes | Field |
| --- | --- |
| 0–7 | `PWSTATE\0` |
| 8–9 | Format version, 1 |
| 10–11 | Flags, 0; a reader refuses any other value |

Chunks follow. Each is a four-byte ASCII tag, a `u32` payload length, and the
payload. The last chunk is `SUM `: a 32-byte SHA-256 of every byte before its
tag. A reader refuses a file whose sum is missing or differs, or that continues
past it. A tag that starts with an uppercase letter is
critical: a reader that doesn't know it refuses the file. A tag that starts with
a lowercase letter is ancillary: a reader that doesn't know it skips it. A chunk
appears at most once. A chunk may grow at its end in a later version; readers
ignore bytes past the fields they know and refuse a chunk shorter than this
document's length.

## Capture

A save state is captured with nothing in flight:

- The CPU is between instructions, or in a sleep, subsleep, watch or standby mode.
- No serial transfer is part-way through a byte (SSU, SCI3, IIC2), and no serial
  device is part-way through a command (EEPROM, sensor, LCD). A chip select may
  stay asserted while its device waits for its next command.
- No nonvolatile write is under way: neither EEPROM programming nor flash
  program or erase.
- No A/D conversion is under way.
- No clock or power mode change is still settling, and no input is still passing
  through a sampling stage. A crystal still starting after power returns doesn't
  count: `HIDN` records its start-up.

An instruction the CPU has begun without making an access counts as between
instructions; it is captured as it began. The sensor must not be in its
automatic wake-up mode or holding an interrupt output for its minimum time.

A writer refuses to capture otherwise and says what is in flight. A running CPU
is usually part-way through a bus access when a frame ends, so a frontend
captures with a short run to the next instruction boundary
(`Machine::run_to_save_state` in hachistep), which reaches one within
microseconds. Pending interrupts are captured as their flag bits.

## Critical chunks

### `INFO`, 33 bytes

| Bytes | Field |
| --- | --- |
| 0–31 | SHA-256 of the flash as the walker first loaded it: its firmware |
| 32 | Hardware: 0 is the Pokéwalker (H8/38606F, M95512, BMA150, NT7508) |

### `FLSH`, 49,152 bytes

The flash as it is now. Writers include it by default, so a save state alone is
a whole walker. A writer may leave it out only when the flash still matches
`INFO`'s hash; a reader of such a file needs that firmware from elsewhere. A
frontend omits it to share a state without the firmware.

### `CPU `, 42 bytes

| Bytes | Field |
| --- | --- |
| 0–31 | ER0–ER7, `u32` each |
| 32–33 | PC |
| 34 | CCR |
| 35 | Mode: 0 active, 1 subactive, 2 sleep, 3 subsleep, 4 watch, 5 standby |
| 36 | Instructions before an interrupt can be accepted, 0 or 1 |
| 37 | 1 if the CPU holds the next instruction word, fetched ahead |
| 38–39 | That word's address |
| 40–41 | That word, as fetched |

### `RAM `, 2,048 bytes

On-chip RAM, 0xF780–0xFF7F, in address order.

### `IO  `, 384 bytes

The register cells at 0xF000–0xF0FF, then 0xFF80–0xFFFF, each as the CPU reads
it, without the read's side effects. A reader assigns these values rather than
replaying them as writes. Each bit means what the H8/38606F hardware manual
says it means. What a read cannot show, such as output latches behind port data
registers and flags waiting for their clearing write, is in `HIDN`.

### `HIDN`, 81 bytes

State the hardware manual describes that no register shows.

| Bytes | Field | Range |
| --- | --- | --- |
| 0–1 | Prescaler S count | 0–8191 |
| 2–3 | Prescaler W count | 0–255 |
| 4–5 | RTC position within the second, 8,192 Hz counts | 0–8191 |
| 6–7 | Watchdog on-chip oscillator divider, oscillator cycles | 0–2047 |
| 8–9 | AEC PWM position within its current phase | |
| 10 | AEC PWM output, 0 low or 1 high | 0–1 |
| 11–12 | AEC PWM duty in effect | |
| 13 | Timer B1 reload value (TLB1 as written) | |
| 14 | Timer W outputs FTIOA–D in bits 0–3; bit 4 the standby interrupt request | 0–31 |
| 15–18 | Output latches behind PDR1, PDR3, PDR8, PDR9 | |
| 19 | SSU: SOL written while SOLP was protected, 0 or 1 | 0–1 |
| 20–21 | SCI3 baud-rate counter, cycles left | 1–256 |
| 22 | SCI3 baud clock level | 0–1 |
| 23 | SCI3 baud clock half-cycles into its bit | |
| 24–29 | Flags read as set and awaiting a clearing write: SSSR, SSR, ICSR, TSRW, ECCSR, TCSRWD2 | |
| 30 | Comparators: bits 0–1 armed, 2–3 last result, 4–5 flags read as set | 0–63 |
| 31 | Watch clock cycles since its last φw/4 edge | 0–3 |
| 32–79 | Oscillators main, watch, on-chip: each `u128` time until a starting one oscillates, in 2⁻⁶⁴ s; 0 unless starting | 0–4 s |
| 80 | 1 if the main crystal's next start is from cold, after the supply fell | 0–1 |

A crystal takes up to a few seconds to start after power returns; a state
captured meanwhile records how long it has left.

### `EEPR`, 65,538 bytes

| Bytes | Field |
| --- | --- |
| 0–65535 | M95512 memory array |
| 65536 | Status register's nonvolatile bits: SRWD, BP1, BP0 |
| 65537 | Write enable latch, 0 or 1 |

### `SENS`, 124 bytes

| Bytes | Field |
| --- | --- |
| 0–61 | BMA150 registers 0x00–0x3D |
| 62–80 | The 19-byte calibration image |
| 81 | 1 while the sensor sleeps |
| 82 | 1 while new data awaits reading |
| 83–91 | Shadowed acceleration for x, y, z: three bytes each, 1 if an LSB read has locked the MSB, then LSB and MSB |
| 92–123 | Interrupt criteria, below |

The interrupt criteria follow Bosch's description of low-g, high-g and
any-motion detection:

| Bytes | Field |
| --- | --- |
| 92, 95 | Low-g, then high-g: bits 0–2 axes past their threshold, bit 3 output, bit 4 latched |
| 93–94, 96–97 | Their debounce counts, `u16` |
| 98–115 | Any-motion history: three samples of x, y, z filtered codes, `i16` each |
| 116 | Next history slot, 0–2 |
| 117 | Samples observed since acquisition restarted, up to 4 |
| 118 | Filter periods into the current history interval |
| 119 | Any-motion set count |
| 120 | Any-motion clear count |
| 121 | Bit 0 motion active, 1 motion output, 2 motion latched, 3 alert mode |
| 122–123 | Low-g and high-g durations in effect |

### `LCD `, 4,389 bytes

| Bytes | Field |
| --- | --- |
| 0–4095 | NT7508 display RAM |
| 4096–4351 | Icon RAM |
| 4352 | Page |
| 4353–4354 | Column |
| 4355 | Start line |
| 4356 | Icons enabled |
| 4357 | Display on |
| 4358 | Entire display on |
| 4359 | Reverse |
| 4360 | Segment reverse |
| 4361 | Common reverse |
| 4362 | Power save |
| 4363 | Contrast, 0–63 |
| 4364 | Initial COM |
| 4365 | Duty |
| 4366 | Inversion lines |
| 4367 | Regulator |
| 4368 | Power control |
| 4369 | Booster |
| 4370 | Bias |
| 4371 | Gray mode |
| 4372–4379 | Palette |
| 4380 | Temperature slope |
| 4381 | Oscillator control |
| 4382 | Oscillator frequency |
| 4383 | Contrast trim |
| 4384 | OTP control |
| 4385 | Internal oscillator on |
| 4386 | 1 in read-modify-write mode |
| 4387–4388 | Column saved by read-modify-write |

Flags are 0 or 1.

### `PINS`, 20 bytes

The outside world as the board saw it at capture:

| Bytes | Field |
| --- | --- |
| 0 | Buttons: bit 0 left, 1 center, 2 right |
| 1 | Infrared light on the receiver, 0 or 1 |
| 2–13 | Acceleration x, y, z, `i32` micro-g, gravity included |
| 14–15 | Supply, millivolts |
| 16–19 | Temperature, `i32` millidegrees Celsius |

A frontend usually applies its own live inputs as it resumes, so a button held at
capture doesn't stay held.

## Model refinements

Three ancillary chunks hold state that hachistep's models keep where the
datasheets leave the mechanism open. Each starts with a `u16` revision, which
changes only when the chunk's contents change meaning. A reader that lacks a
refinement, or doesn't know its revision, starts that part as the table says;
the walker continues correctly but may differ from the original in timing.
[`SaveStateInfo`](api.md) reports which refinements a load will apply.

| Tag | Revision 1 contents | Without it |
| --- | --- | --- |
| `hosc` | Oscillators main, watch, on-chip: each `u64` time to its next edge in 2⁻⁶⁴ s, then `u64` the remainder of that time in 1/frequency parts of 2⁻⁶⁴ s; 0 while stopped | Each running oscillator's next edge is a whole period after loading |
| `hbma` | Sensor conversion cycle: `u64` time to its next step, `u64` remainder, then the step within each millisecond's 12 (0 while asleep). Analog front end for x, y, z: `u64` age (at most 16 ms), `i64` output and `i64` rate of change in 2⁻²⁴ µg. Bandwidth filter for x, y, z: next history slot, samples held (up to 64), then the last 64 ADC codes, `i16` each | The front end settles at `PINS`' acceleration, every recent sample equals the latest filtered code in the data registers, and the cycle starts at its first step |
| `hlcd` | Display scan: 1 while running; `u64` time to its next PWM step and `u64` remainder (0 while stopped); the step rate as `u64` numerator and denominator in hertz; duty, icons enabled, initial COM, common reverse, start line and FRC frame count latched at the frame's start; PWM steps per row; row, step and FRC frame; inversion lines in effect, lines counted, 1 while inverted; the segment output latch, two `u64` | The scan starts a frame with the current settings |

The remainders are finer than any hardware measures: a writer without one
writes 0. Measured on hachiware's guests, a reader without `hosc` diverges only
on diagnostics that time one clock against another; without `hbma`, on one
sensor-timing diagnostic; without `hlcd`, only in the display's drive waveform.
On retail firmware walking for eight minutes, continuations without any
refinement ended with the same steps, watts, RAM, EEPROM and display memory.

## Ancillary chunks

| Tag | Contents |
| --- | --- |
| `wall` | When the state was captured: `i64` Unix milliseconds, then `i16` minutes east of UTC, so a loader can tell how much real time has passed |
| `cond` | The board as built, when it differs from a Pokéwalker's: crystal frequencies in hertz, `u64` each for main, watch and on-chip oscillator, then the battery-sensing drop in millivolts, `u16` |
| `time` | The writer's emulated time at capture, `u128` in 2⁻⁶⁴ s since its walker was powered, so a reader can keep one timeline across a save and load |

## Loading

A reader sets each chip to the chunks' values and continues from there. Its own
clock starts wherever it likes. hachistep continues from `time`, or starts at one
second without it, so that each oscillator's last edge before capture still has
a time. The supply
rail, the analog comparators and the A/D converter start settled; serial lines
start at their captured levels without an edge.

Given the same inputs, a loaded state behaves as the walker it came from did:
the same RAM, EEPROM, display, display drive and events at the same times after
capture.

A firmware image given with a state must match `INFO`'s hash, even when `FLSH`
makes it unnecessary.
