use crate::{commands::UpdateMenu, Desktop};
use gpui_kit::{App, AppContext, Entity, PromptLevel};
#[cfg(not(target_os = "macos"))]
use gpui_updater_pre::{EngineConfig, StaticManifestSource, Verification, Version};
use gpui_updater_pre::{UpdateStatus, Updater};
use gpui_updater_sparkle::SparkleDriver;
#[cfg(target_os = "macos")]
use gpui_updater_sparkle::{SparkleOptions, StagedUpdatePolicy};
use std::time::Duration;

#[cfg(not(target_os = "macos"))]
const ENGINE_FEED: &str =
    "https://github.com/lumirth/hachistep/releases/latest/download/latest.json";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpdateOperation {
    None,
    Check,
    Install,
}

pub(crate) fn create(cx: &mut App) -> Option<Entity<Updater>> {
    #[cfg(target_os = "macos")]
    {
        match SparkleDriver::load(
            SparkleOptions::new().staged_updates(StagedUpdatePolicy::HostRelaunches),
        ) {
            Ok(Some(driver)) => Some(cx.new(|cx| Updater::with_driver(driver, cx))),
            Ok(None) => None,
            Err(error) => {
                eprintln!("updates unavailable: {error}");
                None
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let key = option_env!("HACHISTEP_UPDATE_KEY")
            .map(str::trim)
            .filter(|key| !key.is_empty())?;
        #[cfg(target_os = "windows")]
        {
            if let Ok(root) = gpui_updater_pre::current_install_root() {
                std::thread::spawn(move || gpui_updater_pre::install::remove_leftovers(&root));
            }
        }
        // An update replaces the program in place: on Windows with the
        // portable .exe, installed or not, and on Linux with the same kind
        // of download. A Flatpak updates through its store.
        if std::env::var_os("FLATPAK_ID").is_some() {
            return None;
        }
        let format = if cfg!(windows) {
            "exe"
        } else if std::env::var_os("APPIMAGE").is_some() {
            "appimage"
        } else {
            "tar.gz"
        };
        let version = Version::parse(env!("CARGO_PKG_VERSION")).ok()?;
        Some(cx.new(|cx| {
            Updater::new(
                StaticManifestSource::new(ENGINE_FEED)
                    .os(std::env::consts::OS)
                    .arch(std::env::consts::ARCH)
                    .format(format),
                EngineConfig::new(version)
                    .ed25519_public_key(key)
                    .verification(Verification::Strict),
                cx,
            )
        }))
    }
}

pub(crate) fn start(cx: &mut App) {
    let Some(updater) = create(cx) else {
        return;
    };
    let subscription = cx.observe(&updater, changed);
    cx.global_mut::<Desktop>().updater = Some(updater);
    cx.global_mut::<Desktop>().updates_subscription = Some(subscription);
    configure(cx);
}

pub(crate) fn menu(cx: &App) -> Option<UpdateMenu> {
    cx.global::<Desktop>()
        .updater
        .as_ref()
        .map(|updater| match updater.read(cx).status() {
            UpdateStatus::Staged(_) => UpdateMenu::Staged,
            status if status.is_busy() => UpdateMenu::Busy,
            _ => UpdateMenu::Idle,
        })
}

pub(crate) fn configure(cx: &mut App) {
    let enabled = cx.global::<Desktop>().preferences.check_for_updates;
    let Some(updater) = cx.global::<Desktop>().updater.clone() else {
        return;
    };
    if updater.read(cx).is_driver_backed() {
        updater.update(cx, |updater, _| {
            if let Some(driver) = updater.driver_mut::<SparkleDriver>() {
                driver.set_automatically_checks_for_updates(enabled);
                driver.set_automatically_downloads_updates(enabled);
            }
        });
    } else {
        cx.global_mut::<Desktop>().update_schedule = None;
        if enabled {
            let weak = updater.downgrade();
            let task = cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_secs(10))
                    .await;
                loop {
                    let running = cx.update(|cx| {
                        let enabled = cx.global::<Desktop>().preferences.check_for_updates;
                        if enabled {
                            if let Some(updater) = weak.upgrade() {
                                updater.update(cx, |updater, cx| updater.check(cx));
                                return true;
                            }
                        }
                        false
                    });
                    if !running {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_secs(24 * 60 * 60))
                        .await;
                }
            });
            cx.global_mut::<Desktop>().update_schedule = Some(task);
        }
    }
}

fn refresh_menus(cx: &mut App) {
    let views: Vec<_> = cx
        .global::<Desktop>()
        .windows
        .iter()
        .filter_map(|window| window.view.upgrade())
        .collect();
    if views.is_empty() {
        crate::install_empty_menu(cx);
    } else {
        let active = cx
            .global::<Desktop>()
            .active_player
            .as_ref()
            .map(|view| view.entity_id())
            .or_else(|| views.first().map(|view| view.entity_id()));
        for view in views {
            let install = !cfg!(target_os = "macos") || Some(view.entity_id()) == active;
            view.update(cx, |view, cx| view.refresh_menu(install, cx));
        }
    }
}

fn changed(entity: Entity<Updater>, cx: &mut App) {
    let status = entity.read(cx).status().clone();
    if entity.read(cx).is_driver_backed() {
        refresh_menus(cx);
        return;
    }
    match status.clone() {
        UpdateStatus::Available(_) => {
            cx.global_mut::<Desktop>().update_operation = UpdateOperation::Install;
            entity.update(cx, |updater, cx| updater.download_and_install(cx));
        }
        UpdateStatus::UpToDate => {
            if cx.global::<Desktop>().manual_update_check {
                prompt(
                    cx,
                    PromptLevel::Info,
                    &format!(
                        "hachistep {} is the latest version.",
                        env!("CARGO_PKG_VERSION")
                    ),
                    None,
                    &["OK"],
                    false,
                );
            }
            finish_flow(cx);
        }
        UpdateStatus::Staged(version) => {
            if cx.global::<Desktop>().manual_update_check {
                prompt(
                    cx,
                    PromptLevel::Info,
                    &format!("hachistep {version} is ready to install."),
                    None,
                    &["Restart", "Later"],
                    true,
                );
            }
            finish_flow(cx);
        }
        UpdateStatus::Errored(error) => {
            let operation = cx.global::<Desktop>().update_operation;
            if cx.global::<Desktop>().manual_update_check {
                let message = if operation == UpdateOperation::Install {
                    "Couldn't install the update."
                } else {
                    "Couldn't check for updates."
                };
                prompt(
                    cx,
                    PromptLevel::Warning,
                    message,
                    Some(&error.to_string()),
                    &["OK"],
                    false,
                );
            } else {
                eprintln!("update failed: {error}");
            }
            finish_flow(cx);
        }
        _ => (),
    }
    refresh_menus(cx);
}

fn finish_flow(cx: &mut App) {
    cx.global_mut::<Desktop>().manual_update_check = false;
    cx.global_mut::<Desktop>().update_operation = UpdateOperation::None;
}

fn prompt(
    cx: &mut App,
    level: PromptLevel,
    message: &str,
    detail: Option<&str>,
    buttons: &[&str],
    restart: bool,
) {
    let window = cx
        .global::<Desktop>()
        .active_player
        .as_ref()
        .and_then(|view| {
            cx.global::<Desktop>()
                .windows
                .iter()
                .find(|window| window.view.entity_id() == view.entity_id())
        })
        .or_else(|| cx.global::<Desktop>().windows.first())
        .map(|window| window.handle);
    let Some(window) = window else {
        return;
    };
    let receiver = window.update(cx, |_, window, cx| {
        window.prompt(level, message, detail, buttons, cx)
    });
    if restart {
        if let Ok(receiver) = receiver {
            cx.spawn(async move |cx| {
                if receiver.await == Ok(0) {
                    cx.update(restart_update);
                }
            })
            .detach();
        }
    }
}

pub(crate) fn check(cx: &mut App) {
    let Some(updater) = cx.global::<Desktop>().updater.clone() else {
        return;
    };
    if !updater.read(cx).is_driver_backed() {
        cx.global_mut::<Desktop>().manual_update_check = true;
        cx.global_mut::<Desktop>().update_operation = UpdateOperation::Check;
    }
    updater.update(cx, |updater, cx| updater.check(cx));
}

pub(crate) fn restart_update(cx: &mut App) {
    cx.global_mut::<Desktop>().restart_for_update = true;
    crate::quit(cx);
}

pub(crate) fn finish_quitting(cx: &mut App) {
    let updater = cx.global::<Desktop>().updater.clone();
    if cx.global::<Desktop>().restart_for_update {
        if let Some(updater) = updater {
            updater.update(cx, |updater, cx| updater.restart(cx));
            return;
        }
    }
    if !crate::macos::finish_quit(true) {
        cx.quit();
    }
}
