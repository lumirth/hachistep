use hs_runtime::{Buttons, Command, Completion, Player, Presentation, Runtime};
use std::{
    fs,
    path::Path,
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

    fn write_eeprom_status(&mut self, status: u8) {
        self.byte(0xFFD4, 1);
        self.spi(0x06); // WREN
        self.byte(0xFFD4, 5);
        self.byte(0xFFD4, 1);
        self.spi(0x01); // WRSR
        self.spi(status);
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
            "timed out waiting for runtime state (ready={}, modified={}, display_on={}, error={:?}, eeprom_error={:?})",
            view.ready,
            view.modified,
            view.display_enabled,
            view.error,
            view.eeprom_error,
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn companion_path(eeprom: &Path) -> std::path::PathBuf {
    let mut name = eeprom.as_os_str().to_owned();
    name.push(".hachistep");
    name.into()
}

#[test]
fn firmware_reload_preserves_eeprom_and_omits_companion_on_normal_writes() {
    let dir = tempfile::tempdir().unwrap();
    let fw_path = dir.path().join("fw.bin");
    let eep_path = dir.path().join("walker.bin");
    fs::write(&eep_path, vec![0xFFu8; 65_536]).unwrap();

    // ROM v1: writes [0x11, 0x22] to EEPROM 0x0010 and turns LCD on.
    let mut g1 = Guest::new();
    g1.write_eeprom(0x0010, &[0x11, 0x22]);
    g1.enable_lcd();
    fs::write(&fw_path, g1.finish(1)).unwrap();

    let runtime = Runtime::new();
    let player = runtime.player();
    player.send(Command::Open {
        firmware: fw_path.clone(),
        eeprom: Some(eep_path.clone()),
    });
    let opened = wait_for(&player, Duration::from_secs(5), |p| {
        p.ready && p.display_enabled && p.modified
    });
    let hash_v1 = opened.firmware.clone();

    player.send(Command::SaveEeprom);
    wait_for(&player, Duration::from_secs(5), |p| {
        matches!(p.completion, Some((_, Completion::SavedEeprom(_)))) && !p.saving
    });

    let saved = fs::read(&eep_path).unwrap();
    assert_eq!(&saved[0x10..0x12], &[0x11, 0x22]);
    assert!(
        !companion_path(&eep_path).exists(),
        "normal EEPROM session should not create a .hachistep sidecar"
    );

    // Rebuild firmware in place (ROM v2): writes [0x33] to EEPROM 0x0012 while keeping 0x0010..0x0012.
    let mut g2 = Guest::new();
    g2.write_eeprom(0x0012, &[0x33]);
    g2.enable_lcd();
    fs::write(&fw_path, g2.finish(2)).unwrap();

    let prev_completion = player.presentation().completion.map(|(id, _)| id);
    player.send(Command::ReloadFirmware(fw_path.clone()));
    let reloaded = wait_for(&player, Duration::from_secs(5), |p| {
        p.completion.as_ref().map(|(id, _)| *id) != prev_completion
            && matches!(p.completion, Some((_, Completion::ReloadedFirmware(_))))
            && p.modified
    });
    assert_ne!(reloaded.firmware, hash_v1);

    let prev_completion = reloaded.completion.map(|(id, _)| id);
    player.send(Command::SaveEeprom);
    wait_for(&player, Duration::from_secs(5), |p| {
        p.completion.as_ref().map(|(id, _)| *id) != prev_completion
            && matches!(p.completion, Some((_, Completion::SavedEeprom(_))))
            && !p.saving
    });

    let after_reload = fs::read(&eep_path).unwrap();
    assert_eq!(&after_reload[0x10..0x13], &[0x11, 0x22, 0x33]);
    player.send(Command::Close);
    wait_for(&player, Duration::from_secs(5), |p| p.closed);

    // External tool edits walker.bin directly; reopening with ROM v2 succeeds cleanly.
    let mut edited = fs::read(&eep_path).unwrap();
    edited[0x20] = 0x5A;
    fs::write(&eep_path, &edited).unwrap();
    let reopened = runtime.player();
    reopened.send(Command::Open {
        firmware: fw_path,
        eeprom: Some(eep_path.clone()),
    });
    let view = wait_for(&reopened, Duration::from_secs(5), |p| p.ready);
    assert!(view.error.is_none());
    reopened.send(Command::Close);
    wait_for(&reopened, Duration::from_secs(5), |p| p.closed);
}

#[test]
fn eeprom_status_survives_rebuilt_firmware() {
    let dir = tempfile::tempdir().unwrap();
    let fw_path = dir.path().join("nv.bin");
    let eep_path = dir.path().join("nv_eep.bin");
    fs::write(&eep_path, vec![0xFFu8; 65_536]).unwrap();

    // ROM writes M95512 status register (BP0 = 0x04), exercising extra NV state.
    let mut g1 = Guest::new();
    g1.write_eeprom_status(0x04);
    g1.enable_lcd();
    fs::write(&fw_path, g1.finish(10)).unwrap();

    let runtime = Runtime::new();
    let player = runtime.player();
    player.send(Command::Open {
        firmware: fw_path.clone(),
        eeprom: Some(eep_path.clone()),
    });
    wait_for(&player, Duration::from_secs(5), |p| {
        p.ready && p.display_enabled && p.modified
    });
    player.send(Command::SaveEeprom);
    wait_for(&player, Duration::from_secs(5), |p| {
        matches!(p.completion, Some((_, Completion::SavedEeprom(_)))) && !p.saving
    });
    assert!(
        companion_path(&eep_path).exists(),
        "non-default M95512 status should persist a lazy .hachistep companion"
    );
    player.send(Command::Close);
    wait_for(&player, Duration::from_secs(5), |p| p.closed);

    // Rebuilding firmware (different hash) re-flashes, while the companion supplies BP0.
    let mut g2 = Guest::new();
    g2.write_eeprom(0x0014, &[0x44]);
    g2.enable_lcd();
    fs::write(&fw_path, g2.finish(11)).unwrap();
    let player2 = runtime.player();
    player2.send(Command::Open {
        firmware: fw_path,
        eeprom: Some(eep_path.clone()),
    });
    let view = wait_for(&player2, Duration::from_secs(5), |p| {
        p.ready && p.display_enabled && p.modified
    });
    assert!(view.error.is_none());
    player2.send(Command::SaveEeprom);
    wait_for(&player2, Duration::from_secs(5), |p| {
        matches!(p.completion, Some((_, Completion::SavedEeprom(_)))) && !p.saving
    });
    assert!(
        companion_path(&eep_path).exists(),
        "BP0 status from before the reflash should keep the companion"
    );
    player2.send(Command::Close);
    wait_for(&player2, Duration::from_secs(5), |p| p.closed);
}

#[test]
fn save_state_load_undo_and_firmware_mismatch_rejection() {
    let dir = tempfile::tempdir().unwrap();
    let fw_path = dir.path().join("state_fw.bin");
    let eep_path = dir.path().join("state_eep.bin");
    fs::write(&eep_path, vec![0xFFu8; 65_536]).unwrap();

    // ROM waits for Center button, then enables LCD.
    let mut g1 = Guest::new();
    g1.wait_center_button();
    g1.enable_lcd();
    fs::write(&fw_path, g1.finish(20)).unwrap();

    let runtime = Runtime::new();
    let player = runtime.player();
    player.send(Command::Open {
        firmware: fw_path.clone(),
        eeprom: Some(eep_path.clone()),
    });
    let initial = wait_for(&player, Duration::from_secs(5), |p| p.ready);
    assert!(!initial.display_enabled);

    // Save slot 1 while display is off.
    let slot1 = hs_runtime::slot_path(&eep_path, 1);
    player.send(Command::SaveState(slot1.clone()));
    let saved = wait_for(&player, Duration::from_secs(5), |p| {
        matches!(p.completion, Some((_, Completion::SavedState(_))))
    });
    assert!(saved.slots[0].is_some());

    // Press Center button so the guest turns LCD on.
    player.send(Command::Buttons(Buttons {
        left: false,
        center: true,
        right: false,
    }));
    wait_for(&player, Duration::from_secs(5), |p| p.display_enabled);
    player.send(Command::Buttons(Buttons::RELEASED));

    // Load slot 1 -> LCD returns to off and emulation pauses with undo available.
    let prev = player.presentation().completion.map(|(id, _)| id);
    player.send(Command::LoadState(slot1.clone()));
    let loaded = wait_for(&player, Duration::from_secs(5), |p| {
        p.completion.as_ref().map(|(id, _)| *id) != prev
            && matches!(p.completion, Some((_, Completion::LoadedState)))
    });
    assert!(!loaded.display_enabled);
    assert!(loaded.paused);
    assert!(loaded.can_undo);

    // Undo load -> LCD returns to on.
    let prev = loaded.completion.map(|(id, _)| id);
    player.send(Command::UndoLoadState);
    let undone = wait_for(&player, Duration::from_secs(5), |p| {
        p.completion.as_ref().map(|(id, _)| *id) != prev
            && matches!(p.completion, Some((_, Completion::UndidLoad)))
    });
    assert!(undone.display_enabled);

    // Reload a different firmware image -> loading slot 1 from v1 must reject with an error.
    let mut g2 = Guest::new();
    g2.enable_lcd();
    fs::write(&fw_path, g2.finish(21)).unwrap();
    let prev = undone.completion.map(|(id, _)| id);
    player.send(Command::ReloadFirmware(fw_path));
    wait_for(&player, Duration::from_secs(5), |p| {
        p.completion.as_ref().map(|(id, _)| *id) != prev
            && matches!(p.completion, Some((_, Completion::ReloadedFirmware(_))))
    });
    player.send(Command::LoadState(slot1));
    let failed = wait_for(&player, Duration::from_secs(5), |p| p.error.is_some());
    assert!(
        failed
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("firmware"),
        "expected firmware mismatch error, got {:?}",
        failed.error
    );

    player.send(Command::Close);
    wait_for(&player, Duration::from_secs(5), |p| p.closed);
}
