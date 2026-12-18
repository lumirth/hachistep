# Hardware interpretations

The [component manuals](sources.md) sometimes disagree, and some give a
range where the emulator needs one value. The choices below distinguish
documented behavior from inferences and nominal board values.

## CPU and register behavior

The H8/38606 addition changes the memory map but retains H8/300H instruction
semantics. The target manual supplies the instruction list and timing tables.
The software manual gives the order of bus accesses.

### Conflicting instruction descriptions

**MOV.L and PUSH.L with ER7.** The encodings match, but the two ordered-access
rows disagree. hachistep follows the high-word-first MOV.L sequence.
When the source and address use the same register, the instruction description
requires its updated value. See the software manual, pp. 127 and 241.

**MOV.L displacement stores.** The instruction description and consolidated
table disagree about the selector's high bit. hachistep accepts both values.
[GNU binutils](https://gnu.googlesource.com/binutils-gdb/+/8ea833b706790cbf50ef3b46028a9ea0d8ecd462/gas/testsuite/gas/h8300/movlh.s)
emits the form with the bit set. See the software manual, pp. 127 and 210.

**TRAPA.** The instruction description and ordered sequence both give 14 states.
The target appendix omits four internal states. The model uses 14.
See the software manual, pp. 186 and 243.

### Flags, exceptions, and unsupported encodings

| Case | Behavior and evidence |
| --- | --- |
| Exception stack | Normal mode duplicates CCR in both bytes, as in hardware manual Figure 3.5. |
| STC.W | The unspecified odd byte reads as zero in the model. See Q&A -037A. |
| SUBX | Z stays set across zero results, following the target flag table. |
| Division | The manuals leave some results open. The model keeps the destination on division by zero and truncates overflow. |
| Unassigned encoding | The host receives a decode error. |

The watchdog MOV.B write defect depends on the instruction's address.
Revision B of TN-H8*-A309 supersedes revision A.

## Supply and battery sensing

### Reset after power returns

The nominal reset circuit has a 100 nF capacitor and the manual's typical
100 kΩ pull-up. Its time constant is 10 ms. From full discharge, the circuit
reaches 0.8 VCC after about 16.094 ms. The capacitance and threshold are
board assumptions.

Reset release then takes eight reference-clock edges. A watchdog reset
has its own hold of 512 ROSC cycles.

### How long RAM survives a power cut

The documented RAM retention boundary is 1.5 V. That tells us where retention
becomes uncertain. It doesn't tell us when a particular cell loses its value.

Below the boundary, the model adds `max(1500 - Vrail_mV, 0) * dt_ms` to
the accumulated exposure. Above the boundary, exposure resets to zero.
At 15,000 mV·ms the model loses volatile state. With a zero rail, a cut
shorter than 10 ms preserves it.

Both the exposure rule and the shared retention threshold across components
are approximations.

### Oscillator startup

A cold oscillator can't supply clock edges until it stabilizes. The model
uses typical values or bounds from the manual.

| Oscillator | Supply | Delay |
| --- | --- | --- |
| Main crystal | At least 2.7 V | 300 µs |
| Main crystal | At least 2.2 V and below 2.7 V | 600 µs |
| Main crystal | Below 2.2 V | 50 ms |
| ROSC | All modeled supplies | 15 µs |
| Watch crystal | At least 2.2 V | 2 s |
| Watch crystal | Below 2.2 V | 4 s |

### Battery reading

The ADC uses AVCC as its reference. The nominal count is
`clamp(floor(1024 * Vin / AVCC + 0.5), 0, 1023)`. The ADC shifts the result
left by six bits.

Retail firmware drives P84 high, waits, then averages eight channel 7 samples.
The EEPROM calibration stores a count. The model separately assumes an
effective 600 mV drop from the supply to the sense input. Changing calibration
doesn't change that drop.

`Conditions` and the [CLI supply options](cli-reference.md#initial-conditions-and-inspection)
let experiments vary the rail, reference, and sense drop independently.

## Nonvolatile programming

The datasheets specify how to program each part and verify completion.
They don't predict the bytes left by an interrupted pulse.

For flash, EEPROM, and sensor memory, hachistep models partial changes to
individual cells. Repeating an interruption at the same instant gives the
same bytes. Those bytes are a prediction, not a measurement.

A [save state](save-state.md) preserves the timing of EEPROM and sensor writes
in progress. It can also preserve residual charge from flash pulses too short
to change a bit. An active flash programming sequence must finish before capture.
A persistent image export keeps only the values reached at the time of export.

## Sensor

Bosch's datasheet and calibration code agree on the offset encoding.
The transfer functions for gain, temperature trim, analog response, and noise
are incomplete, so the model uses nominal values.

Where the status-bit and wake-duration descriptions disagree, the register map
and Bosch's driver provide the basis for interpretation. Retail firmware sets
bit 7 of protected register `0x1e` at startup. The model retains that write.
The available sources don't establish its analog effect.

Four-wire SPI uses mode 3. Each write pairs an address with data. Reads
increment the address. See Bosch section 4.1 and the reconstruction's
`pw_accel_bma150.c`.

## Display

### Why the column counter stops at `FFH`

The NT7508 register description on p. 15 and byte map on p. 16 imply that
the counter stops at `FFH`. Page 33 describes a wrap. A wrap would corrupt
column zero when retail firmware draws a sprite beyond the right edge.
The model stops the counter.

The reset list on p. 29 explains why command `E2` retains RAM. Pending
parameters survive chip-select changes because retail firmware writes
commands and parameters in separate transactions.

### From drive values to an image

Retail firmware selects 64 rows, three-frame FRC, nine-step PWM, and a clock
divisor of three. A nominal 122 kHz oscillator gives about 70.602 Hz.
The palette widths set the duty cycle.

- `display()` returns normalized duty across PWM and FRC.
- `display_drive()` reports nominal V0 through V4 and electrode voltages in
  microvolts. The equations come from NT7508 pp. 10, 25–28, and 42–50.

The board rail feeds VCI and VDDA. Temperature compensation uses 1.4 V
at 25 °C. OTP test mode applies the signed contrast offset in EV steps.
The board supplies LCD voltages internally and has no OTP programming voltage.

The voltage model describes steady state. A disabled stage makes its level
unavailable. The pump also needs 3 V above temperature-compensated V0.
The panel's optical response determines how those voltages look on screen.
That choice belongs to the frontend.

## Reconfiguration and infrared

### RTC timing

The manual and application note establish the busy interval's duration but
leave its phase open. The model places it at watch ticks 7680 through 8192.
That phase affects writes that race a calendar update. Malformed BCD values
follow the widths of the digit counters.

For serial changes during transfers, IIC collision windows, comparator
settling, and some timer transitions, the manuals specify a software
sequence. The corresponding code records the circuit assumptions behind
the timing.

### Why Timer W ignores writes in module standby

Module standby (`CKSTPR2.TWCKSTP = 0`) differs from gating the clock.
An interrupt request already active at entry remains active until standby
ends. Software can't clear it in standby. See REJ09B0152-0300, section 10.7,
item 4.

The manual leaves writes during standby unspecified. The retail firmware
sequence in `pw` narrows the possibilities.

1. `IrFinish` leaves `IMFA` set.
2. `BeepLoadScore` sets `IMIEA` while Timer W is in module standby.
3. `BeepEnableTimer` cancels standby before clearing `IMFA`.

If step 2 raised an interrupt, the handler couldn't clear the request.
The walker would freeze before step 3. Retail walkers complete the sequence.

hachistep therefore ignores byte writes to `0xF0F0` through `0xF0F5` in
module standby, including `TIERW` and `TSRW`. Sixteen-bit `TCNT` and `GR`
accesses remain available for bus-width diagnostics.
The `power-module-standby-timer-w-*` cases cover both behaviors.

### Infrared delivery

The receiver sees incident light levels at specific times. The host defines
the channel between devices. The [connection API](api.md#connect-devices)
explains when each change must reach the peer.
