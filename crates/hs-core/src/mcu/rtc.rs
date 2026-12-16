//! RTC and its alternate free-running counter. Busy entry and exit occur
//! separately from the second rollover. The busy interval lasts 62.5 ms at
//! the selected phase in docs/hardware.md#reconfiguration-and-infrared.
use super::clocks::{Clocks, Tap};
use crate::{
    error::Error,
    save_state::{Hidden, Io},
    time::Time,
};
/// The RTC's calendar registers: packed BCD seconds (RSECDR), minutes
/// (RMINDR) and hours (RHRDR) without their busy bits, the day of week
/// (RWKDR, 0 to 6 from Sunday) and RTCCR1's PM flag for 12-hour mode. Fields
/// hold whatever the registers hold, including digits outside BCD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Calendar {
    pub seconds: u8,
    pub minutes: u8,
    pub hours: u8,
    pub day_of_week: u8,
    pub pm: bool,
}
/// RTC counts of the 8,192 Hz watch-clock tap in one second.
pub(crate) const SECOND_TICKS: u16 = 8192;
/// The calendar update starts here and finishes at the second's end (BSY).
pub(crate) const BUSY_TICKS: u16 = 7680;
#[derive(borsh::BorshSerialize, borsh::BorshDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct Rtc {
    pub flags: u8,
    data: [u8; 4],
    control1: u8,
    control2: u8,
    source: u8,
    phase: u16,
    last: u64,
    enabled: bool,
    pending: Option<CalendarUpdate>,
}
#[derive(borsh::BorshSerialize, borsh::BorshDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
struct CalendarUpdate {
    data: [u8; 4],
    pm: u8,
    flags: u8,
}
impl Default for Rtc {
    fn default() -> Self {
        Self {
            flags: 0,
            data: [0; 4],
            control1: 0,
            control2: 0,
            source: 8,
            phase: 0,
            last: 0,
            enabled: true,
            pending: None,
        }
    }
}
impl Rtc {
    pub fn reset(&mut self, now: Time, clocks: &Clocks) {
        // RES/WDT reset RTCCSR alone. Time, controls, flags, and RTC divider
        // state survive; software RST has its own different reset domain.
        self.source = 8;
        self.last = clocks.ticks(now, self.tap());
    }
    pub fn uses_watch(&self) -> bool {
        self.tap().source == super::clocks::Source::Watch
    }
    pub fn output_tap(&self) -> Tap {
        if self.source & 0x10 != 0 {
            Tap::watch(1)
        } else {
            Tap::system(4 << ((self.source >> 5) & 3))
        }
    }
    fn tap(&self) -> Tap {
        match self.source & 15 {
            0 => Tap::system(8),
            1 => Tap::system(32),
            2 => Tap::system(128),
            3 => Tap::system(256),
            4 => Tap::system(512),
            5 => Tap::system(2048),
            6 => Tap::system(4096),
            7 => Tap::system(8192),
            _ => Tap::watch(4),
        }
    }
    fn running(&self) -> bool {
        self.enabled && self.control1 & 0x90 == 0x80
    }
    fn distance(&self) -> u64 {
        if self.source & 8 == 0 {
            return 256 - u64::from(self.data[0]);
        }
        let p = u64::from(self.phase);
        let quarter = ((p / 2048) + 1) * 2048;
        quarter.min(if p < 7680 { 7680 } else { 8192 }) - p
    }
    pub fn sync(&mut self, now: Time, clocks: &Clocks) -> Result<(), Error> {
        let tick = clocks.ticks(now, self.tap());
        let mut n = tick.saturating_sub(self.last);
        self.last = tick;
        if !self.running() {
            return Ok(());
        }
        if self.source & 8 == 0 {
            if n >= 256 - u64::from(self.data[0]) {
                self.flags |= self.control2 & 0x80;
            }
            self.data[0] = self.data[0].wrapping_add(n as u8);
            return Ok(());
        }
        while n != 0 {
            let d = self.distance();
            let advance = n.min(d);
            n -= advance;
            self.phase += advance as u16;
            if advance != d {
                continue;
            }
            if self.phase == 7680 {
                let pending = self.next_calendar();
                if self.control1 & 8 == 0 {
                    self.flags |= pending.flags & self.control2;
                }
                self.pending = Some(pending);
            }
            if self.phase.is_multiple_of(2048) {
                self.flags |= self.control2 & 1;
                if self.phase.is_multiple_of(4096) {
                    self.flags |= self.control2 & 2;
                }
            }
            if self.phase == 8192 {
                self.phase = 0;
                if let Some(pending) = self.pending.take() {
                    self.data = pending.data;
                    self.control1 = (self.control1 & !0x20) | pending.pm;
                    if self.control1 & 8 != 0 {
                        self.flags |= pending.flags & self.control2;
                    }
                }
            }
        }
        Ok(())
    }
    fn next_calendar(&self) -> CalendarUpdate {
        let mut update = CalendarUpdate {
            data: self.data,
            pm: self.control1 & 0x20,
            flags: 4,
        };
        // Each digit has a terminal comparator and its physical field width.
        // Values outside normal BCD follow those counters, not normalization.
        for i in 0..2 {
            let value = update.data[i] & 0x7f;
            let units = value & 15;
            let tens = value >> 4;
            if units != 9 {
                update.data[i] = (tens << 4) | ((units + 1) & 15);
                return update;
            }
            if tens != 5 {
                update.data[i] = ((tens + 1) & 7) << 4;
                return update;
            }
            update.data[i] = 0;
            update.flags |= 8 << i;
        }
        let hours = update.data[2] & 0x3f;
        let full_day = self.control1 & 0x40 != 0;
        if hours != if full_day { 0x23 } else { 0x11 } {
            update.data[2] = if hours & 15 == 9 {
                hours.wrapping_add(7) & 0x3f
            } else {
                (hours & 0x30) | ((hours + 1) & 15)
            };
            return update;
        }
        update.data[2] = 0;
        if !full_day {
            update.pm ^= 0x20;
            if update.pm != 0 {
                return update;
            }
        }
        update.flags |= 0x20;
        let day = update.data[3] & 7;
        update.data[3] = if day == 6 { 0 } else { (day + 1) & 7 };
        if update.data[3] == 0 {
            update.flags |= 0x40;
        }
        update
    }
    pub fn calendar(&self) -> Calendar {
        Calendar {
            seconds: self.data[0] & 0x7f,
            minutes: self.data[1],
            hours: self.data[2],
            day_of_week: self.data[3],
            pm: self.control1 & 0x20 != 0,
        }
    }
    /// Watch-clock ticks into the current second.
    pub fn phase(&self) -> u16 {
        self.phase
    }
    /// Replace the calendar and the position within its second. In the busy
    /// interval the update to the next second is latched, as counting there
    /// would have left it; its flags rise at the second only where RTCCR1
    /// raises them there. Counting continues from this point.
    pub(crate) fn set_calendar(&mut self, calendar: Calendar, phase: u16) -> Result<(), Error> {
        let c = calendar;
        if c.seconds > 0x7f || c.minutes > 0x7f || c.hours > 0x3f || c.day_of_week > 7 {
            return Err(Error::BadInput("calendar value exceeds its RTC register"));
        }
        self.data = [c.seconds, c.minutes, c.hours, c.day_of_week];
        self.control1 = (self.control1 & !0x20) | if c.pm { 0x20 } else { 0 };
        self.phase = phase;
        self.pending = (phase >= BUSY_TICKS).then(|| self.next_calendar());
        Ok(())
    }
    pub fn set_gate(&mut self, enabled: bool, now: Time, clocks: &Clocks) {
        self.enabled = enabled;
        self.last = clocks.ticks(now, self.tap());
    }
    pub fn read(&self, address: u16) -> u8 {
        match address {
            0xf067 => self.flags,
            0xf068..=0xf06b => {
                let value = self.data[usize::from(address - 0xf068)];
                if self.source & 8 != 0 {
                    (value & 0x7f) | if self.pending.is_some() { 0x80 } else { 0 }
                } else {
                    value
                }
            }
            0xf06c => self.control1,
            0xf06d => self.control2,
            0xf06f => self.source,
            _ => 0,
        }
    }
    pub fn write(
        &mut self,
        address: u16,
        value: u8,
        now: Time,
        clocks: &Clocks,
    ) -> Result<(), Error> {
        self.sync(now, clocks)?;
        match address {
            0xf067 => self.flags &= value,
            0xf068..=0xf06b => {
                let i = usize::from(address - 0xf068);
                self.data[i] = value & [0x7f, 0x7f, 0x3f, 7][i];
            }
            0xf06c => {
                if value & 0x10 != 0 {
                    self.data = [0; 4];
                    self.phase = 0;
                    self.flags = 0;
                    self.control2 = 0;
                    self.control1 = 0x10;
                    self.pending = None;
                } else {
                    self.control1 = value & 0xf8;
                }
            }
            0xf06d => self.control2 = value,
            // The application-note decoder is 1xxx: calendar source.
            0xf06f => self.source = value & 0x7f,
            _ => {
                return Err(Error::Unmapped {
                    address,
                    write: true,
                    width: 1,
                })
            }
        }
        self.last = clocks.ticks(now, self.tap());
        Ok(())
    }
    pub fn deadline(&self, clocks: &Clocks) -> Result<Option<Time>, Error> {
        if !self.running() || !clocks.available(self.tap()) {
            return Ok(None);
        }
        Ok(Some(clocks.edge(self.last + self.distance(), self.tap())?))
    }
    pub fn interrupt(&self) -> Option<u8> {
        self.interrupt_with_enable(0)
    }
    pub(crate) fn interrupt_with_enable(&self, retained: u8) -> Option<u8> {
        let p = self.flags & (self.control2 | retained);
        (p != 0).then(|| 23 + p.trailing_zeros() as u8)
    }
}

impl Rtc {
    pub(crate) fn validate(&self) -> Result<(), Error> {
        crate::state::require(
            self.phase < 8192
                && self.data[1] & !0x7f == 0
                && self.data[2] & !0x3f == 0
                && self.data[3] < 8
                && self.pending.is_none_or(|p| {
                    p.data[0] < 128
                        && p.data[1] < 128
                        && p.data[2] < 64
                        && p.data[3] < 8
                        && p.pm & !0x20 == 0
                        && p.flags & !0x7c == 0
                })
                && self.control1 & 7 == 0
                && self.source & !0x7f == 0
                && self.last.checked_add(8192).is_some(),
            "invalid RTC progress",
        )
    }
}

impl Rtc {
    pub(crate) fn save_state(&self, hidden: &mut Hidden) {
        hidden.rtc_phase = self.phase;
    }
    pub(crate) fn load_state(&mut self, io: &Io, hidden: &Hidden, now: Time, clocks: &Clocks) {
        self.source = io.get(0xf06f) & 0x7f;
        self.flags = io.get(0xf067);
        self.control1 = io.get(0xf06c) & 0xf8;
        self.control2 = io.get(0xf06d);
        let calendar = self.source & 8 != 0;
        for (i, mask) in [0x7f, 0x7f, 0x3f, 7].into_iter().enumerate() {
            let value = io.get(0xf068 + i as u16);
            self.data[i] = if calendar || i > 0 {
                value & mask
            } else {
                value
            };
        }
        self.phase = hidden.rtc_phase;
        self.pending = (calendar && self.phase >= BUSY_TICKS).then(|| self.next_calendar());
        self.last = clocks.ticks(now, self.tap());
    }
}
