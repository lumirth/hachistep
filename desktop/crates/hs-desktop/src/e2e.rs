use crate::{
    commands::{self, Intent},
    menu_bar,
    palettes::PalettesWindow,
    player::PlayerView,
    settings::Preferences,
    Desktop, OpenWindow,
};
use gpui_kit::{base::GlobalState, point, px, size, Bounds, TestAppContext};
use hs_runtime::{Presentation, Runtime};
use std::{
    collections::BTreeMap,
    fs,
    sync::mpsc,
    time::{Duration, Instant},
};

fn emit_byte(code: &mut Vec<u8>, addr: u16, val: u8) {
    code.extend_from_slice(&[0xF8, val, 0x6A, 0x88, (addr >> 8) as u8, addr as u8]);
}

fn emit_spi(code: &mut Vec<u8>, val: u8) {
    emit_byte(code, 0xF0EB, val);
    code.extend_from_slice(&[
        0x6A, 0x08, 0xF0, 0xE4, 0xE8, 0x08, 0x47, 0xF8, 0x6A, 0x08, 0xF0, 0xE9,
    ]);
}

fn build_wake_guest_rom(tag: u8) -> Vec<u8> {
    let mut code = vec![0x79, 0x07, 0xff, 0x80]; // mov.w #0xff80, r7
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
        emit_byte(&mut code, addr, val);
    }
    // Wait for Center button press (Port B bit 0 == 1) before turning LCD on.
    code.extend_from_slice(&[0x6A, 0x08, 0xFF, 0xDE, 0x73, 0x08, 0x47, 0xF8]);
    for &cmd in &[
        0x44u8, 32, 0x48, 64, 0xAB, 0x2F, 0xE8, 0xAF, 0x8A, 0x33, 0x8B, 0x33, 0x8C, 0x66, 0x8D,
        0x66, 0x8E, 0x99, 0x8F, 0x99,
    ] {
        emit_byte(&mut code, 0xFFD4, 4);
        emit_spi(&mut code, cmd);
        emit_byte(&mut code, 0xFFD4, 5);
    }
    for &px in &[1u8, 0, 0, 1, 1, 1] {
        emit_byte(&mut code, 0xFFD4, 6);
        emit_spi(&mut code, px);
        emit_byte(&mut code, 0xFFD4, 5);
    }
    code.extend_from_slice(&[0x40, 0xFE]); // bra .
    let mut image = vec![0u8; 49_152];
    image[0] = 0x01;
    image[1] = 0x00;
    image[0x100..0x100 + code.len()].copy_from_slice(&code);
    image[49_151] = tag;
    image
}

fn init_test_desktop(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        let mut preferences = Preferences::default();
        preferences.restore_default_palettes();
        preferences.select_palette("Greyscale 2");
        let (persist, _rx) = mpsc::channel();
        let runtime = Runtime::new();
        cx.set_global(Desktop {
            runtime,
            preferences,
            persist,
            windows: Vec::new(),
            active_player: None,
            quitting: false,
            disabled_commands: Vec::new(),
            menu: None,
            preferences_window: None,
            palettes_window: None,
            about_window: None,
            tools: BTreeMap::new(),
            tool_bounds: BTreeMap::new(),
            tcp_options: BTreeMap::new(),
            melon_ports: BTreeMap::new(),
            palette_preview: None,
        });
        commands::init(cx);
    });
}

fn wait_ready(
    win: gpui_kit::WindowHandle<PlayerView>,
    cx: &mut TestAppContext,
    predicate: impl Fn(&Presentation) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let matched = win
            .update(cx, |view, window, cx| {
                view.refresh_for_test(window, cx);
                predicate(view.presentation())
            })
            .unwrap();
        if matched {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for PlayerView state"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[gpui_kit::test]
async fn palettes_live_sync_scope_override_and_custom_color_preview(cx: &mut TestAppContext) {
    init_test_desktop(cx);
    let dir = tempfile::tempdir().unwrap();
    let fw_path = dir.path().join("guest.bin");
    let eep_a = dir.path().join("a.bin");
    let eep_b = dir.path().join("b.bin");
    fs::write(&fw_path, build_wake_guest_rom(1)).unwrap();
    fs::write(&eep_a, vec![0xFFu8; 65_536]).unwrap();
    fs::write(&eep_b, vec![0xFFu8; 65_536]).unwrap();

    // Open two walker windows to verify both global default and per-walker override lifecycles.
    let win_a = cx.add_window(|window, cx| {
        let player = cx.global::<Desktop>().runtime.player();
        PlayerView::new(player, Some(fw_path.clone()), window, cx)
    });
    let view_a = win_a.entity(cx).unwrap();
    let win_b = cx.add_window(|window, cx| {
        let player = cx.global::<Desktop>().runtime.player();
        PlayerView::new(player, Some(fw_path.clone()), window, cx)
    });
    let view_b = win_b.entity(cx).unwrap();

    cx.update(|cx| {
        let desktop = cx.global_mut::<Desktop>();
        desktop.windows.push(OpenWindow {
            handle: win_a.into(),
            view: view_a.downgrade(),
        });
        desktop.windows.push(OpenWindow {
            handle: win_b.into(),
            view: view_b.downgrade(),
        });
        desktop.active_player = Some(view_a.downgrade());
        view_a.update(cx, |v, cx| {
            v.open_image(fw_path.clone(), Some(eep_a.clone()), cx)
        });
        view_b.update(cx, |v, cx| {
            v.open_image(fw_path.clone(), Some(eep_b.clone()), cx)
        });
    });
    wait_ready(win_a, cx, |p| p.ready);
    wait_ready(win_b, cx, |p| p.ready);

    // Open the singleton Palettes companion window.
    let pal_win = cx.add_window(PalettesWindow::new);

    // Selecting "Poketch" in Default scope visibly applies to BOTH default-following walkers (#22, #23).
    pal_win
        .update(cx, |pal, window, cx| {
            pal.select_palette("Poketch", window, cx)
        })
        .unwrap();
    cx.update(|cx| {
        let poketch = cx
            .global::<Desktop>()
            .preferences
            .palette_named("Poketch")
            .unwrap();
        assert_eq!(view_a.read(cx).palette(cx), poketch);
        assert_eq!(view_b.read(cx).palette(cx), poketch);
        assert!(view_a.read(cx).palette_override().is_none());
    });

    // Authoring a brand-new palette live-previews before saving, and reverts cleanly (#24).
    pal_win
        .update(cx, |pal, window, cx| {
            pal.start_new(window, cx);
            pal.set_draft_hex_for_test("#123456", window, cx);
        })
        .unwrap();
    cx.update(|cx| {
        assert_eq!(view_a.read(cx).palette(cx).panel, 0x123456);
        assert_eq!(view_b.read(cx).palette(cx).panel, 0x123456);
    });
    pal_win
        .update(cx, |pal, window, cx| pal.revert_draft(window, cx))
        .unwrap();
    cx.update(|cx| {
        let poketch = cx
            .global::<Desktop>()
            .preferences
            .palette_named("Poketch")
            .unwrap();
        assert_eq!(view_a.read(cx).palette(cx), poketch);
    });

    // Opt walker A into a per-walker override ("Amber"); changing default to "DMG" updates B only.
    cx.update(|cx| {
        view_a.update(cx, |v, cx| v.set_palette_override(Some("Amber".into()), cx));
    });
    pal_win
        .update(cx, |pal, window, cx| pal.select_palette("DMG", window, cx))
        .unwrap();
    cx.update(|cx| {
        let amber = cx
            .global::<Desktop>()
            .preferences
            .palette_named("Amber")
            .unwrap();
        let dmg = cx
            .global::<Desktop>()
            .preferences
            .palette_named("DMG")
            .unwrap();
        assert_eq!(view_a.read(cx).palette(cx), amber);
        assert_eq!(view_b.read(cx).palette(cx), dmg);
    });

    // Choosing "Follow Default" on walker A snaps it right back to DMG.
    win_a
        .update(cx, |v, window, cx| {
            v.execute(Intent::Palette(None), window, cx)
        })
        .unwrap();
    cx.update(|cx| {
        let dmg = cx
            .global::<Desktop>()
            .preferences
            .palette_named("DMG")
            .unwrap();
        assert_eq!(view_a.read(cx).palette(cx), dmg);
    });

    // Stickwalker-compatible multi-line import (UTF-8 BOM, comments, 2-color, 4-shade, bare hex),
    // export round-trip, Replace All (pruning stale overrides), and Reset All.
    let imported = crate::palettes::parse_many(
        "\u{feff}# stickwalker export\n\nTwoTone|E9E2BF|4C5235\nFourTone|#112233|#445566|#778899|#AABBCC\nFFFFFF AAAAAA 555555 000000\n",
    )
    .unwrap();
    assert_eq!(imported.len(), 3);
    assert!(imported[0].colors.middle.is_none());
    assert_eq!(
        crate::palettes::format_palette("TwoTone", imported[0].colors),
        "TwoTone|E9E2BF|4C5235"
    );
    assert_eq!(
        crate::palettes::format_palette("FourTone", imported[1].colors),
        "FourTone|112233|445566|778899|AABBCC"
    );

    // Add imported palettes without removing built-ins.
    pal_win
        .update(cx, |pal, window, cx| {
            pal.apply_imported(imported.clone(), false, window, cx)
        })
        .unwrap();
    let count_after_add = cx.update(|cx| {
        let prefs = &cx.global::<Desktop>().preferences;
        assert!(prefs.palettes.len() >= 11);
        assert!(prefs.palettes.iter().any(|p| p.name == "TwoTone"));
        assert_eq!(view_a.read(cx).palette(cx), imported[0].colors);
        prefs.palettes.len()
    });

    // Re-importing exact 1:1 duplicates on Add skips them while still adding genuinely new ones
    // and disambiguating same-name palettes with different colors.
    let mixed = crate::palettes::parse_many(
        "TwoTone|E9E2BF|4C5235\nTwoTone|001122|DDEEFF\nFreshNew|F0E8D0|203040\nFreshNew|F0E8D0|203040\n",
    )
    .unwrap();
    pal_win
        .update(cx, |pal, window, cx| {
            pal.apply_imported(mixed.clone(), false, window, cx)
        })
        .unwrap();
    cx.update(|cx| {
        let prefs = &cx.global::<Desktop>().preferences;
        assert_eq!(prefs.palettes.len(), count_after_add + 2);
        assert!(prefs.palettes.iter().any(|p| p.name == "TwoTone 2"));
        assert_eq!(
            prefs
                .palettes
                .iter()
                .filter(|p| p.name.starts_with("FreshNew"))
                .count(),
            1
        );
        // First newly added palette ("TwoTone 2") becomes active rather than the skipped duplicate.
        assert_eq!(view_a.read(cx).palette(cx), mixed[1].colors);
    });

    // Replace All deduplicates internal duplicates, preserves built-in IDs and matching overrides,
    // and clears stale overrides.
    cx.update(|cx| {
        view_a.update(cx, |v, cx| v.set_palette_override(Some("Amber".into()), cx));
        view_b.update(cx, |v, cx| v.set_palette_override(Some("Olive".into()), cx));
    });
    let replace_set = crate::palettes::parse_many(
        "Olive|E9E2BF|4C5235\nOlive|E9E2BF|4C5235\nTwoTone|E9E2BF|4C5235\n",
    )
    .unwrap();
    pal_win
        .update(cx, |pal, window, cx| {
            pal.apply_imported(replace_set, true, window, cx)
        })
        .unwrap();
    cx.update(|cx| {
        let prefs = &cx.global::<Desktop>().preferences;
        assert_eq!(prefs.palettes.len(), 2);
        assert!(prefs.palette_named("Olive").is_some());
        assert!(!prefs.builtin_modified("Olive"));
        assert!(view_a.read(cx).palette_override().is_none());
        assert_eq!(view_b.read(cx).palette_override(), Some("Olive"));
        view_a.update(cx, |v, _| v.begin_close());
        view_b.update(cx, |v, _| v.begin_close());
    });
}

#[gpui_kit::test]
async fn sleeping_screen_auto_wakes_on_palette_change_when_enabled(cx: &mut TestAppContext) {
    init_test_desktop(cx);
    let dir = tempfile::tempdir().unwrap();
    let fw_path = dir.path().join("wake.bin");
    fs::write(&fw_path, build_wake_guest_rom(2)).unwrap();

    let win = cx.add_window(|window, cx| {
        let player = cx.global::<Desktop>().runtime.player();
        PlayerView::new(player, Some(fw_path.clone()), window, cx)
    });
    let view = win.entity(cx).unwrap();
    cx.update(|cx| {
        cx.global_mut::<Desktop>().windows.push(OpenWindow {
            handle: win.into(),
            view: view.downgrade(),
        });
        view.update(cx, |v, cx| v.open_image(fw_path.clone(), None, cx));
    });
    wait_ready(win, cx, |p| p.ready);
    cx.update(|cx| {
        assert!(!view.read(cx).presentation().display_enabled);
        // With wake_on_interact disabled, palette switch must NOT wake the LCD.
        cx.global_mut::<Desktop>().preferences.wake_on_interact = false;
    });
    win.update(cx, |v, window, cx| {
        v.execute(Intent::Palette(Some("Poketch".into())), window, cx)
    })
    .unwrap();
    std::thread::sleep(Duration::from_millis(120));
    win.update(cx, |v, window, cx| {
        v.refresh_for_test(window, cx);
        assert!(
            !v.presentation().display_enabled,
            "sleeping LCD should stay off when wake_on_interact is disabled"
        );
        // Re-enable wake_on_interact and change palette -> sends Center tap and wakes guest LCD (#26).
        cx.global_mut::<Desktop>().preferences.wake_on_interact = true;
        v.execute(Intent::Palette(Some("Amber".into())), window, cx);
    })
    .unwrap();
    wait_ready(win, cx, |p| p.display_enabled);
    cx.update(|cx| view.update(cx, |v, _| v.begin_close()));
}

#[gpui_kit::test]
async fn menu_bar_clamps_dropdowns_below_bar_and_streamlines_menus(cx: &mut TestAppContext) {
    init_test_desktop(cx);
    let mut ready = Presentation::default();
    ready.ready = true;

    let win = cx.add_window(|_, cx| {
        let prefs = cx.global::<Desktop>().preferences.clone();
        commands::MenuState::new(&ready, false, false, 3, &prefs, 1)
            .with_firmware(true, false)
            .install(cx);
        menu_bar::MenuBar::build(cx)
    });
    let bar = win.entity(cx).unwrap();

    cx.update(|cx| {
        let names = bar.read(cx).menu_names(cx);
        assert!(names.contains(&"File".to_string()));
        assert!(names.contains(&"System".to_string()));
        assert!(names.contains(&"View".to_string()));
        if !cfg!(target_os = "macos") {
            assert!(
                !names.contains(&"Edit".to_string()),
                "non-macOS player menu bar should omit unused Edit menu"
            );
        }
        // Verify compact window dropdown bounds stay strictly below the menu bar (#21).
        let viewport = size(px(288.), px(220.));
        let bar_bottom = px(62.);
        let (max_w, max_h) = menu_bar::dropdown_bounds(viewport, bar_bottom);
        assert!(max_w <= px(260.));
        assert!(bar_bottom + max_h <= viewport.height);
        let trigger = Bounds::new(point(px(210.), px(34.)), size(px(44.), px(26.)));
        let origin = menu_bar::dropdown_origin(trigger, viewport, max_w);
        assert!(origin.y >= trigger.bottom());
        assert!(origin.x + max_w <= viewport.width);

        // Verify System menu uses the compact Save States submenu rather than 6 flat rows.
        let menus = GlobalState::global(cx).app_menus();
        let system = menus.iter().find(|m| m.name == "System").unwrap();
        assert!(
            system.items.len() <= 14,
            "System menu should remain compact, got {} items",
            system.items.len()
        );
    });
}
