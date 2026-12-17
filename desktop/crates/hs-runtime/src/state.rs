use crate::{motion::Motion, Id, Session, Undoable, Worker};
use anyhow::{ensure, Context, Result};
use hs_core::{Buttons, Machine};

/// A walker as it was before a state or firmware loaded, for undoing the
/// load. It stays in memory.
pub(crate) struct Undo {
    machine: Machine,
    motion: Motion,
    next_motion: hs_core::Time,
    reset_release: Option<hs_core::Time>,
    pub kind: Undoable,
}

impl Session {
    /// Put `to` in place, paused with nothing held, and return what was.
    fn swap(&mut self, to: Undo, rate: u32) -> Result<Undo> {
        let from = Undo {
            machine: std::mem::replace(&mut self.machine, to.machine),
            motion: std::mem::replace(&mut self.motion, to.motion),
            next_motion: std::mem::replace(&mut self.next_motion, to.next_motion),
            reset_release: std::mem::replace(&mut self.reset_release, to.reset_release),
            kind: Undoable::LoadState,
        };
        self.flash_checked = None;
        self.motion_samples.clear();
        self.activity.clear();
        self.paused = true;
        self.fast = false;
        self.turbo_toggle = false;
        self.inputs.clear();
        self.keyboard = Buttons::RELEASED;
        self.gamepads.clear();
        self.release_held();
        self.behind = None;
        self.revision += 1;
        self.reanchor();
        self.clear_audio(rate)?;
        Ok(from)
    }

    /// Cold-boot `machine`, firmware just loaded into this walker's
    /// persistent images, running or paused as before. The reload can be
    /// undone.
    pub(crate) fn reload(&mut self, machine: Machine, rate: u32) -> Result<()> {
        let paused = self.paused;
        let loaded = Undo {
            next_motion: machine.now(),
            machine,
            motion: self.motion.clone(),
            reset_release: None,
            kind: Undoable::LoadState,
        };
        let mut before = self.swap(loaded, rate)?;
        before.kind = Undoable::ReloadFirmware;
        self.undo = Some(Box::new(before));
        self.paused = paused;
        Ok(())
    }
}

impl Worker {
    /// Load a save state into this walker, paused and unlinked; a peer runs
    /// on. The state must come from the firmware this walker started from;
    /// one without its flash runs this walker's. The load can be undone.
    pub(crate) fn restore(&mut self, id: Id, bytes: &[u8]) -> Result<()> {
        let session = self.sessions.get(&id).context("Open firmware first")?;
        let info = hs_core::SaveStateInfo::inspect(bytes)?;
        ensure!(
            info.firmware_sha256 == session.machine.firmware_origin(),
            "This state was saved with different firmware"
        );
        let machine = if info.flash {
            Machine::from_save_state(bytes, None)?
        } else {
            let flash = session.machine.images().flash;
            Machine::from_save_state(bytes, Some(&flash[..])).context(
                "This state leaves out its firmware, and the firmware has rewritten its own flash since",
            )?
        };
        self.disconnect(id)?;
        let session = self.sessions.get_mut(&id).unwrap();
        let loaded = Undo {
            next_motion: machine.now(),
            machine,
            motion: session.motion.clone(),
            reset_release: None,
            kind: Undoable::LoadState,
        };
        let before = session.swap(loaded, self.sound.rate)?;
        session.undo = Some(Box::new(before));
        Ok(())
    }

    /// Undo the last state or firmware load, and say which it was.
    pub(crate) fn undo_load(&mut self, id: Id) -> Result<Undoable> {
        let undo = self
            .sessions
            .get_mut(&id)
            .and_then(|session| session.undo.take())
            .context("Nothing to undo")?;
        let kind = undo.kind;
        self.disconnect(id)?;
        let rate = self.sound.rate;
        self.sessions.get_mut(&id).unwrap().swap(*undo, rate)?;
        Ok(kind)
    }
}
