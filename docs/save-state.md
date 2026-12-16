# Pokéwalker save states

A save state holds one running Pokéwalker: CPU registers, RAM, peripheral
registers, the counters the datasheets describe, the flash, the EEPROM, the
sensor, the display, the levels on its inputs, and any transfer or write under
way. Any emulator, hachistep version or hardware recreation can read and write
it, whatever firmware runs. This document is the format's specification;
hachistep's reader and writer follow it, and `tools/pwstate.py` is a second
implementation written from this document alone: it judges, shows, rewrites,
strips and recovers save states, and reproduces every fixture in
`tools/pwstate-fixtures` byte for byte.

Format version 1 is a draft until a hachistep release writes it. Files written
before then may not load.

## Compatibility

A reader judges a file in three steps and reports the outcome it reached:

1. The container: the header's magic, the chunks' framing and the checksum,
   which are the same in every format version. A failure is corrupt.
2. Support: the format version, the header flags, the tag of every critical
   chunk, and `INFO`'s hardware. One the reader doesn't know is unsupported.
3. The contents: every required chunk present, at least as long as this
   document says, with every field in range. A failure is corrupt. Otherwise
   the walker continues exactly, or compatibly.

| Outcome | Meaning |
| --- | --- |
| Corrupt | The reader refuses the file. |
| Unsupported | The file is intact but beyond this reader. It refuses to load it, but can still offer recovery. |
| Exact continuation | The reader knows every chunk and refinement. Given the same inputs, the loaded walker behaves as the original: the same RAM, EEPROM, display, display drive and events at the same times after capture. |
| Compatible continuation | A refinement is missing or in a revision the reader doesn't know. That part starts as [Model refinements](#model-refinements) describes. The firmware sees a walker that the hardware could have been, and continues correctly, but timing can differ from the original. |
| Recovery | An explicit user choice, never automatic: from a file that passes step 1 with a whole `EEPR` and `SENS`, the reader takes the EEPROM, its status bits, the sensor calibration, and `FLSH` or the firmware, and starts the walker from power-on. Steps counted since the last hourly save, today's steps, RAM and the clock are lost. |

A frontend that loads a file without exact continuation tells the user.
hachistep reports these through `SaveStateInfo` and its errors (see
[API](api.md#save-states)).

Measured with hachiware's guests and retail firmware, compatible continuation
rarely changes what firmware does. Without `hosc`, only diagnostics that time
one clock against another diverge; without `hbma`, one sensor-timing
diagnostic; without `hlcd`, only the display's drive waveform. Retail firmware
walking for 65 minutes, through an hourly save, ended with the same steps,
watts, RAM, EEPROM and display memory from every capture without any
refinement.

## Container

Integers are little-endian unless a field says otherwise. The file starts with a
12-byte header:

| Bytes | Field |
| --- | --- |
| 0–7 | `PWSTATE\0` |
| 8–9 | Format version, 1 |
| 10–11 | Flags, 0; any other value is unsupported |

Chunks follow. Each is a four-byte tag of printable ASCII, a `u32` payload
length, and the payload. A chunk appears at most once, in any order, and may grow
at its end in a later version: a reader ignores bytes past the fields it knows. A
critical chunk, or a refinement in a revision the reader knows, shorter than
this document's length is corrupt; a reader skips a shorter ancillary chunk. The
last chunk is `SUM `, 32 bytes: the SHA-256 of every byte before its tag. A file
whose sum is missing or differs, or that continues past it, is corrupt.

A field with no stated width is one byte. Flags, and fields described as "1 if"
or "1 while", are 0 or 1. Bits a field doesn't name, and fields given as 0, are
reserved: a writer writes 0, and a reader judges any other value corrupt. A
later version gives reserved bits meaning only with a new format version or
chunk. Times without a
unit are in 2⁻⁶⁴ s.

The case of a tag's first byte says what a reader that doesn't know it does:

| Kind | Tags | Reader without it |
| --- | --- | --- |
| Required | `INFO`, `CPU `, `RAM `, `IO  `, `HIDN`, `EEPR`, `SENS`, `LCD `, `PINS` | Refuses the file as corrupt when absent |
| Conditional | `FLSH`, and an [activity chunk](#activity-chunks) for each operation under way | Refuses the file as unsupported when it doesn't know the tag; absent means not needed or not under way |
| Refinement | `hosc`, `hbma`, `hlcd` | Continues compatibly |
| Ancillary | `wall`, `cond`, `time` | Skips it |

An uppercase first byte marks a critical chunk and any other an ancillary one; a
reader treats any tag it doesn't know by that rule. Other writers may add
ancillary chunks of their own: hachistep's desktop keeps its window options in
`desk`.

The whole-file checksum guards against storage and transfer damage. Chunks have
no checksums of their own: a damaged file is refused whole, and recovery reads
only `EEPR` and `FLSH` from a file whose sum holds. A writer replaces a file
atomically, so a crash leaves the previous file whole.

## Capture

A save state is captured between CPU instructions, or while the CPU is in a
sleep, subsleep, watch or standby mode. An instruction the CPU has begun without
making an access counts as between instructions; it is captured as it began.
Pending interrupts are captured as their flag bits. A frontend captures with a
short run to the end of the instruction under way (`Machine::capture` in
hachistep). On the main clock that takes at most microseconds; on the subclock,
up to a few hundred.

Work under way at capture is held in activity chunks: a serial transfer part-way
through a byte, a serial device part-way through a command, an EEPROM write
cycle, sensor start-up or interrupt timing. hachistep version 1 doesn't yet hold
a supply or reset transition, flash programming or an IIC2 transfer, and fails
with `Busy` if one lasts 50 ms past the request. Retail firmware never programs
its flash, and the board has no IIC2 device.

## Critical chunks

### `INFO`, 33 bytes

| Bytes | Field |
| --- | --- |
| 0–31 | SHA-256 of the flash as the walker first loaded it: its firmware. The flash can differ later, once the firmware reprograms it |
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
| 65536 | Status register's nonvolatile bits, in its positions: SRWD 0x80, BP1 0x08, BP0 0x04 |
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
| 98–115 | Any-motion history: three samples, each the x, y and z filtered codes, `i16` each |
| 116 | Next history slot, 0–2 |
| 117 | Samples observed since acquisition restarted, up to 4 |
| 118 | Filter periods into the current history interval |
| 119 | Any-motion set count |
| 120 | Any-motion clear count |
| 121 | Bit 0 motion active, 1 motion output, 2 motion latched, 3 alert mode |
| 122, 123 | Low-g, then high-g duration in effect |

### `LCD `, 4,389 bytes

| Bytes | Field |
| --- | --- |
| 0–4095 | NT7508 display RAM |
| 4096–4351 | Icon RAM |
| 4352 | Page, 0–16 |
| 4353–4354 | Column, `u16`, 0–255 |
| 4355 | Start line, 0–127 |
| 4356 | Icons enabled |
| 4357 | Display on |
| 4358 | Entire display on |
| 4359 | Reverse |
| 4360 | Segment reverse |
| 4361 | Common reverse |
| 4362 | Power save |
| 4363 | Contrast, 0–63 |
| 4364 | Initial COM, 0–127 |
| 4365 | Duty, 16–128 |
| 4366 | Inversion lines, 0 or 3–33 |
| 4367 | Regulator, 0–7 |
| 4368 | Power control, 0–7 |
| 4369 | Booster: bits 0, 1 and 3 |
| 4370 | Bias, 0–7 |
| 4371 | Gray mode, 0–7 |
| 4372–4379 | Palette |
| 4380 | Temperature slope, 0–1 |
| 4381 | Oscillator control, 0–3 |
| 4382 | Oscillator frequency, 0–31 |
| 4383 | Contrast trim, 0–15 |
| 4384 | OTP control, 0–3 |
| 4385 | Internal oscillator on |
| 4386 | 1 in read-modify-write mode |
| 4387–4388 | Column saved by read-modify-write, `u16`, 0–255 |

Bytes 4356–4362 and 4385 are flags.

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

## Activity chunks

An activity chunk is present only while its operation is under way. Absent, the
part is idle: deselected, nothing shifted, no cycle running. Times use three
encodings:

| Encoding | Bytes | Meaning |
| --- | --- | --- |
| Later instant | 17 | 1 then a `u128` time after capture in 2⁻⁶⁴ s; 0 then 0 when there is none |
| Earlier instant | 16 | A `u128` time before capture in 2⁻⁶⁴ s |
| Clock wait | 22 | The clock: 0 φ (system clock), 1 the CPU clock, 2 φw, 3 the on-chip oscillator, 4 the main oscillator, 5 φsub; a `u32` divider; then 0 waiting for edges, 1 gated off with edges left, or 2 due at a time; then a `u128`: the edges left, or the time after capture in 2⁻⁶⁴ s |

A clock wait counts the edges of its divided clock still to come, so it follows a
clock switch or gate as the hardware does.

### `EEPA`, 195 bytes: M95512 command or write cycle

| Bytes | Field |
| --- | --- |
| 0 | Bit 0 S (chip select) asserted; bit 1 S has not gone high since power-up |
| 1 | Command: 0 awaiting an instruction, 1 WREN, 2 WRDI, 3 RDSR, 4 WRSR, 5 READ or WRITE address, 6 READ data, 7 WRITE data, 8 ignoring the rest |
| 2–3 | Address phase: bit 0 WRITE, bit 1 high byte received, bits 8–15 that byte |
| 4 | Bits of the incoming byte so far, MSB first |
| 5 | Their count, 0–7 |
| 6 | Byte shifting out on Q |
| 7 | Its bits already out; 8 when none is shifting |
| 8 | Q: 0 high impedance, 1 low, 2 high |
| 9–10 | Address |
| 11–12 | Data bytes received by this WRITE |
| 13 | 1 if WRSR has received its byte |
| 14 | That byte |
| 15 | Write cycle: 0 none, 1 page, 2 status register |
| 16–17 | The page's first address, or the status value |
| 18–33 | Cycle start, earlier instant |
| 34–50 | Cycle end, later instant |
| 51–178 | Page latch, by address within the page |
| 179–194 | Bytes of the page written: bit *i* of two `u64`s is byte *i* |

A reader may model cells part-way through a cycle as it likes; hachistep's are
described in `crates/hs-core/src/devices/nv.rs`.

### `SSUA`, 30 bytes: SSU frame

| Bytes | Field |
| --- | --- |
| 0–1 | Bit 0 reception started, 1 frame active, 2 transmitting, 3 master asserting SCS, 4 SSCK high, 5 MSB first, 6 shifting (0: loading SSTDR into the shift register) |
| 2 | Byte shifting out |
| 3 | Bits received so far |
| 4 | Clock edges of this frame, 0–16 |
| 5 | Bits shifted out, 0–8 |
| 6 | Bits sampled, 0–8 |
| 7 | 1 if a load or edge is due |
| 8–29 | When, as a clock wait |

### `SCIA`, 133 bytes: SCI3 character or infrared pulse

Steps count basic-clock halves, the BRC's output edges, from the present half;
offsets wrap as `u64`. A character is 9 bytes: 1 if present; its format as six
bytes: 1 if synchronous, data bits (5, 7 or 8), 1 if parity, 1 if odd, stop bits
(1 or 2), and a bit's length in steps (32, or 16 with SEMR's ABCS); then its frame
as `u16`, start bit first in bit 0. An absent character still holds a valid
format.

| Bytes | Field |
| --- | --- |
| 0 | Transmitter: 0 idle, 1 waiting for its clock, 2 marking, 3 start bit, 4 data, 5 stop bits with the next character possibly loaded |
| 1–9 | Its character |
| 10 | Bit cell |
| 11–19 | 1 and the offset of its next step, or 0 and 0 |
| 20 | 1 while receiving |
| 21–29 | The received character's format, as a present character with frame 0 |
| 30 | Data received so far, LSB first |
| 31 | Position in the frame, `i8`: −2 confirming the start bit, −1 in it, then the data or parity bit |
| 32 | Parity so far |
| 33 | SSR error bits the character will set: PER 0x08, FER 0x10 |
| 34–42 | Next receive sample, as bytes 11–19 |
| 43–44 | 1 and a byte held for transmission |
| 45–49 | TXD level before encoding, infrared pulse lit, RXD level, SCK input level, SCK output level |
| 50–57 | Offset of the current bit's start |
| 58–66 | Next infrared pulse's start, as bytes 11–19 |
| 67 | Pulse end: 0 none, 1 at a basic-clock half, 2 after φ edges |
| 68–75 | Its offset when 1 |
| 76–97 | Its wait when 2, as a clock wait |
| 98–106 | End of a received pulse, as bytes 11–19 |
| 107–115 | Next synchronous clock step, as bytes 11–19 |
| 116–132 | End of the pin multiplexer's switching glitch, later instant |

### `SENA`, 182 bytes: BMA150 command, start-up or interrupt timing

| Bytes | Field |
| --- | --- |
| 0 | CSB asserted |
| 1 | SPI phase: 0 awaiting the address byte, 1 reading, 2 writing |
| 2 | Register address |
| 3–4 | Bits of the incoming byte so far, and their count |
| 5 | 1 in the three-wire read turnaround |
| 6–8 | 1 and a byte shifting out on SDO, then its bits already out |
| 9 | SDO: 0 high impedance, 1 low, 2 high |
| 10 | 1 while a burst read sends an acceleration pair |
| 11 | 1 if that pair comes from the shadow registers |
| 12–13 | The pair, LSB then MSB |
| 14 | 0, reserved |
| 15–21 | I²C: phase (0 idle, 1 receiving, 2 acknowledging, 3 reading, 4 awaiting the master's acknowledge); detail (receiving: 0 address, 1 control, 2 data; acknowledging: what follows, 0 control, 1 data, 2 read, 3 idle; reading: bits sent; master's acknowledge: 0 not acknowledged, 1 acknowledged, 2 not yet seen); edge while acknowledging (0 eighth rise passed, 1 acknowledge driven, 2 ninth rise passed); register pointer; bits; shift; SDA held low |
| 22–123 | Later instants: wake-up complete, serial interface ready, wake-up pause end, quiet time after soft reset end, interrupt output's minimum hold end, calibration image copy end |
| 124–139 | When the supply fell below the sensor's minimum, earlier instant |
| 140 | 1 while the supply is below it |
| 141 | 1 if it fell to zero, so the next start is cold |
| 142–143 | 1 and the self-test phases left |
| 144 | 0, reserved |
| 145–146 | Conversions since automatic wake-up began |
| 147–162 | Calibration write start, earlier instant |
| 163–179 | Its end, later instant |
| 180–181 | Its cell address and value |

### `LCDA`, 21 bytes: NT7508 byte or command

| Bytes | Field |
| --- | --- |
| 0 | Bits of the incoming byte so far, MSB first |
| 1 | Their count, 0–7 |
| 2 | 1 if a two-byte command awaits its second byte |
| 3 | Its first byte |
| 4–20 | Start-up after power returns ends, later instant |

## Model refinements

Three lowercase chunks hold state that hachistep's models keep where the
datasheets leave the mechanism open. They are independent: each covers its own
clock domain (the MCU's oscillators, the sensor's 12 kHz oscillator and the
LCD controller's oscillator). Each starts with a `u16` revision, which changes
only when the chunk's contents change meaning; a writer whose model changes
writes a new revision rather than translating. A reader that lacks a
refinement, or doesn't know its revision, starts that part as the table says
and continues compatibly.

| Tag | Revision 1 contents | Without it |
| --- | --- | --- |
| `hosc` | Oscillators main, watch, on-chip: each `u64` time to its next edge in 2⁻⁶⁴ s, then `u64` the remainder of that time in 1/frequency parts of 2⁻⁶⁴ s; 0 while stopped | Each running oscillator's next edge is a whole period after loading |
| `hbma` | Sensor conversion cycle: `u64` time to its next step, `u64` remainder, then the step within each millisecond's 12 (0 while asleep). Analog front end, for x, y and z in turn: `u64` age (at most 16 ms), `i64` output and `i64` rate of change in 2⁻²⁴ µg. Bandwidth filter, for x, y and z in turn: next history slot, samples held (up to 64), then the last 64 ADC codes, `i16` each | The front end settles at `PINS`' acceleration, every recent sample equals the latest filtered code in the data registers, and the cycle starts at its first step |
| `hlcd` | Display scan: 1 while running; `u64` time to its next PWM step and `u64` remainder (0 while stopped); the step rate as `u64` numerator and denominator in hertz; duty, icons enabled, initial COM, common reverse, start line and FRC frame count latched at the frame's start; PWM steps per row; row, step and FRC frame; inversion lines in effect, lines counted, 1 while inverted; the segment output latch, two `u64` | The scan starts a frame with the current settings |

The remainders are finer than any hardware measures: a writer without one
writes 0.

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
a time. The supply rail, the analog comparators and the A/D converter start
settled; serial lines start at their captured levels without an edge.

A reader refuses a firmware image given with a state unless it matches `INFO`'s
hash, even when `FLSH` makes it unnecessary; the file itself stays valid.

## Changing the format

A change that only adds fields at a chunk's end, or adds an ancillary chunk,
keeps the version. A new kind of activity is a new critical chunk, which older
readers refuse as unsupported rather than misread. A change to a refinement
takes a new revision. Anything else takes a new format version. A reader that
knows an older version or revision migrates it when the meaning maps exactly;
otherwise it uses the documented defaults; failing both, it offers recovery.
