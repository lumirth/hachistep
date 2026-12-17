use crate::{
    commands::Intent,
    lcd::{self, Palette},
    player::PlayerView,
    settings::SavedPalette,
    theme, Desktop,
};
use anyhow::{bail, ensure, Context as _, Result};
use gpui_kit::{
    component::{
        button::{Button, ButtonVariants},
        dialog::DialogButtonProps,
        h_flex,
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        menu::{ContextMenuExt, DropdownMenu, PopupMenuItem},
        switch::Switch,
        tab::{Tab, TabBar},
        v_flex, ActiveTheme, Disableable, Selectable, Sizable, WindowExt,
    },
    prelude::*,
    *,
};
use std::{
    cell::Cell,
    fs::File,
    io::{Read, Write},
    path::Path,
    rc::Rc,
    sync::{Arc, OnceLock},
};

const MAX_PALETTE_FILE: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PalettePreview {
    pub target: Option<EntityId>,
    pub colors: Palette,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedPalette {
    pub name: Option<String>,
    pub colors: Palette,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    Default,
    Walker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragMode {
    None,
    Sv,
    Hue,
}

pub(crate) fn open(cx: &mut App) {
    cx.defer(open_window);
}

fn open_window(cx: &mut App) {
    if let Some((handle, view)) = cx.global::<Desktop>().palettes_window.clone() {
        if handle
            .update(cx, |_, window, cx| {
                let _ = view.update(cx, |view, cx| view.sync_target(window, cx));
                window.activate_window();
            })
            .is_ok()
        {
            return;
        }
    }
    let mut options = crate::options("Palettes", 620., 500.);
    options.window_min_size = Some(size(px(540.), px(475.)));
    match gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| PalettesWindow::new(window, cx))
    }) {
        Ok((handle, view)) => {
            cx.global_mut::<Desktop>().palettes_window = Some((handle, view.downgrade()));
        }
        Err(error) => eprintln!("Could not open Palettes: {error:#}"),
    }
}

pub(crate) fn swatches(palette: Palette) -> Div {
    h_flex()
        .h_3()
        .rounded_sm()
        .overflow_hidden()
        .children(palette.shades().map(|c| div().h_full().flex_1().bg(rgb(c))))
}

pub(crate) fn rgb_to_hsv(color: u32) -> (f32, f32, f32) {
    let r = ((color >> 16) & 0xff) as f32 / 255.;
    let g = ((color >> 8) & 0xff) as f32 / 255.;
    let b = (color & 0xff) as f32 / 255.;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let h = if delta <= 1e-6 {
        0.
    } else if (max - r).abs() <= 1e-6 {
        60. * (((g - b) / delta).rem_euclid(6.))
    } else if (max - g).abs() <= 1e-6 {
        60. * (((b - r) / delta) + 2.)
    } else {
        60. * (((r - g) / delta) + 4.)
    };
    let s = if max <= 1e-6 { 0. } else { delta / max };
    (h.rem_euclid(360.), s.clamp(0., 1.), max.clamp(0., 1.))
}

pub(crate) fn hsv_to_rgb(h: f32, s: f32, v: f32) -> u32 {
    let h = h.rem_euclid(360.);
    let s = s.clamp(0., 1.);
    let v = v.clamp(0., 1.);
    let c = v * s;
    let x = c * (1. - ((h / 60.) % 2. - 1.).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.) as u32 {
        0 => (c, x, 0.),
        1 => (x, c, 0.),
        2 => (0., c, x),
        3 => (0., x, c),
        4 => (x, 0., c),
        _ => (c, 0., x),
    };
    let ch = |u: f32| ((u + m) * 255.).round().clamp(0., 255.) as u32;
    (ch(r) << 16) | (ch(g) << 8) | ch(b)
}

pub(crate) fn parse_hex(value: &str) -> Option<u32> {
    let hex = value.trim().strip_prefix('#').unwrap_or(value.trim());
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

fn format_hex(value: u32) -> String {
    format!("#{:06X}", value & 0xff_ffff)
}

fn sample_pixels() -> Arc<[u8; 6144]> {
    static SAMPLE: OnceLock<Arc<[u8; 6144]>> = OnceLock::new();
    SAMPLE
        .get_or_init(|| {
            let mut px = [0u8; 6144];
            let shades = [0u8, 85, 170, 255];
            for y in 0..64 {
                for x in 0..96 {
                    let band = (x / 24).min(3);
                    let border = x == 0 || x == 95 || y == 0 || y == 63;
                    let value = if border {
                        255
                    } else if (16..48).contains(&y) && (x % 24 >= 4 && x % 24 < 20) {
                        let checker = ((x / 4) + (y / 4)) % 2 == 0;
                        if checker {
                            shades[(band + 2) % 4]
                        } else {
                            shades[band]
                        }
                    } else {
                        shades[band]
                    };
                    px[y * 96 + x] = value;
                }
            }
            Arc::new(px)
        })
        .clone()
}

fn parse_hex_field(value: &str) -> Result<u32> {
    parse_hex(value).ok_or_else(|| anyhow::anyhow!("Use six hexadecimal digits for each color."))
}

pub(crate) fn parse_palette(text: &str) -> Result<ParsedPalette> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text).trim();
    let piped = text.contains('|');
    let fields: Vec<_> = if piped {
        text.split('|').map(str::trim).collect()
    } else {
        text.split_whitespace().collect()
    };
    let (name, color_fields): (Option<String>, &[&str]) = match fields.as_slice() {
        [name, _, _] | [name, _, _, _, _] if piped => {
            let name = (!name.is_empty()).then(|| (*name).to_owned());
            (name, &fields[1..])
        }
        [_, _] | [_, _, _, _] if !piped => (None, fields.as_slice()),
        _ => bail!("Not a valid palette format."),
    };
    let values: Vec<u32> = color_fields
        .iter()
        .map(|s| parse_hex_field(s))
        .collect::<Result<_>>()?;
    let colors = if values.len() == 2 {
        Palette {
            panel: values[0],
            ink: values[1],
            middle: None,
        }
    } else {
        Palette {
            panel: values[0],
            ink: values[3],
            middle: Some([values[1], values[2]]),
        }
    };
    Ok(ParsedPalette { name, colors })
}

pub(crate) fn parse_many(text: &str) -> Result<Vec<ParsedPalette>> {
    let mut palettes = Vec::new();
    for (line, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let trimmed = raw.trim();
        let comment = trimmed
            .strip_prefix('#')
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace));
        if trimmed.is_empty() || (comment && !trimmed.contains('|')) {
            continue;
        }
        match parse_palette(trimmed) {
            Ok(palette) => palettes.push(palette),
            Err(_) if comment => continue,
            Err(error) => return Err(error).with_context(|| format!("Line {}", line + 1)),
        }
    }
    ensure!(!palettes.is_empty(), "No palettes found.");
    Ok(palettes)
}

pub(crate) fn format_palette(name: &str, colors: Palette) -> String {
    let label = name.trim();
    let label = if label.is_empty() { "Custom" } else { label };
    if colors.middle.is_none() {
        format!("{label}|{:06X}|{:06X}", colors.panel, colors.ink)
    } else {
        let shades = colors.shades();
        format!(
            "{label}|{:06X}|{:06X}|{:06X}|{:06X}",
            shades[0], shades[1], shades[2], shades[3]
        )
    }
}

fn export(palette: &SavedPalette) -> String {
    format_palette(&palette.name, palette.colors)
}

fn export_filename(name: &str) -> String {
    let mut slug = String::new();
    let mut dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !slug.is_empty() {
            slug.push('-');
            dash = true;
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "palette.txt".into()
    } else {
        format!("{slug}.txt")
    }
}

fn read_palette_file(path: &Path) -> Result<String> {
    let mut bytes = Vec::new();
    File::open(path)
        .with_context(|| format!("Could not open {}", path.display()))?
        .take(MAX_PALETTE_FILE + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_PALETTE_FILE as usize,
        "Palette file is too large."
    );
    String::from_utf8(bytes).context("Palette file is not valid UTF-8.")
}

fn write_palette_file(path: &Path, contents: &str) -> Result<()> {
    let parent = path.parent().context("Choose a folder for the file.")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(contents.as_bytes())?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Status {
    Error(String),
    Notice(String),
}

pub(crate) struct PalettesWindow {
    focus: FocusHandle,
    target: Option<WeakEntity<PlayerView>>,
    scope: Scope,
    selected_id: Option<String>,
    creating: bool,
    draft: Palette,
    saved_middle: Option<[u32; 2]>,
    dirty: bool,
    selected_stop: usize,
    hsv: (f32, f32, f32),
    preview_raw: bool,
    name_input: Entity<InputState>,
    hex_input: Entity<InputState>,
    expected_name: String,
    expected_hex: String,
    dragging: DragMode,
    last_player_notify: Option<std::time::Instant>,
    sv_bounds: Rc<Cell<Bounds<Pixels>>>,
    hue_bounds: Rc<Cell<Bounds<Pixels>>>,
    status: Option<Status>,
    _subscriptions: Vec<Subscription>,
}

impl PalettesWindow {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        focus.focus(window, cx);
        let release = cx.on_release(|_, cx| {
            let desktop = cx.global_mut::<Desktop>();
            desktop.palettes_window = None;
            desktop.palette_preview = None;
            cx.refresh_windows();
        });
        let target = cx.global::<Desktop>().active_player.clone();
        let (scope, initial_id, preview_raw) = {
            let active = target.as_ref().and_then(WeakEntity::upgrade);
            let override_id = active
                .as_ref()
                .and_then(|v| v.read(cx).palette_override().map(str::to_owned));
            let raw = active.as_ref().is_some_and(|v| v.read(cx).raw_display());
            let prefs = &cx.global::<Desktop>().preferences;
            let file_palette = active
                .as_ref()
                .is_some_and(|v| v.read(cx).file_palette(cx).is_some());
            if let Some(id) = override_id.filter(|id| prefs.palette_named(id).is_some()) {
                (Scope::Walker, id, raw)
            } else if file_palette {
                (Scope::Walker, prefs.palette_id.clone(), raw)
            } else {
                (Scope::Default, prefs.palette_id.clone(), raw)
            }
        };
        let (initial_name, initial_palette) = {
            let prefs = &cx.global::<Desktop>().preferences;
            prefs
                .palette_named(&initial_id)
                .map(|p| (p.name.clone(), p.colors))
                .unwrap_or_else(|| ("Custom".into(), prefs.palette))
        };
        let initial_hsv = rgb_to_hsv(initial_palette.shades()[0]);
        let initial_hex = format_hex(initial_palette.shades()[0]);
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(initial_name.clone())
                .placeholder("Palette name")
        });
        let hex_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(initial_hex.clone())
                .placeholder("#RRGGBB")
        });
        let name_sub = cx.subscribe_in(
            &name_input,
            window,
            |view, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let current = input.read(cx).value();
                    if current.as_ref() != view.expected_name {
                        view.expected_name = current.to_string();
                        view.dirty = true;
                        view.status = None;
                        cx.notify();
                    }
                }
            },
        );
        let hex_sub = cx.subscribe_in(
            &hex_input,
            window,
            |view, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) && view.dragging == DragMode::None {
                    let current = input.read(cx).value();
                    if current.as_ref() != view.expected_hex {
                        view.expected_hex = current.to_string();
                        if let Some(color) = parse_hex(&current) {
                            view.apply_stop_color(color, cx);
                        }
                    }
                }
            },
        );
        let activated = cx.observe_window_activation(window, |view, window, cx| {
            if window.is_window_active() {
                view.sync_target(window, cx);
            } else if view.dragging != DragMode::None {
                view.finish_drag(None, None, window, cx);
            }
        });
        Self {
            focus,
            target,
            scope,
            selected_id: Some(initial_id),
            creating: false,
            draft: initial_palette,
            saved_middle: initial_palette.middle,
            dirty: false,
            selected_stop: 0,
            hsv: initial_hsv,
            preview_raw,
            name_input,
            hex_input,
            expected_name: initial_name,
            expected_hex: initial_hex,
            dragging: DragMode::None,
            last_player_notify: None,
            sv_bounds: Rc::new(Cell::new(Bounds::default())),
            hue_bounds: Rc::new(Cell::new(Bounds::default())),
            status: None,
            _subscriptions: vec![release, name_sub, hex_sub, activated],
        }
    }

    fn set_name_input(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        self.expected_name = value.clone();
        if self.name_input.read(cx).value().as_ref() != value {
            self.name_input
                .update(cx, |input, cx| input.set_value(value, window, cx));
        }
    }

    fn sync_hex_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let color = self.draft.shades()[self.selected_stop];
        let formatted = format_hex(color);
        self.expected_hex = formatted.clone();
        if self.hex_input.read(cx).value().as_ref() != formatted {
            self.hex_input
                .update(cx, |input, cx| input.set_value(formatted, window, cx));
        }
    }

    fn active_player(&self, cx: &App) -> Option<Entity<PlayerView>> {
        self.target
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .or_else(|| {
                cx.global::<Desktop>()
                    .active_player
                    .as_ref()
                    .and_then(WeakEntity::upgrade)
            })
            .filter(|view| view.read(cx).presentation().ready)
    }

    fn sync_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = cx.global::<Desktop>().active_player.clone();
        let changed =
            self.target.as_ref().map(|w| w.entity_id()) != next.as_ref().map(|w| w.entity_id());
        self.target = next;
        if let Some(player) = self.active_player(cx) {
            self.preview_raw = player.read(cx).raw_display();
            if !self.dirty && !self.creating {
                let prefs = &cx.global::<Desktop>().preferences;
                let override_id = player
                    .read(cx)
                    .palette_override()
                    .filter(|id| prefs.palette_named(id).is_some())
                    .map(str::to_owned);
                if changed {
                    if let Some(id) = override_id {
                        self.scope = Scope::Walker;
                        self.load_saved(&id, window, cx);
                    } else {
                        self.scope = Scope::Default;
                        let default_id = prefs.palette_id.clone();
                        self.load_saved(&default_id, window, cx);
                    }
                } else {
                    let active_id = self.active_scope_palette_id(cx);
                    if self.selected_id.as_deref() != Some(active_id.as_str()) {
                        self.load_saved(&active_id, window, cx);
                    }
                }
            }
        } else if self.scope == Scope::Walker {
            self.scope = Scope::Default;
            if !self.dirty && !self.creating {
                let default_id = cx.global::<Desktop>().preferences.palette_id.clone();
                self.load_saved(&default_id, window, cx);
            }
        }
        if let Some(target) = &self.target {
            crate::player_menu(target, cx);
        }
        cx.notify();
    }

    fn active_scope_palette_id(&self, cx: &App) -> String {
        let prefs = &cx.global::<Desktop>().preferences;
        if self.scope == Scope::Walker {
            if let Some(player) = self.active_player(cx) {
                if player.read(cx).file_palette(cx).is_some() {
                    return String::new();
                }
                if let Some(id) = player.read(cx).palette_override() {
                    if prefs.palette_named(id).is_some() {
                        return id.to_owned();
                    }
                }
            }
        }
        prefs.palette_id.clone()
    }

    fn preview_target(&self, cx: &App) -> Option<EntityId> {
        match self.scope {
            Scope::Walker => self.active_player(cx).map(|p| p.entity_id()),
            Scope::Default => None,
        }
    }

    fn update_preview(&mut self, force_players: bool, cx: &mut App) {
        let target = self.preview_target(cx);
        let preview = (self.dirty || self.creating).then_some(PalettePreview {
            target,
            colors: self.draft,
        });
        cx.global_mut::<Desktop>().palette_preview = preview;
        let should_notify = force_players
            || self
                .last_player_notify
                .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(16));
        if !should_notify {
            return;
        }
        self.last_player_notify = Some(std::time::Instant::now());
        let players: Vec<_> = cx
            .global::<Desktop>()
            .windows
            .iter()
            .filter_map(|w| w.view.upgrade())
            .filter(|view| match target {
                Some(id) => view.entity_id() == id,
                None => view.read(cx).palette_override().is_none(),
            })
            .collect();
        for player in players {
            player.update(cx, |_, cx| cx.notify());
        }
    }

    fn wake_target(&self, cx: &mut App) {
        if let Some(player) = self.active_player(cx) {
            let should_wake = match self.scope {
                Scope::Walker => true,
                Scope::Default => player.read(cx).palette_override().is_none(),
            };
            if should_wake {
                player.update(cx, |view, cx| view.wake_if_asleep(cx));
            }
        }
    }

    fn load_saved(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(saved) = cx
            .global::<Desktop>()
            .preferences
            .palette_named(id)
            .cloned()
        else {
            return;
        };
        self.selected_id = Some(saved.id);
        self.creating = false;
        self.draft = saved.colors;
        self.saved_middle = saved.colors.middle;
        self.dirty = false;
        self.status = None;
        if self.draft.middle.is_none() && (self.selected_stop == 1 || self.selected_stop == 2) {
            self.selected_stop = 0;
        }
        self.hsv = rgb_to_hsv(self.draft.shades()[self.selected_stop]);
        self.set_name_input(saved.name, window, cx);
        self.sync_hex_input(window, cx);
        cx.global_mut::<Desktop>().palette_preview = None;
        cx.refresh_windows();
        cx.notify();
    }

    pub(crate) fn select_palette(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.load_saved(id, window, cx);
        match self.scope {
            Scope::Default => {
                cx.global_mut::<Desktop>().preferences.select_palette(id);
                self.broadcast_preferences(cx);
            }
            Scope::Walker => {
                if let Some(player) = self.active_player(cx) {
                    player.update(cx, |view, cx| {
                        view.set_palette_override(Some(id.to_owned()), cx);
                    });
                }
            }
        }
        self.wake_target(cx);
    }

    fn step_selection(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<String> = cx
            .global::<Desktop>()
            .preferences
            .palettes
            .iter()
            .map(|p| p.id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        let current = self
            .selected_id
            .as_deref()
            .and_then(|id| ids.iter().position(|candidate| candidate == id))
            .unwrap_or(0) as isize;
        let next = (current + delta).clamp(0, ids.len() as isize - 1) as usize;
        if let Some(id) = ids.get(next).cloned() {
            self.select_palette(&id, window, cx);
        }
    }

    pub(crate) fn start_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prefs = &cx.global::<Desktop>().preferences;
        let mut name = "Custom".to_string();
        let mut suffix = 2;
        while prefs.palettes.iter().any(|p| p.name == name) {
            name = format!("Custom {suffix}");
            suffix += 1;
        }
        self.creating = true;
        self.dirty = true;
        self.status = None;
        self.set_name_input(name, window, cx);
        self.sync_hex_input(window, cx);
        self.update_preview(true, cx);
        self.wake_target(cx);
        cx.notify();
    }

    fn duplicate_palette(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((name, colors)) = cx
            .global::<Desktop>()
            .preferences
            .palette_named(id)
            .map(|p| (p.name.clone(), p.colors))
        else {
            return;
        };
        let base = format!("{name} Copy");
        let new_id = cx
            .global_mut::<Desktop>()
            .preferences
            .add_palette(base, colors);
        self.broadcast_preferences(cx);
        self.select_palette(&new_id, window, cx);
    }

    fn duplicate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let base_name = self.name_input.read(cx).value().trim().to_string();
        let base = if base_name.is_empty() {
            "Custom".to_string()
        } else {
            format!("{base_name} Copy")
        };
        let id = cx
            .global_mut::<Desktop>()
            .preferences
            .add_palette(base, self.draft);
        self.broadcast_preferences(cx);
        self.select_palette(&id, window, cx);
    }

    fn set_stop(&mut self, stop: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_stop = stop.min(3);
        let color = self.draft.shades()[self.selected_stop];
        self.hsv = rgb_to_hsv(color);
        self.sync_hex_input(window, cx);
        cx.notify();
    }

    fn apply_stop_color(&mut self, color: u32, cx: &mut Context<Self>) {
        self.draft = self.draft.with_color(self.selected_stop, color);
        if self.draft.middle.is_some() {
            self.saved_middle = self.draft.middle;
        }
        self.hsv = rgb_to_hsv(color);
        self.dirty = true;
        self.status = None;
        self.update_preview(true, cx);
        self.wake_target(cx);
        cx.notify();
    }

    fn apply_hsv(
        &mut self,
        h: f32,
        s: f32,
        v: f32,
        sync_hex: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hsv = (h.rem_euclid(360.), s.clamp(0., 1.), v.clamp(0., 1.));
        let color = hsv_to_rgb(self.hsv.0, self.hsv.1, self.hsv.2);
        let prev = self.draft.shades()[self.selected_stop];
        self.draft = self.draft.with_color(self.selected_stop, color);
        if self.draft.middle.is_some() {
            self.saved_middle = self.draft.middle;
        }
        self.dirty = true;
        self.status = None;
        if sync_hex {
            self.sync_hex_input(window, cx);
        }
        if color != prev {
            self.update_preview(sync_hex, cx);
        }
        cx.notify();
    }

    fn finish_drag(
        &mut self,
        position: Option<Point<Pixels>>,
        bounds: Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dragging != DragMode::None {
            if let Some(pos) = position {
                self.update_drag(pos, bounds, window, cx);
            }
            self.dragging = DragMode::None;
            self.sync_hex_input(window, cx);
            self.update_preview(true, cx);
            cx.notify();
        }
    }

    fn update_drag(
        &mut self,
        position: Point<Pixels>,
        explicit_bounds: Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.dragging {
            DragMode::None => {}
            DragMode::Sv => {
                let bounds = explicit_bounds.unwrap_or_else(|| self.sv_bounds.get());
                if bounds.size.width > px(0.) && bounds.size.height > px(0.) {
                    let s = (f32::from(position.x - bounds.origin.x)
                        / f32::from(bounds.size.width))
                    .clamp(0., 1.);
                    let v = (1.
                        - f32::from(position.y - bounds.origin.y) / f32::from(bounds.size.height))
                    .clamp(0., 1.);
                    self.apply_hsv(self.hsv.0, s, v, false, window, cx);
                }
            }
            DragMode::Hue => {
                let bounds = explicit_bounds.unwrap_or_else(|| self.hue_bounds.get());
                if bounds.size.width > px(0.) {
                    let frac = (f32::from(position.x - bounds.origin.x)
                        / f32::from(bounds.size.width))
                    .clamp(0., 0.9999);
                    self.apply_hsv(frac * 360., self.hsv.1, self.hsv.2, false, window, cx);
                }
            }
        }
    }

    pub(crate) fn save_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let name = self.name_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.status = Some(Status::Error("Enter a palette name.".into()));
            cx.notify();
            return false;
        }
        let prefs = &mut cx.global_mut::<Desktop>().preferences;
        let same_name = !self.creating
            && prefs
                .palettes
                .iter()
                .any(|saved| self.selected_id.as_ref() == Some(&saved.id) && saved.name == name);
        if !same_name && prefs.palettes.iter().any(|saved| saved.name == name) {
            self.status = Some(Status::Error(
                "A palette with this name already exists.".into(),
            ));
            cx.notify();
            return false;
        }
        let id = if self.creating {
            prefs.add_palette(name, self.draft)
        } else if let Some(id) = self.selected_id.clone() {
            if let Some(saved) = prefs.palettes.iter_mut().find(|p| p.id == id) {
                saved.name = name;
                saved.colors = self.draft;
            }
            id
        } else {
            prefs.add_palette(name, self.draft)
        };
        if self.scope == Scope::Default {
            prefs.select_palette(&id);
        }
        self.creating = false;
        self.dirty = false;
        self.status = None;
        self.selected_id = Some(id.clone());
        cx.global_mut::<Desktop>().palette_preview = None;
        if self.scope == Scope::Walker {
            if let Some(player) = self.active_player(cx) {
                player.update(cx, |view, cx| {
                    view.set_palette_override(Some(id.clone()), cx);
                });
            }
        }
        self.broadcast_preferences(cx);
        self.load_saved(&id, window, cx);
        true
    }

    pub(crate) fn revert_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fallback = self
            .selected_id
            .clone()
            .unwrap_or_else(|| self.active_scope_palette_id(cx));
        self.load_saved(&fallback, window, cx);
    }

    fn reset_builtin(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if cx
            .global_mut::<Desktop>()
            .preferences
            .reset_builtin_palette(id)
        {
            self.broadcast_preferences(cx);
            if self.selected_id.as_deref() == Some(id) {
                self.load_saved(id, window, cx);
            }
        }
    }

    fn apply_draft_palette(
        &mut self,
        palette: ParsedPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(name) = palette.name {
            self.set_name_input(name, window, cx);
        }
        self.draft = palette.colors;
        if palette.colors.middle.is_some() {
            self.saved_middle = palette.colors.middle;
        } else if self.selected_stop == 1 || self.selected_stop == 2 {
            self.selected_stop = 0;
        }
        self.hsv = rgb_to_hsv(self.draft.shades()[self.selected_stop]);
        self.dirty = true;
        self.status = None;
        self.sync_hex_input(window, cx);
        self.update_preview(true, cx);
        self.wake_target(cx);
        cx.notify();
    }

    fn copy_current(&self, cx: &App) {
        let name = self.name_input.read(cx).value();
        cx.write_to_clipboard(ClipboardItem::new_string(format_palette(&name, self.draft)));
    }

    fn paste_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            self.status = Some(Status::Error(
                "Clipboard does not contain a palette.".into(),
            ));
            cx.notify();
            return;
        };
        let parsed = parse_palette(&text).or_else(|first_err| match parse_many(&text) {
            Ok(mut many) if many.len() == 1 => Ok(many.remove(0)),
            _ => Err(first_err),
        });
        match parsed {
            Ok(palette) => self.apply_draft_palette(palette, window, cx),
            Err(error) => {
                self.status = Some(Status::Error(error.to_string()));
                cx.notify();
            }
        }
    }

    fn prune_stale_overrides(&self, cx: &mut App) {
        let players: Vec<_> = cx
            .global::<Desktop>()
            .windows
            .iter()
            .filter_map(|w| w.view.upgrade())
            .collect();
        for player in players {
            let stale = player.read(cx).palette_override().is_some_and(|id| {
                cx.global::<Desktop>()
                    .preferences
                    .palette_named(id)
                    .is_none()
            });
            if stale {
                player.update(cx, |p, cx| p.set_palette_override(None, cx));
            }
        }
    }

    fn deduplicate_records(records: Vec<ParsedPalette>) -> Vec<(String, Palette)> {
        let mut out: Vec<(String, Palette)> = Vec::with_capacity(records.len());
        for record in records {
            let name = record.name.unwrap_or_else(|| "Imported".into());
            let shades = record.colors.shades();
            if !out.iter().any(|(n, c)| *n == name && c.shades() == shades) {
                out.push((name, record.colors));
            }
        }
        out
    }

    pub(crate) fn apply_imported(
        &mut self,
        records: Vec<ParsedPalette>,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let named = Self::deduplicate_records(records);
        self.apply_imported_named(named, replace, window, cx);
    }

    fn apply_imported_named(
        &mut self,
        named: Vec<(String, Palette)>,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if named.is_empty() {
            return;
        }
        if replace {
            let first = cx
                .global_mut::<Desktop>()
                .preferences
                .replace_palettes(named);
            self.prune_stale_overrides(cx);
            if let Some(id) = first {
                self.broadcast_preferences(cx);
                self.select_palette(&id, window, cx);
            }
            return;
        }
        let result = cx
            .global_mut::<Desktop>()
            .preferences
            .add_palettes_dedup(named);
        if result.added > 0 {
            self.broadcast_preferences(cx);
        }
        if let Some(id) = result.select_id {
            self.select_palette(&id, window, cx);
        }
        self.status = if result.added == 0 {
            Some(Status::Notice(if result.skipped == 1 {
                "Already saved.".into()
            } else {
                "All palettes are already saved.".into()
            }))
        } else if result.skipped > 0 {
            Some(Status::Notice(if result.skipped == 1 {
                "Skipped 1 duplicate palette.".into()
            } else {
                format!("Skipped {} duplicate palettes.", result.skipped)
            }))
        } else {
            None
        };
        cx.notify();
    }

    fn import_file(&self, into_current: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |view, cx| {
            let Ok(receiver) = cx.update(|_, cx| {
                cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some(
                        if into_current {
                            "Import Palette"
                        } else {
                            "Import Palettes"
                        }
                        .into(),
                    ),
                })
            }) else {
                return;
            };
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let filename = crate::settings::filename(&path);
            let read_result = cx
                .background_executor()
                .spawn(async move {
                    let text = read_palette_file(&path)?;
                    parse_many(&text)
                })
                .await;
            let mut records = match read_result {
                Ok(records) => records,
                Err(error) => {
                    let _ = view.update(cx, |view, cx| {
                        view.status = Some(Status::Error(format!("{error:#}")));
                        cx.notify();
                    });
                    return;
                }
            };
            if into_current && records.len() == 1 {
                let single = records.remove(0);
                let _ = view.update_in(cx, |view, window, cx| {
                    view.apply_draft_palette(single, window, cx);
                });
                return;
            }
            let named = Self::deduplicate_records(records);
            let (existing_dupes, same_library) = cx
                .update(|_, cx| {
                    let prefs = &cx.global::<Desktop>().preferences;
                    let dupes = named
                        .iter()
                        .filter(|(n, c)| prefs.find_exact_palette(n, *c).is_some())
                        .count();
                    let same = dupes == named.len()
                        && prefs.palettes.len() == named.len()
                        && prefs
                            .palettes
                            .iter()
                            .zip(&named)
                            .all(|(s, (n, c))| s.name == *n && s.colors.shades() == c.shades());
                    (dupes, same)
                })
                .unwrap_or((0, false));
            let new_count = named.len() - existing_dupes;
            let saved = if named.len() == 1 {
                format!("\"{}\" is already saved.", named[0].0)
            } else {
                format!(
                    "All {} palettes in \"{filename}\" are already saved.",
                    named.len()
                )
            };
            if same_library {
                if let Ok(answer) = cx.update(|window, cx| {
                    window.prompt(PromptLevel::Info, &saved, None, &["OK"], cx)
                }) {
                    let _ = answer.await;
                }
                return;
            }
            if new_count == 0 {
                let Ok(answer) = cx.update(|window, cx| {
                    window.prompt(
                        PromptLevel::Info,
                        &saved,
                        None,
                        &["Cancel", "Replace All"],
                        cx,
                    )
                }) else {
                    return;
                };
                if answer.await == Ok(1) {
                    let _ = view.update_in(cx, |view, window, cx| {
                        view.apply_imported_named(named, true, window, cx);
                    });
                }
                return;
            }
            let title = if named.len() == 1 {
                format!("Import \"{}\" from \"{filename}\"?", named[0].0)
            } else {
                format!("Import {} palettes from \"{filename}\"?", named.len())
            };
            let detail = match existing_dupes {
                0 => None,
                1 => Some("1 duplicate will be skipped if added.".to_owned()),
                n => Some(format!("{n} duplicates will be skipped if added.")),
            };
            let Ok(answer) = cx.update(|window, cx| {
                window.prompt(
                    PromptLevel::Info,
                    &title,
                    detail.as_deref(),
                    &["Add", "Replace All", "Cancel"],
                    cx,
                )
            }) else {
                return;
            };
            let choice = answer.await.unwrap_or(2);
            if choice == 0 || choice == 1 {
                let _ = view.update_in(cx, |view, window, cx| {
                    view.apply_imported_named(named, choice == 1, window, cx);
                });
            }
        })
        .detach();
    }

    fn import_text(&self, window: &mut Window, cx: &mut Context<Self>) {
        let initial = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .filter(|text| parse_many(text).is_ok())
            .unwrap_or_default();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .default_value(initial)
                .auto_grow(3, 8)
                .placeholder("Name|FFFFFF|AAAAAA|555555|000000")
        });
        let error = Rc::new(std::cell::RefCell::new(None::<String>));
        let owner = cx.weak_entity();
        window.open_dialog(cx, move |dialog, window, cx| {
            let field_add = input.clone();
            let field_replace = input.clone();
            let owner_add = owner.clone();
            let owner_replace = owner.clone();
            let fail_add = error.clone();
            let fail_replace = error.clone();
            dialog
                .title("Import Palette Text")
                .width(window.rem_size() * 28.)
                .child(
                    v_flex()
                        .gap_2()
                        .child(Textarea::new(&input).aria_label("Palette records"))
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("One palette per line."),
                        )
                        .when_some(error.borrow().clone(), |col, error| {
                            col.child(div().text_xs().text_color(cx.theme().danger).child(error))
                        }),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("import-cancel")
                                .small()
                                .ghost()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("import-replace")
                                .small()
                                .label("Replace All")
                                .on_click(move |_, window, cx| {
                                    match parse_many(&field_replace.read(cx).value()) {
                                        Ok(records) => {
                                            window.close_dialog(cx);
                                            let _ = owner_replace.update(cx, |view, cx| {
                                                view.apply_imported(records, true, window, cx);
                                            });
                                        }
                                        Err(err) => {
                                            *fail_replace.borrow_mut() = Some(format!("{err:#}"));
                                            cx.refresh_windows();
                                        }
                                    }
                                }),
                        )
                        .child(
                            Button::new("import-add")
                                .small()
                                .primary()
                                .label("Add")
                                .on_click(move |_, window, cx| {
                                    match parse_many(&field_add.read(cx).value()) {
                                        Ok(records) => {
                                            window.close_dialog(cx);
                                            let _ = owner_add.update(cx, |view, cx| {
                                                view.apply_imported(records, false, window, cx);
                                            });
                                        }
                                        Err(err) => {
                                            *fail_add.borrow_mut() = Some(format!("{err:#}"));
                                            cx.refresh_windows();
                                        }
                                    }
                                }),
                        ),
                )
        });
    }

    fn export_text_file(
        &self,
        default_name: String,
        contents: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let directory = directories::UserDirs::new()
            .map(|d| d.home_dir().to_owned())
            .unwrap_or_default();
        cx.spawn_in(window, async move |view, cx| {
            let Ok(receiver) =
                cx.update(|_, cx| cx.prompt_for_new_path(&directory, Some(&default_name)))
            else {
                return;
            };
            let Ok(Ok(Some(path))) = receiver.await else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { write_palette_file(&path, &contents) })
                .await;
            if let Err(error) = result {
                let _ = view.update(cx, |view, cx| {
                    view.status = Some(Status::Error(format!("{error:#}")));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn export_current(&self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name_input.read(cx).value().to_string();
        let mut text = format_palette(&name, self.draft);
        text.push('\n');
        self.export_text_file(export_filename(&name), text, window, cx);
    }

    fn export_saved(&self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(saved) = cx
            .global::<Desktop>()
            .preferences
            .palette_named(id)
            .cloned()
        else {
            return;
        };
        let mut text = export(&saved);
        text.push('\n');
        self.export_text_file(export_filename(&saved.name), text, window, cx);
    }

    fn export_all(&self, window: &mut Window, cx: &mut Context<Self>) {
        let mut text = cx
            .global::<Desktop>()
            .preferences
            .palettes
            .iter()
            .map(export)
            .collect::<Vec<_>>()
            .join("\n");
        text.push('\n');
        self.export_text_file("palettes.txt".to_owned(), text, window, cx);
    }

    fn reset_all_palettes(&self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            "Reset all palettes to defaults?",
            Some("Custom palettes will be removed."),
            &["Cancel", "Reset All"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if answer.await == Ok(1) {
                let _ = view.update_in(cx, |view, window, cx| {
                    let id = cx.global_mut::<Desktop>().preferences.reset_all_palettes();
                    view.prune_stale_overrides(cx);
                    view.broadcast_preferences(cx);
                    view.load_saved(&id, window, cx);
                });
            }
        })
        .detach();
    }

    fn delete_palette(&self, target_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let prefs = &cx.global::<Desktop>().preferences;
        if prefs.palettes.len() <= 1 {
            return;
        }
        let Some(saved) = prefs.palette_named(target_id).cloned() else {
            return;
        };
        let owner = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let owner = owner.clone();
            let saved = saved.clone();
            dialog
                .title(format!("Delete \"{}\"?", saved.name))
                .confirm()
                .button_props(DialogButtonProps::default().ok_text("Delete"))
                .on_ok(move |_, window, cx| {
                    let _ = owner.update(cx, |view, cx| {
                        let prefs = &mut cx.global_mut::<Desktop>().preferences;
                        if prefs.palettes.len() <= 1 {
                            return;
                        }
                        let pos = prefs.palettes.iter().position(|p| p.id == saved.id);
                        prefs.palettes.retain(|p| p.id != saved.id);
                        let fallback = prefs.palettes
                            [pos.unwrap_or(0).min(prefs.palettes.len() - 1)]
                        .id
                        .clone();
                        if prefs.palette_id == saved.id {
                            prefs.select_palette(&fallback);
                        }
                        view.prune_stale_overrides(cx);
                        view.broadcast_preferences(cx);
                        if view.selected_id.as_deref() == Some(saved.id.as_str()) {
                            view.load_saved(&fallback, window, cx);
                        } else {
                            cx.notify();
                        }
                    });
                    true
                })
        });
    }

    fn delete_selected(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target_id) = self.selected_id.clone() {
            self.delete_palette(&target_id, window, cx);
        }
    }

    fn broadcast_preferences(&self, cx: &mut App) {
        crate::save_preferences(cx);
        let players: Vec<_> = cx
            .global::<Desktop>()
            .windows
            .iter()
            .filter_map(|w| w.view.upgrade())
            .collect();
        for player in players {
            player.update(cx, |view, cx| view.install_menu(cx));
        }
        cx.refresh_windows();
    }

    fn render_sv_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (hue, sat, val) = self.hsv;
        let pure_hue = hsv_to_rgb(hue, 1., 1.);
        let bounds_cell = self.sv_bounds.clone();
        let owner = cx.weak_entity();
        div()
            .id("palette-sv-picker")
            .relative()
            .w_full()
            .h(px(116.))
            .cursor_crosshair()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    view.focus.focus(window, cx);
                    view.dragging = DragMode::Sv;
                    view.wake_target(cx);
                    view.update_drag(event.position, None, window, cx);
                }),
            )
            .child(
                canvas(
                    move |bounds, _, _| bounds_cell.set(bounds),
                    move |bounds, _, window, _| {
                        let radii = Corners::all(px(6.));
                        window.paint_quad(PaintQuad {
                            bounds,
                            corner_radii: radii,
                            background: linear_gradient(
                                90.,
                                linear_color_stop(rgb(0xffffff), 0.),
                                linear_color_stop(rgb(pure_hue), 1.),
                            )
                            .color_space(ColorSpace::Srgb),
                            border_widths: Edges::default(),
                            border_color: transparent_black(),
                            border_style: BorderStyle::Solid,
                        });
                        window.paint_quad(PaintQuad {
                            bounds,
                            corner_radii: radii,
                            background: linear_gradient(
                                180.,
                                linear_color_stop(rgba(0x00000000), 0.),
                                linear_color_stop(rgb(0x000000), 1.),
                            )
                            .color_space(ColorSpace::Srgb),
                            border_widths: Edges::all(px(1.)),
                            border_color: rgba(0x80808066).into(),
                            border_style: BorderStyle::Solid,
                        });
                        let rx = bounds.origin.x + bounds.size.width * sat;
                        let ry = bounds.origin.y + bounds.size.height * (1. - val);
                        let outer =
                            Bounds::new(point(rx - px(6.), ry - px(6.)), size(px(12.), px(12.)));
                        let inner =
                            Bounds::new(point(rx - px(4.5), ry - px(4.5)), size(px(9.), px(9.)));
                        window.paint_quad(PaintQuad {
                            bounds: outer,
                            corner_radii: Corners::all(px(6.)),
                            background: transparent_black().into(),
                            border_widths: Edges::all(px(2.)),
                            border_color: rgb(0x000000).into(),
                            border_style: BorderStyle::Solid,
                        });
                        window.paint_quad(PaintQuad {
                            bounds: inner,
                            corner_radii: Corners::all(px(4.5)),
                            background: transparent_black().into(),
                            border_widths: Edges::all(px(1.5)),
                            border_color: rgb(0xffffff).into(),
                            border_style: BorderStyle::Solid,
                        });
                        let move_owner = owner.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if !phase.capture() {
                                return;
                            }
                            let _ = move_owner.update(cx, |view, cx| {
                                if view.dragging == DragMode::Sv {
                                    cx.stop_propagation();
                                    if event.pressed_button == Some(MouseButton::Left) {
                                        view.update_drag(event.position, Some(bounds), window, cx);
                                    }
                                }
                            });
                        });
                        let up_owner = owner.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if !phase.capture() || event.button != MouseButton::Left {
                                return;
                            }
                            let _ = up_owner.update(cx, |view, cx| {
                                if view.dragging == DragMode::Sv {
                                    cx.stop_propagation();
                                    view.finish_drag(
                                        Some(event.position),
                                        Some(bounds),
                                        window,
                                        cx,
                                    );
                                }
                            });
                        });
                    },
                )
                .size_full(),
            )
    }

    fn render_hue_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (hue, _, _) = self.hsv;
        let bounds_cell = self.hue_bounds.clone();
        let owner = cx.weak_entity();
        div()
            .id("palette-hue-bar")
            .relative()
            .w_full()
            .h(px(16.))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    view.focus.focus(window, cx);
                    view.dragging = DragMode::Hue;
                    view.wake_target(cx);
                    view.update_drag(event.position, None, window, cx);
                }),
            )
            .child(
                canvas(
                    move |bounds, _, _| bounds_cell.set(bounds),
                    move |bounds, _, window, _| {
                        const STOPS: [u32; 7] = [
                            0xff0000, 0xffff00, 0x00ff00, 0x00ffff, 0x0000ff, 0xff00ff, 0xff0000,
                        ];
                        let seg_w = f32::from(bounds.size.width) / 6.;
                        for i in 0..6 {
                            let x0 = f32::from(bounds.origin.x) + i as f32 * seg_w;
                            let x1 = if i == 5 {
                                f32::from(bounds.origin.x + bounds.size.width)
                            } else {
                                x0 + seg_w + 0.5
                            };
                            let radii = Corners {
                                top_left: if i == 0 { px(4.) } else { px(0.) },
                                bottom_left: if i == 0 { px(4.) } else { px(0.) },
                                top_right: if i == 5 { px(4.) } else { px(0.) },
                                bottom_right: if i == 5 { px(4.) } else { px(0.) },
                            };
                            window.paint_quad(PaintQuad {
                                bounds: Bounds::new(
                                    point(px(x0), bounds.origin.y),
                                    size(px(x1 - x0), bounds.size.height),
                                ),
                                corner_radii: radii,
                                background: linear_gradient(
                                    90.,
                                    linear_color_stop(rgb(STOPS[i]), 0.),
                                    linear_color_stop(rgb(STOPS[i + 1]), 1.),
                                )
                                .color_space(ColorSpace::Srgb),
                                border_widths: Edges::default(),
                                border_color: transparent_black(),
                                border_style: BorderStyle::Solid,
                            });
                        }
                        window.paint_quad(PaintQuad {
                            bounds,
                            corner_radii: Corners::all(px(4.)),
                            background: transparent_black().into(),
                            border_widths: Edges::all(px(1.)),
                            border_color: rgba(0x80808066).into(),
                            border_style: BorderStyle::Solid,
                        });
                        let hx = bounds.origin.x + bounds.size.width * (hue / 360.).clamp(0., 1.);
                        let marker = Bounds::new(
                            point(hx - px(3.5), bounds.origin.y - px(2.)),
                            size(px(7.), bounds.size.height + px(4.)),
                        );
                        window.paint_quad(PaintQuad {
                            bounds: marker,
                            corner_radii: Corners::all(px(3.)),
                            background: rgb(0xffffff).into(),
                            border_widths: Edges::all(px(1.5)),
                            border_color: rgb(0x111111).into(),
                            border_style: BorderStyle::Solid,
                        });
                        let move_owner = owner.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if !phase.capture() {
                                return;
                            }
                            let _ = move_owner.update(cx, |view, cx| {
                                if view.dragging == DragMode::Hue {
                                    cx.stop_propagation();
                                    if event.pressed_button == Some(MouseButton::Left) {
                                        view.update_drag(event.position, Some(bounds), window, cx);
                                    }
                                }
                            });
                        });
                        let up_owner = owner.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if !phase.capture() || event.button != MouseButton::Left {
                                return;
                            }
                            let _ = up_owner.update(cx, |view, cx| {
                                if view.dragging == DragMode::Hue {
                                    cx.stop_propagation();
                                    view.finish_drag(
                                        Some(event.position),
                                        Some(bounds),
                                        window,
                                        cx,
                                    );
                                }
                            });
                        });
                    },
                )
                .size_full(),
            )
    }

    fn render_scope_bar(
        &self,
        walker_name: Option<String>,
        walker_has_override: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                TabBar::new("palette-scope")
                    .segmented()
                    .small()
                    .selected_index(usize::from(self.scope == Scope::Walker))
                    .child(Tab::new().label("Default"))
                    .child(
                        Tab::new()
                            .label(
                                walker_name
                                    .as_ref()
                                    .map(|n| format!("This Window ({n})"))
                                    .unwrap_or_else(|| "This Window".into()),
                            )
                            .disabled(walker_name.is_none()),
                    )
                    .on_click(cx.listener(|view, index: &usize, window, cx| {
                        let next = if *index == 1 && view.active_player(cx).is_some() {
                            Scope::Walker
                        } else {
                            Scope::Default
                        };
                        if view.scope != next {
                            view.scope = next;
                            let id = view.active_scope_palette_id(cx);
                            view.load_saved(&id, window, cx);
                        }
                    })),
            )
            .when(walker_has_override, |bar| {
                bar.child(
                    Button::new("follow-default-palette")
                        .xsmall()
                        .ghost()
                        .label("Follow Default")
                        .on_click(cx.listener(|view, _, window, cx| {
                            if let Some(player) = view.active_player(cx) {
                                player.update(cx, |p, cx| {
                                    p.set_palette_override(None, cx);
                                });
                            }
                            view.scope = Scope::Default;
                            let id = view.active_scope_palette_id(cx);
                            view.load_saved(&id, window, cx);
                        })),
                )
            })
    }

    fn render_list_pane(&self, active_id: String, cx: &mut Context<Self>) -> impl IntoElement {
        let prefs = &cx.global::<Desktop>().preferences;
        let palettes = prefs.palettes.clone();
        let can_delete_any = palettes.len() > 1;
        let can_restore = prefs.default_palettes_changed();
        let can_reset_all = prefs.any_palettes_customized();
        let owner = cx.weak_entity();
        let file_palette = (self.scope == Scope::Walker)
            .then(|| self.active_player(cx))
            .flatten()
            .and_then(|player| player.read(cx).file_palette(cx));

        v_flex()
            .w(px(210.))
            .h_full()
            .flex_shrink_0()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                v_flex()
                    .id("palette-browser-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .gap_0p5()
                    .children(file_palette.map(|(name, colors)| {
                        let add = owner.clone();
                        h_flex()
                            .w_full()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .items_center()
                            .child(swatches(colors).w_12().flex_shrink_0())
                            .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                            .child(component::Icon::new(gpui_kit::assets::IconName::Check).xsmall())
                            .child(
                                Button::new("file-palette-menu")
                                    .xsmall()
                                    .ghost()
                                    .label("⋯")
                                    .accessibility_label(format!("{name} actions"))
                                    .dropdown_menu_with_anchor(
                                        Anchor::TopRight,
                                        move |menu, _, _| {
                                            let add = add.clone();
                                            menu.item(
                                                PopupMenuItem::new("Add to Palettes").on_click(
                                                    move |_, _, cx| {
                                                        let _ = add.update(cx, |view, cx| {
                                                            if let Some(player) =
                                                                view.active_player(cx)
                                                            {
                                                                player.update(cx, |player, cx| {
                                                                    player.add_file_palette(cx)
                                                                });
                                                            }
                                                            cx.notify();
                                                        });
                                                    },
                                                ),
                                            )
                                        },
                                    ),
                            )
                    }))
                    .children(palettes.into_iter().map(|palette| {
                        let SavedPalette { id, name, colors } = palette;
                        let selected =
                            !self.creating && self.selected_id.as_deref() == Some(id.as_str());
                        let is_active = active_id == id;
                        let is_modified_builtin =
                            cx.global::<Desktop>().preferences.builtin_modified(&id);
                        let click_id = id.clone();
                        let row_owner = owner.clone();
                        let row_id = id.clone();
                        let row_record = format_palette(&name, colors);
                        div()
                            .id(SharedString::from(format!("pal-row-{id}")))
                            .w_full()
                            .context_menu(move |mut menu, _, _| {
                                let dup_owner = row_owner.clone();
                                let dup_id = row_id.clone();
                                let copy_text = row_record.clone();
                                let exp_owner = row_owner.clone();
                                let exp_id = row_id.clone();
                                let reset_owner = row_owner.clone();
                                let reset_id = row_id.clone();
                                let del_owner = row_owner.clone();
                                let del_id = row_id.clone();
                                menu = menu
                                    .item(PopupMenuItem::new("Copy").on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_text.clone(),
                                        ));
                                    }))
                                    .item(PopupMenuItem::new("Export…").on_click(
                                        move |_, window, cx| {
                                            let _ = exp_owner.update(cx, |view, cx| {
                                                view.export_saved(&exp_id, window, cx)
                                            });
                                        },
                                    ))
                                    .separator()
                                    .item(PopupMenuItem::new("Duplicate").on_click(
                                        move |_, window, cx| {
                                            let _ = dup_owner.update(cx, |view, cx| {
                                                view.duplicate_palette(&dup_id, window, cx)
                                            });
                                        },
                                    ));
                                if is_modified_builtin {
                                    menu =
                                        menu.item(PopupMenuItem::new("Reset to Default").on_click(
                                            move |_, window, cx| {
                                                let _ = reset_owner.update(cx, |view, cx| {
                                                    view.reset_builtin(&reset_id, window, cx)
                                                });
                                            },
                                        ));
                                }
                                menu.separator().item(
                                    PopupMenuItem::new("Delete…")
                                        .disabled(!can_delete_any)
                                        .on_click(move |_, window, cx| {
                                            let _ = del_owner.update(cx, |view, cx| {
                                                view.delete_palette(&del_id, window, cx)
                                            });
                                        }),
                                )
                            })
                            .child(
                                Button::new(SharedString::from(format!("pal-{id}")))
                                    .ghost()
                                    .small()
                                    .w_full()
                                    .justify_start()
                                    .selected(selected)
                                    .accessibility_label(name.clone())
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .gap_2()
                                            .items_center()
                                            .child(swatches(colors).w_12().flex_shrink_0())
                                            .child(div().flex_1().min_w_0().truncate().child(name))
                                            .when(is_active, |row| {
                                                row.child(
                                                    component::Icon::new(
                                                        gpui_kit::assets::IconName::Check,
                                                    )
                                                    .xsmall(),
                                                )
                                            }),
                                    )
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.select_palette(&click_id, window, cx);
                                    })),
                            )
                    })),
            )
            .child(
                h_flex()
                    .p_2()
                    .justify_between()
                    .items_center()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        Button::new("palette-new")
                            .xsmall()
                            .label("New")
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.start_new(window, cx);
                            })),
                    )
                    .child(
                        Button::new("palette-library-menu")
                            .xsmall()
                            .ghost()
                            .label("⋯")
                            .tooltip("Palette library")
                            .accessibility_label("Palette library actions")
                            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                                let import_file_owner = owner.clone();
                                let import_text_owner = owner.clone();
                                let export_all_owner = owner.clone();
                                let restore_owner = owner.clone();
                                let reset_all_owner = owner.clone();
                                menu.item(PopupMenuItem::new("Import from File…").on_click(
                                    move |_, window, cx| {
                                        let _ = import_file_owner.update(cx, |view, cx| {
                                            view.import_file(false, window, cx)
                                        });
                                    },
                                ))
                                .item(PopupMenuItem::new("Import Text…").on_click(
                                    move |_, window, cx| {
                                        let _ = import_text_owner
                                            .update(cx, |view, cx| view.import_text(window, cx));
                                    },
                                ))
                                .separator()
                                .item(PopupMenuItem::new("Export All…").on_click(
                                    move |_, window, cx| {
                                        let _ = export_all_owner
                                            .update(cx, |view, cx| view.export_all(window, cx));
                                    },
                                ))
                                .item(PopupMenuItem::new("Copy All").on_click(|_, _, cx| {
                                    let text = cx
                                        .global::<Desktop>()
                                        .preferences
                                        .palettes
                                        .iter()
                                        .map(export)
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                }))
                                .separator()
                                .item(
                                    PopupMenuItem::new("Restore Built-in Palettes")
                                        .disabled(!can_restore)
                                        .on_click(move |_, window, cx| {
                                            let _ = restore_owner.update(cx, |view, cx| {
                                                cx.global_mut::<Desktop>()
                                                    .preferences
                                                    .restore_default_palettes();
                                                view.broadcast_preferences(cx);
                                                let id = view.active_scope_palette_id(cx);
                                                view.load_saved(&id, window, cx);
                                            });
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new("Reset All Palettes…")
                                        .disabled(!can_reset_all)
                                        .on_click(move |_, window, cx| {
                                            let _ = reset_all_owner.update(cx, |view, cx| {
                                                view.reset_all_palettes(window, cx)
                                            });
                                        }),
                                )
                            }),
                    ),
            )
    }

    fn render_inspector_pane(
        &self,
        preview_pixels: Arc<[u8; 6144]>,
        preview_contrast: u8,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let four_shades = self.draft.middle.is_some();
        let shades = self.draft.shades();
        let stops: &[(usize, &str)] = &[(0, "Panel"), (1, "Light"), (2, "Dark"), (3, "Ink")];
        let prefs = &cx.global::<Desktop>().preferences;
        let can_delete = prefs.palettes.len() > 1 && !self.creating && self.selected_id.is_some();
        let can_reset_builtin = !self.creating
            && self
                .selected_id
                .as_deref()
                .is_some_and(|id| prefs.builtin_modified(id));
        let owner = cx.weak_entity();
        let selected_id = self.selected_id.clone();

        v_flex()
            .id("palette-inspector")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .p_4()
            .gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .w(px(146.))
                            .h(px(98.))
                            .flex_shrink_0()
                            .rounded_md()
                            .overflow_hidden()
                            .border_1()
                            .border_color(cx.theme().border)
                            .bg(rgb(self.draft.panel))
                            .child(lcd::display(
                                preview_pixels,
                                preview_contrast,
                                self.preview_raw,
                                self.draft,
                                None,
                            )),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(Input::new(&self.name_input).small()),
                                    )
                                    .child(
                                        Button::new("palette-item-menu")
                                            .small()
                                            .ghost()
                                            .label("⋯")
                                            .tooltip("Palette actions")
                                            .accessibility_label("Palette actions")
                                            .dropdown_menu_with_anchor(
                                                Anchor::TopRight,
                                                move |mut menu, _, _| {
                                                    let copy_owner = owner.clone();
                                                    let paste_owner = owner.clone();
                                                    let import_owner = owner.clone();
                                                    let export_owner = owner.clone();
                                                    let dup_owner = owner.clone();
                                                    let reset_owner = owner.clone();
                                                    let reset_id = selected_id.clone();
                                                    let del_owner = owner.clone();
                                                    menu = menu
                                                        .item(PopupMenuItem::new("Copy").on_click(
                                                            move |_, _, cx| {
                                                                let _ = copy_owner.update(
                                                                    cx,
                                                                    |view, cx| {
                                                                        view.copy_current(cx)
                                                                    },
                                                                );
                                                            },
                                                        ))
                                                        .item(PopupMenuItem::new("Paste").on_click(
                                                            move |_, window, cx| {
                                                                let _ = paste_owner.update(
                                                                    cx,
                                                                    |view, cx| {
                                                                        view.paste_current(
                                                                            window, cx,
                                                                        )
                                                                    },
                                                                );
                                                            },
                                                        ))
                                                        .separator()
                                                        .item(
                                                            PopupMenuItem::new("Import…").on_click(
                                                                move |_, window, cx| {
                                                                    let _ = import_owner.update(
                                                                        cx,
                                                                        |view, cx| {
                                                                            view.import_file(
                                                                                true, window, cx,
                                                                            )
                                                                        },
                                                                    );
                                                                },
                                                            ),
                                                        )
                                                        .item(
                                                            PopupMenuItem::new("Export…").on_click(
                                                                move |_, window, cx| {
                                                                    let _ = export_owner.update(
                                                                        cx,
                                                                        |view, cx| {
                                                                            view.export_current(
                                                                                window, cx,
                                                                            )
                                                                        },
                                                                    );
                                                                },
                                                            ),
                                                        )
                                                        .separator()
                                                        .item(
                                                            PopupMenuItem::new("Duplicate")
                                                                .on_click(move |_, window, cx| {
                                                                    let _ = dup_owner.update(
                                                                        cx,
                                                                        |view, cx| {
                                                                            view.duplicate_selected(
                                                                                window, cx,
                                                                            )
                                                                        },
                                                                    );
                                                                }),
                                                        );
                                                    if can_reset_builtin {
                                                        menu = menu.item(
                                                            PopupMenuItem::new("Reset to Default")
                                                                .on_click(move |_, window, cx| {
                                                                    if let Some(id) =
                                                                        reset_id.as_deref()
                                                                    {
                                                                        let _ = reset_owner.update(
                                                                            cx,
                                                                            |view, cx| {
                                                                                view.reset_builtin(
                                                                                    id, window, cx,
                                                                                )
                                                                            },
                                                                        );
                                                                    }
                                                                }),
                                                        );
                                                    }
                                                    menu.separator().item(
                                                        PopupMenuItem::new("Delete…")
                                                            .disabled(!can_delete)
                                                            .on_click(move |_, window, cx| {
                                                                let _ = del_owner.update(
                                                                    cx,
                                                                    |view, cx| {
                                                                        view.delete_selected(
                                                                            window, cx,
                                                                        )
                                                                    },
                                                                );
                                                            }),
                                                    )
                                                },
                                            ),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child("Apply LCD contrast"),
                                    )
                                    .child(
                                        Switch::new("palette-preview-contrast")
                                            .small()
                                            .checked(!self.preview_raw)
                                            .on_change(cx.listener(
                                                |view, checked: &bool, _, cx| {
                                                    view.preview_raw = !*checked;
                                                    cx.notify();
                                                },
                                            )),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .justify_end()
                                    .child(
                                        Button::new("palette-revert")
                                            .xsmall()
                                            .ghost()
                                            .label(if self.creating { "Cancel" } else { "Revert" })
                                            .disabled(!self.dirty && !self.creating)
                                            .on_click(cx.listener(|view, _, window, cx| {
                                                view.revert_draft(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("palette-save")
                                            .xsmall()
                                            .primary()
                                            .label(if self.creating { "Create" } else { "Save" })
                                            .disabled(!self.dirty && !self.creating)
                                            .on_click(cx.listener(|view, _, window, cx| {
                                                view.save_draft(window, cx);
                                            })),
                                    ),
                            ),
                    ),
            )
            .when_some(self.status.clone(), |pane, status| {
                let (color, text) = match status {
                    Status::Error(text) => (cx.theme().danger, text),
                    Status::Notice(text) => (cx.theme().muted_foreground, text),
                };
                pane.child(div().text_xs().text_color(color).child(text))
            })
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(theme::settings_heading("Shades", cx))
                    .child(
                        TabBar::new("palette-shade-mode")
                            .segmented()
                            .xsmall()
                            .selected_index(usize::from(!four_shades))
                            .child(Tab::new().label("Manual"))
                            .child(Tab::new().label("Blend midtones"))
                            .on_click(cx.listener(|view, index: &usize, window, cx| {
                                let manual = *index == 0;
                                if manual {
                                    let current = view.draft.shades();
                                    view.draft.middle =
                                        Some(view.saved_middle.unwrap_or([current[1], current[2]]));
                                } else {
                                    view.saved_middle = view.draft.middle;
                                    view.draft.middle = None;
                                    if view.selected_stop == 1 || view.selected_stop == 2 {
                                        view.selected_stop = 0;
                                    }
                                }
                                view.dirty = true;
                                view.set_stop(view.selected_stop, window, cx);
                                view.update_preview(true, cx);
                                view.wake_target(cx);
                            })),
                    ),
            )
            .child(h_flex().gap_2().children(stops.iter().map(|&(ix, label)| {
                let color = shades[ix];
                let auto = !four_shades && (ix == 1 || ix == 2);
                let active = self.selected_stop == ix && !auto;
                div()
                    .id(("shade-stop", ix))
                    .flex_1()
                    .p_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .border_1()
                    .border_color(if active {
                        cx.theme().primary
                    } else {
                        cx.theme().border
                    })
                    .bg(if active {
                        cx.theme().muted
                    } else {
                        cx.theme().background
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, window, cx| {
                            if auto {
                                let current = view.draft.shades();
                                view.draft.middle = Some([current[1], current[2]]);
                                view.dirty = true;
                                view.set_stop(ix, window, cx);
                                view.update_preview(true, cx);
                                view.wake_target(cx);
                            } else {
                                view.set_stop(ix, window, cx);
                            }
                        }),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .w_full()
                                    .h_5()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .bg(rgb(color)),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(label),
                                    )
                                    .when(auto, |row| {
                                        row.child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child("Auto"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format_hex(color)),
                            ),
                    )
            })))
            .child(self.render_sv_picker(cx))
            .child(self.render_hue_bar(cx))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .w_6()
                            .h_6()
                            .rounded_sm()
                            .border_1()
                            .border_color(cx.theme().border)
                            .bg(rgb(shades[self.selected_stop])),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("Hex"),
                    )
                    .child(div().w(px(112.)).child(Input::new(&self.hex_input).small())),
            )
    }
}

impl Render for PalettesWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let player = self.active_player(cx);
        let walker_name = player.as_ref().map(|p| p.read(cx).filename());
        let prefs = &cx.global::<Desktop>().preferences;
        let walker_has_override = player.as_ref().is_some_and(|p| {
            p.read(cx)
                .palette_override()
                .is_some_and(|id| prefs.palette_named(id).is_some())
                || p.read(cx).file_palette(cx).is_some()
        });
        let active_id = self.active_scope_palette_id(cx);
        let (preview_pixels, preview_contrast) = player
            .as_ref()
            .map(|p| {
                let pres = p.read(cx).presentation();
                if pres.display_enabled {
                    (pres.pixels.clone(), pres.contrast)
                } else {
                    (sample_pixels(), 32)
                }
            })
            .unwrap_or_else(|| (sample_pixels(), 32));

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .track_focus(&self.focus)
            .key_context("EmulatorCommands")
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if window.has_focused_input(cx) {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "up" => {
                        view.step_selection(-1, window, cx);
                        cx.stop_propagation();
                    }
                    "down" => {
                        view.step_selection(1, window, cx);
                        cx.stop_propagation();
                    }
                    "escape" if view.dirty || view.creating => {
                        view.revert_draft(window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .on_action(cx.listener(|view, action: &Intent, window, cx| {
                if crate::system_action(action, window, cx) {
                    return;
                }
                match action {
                    Intent::Close => window.remove_window(),
                    Intent::Quit => crate::quit(cx),
                    Intent::Palettes => (),
                    _ => {
                        if let Some(target) = &view.target {
                            crate::invoke_player(target, action.clone(), cx);
                        } else {
                            crate::application_action(action, cx);
                        }
                    }
                }
            }))
            .child(theme::title("Palettes", window, cx))
            .child(self.render_scope_bar(walker_name, walker_has_override, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_list_pane(active_id, cx))
                    .child(self.render_inspector_pane(preview_pixels, preview_contrast, cx)),
            )
    }
}
