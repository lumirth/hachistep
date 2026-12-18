use crate::{
    commands::{self, Intent},
    lcd,
    menu_bar::MenuBar,
    settings::{self, Metadata, Slots},
    theme, Desktop,
};
use gpui_kit::{
    component::{
        button::{Button, ButtonRounded, ButtonVariants},
        checkbox::Checkbox,
        h_flex,
        status_bar::StatusBar,
        v_flex, ActiveTheme, Sizable, WindowExt,
    },
    prelude::*,
    *,
};
use hs_runtime::{Buttons, Command, Export, Player, Presentation, Source, Undoable};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub(crate) enum FileCommand {
    Firmware,
    ChangeFirmware,
    Open,
    SaveAs,
    ExportEeprom,
    SaveState,
    ExportWithoutFirmware,
    LoadState,
    Screenshot,
}

#[derive(Clone, Copy)]
enum Closing {
    Open,
    /// Asking whether to save; `true` resumes the walker on cancel.
    Prompt(bool),
    /// Saving an untitled session under a new name before closing.
    Saving(bool),
    Committed,
}
impl Closing {
    fn resume(self) -> bool {
        matches!(self, Self::Prompt(true) | Self::Saving(true))
    }
    fn pending(self) -> bool {
        matches!(self, Self::Prompt(_) | Self::Saving(_))
    }
}

/// What a file holds, by its extension or size.
pub(crate) enum FileKind {
    Document,
    State,
    Eeprom,
    Firmware,
}

pub(crate) fn kind(path: &std::path::Path) -> Result<FileKind, String> {
    match path.extension().and_then(|e| e.to_str()) {
        Some("hachi") => return Ok(FileKind::Document),
        Some("pwstate") => return Ok(FileKind::State),
        _ => (),
    }
    match std::fs::metadata(path).map(|m| m.len()) {
        Ok(65_536) => Ok(FileKind::Eeprom),
        Ok(49_152) => Ok(FileKind::Firmware),
        Ok(_) => Err(format!(
            "{} isn't a .hachi file, .pwstate save state, 64 KiB EEPROM image or 48 KiB firmware image.",
            settings::filename(path)
        )),
        Err(error) => Err(format!("{}: {error}", settings::filename(path))),
    }
}

/// The name an imported walker goes by until it is saved.
/// What a recovery record's window was called: its document's name, or
/// Untitled.
fn recovered_name(path: &std::path::Path) -> String {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| hs_runtime::recovered_document(&bytes))
        .map_or_else(
            || "Untitled".into(),
            |document| settings::filename(&document),
        )
}

fn title(source: &Source) -> Option<String> {
    match source {
        Source::Eeprom(path)
        | Source::State(path)
        | Source::Forced(path)
        | Source::Restarted(path) => path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned()),
        _ => None,
    }
}

struct Pending {
    player: Player,
    source: Source,
    firmware: Option<PathBuf>,
    title: Option<String>,
    /// The document it opens, so another open of it comes here.
    document: Option<PathBuf>,
    /// The recovery record it reopens.
    recovered: Option<PathBuf>,
}

/// A notice's button: its label and what it does.
type NoticeAction = (&'static str, Intent);

pub(crate) struct PlayerView {
    entity_id: EntityId,
    player: Player,
    presentation: Presentation,
    firmware: Option<PathBuf>,
    auto_reload: bool,
    firmware_stamp: Option<(std::time::SystemTime, u64)>,
    watch_seen: Option<(std::time::SystemTime, u64, Instant)>,
    last_watch_check: Instant,
    wake_hold: bool,
    /// A walker to open once firmware is chosen.
    after_firmware: Option<Source>,
    /// Whether the save state being chosen includes the firmware.
    state_flash: bool,
    /// The LCD's scale as last drawn, in whole logical pixels.
    shown_scale: std::rc::Rc<std::cell::Cell<u32>>,
    metadata: Metadata,
    /// The name of the file an untitled walker was imported from.
    title: Option<String>,
    slot_key: Slots,
    slots: [Option<u64>; 10],
    /// The next walker opened keeps nothing for the next launch until saved.
    pub(crate) scratch: bool,
    walk_held: Option<bool>,
    /// Text, when it goes, whether it reports an error, and the action it
    /// offers.
    notice: Option<(String, Instant, bool, Option<NoticeAction>)>,
    /// A walker being opened, with its firmware and title.
    /// A walker opening to replace this one.
    pending: Option<Pending>,
    focus: FocusHandle,
    buttons: Buttons,
    scale: u8,
    status: bool,
    margin: u16,
    pending_layout: Option<(bool, u16, Size<Pixels>)>,
    error: Option<String>,
    last_error: Option<String>,
    menu_bar: Entity<MenuBar>,
    menu_state: Option<commands::MenuState>,
    closing: Closing,
    _subscriptions: Vec<Subscription>,
}

fn status_button(id: &'static str) -> Button {
    Button::new(id)
        .xsmall()
        .ghost()
        .rounded(ButtonRounded::Small)
}

impl PlayerView {
    pub fn player(&self) -> &Player {
        &self.player
    }
    pub fn filename(&self) -> String {
        if !self.presentation.ready {
            return "hachistep".into();
        }
        self.presentation
            .document
            .as_deref()
            .map(settings::filename)
            .or_else(|| self.title.clone())
            .unwrap_or_else(|| "Untitled".into())
    }
    pub(crate) fn presentation(&self) -> &Presentation {
        &self.presentation
    }
    pub fn new(
        player: Player,
        firmware: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        focus.focus(window, cx);
        let activated = cx.observe_window_activation(window, |view, window, cx| {
            view.release();
            if window.is_window_active()
                && !window.has_active_dialog(cx)
                && !window.has_active_sheet(cx)
            {
                view.focus.focus(window, cx);
            }
            view.player.send(Command::Focus(
                window.is_window_active() && view.focus.is_focused(window),
            ));
            if window.is_window_active() {
                cx.global_mut::<Desktop>().active_player = Some(cx.weak_entity());
                view.install_menu(cx);
            }
        });
        let appearance = cx.observe_window_appearance(window, |_, _, cx| {
            if cx.global::<Desktop>().preferences.appearance == 0 {
                theme::apply(0, cx);
            }
        });
        let bounds = cx.observe_window_bounds(window, |view, window, cx| {
            if let Some((status, margin, target)) = view.pending_layout {
                let actual = window.viewport_size();
                if (f32::from(actual.height - target.height)).abs() < 1.
                    && (f32::from(actual.width - target.width)).abs() < 1.
                {
                    view.status = status;
                    view.margin = margin;
                    view.pending_layout = None;
                    cx.notify();
                }
            }
            let mut available = window.viewport_size();
            available.width -= px(f32::from(view.margin) * 2.);
            available.height -= theme::player_chrome(window.rem_size(), view.status)
                + px(f32::from(view.margin) * 2.);
            let scale = lcd::scale(available, window.scale_factor()) / window.scale_factor();
            view.scale = if scale.fract() == 0. { scale as u8 } else { 0 };
        });
        let lost = cx.on_blur(&focus, window, |view, _, _| {
            view.release();
            view.player.send(Command::Focus(false));
        });
        let focused = cx.on_focus(&focus, window, |view, _, _| {
            view.player.send(Command::Focus(true))
        });
        let release = cx.on_release(|view, _| {
            if matches!(view.closing, Closing::Open) {
                view.close(false, true);
            }
        });
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |view, cx| {
                view.request_close(window, cx);
            })
            .ok();
            false
        });
        cx.spawn_in(window, async move |view, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            if cx
                .update(|window, cx| view.update(cx, |view, cx| view.refresh(window, cx)))
                .is_err()
            {
                break;
            }
        })
        .detach();
        Self {
            entity_id: cx.entity_id(),
            player,
            presentation: Presentation::default(),
            auto_reload: false,
            firmware_stamp: firmware.as_deref().and_then(crate::firmware::stamp),
            watch_seen: None,
            last_watch_check: Instant::now(),
            wake_hold: false,
            after_firmware: None,
            state_flash: true,
            shown_scale: Default::default(),
            firmware,
            metadata: Metadata::default(),
            title: None,
            slot_key: Slots::untitled(),
            slots: [None; 10],
            scratch: false,
            walk_held: None,
            notice: None,
            pending: None,
            focus,
            buttons: Buttons::RELEASED,
            scale: 4,
            status: false,
            margin: cx.global::<Desktop>().preferences.lcd_margin,
            pending_layout: None,
            error: None,
            last_error: None,
            menu_bar: MenuBar::new(cx),
            menu_state: None,
            closing: Closing::Open,
            _subscriptions: vec![activated, lost, focused, release, appearance, bounds],
        }
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.presentation.ready {
            self.record_palette(cx);
        }
        let margin = cx.global::<Desktop>().preferences.lcd_margin;
        if self
            .pending_layout
            .map_or(self.margin, |(_, margin, _)| margin)
            != margin
        {
            let status = self
                .pending_layout
                .map_or(self.status, |(status, _, _)| status);
            self.layout(status, margin, window);
        }
        if let Some(Pending { player, .. }) = &self.pending {
            let view = player.presentation();
            if view.ready
                && (!self.presentation.ready || !self.player.presentation().is_connection_active())
            {
                let Pending {
                    player,
                    source,
                    firmware,
                    title,
                    ..
                } = self.pending.take().unwrap();
                self.player.send(Command::Close {
                    save: false,
                    keep: false,
                });
                self.player = player;
                self.title = title;
                self.metadata = Metadata::read(&view.metadata);
                // A copy of another walker gets slots of its own.
                if matches!(
                    source,
                    Source::State(_) | Source::Forced(_) | Source::Restarted(_)
                ) {
                    self.metadata.renew_id();
                    self.remember_options();
                }
                self.resolve_palette(cx);
                let preferences = &cx.global::<Desktop>().preferences;
                let reloads = preferences
                    .walker_firmware
                    .iter()
                    .find(|(id, _)| *id == self.metadata.id)
                    .map(|(_, path)| path.clone());
                self.firmware = firmware
                    .or(reloads)
                    .or_else(|| view.firmware.clone())
                    .or_else(|| {
                        let document = view.document.as_ref()?;
                        preferences.document_firmware.get(document).cloned()
                    });
                self.auto_reload |= self
                    .firmware
                    .as_ref()
                    .is_some_and(|path| preferences.auto_reload_firmware.contains(path));
                self.firmware_stamp = self.firmware.as_deref().and_then(crate::firmware::stamp);
                self.watch_seen = None;
                self.slot_key = match &view.document {
                    Some(document) => Slots::of(document),
                    None => Slots::named(&self.metadata.id),
                };
                self.slots = self.slot_key.times();
                if let Some(document) = view.document.clone() {
                    cx.global_mut::<Desktop>().preferences.remember(document);
                }
                self.remember_firmware(cx);
                let mapping = cx
                    .global::<Desktop>()
                    .preferences
                    .gamepad
                    .map(|ix| settings::GAMEPAD[ix.min(settings::GAMEPAD.len() - 1)].0);
                self.player.send(Command::GamepadMapping(mapping));
                self.focus.focus(window, cx);
                self.player.send(Command::Focus(window.is_window_active()));
                self.error = None;
                self.last_error = None;
                if self.notice.as_ref().is_some_and(|(_, _, err, _)| *err) {
                    self.notice = None;
                }
                if let Some(document) = &view.detached {
                    self.notify(
                        format!(
                            "{} changed after this copy was kept, so the copy opened untitled",
                            settings::filename(document)
                        ),
                        true,
                        cx,
                    );
                } else if let Some(behind) = view.behind.filter(|_| view.retail()) {
                    if self.metadata.options.catch_up {
                        self.player.send(Command::CatchUp);
                    } else if cx.global::<Desktop>().preferences.catch_up_notice {
                        self.offer_catch_up(behind, cx);
                    }
                } else if let Some(path) = self.firmware.clone() {
                    self.firmware_changed(&path, &view, cx);
                }
                self.restore_size(window, cx);
                self.apply_options(window, cx);
                cx.notify();
            } else if view.needs_firmware {
                player.send(Command::Close {
                    save: false,
                    keep: false,
                });
                let pending = self.pending.take().unwrap();
                self.ask_for_firmware(pending.source, window, cx);
            } else if let Some(error) = view.error {
                player.send(Command::Close {
                    save: false,
                    keep: false,
                });
                let pending = self.pending.take().unwrap();
                match pending.recovered {
                    // A link names a document that no longer opens; the
                    // document itself is reachable from Open Recent.
                    Some(path) if path.extension().is_some_and(|e| e == "link") => {
                        let _ = std::fs::remove_file(&path);
                        self.error = Some(error);
                    }
                    Some(path) => self.offer_salvage(path, error, window, cx),
                    None => self.error = Some(error),
                }
            }
        }
        let presentation = self.player.presentation();
        if presentation.closed && !matches!(self.closing, Closing::Open) {
            if let WindowBounds::Windowed(bounds) = window.window_bounds() {
                let saved = [
                    bounds.origin.x.into(),
                    bounds.origin.y.into(),
                    bounds.size.width.into(),
                    (bounds.size.height
                        - if self.status {
                            theme::status_height(window.rem_size())
                        } else {
                            px(0.)
                        })
                    .into(),
                ];
                let preferences = &mut cx.global_mut::<Desktop>().preferences;
                preferences.player_bounds = Some(saved);
                if self.presentation.ready {
                    let known = &mut preferences.walker_bounds;
                    known.retain(|(id, _)| *id != self.metadata.id);
                    known.insert(0, (self.metadata.id.clone(), saved));
                    known.truncate(100);
                }
                crate::save_preferences(cx);
            }
            let entity_id = cx.entity_id();
            let desktop = cx.global_mut::<Desktop>();
            desktop
                .windows
                .retain(|w| w.view.upgrade().is_some_and(|v| v.entity_id() != entity_id));
            desktop
                .tool_bounds
                .retain(|(id, _), _| *id != self.player.id());
            desktop.tcp_options.remove(&self.player.id());
            desktop.melon_ports.remove(&self.player.id());
            let quitting = desktop.quitting && desktop.windows.is_empty();
            let empty = desktop.windows.is_empty();
            if empty {
                desktop.active_player = None;
            }
            window.remove_window();
            if empty {
                crate::install_empty_menu(cx);
            }
            if quitting {
                crate::updates::finish_quitting(cx);
            } else if cx.global::<Desktop>().quitting {
                cx.defer(crate::close_players);
            }
            return;
        }
        let completion = presentation.completion.as_ref().map(|(id, _)| *id);
        if completion != self.presentation.completion.as_ref().map(|(id, _)| *id) {
            if let Some((_, result)) = &presentation.completion {
                use hs_runtime::Completion;
                let message = match result {
                    Completion::Saved(path) => {
                        let document = presentation.document.as_ref() == Some(path);
                        if document && matches!(self.closing, Closing::Saving(_)) {
                            self.close(false, false);
                        }
                        self.slots = self.slot_key.times();
                        match (1..=10).find(|&slot| self.slot_key.path(slot) == *path) {
                            Some(slot) => format!("Saved slot {slot}"),
                            None => format!("Saved {}", settings::filename(path)),
                        }
                    }
                    Completion::CaughtUp(seconds) => {
                        format!("Caught up {}.", settings::span(*seconds))
                    }
                    Completion::CatchUpWaits => "Catching up when the Pokéwalker is idle.".into(),
                    Completion::LoadedState => {
                        let undo = commands::shortcuts()
                            .into_iter()
                            .find(|shortcut| shortcut.intent == Intent::UndoLoadState)
                            .unwrap()
                            .key(&cx.global::<Desktop>().preferences);
                        if undo.is_empty() {
                            "Loaded state".into()
                        } else {
                            format!("Loaded state. Press {} to undo.", settings::key_name(&undo))
                        }
                    }
                    Completion::Undid(Undoable::LoadState) => "Undid the state load".into(),
                    Completion::Undid(Undoable::ReloadFirmware) => {
                        "Undid the firmware reload".into()
                    }
                    Completion::ReloadedFirmware(path) => {
                        self.firmware = Some(path.clone());
                        self.firmware_stamp = crate::firmware::stamp(path);
                        self.watch_seen = None;
                        cx.global_mut::<Desktop>()
                            .preferences
                            .remember_firmware(path.clone());
                        self.remember_firmware(cx);
                        format!("Reloaded {}", settings::filename(path))
                    }
                };
                self.notify(message, false, cx);
            }
        }
        if presentation.ready && self.last_watch_check.elapsed() >= Duration::from_millis(200) {
            self.last_watch_check = Instant::now();
            if let Some(path) = self.firmware.clone() {
                if let Some(current) = crate::firmware::stamp(&path) {
                    if self.firmware_stamp != Some(current) && current.1 == 49_152 {
                        let now = Instant::now();
                        match self.watch_seen {
                            Some((m, l, since)) if m == current.0 && l == current.1 => {
                                if now.duration_since(since) >= Duration::from_millis(120) {
                                    self.firmware_stamp = Some(current);
                                    self.watch_seen = None;
                                    self.firmware_changed(&path, &presentation, cx);
                                }
                            }
                            _ => self.watch_seen = Some((current.0, current.1, now)),
                        }
                    } else if self.firmware_stamp == Some(current) {
                        self.watch_seen = None;
                    }
                }
            }
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|(_, until, _, _)| Instant::now() >= *until)
        {
            self.notice = None;
            cx.notify();
        }
        // Redraw for what render shows outside the status bar, which shows
        // live figures and so redraws every frame.
        let changed = self.status
            || self.presentation.ready != presentation.ready
            || self.presentation.pixels != presentation.pixels
            || self.presentation.contrast != presentation.contrast
            || self.presentation.paused != presentation.paused
            || self.presentation.document != presentation.document;
        if self.presentation.document != presentation.document {
            if let Some(document) = presentation.document.clone() {
                let untitled = self.presentation.document.is_none();
                self.slot_key.follow(&document, untitled);
                self.slots = self.slot_key.times();
                cx.global_mut::<Desktop>().preferences.remember(document);
                self.presentation.document = presentation.document.clone();
                self.remember_firmware(cx);
            }
        }
        self.presentation = presentation;
        // An autosaved document is never left with changes to lose.
        let autosaved =
            cx.global::<Desktop>().preferences.autosave && self.presentation.document.is_some();
        window.set_window_edited(self.presentation.modified && !autosaved);
        let title = if self.presentation.ready {
            self.filename()
        } else {
            "hachistep".into()
        };
        window.set_window_title(&title);
        if let Some(error) = self
            .presentation
            .save_error
            .clone()
            .or(self.presentation.error.clone())
            .or(self.error.clone())
        {
            if self.last_error.as_ref() != Some(&error) {
                self.last_error = Some(error.clone());
                let saving = self.presentation.save_error.is_some();
                let closing = saving && matches!(self.closing, Closing::Committed);
                if self.closing.pending() || closing {
                    self.cancel_close(cx);
                }
                self.release();
                if !saving {
                    self.notify(error, true, cx);
                    if changed {
                        cx.notify();
                    }
                    return;
                }
                let owner = cx.weak_entity();
                window.open_dialog(cx, move |dialog, _, _| {
                    let dialog = dialog.title("Could not save").child(error.clone());
                    let save = owner.clone();
                    let state = owner.clone();
                    let retry = owner.clone();
                    let discard = owner.clone();
                    dialog.footer(
                        div()
                            .flex()
                            .gap_2()
                            .flex_wrap()
                            .child(Button::new("retry-save").label("Retry").on_click(
                                move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = retry.update(cx, |view, cx| view.save(window, cx));
                                },
                            ))
                            .child(Button::new("save-as").label("Save As…").on_click(
                                move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = save.update(cx, |view, cx| {
                                        view.choose(FileCommand::SaveAs, window, cx)
                                    });
                                },
                            ))
                            .child(Button::new("recover-state").label("Save State…").on_click(
                                move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = state.update(cx, |view, cx| {
                                        view.choose(FileCommand::SaveState, window, cx)
                                    });
                                },
                            ))
                            .when(closing, |footer| {
                                footer.child(
                                    Button::new("discard")
                                        .label("Close Without Saving")
                                        .on_click(move |_, window, cx| {
                                            window.close_dialog(cx);
                                            let _ = discard
                                                .update(cx, |view, _| view.close(false, false));
                                        }),
                                )
                            }),
                    )
                });
            }
        } else {
            self.last_error = None;
        }
        if changed {
            cx.notify();
        }
        if window.is_window_active() {
            self.install_menu(cx);
        }
    }

    fn menu(&self, cx: &App) -> commands::MenuState {
        let preferences = &cx.global::<Desktop>().preferences;
        let override_id = self
            .palette_override()
            .filter(|id| preferences.palette_named(id).is_some());
        commands::MenuState::new(
            &self.presentation,
            self.metadata.options.raw,
            self.status,
            self.scale,
            preferences,
            self.metadata.slot,
            self.slots,
        )
        .with_firmware(self.firmware.is_some(), self.auto_reload)
        .with_catch_up(self.metadata.options.catch_up)
        .with_palette(override_id, &preferences.palette_id)
        .with_updates(crate::updates::menu(cx))
    }

    fn select_slot(&mut self, slot: u8, cx: &mut App) {
        self.metadata.slot = slot.clamp(1, 10);
        self.remember_options();
        self.install_menu(cx);
    }

    fn slot(&mut self, slot: u8, load: bool) {
        let path = self.slot_key.path(slot);
        self.player.send(if load {
            Command::LoadState(path)
        } else {
            Command::Export(Export {
                path,
                flash: true,
                metadata: None,
            })
        });
    }
    /// Remember which firmware file this walker runs, for reloading it
    /// next time, wherever its document goes.
    fn remember_firmware(&self, cx: &mut App) {
        if let Some(firmware) = &self.firmware {
            let known = &mut cx.global_mut::<Desktop>().preferences.walker_firmware;
            known.retain(|(id, _)| *id != self.metadata.id);
            known.insert(0, (self.metadata.id.clone(), firmware.clone()));
            known.truncate(100);
        }
        crate::save_preferences(cx);
    }
    /// The firmware file now holds firmware other than the walker started
    /// from: reload it automatically when asked to, unless that would lose
    /// flash the firmware rewrote, and otherwise say so once.
    fn firmware_changed(&mut self, path: &PathBuf, view: &Presentation, cx: &mut Context<Self>) {
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        use sha2::{Digest, Sha256};
        if Sha256::digest(&bytes)[..] == view.firmware_sha256 {
            return;
        }
        if self.auto_reload && !view.rewritten {
            self.reload_firmware(path.clone(), cx);
            return;
        }
        let reload = commands::shortcuts()
            .into_iter()
            .find(|shortcut| shortcut.intent == Intent::ReloadFirmware)
            .map(|shortcut| shortcut.key(&cx.global::<Desktop>().preferences))
            .filter(|key| !key.is_empty())
            .map(|key| format!(" ({})", settings::key_name(&key)))
            .unwrap_or_default();
        self.notify(
            format!(
                "{} changed. Reload Firmware{reload} to use it.",
                settings::filename(path)
            ),
            false,
            cx,
        );
    }
    /// Reload `path`, asking first when that replaces flash the firmware
    /// rewrote.
    fn confirm_reload(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !self.presentation.rewritten {
            return self.reload_firmware(path, cx);
        }
        let verb = if self.firmware.as_ref() == Some(&path) {
            "Reload"
        } else {
            "Load"
        };
        let receiver = window.prompt(
            PromptLevel::Warning,
            &format!("{verb} \"{}\"?", settings::filename(&path)),
            Some("Changes the firmware made to its own flash will be replaced."),
            &[verb, "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if receiver.await.ok() == Some(0) {
                let _ = view.update(cx, |view, cx| view.reload_firmware(path, cx));
            }
        })
        .detach();
    }

    pub(crate) fn install_menu(&mut self, cx: &mut App) {
        self.refresh_menu(true, cx);
    }

    pub(crate) fn refresh_menu(&mut self, install: bool, cx: &mut App) {
        let menu = self.menu(cx);
        if install {
            menu.install(cx);
        }
        if self.menu_state.as_ref() != Some(&menu) {
            self.menu_bar.update(cx, |bar, cx| bar.reload(cx));
            self.menu_state = Some(menu);
        }
    }
    /// Close the walker, saving its document first with `save`; with
    /// `keep`, its recovery snapshot stays for the next launch.
    fn close(&mut self, save: bool, keep: bool) {
        let close = Command::Close {
            save: false,
            keep: false,
        };
        if let Some(pending) = self.pending.take() {
            pending.player.send(close);
        }
        self.closing = Closing::Committed;
        self.player.send(Command::Close { save, keep });
    }
    pub fn release(&mut self) {
        if let Some(walking) = self.walk_held.take() {
            self.player.send(Command::Walking(walking));
        }
        self.buttons = Buttons::RELEASED;
        if self.presentation.ready {
            self.player.send(Command::Turbo(false));
            self.player.send(Command::Release);
        }
    }

    /// Close the window. A titled session with autosave saves and closes;
    /// another with changes asks first. Quitting keeps every session's
    /// recovery snapshot instead of asking, to reopen at the next launch.
    pub fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.closing, Closing::Open) {
            return;
        }
        self.release();
        let desktop = cx.global::<Desktop>();
        let titled = self.presentation.document.is_some();
        let autosave = desktop.preferences.autosave && titled;
        if !self.presentation.ready {
            return self.close(false, false);
        }
        if desktop.quitting {
            return self.close(autosave, true);
        }
        if autosave {
            return self.close(true, false);
        }
        if !self.presentation.modified {
            return self.close(false, false);
        }
        let resume = !self.presentation.paused;
        if resume {
            self.player.send(Command::Pause);
        }
        self.closing = Closing::Prompt(resume);
        let receiver = window.prompt(
            PromptLevel::Warning,
            &format!("Save changes to \"{}\"?", self.filename()),
            Some("Your changes will be lost if you don't save them."),
            &["Save", "Cancel", "Don't Save"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let answer = receiver.await.unwrap_or(1);
            let _ = cx.update(|window, cx| {
                view.update(cx, |view, cx| match answer {
                    0 if view.presentation.document.is_some() => view.close(true, false),
                    0 => {
                        view.closing = Closing::Saving(view.closing.resume());
                        view.choose(FileCommand::SaveAs, window, cx);
                    }
                    2 => view.close(false, false),
                    _ => view.cancel_close(cx),
                })
            });
        })
        .detach();
    }
    fn cancel_close(&mut self, cx: &mut App) {
        let resume = self.closing.resume() && self.presentation.paused;
        self.closing = Closing::Open;
        cx.global_mut::<Desktop>().quitting = false;
        cx.global_mut::<Desktop>().restart_for_update = false;
        crate::macos::finish_quit(false);
        if resume {
            self.player.send(Command::Pause);
        }
    }
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.presentation.document.is_some() {
            self.player.send(Command::Save(None));
        } else {
            self.choose(FileCommand::SaveAs, window, cx);
        }
    }
    /// A retail walker's clock stopped while it was closed. Catching up is
    /// the user's choice, offered here and in the System menu; the notice
    /// stays until it is closed or taken up.
    fn offer_catch_up(&mut self, behind: u64, cx: &mut Context<Self>) {
        self.notice = Some((
            format!("Last saved {} ago.", settings::span(behind)),
            // Until closed or taken up.
            Instant::now() + Duration::from_secs(365 * 24 * 60 * 60),
            false,
            Some(("Catch Up Clock", Intent::CatchUp)),
        ));
        cx.notify();
    }

    /// A recovery snapshot that no longer opens, after an update say, still
    /// holds the EEPROM: offer to start an untitled walker from it, losing
    /// the clock and work since the last save to EEPROM, or to set the
    /// snapshot aside. Dismissed, it opens again at the next launch.
    fn offer_salvage(
        &mut self,
        path: PathBuf,
        error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let receiver = window.prompt(
            PromptLevel::Warning,
            &format!("\"{}\" couldn't be reopened.", recovered_name(&path)),
            Some(&format!(
                "{error}\n\nStart From EEPROM loses the clock, today's steps and progress since the last save. Set Aside moves it to the recovery folder."
            )),
            &["Start From EEPROM", "Set Aside", "Later"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let answer = receiver.await.unwrap_or(2);
            let _ = cx.update(|_, cx| {
                view.update(cx, |view, cx| match answer {
                    0 => view.open(Source::Salvaged(path), None, cx),
                    1 => {
                        let aside = path.with_file_name("set-aside");
                        let moved = std::fs::create_dir_all(&aside).and_then(|()| {
                            std::fs::rename(&path, aside.join(path.file_name().unwrap_or_default()))
                        });
                        if let Err(error) = moved {
                            view.error = Some(format!("Couldn't set it aside: {error}"));
                            cx.notify();
                        }
                    }
                    _ => {}
                })
            });
        })
        .detach();
    }

    pub fn accepts_file(&self) -> bool {
        !self.presentation.ready && self.pending.is_none()
    }
    pub(crate) fn focus_window(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }
    fn notify(&mut self, text: String, error: bool, cx: &mut Context<Self>) {
        self.notice = Some((
            text,
            Instant::now() + Duration::from_secs(if error { 8 } else { 3 }),
            error,
            None,
        ));
        cx.notify();
    }
    fn apply_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let preferences = &cx.global::<Desktop>().preferences;
        let speed = self
            .metadata
            .options
            .speed
            .filter(|value| (25..=800).contains(value))
            .unwrap_or(preferences.speed);
        let rate = self
            .metadata
            .options
            .turbo
            .filter(|value| (100..=800).contains(value))
            .unwrap_or(preferences.turbo);
        let cadence = self
            .metadata
            .options
            .cadence
            .filter(|value| (30..=240).contains(value))
            .unwrap_or(preferences.cadence);
        let muted = self.metadata.options.muted.unwrap_or(preferences.mute);
        self.metadata.options.speed = Some(speed);
        self.metadata.options.turbo = Some(rate);
        self.metadata.options.cadence = Some(cadence);
        self.metadata.options.muted = Some(muted);
        self.player.send(Command::Speed(speed));
        self.player.send(Command::TurboRate(rate));
        self.player.send(Command::Cadence(cadence));
        self.player.send(Command::Mute(muted));
        if self.status != self.metadata.options.status {
            self.layout(self.metadata.options.status, self.margin, window);
        }
        self.remember_options();
    }
    /// Keep the walker's options in its session document.
    fn remember_options(&self) {
        self.player.send(Command::Metadata(self.metadata.bytes()));
    }
    pub fn palette(&self, cx: &App) -> lcd::Palette {
        self.palette_for(self.entity_id, cx)
    }
    pub(crate) fn palette_for(&self, entity_id: EntityId, cx: &App) -> lcd::Palette {
        if let Some(preview) = cx.global::<Desktop>().palette_preview {
            let applies = match preview.target {
                Some(id) => id == entity_id,
                None => {
                    self.metadata.options.palette.is_none()
                        && self.metadata.options.palette_colors.is_none()
                }
            };
            if applies {
                return preview.colors;
            }
        }
        let preferences = &cx.global::<Desktop>().preferences;
        let options = &self.metadata.options;
        options
            .palette
            .as_deref()
            .and_then(|id| preferences.palette_named(id).map(|p| p.colors))
            .or(options.palette_colors)
            .unwrap_or(preferences.palette)
    }
    /// The palette this window's file brought that the library lacks.
    pub(crate) fn file_palette(&self, cx: &App) -> Option<(String, lcd::Palette)> {
        let options = &self.metadata.options;
        let preferences = &cx.global::<Desktop>().preferences;
        let saved = options
            .palette
            .as_deref()
            .and_then(|id| preferences.palette_named(id));
        if saved.is_some() {
            return None;
        }
        Some((options.palette_name.clone()?, options.palette_colors?))
    }
    fn resolve_palette(&mut self, cx: &App) {
        self.metadata
            .options
            .resolve_palette(&cx.global::<Desktop>().preferences);
    }
    /// Keep the recorded name and colors in step with the library palette
    /// the window uses, so a saved file carries them as they are.
    fn record_palette(&mut self, cx: &App) {
        let preferences = &cx.global::<Desktop>().preferences;
        let Some(saved) = self
            .metadata
            .options
            .palette
            .as_deref()
            .and_then(|id| preferences.palette_named(id))
        else {
            return;
        };
        let options = &mut self.metadata.options;
        if options.palette_name.as_ref() != Some(&saved.name)
            || options.palette_colors.map(lcd::Palette::shades) != Some(saved.colors.shades())
        {
            options.palette_name = Some(saved.name.clone());
            options.palette_colors = Some(saved.colors);
            self.remember_options();
        }
    }
    /// Add the palette this window's file brought to the library.
    pub(crate) fn add_file_palette(&mut self, cx: &mut Context<Self>) {
        let Some((name, colors)) = self.file_palette(cx) else {
            return;
        };
        let id = cx
            .global_mut::<Desktop>()
            .preferences
            .add_palette(name, colors);
        crate::save_preferences(cx);
        self.set_palette_override(Some(id), cx);
    }
    pub(crate) fn raw_display(&self) -> bool {
        self.metadata.options.raw
    }
    pub(crate) fn palette_override(&self) -> Option<&str> {
        self.metadata.options.palette.as_deref()
    }
    pub(crate) fn set_palette_override(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        let options = &mut self.metadata.options;
        options.palette = id;
        options.palette_name = None;
        options.palette_colors = None;
        self.record_palette(cx);
        self.remember_options();
        self.wake_if_asleep(cx);
        self.install_menu(cx);
        cx.notify();
    }
    pub(crate) fn set_auto_reload(&mut self, enabled: bool) {
        self.auto_reload = enabled;
        self.watch_seen = None;
        if enabled {
            self.firmware_stamp = self.firmware.as_deref().and_then(crate::firmware::stamp);
        }
    }
    pub(crate) fn reload_firmware(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Err(error) = crate::firmware::validate(&path) {
            self.error = Some(error.to_string());
            cx.notify();
            return;
        }
        self.release();
        self.error = None;
        self.player.send(Command::ReloadFirmware(path));
        cx.notify();
    }
    pub(crate) fn wake_if_asleep(&mut self, cx: &mut Context<Self>) {
        if !cx.global::<Desktop>().preferences.wake_on_interact
            || !self.presentation.ready
            || self.presentation.display_enabled
            || self.presentation.paused
            || self.presentation.is_connection_active()
            || self.buttons != Buttons::RELEASED
            || self.wake_hold
        {
            return;
        }
        self.wake_hold = true;
        self.player.send(Command::Buttons(Buttons {
            left: false,
            center: true,
            right: false,
        }));
        let player = self.player.clone();
        let started = Instant::now();
        cx.spawn(async move |view, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            let timeout = started.elapsed() >= Duration::from_secs(2);
            let update = cx.update(|cx| {
                view.update(cx, |view, _| {
                    let done = view.presentation.display_enabled || timeout;
                    if done {
                        view.wake_hold = false;
                    }
                    (done, view.buttons)
                })
            });
            let Ok((done, buttons)) = update else {
                break;
            };
            if done {
                player.send(Command::Buttons(buttons));
                break;
            }
        })
        .detach();
    }
    /// The firmware a new walker starts from: this window's, or the
    /// default, if the file is still there.
    fn default_firmware(&self, cx: &App) -> Option<PathBuf> {
        self.firmware
            .clone()
            .or_else(|| {
                cx.global::<Desktop>()
                    .preferences
                    .default_firmware
                    .as_ref()
                    .and_then(crate::firmware::Firmware::path)
            })
            .filter(|path| crate::firmware::validate(path).is_ok())
    }
    /// Firmware files to open with, `preferred` first, then this window's,
    /// the default and recent ones: a state without its flash takes the one
    /// it names.
    fn known_firmware(&self, preferred: Option<PathBuf>, cx: &App) -> Vec<PathBuf> {
        let preferences = &cx.global::<Desktop>().preferences;
        let mut known: Vec<PathBuf> = Vec::new();
        let default = preferences
            .default_firmware
            .as_ref()
            .and_then(crate::firmware::Firmware::path);
        for path in preferred
            .into_iter()
            .chain(self.firmware.clone())
            .chain(default)
            .chain(preferences.recent_firmware.iter().cloned())
        {
            if !known.contains(&path) && crate::firmware::validate(&path).is_ok() {
                known.push(path);
            }
        }
        known
    }
    /// Ask for firmware to open `source` with: any at all, or, for a file
    /// that names firmware none of the known files match, the firmware it
    /// names, with the choice to start from its EEPROM or load it anyway.
    fn ask_for_firmware(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        let file = match &source {
            Source::State(path) | Source::Document(path) | Source::Salvaged(path) => {
                Some(path.clone())
            }
            Source::Recovered(path) if path.extension().is_some_and(|e| e == "link") => {
                std::fs::read_to_string(path).ok().map(PathBuf::from)
            }
            Source::Recovered(path) => Some(path.clone()),
            _ => None,
        };
        let mismatch = file.filter(|_| self.default_firmware(cx).is_some());
        let receiver = match &mismatch {
            Some(_) => window.prompt(
                PromptLevel::Warning,
                "This file was saved with different firmware",
                Some(
                    "Start From EEPROM loses the clock, today's steps and progress since the last \
                     save. Load Anyway may crash.",
                ),
                &[
                    "Choose Firmware…",
                    "Start From EEPROM",
                    "Load Anyway",
                    "Cancel",
                ],
                cx,
            ),
            None => {
                let missing = cx
                    .global::<Desktop>()
                    .preferences
                    .default_firmware
                    .as_ref()
                    .filter(|_| self.firmware.is_none())
                    .map(crate::firmware::Firmware::name)
                    .map(|name| {
                        format!("Couldn't find {name}. Choose a firmware file to continue.")
                    });
                window.prompt(
                    PromptLevel::Info,
                    "Firmware Required",
                    Some(
                        missing
                            .as_deref()
                            .unwrap_or("Choose a firmware file to continue."),
                    ),
                    &["Choose Firmware…", "Cancel"],
                    cx,
                )
            }
        };
        let cancel = if mismatch.is_some() { 3 } else { 1 };
        cx.spawn_in(window, async move |view, cx| {
            let answer = receiver.await.unwrap_or(cancel);
            let _ = cx.update(|window, cx| {
                view.update(cx, |view, cx| match (answer, mismatch) {
                    (0, _) => {
                        view.after_firmware = Some(source);
                        view.choose(FileCommand::Firmware, window, cx);
                    }
                    (1, Some(file)) => view.open(Source::Restarted(file), None, cx),
                    (2, Some(file)) => view.open(Source::Forced(file), None, cx),
                    _ => (),
                })
            });
        })
        .detach();
    }
    /// Save to File…: include the firmware as the setting says, asking when
    /// it says to. Flash the firmware rewrote always goes in.
    fn save_state_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use settings::FirmwareInStates;
        let choice = cx.global::<Desktop>().preferences.firmware_in_states;
        if self.presentation.rewritten || choice != FirmwareInStates::Ask {
            self.state_flash = self.presentation.rewritten || choice == FirmwareInStates::Include;
            return self.choose(FileCommand::SaveState, window, cx);
        }
        let retail = self.presentation.retail();
        let remember = std::rc::Rc::new(std::cell::Cell::new(false));
        let owner = cx.weak_entity();
        window.open_dialog(cx, move |dialog, window, _| {
            let answer = |id: &'static str, label: &'static str, flash: Option<bool>| {
                let owner = owner.clone();
                let remember = remember.clone();
                Button::new(id).label(label).on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    let Some(flash) = flash else { return };
                    let _ = owner.update(cx, |view, cx| {
                        if remember.get() {
                            cx.global_mut::<Desktop>().preferences.firmware_in_states = if flash {
                                FirmwareInStates::Include
                            } else {
                                FirmwareInStates::Exclude
                            };
                            crate::save_preferences(cx);
                        }
                        view.state_flash = flash;
                        view.choose(FileCommand::SaveState, window, cx);
                    });
                })
            };
            let remembered = remember.clone();
            dialog
                .title("Include firmware?")
                .width(window.rem_size() * 26.)
                .child(
                    v_flex()
                        .gap_3()
                        .text_sm()
                        .child(if retail {
                            "Including it lets anyone open the file right away. Excluding it \
                             avoids distributing Nintendo's copyrighted firmware."
                        } else {
                            "Including it lets anyone open the file right away. If excluded, \
                             anyone opening the file will need the matching firmware."
                        })
                        .child(
                            Checkbox::new("remember-firmware-choice")
                                .label("Remember my choice")
                                .checked(remember.get())
                                .on_change(move |checked: &bool, window, _| {
                                    remembered.set(*checked);
                                    window.refresh();
                                }),
                        ),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .w_full()
                        .justify_end()
                        .child(answer("firmware-cancel", "Cancel", None))
                        .child(answer("firmware-exclude", "Exclude", Some(false)))
                        .child(answer("firmware-include", "Include", Some(true)).primary()),
                )
        });
    }

    /// Open a session document, save state, EEPROM image or firmware.
    pub(crate) fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        match kind(&path) {
            Ok(FileKind::Document) => self.open(Source::Document(path), None, cx),
            Ok(FileKind::State) => self.open(Source::State(path), None, cx),
            Ok(FileKind::Eeprom) => match self.default_firmware(cx) {
                Some(firmware) => self.open(Source::Eeprom(path), Some(firmware), cx),
                None => self.ask_for_firmware(Source::Eeprom(path), window, cx),
            },
            Ok(FileKind::Firmware) => self.selected(FileCommand::Firmware, path, window, cx),
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    /// Reuse the owner even while its document is still loading.
    pub(crate) fn activate_document(
        path: &std::path::Path,
        current: Option<&Self>,
        cx: &mut App,
    ) -> bool {
        let Ok(path) = path.canonicalize() else {
            return false;
        };
        let owns = |view: &Self| {
            let opening = view.pending.as_ref().and_then(|p| p.document.as_ref());
            let open = view.presentation.document.as_ref().or(opening);
            open.and_then(|p| p.canonicalize().ok()).as_ref() == Some(&path)
        };
        // The current view is already borrowed by the open action.
        if current.is_some_and(owns) {
            return true;
        }
        let existing = cx.global::<Desktop>().windows.iter().find(|w| {
            current.is_none_or(|view| view.entity_id != w.view.entity_id())
                && w.view.upgrade().is_some_and(|view| owns(view.read(cx)))
        });
        let Some(handle) = existing.map(|w| w.handle) else {
            return false;
        };
        let _ = handle.update(cx, |_, window, _| window.activate_window());
        true
    }

    /// Open a walker in this window, or in a new one when this window
    /// already has one. A document open elsewhere comes to the front.
    pub fn open(&mut self, source: Source, firmware: Option<PathBuf>, cx: &mut Context<Self>) {
        self.release();
        if let Some(firmware) = &firmware {
            if let Err(error) = crate::firmware::validate(firmware) {
                self.error = Some(error.to_string());
                cx.notify();
                return;
            }
            if !self.scratch
                && cx
                    .global::<Desktop>()
                    .preferences
                    .default_firmware
                    .is_none()
            {
                if let Ok(default) = crate::firmware::Firmware::from_path(firmware.clone()) {
                    cx.global_mut::<Desktop>().preferences.default_firmware = Some(default);
                    crate::save_preferences(cx);
                }
            }
        }
        let (document, recovered) = match &source {
            Source::Document(path) => (Some(path.clone()), None),
            Source::Recovered(path) => (None, Some(path.clone())),
            _ => (None, None),
        };
        if let Some(path) = &document {
            if Self::activate_document(path, Some(self), cx) {
                return;
            }
        }
        if self.presentation.ready {
            crate::new_window(
                cx,
                Some(crate::Launch::Open {
                    source,
                    firmware,
                    watch_firmware: false,
                    scratch: false,
                }),
            );
            return;
        }
        if let Some(pending) = self.pending.take() {
            pending.player.send(Command::Close {
                save: false,
                keep: false,
            });
        }
        let scratch = std::mem::take(&mut self.scratch);
        self.start_open(source, firmware, document, recovered, scratch, cx);
    }

    /// Open `source` in a new player that replaces this one once it is
    /// ready.
    fn start_open(
        &mut self,
        source: Source,
        firmware: Option<PathBuf>,
        document: Option<PathBuf>,
        recovered: Option<PathBuf>,
        scratch: bool,
        cx: &mut Context<Self>,
    ) {
        let candidate = cx.global::<Desktop>().runtime.player();
        candidate.send(Command::Open {
            source: source.clone(),
            firmware: self.known_firmware(firmware.clone(), cx),
            scratch,
        });
        self.pending = Some(Pending {
            player: candidate,
            title: title(&source),
            source,
            firmware,
            document,
            recovered,
        });
        self.error = None;
        cx.notify();
    }

    pub fn execute(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        if cx.global::<Desktop>().disabled_commands.contains(&intent) {
            return;
        }
        self.release();
        if crate::system_action(&intent, window, cx) {
            return;
        }
        match intent {
            Intent::NewWindow => crate::new_window(cx, None),
            Intent::Quit => crate::quit(cx),
            Intent::CheckUpdates => crate::updates::check(cx),
            Intent::RestartUpdate => crate::updates::restart_update(cx),
            Intent::OpenFirmware => self.choose(FileCommand::Firmware, window, cx),
            Intent::ChangeFirmware => self.choose(FileCommand::ChangeFirmware, window, cx),
            Intent::ReloadFirmware => {
                if let Some(path) = self.firmware.clone() {
                    self.confirm_reload(path, window, cx);
                }
            }
            Intent::AutoReloadFirmware => {
                let next = !self.auto_reload;
                self.set_auto_reload(next);
                if let Some(path) = self.firmware.clone() {
                    let watched = &mut cx.global_mut::<Desktop>().preferences.auto_reload_firmware;
                    watched.retain(|watched| *watched != path);
                    if next {
                        watched.push(path);
                    }
                    crate::save_preferences(cx);
                }
                self.install_menu(cx);
            }
            Intent::Open => self.choose(FileCommand::Open, window, cx),
            Intent::Hide
            | Intent::HideOthers
            | Intent::ShowAll
            | Intent::Minimize
            | Intent::Zoom
            | Intent::BringAll => {}
            Intent::Palette(ref id) => {
                match id {
                    None => {
                        self.metadata.options.palette = None;
                        self.remember_options();
                    }
                    Some(id) if self.metadata.options.palette.is_some() => {
                        self.metadata.options.palette = Some(id.clone());
                        self.remember_options();
                    }
                    Some(id) => {
                        cx.global_mut::<Desktop>().preferences.select_palette(id);
                        crate::save_preferences(cx);
                        let players: Vec<_> = cx
                            .global::<Desktop>()
                            .windows
                            .iter()
                            .filter_map(|w| w.view.upgrade())
                            .filter(|view| view.entity_id() != self.entity_id)
                            .collect();
                        for player in players {
                            player.update(cx, |view, cx| view.install_menu(cx));
                        }
                        cx.refresh_windows();
                    }
                }
                self.wake_if_asleep(cx);
                self.install_menu(cx);
            }
            Intent::Palettes => crate::palettes::open(cx),
            Intent::ClearRecents => {
                let preferences = &mut cx.global_mut::<Desktop>().preferences;
                preferences.recent_documents.clear();
                preferences.recent_firmware.clear();
                crate::save_preferences(cx);
                self.install_menu(cx);
            }
            Intent::Revert => self.revert(window, cx),
            Intent::NewWalker => match self.default_firmware(cx) {
                Some(firmware) => self.open(Source::Blank, Some(firmware), cx),
                None => self.ask_for_firmware(Source::Blank, window, cx),
            },
            Intent::Save => self.save(window, cx),
            Intent::SaveAs => self.choose(FileCommand::SaveAs, window, cx),
            Intent::ExportEeprom => self.choose(FileCommand::ExportEeprom, window, cx),
            Intent::CatchUp => self.player.send(Command::CatchUp),
            Intent::CatchUpWhenOpened => {
                self.metadata.options.catch_up ^= true;
                self.remember_options();
                self.install_menu(cx);
            }
            Intent::SaveState => self.save_state_file(window, cx),
            Intent::ExportWithoutFirmware => {
                self.choose(FileCommand::ExportWithoutFirmware, window, cx)
            }
            Intent::LoadState => self.choose(FileCommand::LoadState, window, cx),
            Intent::SaveSelectedState => self.slot(self.metadata.slot, false),
            Intent::LoadSelectedState => self.slot(self.metadata.slot, true),
            Intent::SaveSlot(slot) => self.slot(slot, false),
            Intent::LoadSlot(slot) => self.slot(slot, true),
            Intent::SelectSlot(slot) => self.select_slot(slot, cx),
            Intent::UndoLoadState => self.player.send(Command::Undo),
            Intent::ToggleTurbo => self.player.send(Command::ToggleTurbo),
            Intent::Screenshot => self.choose(FileCommand::Screenshot, window, cx),
            Intent::Close => self.request_close(window, cx),
            Intent::Pause => self.player.send(Command::Pause),
            Intent::Reset => self.player.send(Command::Reset),
            Intent::Mute => {
                let muted = !self.presentation.muted;
                self.player.send(Command::Mute(muted));
                self.metadata.options.muted = Some(muted);
                self.remember_options();
            }
            Intent::Speed(percent) => {
                self.player.send(Command::Speed(percent));
                self.metadata.options.speed = Some(percent);
                self.remember_options();
                self.notify(format!("Speed {percent}%"), false, cx);
            }
            Intent::TurboRate(percent) => {
                self.player.send(Command::TurboRate(percent));
                self.metadata.options.turbo = Some(percent);
                self.remember_options();
            }
            Intent::Cadence(cadence) => {
                self.player.send(Command::Cadence(cadence));
                self.metadata.options.cadence = Some(cadence);
                self.remember_options();
            }
            Intent::Disconnect => self.player.send(Command::Disconnect),
            Intent::CopyScreen => self.copy_screen(cx),
            Intent::Larger => {
                self.scale = self.scale.saturating_add(1).clamp(1, 8);
                self.fit(window, Some(self.scale));
            }
            Intent::Smaller => {
                self.scale = self.scale.saturating_sub(1).clamp(1, 8);
                self.fit(window, Some(self.scale));
            }
            Intent::Scale(scale) => {
                self.scale = scale;
                self.fit(window, Some(scale));
            }
            Intent::Fit => self.fit(window, None),
            Intent::Fullscreen => window.toggle_fullscreen(),
            Intent::ToggleWalking => self
                .player
                .send(Command::Walking(!self.presentation.walking)),
            Intent::Status => {
                let (status, margin, _) = self.pending_layout.unwrap_or((
                    self.status,
                    self.margin,
                    window.viewport_size(),
                ));
                self.layout(!status, margin, window);
                self.metadata.options.status = !status;
                self.remember_options();
            }
            Intent::Raw => {
                self.metadata.options.raw = !self.metadata.options.raw;
                self.remember_options();
            }
            Intent::RecentDocument(path) => {
                if path.is_file() {
                    self.open(Source::Document(path), None, cx);
                } else {
                    let preferences = &mut cx.global_mut::<Desktop>().preferences;
                    preferences
                        .recent_documents
                        .retain(|recent| recent != &path);
                    crate::save_preferences(cx);
                    self.error = Some(format!(
                        "{} was moved or deleted",
                        settings::filename(&path)
                    ));
                    self.install_menu(cx);
                }
            }
            Intent::RecentFirmware(path) => self.selected(FileCommand::Firmware, path, window, cx),
            Intent::Info => (),
            Intent::Tool(kind) => {
                crate::tools::open(self.player.clone(), cx.weak_entity(), kind, window, cx)
            }
            Intent::Settings => crate::preferences::open(cx),
            Intent::Controls => crate::preferences::open_controls(cx),
            Intent::About => crate::about::open(cx),
            Intent::Documentation => cx.open_url("https://github.com/lumirth/hachistep#readme"),
            Intent::Report => cx.open_url("https://github.com/lumirth/hachistep/issues/new"),
        }
        cx.notify();
    }

    /// A PNG of the screen at the size Settings asks for.
    fn screenshot(&self, cx: &App) -> anyhow::Result<Vec<u8>> {
        let scale = if cx.global::<Desktop>().preferences.screenshot_native {
            1
        } else {
            self.shown_scale.get()
        };
        lcd::screenshot(
            &self.presentation.pixels,
            self.presentation.contrast,
            self.metadata.options.raw,
            self.palette(cx),
            scale,
        )
    }
    fn copy_screen(&mut self, cx: &mut Context<Self>) {
        if !self.presentation.ready {
            return;
        }
        match self.screenshot(cx) {
            Ok(bytes) => {
                cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
                    ImageFormat::Png,
                    bytes,
                )));
                self.notify("Copied the screen".into(), false, cx);
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }
    /// Reopen the document as last saved. An autosaved document has no
    /// earlier save to return to.
    fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = self.presentation.document.clone() else {
            return;
        };
        if cx.global::<Desktop>().preferences.autosave {
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Revert \"{}\" to the last saved version?", self.filename()),
            Some("Your current changes will be lost."),
            &["Revert", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            let _ = view.update(cx, |view, cx| {
                view.release();
                if !view.presentation.paused {
                    view.player.send(Command::Pause);
                }
                let source = Source::Document(document.clone());
                view.start_open(source, None, Some(document), None, false, cx);
            });
        })
        .detach();
    }

    /// Give the window the size this walker's window last had. Its
    /// position stays: a window takes a walker's place only when it opens
    /// for that walker.
    fn restore_size(&mut self, window: &mut Window, cx: &App) {
        let Some([_, _, width, height]) = cx
            .global::<Desktop>()
            .preferences
            .walker_bounds(&self.metadata.id)
        else {
            return;
        };
        let WindowBounds::Windowed(bounds) = window.window_bounds() else {
            return;
        };
        let viewport = window.viewport_size();
        let status = if self.status {
            theme::status_height(window.rem_size())
        } else {
            px(0.)
        };
        let target = size(
            px(width) - (bounds.size.width - viewport.width),
            px(height) + status - (bounds.size.height - viewport.height),
        );
        if target != viewport {
            self.pending_layout = Some((self.status, self.margin, target));
            window.resize(target);
        }
    }

    fn layout(&mut self, status: bool, margin: u16, window: &mut Window) {
        if window.is_fullscreen() {
            self.status = status;
            self.margin = margin;
            self.pending_layout = None;
            return;
        }
        let (previous_status, previous_margin, mut target) =
            self.pending_layout
                .unwrap_or((self.status, self.margin, window.viewport_size()));
        let delta = px((f32::from(margin) - f32::from(previous_margin)) * 2.);
        target.width += delta;
        target.height += delta + theme::player_chrome(window.rem_size(), status)
            - theme::player_chrome(window.rem_size(), previous_status);
        self.pending_layout = Some((status, margin, target));
        window.resize(target);
    }

    fn fit(&self, window: &mut Window, preset: Option<u8>) {
        if window.is_fullscreen() {
            return;
        }
        let dpi = window.scale_factor();
        let chrome = theme::player_chrome(window.rem_size(), self.status);
        let mut available = window.viewport_size();
        let margin = px(f32::from(self.margin) * 2.);
        available.width -= margin;
        available.height -= chrome + margin;
        let physical = preset.map_or_else(
            || lcd::scale(available, dpi),
            |scale| (f32::from(scale) * dpi).round().max(1.),
        );
        let mut target = lcd::dimensions(physical, dpi);
        target.width += margin;
        target.height += chrome + margin;
        window.resize(target);
    }

    pub fn choose(&mut self, operation: FileCommand, window: &mut Window, cx: &mut Context<Self>) {
        self.release();
        let open = matches!(
            operation,
            FileCommand::Firmware
                | FileCommand::ChangeFirmware
                | FileCommand::Open
                | FileCommand::LoadState
        );
        let directory = self
            .presentation
            .document
            .as_ref()
            .and_then(|p| p.parent())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
        cx.spawn_in(window, async move |view, cx| {
            let receiver = if open {
                let prompt = match operation {
                    FileCommand::Firmware => "Open Firmware",
                    FileCommand::ChangeFirmware => "Change Firmware",
                    FileCommand::Open => "Open",
                    _ => "Load State",
                };
                let receiver = cx.update(|_, cx| {
                    cx.prompt_for_paths(PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: false,
                        prompt: Some(prompt.into()),
                    })
                });
                match receiver {
                    Ok(receiver) => receiver.await.map(|result| {
                        result.map(|paths| paths.and_then(|paths| paths.into_iter().next()))
                    }),
                    Err(_) => return,
                }
            } else {
                let name = match operation {
                    FileCommand::SaveAs => "walker.hachi",
                    FileCommand::ExportEeprom => "walker.bin",
                    FileCommand::SaveState => "walker.pwstate",
                    FileCommand::ExportWithoutFirmware => "walker without firmware.hachi",
                    FileCommand::Screenshot => "screen.png",
                    _ => unreachable!(),
                };
                let receiver = cx.update(|_, cx| cx.prompt_for_new_path(&directory, Some(name)));
                match receiver {
                    Ok(receiver) => receiver.await,
                    Err(_) => return,
                }
            };
            let _ = cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    match receiver {
                        Ok(Ok(Some(path))) => view.selected(operation, path, window, cx),
                        Ok(Err(error)) => view.error = Some(error.to_string()),
                        _ if view.closing.pending() => view.cancel_close(cx),
                        _ => (),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }
    pub(crate) fn selected(
        &mut self,
        operation: FileCommand,
        path: PathBuf,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match operation {
            FileCommand::ChangeFirmware => {
                if !path.is_file() {
                    self.choose(FileCommand::ChangeFirmware, _window, cx);
                    return;
                }
                if let Err(error) = crate::firmware::validate(&path) {
                    self.error = Some(error.to_string());
                    return;
                }
                cx.global_mut::<Desktop>()
                    .preferences
                    .remember_firmware(path.clone());
                crate::save_preferences(cx);
                if self.presentation.ready {
                    self.confirm_reload(path, _window, cx);
                } else {
                    self.firmware = Some(path.clone());
                    self.firmware_stamp = crate::firmware::stamp(&path);
                }
            }
            FileCommand::Firmware => {
                if !path.is_file() {
                    self.choose(FileCommand::Firmware, _window, cx);
                    return;
                }
                if let Err(error) = crate::firmware::validate(&path) {
                    self.error = Some(error.to_string());
                    return;
                }
                cx.global_mut::<Desktop>()
                    .preferences
                    .remember_firmware(path.clone());
                if cx
                    .global::<Desktop>()
                    .preferences
                    .default_firmware
                    .is_none()
                {
                    if let Ok(default) = crate::firmware::Firmware::from_path(path.clone()) {
                        cx.global_mut::<Desktop>().preferences.default_firmware = Some(default);
                    }
                }
                crate::save_preferences(cx);
                if !self.presentation.ready {
                    self.firmware = Some(path.clone());
                    self.firmware_stamp = crate::firmware::stamp(&path);
                }
                if let Some(source) = self.after_firmware.take() {
                    self.open(source, Some(path), cx);
                } else if self.presentation.ready {
                    crate::new_window(cx, Some(crate::Launch::Firmware(path)));
                }
            }
            FileCommand::Open => self.open_file(path, _window, cx),
            FileCommand::SaveAs => self.player.send(Command::Save(Some(path))),
            FileCommand::ExportEeprom => self.player.send(Command::ExportEeprom(path)),
            FileCommand::SaveState => self.player.send(Command::Export(Export {
                path,
                flash: self.state_flash,
                metadata: None,
            })),
            FileCommand::ExportWithoutFirmware => {
                let mut metadata = self.metadata.clone();
                metadata.renew_id();
                self.player.send(Command::Export(Export {
                    path,
                    flash: false,
                    metadata: Some(metadata.bytes()),
                }))
            }
            FileCommand::LoadState => self.player.send(Command::LoadState(path)),
            FileCommand::Screenshot => match self.screenshot(cx) {
                Ok(bytes) => self.player.send(Command::WriteFile { path, bytes }),
                Err(error) => self.error = Some(error.to_string()),
            },
        }
        cx.notify();
    }
    fn key(&mut self, key: &str, pressed: bool, window: &Window, cx: &App) {
        if !self.focus.is_focused(window) || !window.is_window_active() {
            return;
        }
        let keys = &cx.global::<Desktop>().preferences.keys;
        if key == keys[0] {
            self.buttons.left = pressed;
        }
        if key == keys[1] {
            self.buttons.center = pressed;
        }
        if key == keys[2] {
            self.buttons.right = pressed;
        }
        if key == cx.global::<Desktop>().preferences.turbo_key
            && !self.presentation.is_connection_active()
        {
            self.player.send(Command::Turbo(pressed));
        }
        if key == cx.global::<Desktop>().preferences.walk_key {
            if pressed && self.walk_held.is_none() {
                self.walk_held = Some(self.presentation.walking);
                self.player.send(Command::Walking(true));
            } else if !pressed {
                if let Some(walking) = self.walk_held.take() {
                    self.player.send(Command::Walking(walking));
                }
            }
        }
        self.player.send(Command::Buttons(self.buttons));
    }
    fn empty(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let preferences = &cx.global::<Desktop>().preferences;
        let firmware_name = self.firmware.as_deref().map(settings::filename);
        let recent = preferences.recent_documents.clone();
        let compact = window.viewport_size().height < window.rem_size() * 18.;
        let short = self.pending.is_some() || recent.is_empty() || compact;
        let footer = firmware_name
            .clone()
            .filter(|_| self.pending.is_none())
            .map(|name| {
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .px_4()
                    .py_2()
                    .gap_2()
                    .justify_center()
                    .items_center()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(format!("Firmware: {name}")),
                    )
                    .child(
                        Button::new("firmware")
                            .ghost()
                            .xsmall()
                            .label("Change…")
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.execute(Intent::OpenFirmware, window, cx)
                            })),
                    )
            });
        let launcher = v_flex()
            .id("launcher")
            .flex_1()
            .w_full()
            .items_center()
            .when(short, |launcher| launcher.justify_center())
            .min_h_0()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(32.))
                    .items_center()
                    .gap_3()
                    .p_5()
                    .child(
                        svg()
                            .path("wordmark.svg")
                            .w_48()
                            .h_10()
                            .text_color(cx.theme().primary),
                    )
                    .when(self.pending.is_some(), |root| root.child("Opening…"))
                    // Without firmware, choosing it is the one thing to do;
                    // a file that carries its own firmware still opens.
                    .when(self.pending.is_none() && firmware_name.is_none(), |root| {
                        root.child(
                            v_flex()
                                .mt_8()
                                .gap_3()
                                .items_center()
                                .child(
                                    Button::new("firmware")
                                        .primary()
                                        .px_6()
                                        .label("Choose Firmware…")
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.execute(Intent::OpenFirmware, window, cx)
                                        })),
                                )
                                // The info icon hangs outside the centering, so
                                // Open File… lines up under Choose Firmware….
                                .child({
                                    const ABOUT: &str = "Opens .hachi, .pwstate, or EEPROM \
                                        files. If a file includes firmware, you don't need to \
                                        choose one first.";
                                    div()
                                        .relative()
                                        .child(Button::new("open").label("Open File…").on_click(
                                            cx.listener(|view, _, window, cx| {
                                                view.execute(Intent::Open, window, cx)
                                            }),
                                        ))
                                        .child(
                                            h_flex()
                                                .absolute()
                                                .left_full()
                                                .top_0()
                                                .bottom_0()
                                                .ml_2()
                                                .items_center()
                                                .child(
                                                    component::popover::Popover::new("open-info")
                                                        .anchor(Anchor::TopCenter)
                                                        .trigger(
                                                            Button::new("open-info-button")
                                                                .ghost()
                                                                .xsmall()
                                                                .icon(
                                                                    gpui_kit::assets::IconName::Info,
                                                                )
                                                                .text_color(
                                                                    cx.theme().muted_foreground,
                                                                )
                                                                .accessibility_label(ABOUT),
                                                        )
                                                        .p_2()
                                                        .child(
                                                            div()
                                                                .w(px(264.))
                                                                .text_xs()
                                                                .child(ABOUT),
                                                        ),
                                                ),
                                        )
                                }),
                        )
                    })
                    .when(self.pending.is_none() && firmware_name.is_some(), |root| {
                        root.child(
                            h_flex()
                                .mt_5()
                                .gap_3()
                                .justify_center()
                                .child(
                                    Button::new("new")
                                        .primary()
                                        .w_40()
                                        .label("New Pokéwalker")
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.execute(Intent::NewWalker, window, cx)
                                        })),
                                )
                                .child(Button::new("open").w_40().label("Open…").on_click(
                                    cx.listener(|view, _, window, cx| {
                                        view.execute(Intent::Open, window, cx)
                                    }),
                                )),
                        )
                        .when(recent.is_empty() && !compact, |root| {
                            root.child(
                                div()
                                    .mt_4()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("Drop a .hachi, .pwstate, or EEPROM file here."),
                            )
                        })
                        .when(!recent.is_empty() && !compact, |root| {
                            root.child(
                                v_flex()
                                    .gap_1()
                                    .w_full()
                                    .mt_2()
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(cx.theme().muted_foreground)
                                            .child("Recent"),
                                    )
                                    .children(recent.into_iter().take(5).enumerate().map(
                                        |(ix, path)| {
                                            let name = settings::filename(&path);
                                            let folder = path
                                                .parent()
                                                .map(|path| path.display().to_string())
                                                .unwrap_or_default();
                                            Button::new(("recent", ix))
                                                .accessibility_label(format!("Open {name}"))
                                                .tooltip(path.display().to_string())
                                                .ghost()
                                                .w_full()
                                                .h_auto()
                                                .py_2()
                                                .justify_start()
                                                .child(
                                                    v_flex()
                                                        .w_full()
                                                        .min_w_0()
                                                        .items_start()
                                                        .text_left()
                                                        .child(
                                                            div()
                                                                .w_full()
                                                                .whitespace_normal()
                                                                .child(name),
                                                        )
                                                        .child(
                                                            div()
                                                                .truncate()
                                                                .text_sm()
                                                                .text_color(
                                                                    cx.theme().muted_foreground,
                                                                )
                                                                .child(folder),
                                                        ),
                                                )
                                                .on_click(cx.listener(
                                                    move |view, _, window, cx| {
                                                        view.execute(
                                                            Intent::RecentDocument(path.clone()),
                                                            window,
                                                            cx,
                                                        )
                                                    },
                                                ))
                                        },
                                    )),
                            )
                        })
                    }),
            );
        v_flex()
            .size_full()
            .child(launcher)
            .children(footer)
            .into_any_element()
    }
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let loaded = self.presentation.ready;
        let content = if loaded {
            div()
                .size_full()
                .relative()
                .p(px(f32::from(self.margin)))
                .bg(rgb(self.palette(cx).panel))
                .child(lcd::display(
                    self.presentation.pixels.clone(),
                    self.presentation.contrast,
                    self.metadata.options.raw,
                    self.palette(cx),
                    Some(self.shown_scale.clone()),
                ))
                .when(self.presentation.paused, |root| {
                    let compact = window.viewport_size().width < window.rem_size() * 12.;
                    root.child(
                        div()
                            .absolute()
                            .inset_0()
                            .bg(rgb(self.palette(cx).panel))
                            .opacity(0.55),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                v_flex()
                                    .id("paused-overlay")
                                    .role(Role::Status)
                                    .aria_label("Emulation paused")
                                    .items_center()
                                    .gap_1()
                                    .rounded_md()
                                    .p_2()
                                    .bg(cx.theme().popover)
                                    .text_color(cx.theme().popover_foreground)
                                    .when(!compact, |overlay| {
                                        overlay.child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child("Paused"),
                                        )
                                    })
                                    .child(
                                        Button::new("resume-emulation")
                                            .xsmall()
                                            .icon(gpui_kit::assets::IconName::Play)
                                            .label("Resume")
                                            .accessibility_label("Resume emulation")
                                            .on_click(cx.listener(|view, _, window, cx| {
                                                view.execute(Intent::Pause, window, cx);
                                                view.focus.focus(window, cx);
                                            })),
                                    ),
                            ),
                    )
                })
                .into_any_element()
        } else {
            self.empty(window, cx)
        };
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .key_context("EmulatorCommands")
            .on_drop(cx.listener(|view, files: &ExternalPaths, _, cx| {
                let mut rest = Vec::new();
                for path in files.0.iter().cloned() {
                    if view.presentation.ready && crate::firmware::validate(&path).is_ok() {
                        view.reload_firmware(path, cx);
                    } else {
                        rest.push(path);
                    }
                }
                if !rest.is_empty() {
                    cx.defer(move |cx| crate::open_paths(rest, cx));
                }
            }))
            .on_action(cx.listener(|view, action: &Intent, window, cx| {
                view.execute(action.clone(), window, cx)
            }))
            .child(theme::title(
                if loaded {
                    self.filename()
                } else {
                    "hachistep".into()
                },
                window,
                cx,
            ))
            .when(!cfg!(target_os = "macos"), |root| {
                root.child(
                    div()
                        .h(theme::menu_height(window.rem_size()))
                        .flex_shrink_0()
                        .child(self.menu_bar.clone())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, _, _| view.release()),
                        ),
                )
            })
            .child(
                div()
                    .id("player")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .track_focus(&self.focus)
                    .key_context("Player")
                    .on_action(
                        cx.listener(|view, _: &component::input::Copy, _, cx| view.copy_screen(cx)),
                    )
                    .on_action(cx.listener(|view, _: &component::input::Undo, _, _| {
                        if view.presentation.undo.is_some() {
                            view.player.send(Command::Undo);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, window, cx| {
                            view.focus.focus(window, cx);
                            if view.presentation.ready {
                                view.wake_if_asleep(cx);
                            }
                        }),
                    )
                    .when(loaded, |display| {
                        display.on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|view, event: &MouseDownEvent, window, cx| {
                                view.release();
                                view.focus.focus(window, cx);
                                let items = view.menu(cx).context();
                                crate::macos::show_context_menu(items, event.position, window, cx);
                            }),
                        )
                    })
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                        if !event.is_held
                            && !event.keystroke.modifiers.platform
                            && !event.keystroke.modifiers.control
                            && !event.keystroke.modifiers.alt
                        {
                            view.key(&event.keystroke.key, true, window, cx);
                        }
                    }))
                    .on_key_up(cx.listener(|view, event: &KeyUpEvent, window, cx| {
                        view.key(&event.keystroke.key, false, window, cx)
                    }))
                    .child(content)
                    .when_some(self.notice.as_ref(), |root, (message, _, error, action)| {
                        root.child(
                            h_flex()
                                .id("screen-feedback")
                                .gap_3()
                                .role(Role::Status)
                                .aria_label(message.clone())
                                .absolute()
                                .left_2()
                                .max_w(window.viewport_size().width - window.rem_size())
                                .bottom_2()
                                .p_2()
                                .rounded_md()
                                .bg(cx.theme().popover)
                                .text_sm()
                                .text_color(if *error {
                                    cx.theme().danger
                                } else {
                                    cx.theme().popover_foreground
                                })
                                .child(message.clone())
                                .when_some(action.clone(), |notice, (label, intent)| {
                                    notice
                                        .child(
                                            Button::new("notice-action")
                                                .small()
                                                .label(label)
                                                .on_click(cx.listener(
                                                    move |view, _, window, cx| {
                                                        view.notice = None;
                                                        view.execute(intent.clone(), window, cx);
                                                    },
                                                )),
                                        )
                                        .child(
                                            Button::new("notice-close")
                                                .ghost()
                                                .xsmall()
                                                .icon(gpui_kit::assets::IconName::Close)
                                                .accessibility_label("Close")
                                                .on_click(cx.listener(|view, _, _, cx| {
                                                    view.notice = None;
                                                    cx.notify();
                                                })),
                                        )
                                }),
                        )
                    }),
            )
            .when(self.status, |root| {
                let frame = &self.presentation;
                let compact = window.viewport_size().width < window.rem_size() * 20.;
                let indicators = window.viewport_size().width >= window.rem_size() * 12.;
                let connection = frame
                    .peer
                    .and_then(|id| {
                        cx.global::<Desktop>()
                            .windows
                            .iter()
                            .filter_map(|w| w.view.upgrade())
                            .filter(|v| v.entity_id() != cx.entity_id())
                            .find_map(|view| {
                                let view = view.read(cx);
                                (view.player().id() == id)
                                    .then(|| format!("Linked · {}", view.filename()))
                            })
                    })
                    .unwrap_or_else(|| {
                        if frame.connection == hs_runtime::Connection::Disconnected {
                            String::new()
                        } else {
                            frame.connection_name()
                        }
                    });
                let percent = if frame.turbo {
                    frame.turbo_percent
                } else {
                    frame.speed_percent
                };
                let pause = if frame.paused { "Resume" } else { "Pause" };
                let numerals = FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]));
                root.child(
                    StatusBar::new()
                        .h(theme::status_height(window.rem_size()))
                        .flex_shrink_0()
                        .px_3()
                        .py_0()
                        .font_features(numerals)
                        .line_height(relative(1.25))
                        .when(loaded, |bar| {
                            bar.left(
                                status_button("status-pause")
                                    .icon(if frame.paused {
                                        gpui_kit::assets::IconName::Play
                                    } else {
                                        gpui_kit::assets::IconName::Pause
                                    })
                                    .accessibility_label(pause)
                                    .tooltip_with_action(pause, &Intent::Pause, None)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.execute(Intent::Pause, window, cx)
                                    })),
                            )
                            .when(!compact, |bar| {
                                bar.left(
                                    component::h_flex()
                                        .gap_1()
                                        .id("emulated-time")
                                        .role(Role::Label)
                                        .aria_label(format!(
                                            "Time since power-on {}",
                                            crate::tools::elapsed(frame.time.raw())
                                        ))
                                        .child(
                                            component::Icon::new(
                                                gpui_kit::assets::IconName::Clock3,
                                            )
                                            .xsmall(),
                                        )
                                        .child(crate::tools::elapsed(frame.time.raw()))
                                        .tooltip(|window, cx| {
                                            component::tooltip::Tooltip::new("Time since power-on")
                                                .build(window, cx)
                                        }),
                                )
                            })
                            .when(indicators && frame.walking, |bar| {
                                bar.right(
                                    status_button("status-walking")
                                        .icon(gpui_kit::assets::IconName::Footprints)
                                        .accessibility_label("Walking")
                                        .tooltip(format!("Walking · {}/min", frame.cadence))
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.execute(
                                                Intent::Tool(crate::tools::Kind::Motion),
                                                window,
                                                cx,
                                            )
                                        })),
                                )
                            })
                            .when(indicators && !connection.is_empty(), |bar| {
                                bar.right(
                                    status_button("status-connection")
                                        .icon(
                                            if matches!(
                                                frame.connection,
                                                hs_runtime::Connection::Error(_)
                                            ) {
                                                gpui_kit::assets::IconName::TriangleAlert
                                            } else if frame.peer.is_some() {
                                                gpui_kit::assets::IconName::Radio
                                            } else {
                                                gpui_kit::assets::IconName::Network
                                            },
                                        )
                                        .accessibility_label(connection.clone())
                                        .when(
                                            !compact
                                                && frame.connection
                                                    != hs_runtime::Connection::Connected
                                                && frame.peer.is_none(),
                                            |button| {
                                                button.label(match frame.connection {
                                                    hs_runtime::Connection::Error(_) => {
                                                        "IR error".into()
                                                    }
                                                    _ => frame.connection_name(),
                                                })
                                            },
                                        )
                                        .tooltip(connection)
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            let kind = crate::tools::Kind::Infrared;
                                            view.execute(Intent::Tool(kind), window, cx)
                                        })),
                                )
                            })
                            .right(
                                status_button("status-speed")
                                    .when(!compact, |button| {
                                        button
                                            .icon(gpui_kit::assets::IconName::Gauge)
                                            .dropdown_caret(true)
                                    })
                                    .label(format!("{percent}%"))
                                    .w(if compact { rems(3.5) } else { rems(5.) })
                                    .accessibility_label("Emulation speed")
                                    .tooltip(format!(
                                        "Speed {}%. Measured {:.0}%.",
                                        frame.speed_percent,
                                        frame.speed * 100.
                                    ))
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.release();
                                        view.focus.focus(window, cx);
                                        let compact =
                                            window.viewport_size().width < window.rem_size() * 20.;
                                        let at = point(
                                            window.viewport_size().width
                                                - window.rem_size()
                                                    * (if compact { 3.5 } else { 5. } + 0.75),
                                            window.viewport_size().height,
                                        );
                                        crate::macos::show_context_menu(
                                            view.menu(cx).speeds(),
                                            at,
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                        }),
                )
            })
    }
}
