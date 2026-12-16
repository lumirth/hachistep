use crate::{motion::Motion, optical::Link, Id, Worker};
use anyhow::{ensure, Context, Result};
use hs_core::Machine;
use std::path::{Path, PathBuf};

pub fn slot_path(eeprom: &Path, slot: u8) -> PathBuf {
    let mut directory = eeprom.as_os_str().to_owned();
    directory.push(".states");
    PathBuf::from(directory).join(format!("slot-{slot}.pwstate"))
}

pub(crate) fn slots(eeprom: &Path) -> [Option<u64>; 10] {
    std::array::from_fn(|index| {
        let metadata = std::fs::metadata(slot_path(eeprom, index as u8 + 1)).ok()?;
        if !metadata.is_file() {
            return None;
        }
        Some(
            metadata
                .modified()
                .ok()
                .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |age| age.as_secs()),
        )
    })
}

/// A walker as it was, for undoing a load. It stays in memory.
pub(crate) struct PendingSession {
    pub machine: Machine,
    pub motion: Motion,
    pub next_motion: hs_core::Time,
    pub reset_release: Option<hs_core::Time>,
}

pub(crate) struct RestorePoint {
    pub sessions: Vec<(Id, PendingSession)>,
    pub link: Option<Link>,
    pub paused: bool,
}

impl RestorePoint {
    pub fn contains(&self, id: Id) -> bool {
        self.sessions.iter().any(|(member, _)| *member == id)
    }
}

impl Worker {
    pub(crate) fn capture_point(&self, id: Id) -> Result<RestorePoint> {
        let link = self
            .links
            .iter()
            .find(|link| link.ids.contains(&id))
            .cloned();
        let ids = link
            .as_ref()
            .map(|link| link.ids.to_vec())
            .unwrap_or_else(|| vec![id]);
        let sessions = ids
            .into_iter()
            .map(|id| {
                Ok((
                    id,
                    self.sessions
                        .get(&id)
                        .context("Open firmware first")?
                        .capture_state(),
                ))
            })
            .collect::<Result<_>>()?;
        Ok(RestorePoint {
            sessions,
            link,
            paused: self.sessions[&id].paused,
        })
    }

    /// Load a save state into this walker. It runs from the state's own
    /// flash when it has one; either way the state must name this walker's
    /// firmware. The load can be undone.
    pub(crate) fn restore(&mut self, id: Id, bytes: &[u8]) -> Result<()> {
        let session = self.sessions.get(&id).context("Open firmware first")?;
        let machine = Machine::from_save_state(bytes, Some(&session.firmware))?;
        let loaded = PendingSession {
            next_motion: machine.now(),
            machine,
            motion: session.motion.clone(),
            reset_release: None,
        };
        let undo = self.capture_point(id)?;
        self.apply_point(
            id,
            RestorePoint {
                sessions: vec![(id, loaded)],
                link: None,
                paused: true,
            },
        )?;
        for (member, _) in &undo.sessions {
            self.forget_undo(*member);
        }
        self.undos.insert(id, undo);
        Ok(())
    }

    fn apply_point(&mut self, id: Id, point: RestorePoint) -> Result<()> {
        ensure!(
            point
                .sessions
                .iter()
                .all(|(member, _)| self.sessions.contains_key(member)),
            "A player in this state has closed"
        );
        self.disconnect(id)?;
        let linked = point.link.is_some();
        for (member, saved) in point.sessions {
            self.disconnect(member)?;
            self.sessions
                .get_mut(&member)
                .unwrap()
                .restore(saved, self.sound.rate, linked)?;
            self.sessions.get_mut(&member).unwrap().paused = point.paused;
        }
        if let Some(mut link) = point.link {
            link.prediction = [None, None];
            self.links.push(link);
        }
        Ok(())
    }

    pub(crate) fn undo_load(&mut self, id: Id) -> Result<()> {
        let key = self
            .undos
            .iter()
            .find(|(_, point)| point.contains(id))
            .map(|(key, _)| *key)
            .context("No state load to undo")?;
        let point = self.undos.remove(&key).unwrap();
        self.apply_point(id, point)
    }

    pub(crate) fn forget_undo(&mut self, id: Id) {
        self.undos.retain(|_, point| !point.contains(id));
    }
}
