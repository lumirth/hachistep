# Desktop frontend

A GPUI Kit frontend for `hs-core`.

Build with Rust and the platform's native development tools, including the
Windows SDK on Windows. On Ubuntu 24.04, install the native libraries first:

```sh
sudo apt install clang libfontconfig-dev libwayland-dev libxkbcommon-x11-dev libx11-xcb-dev libssl-dev libzstd-dev libasound2-dev libudev-dev libvulkan1
```

Then build:

```sh
cargo run --manifest-path desktop/Cargo.toml -p hs-desktop --release --locked
```

Each window holds one walker session. **File → New Pokéwalker** starts one with a
blank EEPROM from the default firmware, set in **Settings → General**. **File → Open…**
takes a session (`.hachi`), a [save state](save-state.md) (`.pwstate`), a
65,536-byte EEPROM image or 49,152-byte firmware, and so do dropping a file on a
window and `hachistep FILE…`. On Windows and Linux a second launch hands its files to
the hachistep already running. On Windows and Linux, **Settings → General** can make
`.hachi` and `.pwstate` files open with hachistep; the macOS app declares them itself.

A session or save state may leave the firmware out. Opening one looks for firmware
with the SHA-256 the file names among the default firmware, recent firmware and the
firmware each walker last ran, and otherwise asks for it. Choosing other firmware
asks first, since a walker may crash on firmware it didn't save with. An imported EEPROM is read, never written: **File → Export EEPROM…** writes
the walker's EEPROM to a new image. hachistep 0.7 kept flash, M95512 status bits and
sensor calibration in a `.hachistep` file beside the EEPROM; importing applies it
and leaves it as it was. State slots from 0.7 don't load.

**File → Save** keeps the session as a `.hachi` document: a save state with the
firmware and the window's options, which any save-state reader can load. With
**Settings → General → Auto-save** on (the default), a saved
session writes itself every 30 seconds and when its window closes, unless the file
changed on disk since; then it stops and asks, and **Save** replaces the file.
Otherwise, closing a session with changes offers Save, Don't Save, or Cancel, and
**File → Revert to Saved…** returns to the last save. Untitled sessions always ask.

**System → Save States → Save to File…** asks whether to include the firmware, unless
**Settings → General → Firmware in exported states** says. **File → Export Without
Firmware…** writes a copy of the session without it, as a new walker. Firmware that
rewrote its own flash always goes in, since the file couldn't be loaded without it.

Every 30 seconds hachistep notes each open session in its data folder: the
document's name when the document holds the walker, otherwise a copy of the walker.
Quitting keeps them all, and the next launch reopens each window where it stopped,
saved or not; after a crash, it reopens them as last noted. A copy whose document
changed since opens untitled, leaving the document alone. A walker started with
`--firmware` is noted only once saved. A copy that no longer opens, after an update
say, offers to start the walker from its EEPROM, losing the clock and today's
progress, or to set the copy aside in the recovery folder.

A reopened session's clock resumes where it stopped. When a retail walker stopped
more than a minute ago, a notice says how long ago, with a **Catch Up Clock** button
and a close button; **Settings → General → Show when the clock is behind** turns the
notice off. Catching up, from the notice or **System → Catch Up Clock**, sets the clock
to now once the walker is at rest, counting the time as the firmware would have. With
**System → Catch Up When Opened** checked, that walker catches up each time its
session or save state opens. Loading a slot never puts the clock behind.

**File → Reload Firmware** (`Cmd/Ctrl+R`) reads the firmware file again and cold-boots
the walker with its current EEPROM, M95512 status and sensor calibration. **File →
Change Firmware…** loads different firmware the same way. **File → Auto-Reload
Firmware** or `--watch-firmware` reloads whenever the file changes; otherwise a
change shows a notice. **Edit → Undo** returns the walker as it was.
When the firmware has rewritten its own flash, reloading asks first.
`hachistep --firmware FILE [--eeprom FILE]` starts a walker from those files.

State slots 1–10 belong to a session's document and live in hachistep's data
folder; an untitled session's slots move to its document when first saved. A slot
saves at once, finishing the instruction under way; a linked or connected walker
waits for an instruction to end. Loading a state unlinks the walker and pauses it,
and refuses a state from other firmware than the walker runs. Undoing the load
returns this walker alone.

The **System** menu controls playback, mute, walking, and save states (**Quick Save**,
**Quick Load**, and the **Save States** submenu). F1–F10 load slots; Shift+F1 through
Shift+F10 save them. **Settings → Hotkeys** changes emulator shortcuts and held controls.

Palette, status bar, speed, fast-forward rate, walking pace, mute and the quick slot
are kept in the session. The firmware file a document last ran is remembered on this
computer, for **Reload Firmware**. **Settings → General** sets playback defaults for new windows. Hold W to walk,
or enable **System → Walk**. hachistep checks for updates once a day and offers
**Restart to Update** when one is ready. Turn this off in **Settings → General**.

**View → Palettes…** opens the Palettes window. Selecting a palette applies it at once.
The window edits palettes with manual or blended midtones, imports and exports `.txt`
files and clipboard text, and sets whether this session follows the default palette or
keeps its own. Import and export use one record per line, background to foreground:
`Name|PANEL|INK` blends the midtones and `Name|PANEL|LIGHT|DARK|INK` sets them.
stickwalker uses the same format.
A session keeps its palette's name and colors. Where the library lacks it, the
Palettes window lists it as the file's palette and offers **Add to Palettes**.
**Settings → Display** sets appearance, LCD margin, default palette, and screen wake.

**View → Copy Screen** and **File → Save Screenshot…** repeat each LCD pixel as many
logical pixels as the window shows it; **Settings → Display → Screenshot size** can
switch to 96 × 64. A walker's window reopens where it last closed.

**View → Apply LCD Contrast** applies the firmware's contrast setting. Turn it off
to see the palette colors directly. The Palettes window offers the same toggle for
its live preview.

Infrared connections require 100% speed. Pausing, resetting, or closing a player
disconnects it. Local links preserve each machine's clock state and forward optical
transitions at the next 64.64 time unit after emission. Lookahead on a copy of each walker finds the
next transition before either recipient runs past it. TCP exchanges decoded
115200-baud 8N1 bytes, groups outgoing optical bursts into socket writes, and
reconstructs optical input at observed arrival times. The wire format carries no
sender timestamps.

To connect a walker to stock melonDS 1.1 on the same computer, set up melonDS once:

1. Enable the ARM9 GDB stub under **Config → Emu settings → Devtools**.
   The debugger accepts unauthenticated connections from your network.
2. Under **CPU emulation**, clear **Enable JIT recompiler** and restart melonDS.

For each session:

1. Start HeartGold or SoulSilver in melonDS.
2. In hachistep, choose **Tools → Infrared…** and select **melonDS**.
   If you changed the ARM9 port, enter it beside **ARM9 port**.
   Click **Connect** and wait until hachistep connects.
3. On the game's main menu, select **Connect to Pokéwalker**.
   Follow the prompts until the game waits for the walker.
4. On a new walker's home screen, press the middle button. On a registered walker,
   select **Connect**. If the display is asleep, wake the walker and release the
   button first. In the Infrared window, **Show Walker** focuses the walker.
   S is the default middle key.

The Infrared window also offers **Local Link** for other open walkers and **TCP**
for compatible emulators. The connection diagram shows optical activity in each
direction. The game and walker display the transfer result.

Keep both emulators at normal speed during transfers. Disconnect hachistep before
changing games or loading a melonDS state, then reconnect.
Only one walker can use a melonDS debugger port at a time. If a game session contains
an older hachistep adapter, reset the game in melonDS before reconnecting.

hachistep recognizes the cartridge IR driver across all HGSS languages and in
hacks that retain the retail driver and the standard Pokéwalker protocol. It rejects
unrecognized drivers. The connection installs a temporary adapter in game RAM.
Reset the game to remove the adapter.

Start a walker from firmware and an EEPROM image (add `--watch-firmware` to reload on
rebuild):

```sh
cargo run --manifest-path desktop/Cargo.toml -p hs-desktop --release --locked -- --firmware firmware.bin --eeprom alice.bin
```

Packaging requires Python 3.11 or newer and a release desktop build. On macOS,
install the DMG builder in a virtual environment first:

```sh
python3 -m venv .venv
.venv/bin/python -m pip install -r desktop/requirements-macos.txt
.venv/bin/python desktop/package.py --out out/desktop
```

On Windows and Linux, run `python3 desktop/package.py --out out/desktop`. Windows
packaging needs [Inno Setup 6](https://jrsoftware.org/isinfo.php); Linux packaging
needs `HACHISTEP_LINUXDEPLOY` set to a
[linuxdeploy](https://github.com/linuxdeploy/linuxdeploy) AppImage.

The downloads are a macOS DMG; for Windows, a per-user installer and a portable EXE;
for Linux, an AppImage and a tarball. To install on macOS, open the DMG and drag
hachistep to Applications. The Windows installer needs no administrator account and
can make hachistep open `.hachi` and `.pwstate` files; elsewhere Settings → General
does that. Linux needs an X11 or Wayland session and a Vulkan driver. The AppImage
and tarball are built on Ubuntu 24.04 and need its glibc or newer.

The update feed lists the DMG, the portable EXE, the AppImage and the tarball. An
update replaces the running program with the same kind of download; an installed
Windows copy takes the portable EXE. Earlier builds choose by file extension, so the
feed must not list the installer. A Flatpak build turns off updates and file type
registration, since its store and manifest handle both.

The Release workflow builds downloads for version tags. Tagged releases sign and
notarize the macOS app and publish update feeds with the downloads. Run the workflow
manually to get review downloads for one platform or all platforms. CI builds
packages when packaging inputs change.

Release signing needs secrets `APPLE_CERTIFICATE_P12`, `APPLE_CERTIFICATE_PASSWORD`,
`APPLE_API_KEY`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID`, and `SPARKLE_PRIVATE_KEY`,
plus variables `HACHISTEP_SIGN_IDENTITY` and `HACHISTEP_UPDATE_KEY`.

The desktop pins an AccessKit 0.26.3 [KVO teardown backport](https://github.com/lumirth/accesskit/commit/e09cf84b8e0af7659423e5b91eed41c5ac2dd693) to prevent a macOS crash when closing a window after keyboard input. [Issue #10](https://github.com/lumirth/hachistep/issues/10) tracks returning to a published release.
