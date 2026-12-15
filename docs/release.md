- Applications can inspect and change the device without forking the core: read and edit every memory, read back inputs and outputs, and set the clock to any point in a second.
- A debugger runs to breakpoints and watched addresses and replaces registers, without slowing ordinary runs.
- `hs-retail` reads a retail walker's steps and brings a resting walker up to date at once: hourly step totals from a phone, applied once through a ledger kept beside the save, with the saves, diary, history and clock the firmware would have kept. `Portable` carries a resting walker, including today's steps, across hachistep versions.
- `hs-ir` turns the walker's infrared light into bytes and back; the desktop's network link uses it.
- `hs-ffi` gives native frontends a C interface (`crates/hs-ffi/include/hachistep.h`).
- The CLI gains `--edit`, `--rtc`, `--break`, `--watch` and `--continue`. `--edit ram:OFFSET:HEX` replaces `--write-ram ADDRESS:HEX`.

For embedders: `Images` owns its contents, with `Images::new(firmware, eeprom)` and `Machine::images()` to read them back. `read` and `edit` by `Domain` replace `write_ram`, `write_eeprom` and the copying getters, while `ram`, `lcd_ram` and `lcd_icons` still borrow; `NvDomain` becomes `Domain`, and nonvolatile events give offsets within it. Executor counters moved to `diagnostic::Internals`, and `RunResult` no longer carries `retired`.

[Embedding guide](https://github.com/lumirth/hachistep/blob/main/docs/api.md).
