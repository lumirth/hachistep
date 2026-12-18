# Use hachistep on the desktop

[Download hachistep](https://github.com/lumirth/hachistep/releases/latest)
for your computer. To start a new Pokéwalker, you'll need a firmware image.

- **macOS**. Open the DMG and drag hachistep to Applications.
- **Windows**. Run the per-user installer or use the portable EXE. The installer
  can associate `.hachi` and `.pwstate` files without administrator access.
- **Linux**. Choose the AppImage or tarball. Both need X11 or Wayland, a Vulkan
  driver, and the glibc version from Ubuntu 24.04 or newer.

To build the GPUI Kit frontend from source, see [Build the desktop app](build.md#build-the-desktop-app).

## Start a walk

1. Select **Choose Firmware** and open a raw 49,152-byte Pokéwalker firmware image.
2. Choose **New Pokéwalker** for a blank EEPROM. To keep an existing walker's
   progress, drop its 65,536-byte EEPROM image on the window instead.
3. Use **A**, **S**, and **D** for the left, center, and right buttons.
   Hold **W** to simulate walking.
4. To keep walking without holding a key, enable **System → Walk**.
   Set the pace in **Tools → Walking**.

Use **Settings → General** to change the default firmware and playback settings.
To change shortcuts or held controls, open **Settings → Hotkeys**.

## Save and reopen a walker

Choose **File → Save** and give the walker a `.hachi` file. Each file keeps
the device state, firmware, and window settings together. These include the
palette, status bar, speed, fast-forward rate, walking pace, mute setting,
and quick slot.

Saving a walker leaves the imported EEPROM untouched. To get an updated EEPROM image,
choose **File → Export EEPROM**.

Open a recent walker from **Recent** or **File → Open Recent**. For other
files, use **File → Open**, drop the file on a window, or pass one or more
paths to `hachistep`. The app accepts `.hachi` documents, `.pwstate` snapshots,
EEPROM images, and firmware.

Each walker has its own window. Opening the same document again brings
its window forward.

On Windows and Linux, set file associations in **Settings → General**.
A second launch passes files to the running app. On macOS, the app declares
its file types when you install it.

### Protect your changes

After the first save, hachistep saves every 30 seconds and when you close
the window. To turn this off, clear **Settings → General → Auto-save**.

- If another program changes the file, autosave stops. **Save** replaces
  the file on disk. **File → Revert to Saved** discards your local changes.
- If you close an untitled walker or have unsaved changes with autosave off,
  choose **Save**, **Don't Save**, or **Cancel**.
- If you quit with windows open, hachistep reopens them where you stopped.
  After a crash it uses the last recovery record, updated every 30 seconds.
  Save a walker started with `--firmware` at least once to include it in recovery.

If the file on disk changed, hachistep opens the recovered copy untitled.
If recovery fails, set the copy aside or restart from its EEPROM.
**Restarting loses the clock and today's progress.**

For a 0.7 walker, keep the `.hachistep` file beside its EEPROM when you
import it. hachistep reads the saved flash, M95512 status bits, and sensor
calibration without changing either file. Old save slots don't carry over.

### Catch up the clock

A reopened walker resumes at its saved time. For a retail walker, choose
**System → Catch Up Clock** to advance to the current time once the walker rests.
The firmware's hourly and daily changes count toward its progress.

Enable **System → Catch Up When Opened** to do this whenever you open that
walker or a state file. Loading a slot doesn't trigger the clock reminder.

If the walker is more than a minute behind, you can also use **Catch Up Clock**
in the notice. Hide the notice in **Settings → General → Show when the clock is behind**.

## Return to an earlier point

Use **System → Save States** for temporary checkpoints. Each walker has ten
local slots. Slots you create before the first save move to the new document.
Press **Shift+F1** through **Shift+F10** to save, or **F1** through
**F10** to load. The slots stay on this computer when you share the document.

Loading a slot requires matching firmware. It pauses the walker and breaks
its link. **Edit → Undo** restores only that walker. Its peer keeps running
from its own state.

### Share a walker or save state

Choose the file to send.

- For a separate walker without bundled firmware, use **File → Export Without Firmware**.
- For a snapshot, choose **System → Save States → Save to File**. Set a default
  under **Settings → General → Firmware in exported states** to skip the prompt.

If firmware has rewritten its own flash, the file must include that flash.
Otherwise the recipient can supply matching firmware. hachistep checks
the walker's last firmware, the default, and recent files before asking.
Different firmware can crash the emulated walker.

## Connect to HeartGold or SoulSilver in melonDS

Use stock melonDS 1.1 on the same computer. Keep both emulators at normal
speed. Pausing, resetting, or closing a walker disconnects it.

### Configure stock melonDS once

**Use a trusted network.** The ARM9 debugger accepts unauthenticated
connections from other computers on your network.

1. Open **Config → Emu settings → Devtools** and enable the **ARM9 GDB stub**.
2. Under **CPU emulation**, clear **Enable JIT recompiler**.
3. Restart melonDS.

### Send a Pokémon for a stroll

1. Start HeartGold or SoulSilver in melonDS. Stay on the game's main menu.
2. In hachistep, open **Tools → Infrared** and select **melonDS**.
3. If you changed the debugger port, enter it under **ARM9 port**.
   Click **Connect** and wait for **Ready**.
4. In the game, choose **Connect to Pokéwalker**. Follow the prompts until
   the game waits for the walker.
5. Click **Show Pokéwalker** to focus the walker. If the screen is asleep,
   press a button to wake it, then release the button.
6. On a new walker, press **S** at the home screen. On a registered walker,
   select **Connect**.

The graph shows traffic in each direction. Check the result on the game
and the walker before closing either emulator.

### Reconnect after a game change

Disconnect before changing games or loading a melonDS state. Only one
walker can use a debugger port at a time.

hachistep installs a temporary adapter in game RAM. If an older adapter is
present, reset the game in melonDS and reconnect. Resetting removes the adapter.

All retail languages work. A ROM hack needs the retail infrared driver and
standard Pokéwalker protocol. hachistep rejects unrecognized drivers.

## Link two walkers

Open both walkers on the same computer. In **Tools → Infrared**, choose
**Local Link**. Click **Link** next to the other walker. Then select
**Connect** on both Pokéwalkers.

For a compatible emulator on the same computer, choose **TCP**.
For melonDS-IR, choose **Listen**. For PocketWalker, choose **Connect**
and use port 8081 unless you changed it. Packet timing makes connections
across a network unreliable. See [infrared timing](api.md#connect-devices).

## Customize the display

Choose **View → Palettes** to preview colors on the walker. Set both
midtones manually or blend them from the background and ink colors.
Each walker can follow the default palette or keep its own.

To share palettes with Stickwalker, import or export text files, or copy
and paste the records. Use one line per palette. Use `Name|PANEL|INK` for
blended midtones or `Name|PANEL|LIGHT|DARK|INK` for four explicit colors.

- To keep a palette from someone else's file, choose **Add to Palettes**.
- To see the colors without the firmware's contrast adjustment, turn off
  **View → Apply LCD Contrast**.
- To change the default palette, appearance, LCD margin, or screen wake
  behavior, open **Settings → Display**.

**View → Copy Screen** and **File → Save Screenshot** use the displayed size.
For native resolution, set **Settings → Display → Screenshot size** to 96 × 64.

## Test a firmware build

Choose **File → Reload Firmware** or press **Command+R** on macOS or
**Ctrl+R** on Windows and Linux. Use **File → Change Firmware** to switch files.
Both cold-boot the walker with its EEPROM, status bits, and calibration intact.

For automatic reloads, enable **File → Auto-Reload Firmware** or launch
with `--watch-firmware`. Otherwise a notice tells you when the file changes.
If firmware has rewritten flash, hachistep asks before reloading.
Choose **Edit → Undo** to restore the previous run.

## Install updates

hachistep checks daily. When an update is ready, select **Restart to Update**.
To disable automatic checks, open **Settings → General**.
