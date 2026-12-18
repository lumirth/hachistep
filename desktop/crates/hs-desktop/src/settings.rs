use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, Sender},
    thread,
};

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct SavedPalette {
    pub id: String,
    pub name: String,
    pub colors: crate::lcd::Palette,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WalkerPreferences {
    /// The window's own palette, by its id in this computer's library.
    pub palette: Option<String>,
    /// That palette's name and colors, so the file shows it on a computer
    /// whose library lacks it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub palette_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub palette_colors: Option<crate::lcd::Palette>,
    /// Catch the clock up whenever the walker opens.
    pub catch_up: bool,
    pub speed: Option<u16>,
    pub turbo: Option<u16>,
    pub cadence: Option<u16>,
    pub muted: Option<bool>,
    pub raw: bool,
    pub status: bool,
}

impl WalkerPreferences {
    /// Find the palette a file names in the library: by id when the id still
    /// holds the same palette here, otherwise by name and colors. A palette
    /// found nowhere stays with the window as the file's own.
    pub fn resolve_palette(&mut self, preferences: &Preferences) {
        let (Some(name), Some(colors)) = (&self.palette_name, self.palette_colors) else {
            return;
        };
        let same =
            |saved: &SavedPalette| saved.name == *name && saved.colors.shades() == colors.shades();
        if self
            .palette
            .as_deref()
            .and_then(|id| preferences.palette_named(id))
            .is_some_and(same)
        {
            return;
        }
        self.palette = preferences
            .find_exact_palette(name, colors)
            .map(str::to_owned);
    }
}

/// What a session document keeps for the desktop, in its `desk` chunk.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Metadata {
    /// Names an untitled session's state slots.
    pub id: String,
    pub slot: u8,
    #[serde(flatten)]
    pub options: WalkerPreferences,
}

impl Metadata {
    /// Give a copy of another walker its own slots.
    pub fn renew_id(&mut self) {
        self.id = Slots::untitled().0;
    }
    pub fn read(bytes: &[u8]) -> Self {
        let mut metadata: Self = serde_json::from_slice(bytes).unwrap_or_default();
        if metadata.id.is_empty() {
            metadata.id = Slots::untitled().0;
        }
        metadata.slot = metadata.slot.clamp(1, 10);
        metadata
    }
    pub fn bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }
}

/// A session's state slots, in the app's data folder under a key: a hash of
/// its document's path, or its metadata's id while it is untitled.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Slots(String);

impl Slots {
    pub fn untitled() -> Self {
        use std::hash::{BuildHasher, Hasher};
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        Self(format!("{:016x}", hasher.finish()))
    }
    pub fn named(id: &str) -> Self {
        Self(id.chars().filter(char::is_ascii_alphanumeric).collect())
    }
    pub fn of(document: &Path) -> Self {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(document.as_os_str().as_encoded_bytes());
        Self(digest[..8].iter().map(|b| format!("{b:02x}")).collect())
    }
    fn folder(&self) -> PathBuf {
        data_dir().join("slots").join(&self.0)
    }
    pub fn path(&self, slot: u8) -> PathBuf {
        self.folder().join(format!("slot-{slot}.pwstate"))
    }
    /// When each slot was saved, in seconds since 1970.
    pub fn times(&self) -> [Option<u64>; 10] {
        std::array::from_fn(|index| {
            let metadata = fs::metadata(self.path(index as u8 + 1)).ok()?;
            metadata.is_file().then(|| {
                metadata
                    .modified()
                    .ok()
                    .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |age| age.as_secs())
            })
        })
    }
    /// Move to `document`'s slots, taking an untitled session's along.
    pub fn follow(&mut self, document: &Path, untitled: bool) {
        let next = Self::of(document);
        if untitled && next != *self && !next.folder().exists() {
            let _ = fs::rename(self.folder(), next.folder());
        }
        *self = next;
    }
}

pub(crate) fn data_dir() -> PathBuf {
    ProjectDirs::from("", "", "hachistep")
        .map(|p| p.data_dir().to_path_buf())
        .unwrap_or_else(|| std::env::temp_dir().join("hachistep"))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub appearance: usize,
    pub palette: crate::lcd::Palette,
    pub palette_id: String,
    pub lcd_margin: u16,
    pub wake_on_interact: bool,
    pub check_for_updates: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_palette: Option<crate::lcd::Palette>,
    pub palettes: Vec<SavedPalette>,
    pub palettes_seeded: bool,
    pub default_firmware: Option<crate::firmware::Firmware>,
    pub player_bounds: Option<[f32; 4]>,
    pub settings_page: usize,
    pub keys: [String; 3],
    pub gamepad: [usize; 3],
    pub mute: bool,
    pub speed: u16,
    pub turbo: u16,
    pub turbo_key: String,
    pub walk_key: String,
    pub cadence: u16,
    pub hotkeys: BTreeMap<String, String>,
    pub autosave: bool,
    pub recent_documents: Vec<PathBuf>,
    pub recent_firmware: Vec<PathBuf>,
    /// The firmware file each recent document was last run with, as
    /// earlier versions kept it. Read when a walker has no entry in
    /// `walker_firmware`.
    pub document_firmware: BTreeMap<PathBuf, PathBuf>,
    /// The firmware file each walker, by its metadata id, last ran, for
    /// Reload Firmware. Most recent first.
    pub walker_firmware: Vec<(String, PathBuf)>,
    /// Firmware files that reload whenever they change.
    pub auto_reload_firmware: Vec<PathBuf>,
    /// Whether Save to File… includes the firmware.
    pub firmware_in_states: FirmwareInStates,
    /// Screenshots at the LCD's 96 × 64 rather than its size on screen.
    pub screenshot_native: bool,
    /// Show a notice, with Catch Up Clock, when a file opens behind.
    pub catch_up_notice: bool,
    /// Where each walker's window was last closed, by its metadata id: x,
    /// y, width and height without the status bar. Most recent first.
    pub walker_bounds: Vec<(String, [f32; 4])>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum FirmwareInStates {
    #[default]
    Ask,
    Include,
    Exclude,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            appearance: 0,
            palette: crate::lcd::Palette::default(),
            palette_id: String::new(),
            lcd_margin: 0,
            wake_on_interact: true,
            check_for_updates: true,
            custom_palette: None,
            palettes: Vec::new(),
            palettes_seeded: false,
            default_firmware: None,
            player_bounds: None,
            settings_page: 0,
            keys: ["a".into(), "s".into(), "d".into()],
            gamepad: [0, 1, 2],
            mute: false,
            speed: 100,
            turbo: 400,
            turbo_key: "space".into(),
            walk_key: "w".into(),
            cadence: 120,
            hotkeys: BTreeMap::new(),
            autosave: true,
            recent_documents: Vec::new(),
            recent_firmware: Vec::new(),
            document_firmware: BTreeMap::new(),
            walker_firmware: Vec::new(),
            auto_reload_firmware: Vec::new(),
            firmware_in_states: FirmwareInStates::Ask,
            screenshot_native: false,
            catch_up_notice: true,
            walker_bounds: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportAddResult {
    pub added: usize,
    pub skipped: usize,
    pub select_id: Option<String>,
}

impl Preferences {
    pub fn load() -> (Self, Sender<Self>) {
        let path =
            ProjectDirs::from("", "", "hachistep").map(|p| p.config_dir().join("settings.json"));
        let mut settings: Self = path
            .as_ref()
            .and_then(|p| fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        if settings.palette_id.is_empty() {
            settings.palette_id = crate::lcd::PRESETS
                .iter()
                .find(|(_, colors)| *colors == settings.palette)
                .map(|(name, _)| name.to_string())
                .unwrap_or_else(|| "custom".into());
            if settings.palette_id == "custom" {
                settings.custom_palette = Some(settings.palette);
            }
        }
        let legacy = settings
            .custom_palette
            .take()
            .or_else(|| (settings.palette_id == "custom").then_some(settings.palette));
        if let Some(colors) = legacy {
            if !settings
                .palettes
                .iter()
                .any(|palette| palette.id == "custom")
            {
                let mut name = "Custom".to_string();
                let mut suffix = 2;
                while settings.palettes.iter().any(|palette| palette.name == name) {
                    name = format!("Custom {suffix}");
                    suffix += 1;
                }
                settings.palettes.push(SavedPalette {
                    id: "custom".into(),
                    name,
                    colors,
                });
            }
        }
        if !settings.palettes_seeded {
            let saved = std::mem::take(&mut settings.palettes);
            let mut seeded: Vec<_> = crate::lcd::PRESETS
                .iter()
                .filter(|(id, _)| !saved.iter().any(|palette| palette.id == *id))
                .map(|(name, colors)| SavedPalette {
                    id: (*name).into(),
                    name: (*name).into(),
                    colors: *colors,
                })
                .collect();
            seeded.extend(saved);
            settings.palettes = seeded;
            settings.palettes_seeded = true;
        }
        if settings.palettes.is_empty() {
            let (name, colors) = crate::lcd::PRESETS[1];
            settings.palettes.push(SavedPalette {
                id: name.into(),
                name: name.into(),
                colors,
            });
        }
        settings.disambiguate_palette_names();
        let selected = settings.palette_id.clone();
        if settings.palette_named(&selected).is_some() {
            settings.select_palette(&selected);
        } else {
            let fallback = settings.palettes[0].id.clone();
            settings.select_palette(&fallback);
        }
        settings.default_firmware = settings
            .default_firmware
            .take()
            .and_then(crate::firmware::Firmware::migrate);
        if settings.keys.iter().any(String::is_empty) {
            settings.keys = ["a".into(), "s".into(), "d".into()];
        }
        if !(30..=240).contains(&settings.cadence) {
            settings.cadence = 120;
        }
        settings.appearance = settings.appearance.min(2);
        settings.lcd_margin = settings.lcd_margin.min(128);
        if !(25..=800).contains(&settings.speed) {
            settings.speed = 100;
        }
        if !(100..=800).contains(&settings.turbo) {
            settings.turbo = 400;
        }
        let (send, receive) = mpsc::channel::<Self>();
        thread::Builder::new()
            .name("hachistep-preferences".into())
            .spawn(move || {
                for settings in receive {
                    if let Some(path) = &path {
                        let result = (|| -> anyhow::Result<()> {
                            fs::create_dir_all(path.parent().unwrap())?;
                            let bytes = serde_json::to_vec_pretty(&settings)?;
                            let mut temporary =
                                tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
                            temporary.write_all(&bytes)?;
                            temporary.as_file().sync_all()?;
                            temporary.persist(path).map_err(|error| error.error)?;
                            Ok(())
                        })();
                        if let Err(error) = result {
                            eprintln!("Could not save settings: {error:#}");
                        }
                    }
                }
            })
            .expect("create preferences worker");
        (settings, send)
    }
    pub fn walker_bounds(&self, id: &str) -> Option<[f32; 4]> {
        self.walker_bounds
            .iter()
            .find(|(walker, _)| walker == id)
            .map(|(_, bounds)| *bounds)
    }
    pub fn palette_named(&self, id: &str) -> Option<&SavedPalette> {
        self.palettes.iter().find(|p| p.id == id)
    }
    pub fn find_exact_palette(&self, name: &str, colors: crate::lcd::Palette) -> Option<&str> {
        let shades = colors.shades();
        self.palettes
            .iter()
            .find(|p| p.name == name && p.colors.shades() == shades)
            .map(|p| p.id.as_str())
    }
    fn next_user_id(&self) -> String {
        let base = format!(
            "user-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let mut id = base.clone();
        let mut suffix = 2;
        while self.palettes.iter().any(|palette| palette.id == id) {
            id = format!("{base}-{suffix}");
            suffix += 1;
        }
        id
    }
    fn unique_palette_name(&self, name: &str) -> String {
        let mut unique = name.to_owned();
        let mut suffix = 2;
        while self.palettes.iter().any(|palette| palette.name == unique) {
            unique = format!("{name} {suffix}");
            suffix += 1;
        }
        unique
    }
    pub fn add_palette(&mut self, name: String, colors: crate::lcd::Palette) -> String {
        let id = self.next_user_id();
        let unique = self.unique_palette_name(&name);
        self.palettes.push(SavedPalette {
            id: id.clone(),
            name: unique,
            colors,
        });
        id
    }
    pub fn add_palettes_dedup(
        &mut self,
        records: Vec<(String, crate::lcd::Palette)>,
    ) -> ImportAddResult {
        let mut added = 0;
        let mut skipped = 0;
        let mut first_added = None;
        let mut first_existing = None;
        for (name, colors) in records {
            if let Some(existing_id) = self.find_exact_palette(&name, colors) {
                first_existing.get_or_insert_with(|| existing_id.to_owned());
                skipped += 1;
            } else {
                let id = self.add_palette(name, colors);
                first_added.get_or_insert(id);
                added += 1;
            }
        }
        ImportAddResult {
            added,
            skipped,
            select_id: first_added.or(first_existing),
        }
    }
    pub fn default_palettes_changed(&self) -> bool {
        crate::lcd::PRESETS.iter().any(|(id, colors)| {
            self.palette_named(id)
                .is_none_or(|palette| palette.name != *id || palette.colors != *colors)
        })
    }
    pub fn any_palettes_customized(&self) -> bool {
        self.default_palettes_changed() || self.palettes.len() != crate::lcd::PRESETS.len()
    }
    pub fn builtin_modified(&self, id: &str) -> bool {
        let Some(&(preset_name, preset_colors)) =
            crate::lcd::PRESETS.iter().find(|(name, _)| *name == id)
        else {
            return false;
        };
        self.palette_named(id)
            .is_some_and(|palette| palette.name != preset_name || palette.colors != preset_colors)
    }
    pub fn reset_builtin_palette(&mut self, id: &str) -> bool {
        let Some(&(preset_name, preset_colors)) =
            crate::lcd::PRESETS.iter().find(|(name, _)| *name == id)
        else {
            return false;
        };
        let Some(palette) = self.palettes.iter_mut().find(|palette| palette.id == id) else {
            return false;
        };
        palette.name = preset_name.into();
        palette.colors = preset_colors;
        self.disambiguate_palette_names();
        if self.palette_id == id {
            self.select_palette(id);
        }
        true
    }
    pub fn restore_default_palettes(&mut self) {
        for (name, colors) in crate::lcd::PRESETS {
            if let Some(palette) = self.palettes.iter_mut().find(|palette| palette.id == name) {
                palette.name = name.into();
                palette.colors = colors;
            } else {
                self.palettes.push(SavedPalette {
                    id: name.into(),
                    name: name.into(),
                    colors,
                });
            }
        }
        self.disambiguate_palette_names();
        let selected = self.palette_id.clone();
        self.select_palette(&selected);
    }
    pub fn reset_all_palettes(&mut self) -> String {
        self.palettes = crate::lcd::PRESETS
            .iter()
            .map(|(name, colors)| SavedPalette {
                id: (*name).into(),
                name: (*name).into(),
                colors: *colors,
            })
            .collect();
        let next = if self.palette_named(&self.palette_id).is_some() {
            self.palette_id.clone()
        } else {
            crate::lcd::PRESETS[1].0.to_owned()
        };
        self.select_palette(&next);
        next
    }
    pub fn replace_palettes(
        &mut self,
        records: Vec<(String, crate::lcd::Palette)>,
    ) -> Option<String> {
        if records.is_empty() {
            return None;
        }
        let previous: Vec<(String, String)> = self
            .palettes
            .iter()
            .map(|p| (p.name.clone(), p.id.clone()))
            .collect();
        self.palettes.clear();
        let mut first = None;
        for (name, colors) in records {
            if self.find_exact_palette(&name, colors).is_some() {
                continue;
            }
            let unique = self.unique_palette_name(&name);
            let id = if crate::lcd::PRESETS
                .iter()
                .any(|(preset_id, _)| *preset_id == unique)
                && !self.palettes.iter().any(|p| p.id == unique)
            {
                unique.clone()
            } else if let Some((_, old_id)) = previous.iter().find(|(old_name, old_id)| {
                *old_name == unique && !self.palettes.iter().any(|p| p.id == *old_id)
            }) {
                old_id.clone()
            } else {
                self.next_user_id()
            };
            self.palettes.push(SavedPalette {
                id: id.clone(),
                name: unique,
                colors,
            });
            first.get_or_insert(id);
        }
        let active = self.palette_id.clone();
        if self.palette_named(&active).is_some() {
            self.select_palette(&active);
        } else if let Some(id) = first.clone() {
            self.select_palette(&id);
        }
        first
    }
    fn disambiguate_palette_names(&mut self) {
        let mut order: Vec<_> = (0..self.palettes.len()).collect();
        order.sort_by_key(|&index| {
            let palette = &self.palettes[index];
            !crate::lcd::PRESETS
                .iter()
                .any(|(id, _)| palette.id == *id && palette.name == *id)
        });
        let mut names = BTreeSet::new();
        for index in order {
            let palette = &mut self.palettes[index];
            let base = palette.name.clone();
            let mut suffix = 2;
            while !names.insert(palette.name.clone()) {
                palette.name = format!("{base} {suffix}");
                suffix += 1;
            }
        }
    }
    pub fn select_palette(&mut self, id: &str) {
        if let Some(colors) = self.palette_named(id).map(|p| p.colors) {
            self.palette = colors;
            self.palette_id = id.to_owned();
        }
    }
    pub fn remember(&mut self, document: PathBuf) {
        self.recent_documents
            .retain(|existing| existing != &document);
        self.recent_documents.insert(0, document);
        self.recent_documents.truncate(12);
        let recent = &self.recent_documents;
        self.document_firmware
            .retain(|document, _| recent.contains(document));
    }
    pub fn remember_firmware(&mut self, path: PathBuf) {
        self.recent_firmware.retain(|existing| existing != &path);
        self.recent_firmware.insert(0, path);
        self.recent_firmware.truncate(12);
    }
}

/// A span of time in words: "1 minute", "5 hours", "3 days".
pub(crate) fn span(seconds: u64) -> String {
    let (count, unit) = match seconds {
        s if s < 7200 => (s / 60, "minute"),
        s if s < 172_800 => (s / 3600, "hour"),
        s => (s / 86_400, "day"),
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

pub(crate) fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn operating_system() -> gpui_kit::OperatingSystem {
    if cfg!(target_os = "macos") {
        gpui_kit::OperatingSystem::Mac
    } else if cfg!(target_os = "windows") {
        gpui_kit::OperatingSystem::Windows
    } else if cfg!(target_os = "linux") {
        gpui_kit::OperatingSystem::Linux
    } else if cfg!(target_os = "freebsd") {
        gpui_kit::OperatingSystem::FreeBsd
    } else {
        gpui_kit::OperatingSystem::Unknown
    }
}

pub(crate) fn key_name(key: &str) -> String {
    gpui_kit::Keystroke::parse_with_os(key, operating_system())
        .map(|key| {
            let label = key.display(operating_system()).to_string();
            if key
                .key
                .strip_prefix('f')
                .is_some_and(|n| n.parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)))
            {
                label.replacen(&key.key, &key.key.to_uppercase(), 1)
            } else {
                label
            }
        })
        .unwrap_or_else(|_| key.to_owned())
}

pub(crate) fn recent_label(path: &Path, others: &[&Path]) -> String {
    for parent in path.ancestors().skip(1) {
        if let Ok(suffix) = path.strip_prefix(parent) {
            if others
                .iter()
                .filter(|other| other.ends_with(suffix))
                .count()
                <= 1
            {
                return suffix.display().to_string();
            }
        }
    }
    path.display().to_string()
}

pub(crate) const GAMEPAD: [(hs_runtime::GamepadButton, &str); 10] = [
    (hs_runtime::GamepadButton::DPadLeft, "D-pad left"),
    (hs_runtime::GamepadButton::South, "South"),
    (hs_runtime::GamepadButton::DPadRight, "D-pad right"),
    (hs_runtime::GamepadButton::East, "East"),
    (hs_runtime::GamepadButton::West, "West"),
    (hs_runtime::GamepadButton::North, "North"),
    (hs_runtime::GamepadButton::LeftTrigger, "Left shoulder"),
    (hs_runtime::GamepadButton::RightTrigger, "Right shoulder"),
    (hs_runtime::GamepadButton::DPadUp, "D-pad up"),
    (hs_runtime::GamepadButton::DPadDown, "D-pad down"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lcd::Palette;

    fn palette(panel: u32, ink: u32) -> Palette {
        Palette {
            panel,
            ink,
            middle: None,
        }
    }

    /// A walker whose window used `colors` under `name`, saved where that
    /// palette had the id `id`.
    fn saved_with(id: &str, name: &str, colors: Palette) -> WalkerPreferences {
        let metadata = Metadata {
            options: WalkerPreferences {
                palette: Some(id.into()),
                palette_name: Some(name.into()),
                palette_colors: Some(colors),
                ..Default::default()
            },
            ..Default::default()
        };
        Metadata::read(&metadata.bytes()).options
    }

    #[test]
    fn a_file_finds_its_palette_by_name_and_colors_wherever_the_library_keeps_it() {
        let mut library = Preferences::default();
        let teal = palette(0x00_80_80, 0x00_20_20);
        let other = library.add_palette("Sand".into(), palette(0xe0_d0_a0, 0x40_30_10));
        let here = library.add_palette("Teal".into(), teal);

        // Same id, same palette.
        let mut kept = saved_with(&here, "Teal", teal);
        kept.resolve_palette(&library);
        assert_eq!(kept.palette.as_deref(), Some(here.as_str()));

        // Its id names another palette on this computer.
        let mut moved = saved_with(&other, "Teal", teal);
        moved.resolve_palette(&library);
        assert_eq!(moved.palette.as_deref(), Some(here.as_str()));

        // Nowhere in the library: the window keeps the file's colors.
        let rose = palette(0xf0_c0_c0, 0x60_10_20);
        let mut foreign = saved_with(&other, "Rose", rose);
        foreign.resolve_palette(&library);
        assert_eq!(foreign.palette, None);
        assert_eq!(
            foreign.palette_colors.map(Palette::shades),
            Some(rose.shades())
        );

        // Adding it to the library under a taken name numbers it.
        library.add_palette("Teal".into(), rose);
        assert!(library
            .palettes
            .iter()
            .any(|p| p.name != "Teal" && p.name.starts_with("Teal")));
    }
}
