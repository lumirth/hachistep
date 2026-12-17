use crate::{motion::Motion, Id, Session, Worker};
use anyhow::{ensure, Context, Result};
use hs_core::{Buttons, Machine};

/// A walker as it was before a state loaded, for undoing the load. It
/// stays in memory.
pub(crate) struct Undo {
    machine: Machine,
    motion: Motion,
    next_motion: hs_core::Time,
    reset_release: Option<hs_core::Time>,
}

impl Session {
    /// Put `to` in place, paused with nothing held, and return what was.
    fn swap(&mut self, to: Undo, rate: u32) -> Result<Undo> {
        let from = Undo {
            machine: std::mem::replace(&mut self.machine, to.machine),
            motion: std::mem::replace(&mut self.motion, to.motion),
            next_motion: std::mem::replace(&mut self.next_motion, to.next_motion),
            reset_release: std::mem::replace(&mut self.reset_release, to.reset_release),
        };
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
        self.disconnect(id)?;
        let session = self.sessions.get_mut(&id).unwrap();
        let loaded = Undo {
            next_motion: machine.now(),
            machine,
            motion: session.motion.clone(),
            reset_release: None,
        };
        let before = session.swap(loaded, self.sound.rate)?;
        session.undo = Some(Box::new(before));
        Ok(())
    }

    pub(crate) fn undo_load(&mut self, id: Id) -> Result<()> {
        let undo = self
            .sessions
            .get_mut(&id)
            .and_then(|session| session.undo.take())
            .context("No state load to undo")?;
        self.disconnect(id)?;
        let rate = self.sound.rate;
        self.sessions.get_mut(&id).unwrap().swap(*undo, rate)?;
        Ok(())
    }
}
