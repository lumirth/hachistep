//! Opening .hachi and .pwstate files with hachistep on Windows and Linux,
//! made only when the user asks in Settings. macOS reads the types from the
//! app bundle, and a Flatpak declares them in its manifest.

use anyhow::Result;

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
const TYPES: [(&str, &str, &str); 2] = [
    ("hachi", "application/x-hachistep", "hachistep file"),
    ("pwstate", "application/x-pwstate", "Pokéwalker save state"),
];

/// Whether this copy of hachistep can register itself.
pub(crate) fn available() -> bool {
    cfg!(any(windows, target_os = "linux")) && std::env::var_os("FLATPAK_ID").is_none()
}

/// The program the system should run: on Linux the AppImage file rather
/// than the executable inside its temporary mount.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn program() -> Result<std::path::PathBuf> {
    if let Some(appimage) = std::env::var_os("APPIMAGE") {
        return Ok(appimage.into());
    }
    Ok(std::env::current_exe()?)
}

#[cfg(windows)]
mod platform {
    use super::{program, TYPES};
    use anyhow::{ensure, Result};
    use std::{os::windows::process::CommandExt, process::Command};

    const CLASSES: &str = r"HKCU\Software\Classes";

    fn reg(args: &[&str]) -> Result<bool> {
        // CREATE_NO_WINDOW: no console flashes up.
        let status = Command::new("reg")
            .args(args)
            .creation_flags(0x0800_0000)
            .output()?
            .status;
        Ok(status.success())
    }

    fn class(extension: &str) -> String {
        format!("hachistep.{extension}")
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(event: i32, flags: u32, a: *const (), b: *const ());
    }

    /// Tell Explorer the associations changed, so icons and Open With
    /// update now.
    fn notify() {
        const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, 0, std::ptr::null(), std::ptr::null()) };
    }

    pub(crate) fn registered() -> bool {
        let Ok(program) = program() else {
            return false;
        };
        let key = format!(r"{CLASSES}\{}\shell\open\command", class(TYPES[0].0));
        Command::new("reg")
            .args(["query", &key, "/ve"])
            .creation_flags(0x0800_0000)
            .output()
            .is_ok_and(|output| {
                String::from_utf8_lossy(&output.stdout).contains(&*program.to_string_lossy())
            })
    }

    pub(crate) fn register() -> Result<()> {
        let program = program()?.to_string_lossy().into_owned();
        for (extension, _, name) in TYPES {
            let class = class(extension);
            let command = format!("\"{program}\" \"%1\"");
            let icon = format!("\"{program}\",0");
            for (key, value) in [
                (format!(r"{CLASSES}\.{extension}"), class.as_str()),
                (format!(r"{CLASSES}\{class}"), name),
                (format!(r"{CLASSES}\{class}\DefaultIcon"), icon.as_str()),
                (
                    format!(r"{CLASSES}\{class}\shell\open\command"),
                    command.as_str(),
                ),
            ] {
                ensure!(
                    reg(&["add", &key, "/ve", "/d", value, "/f"])?,
                    "Couldn't write {key}"
                );
            }
        }
        notify();
        Ok(())
    }

    pub(crate) fn remove() -> Result<()> {
        for (extension, _, _) in TYPES {
            reg(&["delete", &format!(r"{CLASSES}\{}", class(extension)), "/f"])?;
            reg(&["delete", &format!(r"{CLASSES}\.{extension}"), "/f"])?;
        }
        notify();
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{program, TYPES};
    use anyhow::{Context, Result};
    use std::{fs, path::PathBuf, process::Command};

    const ID: &str = "me.kukas.hachistep";

    fn data() -> Result<PathBuf> {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
            .context("No home folder")
    }

    fn files() -> Result<[PathBuf; 3]> {
        let data = data()?;
        Ok([
            data.join(format!("applications/{ID}.desktop")),
            data.join(format!("mime/packages/{ID}.xml")),
            data.join(format!("icons/hicolor/scalable/apps/{ID}.svg")),
        ])
    }

    /// Rebuild the caches the desktop reads. Older desktops without these
    /// tools still find the files.
    fn refresh() -> Result<()> {
        let data = data()?;
        let _ = Command::new("update-mime-database")
            .arg(data.join("mime"))
            .status();
        let _ = Command::new("update-desktop-database")
            .arg(data.join("applications"))
            .status();
        Ok(())
    }

    pub(crate) fn registered() -> bool {
        let (Ok([desktop, ..]), Ok(program)) = (files(), program()) else {
            return false;
        };
        fs::read_to_string(desktop).is_ok_and(|text| text.contains(&*program.to_string_lossy()))
    }

    pub(crate) fn register() -> Result<()> {
        let [desktop, mime, icon] = files()?;
        let program = program()?;
        let types: String = TYPES
            .iter()
            .map(|(_, mime, _)| format!("{mime};"))
            .collect();
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName=hachistep\nComment=Pokéwalker emulator\n\
             Exec=\"{}\" %F\nIcon={ID}\nTerminal=false\nCategories=Game;Emulator;\nMimeType={types}\n",
            program.display()
        );
        let mut package = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <mime-info xmlns=\"http://www.freedesktop.org/standards/shared-mime-info\">\n",
        );
        for (extension, mime, name) in TYPES {
            package.push_str(&format!(
                "  <mime-type type=\"{mime}\">\n    <comment>{name}</comment>\n    \
                 <glob pattern=\"*.{extension}\"/>\n  </mime-type>\n"
            ));
        }
        package.push_str("</mime-info>\n");
        for (path, contents) in [
            (&desktop, entry.as_bytes()),
            (&mime, package.as_bytes()),
            (&icon, &include_bytes!("../../../../assets/glyph.svg")[..]),
        ] {
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, contents)?;
        }
        refresh()?;
        let mut default = Command::new("xdg-mime");
        default.arg("default").arg(format!("{ID}.desktop"));
        default.args(TYPES.iter().map(|(_, mime, _)| mime));
        let _ = default.status();
        Ok(())
    }

    pub(crate) fn remove() -> Result<()> {
        for path in files()? {
            match fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into())
                }
                _ => (),
            }
        }
        refresh()
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use anyhow::{bail, Result};

    pub(crate) fn registered() -> bool {
        false
    }
    pub(crate) fn register() -> Result<()> {
        bail!("The app bundle declares its file types")
    }
    pub(crate) fn remove() -> Result<()> {
        Ok(())
    }
}

pub(crate) use platform::{register, registered, remove};
