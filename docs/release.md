- Each Pokéwalker is now kept in a .hachi file with its full state, palette, and window options, instead of an EEPROM file. With Auto-save on, saved .hachi files are updated automatically, and open windows reopen where they stopped after quitting or a crash.
- Imported EEPROM files are never modified; a new EEPROM image can be saved with File → Export EEPROM… instead. Existing 0.7 .hachistep files still apply on import, while 0.7 state slots and per-EEPROM options don't carry over.
- Save states and .hachi files can be exported without firmware through Save to File… or File → Export Without Firmware…, with a default in Settings → General → Firmware in exported states. When one is opened, matching firmware is looked up from your default, recent, or previously used firmware, or you can choose one.
- When a Pokéwalker reopens, its clock resumes where it stopped. If it is more than a minute behind, a notice appears with Catch Up Clock to advance the clock to the current time; automatic catch-up on open is under System → Catch Up When Opened.
- Pokéwalker (.hachi), save state (.pwstate), and EEPROM files can be opened from the file manager or command line, in the running copy of hachistep if one is open. On Windows and Linux, hachistep can be set as the app for .hachi and .pwstate files in Settings → General.
- Screenshots are now saved at the displayed window size, or at 96 × 64 under Settings → Display → Screenshot size. Each Pokéwalker window reopens where it last closed.
- Windows now has a per-user installer alongside the portable EXE, and Linux has an AppImage alongside the tarball. Each updates in place.

Fixed Settings window sizing across pages and start window layout when no firmware is set.

For developers: memory inspection and editing, breakpoints, a C interface, and new CLI options are covered in the [Embedding guide](https://github.com/lumirth/hachistep/blob/v0.8.0/docs/api.md).

[Desktop guide](https://github.com/lumirth/hachistep/blob/v0.8.0/docs/frontend.md).
