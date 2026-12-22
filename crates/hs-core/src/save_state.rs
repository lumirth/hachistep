//! What each component contributes to a save state (docs/save-state.md):
//! register cells, hidden counters and latches, and refusals while work is in
//! flight. The chunk encoding lives with the machine.
use crate::{error::Error, time::Time};

pub(crate) const IO_SIZE: usize = 384;

/// The register cells at 0xF000–0xF0FF and 0xFF80–0xFFFF, as the CPU reads them.
#[derive(Clone)]
pub(crate) struct Io(pub [u8; IO_SIZE]);
impl Io {
    pub fn index(address: u16) -> usize {
        match address {
            0xf000..=0xf0ff => usize::from(address - 0xf000),
            _ => 0x100 + usize::from(address.wrapping_sub(0xff80) & 0x7f),
        }
    }
    pub fn address(index: usize) -> u16 {
        if index < 0x100 {
            0xf000 + index as u16
        } else {
            0xff80 + (index - 0x100) as u16
        }
    }
    pub fn get(&self, address: u16) -> u8 {
        self.0[Self::index(address)]
    }
    pub fn word(&self, address: u16) -> u16 {
        u16::from_be_bytes([self.get(address), self.get(address + 1)])
    }
}

/// State the hardware manuals describe that no register shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Hidden {
    pub prescaler_s: u16,
    pub prescaler_w: u16,
    pub rtc_phase: u16,
    pub watchdog_divider: u16,
    pub aec_position: u16,
    pub aec_high: bool,
    pub aec_duty: u16,
    pub timer_b1_reload: u8,
    pub timer_w_outputs: u8,
    /// Output latches behind PDR1, PDR3, PDR8 and PDR9.
    pub port_latches: [u8; 4],
    pub ssu_sol_protected: bool,
    pub sci_counter: u16,
    pub sci_level: bool,
    pub sci_halves: u8,
    /// Watch clock cycles since its last φw/4 edge.
    pub watch_phase: u8,
    /// Flags read as set and awaiting a clearing write: SSSR, SSR, ICSR,
    /// TSRW, ECCSR, TCSRWD2.
    pub seen: [u8; 6],
    /// Comparators: bits 0–1 armed, 2–3 baseline, 4–5 read as set.
    pub comparators: u8,
    /// Main, watch and on-chip oscillators: the time to each one's next
    /// edge, or zero while it is stopped or its phase is unknown. Recorded
    /// in the `hosc` refinement, not in `HIDN`.
    pub phases: [Phase; 3],
    /// Edges since the last one that every divider of a clock counts from:
    /// φosc modulo 64, φw modulo 8 and φrosc modulo 32. Recorded after the
    /// phases in `hosc`.
    pub dividers: [u8; 3],
    /// Main, watch and on-chip oscillators: the time until each starting one
    /// oscillates, or zero.
    pub starting: [u128; 3],
    /// Whether the main crystal's next start is from cold, after supply loss.
    pub cold_main: bool,
}
/// When an oscillator's next edge comes: `ahead` units of 2^-64 s after
/// capture, plus `fraction`/frequency of a unit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Phase {
    pub ahead: u64,
    pub fraction: u64,
}
impl Phase {
    /// The `hosc` refinement: each oscillator's phase.
    pub const OSCILLATORS: usize = 48;
    pub fn encode_all(phases: &[Phase; 3]) -> Vec<u8> {
        let mut b = Vec::with_capacity(Self::OSCILLATORS);
        for phase in phases {
            b.extend_from_slice(&phase.ahead.to_le_bytes());
            b.extend_from_slice(&phase.fraction.to_le_bytes());
        }
        b
    }
    pub fn decode_all(b: &[u8]) -> [Phase; 3] {
        let u64_at = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().expect("sized"));
        core::array::from_fn(|i| Phase {
            ahead: u64_at(i * 16),
            fraction: u64_at(i * 16 + 8),
        })
    }
}
impl Hidden {
    pub const SIZE: usize = 81;
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut b = [0; Self::SIZE];
        b[0..2].copy_from_slice(&self.prescaler_s.to_le_bytes());
        b[2..4].copy_from_slice(&self.prescaler_w.to_le_bytes());
        b[4..6].copy_from_slice(&self.rtc_phase.to_le_bytes());
        b[6..8].copy_from_slice(&self.watchdog_divider.to_le_bytes());
        b[8..10].copy_from_slice(&self.aec_position.to_le_bytes());
        b[10] = u8::from(self.aec_high);
        b[11..13].copy_from_slice(&self.aec_duty.to_le_bytes());
        b[13] = self.timer_b1_reload;
        b[14] = self.timer_w_outputs;
        b[15..19].copy_from_slice(&self.port_latches);
        b[19] = u8::from(self.ssu_sol_protected);
        b[20..22].copy_from_slice(&self.sci_counter.to_le_bytes());
        b[22] = u8::from(self.sci_level);
        b[23] = self.sci_halves;
        b[24..30].copy_from_slice(&self.seen);
        b[30] = self.comparators;
        b[31] = self.watch_phase;
        for (i, left) in self.starting.iter().enumerate() {
            b[32 + i * 16..48 + i * 16].copy_from_slice(&left.to_le_bytes());
        }
        b[80] = u8::from(self.cold_main);
        b
    }
    pub fn decode(b: &[u8]) -> Result<Self, Error> {
        let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        let flag = |i: usize| b[i] != 0;
        let hidden = Self {
            prescaler_s: u16_at(0),
            prescaler_w: u16_at(2),
            rtc_phase: u16_at(4),
            watchdog_divider: u16_at(6),
            aec_position: u16_at(8),
            aec_high: flag(10),
            aec_duty: u16_at(11),
            timer_b1_reload: b[13],
            timer_w_outputs: b[14] & 0x1f,
            port_latches: b[15..19].try_into().expect("sized"),
            ssu_sol_protected: flag(19),
            sci_counter: u16_at(20),
            sci_level: flag(22),
            sci_halves: b[23],
            seen: b[24..30].try_into().expect("sized"),
            comparators: b[30] & 0x3f,
            watch_phase: b[31],
            phases: [Phase::default(); 3],
            dividers: [0; 3],
            starting: core::array::from_fn(|i| {
                u128::from_le_bytes(b[32 + i * 16..48 + i * 16].try_into().expect("sized"))
            }),
            cold_main: flag(80),
        };
        crate::save_state::require(
            hidden.prescaler_s < 8192
                && hidden.prescaler_w < 256
                && hidden.rtc_phase < 8192
                && hidden.watchdog_divider < 2048
                && hidden.watch_phase < 4
                && hidden.starting.iter().all(|left| *left <= 4 << 64)
                && (1..=256).contains(&hidden.sci_counter),
            "save-state hidden counter out of range",
        )?;
        Ok(hidden)
    }
}

pub(crate) fn require(valid: bool, reason: &'static str) -> Result<(), Error> {
    if valid {
        Ok(())
    } else {
        Err(Error::Corrupt(reason))
    }
}
pub(crate) fn future(at: Option<Time>, now: Time) -> Result<(), Error> {
    require(
        at.is_none_or(|at| at >= now),
        "saved appointment is in the past",
    )
}

/// Activity chunks with their tags.
pub(crate) type Activities = Vec<([u8; 4], Vec<u8>)>;

/// Builds an activity chunk: fields in order, times as how far they lie
/// before or after capture.
#[derive(Default)]
pub(crate) struct Writer(pub Vec<u8>);
impl Writer {
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    pub fn flag(&mut self, v: bool) -> &mut Self {
        self.u8(u8::from(v))
    }
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.bytes(&v.to_le_bytes())
    }
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.bytes(&v.to_le_bytes())
    }
    pub fn u128(&mut self, v: u128) -> &mut Self {
        self.bytes(&v.to_le_bytes())
    }
    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.0.extend_from_slice(v);
        self
    }
    /// A later instant, if any: 1 then its distance from `now`, or 0 and 0.
    pub fn after(&mut self, at: Option<Time>, now: Time) -> &mut Self {
        match at {
            Some(at) => self.flag(true).u128(at.raw().saturating_sub(now.raw())),
            None => self.flag(false).u128(0),
        }
    }
    /// An earlier instant, as its distance before `now`.
    pub fn before(&mut self, at: Time, now: Time) -> &mut Self {
        self.u128(now.raw().saturating_sub(at.raw()))
    }
}

/// Reads an activity chunk written by [`Writer`].
pub(crate) struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}
impl<'a> Reader<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Self { b, at: 0 }
    }
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let b = self
            .b
            .get(self.at..self.at + n)
            .ok_or(Error::Corrupt("short save-state chunk"))?;
        self.at += n;
        Ok(b)
    }
    pub fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.bytes(1)?[0])
    }
    /// A flag is set when nonzero.
    pub fn flag(&mut self) -> Result<bool, Error> {
        Ok(self.u8()? != 0)
    }
    pub fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_le_bytes(
            self.bytes(2)?.try_into().expect("sized"),
        ))
    }
    pub fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(
            self.bytes(8)?.try_into().expect("sized"),
        ))
    }
    pub fn u128(&mut self) -> Result<u128, Error> {
        Ok(u128::from_le_bytes(
            self.bytes(16)?.try_into().expect("sized"),
        ))
    }
    pub fn after(&mut self, now: Time) -> Result<Option<Time>, Error> {
        let (some, ahead) = (self.flag()?, self.u128()?);
        if !some {
            return Ok(None);
        }
        now.raw()
            .checked_add(ahead)
            .map(|t| Some(Time::from_raw(t)))
            .ok_or(Error::Corrupt("save-state appointment out of range"))
    }
    pub fn before(&mut self, now: Time) -> Result<Time, Error> {
        let ago = self.u128()?;
        now.raw()
            .checked_sub(ago)
            .map(Time::from_raw)
            .ok_or(Error::Corrupt(
                "save-state instant is older than the machine",
            ))
    }
}
