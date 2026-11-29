You can now reload firmware without losing the walker's EEPROM.

- File → Reload Firmware (Cmd/Ctrl+R) restarts the walker with the rebuilt firmware. Change Firmware, dropping a firmware file on a window, and Auto-Reload Firmware (`--watch-firmware`) also keep the EEPROM.
- hachistep reads firmware from the file you open and no longer keeps its own copy. If you move or delete that file, choose it again.
- Saving writes only the EEPROM. A `.hachistep` file appears next to it only when firmware changed flash, EEPROM status bits, or sensor calibration.
- View → Palettes… opens a window that applies each palette as you select it and edits colors by hex or HSV. Each walker can follow the default palette or keep its own.
- Clicking a sleeping screen or changing palettes wakes the walker. Turn this off in Settings → Display.
- On Windows and Linux, menus stay inside small windows. On macOS, right-click menus can extend past the window.
- Fixed the walker freezing when you dismiss "No Trainer found." with sound on.

Save states from earlier versions don't load. EEPROMs and settings still work.

[Desktop guide](https://github.com/lumirth/hachistep/blob/v0.6.0/docs/frontend.md)
