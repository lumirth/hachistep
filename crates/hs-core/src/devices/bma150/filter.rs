//! Power-of-two moving averages over actual ADC samples. Retaining 64 samples
//! allows a bandwidth change to select a new window without inventing history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Filter {
    history: [[i16; 64]; 3],
    next: [u8; 3],
    count: [u8; 3],
    sum: [i32; 3],
    shift: u8,
}
impl Filter {
    pub(super) fn new(bandwidth: u8) -> Self {
        Self {
            history: [[0; 64]; 3],
            next: [0; 3],
            count: [0; 3],
            sum: [0; 3],
            shift: 6 - bandwidth.min(6),
        }
    }
    pub(super) fn window(&self) -> usize {
        1 << self.shift
    }
    pub(super) fn select(&mut self, bandwidth: u8) {
        let shift = 6 - bandwidth.min(6);
        if shift == self.shift {
            return;
        }
        self.shift = shift;
        for axis in 0..3 {
            self.sum[axis] = (0..self.window().min(usize::from(self.count[axis])))
                .map(|n| {
                    i32::from(self.history[axis][(usize::from(self.next[axis]) + 63 - n) & 63])
                })
                .sum();
        }
    }
    pub(super) fn push(&mut self, axis: usize, code: i16) -> i16 {
        let next = usize::from(self.next[axis]);
        let window = self.window();
        if usize::from(self.count[axis]) >= window {
            self.sum[axis] -= i32::from(self.history[axis][(next + 64 - window) & 63]);
        }
        self.sum[axis] += i32::from(code);
        self.history[axis][next] = code;
        self.next[axis] = ((next + 1) & 63) as u8;
        self.count[axis] = (self.count[axis] + 1).min(64);
        if usize::from(self.count[axis]) < window {
            code
        } else {
            (self.sum[axis] >> self.shift) as i16
        }
    }
}

impl Filter {
    /// Fill an axis's history as if every recent sample had been `code`.
    pub(super) fn prime(&mut self, axis: usize, code: i16) {
        self.history[axis] = [code; 64];
        self.next[axis] = 0;
        self.count[axis] = 64;
        self.sum[axis] = i32::from(code) << self.shift;
    }
    pub(super) fn rebuild(&mut self) -> Result<(), crate::Error> {
        crate::save_state::require(
            self.shift <= 6
                && self.next.iter().all(|n| *n < 64)
                && self.count.iter().all(|n| *n <= 64)
                && self
                    .history
                    .iter()
                    .flatten()
                    .all(|v| (-512..=511).contains(v)),
            "invalid sensor filter history",
        )?;
        for axis in 0..3 {
            self.sum[axis] = (0..self.window().min(usize::from(self.count[axis])))
                .map(|n| {
                    i32::from(self.history[axis][(usize::from(self.next[axis]) + 63 - n) & 63])
                })
                .sum();
        }
        Ok(())
    }
}

impl Filter {
    pub(super) const SAVE_STATE_SIZE: usize = 3 * (1 + 64 * 2);
    /// Each axis's sample count and last 64 samples, oldest first.
    pub(super) fn save_state(&self, b: &mut Vec<u8>) {
        for axis in 0..3 {
            b.push(self.count[axis]);
            for n in 0..64 {
                let code = self.history[axis][(usize::from(self.next[axis]) + n) & 63];
                b.extend_from_slice(&code.to_le_bytes());
            }
        }
    }
    pub(super) fn load_state(&mut self, b: &[u8]) -> Result<(), crate::Error> {
        for (axis, b) in b.chunks(1 + 64 * 2).take(3).enumerate() {
            self.next[axis] = 0;
            self.count[axis] = b[0];
            for (slot, code) in b[1..].chunks(2).enumerate() {
                self.history[axis][slot] = i16::from_le_bytes([code[0], code[1]]);
            }
        }
        self.rebuild()
    }
}
