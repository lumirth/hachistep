- Applications can inspect and change the device without forking the core: read and edit every memory, read back inputs and outputs, set the clock, replace registers, and stop at breakpoints and watched addresses.
- The CLI gains `--edit`, `--rtc`, `--break`, `--watch` and `--continue`. `--edit ram:OFFSET:HEX` replaces `--write-ram ADDRESS:HEX`.

For embedders: `Images` owns its contents, with `Images::new(firmware, eeprom)` and `Machine::images()` to read them back. `read` and `edit` by `Domain` replace the per-memory getters and `write_ram`/`write_eeprom`; `NvDomain` becomes `Domain`, and nonvolatile events give offsets within it. Executor counters moved to `diagnostic::Internals`, and `RunResult` no longer carries `retired`.

[Embedding guide](https://github.com/lumirth/hachistep/blob/main/docs/api.md).
