//! The CPU chunk of a save state.
use super::*;
use crate::save_state::require;

impl Cpu {
    pub(crate) const SAVE_STATE_SIZE: usize = 37;
    /// Whether the CPU can be captured: between instructions, with no
    /// interrupt being accepted, holding the word memory has at the PC
    /// (`code`), which is what a reader fetches. A sleeping CPU fetches
    /// afresh when it wakes, so what it holds doesn't matter.
    pub(crate) fn capturable(&self, code: Option<u16>, sleeping: bool) -> bool {
        self.between_instructions()
            && self.accepted_vector.is_none()
            && (sleeping || self.prefetch.get() == code.map(|word| (self.registers.pc, word)))
    }
    /// Registers and interrupt deferral; `mode` fills byte 35. An
    /// instruction begun without an access yet is saved from its origin.
    pub(crate) fn save_state(
        &self,
        mode: u8,
        code: Option<u16>,
        sleeping: bool,
    ) -> Result<[u8; Self::SAVE_STATE_SIZE], Error> {
        if !self.capturable(code, sleeping) {
            return Err(crate::Error::Busy("an instruction"));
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
        Ok(b)
    }
    /// The CPU from its chunk, holding `code`, the word at its PC, as
    /// fetched ahead.
    pub(crate) fn load_state(b: &[u8], sleeping: bool, code: Option<u16>) -> Result<Self, Error> {
        let registers = Registers {
            er: core::array::from_fn(|i| {
                u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().expect("sized"))
            }),
            pc: u16::from_le_bytes([b[32], b[33]]),
            ccr: b[34],
        };
        let interrupt_delay = b[36];
        require(
            interrupt_delay <= 1 && registers.pc & 1 == 0,
            "invalid saved CPU state",
        )?;
        let prefetch = Prefetch::from_saved(code.map(|word| (registers.pc, word)));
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
