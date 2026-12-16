# Save-state fixtures

Save states in [format](../../docs/save-state.md) version 1, captured from
[hachiware](https://github.com/lumirth/hachiware) guests with a blank EEPROM, so
they hold no private firmware or save. Every later reader must still judge them
as the compatibility contract says: load them, migrate them, or offer recovery.

| File | Holds |
| --- | --- |
| `idle.pwstate` | Every required chunk, `FLSH`, the refinements and `time`, with nothing under way |
| `idle-without-flash.pwstate` | The same without `FLSH`; `timer-b1-live-load-and-mode.bin` is its firmware |
| `eeprom-write.pwstate` | `EEPA` during a page write cycle, and `SENA` during sensor start-up |
| `display-command.pwstate` | `SSUA`, `LCDA` and `SENA` |
| `infrared.pwstate` | `SCIA` during an infrared transmission, and `SENA` |

`crates/hs-core/examples/pwstate_fixtures.rs` wrote them. Add fixtures when the
format gains a chunk; keep old ones when it changes.
