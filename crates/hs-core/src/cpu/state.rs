//! The CPU chunk of a save state.
use super::*;
use crate::state::require;

impl Cpu {
    pub(crate) const SAVE_STATE_SIZE: usize = 42;
    /// Whether the CPU can be captured: between instructions, with no
    /// interrupt being accepted.
    pub(crate) fn capturable(&self) -> bool {
        self.between_instructions() && self.accepted_vector.is_none()
    }
    /// Registers, then interrupt deferral and the retained next fetch;
    /// `mode` fills byte 35. An instruction begun without an access yet is
    /// saved from its origin.
    pub(crate) fn save_state(&self, mode: u8) -> Result<[u8; Self::SAVE_STATE_SIZE], Error> {
        if !self.capturable() {
            return Err(crate::save_state::busy("an instruction"));
        }
        let mut origin;
        let cpu = if matches!(self.state, State::Busy(_)) {
            origin = self.clone();
            origin.suspend();
            &origin
        } else {
            self
        };
        cpu.write_state(mode)
    }
    fn write_state(&self, mode: u8) -> Result<[u8; Self::SAVE_STATE_SIZE], Error> {
        let mut b = [0; Self::SAVE_STATE_SIZE];
        for (i, er) in self.registers.er.iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&er.to_le_bytes());
        }
        b[32..34].copy_from_slice(&self.registers.pc.to_le_bytes());
        b[34] = self.registers.ccr;
        b[35] = mode;
        b[36] = self.interrupt_delay;
        if let Some((address, word)) = self.prefetch.get() {
            b[37] = 1;
            b[38..40].copy_from_slice(&address.to_le_bytes());
            b[40..42].copy_from_slice(&word.to_le_bytes());
        }
        Ok(b)
    }
    pub(crate) fn load_state(b: &[u8], sleeping: bool) -> Result<Self, Error> {
        let registers = Registers {
            er: core::array::from_fn(|i| {
                u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().expect("sized"))
            }),
            pc: u16::from_le_bytes([b[32], b[33]]),
            ccr: b[34],
        };
        let prefetch = match b[37] {
            0 => None,
            1 => Some((
                u16::from_le_bytes([b[38], b[39]]),
                u16::from_le_bytes([b[40], b[41]]),
            )),
            _ => return Err(Error::Corrupt("save-state flag is neither 0 nor 1")),
        };
        let interrupt_delay = b[36];
        require(
            interrupt_delay <= 1
                && registers.pc & 1 == 0
                && prefetch.is_none_or(|(address, _)| address & 1 == 0),
            "invalid saved CPU state",
        )?;
        let prefetch = Prefetch::from_saved(prefetch);
        Ok(Cpu {
            registers,
            state: if sleeping {
                State::Sleeping
            } else {
                State::Boundary
            },
            prefetch,
            interrupt_delay,
            instruction_pc: registers.pc,
            accepted_vector: None,
            origin: Origin::new(&registers, prefetch, interrupt_delay),
            completed: Completed {
                values: [0; COMPLETED],
                count: 0,
                replayed: 0,
            },
            memo: memo::DecodeMemo::empty(),
            code: direct::Code::empty(),
            repetition: repetition::Repetition::new(),
            retired: 0,
            interrupt_entries: 0,
        })
    }
}
