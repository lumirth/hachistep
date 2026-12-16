use crate::{motion::Motion, optical::Link, Id, Worker};
use anyhow::{ensure, Context, Result};
use hs_core::Machine;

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

    /// Load a save state into this walker. The state must come from the
    /// firmware this walker started from; one without its flash runs this
    /// walker's. The load can be undone.
    /// Load a slot, reporting whether it continues exactly.
    pub(crate) fn restore(&mut self, id: Id, bytes: &[u8]) -> Result<bool> {
        let session = self.sessions.get(&id).context("Open firmware first")?;
        let info = hs_core::SaveStateInfo::inspect(bytes)?;
        ensure!(
            info.firmware_sha256 == session.machine.firmware_origin(),
            "This state comes from other firmware than this walker runs"
        );
        let machine = if info.flash {
            Machine::from_save_state(bytes, None)?
        } else {
            let flash = session.machine.images().flash;
            Machine::from_save_state(bytes, Some(&flash[..])).context(
                "This state leaves out its firmware, and this walker's flash has changed",
            )?
        };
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
        Ok(info.exact())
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
