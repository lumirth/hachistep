use crate::{
    commands::{self, Intent},
    settings::{self, Preferences},
    theme, Desktop,
};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants},
        h_flex,
        input::{InputEvent, InputState, NumberInput},
        kbd::Kbd,
        menu::{DropdownMenu, PopupMenuItem},
        radio::RadioGroup,
        switch::Switch,
        v_flex, ActiveTheme, Selectable, Sizable, ThemeStyled,
    },
    prelude::*,
    *,
};
use std::{cell::Cell, rc::Rc};

pub(crate) fn open(cx: &mut App) {
    cx.defer(|cx| open_section(None, cx));
}
pub(crate) fn open_controls(cx: &mut App) {
    cx.defer(|cx| open_section(Some(Section::Controls), cx));
}
fn open_section(section: Option<Section>, cx: &mut App) {
    if let Some((handle, view)) = cx.global::<Desktop>().preferences_window.clone() {
        if handle
            .update(cx, |_, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    if let Some(section) = section {
                        view.section = section;
                    }
                    view.cancel_binding(cx);
                });
                window.activate_window();
            })
            .is_ok()
        {
            return;
        }
    }
    let section = section.unwrap_or(
        [
            Section::Display,
            Section::Controls,
            Section::General,
            Section::Hotkeys,
        ][cx.global::<Desktop>().preferences.settings_page.min(3)],
    );
    // The window fits each page's content once it is laid out.
    let mut options = crate::options("Settings", 520., 400.);
    options.window_min_size = Some(size(px(500.), px(280.)));
    match gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| Settings::new(section, window, cx))
    }) {
        Ok((handle, view)) => {
            cx.global_mut::<Desktop>().preferences_window = Some((handle, view.downgrade()))
        }
        Err(error) => eprintln!("Could not open Settings: {error:#}"),
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Section {
    Display,
    Controls,
    General,
    Hotkeys,
}
impl Section {
    fn name(self) -> &'static str {
        match self {
            Self::Display => "Display",
            Self::Controls => "Controls",
            Self::General => "General",
            Self::Hotkeys => "Hotkeys",
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Capture {
    Button(usize),
    FastHold,
    WalkHold,
    Shortcut(usize),
    Gamepad(usize),
}
impl Capture {
    fn name(self) -> String {
        match self {
            Self::Button(ix) => ["Left", "Center", "Right"][ix].into(),
            Self::FastHold => "Fast-forward while held".into(),
            Self::WalkHold => "Walk while held".into(),
            Self::Shortcut(ix) => commands::shortcuts()[ix].label.into(),
            Self::Gamepad(ix) => format!("{} gamepad button", ["Left", "Center", "Right"][ix]),
        }
    }
    fn key(self, p: &Preferences) -> String {
        match self {
            Self::Button(ix) => p.keys[ix].clone(),
            Self::FastHold => p.turbo_key.clone(),
            Self::WalkHold => p.walk_key.clone(),
            Self::Shortcut(ix) => commands::shortcuts()[ix].key(p),
            Self::Gamepad(ix) => settings::GAMEPAD[p.gamepad[ix].min(settings::GAMEPAD.len() - 1)]
                .1
                .into(),
        }
    }
    fn set(self, p: &mut Preferences, key: String) {
        match self {
            Self::Button(ix) => p.keys[ix] = key,
            Self::FastHold => p.turbo_key = key,
            Self::WalkHold => p.walk_key = key,
            Self::Shortcut(ix) => {
                p.hotkeys.insert(commands::shortcuts()[ix].id.into(), key);
            }
            Self::Gamepad(_) => (),
        }
    }
    fn accepts(self, key: &str) -> bool {
        match self {
            Self::Shortcut(_) => true,
            Self::FastHold | Self::WalkHold if key.is_empty() => true,
            Self::Button(_) | Self::FastHold | Self::WalkHold => {
                Keystroke::parse_with_os(key, settings::operating_system())
                    .is_ok_and(|key| !key.modifiers.modified())
            }
            Self::Gamepad(_) => false,
        }
    }
}
struct Conflict {
    target: Capture,
    key: String,
    other: Capture,
}
pub(crate) struct Settings {
    section: Section,
    focus: FocusHandle,
    capture: Option<Capture>,
    conflict: Option<Conflict>,
    binding_focus: Option<FocusHandle>,
    feedback_focus: FocusHandle,
    error: Option<String>,
    margin: Entity<InputState>,
    firmware_error: Option<String>,
    /// Whether .hachi and .pwstate files open with this copy, where it can
    /// register itself; read once as the window opens.
    associated: Option<bool>,
    associate_error: Option<String>,
    target: Option<WeakEntity<crate::player::PlayerView>>,
    pad_sequence: u64,
    _subscriptions: Vec<Subscription>,
    /// The page content's height as last laid out, and the content height
    /// the window was last fitted to.
    content: Rc<Cell<Pixels>>,
    fitted: Rc<Cell<Pixels>>,
    _resize: Option<Task<()>>,
}
impl Settings {
    fn new(section: Section, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        focus.focus(window, cx);
        let release = cx.on_release(|_, cx| {
            cx.global_mut::<Desktop>().preferences_window = None;
            cx.refresh_windows();
        });
        let margin = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(cx.global::<Desktop>().preferences.lcd_margin.to_string())
                .min(0.)
                .max(128.)
                .step(1.)
        });
        let margin_sub =
            cx.subscribe_in(&margin, window, |view, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    if let Ok(value @ 0..=128) = input.read(cx).value().parse::<u16>() {
                        view.update(|p| p.lcd_margin = value, cx);
                    }
                }
            });
        let mut subscriptions = vec![release, margin_sub];
        let target = cx.global::<Desktop>().active_player.clone();
        subscriptions.push(cx.observe_window_activation(window, |view, window, cx| {
            view.cancel_binding(cx);
            if window.is_window_active() {
                view.target = cx.global::<Desktop>().active_player.clone();
                if let Some(target) = &view.target {
                    crate::player_menu(target, cx);
                }
            }
        }));
        let owner = cx.weak_entity();
        let id = window.window_handle().window_id();
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle().window_id() != id {
                return;
            }
            let _ = owner.update(cx, |view, cx| {
                if view
                    .capture
                    .is_some_and(|capture| !matches!(capture, Capture::Gamepad(_)))
                {
                    cx.stop_propagation();
                    view.capture_key(&event.keystroke, window, cx);
                } else if matches!(view.capture, Some(Capture::Gamepad(_)))
                    && event.keystroke.key == "tab"
                {
                    view.cancel_binding(cx);
                }
            });
        }));
        cx.spawn_in(window, async move |view, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(50))
                .await;
            if cx
                .update(|window, cx| {
                    view.update(cx, |view, cx| {
                        if window.is_window_active() {
                            view.capture_gamepad(cx);
                            if let Some(target) = &view.target {
                                crate::player_menu(target, cx);
                            }
                        }
                    })
                })
                .is_err()
            {
                break;
            }
        })
        .detach();
        Self {
            section,
            focus,
            capture: None,
            conflict: None,
            binding_focus: None,
            feedback_focus: cx.focus_handle(),
            error: None,
            margin,
            firmware_error: None,
            associated: crate::associations::available().then(crate::associations::registered),
            associate_error: None,
            target,
            pad_sequence: 0,
            _subscriptions: subscriptions,
            content: Rc::default(),
            fitted: Rc::default(),
            _resize: None,
        }
    }
    fn update(&mut self, change: impl FnOnce(&mut Preferences), cx: &mut Context<Self>) {
        change(&mut cx.global_mut::<Desktop>().preferences);
        crate::save_preferences(cx);
        cx.refresh_windows();
        cx.notify();
    }
    fn apply_gamepad(&self, cx: &App) {
        let mapping = cx
            .global::<Desktop>()
            .preferences
            .gamepad
            .map(|ix| settings::GAMEPAD[ix.min(settings::GAMEPAD.len() - 1)].0);
        cx.global::<Desktop>().runtime.gamepad_mapping(mapping);
    }
    fn capture_gamepad(&mut self, cx: &mut Context<Self>) {
        let Some(Capture::Gamepad(ix)) = self.capture else {
            return;
        };
        let Some((sequence, button)) = cx
            .global::<Desktop>()
            .runtime
            .gamepad_press()
            .filter(|(sequence, _)| *sequence != self.pad_sequence)
        else {
            return;
        };
        self.pad_sequence = sequence;
        if let Some(choice) = settings::GAMEPAD
            .iter()
            .position(|(value, _)| *value == button)
        {
            self.update(
                |p| {
                    let old = p.gamepad[ix];
                    if let Some(other) = p.gamepad.iter().enumerate().find_map(|(other, value)| {
                        (other != ix && *value == choice).then_some(other)
                    }) {
                        p.gamepad[other] = old;
                    }
                    p.gamepad[ix] = choice;
                },
                cx,
            );
            self.apply_gamepad(cx);
            self.capture = None;
            self.binding_focus = None;
            self.error = None;
        } else {
            self.error = Some("Press a face button, shoulder button, or D-pad direction.".into());
        }
        cx.notify();
    }
    fn changed_keys(&mut self, cx: &mut Context<Self>) {
        commands::bind(cx);
        let players: Vec<_> = cx
            .global::<Desktop>()
            .windows
            .iter()
            .filter_map(|w| w.view.upgrade())
            .collect();
        for player in players {
            player.update(cx, |view, cx| {
                view.release();
                view.install_menu(cx);
            });
        }
        crate::save_preferences(cx);
        cx.notify();
    }
    fn captures() -> Vec<Capture> {
        [
            Capture::Button(0),
            Capture::Button(1),
            Capture::Button(2),
            Capture::FastHold,
            Capture::WalkHold,
        ]
        .into_iter()
        .chain((0..commands::shortcuts().len()).map(Capture::Shortcut))
        .collect()
    }
    fn capture_key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.capture else {
            return;
        };
        if key.key == "escape" {
            self.cancel_binding(cx);
            return;
        }
        if matches!(
            key.key.as_str(),
            "shift" | "control" | "alt" | "command" | "super" | "fn"
        ) {
            return;
        }
        let fixed = commands::fixed_bindings(cx)
            .iter()
            .any(|binding| binding.match_keystrokes(std::slice::from_ref(key)) == Some(false));
        let key = if key.key == "backspace" {
            String::new()
        } else {
            key.unparse(settings::operating_system())
        };
        if fixed || !target.accepts(&key) {
            self.error = Some(
                if fixed {
                    "That shortcut is reserved for a menu command."
                } else {
                    "Press a single key without modifiers."
                }
                .into(),
            );
            cx.notify();
            return;
        }
        self.capture = None;
        self.error = None;
        let p = &cx.global::<Desktop>().preferences;
        if let Some(other) = Self::captures().into_iter().find(|other| {
            *other != target
                && !key.is_empty()
                && Keystroke::parse_with_os(&other.key(p), settings::operating_system()).ok()
                    == Keystroke::parse_with_os(&key, settings::operating_system()).ok()
        }) {
            self.conflict = Some(Conflict { target, key, other });
            self.feedback_focus.focus(window, cx);
            cx.notify();
            return;
        }
        self.binding_focus = None;
        self.update(|p| target.set(p, key), cx);
        self.changed_keys(cx);
    }
    fn binding_target(&self) -> Option<Capture> {
        self.capture
            .or_else(|| self.conflict.as_ref().map(|conflict| conflict.target))
    }
    fn cancel_binding(&mut self, cx: &mut Context<Self>) {
        self.capture = None;
        self.conflict = None;
        self.binding_focus = None;
        self.error = None;
        cx.notify();
    }
    fn swap_binding(&mut self, cx: &mut Context<Self>) {
        if let Some(conflict) = self.conflict.take() {
            let old = conflict.target.key(&cx.global::<Desktop>().preferences);
            self.update(
                |p| {
                    conflict.target.set(p, conflict.key);
                    conflict.other.set(p, old);
                },
                cx,
            );
            self.cancel_binding(cx);
            self.changed_keys(cx);
        }
    }
    fn key_button(
        &self,
        target: Capture,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = ElementId::from(SharedString::from(format!("binding-{}", target.name())));
        let focus = window
            .use_keyed_state((id.clone(), "focus"), cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        let active = self.binding_target() == Some(target);
        let recording = self.capture == Some(target);
        let feedback = active && (self.error.is_some() || self.conflict.is_some());
        let binding = target.key(&cx.global::<Desktop>().preferences);
        let button = Button::new(id.clone())
            .small()
            .w_40()
            .role(None)
            .tab_stop(false)
            .selected(active)
            .map(|button| {
                if recording {
                    button.label(if matches!(target, Capture::Gamepad(_)) {
                        "Press a button…"
                    } else {
                        "Press a key…"
                    })
                } else if matches!(target, Capture::Gamepad(_)) || binding.is_empty() {
                    button.label(if binding.is_empty() {
                        "None".into()
                    } else {
                        binding
                    })
                } else {
                    button.child(
                        Kbd::new(
                            Keystroke::parse_with_os(&binding, settings::operating_system())
                                .unwrap_or_default(),
                        )
                        .appearance(false),
                    )
                }
            })
            .when(recording, |button| button.tooltip("Cancel recording"));
        let trigger = gpui_kit::base::Button::new((id.clone(), "control"))
            .track_focus(&focus)
            .accessibility_label(if recording {
                format!("Cancel recording {} binding", target.name())
            } else {
                format!("Change {} binding", target.name())
            })
            .relative()
            .rounded(cx.theme().radius)
            .when(focus.is_focused(window), |button| {
                button.focus_ring_style(window, cx)
            })
            .child(button)
            .on_click(cx.listener({
                let focus = focus.clone();
                move |view, _, window, cx| {
                    if active {
                        if view.binding_target() == Some(target) {
                            view.cancel_binding(cx);
                        }
                    } else {
                        view.capture = Some(target);
                        view.conflict = None;
                        view.error = None;
                        view.binding_focus = Some(focus.clone());
                        view.pad_sequence = cx
                            .global::<Desktop>()
                            .runtime
                            .gamepad_press()
                            .map(|(sequence, _)| sequence)
                            .unwrap_or(0);
                        cx.notify();
                    }
                    focus.focus(window, cx);
                }
            }))
            .when(active && !feedback, |button| {
                button.on_mouse_down_out(cx.listener(move |view, _, _, cx| {
                    if view.binding_target() == Some(target) {
                        view.cancel_binding(cx);
                    }
                }))
            });
        let popup = gpui_kit::base::Popup::new((id, "feedback"), trigger)
            .anchor(Anchor::BottomRight)
            .offset(px(4.));
        if !feedback {
            return popup;
        }
        let trigger_bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let conflict_message = self.conflict.as_ref().map(|conflict| {
            format!(
                "{} is already used by {}.",
                settings::key_name(&conflict.key),
                conflict.other.name()
            )
        });
        let content = v_flex()
            .id("binding-feedback")
            .track_focus(&self.feedback_focus)
            .occlude()
            .w_64()
            .gap_2()
            .p_3()
            .text_sm()
            .popover_style(cx)
            .tab_group()
            .on_mouse_down_out(cx.listener({
                let trigger_bounds = trigger_bounds.clone();
                move |view, event: &MouseDownEvent, _, cx| {
                    if view.binding_target() == Some(target)
                        && !trigger_bounds.get().contains(&event.position)
                    {
                        view.cancel_binding(cx);
                    }
                }
            }))
            .when_some(self.error.clone(), |panel, error| {
                panel.child(
                    div()
                        .id("binding-error")
                        .role(Role::Alert)
                        .aria_label(error.clone())
                        .text_color(cx.theme().danger)
                        .child(error),
                )
            })
            .when_some(conflict_message, |panel, message| {
                panel
                    .role(Role::Dialog)
                    .aria_label(message.clone())
                    .child(message)
            })
            .when_some(self.conflict.as_ref(), |panel, conflict| {
                let old = conflict.target.key(&cx.global::<Desktop>().preferences);
                panel.child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("cancel-binding")
                                .small()
                                .ghost()
                                .label("Cancel")
                                .on_click(cx.listener({
                                    let focus = focus.clone();
                                    move |view, _, window, cx| {
                                        view.cancel_binding(cx);
                                        focus.focus(window, cx);
                                    }
                                })),
                        )
                        .when(conflict.other.accepts(&old), |actions| {
                            actions.child(
                                Button::new("swap-bindings")
                                    .small()
                                    .primary()
                                    .label("Swap")
                                    .on_click(cx.listener({
                                        let focus = focus.clone();
                                        move |view, _, window, cx| {
                                            view.swap_binding(cx);
                                            focus.focus(window, cx);
                                        }
                                    })),
                            )
                        }),
                )
            });
        popup
            .on_position(move |_, bounds| trigger_bounds.set(bounds))
            .content(content)
    }
    fn controls(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_4()
                    .child(div().w_16())
                    .child(crate::theme::settings_heading("Keyboard", cx).w_40())
                    .child(crate::theme::settings_heading("Gamepad", cx).w_40()),
            )
            .children(
                ["Left", "Center", "Right"]
                    .into_iter()
                    .enumerate()
                    .map(|(ix, name)| {
                        h_flex()
                            .gap_4()
                            .child(div().w_16().child(name))
                            .child(self.key_button(Capture::Button(ix), window, cx))
                            .child(self.key_button(Capture::Gamepad(ix), window, cx))
                    }),
            )
            .into_any_element()
    }
    fn hotkeys(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let shortcuts = commands::shortcuts();
        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(crate::theme::settings_heading("Held controls", cx))
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_3()
                            .child("Fast-forward while held")
                            .child(self.key_button(Capture::FastHold, window, cx)),
                    )
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_3()
                            .child("Walk while held")
                            .child(self.key_button(Capture::WalkHold, window, cx)),
                    ),
            )
            .children(["System", "States", "Screen"].map(|group| {
                v_flex()
                    .gap_1()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .pt_3()
                    .child(crate::theme::settings_heading(group, cx))
                    .children(
                        shortcuts
                            .iter()
                            .enumerate()
                            .filter(|(_, shortcut)| shortcut.group == group)
                            .map(|(ix, shortcut)| {
                                h_flex()
                                    .gap_3()
                                    .justify_between()
                                    .child(shortcut.label)
                                    .child(self.key_button(Capture::Shortcut(ix), window, cx))
                            }),
                    )
            }))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(if cfg!(target_os = "macos") {
                        "F1–F10 load save slots; Shift+F1–F10 save them. Press Delete while recording to clear."
                    } else {
                        "F1–F10 load save slots; Shift+F1–F10 save them. Press Backspace while recording to clear."
                    }),
            )
            .child(
                Button::new("restore-hotkeys")
                    .small()
                    .self_end()
                    .label("Restore All Bindings")
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.update(
                            |p| {
                                p.hotkeys.clear();
                                p.turbo_key = "space".into();
                                p.walk_key = "w".into();
                                let defaults = Preferences::default();
                                p.keys = defaults.keys;
                                p.gamepad = defaults.gamepad;
                            },
                            cx,
                        );
                        view.changed_keys(cx);
                        view.apply_gamepad(cx);
                    })),
            )
            .into_any_element()
    }
    fn choose_firmware(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |view, cx| {
            let Ok(receiver) = cx.update(|_, cx| {
                cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("Choose Firmware".into()),
                })
            }) else {
                return;
            };
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            if let Some(path) = paths.first() {
                let result = crate::firmware::Firmware::from_path(path.clone());
                let _ = view.update(cx, |view, cx| match result {
                    Ok(firmware) => {
                        view.firmware_error = None;
                        view.update(|p| p.default_firmware = Some(firmware), cx);
                    }
                    Err(error) => {
                        view.firmware_error = Some(error.to_string());
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
    fn general(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = &cx.global::<Desktop>().preferences;
        let owner = cx.weak_entity();
        v_flex()
            .gap_5()
            .child(
                v_flex()
                    .gap_3()
                    .child(crate::theme::settings_heading("Default firmware", cx))
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div().truncate().child(
                                            p.default_firmware
                                                .as_ref()
                                                .map(crate::firmware::Firmware::name)
                                                .unwrap_or_else(|| "None selected".into()),
                                        ),
                                    )
                                    .when_some(
                                        p.default_firmware
                                            .as_ref()
                                            .and_then(crate::firmware::Firmware::path),
                                        |col, path| {
                                            col.child(
                                                div()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(path.display().to_string()),
                                            )
                                        },
                                    ),
                            )
                            .child(
                                Button::new("default-firmware")
                                    .small()
                                    .label(if p.default_firmware.is_some() {
                                        "Change…"
                                    } else {
                                        "Choose…"
                                    })
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.choose_firmware(window, cx)
                                    })),
                            )
                            .when(p.default_firmware.is_some(), |row| {
                                row.child(
                                    Button::new("clear-firmware")
                                        .small()
                                        .label("Clear")
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.update(|p| p.default_firmware = None, cx)
                                        })),
                                )
                            }),
                    )
                    .when_some(self.firmware_error.clone(), |root, error| {
                        root.child(div().text_sm().text_color(cx.theme().danger).child(error))
                    }),
            )
            .child(component::separator::Separator::horizontal())
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        h_flex().justify_between().gap_4().child("Auto-save").child(
                            Switch::new("autosave")
                                .accessibility_label("Auto-save")
                                .checked(p.autosave)
                                .on_change(cx.listener(|view, enabled: &bool, _, cx| {
                                    view.update(|p| p.autosave = *enabled, cx);
                                    cx.global::<Desktop>().runtime.autosave(*enabled);
                                })),
                        ),
                    )
                    .when_some(self.associated, |root, associated| {
                        root.child(
                            h_flex()
                                .justify_between()
                                .gap_4()
                                .child("Open .hachi and .pwstate files with hachistep")
                                .child(
                                    Switch::new("associations")
                                        .accessibility_label(
                                            "Open .hachi and .pwstate files with hachistep",
                                        )
                                        .checked(associated)
                                        .on_change(cx.listener(|view, enabled: &bool, _, cx| {
                                            let result = if *enabled {
                                                crate::associations::register()
                                            } else {
                                                crate::associations::remove()
                                            };
                                            view.associate_error =
                                                result.err().map(|error| format!("{error:#}"));
                                            view.associated =
                                                Some(crate::associations::registered());
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .when_some(self.associate_error.clone(), |root, error| {
                        root.child(div().text_sm().text_color(cx.theme().danger).child(error))
                    })
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_4()
                            .child("Firmware in exported states")
                            .child({
                                use crate::settings::FirmwareInStates::*;
                                let choices = [Ask, Include, Exclude];
                                RadioGroup::horizontal("firmware-in-states")
                                    .flex_none()
                                    .children(["Ask", "Include", "Exclude"])
                                    .selected_index(
                                        choices.iter().position(|&c| c == p.firmware_in_states),
                                    )
                                    .on_change(cx.listener(move |view, value: &usize, _, cx| {
                                        view.update(|p| p.firmware_in_states = choices[*value], cx);
                                    }))
                            }),
                    )
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_4()
                            .child("Show when the clock is behind")
                            .child(
                                Switch::new("catch-up-notice")
                                    .accessibility_label("Show when the clock is behind")
                                    .checked(p.catch_up_notice)
                                    .on_change(cx.listener(|view, show: &bool, _, cx| {
                                        view.update(|p| p.catch_up_notice = *show, cx)
                                    })),
                            ),
                    ),
            )
            .child(component::separator::Separator::horizontal())
            .child(
                v_flex()
                    .gap_3()
                    .child(crate::theme::settings_heading("New Pokéwalkers", cx))
                    .child(self.speed_choice("default-speed", "Speed", p.speed, false, cx))
                    .child(self.speed_choice(
                        "turbo-speed",
                        "Fast-forward speed",
                        p.turbo,
                        true,
                        cx,
                    ))
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_4()
                            .child("Walking pace")
                            .child(
                                Button::new("default-pace")
                                    .small()
                                    .w_40()
                                    .label(format!("{} steps/min", p.cadence))
                                    .dropdown_menu(move |mut menu, _, _| {
                                        for pace in [80, 100, 120, 140, 160] {
                                            let owner = owner.clone();
                                            menu = menu.item(
                                                PopupMenuItem::new(format!("{pace} steps/min"))
                                                    .on_click(move |_, _, cx| {
                                                        let _ = owner.update(cx, |view, cx| {
                                                            view.update(|p| p.cadence = pace, cx)
                                                        });
                                                    }),
                                            );
                                        }
                                        menu
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_4()
                            .child("Start muted")
                            .child(
                                Switch::new("start-muted")
                                    .accessibility_label("Start new Pokéwalkers muted")
                                    .checked(p.mute)
                                    .on_change(cx.listener(|view, muted: &bool, _, cx| {
                                        view.update(|p| p.mute = *muted, cx)
                                    })),
                            ),
                    ),
            )
            .when_some(
                cx.global::<Desktop>()
                    .windows
                    .iter()
                    .filter_map(|window| window.view.upgrade())
                    .find_map(|view| view.read(cx).presentation().audio_error.clone()),
                |root, error| {
                    root.child(
                        v_flex()
                            .gap_2()
                            .child(div().text_sm().text_color(cx.theme().danger).child(error))
                            .child(
                                Button::new("retry-audio")
                                    .small()
                                    .label("Retry Audio")
                                    .on_click(|_, _, cx| {
                                        cx.global::<Desktop>().runtime.retry_audio()
                                    }),
                            ),
                    )
                },
            )
            .when(cx.global::<Desktop>().updater.is_some(), |root| {
                root.child(component::separator::Separator::horizontal())
                    .child(
                        v_flex()
                            .gap_3()
                            .child(crate::theme::settings_heading("Updates", cx))
                            .child(
                                h_flex()
                                    .justify_between()
                                    .gap_4()
                                    .child("Check automatically")
                                    .child(
                                        Switch::new("check-for-updates")
                                            .accessibility_label("Check for updates automatically")
                                            .checked(p.check_for_updates)
                                            .on_change(cx.listener(|view, check: &bool, _, cx| {
                                                view.update(|p| p.check_for_updates = *check, cx);
                                                crate::updates::configure(cx);
                                            })),
                                    ),
                            ),
                    )
            })
            .into_any_element()
    }
    fn display(&self, cx: &Context<Self>) -> AnyElement {
        let p = &cx.global::<Desktop>().preferences;
        let current_name = p
            .palettes
            .iter()
            .find(|saved| saved.id == p.palette_id)
            .map(|saved| saved.name.clone())
            .unwrap_or_else(|| "Custom".into());
        let current_colors = p.palette;
        let palettes = p.palettes.clone();
        let active_id = p.palette_id.clone();
        let owner = cx.weak_entity();
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .justify_between()
                    .gap_4()
                    .child("Appearance")
                    .child(
                        RadioGroup::horizontal("appearance")
                            .flex_none()
                            .children(["System", "Light", "Dark"])
                            .selected_index(Some(p.appearance))
                            .on_change(cx.listener(|view, value, _, cx| {
                                view.update(|p| p.appearance = *value, cx);
                                theme::apply(*value, cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .justify_between()
                    .gap_4()
                    .child("Screenshot size")
                    .child(
                        RadioGroup::horizontal("screenshot-size")
                            .flex_none()
                            .children(["As Shown", "96 × 64"])
                            .selected_index(Some(usize::from(p.screenshot_native)))
                            .on_change(cx.listener(|view, value: &usize, _, cx| {
                                view.update(|p| p.screenshot_native = *value == 1, cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .justify_between()
                    .gap_4()
                    .child("LCD margin")
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().w_24().child(NumberInput::new(&self.margin).small()))
                            .child(div().text_sm().child("px")),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_4()
                            .child("Wake screen automatically")
                            .child(
                                Switch::new("wake-on-interact")
                                    .accessibility_label("Wake screen automatically")
                                    .checked(p.wake_on_interact)
                                    .on_change(cx.listener(|view, wake: &bool, _, cx| {
                                        view.update(|p| p.wake_on_interact = *wake, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("When clicking the screen or changing palettes."),
                    ),
            )
            .child(component::separator::Separator::horizontal())
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child("Default palette")
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Button::new("default-palette-picker")
                                    .small()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .child(
                                                crate::palettes::swatches(current_colors)
                                                    .w_12()
                                                    .flex_shrink_0(),
                                            )
                                            .child(current_name),
                                    )
                                    .dropdown_menu(move |mut menu, _, _| {
                                        for saved in &palettes {
                                            let id = saved.id.clone();
                                            let owner = owner.clone();
                                            let checked = saved.id == active_id;
                                            menu = menu.item(
                                                PopupMenuItem::new(saved.name.clone())
                                                    .checked(checked)
                                                    .on_click(move |_, _, cx| {
                                                        let _ = owner.update(cx, |view, cx| {
                                                            view.update(
                                                                |p| p.select_palette(&id),
                                                                cx,
                                                            );
                                                            let players: Vec<_> = cx
                                                                .global::<Desktop>()
                                                                .windows
                                                                .iter()
                                                                .filter_map(|w| w.view.upgrade())
                                                                .collect();
                                                            for player in players {
                                                                player.update(cx, |p, cx| {
                                                                    if p.palette_override()
                                                                        .is_none()
                                                                    {
                                                                        p.wake_if_asleep(cx);
                                                                    }
                                                                    p.install_menu(cx);
                                                                });
                                                            }
                                                        });
                                                    }),
                                            );
                                        }
                                        menu
                                    }),
                            )
                            .child(
                                Button::new("customize-palettes")
                                    .small()
                                    .label("Customize…")
                                    .on_click(|_, _, cx| crate::palettes::open(cx)),
                            ),
                    ),
            )
            .into_any_element()
    }
    fn speed_choice(
        &self,
        id: &'static str,
        label: &'static str,
        value: u16,
        turbo: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let owner = cx.weak_entity();
        h_flex()
            .justify_between()
            .gap_4()
            .child(label)
            .child(
                Button::new(id)
                    .small()
                    .w_40()
                    .label(format!("{value}%"))
                    .dropdown_menu(move |mut menu, _, _| {
                        for percent in [50, 75, 100, 150, 200, 400, 800] {
                            if turbo && percent < 100 {
                                continue;
                            }
                            let owner = owner.clone();
                            menu = menu.item(
                                PopupMenuItem::new(format!("{percent}%"))
                                    .checked(percent == value)
                                    .on_click(move |_, _, cx| {
                                        let _ = owner.update(cx, |view, cx| {
                                            view.update(
                                                |p| {
                                                    if turbo {
                                                        p.turbo = percent
                                                    } else {
                                                        p.speed = percent
                                                    }
                                                },
                                                cx,
                                            )
                                        });
                                    }),
                            );
                        }
                        menu
                    }),
            )
            .into_any_element()
    }
}
impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.section {
            Section::Display => self.display(cx),
            Section::Controls => self.controls(window, cx),
            Section::General => self.general(cx),
            Section::Hotkeys => self.hotkeys(window, cx),
        };
        let sections = [
            Section::General,
            Section::Display,
            Section::Controls,
            Section::Hotkeys,
        ];
        let (measured, fitted, settings) =
            (self.content.clone(), self.fitted.clone(), cx.weak_entity());
        let content = div()
            .on_children_prepainted(move |bounds, _, _| {
                if let Some(page) = bounds.first() {
                    measured.set(page.size.height);
                }
            })
            .child(v_flex().px_5().pt_3().pb_5().gap_3().child(content));
        let measured = self.content.clone();
        v_flex()
            .size_full()
            // Fit the window to the page whenever the page's height changes,
            // leaving a size the user chose alone otherwise.
            .on_children_prepainted(move |bounds, window, cx| {
                let (Some(pane), height) = (bounds.last(), measured.get()) else {
                    return;
                };
                if height == fitted.get() {
                    return;
                }
                fitted.set(height);
                let target = pane.top() - bounds[0].top() + height;
                let settings = settings.clone();
                window.defer(cx, move |window, cx| {
                    let _ = settings.update(cx, |view, cx| {
                        view._resize = crate::macos::resize_settings(window, target, cx);
                    });
                });
            })
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .track_focus(&self.focus)
            .key_context("EmulatorCommands")
            .on_action(cx.listener(|view, action: &Intent, window, cx| {
                if crate::system_action(action, window, cx) {
                    return;
                }
                match action {
                    Intent::Close => window.remove_window(),
                    Intent::Quit => crate::quit(cx),
                    Intent::Settings => (),
                    _ => {
                        if let Some(target) = &view.target {
                            crate::invoke_player(target, action.clone(), cx);
                        } else {
                            crate::application_action(action, cx);
                        }
                    }
                }
            }))
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && view.binding_target().is_some() {
                    let focus = view.binding_focus.clone();
                    view.cancel_binding(cx);
                    if let Some(focus) = focus {
                        focus.focus(window, cx);
                    }
                    cx.stop_propagation();
                }
            }))
            .child(
                gpui_kit::component::TitleBar::new()
                    .relative()
                    .when(cfg!(target_os = "macos"), |bar| bar.pl_0())
                    .bg(cx.theme().background)
                    .border_b_0()
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if window.is_window_active() {
                                cx.theme().foreground
                            } else {
                                cx.theme().muted_foreground
                            })
                            .child("Settings"),
                    ),
            )
            .child(
                h_flex()
                    .justify_center()
                    .gap_1()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .children(
                        sections
                            .into_iter()
                            .zip([
                                gpui_kit::assets::IconName::Settings,
                                gpui_kit::assets::IconName::Monitor,
                                gpui_kit::assets::IconName::Gamepad2,
                                gpui_kit::assets::IconName::Keyboard,
                            ])
                            .map(|(section, icon)| {
                                let selected = section == self.section;
                                Button::new(SharedString::from(format!(
                                    "settings-{}",
                                    section.name()
                                )))
                                .ghost()
                                .w_20()
                                .h_12()
                                .selected(selected)
                                .border_1()
                                .border_color(gpui_kit::transparent_black())
                                .when(selected, |button| {
                                    button.bg(cx.theme().muted).border_color(cx.theme().border)
                                })
                                .accessibility_label(section.name())
                                .child(
                                    v_flex()
                                        .items_center()
                                        .gap_1()
                                        .text_xs()
                                        .text_color(if selected {
                                            cx.theme().primary
                                        } else {
                                            cx.theme().muted_foreground
                                        })
                                        .child(component::Icon::new(icon).size_5())
                                        .child(section.name()),
                                )
                                .on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        view.section = section;
                                        view.cancel_binding(cx);
                                        view.update(
                                            |p| p.settings_page = view_section_index(section),
                                            cx,
                                        );
                                    },
                                ))
                            }),
                    ),
            )
            .child(
                div()
                    .id("settings-pane")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(content),
            )
    }
}
fn view_section_index(section: Section) -> usize {
    match section {
        Section::Display => 0,
        Section::Controls => 1,
        Section::General => 2,
        Section::Hotkeys => 3,
    }
}
