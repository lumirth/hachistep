use crate::{document, Id};
use anyhow::{bail, ensure, Context, Result};
use hs_core::{Machine, SaveStateInfo};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

/// Where a walker comes from.
#[derive(Clone)]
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
    /// A document or save state loaded untitled onto the first firmware
    /// although it names other firmware: the user's choice, which may crash.
    Forced(PathBuf),
    /// A document's or save state's EEPROM and sensor calibration, started
    /// untitled from power-on with the first firmware.
    Restarted(PathBuf),
}

/// Opening needs firmware none of the given files match: the firmware a
/// state without its flash names, or any firmware at all.
#[derive(Debug)]
pub(crate) struct NeedsFirmware;

impl std::fmt::Display for NeedsFirmware {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This file needs the firmware it was saved with")
    }
}

impl std::error::Error for NeedsFirmware {}

const SNAPSHOT: &str = "hachi";
const LINK: &str = "link";

/// A snapshot's private chunk: the SHA-256 of the document it continues, as
/// the session last read or wrote it, then that document's path. The
/// snapshot reopens as that document only while the file is unchanged.
const FROM: &[u8; 4] = b"from";

/// The desktop's metadata a source carries, read without opening it, for
/// placing its window before it opens.
pub fn metadata(source: &Source) -> Option<Vec<u8>> {
    let path = match source {
        Source::Document(path) | Source::State(path) => path.clone(),
        Source::Recovered(path) if path.extension().is_some_and(|e| e == "link") => {
            PathBuf::from(std::fs::read_to_string(path).ok()?)
        }
        Source::Recovered(path) => path.clone(),
        _ => return None,
    };
    let bytes = document::read(&path).ok()?;
    Some(document::chunk(&bytes, document::METADATA)).filter(|chunk| !chunk.is_empty())
}

/// The document a recovery snapshot was kept from, if any.
pub fn recovered_document(snapshot: &[u8]) -> Option<PathBuf> {
    let chunk = document::chunk(snapshot, FROM);
    let (_, document) = chunk.split_at_checked(32)?;
    Some(PathBuf::from(
        String::from_utf8_lossy(document).into_owned(),
    ))
}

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

/// A copy of the walker written elsewhere: a save state, or with
/// `metadata` a document.
pub struct Export {
    pub path: PathBuf,
    /// Include the firmware. Without it, the copy fails once the firmware
    /// has rewritten its own flash.
    pub flash: bool,
    pub metadata: Option<Vec<u8>>,
}

/// Every file one captured state goes to, in one job.
pub(crate) struct Commit {
    pub id: Id,
    pub revision: u64,
    pub state: Option<Vec<u8>>,
    /// The same state without the flash, when a file leaves it out.
    pub bare: Option<Result<Vec<u8>, String>>,
    pub metadata: Vec<u8>,
    pub document: Option<Save>,
    /// The document leaves out the firmware, as it did when opened.
    pub document_bare: bool,
    pub exports: Vec<Export>,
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
        firmware: Vec<PathBuf>,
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
    /// The firmware file the walker started from, when it read one.
    pub firmware: Option<PathBuf>,
    pub document: Option<PathBuf>,
    /// The document's digest as this session knows it.
    pub base: Option<[u8; 32]>,
    /// The document holds this walker.
    pub current: bool,
    /// The document left out the firmware, so its saves do too.
    pub document_bare: bool,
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
    NeedsFirmware(Id),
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

/// The first of `candidates` that holds `sha256`.
fn matching(candidates: &[PathBuf], sha256: [u8; 32]) -> Option<(PathBuf, Vec<u8>)> {
    candidates.iter().find_map(|path| {
        let bytes = firmware(path).ok()?;
        (document::hash(&bytes) == sha256).then(|| (path.clone(), bytes))
    })
}

fn open(source: Source, candidates: Vec<PathBuf>) -> Result<Opened> {
    let first = || -> Result<(PathBuf, Vec<u8>)> {
        let path = candidates.first().ok_or(NeedsFirmware)?;
        Ok((path.clone(), firmware(path)?))
    };
    let fresh = |machine, firmware| Opened {
        machine,
        firmware,
        document: None,
        base: None,
        current: false,
        document_bare: false,
        recovery: None,
        metadata: Vec::new(),
        behind: None,
        detached: None,
        scratch: false,
    };
    let (path, document, recovery) = match source {
        Source::Blank => {
            let (path, firmware) = first()?;
            let images = hs_core::Images::new(&firmware, &[0xff; 65_536])?;
            return Ok(fresh(Machine::new(&images)?, Some(path)));
        }
        Source::Eeprom(eeprom) => {
            let (path, firmware) = first()?;
            let machine = document::import_eeprom(&firmware, &eeprom)?;
            return Ok(fresh(machine, Some(path)));
        }
        Source::Forced(ref state) | Source::Restarted(ref state) => {
            let (path, firmware) = first()?;
            let bytes = document::read(state)?;
            let machine = match source {
                Source::Forced(_) => Machine::from_save_state_onto(&bytes, &firmware)?,
                _ => Machine::new(&hs_core::Images::recover_onto(&bytes, &firmware)?)?,
            };
            let mut opened = fresh(machine, Some(path));
            opened.metadata = document::chunk(&bytes, document::METADATA);
            return Ok(opened);
        }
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
            let (images, firmware) = match hs_core::Images::recover(&bytes, None) {
                Err(hs_core::Error::BadInput(_)) => {
                    let info = SaveStateInfo::inspect(&bytes)?;
                    let (path, firmware) =
                        matching(&candidates, info.firmware_sha256).ok_or(NeedsFirmware)?;
                    (
                        hs_core::Images::recover(&bytes, Some(&firmware))?,
                        Some(path),
                    )
                }
                images => (images?, None),
            };
            let mut opened = fresh(Machine::new(&images)?, firmware);
            opened.metadata = document::chunk(&bytes, document::METADATA);
            opened.recovery = Some(path.with_extension(""));
            return Ok(opened);
        }
    };
    let bytes = document::read(&path)?;
    let info = SaveStateInfo::inspect(&bytes)?;
    // A firmware file is needed only by a state without its flash.
    let (firmware_path, firmware) = if info.flash {
        (None, None)
    } else {
        let (path, bytes) = matching(&candidates, info.firmware_sha256).ok_or(NeedsFirmware)?;
        (Some(path), Some(bytes))
    };
    let machine = Machine::from_save_state(&bytes, firmware.as_deref())?;
    let mut opened = fresh(machine, firmware_path);
    opened.metadata = document::chunk(&bytes, document::METADATA);
    opened.recovery = recovery;
    opened.current = document.is_some();
    opened.document_bare = document.is_some() && !info.flash;
    opened.base = document.is_some().then(|| document::hash(&bytes));
    opened.document = document;
    if let Some((base, document)) = document::chunk(&bytes, FROM).split_at_checked(32) {
        let document = PathBuf::from(String::from_utf8_lossy(document).into_owned());
        let saved = document::read(&document).ok();
        if let Some(saved) = saved.filter(|saved| document::hash(saved)[..] == *base) {
            opened.base = Some(base.try_into().unwrap());
            opened.document = Some(document);
            opened.document_bare = SaveStateInfo::inspect(&saved).is_ok_and(|info| !info.flash);
        } else {
            opened.detached = Some(document);
        }
    }
    // Only retail firmware has a clock to catch up.
    if crate::runs_retail(&opened.machine) {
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
    let bare = job.bare.as_ref().and_then(|bare| bare.as_deref().ok());
    let document = job.document.map(|save| {
        let result = (|| -> Result<[u8; 32]> {
            // A document that left out the firmware keeps it out, unless the
            // firmware has rewritten its flash since.
            let state = bare.filter(|_| job.document_bare).or(state);
            let bytes = document::compose(
                state.context("Nothing to save")?,
                &[(*document::METADATA, &job.metadata)],
            )?;
            if let Some(guard) = save.guard {
                if let Ok(current) = std::fs::read(&save.path) {
                    if document::hash(&current) != guard {
                        bail!(
                            "{} changed on disk after it was last saved here. Save to replace it, or Save As to keep both.",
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
        .map(|export| {
            let result = (|| -> Result<()> {
                let state = match (&job.bare, export.flash) {
                    (_, true) => state.context("Nothing to save")?,
                    (Some(Ok(bare)), false) => bare,
                    (Some(Err(error)), false) => bail!("{error}"),
                    (None, false) => bail!("Nothing to save"),
                };
                match &export.metadata {
                    Some(metadata) => document::atomic(
                        &export.path,
                        &document::compose(state, &[(*document::METADATA, metadata)])?,
                    ),
                    None => document::atomic(&export.path, state),
                }
            })();
            (export.path, result.map_err(|e| format!("{e:#}")))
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
                let reply = result.unwrap_or_else(|error| {
                    if error.is::<NeedsFirmware>() {
                        Reply::NeedsFirmware(id)
                    } else {
                        Reply::Failed {
                            id,
                            error: format!("{error:#}"),
                        }
                    }
                });
                if responses.send(reply).is_err() {
                    break;
                }
            }
        })
        .expect("create file worker");
    (Files(send), replies)
}
