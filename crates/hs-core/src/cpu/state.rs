//! Saved CPU work, independent of executor layout.
use super::*;
use crate::state::require;
use borsh::{BorshDeserialize, BorshSerialize};

#[derive(BorshSerialize, BorshDeserialize)]
pub(crate) struct SavedCpu {
    registers: Registers,
    prefetch: Option<(u16, u16)>,
    interrupt_deferral: u8,
    instruction_address: u16,
    exception_notification: Option<u8>,
    progress: Progress,
    /// Results of the physical operations the unfinished work already completed.
    completed: Vec<u16>,
}
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy)]
#[repr(u8)]
#[borsh(use_discriminant = true)]
enum Progress {
    InstructionBoundary = 0,
    Sleeping = 1,
    ResetEntry = 2,
    Instruction = 3,
    ExceptionEntry {
        vector: u8,
        preceded_by: Preceding,
        saved_pc: u16,
        saved_ccr: u8,
    } = 4,
    CopyPairs {
        word_count: bool,
    } = 5,
}
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy)]
#[repr(u8)]
#[borsh(use_discriminant = true)]
enum Preceding {
    DiscardedFetch = 0,
    Trap = 1,
    Sleep = 2,
}
impl Cpu {
    pub(crate) fn save(&self) -> Result<SavedCpu, Error> {
        let progress = match self.state {
            State::Boundary => Progress::InstructionBoundary,
            State::Sleeping => Progress::Sleeping,
            State::Busy(Work::Reset) => Progress::ResetEntry,
            State::Busy(Work::Instruction) => Progress::Instruction,
            State::Busy(Work::Exception {
                vector,
                entry,
                pc,
                ccr,
            }) => Progress::ExceptionEntry {
                vector,
                preceded_by: match entry {
                    Entry::Fetch => Preceding::DiscardedFetch,
                    Entry::Trap => Preceding::Trap,
                    Entry::Sleep => Preceding::Sleep,
                },
                saved_pc: pc,
                saved_ccr: ccr,
            },
            State::Busy(Work::Copy { word_count }) => Progress::CopyPairs { word_count },
        };
        Ok(SavedCpu {
            registers: self.registers,
            prefetch: self.prefetch.get(),
            interrupt_deferral: self.interrupt_delay,
            instruction_address: self.instruction_pc,
            exception_notification: self.accepted_vector,
            progress,
            completed: self.completed.values[..usize::from(self.completed.count)].to_vec(),
        })
    }
}
impl SavedCpu {
    pub(crate) fn restore(self, faulted: bool) -> Result<Cpu, Error> {
        require(
            self.interrupt_deferral <= 1
                && self.registers.pc & 1 == 0
                && self.instruction_address & 1 == 0
                && self.prefetch.is_none_or(|(a, _)| a & 1 == 0)
                && self.exception_notification.is_none_or(|v| v < 64)
                && self.completed.len() <= COMPLETED,
            "invalid saved CPU state",
        )?;
        let state = match self.progress {
            Progress::InstructionBoundary => State::Boundary,
            Progress::Sleeping => State::Sleeping,
            Progress::ResetEntry => State::Busy(Work::Reset),
            Progress::Instruction => State::Busy(Work::Instruction),
            Progress::ExceptionEntry {
                vector,
                preceded_by,
                saved_pc,
                saved_ccr,
            } => {
                require(vector < 64 && saved_pc & 1 == 0, "invalid saved exception")?;
                State::Busy(Work::Exception {
                    vector,
                    entry: match preceded_by {
                        Preceding::DiscardedFetch => Entry::Fetch,
                        Preceding::Trap => Entry::Trap,
                        Preceding::Sleep => Entry::Sleep,
                    },
                    pc: saved_pc,
                    ccr: saved_ccr,
                })
            }
            Progress::CopyPairs { word_count } => {
                require(
                    Cpu::copy_count(&self.registers, word_count) != 0,
                    "copy without remaining bytes",
                )?;
                State::Busy(Work::Copy { word_count })
            }
        };
        require(
            matches!(state, State::Busy(_)) || self.completed.is_empty(),
            "completed accesses without unfinished work",
        )?;
        let mut values = [0; COMPLETED];
        values[..self.completed.len()].copy_from_slice(&self.completed);
        let cpu = Cpu {
            registers: self.registers,
            state,
            prefetch: Prefetch::from_saved(self.prefetch),
            interrupt_delay: self.interrupt_deferral,
            instruction_pc: self.instruction_address,
            accepted_vector: self.exception_notification,
            origin: Origin::new(
                &self.registers,
                Prefetch::from_saved(self.prefetch),
                self.interrupt_deferral,
            ),
            completed: Completed {
                values,
                count: self.completed.len() as u8,
                replayed: 0,
            },
            memo: memo::DecodeMemo::empty(),
            code: direct::Code::empty(),
            repetition: repetition::Repetition::new(),
            retired: 0,
            interrupt_entries: 0,
        };
        // Replaying the completed accesses must leave the work unfinished: at
        // a further physical operation or an admission point.
        if matches!(state, State::Busy(_)) {
            let mut probe = cpu.clone();
            match probe.execute(&mut Projection {
                interrupt: None,
                admit: false,
            }) {
                Err(Stop::Request(_)) | Err(Stop::Sample) => {}
                Err(Stop::Core(_)) if faulted => {}
                _ => return Err(Error::State("saved CPU progress is not unfinished work")),
            }
        }
        Ok(cpu)
    }
}

impl Cpu {
    pub(crate) const SAVE_STATE_SIZE: usize = 42;
    /// Registers, then interrupt deferral and the retained next fetch;
    /// `mode` fills byte 35.
    /// An instruction begun without an access yet is saved from its origin.
    /// Whether the CPU can be captured: between instructions, with no
    /// interrupt being accepted.
    pub(crate) fn capturable(&self) -> bool {
        self.between_instructions() && self.accepted_vector.is_none()
    }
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
            _ => return Err(Error::State("save-state flag is neither 0 nor 1")),
        };
        SavedCpu {
            registers,
            prefetch,
            interrupt_deferral: b[36],
            instruction_address: registers.pc,
            exception_notification: None,
            progress: if sleeping {
                Progress::Sleeping
            } else {
                Progress::InstructionBoundary
            },
            completed: Vec::new(),
        }
        .restore(false)
    }
}
