- Applications can inspect and change the device without forking the core: read and edit every memory, read back inputs and outputs, and set the clock to any point in a second.
- A debugger runs to breakpoints and watched addresses without slowing ordinary runs.
- Save states keep a walker as its chips define it, transfers and writes under way included, in a documented format ([save-state.md](https://github.com/lumirth/hachistep/blob/main/docs/save-state.md)). A loaded walker continues as the original would have. `Machine::capture`, `save_state` and `from_save_state` write and load them; `StateFile` and `StateWriter` read and write the container; errors tell a damaged file from one this version can't load, and `Images::recover` reads an intact state's EEPROM and flash for a fresh start.
- Save states replace `Snapshot`. For undo or lookahead within one run, clone the `Machine`. The CLI's `--load-state` and `--save-state` read and write save states, and `--out` no longer writes `state.bin`.
- The desktop keeps each window as a session document (`.hachi`), a save state with the firmware and window options. Sessions save themselves when **Auto-save** is on, never over a file changed elsewhere, and quitting or a crash reopens every window where it stopped. EEPROM images are imported, never written; **Export EEPROM…** writes a new image. A 0.7 `.hachistep` file beside an EEPROM still applies on import. Slots belong to a session's document and live in hachistep's data folder; 0.7 slots and per-EEPROM options don't carry over.
- `hs-retail` reads a retail walker's steps and brings a resting walker up to date at once, given step counts from a phone it hasn't seen yet, with the saves, diary, history and clock the firmware would have kept.
- `hs-ir` turns the walker's infrared light into bytes and back; the desktop's network link uses it.
- `hs-ffi` gives native frontends a C interface (`crates/hs-ffi/include/hachistep.h`).
- The CLI gains `--edit`, `--rtc`, `--break`, `--watch` and `--continue`. `--edit ram:OFFSET:HEX` replaces `--write-ram ADDRESS:HEX`.

For embedders: `Images` owns its contents, with `Images::new(firmware, eeprom)` and `Machine::images()` to read them back. `read` and `edit` by `Domain` replace `write_ram`, `write_eeprom` and the copying getters, while `ram` and `lcd_ram` still borrow; `NvDomain` becomes `Domain`, and nonvolatile events give offsets within it. Executor counters moved to `diagnostic::Internals`, and `RunResult` no longer carries `retired`.

[Embedding guide](https://github.com/lumirth/hachistep/blob/main/docs/api.md).
