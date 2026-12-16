//! Shared ripple-divider phase with monotonic edge ordinals. Resetting a
//! divider changes its phase without rewinding an owner's consumed-edge count.
use crate::{error::Error, time::TimeError};

#[derive(borsh::BorshSerialize, borsh::BorshDeserialize, Clone, Debug, PartialEq, Eq)]
pub(super) struct Prescaler<const N: usize> {
    anchor: u64,
    phase: u16,
    emitted: [u64; N],
    running: bool,
}
impl<const N: usize> Prescaler<N> {
    pub fn new() -> Self {
        Self {
            anchor: 0,
            phase: 0,
            emitted: [0; N],
            running: true,
        }
    }
    pub fn running(&self) -> bool {
        self.running
    }
    fn elapsed(&self, parent: u64) -> u64 {
        if self.running {
            parent.saturating_sub(self.anchor)
        } else {
            0
        }
    }
    pub fn ticks(&self, parent: u64, shift: u32) -> u64 {
        self.emitted[shift as usize - 1] + Self::crossings(self.phase, self.elapsed(parent), shift)
    }
    pub fn high(&self, parent: u64, shift: u32) -> bool {
        u64::from(self.phase).wrapping_add(self.elapsed(parent)) & (1 << (shift - 1)) == 0
    }
    pub fn next_transition(&self, parent: u64, shift: u32) -> Result<u64, Error> {
        let half = 1 << (shift - 1);
        let phase = u64::from(self.phase).wrapping_add(self.elapsed(parent));
        parent
            .checked_add(half - (phase & (half - 1)))
            .ok_or_else(|| TimeError::Overflow.into())
    }
    pub fn parent_edge(&self, tick: u64, shift: u32) -> Result<u64, Error> {
        let count = tick
            .checked_sub(self.emitted[shift as usize - 1])
            .ok_or(TimeError::Reversed)?;
        let remainder = u64::from(self.phase) & ((1 << shift) - 1);
        // A loaded divider's period may have begun before parent edge zero.
        count
            .checked_mul(1 << shift)
            .and_then(|n| self.anchor.checked_add(n))
            .and_then(|v| v.checked_sub(remainder))
            .ok_or_else(|| TimeError::Overflow.into())
    }
    fn crossings(phase: u16, elapsed: u64, shift: u32) -> u64 {
        let mask = (1 << shift) - 1;
        (elapsed >> shift) + (((u64::from(phase) & mask) + (elapsed & mask)) >> shift)
    }
    fn settle(&mut self, parent: u64) {
        let elapsed = self.elapsed(parent);
        for (i, emitted) in self.emitted.iter_mut().enumerate() {
            *emitted += Self::crossings(self.phase, elapsed, (i + 1) as u32);
        }
        self.phase = (u64::from(self.phase).wrapping_add(elapsed) & ((1 << N) - 1)) as u16;
        self.anchor = parent;
    }
    pub fn reset(&mut self, parent: u64) {
        self.settle(parent);
        self.phase = 0;
    }
    pub fn set_running(&mut self, running: bool, parent: u64, clear_on_stop: bool) -> bool {
        if self.running == running {
            return false;
        }
        self.settle(parent);
        self.running = running;
        if !running && clear_on_stop {
            self.phase = 0;
        }
        true
    }
}

impl<const N: usize> Prescaler<N> {
    pub(super) fn validate(&self, parent: u64) -> Result<(), Error> {
        crate::state::require(
            self.phase < (1 << N)
                && self.anchor <= parent
                // A loaded divider starts part-way through its count.
                && self
                    .emitted
                    .iter()
                    .enumerate()
                    .all(|(i, n)| *n <= (self.anchor + (1 << N)) >> (i + 1)),
            "invalid divider phase",
        )
    }
}

impl<const N: usize> Prescaler<N> {
    /// The divider's count at parent edge `parent`.
    pub fn position(&self, parent: u64) -> u16 {
        (u64::from(self.phase).wrapping_add(self.elapsed(parent)) & ((1 << N) - 1)) as u16
    }
    /// Start counting from `position` at parent edge `parent`.
    pub fn place(&mut self, parent: u64, position: u16) {
        self.settle(parent);
        self.phase = position & ((1 << N) - 1) as u16;
    }
}
