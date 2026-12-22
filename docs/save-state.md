# Pokéwalker save states

Version 1 of `.pwstate` describes one running Pokéwalker. A `.hachi` document
uses the same container and adds desktop options. The same rules apply to
retail and custom firmware.

- [Writing](#writing) defines the capture boundary.
- [Reading](#reading) distinguishes corruption, unsupported data, and recovery.
- [Container](#container) defines the header, checksum, and field encodings.
- [Critical chunks](#critical-chunks) hold device state. [Activity chunks](#activity-chunks)
  describe work in progress.
- [Model refinements](#model-refinements) preserve timing and analog details.
  [Ancillary chunks](#ancillary-chunks) carry optional context.

The [Python reader](../tools/pwstate.py) implements the format independently.
The [fixtures](../tools/pwstate-fixtures/README.md) include unfinished writes
and transfers.

## Writing

### Capture boundary

A writer captures between instructions or while the CPU is in sleep,
subsleep, watch, or standby mode. An instruction that hasn't accessed the
bus yet counts as unstarted. Pending interrupts survive as flags in `IO  `
and `HIDN`.

A reader fetches the next instruction from memory at the saved PC. If code
changed after the CPU fetched that word, the writer waits until the CPU
executes the prefetched instruction. Otherwise the reader would execute
different code.

`Machine::capture` finishes the current instruction. Version 1 cannot
represent a supply or reset transition, flash programming, or an IIC2 transfer.
hachistep returns `Busy` in those cases. Retail firmware never programs
flash, and the board has no IIC2 device.

### Chunk selection

Every file contains the nine required chunks listed [below](#chunk-classes).
Additional chunks depend on the device at capture.

- `FLSH` is mandatory when current flash differs from the original firmware.
  Otherwise a writer may omit it. The reader then needs that firmware.
- Each operation in progress requires its activity chunk.
- A writer includes refinements for the details it models.
- Other ancillary chunks are optional.

Writers replace files atomically so a crash leaves the previous file intact.

## Reading

### Validation order

The first failed check determines the result.

| Order | Check | Failure |
| --- | --- | --- |
| 1. Container | Magic, framing, unique tags, and final checksum | Corrupt |
| 2. Support | Version, flags, critical tags, and hardware in `INFO` | Unsupported |
| 3. Contents | Required chunks, minimum lengths, and field ranges | Corrupt |

A reader refuses both corrupt and unsupported files. An unknown refinement
revision uses the [fallback for that refinement](#model-refinements).
The restored machine can then differ in timing from the original.

If the caller supplies firmware, its SHA-256 must match `INFO` even when
`FLSH` is present. Flash in `FLSH` can differ from the original firmware
after the walker programs itself.

### Resumption

A reader restores the recorded chip state. The supply rail, comparators,
and ADC start settled. Serial lines start at their saved levels without
generating an edge.

The reader chooses the origin of its emulated clock. hachistep resumes at
`time` if present. Otherwise it starts at one second so the last oscillator
edge before capture still has a representable timestamp.

### Recovery

A valid container with complete `EEPR` and `SENS` chunks can support recovery
even if the reader can't resume execution. Recovery requires an explicit user
choice. It starts a fresh walker with the EEPROM, persistent status bits,
sensor calibration, and either `FLSH` or the original firmware.

**Recovery loses RAM, the clock, today's steps, and progress since the last
hourly save.** Recovery requires a successful container check.

## Container

### Field encodings

Integers are little-endian unless a field specifies otherwise. Fields without
a width occupy one byte. Any nonzero flag is set. Unspecified bits and bytes
are zero on write and ignored on read. Times without a unit count 2⁻⁶⁴ seconds.

### Header

The first 12 bytes identify the format.

| Bytes | Field |
| --- | --- |
| 0–7 | `PWSTATE\0` |
| 8–9 | Format version, 1 |
| 10–11 | Flags, 0; any other value is unsupported |

### Chunk framing

Each chunk starts with a four-byte printable ASCII tag, then a `u32` payload
length and that many payload bytes. Spaces in tags are significant. Tags
are unique. Chunks may appear in any order except for the checksum.

`SUM ` must come last. Its 32-byte payload is the SHA-256 of all bytes
before the `SUM ` tag. A missing checksum, a mismatch, or any trailing data
makes the file corrupt.

Readers ignore extra bytes at the end of a known payload. A short critical
chunk or a short refinement of a known revision makes the file corrupt.
Readers skip other short ancillary chunks.

### Chunk classes

An uppercase first byte marks a critical tag. A reader must understand
every critical tag. All other tags are ancillary and may be skipped.

| Kind | Tags | A reader without it |
| --- | --- | --- |
| Required | `INFO`, `CPU `, `RAM `, `IO  `, `HIDN`, `EEPR`, `SENS`, `LCD `, `PINS` | Refuses the file as corrupt when absent |
| Conditional | `FLSH`, and an activity chunk for each operation under way | Refuses the file as unsupported when it doesn't know the tag |
| Refinement | `hosc`, `hbma`, `hlcd`, `hfla` | Starts that part afresh |
| Ancillary | `wall`, `cond`, `time` | Skips it |

Applications can define their own ancillary chunks. For example, the
desktop stores window options in `desk`.

## Critical chunks

### `INFO`, 33 bytes

| Bytes | Field |
| --- | --- |
| 0–31 | SHA-256 of the flash as the walker first loaded it: its firmware. The flash can differ later, once the firmware reprograms it |
| 32 | Hardware: 0 is the Pokéwalker (H8/38606F, M95512, BMA150, NT7508) |

### `FLSH`, 49,152 bytes

This chunk holds the flash at capture. Writers include it by default so the
file can load on its own. [Chunk selection](#chunk-selection) defines when
it can be omitted.

### `CPU `, 37 bytes

| Bytes | Field |
| --- | --- |
| 0–31 | ER0–ER7, `u32` each |
| 32–33 | PC |
| 34 | CCR |
| 35 | Mode: 0 active, 1 subactive, 2 sleep, 3 subsleep, 4 watch, 5 standby |
| 36 | Instructions before an interrupt can be accepted, 0 or 1 |

A reader fetches the word at PC from the loaded flash or RAM as the next
instruction's first word.

### `RAM `, 2,048 bytes

On-chip RAM, 0xF780–0xFF7F, in address order.

### `IO  `, 384 bytes

The first 256 bytes cover 0xF000–0xF0FF. The next 128 cover 0xFF80–0xFFFF.
The values match side-effect-free CPU reads. Each bit has the meaning given
in the H8/38606F hardware manual.

Readers assign the cells directly. Replaying register writes could trigger
side effects. `HIDN` holds values that reads can't reveal, such as port
output latches and flags that await a clearing write.

### `HIDN`, 81 bytes

State the hardware manual describes that no register shows.

| Bytes | Field | Range |
| --- | --- | --- |
| 0–1 | Prescaler S count | 0–8191 |
| 2–3 | Prescaler W count | 0–255 |
| 4–5 | RTC position within the second, 8,192 Hz counts | 0–8191 |
| 6–7 | Watchdog on-chip oscillator divider, oscillator cycles | 0–2047 |
| 8–9 | AEC PWM position within its current phase | |
| 10 | AEC PWM output, 0 low, otherwise high | |
| 11–12 | AEC PWM duty in effect | |
| 13 | Timer B1 reload value (TLB1 as written) | |
| 14 | Timer W outputs FTIOA–D in bits 0–3; bit 4 the standby interrupt request | |
| 15–18 | Output latches behind PDR1, PDR3, PDR8, PDR9 | |
| 19 | SSU: SOL written while SOLP was protected | |
| 20–21 | SCI3 baud-rate counter, cycles left | 1–256 |
| 22 | SCI3 baud clock level | |
| 23 | SCI3 baud clock half-cycles into its bit | |
| 24–29 | Flags read as set and awaiting a clearing write: SSSR, SSR, ICSR, TSRW, ECCSR, TCSRWD2 | |
| 30 | Comparators: bits 0–1 armed, 2–3 last result, 4–5 flags read as set | |
| 31 | Watch clock cycles since its last φw/4 edge | 0–3 |
| 32–79 | Oscillators main, watch, on-chip: each `u128` time until a starting one oscillates, in 2⁻⁶⁴ s; 0 unless starting | 0–4 s |
| 80 | The main crystal's next start is from cold, after the supply fell | |

Crystals can take several seconds to start after power returns. Bytes 32–79
preserve the remaining startup time.

### `EEPR`, 65,538 bytes

| Bytes | Field |
| --- | --- |
| 0–65535 | M95512 memory array |
| 65536 | Status register's nonvolatile bits, in its positions: SRWD 0x80, BP1 0x08, BP0 0x04 |
| 65537 | Write enable latch |

### `SENS`, 123 bytes

| Bytes | Field |
| --- | --- |
| 0–61 | BMA150 registers 0x00–0x3D |
| 62–80 | The 19-byte calibration image |
| 81 | The sensor sleeps |
| 82 | New data awaits reading |
| 83–91 | Shadowed acceleration for x, y, z: three bytes each, a flag set when an LSB read has locked the MSB, then LSB and MSB |
| 92–122 | Interrupt criteria, below |

The interrupt criteria follow Bosch's description of low-g, high-g and
any-motion detection:

| Bytes | Field |
| --- | --- |
| 92, 95 | Low-g, then high-g: bits 0–2 axes past their threshold, bit 3 output, bit 4 latched |
| 93–94, 96–97 | Their debounce counts, `u16` |
| 98–115 | Any-motion history, oldest first: three samples, each the x, y and z filtered codes, `i16` each |
| 116 | Samples observed since acquisition restarted, up to 4 |
| 117 | Filter periods into the current history interval |
| 118 | Any-motion set count |
| 119 | Any-motion clear count |
| 120 | Bit 0 motion active, 1 motion output, 2 motion latched, 3 alert mode |
| 121, 122 | Low-g, then high-g duration in effect |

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
| 4386 | Read-modify-write mode |
| 4387–4388 | Column saved by read-modify-write, `u16`, 0–255 |

### `PINS`, 20 bytes

The outside world as the board saw it at capture:

| Bytes | Field |
| --- | --- |
| 0 | Buttons: bit 0 left, 1 center, 2 right |
| 1 | Infrared light on the receiver |
| 2–13 | Acceleration x, y, z, `i32` micro-g, gravity included |
| 14–15 | Supply, millivolts |
| 16–19 | Temperature, `i32` millidegrees Celsius |

A frontend usually applies its own live inputs as it resumes, so a button held at
capture doesn't stay held.

## Activity chunks

An activity chunk exists only during its operation. An absent chunk means
the part is idle, with no selection, shift, or write cycle in progress.

### Time encodings

| Encoding | Bytes | Meaning |
| --- | --- | --- |
| Later instant | 17 | Presence flag followed by a `u128` interval after capture |
| Earlier instant | 16 | `u128` interval before capture |
| Clock wait | 22 | Clock and divider, wait mode, and remaining edges or time |

A clock wait counts edges of the divided clock. If the clock stops or changes,
the wait follows that change. Its fields appear in this order.

| Bytes | Field |
| --- | --- |
| 0 | Clock. 0 φ (system), 1 CPU, 2 φw, 3 on-chip oscillator, 4 main oscillator, 5 φsub |
| 1–4 | Divider, `u32` |
| 5 | Mode. 0 waiting for edges, 1 gated with edges left, 2 due at a time |
| 6–21 | `u128` remaining edges for modes 0 and 1, or interval after capture for mode 2 |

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

The format leaves partially programmed cell values to the reader.
The [hardware notes](hardware.md#nonvolatile-programming) explain the
assumptions behind [hachistep's cell model](../crates/hs-core/src/devices/nv.rs).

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

One step is half a basic clock cycle, measured at the BRC output. Offsets
start at the current half-cycle and wrap as `u64`.

Each character occupies nine bytes. Readers ignore the format of an absent
character. They also ignore the receiver format while the receiver is idle.

| Character byte | Field |
| --- | --- |
| 0 | Present flag |
| 1 | Synchronous flag |
| 2 | Data bits, 5, 7, or 8 |
| 3 | Parity enabled |
| 4 | Odd parity |
| 5 | Stop bits, 1 or 2 |
| 6 | Steps per bit, 32 or 16 with SEMR's ABCS |
| 7–8 | Frame, `u16`, with the start bit at bit 0 |

The following offsets refer to the whole `SCIA` payload.

| Bytes | Field |
| --- | --- |
| 0 | Transmitter: 0 idle, 1 waiting for its clock, 2 marking, 3 start bit, 4 data, 5 stop bits with the next character possibly loaded |
| 1–9 | Its character |
| 10 | Bit cell |
| 11–19 | A flag, set when there is one, and the offset of its next step |
| 20 | Receiving |
| 21–29 | The received character's format, as a character |
| 30 | Data received so far, LSB first |
| 31 | Position in the frame, `i8`: −2 confirming the start bit, −1 in it, then the data or parity bit |
| 32 | Parity so far |
| 33 | SSR error bits the character will set: PER 0x08, FER 0x10 |
| 34–42 | Next receive sample, as bytes 11–19 |
| 43–44 | A flag and a byte held for transmission |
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
| 5 | In the three-wire read turnaround |
| 6–8 | A flag and a byte shifting out on SDO, then its bits already out |
| 9 | SDO: 0 high impedance, 1 low, 2 high |
| 10 | A burst read sends an acceleration pair |
| 11 | That pair comes from the shadow registers |
| 12–13 | The pair, LSB then MSB |
| 14 | Unused |
| 15–21 | I²C: phase (0 idle, 1 receiving, 2 acknowledging, 3 reading, 4 awaiting the master's acknowledge); detail (receiving: 0 address, 1 control, 2 data; acknowledging: what follows, 0 control, 1 data, 2 read, 3 idle; reading: bits sent; master's acknowledge: 0 not acknowledged, 1 acknowledged, 2 not yet seen); edge while acknowledging (0 eighth rise passed, 1 acknowledge driven, 2 ninth rise passed); register pointer; bits; shift; SDA held low |
| 22–123 | Later instants: wake-up complete, serial interface ready, wake-up pause end, quiet time after soft reset end, interrupt output's minimum hold end, calibration image copy end |
| 124–139 | When the supply fell below the sensor's minimum, earlier instant |
| 140 | The supply is below it |
| 141 | It fell to zero, so the next start is cold |
| 142–143 | Self-test active, and its phases left |
| 144 | Unused |
| 145–146 | Conversions since automatic wake-up began |
| 147–162 | Calibration write start, earlier instant |
| 163–179 | Its end, later instant |
| 180–181 | Its cell address and value |

### `LCDA`, 21 bytes: NT7508 byte or command

| Bytes | Field |
| --- | --- |
| 0 | Bits of the incoming byte so far, MSB first |
| 1 | Their count, 0–7 |
| 2 | A two-byte command awaits its second byte |
| 3 | Its first byte |
| 4–20 | Start-up after power returns ends, later instant |

## Model refinements

Refinements preserve details the datasheets leave open. Each starts with
an independent `u16` revision. The fields below follow that prefix in
revision 1. A missing chunk and an unknown revision have the same fallback.

Remainders express fractions of a 2⁻⁶⁴ s tick. A writer without that precision
writes zero.

### `hosc` oscillator phase

For the main, watch, and on-chip oscillators, in that order, each entry has
two `u64` values. The first is the time to the next edge. The second is its
remainder in units of 1/frequency of a tick. A stopped oscillator stores zeros.

Three bytes follow for the dividers that no register shows. Each counts the
edges since the last one where every divider of that clock starts a cycle.

| Byte | Clock | Range | Divided by |
| --- | --- | --- | --- |
| 0 | Main oscillator | 0–63 | 8, 16, 32 or 64 for medium speed |
| 1 | Watch clock | 0–7 | 2, 4 or 8 for the subclock |
| 2 | On-chip oscillator | 0–31 | 32 for the watch clock |

Files from hachistep 0.8.1 and earlier omit these bytes. Readers treat them as zero.

**Fallback.** Each running oscillator's next edge occurs one period after
loading, and each divider starts a cycle.

### `hbma` sensor history

The payload has three parts in order. Each group of axis records runs from
x to y to z.

| Part | Fields in order |
| --- | --- |
| Conversion cycle | `u64` time to the next step, `u64` remainder, step within the 12 steps per millisecond (0 asleep) |
| Analog front end, per axis | `u64` age up to 16 ms, `i64` output, `i64` rate of change. The latter two use 2⁻²⁴ µg. |
| Bandwidth filter, per axis | Sample count up to 64, then 64 `i16` ADC codes, oldest first |

**Fallback.** The analog front end settles at the acceleration in `PINS`.
Every recent sample equals the latest filtered code in the data registers.
The cycle starts at its first step.

### `hlcd` display scan

Revision 1 records these groups in order. Each field occupies one byte
unless a width appears below.

| Group | Fields in order |
| --- | --- |
| Clock | Running flag, `u64` time to next PWM step, `u64` remainder. Both time fields are zero while stopped. |
| Step rate in hertz | `u64` numerator, `u64` denominator |
| Values latched at frame start | Duty, icons enabled, initial COM, common reverse, start line, FRC frame count |
| Position | PWM steps per row, row, step, FRC frame |
| Inversion | Lines in effect, lines counted, inverted flag |
| Segment output latch | Two `u64` values |

**Fallback.** The scan starts a new frame with the current settings.

### `hfla` residual flash charge

A short programming pulse can change a cell's charge without changing the
stored bit. This chunk appears only when at least one page has residual charge.

Each affected 128-byte page starts with its `u16` address. Each cell then
has a `u64` charge, in byte order starting at bit 0 of each byte.
A programmed cell has charge `0xB333333333333314`.

**Fallback.** Each cell holds the charge implied by its stored bit.

## Ancillary chunks

| Tag | Fields in order | Purpose |
| --- | --- | --- |
| `wall` | `i64` Unix milliseconds, `i16` minutes east of UTC | Elapsed real time since capture |
| `cond` | Main, watch, and on-chip oscillator frequencies in hertz as three `u64` values, then `u16` battery-sense drop in millivolts | Board conditions that differ from a Pokéwalker |
| `time` | `u128` emulated time since power-on in 2⁻⁶⁴ s | One device timeline across capture and resume |

## Changing the format

| Change | Compatibility rule |
| --- | --- |
| Append fields or add an ancillary chunk | Keep the format version. Older readers skip the additions. |
| Add a kind of device activity | Add a critical chunk. Older readers reject states that contain it as unsupported. |
| Change the meaning of a refinement | Increment that chunk's revision. Older readers use its fallback. |
| Any other change | Increment the format version. |
