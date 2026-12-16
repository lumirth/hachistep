use hs_runtime::{Buttons, Command, Completion, Player, Presentation, Runtime, Source};
use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

struct Guest {
    code: Vec<u8>,
}

impl Guest {
    fn new() -> Self {
        let mut g = Self {
            code: vec![0x79, 0x07, 0xff, 0x80], // mov.w #0xff80, r7
        };
        // Initialize SSU + GPIO for M95512 EEPROM and NT7508 LCD.
        for (addr, val) in [
            (0xFFFB, 0x14),
            (0xF0E0, 0x8C),
            (0xF0E1, 0x40),
            (0xF0E2, 0x86),
            (0xF0E3, 0xC0),
            (0xFFE4, 0x07),
            (0xFFD4, 0x05),
            (0xF087, 0x08),
            (0xFFEC, 0x01),
            (0xFFDC, 0x01),
        ] {
            g.byte(addr, val);
        }
        g
    }

    fn byte(&mut self, addr: u16, val: u8) {
        self.code
            .extend_from_slice(&[0xF8, val, 0x6A, 0x88, (addr >> 8) as u8, addr as u8]);
    }

    fn spi(&mut self, val: u8) {
        self.byte(0xF0EB, val);
        // Poll SSSR.TEND (bit 3), then read SSRDR.
        self.code.extend_from_slice(&[
            0x6A, 0x08, 0xF0, 0xE4, 0xE8, 0x08, 0x47, 0xF8, 0x6A, 0x08, 0xF0, 0xE9,
        ]);
    }

    fn lcd(&mut self, data: bool, bytes: &[u8]) {
        for &b in bytes {
            self.byte(0xFFD4, if data { 6 } else { 4 });
            self.spi(b);
            self.byte(0xFFD4, 5);
        }
    }

    fn enable_lcd(&mut self) {
        self.lcd(false, &[0x44, 32, 0x48, 64, 0xAB, 0x2F, 0xE8, 0xAF]);
        self.lcd(
            false,
            &[
                0x8A, 0x33, 0x8B, 0x33, 0x8C, 0x66, 0x8D, 0x66, 0x8E, 0x99, 0x8F, 0x99,
            ],
        );
        self.lcd(true, &[1, 0, 0, 1, 1, 1]);
    }

    fn write_eeprom(&mut self, addr: u16, data: &[u8]) {
        self.byte(0xFFD4, 1);
        self.spi(0x06); // WREN
        self.byte(0xFFD4, 5);
        self.byte(0xFFD4, 1);
        self.spi(0x02); // WRITE
        self.spi((addr >> 8) as u8);
        self.spi(addr as u8);
        for &b in data {
            self.spi(b);
        }
        self.byte(0xFFD4, 5);
    }

    fn wait_center_button(&mut self) {
        // mov.b @0xffde, r0l; btst #0, r0l; beq -8
        self.code
            .extend_from_slice(&[0x6A, 0x08, 0xFF, 0xDE, 0x73, 0x08, 0x47, 0xF8]);
    }

    fn finish(mut self, tag: u8) -> Vec<u8> {
        self.code.extend_from_slice(&[0x40, 0xFE]); // bra .
        let mut image = vec![0u8; 49_152];
        image[0] = 0x01;
        image[1] = 0x00;
        image[0x100..0x100 + self.code.len()].copy_from_slice(&self.code);
        // Embed a distinct non-executing tag byte so ROM builds have distinct hashes.
        image[49_151] = tag;
        image
    }
}

fn wait_for(
    player: &Player,
    timeout: Duration,
    mut predicate: impl FnMut(&Presentation) -> bool,
) -> Presentation {
    let deadline = Instant::now() + timeout;
    loop {
        let view = player.presentation();
        if predicate(&view) {
            return view;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for runtime state (ready={}, modified={}, display_on={}, error={:?}, save_error={:?})",
            view.ready,
            view.modified,
            view.display_enabled,
            view.error,
            view.save_error,
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// Send `command` and wait for the completion it reports.
fn complete(player: &Player, command: Command, done: fn(&Completion) -> bool) -> Presentation {
    let previous = player.presentation().completion.map(|(id, _)| id);
    player.send(command);
    wait_for(player, Duration::from_secs(5), |p| {
        p.completion
            .as_ref()
            .is_some_and(|(id, c)| Some(*id) != previous && done(c))
    })
}

fn close(player: &Player, save: bool, keep: bool) {
    player.send(Command::Close { save, keep });
    wait_for(player, Duration::from_secs(5), |p| p.closed);
}

fn open(runtime: &Runtime, source: Source, firmware: Option<&Path>) -> (Player, Presentation) {
    let player = runtime.player();
    player.send(Command::Open {
        source,
        firmware: firmware.map(Path::to_path_buf),
    });
    let view = wait_for(&player, Duration::from_secs(5), |p| p.ready);
    (player, view)
}

fn export_eeprom(player: &Player, path: &Path) -> Vec<u8> {
    complete(player, Command::ExportEeprom(path.into()), |c| {
        matches!(c, Completion::Written(_))
    });
    fs::read(path).unwrap()
}

/// A save state's `EEPR` status byte.
fn eeprom_status(state: &[u8]) -> u8 {
    let mut rest = &state[12..];
    loop {
        let size = u32::from_le_bytes(rest[4..8].try_into().unwrap()) as usize;
        if &rest[..4] == b"EEPR" {
            return rest[8 + 65_536];
        }
        rest = &rest[8 + size..];
    }
}

struct Setup {
    _dir: tempfile::TempDir,
    root: PathBuf,
    runtime: Runtime,
}

fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let runtime = Runtime::new(root.join("recovery"));
    Setup {
        _dir: dir,
        root,
        runtime,
    }
}

#[test]
fn an_imported_eeprom_stays_untouched_and_the_session_carries_the_work() {
    let Setup {
        _dir: _kept,
        root,
        runtime,
    } = setup();
    let fw_path = root.join("fw.bin");
    let eep_path = root.join("walker.bin");
    fs::write(&eep_path, vec![0xFFu8; 65_536]).unwrap();

    // ROM v1 writes [0x11, 0x22] to EEPROM 0x0010 and turns the LCD on.
    let mut g1 = Guest::new();
    g1.write_eeprom(0x0010, &[0x11, 0x22]);
    g1.enable_lcd();
    fs::write(&fw_path, g1.finish(1)).unwrap();

    let (player, opened) = open(&runtime, Source::Eeprom(eep_path.clone()), Some(&fw_path));
    assert!(opened.document.is_none() && opened.modified);
    wait_for(&player, Duration::from_secs(5), |p| p.display_enabled);
    let hash_v1 = opened.firmware.clone();

    let document = root.join("walker.hachi");
    let saved = complete(&player, Command::Save(Some(document.clone())), |c| {
        matches!(c, Completion::Saved(_))
    });
    assert_eq!(saved.document.as_deref(), Some(document.as_path()));
    assert_eq!(fs::read(&eep_path).unwrap(), vec![0xFF; 65_536]);
    let exported = export_eeprom(&player, &root.join("export.bin"));
    assert_eq!(&exported[0x10..0x12], &[0x11, 0x22]);

    // Rebuild the firmware in place (ROM v2), which adds [0x33] at 0x0012.
    let mut g2 = Guest::new();
    g2.write_eeprom(0x0012, &[0x33]);
    g2.enable_lcd();
    fs::write(&fw_path, g2.finish(2)).unwrap();
    let reloaded = complete(&player, Command::ReloadFirmware(fw_path.clone()), |c| {
        matches!(c, Completion::ReloadedFirmware(_))
    });
    assert_ne!(reloaded.firmware, hash_v1);
    let deadline = Instant::now() + Duration::from_secs(5);
    while export_eeprom(&player, &root.join("export.bin"))[0x10..0x13] != [0x11, 0x22, 0x33] {
        assert!(
            Instant::now() < deadline,
            "the rebuilt firmware never wrote 0x0012"
        );
        thread::sleep(Duration::from_millis(20));
    }

    // Closing with save writes the document; the EEPROM image never changes.
    close(&player, true, false);
    assert_eq!(fs::read(&eep_path).unwrap(), vec![0xFF; 65_536]);

    // The document reopens without its firmware file.
    fs::remove_file(&fw_path).unwrap();
    let (reopened, view) = open(&runtime, Source::Document(document.clone()), None);
    assert!(view.error.is_none());
    assert_eq!(view.firmware, reloaded.firmware);
    let exported = export_eeprom(&reopened, &root.join("export.bin"));
    assert_eq!(&exported[0x10..0x13], &[0x11, 0x22, 0x33]);
    close(&reopened, false, false);
    assert!(hs_runtime::recovered(&root.join("recovery")).is_empty());
}

#[test]
fn an_earlier_versions_companion_applies_on_import_and_is_left_alone() {
    let Setup {
        _dir: _kept,
        root,
        runtime,
    } = setup();
    let fw_path = root.join("nv.bin");
    let eep_path = root.join("nv_eep.bin");
    fs::write(&eep_path, vec![0xFFu8; 65_536]).unwrap();
    let mut guest = Guest::new();
    guest.enable_lcd();
    let firmware = guest.finish(10);
    fs::write(&fw_path, &firmware).unwrap();

    // What hachistep 0.7 wrote beside an EEPROM whose status had BP0 set:
    // HSTEPnv2, the SHA-256 of the body, then the firmware's hash, no flash,
    // status 0x04 and the 19-byte calibration.
    use sha2::{Digest, Sha256};
    let mut body = Sha256::digest(&firmware).to_vec();
    body.push(0);
    body.push(0x04);
    body.extend(19u32.to_le_bytes());
    body.extend([0x55; 19]);
    let mut companion = b"HSTEPnv2".to_vec();
    companion.extend(Sha256::digest(&body));
    companion.extend(&body);
    let companion_path = root.join("nv_eep.bin.hachistep");
    fs::write(&companion_path, &companion).unwrap();

    let (player, _) = open(&runtime, Source::Eeprom(eep_path.clone()), Some(&fw_path));
    let state = root.join("nv.pwstate");
    complete(&player, Command::SaveState(state.clone()), |c| {
        matches!(c, Completion::SavedState(_))
    });
    assert_eq!(eeprom_status(&fs::read(&state).unwrap()), 0x04);
    close(&player, false, false);
    assert_eq!(fs::read(&companion_path).unwrap(), companion);
    assert_eq!(fs::read(&eep_path).unwrap(), vec![0xFF; 65_536]);
}

#[test]
fn quitting_and_crashes_keep_every_session_for_the_next_launch() {
    let Setup {
        _dir: _kept,
        root,
        runtime,
    } = setup();
    let recovery = root.join("recovery");
    let fw_path = root.join("fw.bin");
    let mut guest = Guest::new();
    guest.write_eeprom(0x0040, &[0x77]);
    guest.enable_lcd();
    fs::write(&fw_path, guest.finish(30)).unwrap();

    // An untitled walker and a titled one, both kept at quit.
    let (untitled, _) = open(&runtime, Source::Blank, Some(&fw_path));
    let (titled, _) = open(&runtime, Source::Blank, Some(&fw_path));
    wait_for(&titled, Duration::from_secs(5), |p| p.display_enabled);
    let document = root.join("titled.hachi");
    complete(&titled, Command::Save(Some(document.clone())), |c| {
        matches!(c, Completion::Saved(_))
    });
    close(&untitled, false, true);
    close(&titled, false, true);

    let mut kept = hs_runtime::recovered(&recovery);
    assert_eq!(kept.len(), 2);
    kept.sort_by_key(|(_, document)| document.is_some());
    assert_eq!(kept[0].1, None);
    assert_eq!(kept[1].1.as_deref(), Some(document.as_path()));

    // The next launch reopens both, without firmware, and the titled one
    // under its document. Recovered sessions count as changed.
    fs::remove_file(&fw_path).unwrap();
    for (path, document) in kept {
        let (player, view) = open(
            &runtime,
            Source::Recovered {
                path,
                document: document.clone(),
            },
            None,
        );
        assert!(view.error.is_none());
        assert_eq!(view.document, document);
        assert!(view.modified);
        let exported = export_eeprom(&player, &root.join("export.bin"));
        assert_eq!(exported[0x40], 0x77);
        close(&player, false, false);
    }
    assert!(hs_runtime::recovered(&recovery).is_empty());
}

#[test]
fn a_failed_save_keeps_the_walker_open() {
    let Setup {
        _dir: _kept,
        root,
        runtime,
    } = setup();
    let fw_path = root.join("fw.bin");
    let mut guest = Guest::new();
    guest.enable_lcd();
    fs::write(&fw_path, guest.finish(40)).unwrap();
    let (player, _) = open(&runtime, Source::Blank, Some(&fw_path));

    // Closing an untitled walker with save has nowhere to write.
    player.send(Command::Close {
        save: true,
        keep: false,
    });
    wait_for(&player, Duration::from_secs(5), |p| p.error.is_some());

    // A document under a file, not a folder, cannot be written.
    fs::write(root.join("file"), b"").unwrap();
    let blocked = root.join("file").join("walker.hachi");
    player.send(Command::Save(Some(blocked.clone())));
    let failed = wait_for(&player, Duration::from_secs(5), |p| p.save_error.is_some());
    assert!(failed.document.is_none() && !failed.closed);

    // The walker still runs, and saves elsewhere.
    player.send(Command::Pause);
    let document = root.join("walker.hachi");
    let saved = complete(&player, Command::Save(Some(document.clone())), |c| {
        matches!(c, Completion::Saved(_))
    });
    assert!(saved.save_error.is_none() && document.is_file());
    close(&player, true, false);
}

#[test]
fn slots_load_undo_and_refuse_other_firmware() {
    let Setup {
        _dir: _kept,
        root,
        runtime,
    } = setup();
    let fw_path = root.join("state_fw.bin");

    // ROM waits for the Center button, then enables the LCD.
    let mut g1 = Guest::new();
    g1.wait_center_button();
    g1.enable_lcd();
    fs::write(&fw_path, g1.finish(20)).unwrap();
    let (player, initial) = open(&runtime, Source::Blank, Some(&fw_path));
    assert!(!initial.display_enabled);

    // Save slot 1 while the display is off.
    let slot1 = root.join("slots").join("slot-1.pwstate");
    complete(&player, Command::SaveState(slot1.clone()), |c| {
        matches!(c, Completion::SavedState(_))
    });

    // Press Center so the guest turns the LCD on.
    player.send(Command::Buttons(Buttons {
        left: false,
        center: true,
        right: false,
    }));
    wait_for(&player, Duration::from_secs(5), |p| p.display_enabled);
    player.send(Command::Buttons(Buttons::RELEASED));

    // Loading slot 1 turns the LCD off again and pauses, with undo.
    let loaded = complete(&player, Command::LoadState(slot1.clone()), |c| {
        matches!(c, Completion::LoadedState { exact: true })
    });
    assert!(!loaded.display_enabled && loaded.paused && loaded.can_undo);
    let undone = complete(&player, Command::UndoLoadState, |c| {
        matches!(c, Completion::UndidLoad)
    });
    assert!(undone.display_enabled);

    // After a firmware rebuild, the slot from the earlier build is refused.
    let mut g2 = Guest::new();
    g2.enable_lcd();
    fs::write(&fw_path, g2.finish(21)).unwrap();
    complete(&player, Command::ReloadFirmware(fw_path), |c| {
        matches!(c, Completion::ReloadedFirmware(_))
    });
    player.send(Command::LoadState(slot1));
    let failed = wait_for(&player, Duration::from_secs(5), |p| p.error.is_some());
    assert!(
        failed
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("firmware"),
        "expected a firmware mismatch, got {:?}",
        failed.error
    );
    close(&player, false, false);
}

#[test]
fn a_faulted_walker_still_closes() {
    let Setup {
        _dir: _kept,
        root,
        runtime,
    } = setup();
    let recovery = root.join("recovery");
    let fw_path = root.join("fw.bin");
    let mut guest = Guest::new();
    guest.code.extend_from_slice(&[0x5A, 0x00, 0xC0, 0x00]); // jmp @0xc000, unmapped
    fs::write(&fw_path, guest.finish(50)).unwrap();

    // No state can be captured, so quitting closes without a recovery copy
    // and Don't Save closes as ever.
    for keep in [true, false] {
        let (player, _) = open(&runtime, Source::Blank, Some(&fw_path));
        wait_for(&player, Duration::from_secs(5), |p| p.error.is_some());
        close(&player, false, keep);
    }
    assert!(hs_runtime::recovered(&recovery).is_empty());
}
