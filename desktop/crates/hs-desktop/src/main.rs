#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
extern crate gpui_kit as gpui;
mod about;
mod associations;
mod commands;
mod firmware;
mod instance;
mod instruments;
mod lcd;
mod macos;
mod menu_bar;
mod palettes;
mod player;
mod preferences;
mod settings;
mod theme;
mod tools;
mod updates;

use gpui_kit::*;
use hs_runtime::Runtime;
use player::PlayerView;
use settings::Preferences;
use std::{collections::BTreeMap, path::PathBuf, sync::mpsc::Sender};

gpui_kit::assets::icon_assets!(
    DesktopIcons,
    [Clock3, Save, Footprints, Radio, Network, Gauge, Settings, Monitor, Gamepad2, Keyboard]
);

struct Assets;
impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match path {
            "wordmark.svg" => Ok(Some(std::borrow::Cow::Borrowed(include_bytes!(
                "../../../../assets/logo-two-tone.svg"
            )))),
            "infrared-walker.svg" => Ok(Some(std::borrow::Cow::Borrowed(include_bytes!(
                "../../../../assets/infrared-walker.svg"
            )))),
            "icon.png" => Ok(Some(std::borrow::Cow::Borrowed(include_bytes!(
                "../../../../assets/icons/macos/icon.png"
            )))),
            _ => match DesktopIcons.load(path)? {
                Some(icon) => Ok(Some(icon)),
                None => gpui_kit::assets::Assets.load(path),
            },
        }
    }
    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(DesktopIcons.list(path)?);
        Ok(paths)
    }
}

struct OpenWindow {
    handle: AnyWindowHandle,
    view: WeakEntity<PlayerView>,
}
struct Desktop {
    runtime: Runtime,
    preferences: Preferences,
    persist: Sender<Preferences>,
    windows: Vec<OpenWindow>,
    active_player: Option<WeakEntity<PlayerView>>,
    quitting: bool,
    disabled_commands: Vec<commands::Intent>,
    menu: Option<commands::MenuState>,
    preferences_window: Option<(AnyWindowHandle, WeakEntity<preferences::Settings>)>,
    palettes_window: Option<(AnyWindowHandle, WeakEntity<palettes::PalettesWindow>)>,
    tools: BTreeMap<(hs_runtime::Id, tools::Kind), AnyWindowHandle>,
    tool_bounds: BTreeMap<(hs_runtime::Id, tools::Kind), Bounds<Pixels>>,
    about_window: Option<AnyWindowHandle>,
    tcp_options: BTreeMap<hs_runtime::Id, tools::TcpOptions>,
    melon_ports: BTreeMap<hs_runtime::Id, u16>,
    palette_preview: Option<palettes::PalettePreview>,
    updater: Option<Entity<gpui_updater_pre::Updater>>,
    updates_subscription: Option<Subscription>,
    update_schedule: Option<Task<()>>,
    manual_update_check: bool,
    update_operation: updates::UpdateOperation,
    restart_for_update: bool,
}
impl Global for Desktop {}

fn options(title: &str, width: f32, height: f32) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(200.), px(180.)),
            size(px(width), px(height)),
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.to_owned().into()),
            ..component::TitleBar::title_bar_options()
        }),
        window_min_size: Some(size(px(288.), px(192.))),
        app_id: Some("me.kukas.hachistep".into()),
        ..component::TitleBar::window_options()
    }
}

enum Launch {
    Firmware(PathBuf),
    Open {
        source: hs_runtime::Source,
        firmware: Option<PathBuf>,
        watch_firmware: bool,
        /// Keep nothing for the next launch until it is saved.
        scratch: bool,
    },
}

fn new_window(cx: &mut App, launch: Option<Launch>) {
    cx.defer(move |cx| create_window(cx, launch));
}

fn create_window(cx: &mut App, launch: Option<Launch>) {
    let (firmware, open, watch_firmware, scratch) = match launch {
        Some(Launch::Firmware(firmware)) => (Some(firmware), None, false, false),
        Some(Launch::Open {
            source,
            firmware,
            watch_firmware,
            scratch,
        }) => (
            firmware.clone(),
            Some((source, firmware)),
            watch_firmware,
            scratch,
        ),
        None => (
            cx.global::<Desktop>()
                .preferences
                .default_firmware
                .as_ref()
                .and_then(firmware::Firmware::path),
            None,
            false,
            false,
        ),
    };
    let runtime = cx.global::<Desktop>().runtime.clone();
    let margin = f32::from(cx.global::<Desktop>().preferences.lcd_margin) * 2.;
    let chrome = theme::player_chrome(theme::FONT_SIZE, false);
    let mut window_options = options(
        "hachistep",
        384. + margin,
        256. + margin + f32::from(chrome),
    );
    window_options.window_min_size = if cfg!(target_os = "macos") {
        Some(size(px(96. + margin), px(64. + margin) + chrome))
    } else {
        Some(size(
            px((288. + margin).max(288.)),
            px(192. + margin) + chrome,
        ))
    };
    // A walker's window goes where it was last closed; the first window
    // otherwise goes where the last one was.
    let own = open
        .as_ref()
        .and_then(|(source, _)| hs_runtime::metadata(source))
        .and_then(|bytes| {
            let id = settings::Metadata::read(&bytes).id;
            cx.global::<Desktop>().preferences.walker_bounds(&id)
        });
    if cx.global::<Desktop>().windows.is_empty() || own.is_some() {
        if let Some([x, y, width, height]) = own
            .or(cx.global::<Desktop>().preferences.player_bounds)
            .filter(|values| values.iter().all(|v| v.is_finite()))
        {
            let origin = point(px(x), px(y));
            if let Some(display) = cx
                .displays()
                .into_iter()
                .find(|display| display.bounds().contains(&origin))
                .or_else(|| cx.primary_display())
            {
                let screen = display.bounds();
                let size = size(
                    px(width).max(px(192.)).min(screen.size.width),
                    px(height).max(px(160.)).min(screen.size.height),
                );
                let origin = point(
                    origin.x.max(screen.left()).min(screen.right() - size.width),
                    origin
                        .y
                        .max(screen.top())
                        .min(screen.bottom() - size.height),
                );
                window_options.window_bounds =
                    Some(WindowBounds::Windowed(Bounds::new(origin, size)));
                window_options.display_id = Some(display.id());
            }
        }
    }
    let previous = cx
        .global::<Desktop>()
        .active_player
        .as_ref()
        .filter(|_| own.is_none())
        .and_then(|active| {
            cx.global::<Desktop>()
                .windows
                .iter()
                .find(|window| window.view.entity_id() == active.entity_id())
                .map(|window| window.handle)
        });
    if let Some(Ok((bounds, screen))) = previous.map(|handle| {
        handle.update(cx, |_, window, cx| {
            (
                window.bounds(),
                window.display(cx).map(|display| display.bounds()),
            )
        })
    }) {
        if let Some(WindowBounds::Windowed(next)) = &mut window_options.window_bounds {
            next.origin = bounds.origin + point(px(24.), px(24.));
            if let Some(screen) = screen {
                next.origin.x = next
                    .origin
                    .x
                    .min(screen.right() - next.size.width)
                    .max(screen.origin.x);
                next.origin.y = next
                    .origin
                    .y
                    .min(screen.bottom() - next.size.height)
                    .max(screen.origin.y);
            }
        }
    }
    match gpui_kit::open_window(window_options, cx, |window, cx| {
        cx.new(|cx| PlayerView::new(runtime.player(), firmware, window, cx))
    }) {
        Ok((handle, view)) => {
            cx.global_mut::<Desktop>().windows.push(OpenWindow {
                handle,
                view: view.downgrade(),
            });
            if watch_firmware {
                view.update(cx, |view, _| view.set_auto_reload(true));
            }
            if let Some((source, firmware)) = open {
                view.update(cx, |view, cx| {
                    view.scratch = scratch;
                    view.open(source, firmware, cx)
                });
            }
        }
        Err(error) => eprintln!("Could not open player: {error:#}"),
    }
}

fn system_action(intent: &commands::Intent, window: &mut Window, cx: &mut App) -> bool {
    use commands::Intent;
    match intent {
        Intent::Hide => cx.hide(),
        Intent::HideOthers => cx.hide_other_apps(),
        Intent::ShowAll => cx.unhide_other_apps(),
        Intent::Minimize => window.minimize_window(),
        Intent::Zoom => window.zoom_window(),
        Intent::BringAll => macos::bring_all(),
        _ => return false,
    }
    true
}

fn opening_window(cx: &mut App) -> Option<(AnyWindowHandle, WeakEntity<PlayerView>)> {
    cx.global::<Desktop>()
        .windows
        .iter()
        .find(|window| {
            window
                .view
                .upgrade()
                .is_some_and(|view| view.read(cx).accepts_file())
        })
        .map(|w| (w.handle, w.view.clone()))
}
fn open_paths(paths: Vec<PathBuf>, cx: &mut App) {
    for path in paths {
        if matches!(player::kind(&path), Ok(player::FileKind::Document))
            && PlayerView::activate_document(&path, None, cx)
        {
            continue;
        }
        let (handle, view) = opening_window(cx).unwrap_or_else(|| {
            create_window(cx, None);
            let window = cx.global::<Desktop>().windows.last().unwrap();
            (window.handle, window.view.clone())
        });
        let _ = handle.update(cx, |_, window, cx| {
            let _ = view.update(cx, |view, cx| view.open_file(path, window, cx));
            window.activate_window();
        });
    }
}

/// Reopen the sessions open at the last quit, and any left by a crash.
fn restore_workspace(cx: &mut App) -> bool {
    let recovered = hs_runtime::recovered(&settings::data_dir().join("recovery"));
    let any = !recovered.is_empty();
    for path in recovered {
        create_window(
            cx,
            Some(Launch::Open {
                source: hs_runtime::Source::Recovered(path),
                firmware: None,
                watch_firmware: false,
                scratch: false,
            }),
        );
    }
    any
}

pub(crate) fn application_action(intent: &commands::Intent, cx: &mut App) {
    use commands::Intent;
    match intent {
        Intent::NewWindow => new_window(cx, None),
        Intent::Quit => quit(cx),
        Intent::Settings => preferences::open(cx),
        Intent::Palettes => palettes::open(cx),
        Intent::About => about::open(cx),
        Intent::CheckUpdates => updates::check(cx),
        Intent::RestartUpdate => updates::restart_update(cx),
        Intent::Hide => cx.hide(),
        Intent::HideOthers => cx.hide_other_apps(),
        Intent::ShowAll => cx.unhide_other_apps(),
        Intent::BringAll => macos::bring_all(),
        Intent::RecentDocument(path) if PlayerView::activate_document(path, None, cx) => {}
        Intent::OpenFirmware
        | Intent::Open
        | Intent::NewWalker
        | Intent::RecentFirmware(_)
        | Intent::RecentDocument(_) => {
            create_window(cx, None);
            let window = cx
                .global::<Desktop>()
                .windows
                .last()
                .map(|w| (w.handle, w.view.clone()));
            if let Some((handle, view)) = window {
                let intent = intent.clone();
                let _ = handle.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.execute(intent, window, cx))
                });
            }
        }
        _ => (),
    }
}
fn install_empty_menu(cx: &mut App) {
    commands::MenuState::new(
        &hs_runtime::Presentation::default(),
        false,
        false,
        4,
        &cx.global::<Desktop>().preferences,
        1,
        [None; 10],
    )
    .with_updates(crate::updates::menu(cx))
    .install(cx);
}

fn invoke_player(owner: &WeakEntity<PlayerView>, intent: commands::Intent, cx: &mut App) {
    let handle = cx
        .global::<Desktop>()
        .windows
        .iter()
        .find(|w| w.view.entity_id() == owner.entity_id())
        .map(|w| w.handle);
    if let Some(handle) = handle {
        let _ = handle.update(cx, |_, window, cx| {
            owner.update(cx, |owner, cx| owner.execute(intent, window, cx))
        });
    }
}

fn focus_player(owner: &WeakEntity<PlayerView>, cx: &mut App) {
    let handle = cx
        .global::<Desktop>()
        .windows
        .iter()
        .find(|window| window.view.entity_id() == owner.entity_id())
        .map(|window| window.handle);
    if let Some(handle) = handle {
        let _ = handle.update(cx, |_, window, cx| {
            window.activate_window();
            let _ = owner.update(cx, |view, cx| view.focus_window(window, cx));
        });
    }
}

fn player_menu(owner: &WeakEntity<PlayerView>, cx: &mut App) {
    let _ = owner.update(cx, |owner, cx| owner.install_menu(cx));
}

fn save_preferences(cx: &mut App) {
    let desktop = cx.global::<Desktop>();
    let _ = desktop.persist.send(desktop.preferences.clone());
}

fn quit(cx: &mut App) {
    cx.defer(close_players);
}

fn close_players(cx: &mut App) {
    cx.global_mut::<Desktop>().quitting = true;
    let next = cx
        .global::<Desktop>()
        .windows
        .first()
        .map(|window| (window.handle, window.view.clone()));
    if let Some((handle, view)) = next {
        let _ = handle.update(cx, |_, window, cx| {
            let _ = view.update(cx, |view, cx| view.request_close(window, cx));
        });
    } else {
        updates::finish_quitting(cx);
    }
}

fn main() {
    let mut firmware = None;
    let mut eeprom = None;
    let mut watch_firmware = false;
    let mut files = Vec::new();
    let mut args = std::env::args_os().skip(1);
    while let Some(argument) = args.next() {
        match argument.to_str() {
            Some("--firmware") => firmware = args.next().map(PathBuf::from),
            Some("--eeprom") => eeprom = args.next().map(PathBuf::from),
            Some("--watch-firmware") => watch_firmware = true,
            Some("--help") => {
                println!(
                    "hachistep [FILE...]\nhachistep --firmware FILE [--eeprom FILE] [--watch-firmware]"
                );
                return;
            }
            Some(flag) if flag.starts_with("--") => {
                eprintln!("Unknown option: {flag}");
                std::process::exit(2);
            }
            _ => files.push(PathBuf::from(argument)),
        }
    }
    let listening = if cfg!(target_os = "macos") || firmware.is_some() {
        None
    } else if instance::hand_off(&files) {
        return;
    } else {
        instance::listen()
    };
    let launch = match (firmware, eeprom) {
        (Some(firmware), eeprom) => Some(Launch::Open {
            source: eeprom.map_or(hs_runtime::Source::Blank, hs_runtime::Source::Eeprom),
            firmware: Some(firmware),
            watch_firmware,
            scratch: true,
        }),
        (None, None) if watch_firmware => {
            eprintln!("Pass --firmware FILE with --watch-firmware.");
            std::process::exit(2);
        }
        (None, None) => None,
        (None, Some(_)) => {
            eprintln!("Pass --firmware FILE together with --eeprom FILE.");
            std::process::exit(2);
        }
    };
    let platform = gpui_kit::platform::current_platform(false);
    let initial_files = std::rc::Rc::new(std::cell::RefCell::new(files));
    let open_context = std::rc::Rc::new(std::cell::RefCell::new(None::<AsyncApp>));
    let application = Application::with_platform(platform.clone()).with_assets(Assets);
    let pending_files = initial_files.clone();
    let file_context = open_context.clone();
    application.on_open_urls(move |urls| {
        let paths: Vec<_> = urls
            .into_iter()
            .filter_map(|url| url::Url::parse(&url).ok()?.to_file_path().ok())
            .collect();
        if let Some(context) = file_context.borrow().as_ref() {
            context.update(|cx| cx.defer(move |cx| open_paths(paths, cx)));
        } else {
            pending_files.borrow_mut().extend(paths);
        }
    });
    application.run(move |cx| {
        gpui_kit::init(cx);
        cx.set_app_identity("me.kukas.hachistep", "hachistep");
        let (preferences, persist) = Preferences::load();
        theme::apply(preferences.appearance, cx);
        let runtime = Runtime::new(settings::data_dir().join("recovery"));
        runtime.autosave(preferences.autosave);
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
            updater: None,
            updates_subscription: None,
            update_schedule: None,
            manual_update_check: false,
            update_operation: updates::UpdateOperation::None,
            restart_for_update: false,
        });
        let reopen_context = cx.to_async();
        platform.on_reopen(Box::new(move || {
            reopen_context.update(|cx| {
                if !cx.global::<Desktop>().quitting && cx.windows().is_empty() {
                    new_window(cx, None);
                }
            });
        }));
        let menu_context = cx.to_async();
        platform.on_will_open_app_menu(Box::new(move || {
            menu_context.update(|cx| {
                let views: Vec<_> = cx
                    .global::<Desktop>()
                    .windows
                    .iter()
                    .filter_map(|w| w.view.upgrade())
                    .collect();
                for view in views {
                    view.update(cx, |view, _| view.release());
                }
            });
        }));
        let validation_context = cx.to_async();
        platform.on_validate_app_menu_command(Box::new(move |action| {
            validation_context.update(|cx| {
                if let Some(action) = action.as_any().downcast_ref::<commands::Intent>() {
                    !cx.global::<Desktop>().disabled_commands.contains(action)
                } else {
                    cx.is_action_available(action)
                }
            })
        }));
        updates::start(cx);
        commands::init(cx);
        commands::MenuState::new(
            &hs_runtime::Presentation::default(),
            false,
            false,
            4,
            &cx.global::<Desktop>().preferences,
            1,
            [None; 10],
        )
        .with_updates(crate::updates::menu(cx))
        .install(cx);
        cx.on_action(application_action);
        macos::install(cx);
        *open_context.borrow_mut() = Some(cx.to_async());
        if let Some(launches) = listening {
            cx.spawn(async move |cx| loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                while let Ok(paths) = launches.try_recv() {
                    cx.update(|cx| {
                        if paths.is_empty() {
                            new_window(cx, None);
                        } else {
                            open_paths(paths, cx);
                        }
                        cx.activate(true);
                    });
                }
            })
            .detach();
        }
        let paths = initial_files.take();
        let restored = restore_workspace(cx);
        if !paths.is_empty() {
            open_paths(paths, cx);
        } else if launch.is_some() || !restored {
            create_window(cx, launch);
        }
        cx.activate(true);
    });
}
