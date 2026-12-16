use crate::{document, Id};
use anyhow::{ensure, Context, Result};
use hs_core::{Machine, SaveStateInfo};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

/// Where a walker comes from.
pub enum Source {
    /// A new walker with a blank EEPROM.
    Blank,
    /// A new walker from an EEPROM image, which is never written.
    Eeprom(PathBuf),
    /// An untitled walker from a save state.
    State(PathBuf),
    /// A session document.
    Document(PathBuf),
    /// A recovery snapshot, attached to the document it was taken from.
    Recovered {
        path: PathBuf,
        document: Option<PathBuf>,
    },
    /// A recovery snapshot that cannot be loaded, started from power-on with
    /// its EEPROM and sensor calibration (docs/save-state.md#compatibility).
    Salvaged {
        path: PathBuf,
        document: Option<PathBuf>,
    },
}

pub(crate) enum Job {
    Open {
        id: Id,
        source: Source,
        firmware: Option<PathBuf>,
    },
    ReadFirmware {
        id: Id,
        firmware: PathBuf,
    },
    Write {
        id: Id,
        path: PathBuf,
        bytes: Vec<u8>,
        kind: Written,
    },
    Load {
        id: Id,
        path: PathBuf,
    },
    Recover {
        id: Id,
        at: hs_core::Time,
        recovery: Recovery,
    },
    /// Write the document if asked, then keep or remove the recovery
    /// snapshot, and close.
    Close {
        id: Id,
        document: Option<(PathBuf, Vec<u8>)>,
        recovery: Option<Recovery>,
    },
}

/// A session's recovery snapshot, with the document it belongs to in a file
/// beside it, or `None` to remove both.
pub(crate) struct Recovery {
    pub path: PathBuf,
    pub snapshot: Option<(Vec<u8>, Option<PathBuf>)>,
}

impl Recovery {
    fn apply(self) -> Result<()> {
        let beside = self.path.with_extension("document");
        let remove = |path: &std::path::Path| match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
        match self.snapshot {
            Some((bytes, document)) => {
                document::atomic(&self.path, &bytes)?;
                match document {
                    Some(path) => document::atomic(&beside, path.to_string_lossy().as_bytes())?,
                    None => remove(&beside)?,
                }
            }
            None => {
                remove(&self.path)?;
                remove(&beside)?;
            }
        }
        Ok(())
    }
}

/// The recovery snapshots left by an earlier run, with their documents.
pub fn recovered(directory: &std::path::Path) -> Vec<(PathBuf, Option<PathBuf>)> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut found: Vec<_> = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension()? == "hachi").then_some(path)
        })
        .map(|path| {
            let document = std::fs::read_to_string(path.with_extension("document"))
                .ok()
                .map(PathBuf::from);
            (path, document)
        })
        .collect();
    found.sort();
    found
}

/// What a write was for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Written {
    /// The session document, as of this walker time.
    Document(hs_core::Time, bool),
    Recovery(hs_core::Time),
    State,
    File,
}

pub(crate) struct Opened {
    pub machine: Machine,
    pub document: Option<PathBuf>,
    pub recovery: Option<PathBuf>,
    pub metadata: Vec<u8>,
    /// Seconds the clock fell behind since the state was captured.
    pub behind: Option<u64>,
    /// Whether the state continues exactly (docs/save-state.md#compatibility).
    pub exact: bool,
}

pub(crate) enum Reply {
    Opened(Id, Box<Opened>),
    FirmwareLoaded {
        id: Id,
        firmware: Vec<u8>,
        path: PathBuf,
    },
    Written {
        id: Id,
        path: PathBuf,
        kind: Written,
    },
    Loaded {
        id: Id,
        bytes: Vec<u8>,
    },
    Failed {
        id: Id,
        operation: &'static str,
        error: String,
    },
    Closed(Id),
}

pub(crate) struct Files(Sender<Job>);

impl Files {
    pub fn send(&self, job: Job) -> Result<()> {
        self.0
            .send(job)
            .map_err(|_| anyhow::anyhow!("File worker stopped"))
    }
}

fn firmware(path: &std::path::Path) -> Result<Vec<u8>> {
    let firmware = document::read(path)?;
    ensure!(
        firmware.len() == 49_152,
        "Firmware must contain 49,152 bytes"
    );
    Ok(firmware)
}

fn open(source: Source, firmware_path: Option<PathBuf>) -> Result<Opened> {
    let firmware = || firmware(firmware_path.as_deref().context("Open firmware first")?);
    let fresh = |machine| Opened {
        machine,
        document: None,
        recovery: None,
        metadata: Vec::new(),
        behind: None,
        exact: true,
    };
    let (path, document, recovery) = match source {
        Source::Blank => {
            let images = hs_core::Images::new(&firmware()?, &[0xff; 65_536])?;
            return Ok(fresh(Machine::new(&images)?));
        }
        Source::Eeprom(path) => return Ok(fresh(document::import_eeprom(&firmware()?, &path)?)),
        Source::State(path) => (path, None, None),
        Source::Document(path) => (path.clone(), Some(path), None),
        Source::Recovered { path, document } => (path.clone(), document, Some(path)),
        Source::Salvaged { path, document } => {
            let bytes = document::read(&path)?;
            let images = match hs_core::Images::recover(&bytes, None) {
                Err(hs_core::Error::BadInput(_)) => {
                    hs_core::Images::recover(&bytes, Some(&firmware()?))?
                }
                images => images?,
            };
            return Ok(Opened {
                machine: Machine::new(&images)?,
                metadata: document::metadata(&bytes),
                document,
                recovery: Some(path),
                behind: None,
                exact: true,
            });
        }
    };
    let bytes = document::read(&path)?;
    let info = SaveStateInfo::inspect(&bytes)?;
    // A firmware file is needed only by a state without its flash.
    let firmware = if info.flash { None } else { Some(firmware()?) };
    let machine = Machine::from_save_state(&bytes, firmware.as_deref())?;
    let behind = info.wall.and_then(|wall| {
        let seconds = (chrono::Utc::now().timestamp_millis() - wall.unix_millis) / 1000;
        u64::try_from(seconds).ok().filter(|&s| s >= 60)
    });
    Ok(Opened {
        machine,
        metadata: document::metadata(&bytes),
        document,
        recovery,
        behind,
        exact: info.exact(),
    })
}

pub(crate) fn start() -> (Files, Receiver<Reply>) {
    let (send, receive) = mpsc::channel();
    let (responses, replies) = mpsc::channel();
    thread::Builder::new()
        .name("hachistep-files".into())
        .spawn(move || {
            for job in receive {
                let (id, operation, result): (Id, _, Result<Reply>) = match job {
                    Job::Open {
                        id,
                        source,
                        firmware,
                    } => (
                        id,
                        "Open",
                        open(source, firmware).map(|opened| Reply::Opened(id, Box::new(opened))),
                    ),
                    Job::ReadFirmware { id, firmware: path } => (
                        id,
                        "Reload firmware",
                        firmware(&path).map(|firmware| Reply::FirmwareLoaded {
                            id,
                            firmware,
                            path,
                        }),
                    ),
                    Job::Write {
                        id,
                        path,
                        bytes,
                        kind,
                    } => (
                        id,
                        match kind {
                            Written::Document(..) => "Save",
                            _ => "Write file",
                        },
                        document::atomic(&path, &bytes).map(|()| Reply::Written { id, path, kind }),
                    ),
                    Job::Load { id, path } => (
                        id,
                        "Load state",
                        document::read(&path).map(|bytes| Reply::Loaded { id, bytes }),
                    ),
                    Job::Recover { id, at, recovery } => {
                        let path = recovery.path.clone();
                        (
                            id,
                            "Recovery",
                            recovery.apply().map(|()| Reply::Written {
                                id,
                                path,
                                kind: Written::Recovery(at),
                            }),
                        )
                    }
                    Job::Close {
                        id,
                        document,
                        recovery,
                    } => (
                        id,
                        "Save",
                        (|| {
                            if let Some((path, bytes)) = document {
                                document::atomic(&path, &bytes)?;
                            }
                            // A snapshot left behind only reopens at the next
                            // launch; one that could not be written loses work.
                            match recovery {
                                Some(r) if r.snapshot.is_some() => r
                                    .apply()
                                    .context("Could not keep this walker for the next launch")?,
                                Some(r) => {
                                    let _ = r.apply();
                                }
                                None => {}
                            }
                            Ok(Reply::Closed(id))
                        })(),
                    ),
                };
                let reply = result.unwrap_or_else(|error| Reply::Failed {
                    id,
                    operation,
                    error: format!("{error:#}"),
                });
                if responses.send(reply).is_err() {
                    break;
                }
            }
        })
        .expect("create file worker");
    (Files(send), replies)
}
