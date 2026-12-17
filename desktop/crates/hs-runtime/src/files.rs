use crate::{document, Id};
use anyhow::{bail, ensure, Context, Result};
use hs_core::{Machine, SaveStateInfo};
use std::{
    path::{Path, PathBuf},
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
    /// A session an earlier run kept: a `.link` naming the document that
    /// holds it, or a `.hachi` snapshot.
    Recovered(PathBuf),
    /// A recovery snapshot that cannot be loaded, started untitled from
    /// power-on with its EEPROM and sensor calibration.
    Salvaged(PathBuf),
}

const SNAPSHOT: &str = "hachi";
const LINK: &str = "link";

/// A snapshot's private chunk: the SHA-256 of the document it continues, as
/// the session last read or wrote it, then that document's path. The
/// snapshot reopens as that document only while the file is unchanged.
const FROM: &[u8; 4] = b"from";

/// The sessions an earlier run kept.
pub fn recovered(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut found: Vec<_> = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let extension = path.extension()?;
            (extension == SNAPSHOT || extension == LINK).then_some(path)
        })
        .collect();
    found.sort();
    found
}

/// A document write. With `guard`, the file must still have that digest,
/// or be gone, so autosave never replaces changes made elsewhere.
pub(crate) struct Save {
    pub path: PathBuf,
    pub guard: Option<[u8; 32]>,
    pub user: bool,
}

/// What the recovery folder holds for a session after a commit.
pub(crate) enum Keep {
    Leave,
    /// A link when the document holds the walker, already (`current`) or
    /// by this commit's save; otherwise a snapshot.
    Session {
        document: Option<PathBuf>,
        base: Option<[u8; 32]>,
        current: bool,
    },
    /// Nothing, unless this commit's save failed.
    Remove,
}

/// Every file one captured state goes to, in one job.
pub(crate) struct Commit {
    pub id: Id,
    pub revision: u64,
    pub state: Option<Vec<u8>>,
    pub metadata: Vec<u8>,
    pub document: Option<Save>,
    pub exports: Vec<PathBuf>,
    /// The recovery record's path, without extension.
    pub recovery: PathBuf,
    pub keep: Keep,
    pub close: bool,
}

pub(crate) struct Committed {
    pub id: Id,
    pub revision: u64,
    /// The document, whether the user saved it, and its new digest.
    pub document: Option<(PathBuf, bool, Result<[u8; 32], String>)>,
    pub exports: Vec<(PathBuf, Result<(), String>)>,
    pub kept: Option<Result<(), String>>,
    pub close: bool,
    pub closed: bool,
}

pub(crate) enum Job {
    Open {
        id: Id,
        source: Source,
        firmware: Option<PathBuf>,
        scratch: bool,
    },
    ReadFirmware {
        id: Id,
        firmware: PathBuf,
    },
    Write {
        id: Id,
        path: PathBuf,
        bytes: Vec<u8>,
    },
    Load {
        id: Id,
        path: PathBuf,
    },
    Commit(Box<Commit>),
}

pub(crate) struct Opened {
    pub machine: Machine,
    pub document: Option<PathBuf>,
    /// The document's digest as this session knows it.
    pub base: Option<[u8; 32]>,
    /// The document holds this walker.
    pub current: bool,
    /// The recovery record this session continues, without extension.
    pub recovery: Option<PathBuf>,
    pub metadata: Vec<u8>,
    /// Seconds a retail walker's clock fell behind since it was saved.
    pub behind: Option<u64>,
    /// A snapshot's document that changed or went missing since, so the
    /// snapshot opened untitled.
    pub detached: Option<PathBuf>,
    pub scratch: bool,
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
    },
    Loaded {
        id: Id,
        bytes: Vec<u8>,
    },
    Failed {
        id: Id,
        error: String,
    },
    Committed(Box<Committed>),
}

pub(crate) struct Files(Sender<Job>);

impl Files {
    pub fn send(&self, job: Job) -> Result<()> {
        self.0
            .send(job)
            .map_err(|_| anyhow::anyhow!("File worker stopped"))
    }
}

fn firmware(path: &Path) -> Result<Vec<u8>> {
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
        base: None,
        current: false,
        recovery: None,
        metadata: Vec::new(),
        behind: None,
        detached: None,
        scratch: false,
    };
    let (path, document, recovery) = match source {
        Source::Blank => {
            let images = hs_core::Images::new(&firmware()?, &[0xff; 65_536])?;
            return Ok(fresh(Machine::new(&images)?));
        }
        Source::Eeprom(path) => return Ok(fresh(document::import_eeprom(&firmware()?, &path)?)),
        Source::State(path) => (path, None, None),
        Source::Document(path) => (path.clone(), Some(path), None),
        Source::Recovered(path) if path.extension().is_some_and(|e| e == LINK) => {
            let document = PathBuf::from(std::fs::read_to_string(&path)?);
            (
                document.clone(),
                Some(document),
                Some(path.with_extension("")),
            )
        }
        Source::Recovered(path) => (path.clone(), None, Some(path.with_extension(""))),
        Source::Salvaged(path) => {
            let bytes = document::read(&path)?;
            let images = match hs_core::Images::recover(&bytes, None) {
                Err(hs_core::Error::BadInput(_)) => {
                    hs_core::Images::recover(&bytes, Some(&firmware()?))?
                }
                images => images?,
            };
            let mut opened = fresh(Machine::new(&images)?);
            opened.metadata = document::chunk(&bytes, document::METADATA);
            opened.recovery = Some(path.with_extension(""));
            return Ok(opened);
        }
    };
    let bytes = document::read(&path)?;
    let info = SaveStateInfo::inspect(&bytes)?;
    // A firmware file is needed only by a state without its flash.
    let firmware = if info.flash { None } else { Some(firmware()?) };
    let mut opened = fresh(Machine::from_save_state(&bytes, firmware.as_deref())?);
    opened.metadata = document::chunk(&bytes, document::METADATA);
    opened.recovery = recovery;
    opened.current = document.is_some();
    opened.base = document.is_some().then(|| document::hash(&bytes));
    opened.document = document;
    if let Some((base, document)) = document::chunk(&bytes, FROM).split_at_checked(32) {
        let document = PathBuf::from(String::from_utf8_lossy(document).into_owned());
        let digest = document::read(&document).map(|bytes| document::hash(&bytes));
        if digest.is_ok_and(|digest| digest[..] == *base) {
            opened.base = Some(base.try_into().unwrap());
            opened.document = Some(document);
        } else {
            opened.detached = Some(document);
        }
    }
    // Only retail firmware has a clock to catch up, and only a session
    // resumes: a save state or slot is a moment, not a walker left running.
    let resumes = opened.document.is_some() || opened.recovery.is_some();
    if resumes && opened.machine.firmware_origin() == hs_retail::FIRMWARE_SHA256 {
        opened.behind = info.wall.and_then(|wall| {
            let seconds = (chrono::Utc::now().timestamp_millis() - wall.unix_millis) / 1000;
            u64::try_from(seconds).ok().filter(|&s| s >= 60)
        });
    }
    Ok(opened)
}

fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

fn commit(job: Commit) -> Committed {
    let state = job.state.as_deref();
    let document = job.document.map(|save| {
        let result = (|| -> Result<[u8; 32]> {
            let bytes = document::compose(
                state.context("Nothing to save")?,
                &[(*document::METADATA, &job.metadata)],
            )?;
            if let Some(guard) = save.guard {
                if let Ok(current) = std::fs::read(&save.path) {
                    if document::hash(&current) != guard {
                        bail!(
                            "{} changed on disk since this walker last saved it. Save to replace it, or Save As to keep both.",
                            save.path.display()
                        );
                    }
                }
            }
            document::atomic(&save.path, &bytes)?;
            Ok(document::hash(&bytes))
        })();
        (save.path, save.user, result.map_err(|e| format!("{e:#}")))
    });
    let exports = job
        .exports
        .into_iter()
        .map(|path| {
            let result = state
                .context("Nothing to save")
                .and_then(|state| document::atomic(&path, state));
            (path, result.map_err(|e| format!("{e:#}")))
        })
        .collect();
    let saved = match &document {
        Some((path, _, Ok(_))) => Ok(Some(path.clone())),
        Some(_) => Err(()),
        None => Ok(None),
    };
    let snapshot = job.recovery.with_extension(SNAPSHOT);
    let link = job.recovery.with_extension(LINK);
    // Write the new record before removing the old, so a crash leaves one.
    let kept = match (job.keep, saved) {
        (Keep::Leave, _) | (Keep::Remove, Err(())) => None,
        (Keep::Remove, Ok(_)) => {
            let _ = remove(&snapshot);
            let _ = remove(&link);
            Some(Ok(()))
        }
        (
            Keep::Session {
                document,
                base,
                current,
            },
            saved,
        ) => {
            let holds = saved
                .ok()
                .flatten()
                .or(document.clone().filter(|_| current));
            let result = match holds {
                Some(document) => document::atomic(&link, document.to_string_lossy().as_bytes())
                    .and_then(|()| remove(&snapshot)),
                None => (|| {
                    let mut from = Vec::new();
                    if let (Some(document), Some(base)) = (document, base) {
                        from.extend_from_slice(&base);
                        from.extend_from_slice(document.to_string_lossy().as_bytes());
                    }
                    let bytes = document::compose(
                        state.context("Nothing to keep")?,
                        &[(*document::METADATA, &job.metadata), (*FROM, &from)],
                    )?;
                    document::atomic(&snapshot, &bytes)?;
                    remove(&link)
                })(),
            };
            Some(result.map_err(|e| format!("{e:#}")))
        }
    };
    let closed = job.close
        && document.as_ref().is_none_or(|(_, _, r)| r.is_ok())
        && kept.as_ref().is_none_or(Result::is_ok);
    Committed {
        id: job.id,
        revision: job.revision,
        document,
        exports,
        kept,
        close: job.close,
        closed,
    }
}

pub(crate) fn start() -> (Files, Receiver<Reply>) {
    let (send, receive) = mpsc::channel();
    let (responses, replies) = mpsc::channel();
    thread::Builder::new()
        .name("hachistep-files".into())
        .spawn(move || {
            for job in receive {
                let (id, result): (Id, Result<Reply>) = match job {
                    Job::Open {
                        id,
                        source,
                        firmware,
                        scratch,
                    } => (
                        id,
                        open(source, firmware).map(|opened| {
                            Reply::Opened(id, Box::new(Opened { scratch, ..opened }))
                        }),
                    ),
                    Job::ReadFirmware { id, firmware: path } => (
                        id,
                        firmware(&path).map(|firmware| Reply::FirmwareLoaded {
                            id,
                            firmware,
                            path,
                        }),
                    ),
                    Job::Write { id, path, bytes } => (
                        id,
                        document::atomic(&path, &bytes).map(|()| Reply::Written { id, path }),
                    ),
                    Job::Load { id, path } => (
                        id,
                        document::read(&path).map(|bytes| Reply::Loaded { id, bytes }),
                    ),
                    Job::Commit(job) => (job.id, Ok(Reply::Committed(Box::new(commit(*job))))),
                };
                let reply = result.unwrap_or_else(|error| Reply::Failed {
                    id,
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
