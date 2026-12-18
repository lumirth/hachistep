# CLI input and option reference

`hachistep inspect` reports image identities without advancing the device.
`run` executes one walker. `link` runs two walkers on the same timeline.
[Run firmware with the CLI](cli.md) has complete examples.

## Input records

The first column is absolute device time in microseconds. Rows have no header.
The parser accepts blank lines and `#` comments. The examples below are
independent records.

| Record | Meaning |
| --- | --- |
| `1000,buttons,0,1,0` | Left, center, right pressed flags. |
| `2000,buttons,0,0,0` | Release all buttons. |
| `0,accel,0,0,1000000` | X, Y, Z specific force in signed micro-g, including gravity. Range is ±32 g. |
| `0,temperature,20000` | Temperature in millidegrees Celsius. |
| `500000,supply,2900` | Board supply in millivolts. |
| `500000,power,0` | Disconnect the battery. `1` reconnects it. |
| `100,ir,1` | Incident optical emission. `0` removes it. |
| `1000,reset,0` | Assert active-low RES. `1` drives it high. |
| `100,nmi,0` | Drive NMI low. Its initial level is high. |
| `100,analog,pb4,1900` | Drive an analog package pin in millivolts. |
| `300,analog,pb4,release` | Release the analog pin. |
| `100,digital,p11,1` | Drive a digital package pin. Values are `0`, `1`, or `release`. |

Analog fixture names are `pb0` through `pb5` and `vcref`. Digital fixture names are
`p10` through `p12`, `p30` through `p32`, `p90` through `p93`, and `adtrg`.
A low NMI at reset release can select an unsupported manufacturer boot mode.

## Initial conditions and inspection

`--load-state` restores initial conditions from the file. It conflicts with
`--eeprom`, `--status`, `--sensor-nv`, `--supply-mv`, `--avcc-mv`, and
`--battery-drop-mv`.

| Option | Purpose |
| --- | --- |
| `--status VALUE` | Load persistent M95512 status bits, decimal or `0x` hexadecimal. Defaults to zero. |
| `--sensor-nv FILE` | Load a 19-byte BMA150 configuration and calibration image. |
| `--supply-mv VALUE` | Set the initial board supply. Defaults to 3000 mV. |
| `--avcc-mv VALUE` | Supply an external ADC-reference fixture. The default follows the board rail. |
| `--battery-drop-mv VALUE` | Set the effective battery-sense drop. Defaults to 600 mV. |
| `--peek ADDRESS` | Inspect a hexadecimal address after execution without guest side effects. Repeatable. |
| `--edit DOMAIN:OFFSET:HEX` | Edit memory before execution, for example `--edit ram:e:0064` for guest address `f78e`. Domains are `ram`, `eeprom`, `eeprom-status`, `sensor-nv`, `lcd-ram` and `lcd-icons`. Repeatable. |
| `--rtc [WEEKDAY/]HH:MM:SS[.FRACTION]` | Set the RTC before execution, in 24-hour time, weekday 0 to 6 from Sunday. |
| `--break ADDRESS` | Stop before the instruction at a hexadecimal address. Repeatable. |
| `--watch START[-END][:r\|w\|rw]` | Stop after a CPU data access in a hexadecimal address range. Repeatable. |
| `--continue` | Report each stop and continue to the endpoint. |
| `--chunk-us VALUE` | Bound each host execution call to this many microseconds. |

The output file `eeprom.status` holds one binary byte. Its numeric value
is the `--status` argument for a fresh boot with the same protection bits.

## Stops and timestamps

By default, execution ends at the first stop. With `--continue`, the report
lists each stop and its time. The exact timestamp is an unsigned 64.64 value
in seconds. The microsecond display truncates it.

At an early stop, `--save-state` requires an instruction boundary.
[Memory edits](api.md#inspect-and-change-the-device) do not change an
instruction the CPU already fetched.
