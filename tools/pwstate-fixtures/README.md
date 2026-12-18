# Save-state fixtures

These [version 1 states](../../docs/save-state.md) use [hachiware](https://github.com/lumirth/hachiware)
guest programs and a blank EEPROM. They contain no private firmware or save data.

| File | What it tests |
| --- | --- |
| `idle.pwstate` | Required chunks, `FLSH`, refinements, and `time` with no active operation |
| `idle-without-flash.pwstate` | A reader supplies `timer-b1-live-load-and-mode.bin` in place of `FLSH` |
| `eeprom-write.pwstate` | `EEPA` during a page write and `SENA` during sensor startup |
| `display-command.pwstate` | `SSUA`, `LCDA`, and `SENA` during a display command |
| `infrared.pwstate` | `SCIA` during transmission and `SENA` |

The [fixture generator](../../crates/hs-core/examples/pwstate_fixtures.rs)
captures each guest while the relevant operation is active. Released
fixtures stay available for [compatibility checks](../../docs/testing.md#check-the-file-format-independently).
