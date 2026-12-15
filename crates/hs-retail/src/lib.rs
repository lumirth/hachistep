//! What the retail Pokéwalker firmware keeps, for hachistep frontends: read the
//! walk, and bring a resting walker up to date at once instead of emulating the
//! time it spent away.
//!
//! Layouts and behavior come from the firmware's decompilation
//! (<https://github.com/lumirth/pw>); `src/firmware.rs` cites each one. Catch-up
//! reproduces what the firmware would keep or show after the same time and
//! steps, and nothing a resting walker never looks at again.
mod firmware;
mod portable;

pub use portable::Portable;

use firmware::{eeprom, ram, save};
use hs_core::{Calendar, Domain, Duration, Machine, Output};
use std::collections::BTreeMap;

/// SHA-256 of the retail flash image whose layouts this crate knows.
pub const FIRMWARE_SHA256: [u8; 32] = [
    0xf9, 0xe2, 0x10, 0xa3, 0xb7, 0x4a, 0xfb, 0xbd, 0x12, 0xc5, 0xa6, 0x6a, 0x51, 0xcc, 0x05, 0xcb,
    0x9f, 0xba, 0xc9, 0x86, 0x80, 0x5f, 0xf0, 0xa3, 0xbf, 0xb4, 0xbe, 0x60, 0x74, 0xd1, 0x56, 0x07,
];
/// Hours the [`Ledger`] remembers, and how far back [`catch_up`] accepts
/// steps: the week the walker's own history covers.
pub const LEDGER_HOURS: u32 = 7 * 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The machine runs firmware other than [`FIRMWARE_SHA256`].
    Firmware,
    /// The walker is not at rest; [`settle`] brings it there.
    Busy(&'static str),
    /// The requested clock is earlier than the walker's.
    Past,
    /// A [`Ledger`] encoding is malformed.
    Ledger,
    /// A [`Portable`] encoding is malformed or from an unknown version.
    Portable,
    Core(hs_core::Error),
}
impl From<hs_core::Error> for Error {
    fn from(error: hs_core::Error) -> Self {
        Self::Core(error)
    }
}
impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Firmware => f.write_str("not the retail firmware"),
            Self::Busy(why) => write!(f, "the walker is not at rest: {why}"),
            Self::Past => f.write_str("the clock is earlier than the walker's"),
            Self::Ledger => f.write_str("malformed step ledger"),
            Self::Portable => f.write_str("malformed or unknown portable walker"),
            Self::Core(error) => error.fmt(f),
        }
    }
}
impl std::error::Error for Error {}

/// The walk as the firmware holds it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Walk {
    /// The walker's clock in seconds, at the time of day its RTC shows. The
    /// console sets it on each connection; its remainder modulo 86,400 is the
    /// time of day, and its hour is `clock / 3600`. The firmware's own seconds
    /// counter can fall behind this and is kept behind by the same amount.
    pub clock: u32,
    pub total_steps: u32,
    pub today_steps: u32,
    pub hour_steps: u16,
    pub watts: u16,
    /// Days since the walk began, counted at each daily rollover.
    pub days: u16,
    pub elapsed_hours: u32,
    /// Steps on each previous day, most recent first.
    pub history: [u32; 7],
    /// Whether the walker belongs to a game, which it needs to count steps.
    pub registered: bool,
    pub has_pokemon: bool,
}

/// Read the walk. Today's and this hour's steps live only in RAM, so a walker
/// booted from its EEPROM alone starts them again from zero.
pub fn walk(machine: &Machine) -> Result<Walk, Error> {
    identify(machine)?;
    let state = State::read(machine)?;
    let mut history = [0; eeprom::HISTORY_BYTES];
    machine.read(Domain::Eeprom, eeprom::HISTORY, &mut history)?;
    let flags = state.byte(ram::FLAGS);
    Ok(Walk {
        clock: state.time(),
        total_steps: state.u32(save::TOTAL_STEPS),
        today_steps: state.u32(ram::DAILY_STEPS),
        hour_steps: state.u16(ram::HOUR_STEPS),
        watts: state.u16(save::WATTS),
        days: state.u16(save::DAYS),
        elapsed_hours: state.u32(save::ELAPSED_HOURS),
        history: core::array::from_fn(|day| be32(&history[day * 4..])),
        registered: flags & ram::REGISTERED != 0,
        has_pokemon: flags & ram::HAS_POKEMON != 0,
    })
}

/// Steps counted during one hour of the walker's clock (`clock / 3600`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HourSteps {
    pub hour: u32,
    pub steps: u32,
}

/// Steps the walker already holds for each recent hour of its clock, kept by
/// the frontend beside the save. It lets [`catch_up`] add only what is new,
/// however often the same counts arrive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ledger {
    hours: BTreeMap<u32, u32>,
}
impl Ledger {
    /// Record the steps the walker has counted itself in its current hour.
    /// Call it after each run, so steps the walker counts from motion are not
    /// added again when the phone's counts for the same hour arrive. Steps
    /// counted after the last call before an hour ends are not recorded.
    pub fn observe(&mut self, machine: &Machine) -> Result<(), Error> {
        identify(machine)?;
        let state = State::read(machine)?;
        self.hold(state.time() / 3600, u32::from(state.u16(ram::HOUR_STEPS)));
        Ok(())
    }
    /// Steps recorded for `hour`.
    pub fn steps(&self, hour: u32) -> u32 {
        self.hours.get(&hour).copied().unwrap_or(0)
    }
    fn hold(&mut self, hour: u32, steps: u32) {
        let held = self.hours.entry(hour).or_default();
        *held = (*held).max(steps);
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = vec![1];
        for (hour, steps) in &self.hours {
            bytes.extend(hour.to_le_bytes());
            bytes.extend(steps.to_le_bytes());
        }
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (&[1], entries) = bytes.split_at_checked(1).ok_or(Error::Ledger)? else {
            return Err(Error::Ledger);
        };
        if entries.len() % 8 != 0 || entries.len() / 8 > LEDGER_HOURS as usize + 1 {
            return Err(Error::Ledger);
        }
        let hours = entries
            .chunks(8)
            .map(|e| (le32(&e[..4]), le32(&e[4..])))
            .collect::<BTreeMap<_, _>>();
        if hours.len() != entries.len() / 8 {
            return Err(Error::Ledger);
        }
        Ok(Self { hours })
    }
}

/// What [`catch_up`] changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CatchUp {
    pub hours: u32,
    pub days: u32,
    /// Steps added to the walk.
    pub steps: u32,
}

/// Whether the walker rests: asleep between its once-a-second samples with its
/// display off, no infrared session, saves or clock updates under way, and its
/// view of the RTC current. A walker left alone gets there within about
/// 90 seconds of its last input or motion.
pub fn at_rest(machine: &Machine) -> Result<(), Error> {
    identify(machine)?;
    Rest::read(machine).map(|_| ())
}

/// Run the walker without new input until it rests. Release held buttons
/// first. Output receives the run's events as from [`Machine::run_until`].
pub fn settle(machine: &mut Machine, out: &mut dyn Output, limit: Duration) -> Result<(), Error> {
    identify(machine)?;
    let end = machine
        .now()
        .checked_add(limit)
        .ok_or(Error::Busy("limit too far"))?;
    let step = Duration::from_millis(100);
    loop {
        match Rest::read(machine) {
            Err(Error::Busy(why)) if machine.now() >= end => return Err(Error::Busy(why)),
            Err(Error::Busy(_)) => {
                let next = machine.now().checked_add(step).unwrap_or(end).min(end);
                machine.run_until(next, &[], out)?;
            }
            result => return result.map(|_| ()),
        }
    }
}

/// Bring a resting walker to `clock`, adding the steps in `counted` that
/// `ledger` does not hold, as the firmware would have kept them had it counted
/// them through the hours between. Counts are each hour's totals; giving the
/// same totals again adds nothing. Hours after `clock`'s are left for later,
/// and hours more than [`LEDGER_HOURS`] before it are ignored. Steps for hours
/// the walker has already finished count toward its current hour.
///
/// Like a walker that slept through those hours, the result carries each
/// hour's save and diary entry, each day's history and peer-record clearing,
/// and the clock. The machine's own time does not advance, and nothing changes
/// unless every check passes.
pub fn catch_up(
    machine: &mut Machine,
    clock: u32,
    counted: &[HourSteps],
    ledger: &mut Ledger,
) -> Result<CatchUp, Error> {
    identify(machine)?;
    let rest = Rest::read(machine)?;
    let mut walker = Walker::read(machine, rest.state)?;
    let start = walker.state.time();
    let drift = walker.state.drift();
    if clock < start {
        return Err(Error::Past);
    }
    let (first, last) = (start / 3600, clock / 3600);
    let oldest = last.saturating_sub(LEDGER_HOURS - 1);
    let mut ledger_next = ledger.clone();
    ledger_next.hold(first, u32::from(walker.state.u16(ram::HOUR_STEPS)));
    ledger_next.hours.retain(|&hour, _| hour >= oldest);

    let mut credits = BTreeMap::<u32, u32>::new();
    if walker.state.byte(ram::FLAGS) & ram::REGISTERED != 0 {
        let mut totals = BTreeMap::<u32, u32>::new();
        for c in counted.iter().filter(|c| (oldest..=last).contains(&c.hour)) {
            let total = totals.entry(c.hour).or_default();
            *total = (*total).max(c.steps);
        }
        for (hour, total) in totals {
            let new = total.saturating_sub(ledger_next.steps(hour));
            if new != 0 {
                *credits.entry(hour.max(first)).or_default() += new;
                ledger_next.hold(hour, total);
            }
        }
    }

    let mut result = CatchUp::default();
    let mut minute = start / 60;
    for hour in first..=last {
        let steps = credits.get(&hour).copied().unwrap_or(0);
        walker.credit(steps);
        result.steps += steps;
        if hour == last {
            break;
        }
        let boundary = (hour + 1) * 3600;
        walker
            .state
            .set_u32(save::RTC_SECONDS, boundary.wrapping_add(drift));
        walker.minutes(boundary / 60 - minute);
        minute = boundary / 60;
        result.hours += 1;
        result.days += u32::from(walker.hour(boundary));
    }
    walker
        .state
        .set_u32(save::RTC_SECONDS, clock.wrapping_add(drift));
    walker.minutes(clock / 60 - minute);
    // A resting walker takes one motion sample each second.
    let sample = u32::from(walker.state.byte(ram::SAMPLE_INDEX)) + (clock - start);
    walker.state.0[ram::SAMPLE_INDEX] = (sample % ram::SAMPLES) as u8;
    let social = u32::from(walker.state.u16(ram::SOCIAL_SECONDS)) + (clock - start);
    walker
        .state
        .set_u16(ram::SOCIAL_SECONDS, social.min(3600) as u16);
    let time = time_of_day(clock);
    walker.state.0[ram::TIME..ram::TIME + 3].copy_from_slice(&[
        time.seconds,
        time.minutes,
        time.hours,
    ]);
    let midnights = clock / 86_400 - start / 86_400;
    let calendar = Calendar {
        day_of_week: (0..midnights % 7).fold(rest.calendar.day_of_week, |day, _| {
            if day == 6 {
                0
            } else {
                (day + 1) & 7
            }
        }),
        ..time
    };

    walker.write(machine)?;
    machine.set_rtc(calendar, rest.since_second)?;
    *ledger = ledger_next;
    Ok(result)
}

fn identify(machine: &Machine) -> Result<(), Error> {
    if machine.firmware_origin() == FIRMWARE_SHA256 {
        Ok(())
    } else {
        Err(Error::Firmware)
    }
}

/// The firmware's runtime state, `g_state`, at the start of RAM.
#[derive(Clone)]
struct State([u8; ram::STATE_BYTES]);
impl State {
    fn read(machine: &Machine) -> Result<Self, Error> {
        let mut bytes = [0; ram::STATE_BYTES];
        bytes.copy_from_slice(&machine.ram()[..ram::STATE_BYTES]);
        Ok(Self(bytes))
    }
    fn byte(&self, at: usize) -> u8 {
        self.0[at]
    }
    fn u16(&self, at: usize) -> u16 {
        u16::from_be_bytes([self.0[at], self.0[at + 1]])
    }
    fn u32(&self, at: usize) -> u32 {
        be32(&self.0[at..])
    }
    fn set_u16(&mut self, at: usize, value: u16) {
        self.0[at..at + 2].copy_from_slice(&value.to_be_bytes());
    }
    fn set_u32(&mut self, at: usize, value: u32) {
        self.0[at..at + 4].copy_from_slice(&value.to_be_bytes());
    }
    /// The walker's time: its seconds counter, moved to the time of day the
    /// firmware last read from the RTC. Hours and days follow the RTC.
    fn time(&self) -> u32 {
        self.u32(save::RTC_SECONDS).wrapping_sub(self.drift())
    }
    /// How far the seconds counter runs ahead of the RTC, within half a day.
    /// The counter loses a second whenever two RTC second interrupts merge
    /// while the firmware masks interrupts, as it does through a slow link.
    fn drift(&self) -> u32 {
        let digits = |bcd: u8| u32::from(bcd >> 4) * 10 + u32::from(bcd & 15);
        let shadow = &self.0[ram::TIME..ram::TIME + 3];
        let rtc = digits(shadow[2]) * 3600 + digits(shadow[1]) * 60 + digits(shadow[0]);
        let ahead = (self.u32(save::RTC_SECONDS) % 86_400 + 86_400 - rtc) % 86_400;
        if ahead > 43_200 {
            ahead.wrapping_sub(86_400)
        } else {
            ahead
        }
    }
}

struct Rest {
    state: State,
    calendar: Calendar,
    since_second: Duration,
}
impl Rest {
    fn read(machine: &Machine) -> Result<Self, Error> {
        let busy = |why| Err(Error::Busy(why));
        if !machine.sleeping() {
            return busy("the CPU is running");
        }
        if machine.eeprom_busy() {
            return busy("the EEPROM is programming");
        }
        let state = State::read(machine)?;
        if state.byte(ram::FLAGS) & ram::MODE != 0 {
            return busy("the walker is awake");
        }
        if state.byte(ram::EVENTS) & ram::IR_REQUESTED != 0 {
            return busy("infrared is in use");
        }
        if state.byte(ram::TIME + 3) & ram::PENDING_UPDATES != 0 {
            return busy("a clock update is pending");
        }
        if machine.peek(firmware::IENR1)? & firmware::IENRTC == 0 {
            return busy("the walker is sampling motion");
        }
        if machine.peek(firmware::RTCFLG)? & firmware::RTC_TICKS != 0 {
            return busy("a clock interrupt is pending");
        }
        if machine.peek(firmware::RTCCR1)? & firmware::HOUR_24 == 0 {
            return busy("the RTC counts 12 hours");
        }
        let (calendar, since_second) = machine.rtc();
        if since_second >= Duration::from_micros(937_500) {
            return busy("the RTC is updating its calendar");
        }
        let shadow = &state.0[ram::TIME..ram::TIME + 3];
        if shadow != [calendar.seconds, calendar.minutes, calendar.hours] {
            return busy("the firmware has not read the RTC's time");
        }
        Ok(Self {
            state,
            calendar,
            since_second,
        })
    }
}

/// The walk as catch-up changes it: runtime state, and the EEPROM it writes.
struct Walker {
    state: State,
    course: [u8; eeprom::COURSE_BYTES],
    bonus_theme: u8,
    bonus_course_name: [u8; eeprom::COURSE_NAME_BYTES],
    diary: Vec<u8>,
    diary_written: [bool; eeprom::DIARY_ENTRIES],
    history: [u8; eeprom::HISTORY_BYTES],
    /// The save as last written, if catch-up writes one.
    saved: Option<[u8; save::BYTES]>,
    rolled_over: bool,
}
impl Walker {
    fn read(machine: &Machine, state: State) -> Result<Self, Error> {
        let mut walker = Self {
            state,
            course: [0; eeprom::COURSE_BYTES],
            bonus_theme: 0,
            bonus_course_name: [0; eeprom::COURSE_NAME_BYTES],
            diary: vec![0; eeprom::DIARY_ENTRIES * eeprom::DIARY_ENTRY_BYTES],
            diary_written: [false; eeprom::DIARY_ENTRIES],
            history: [0; eeprom::HISTORY_BYTES],
            saved: None,
            rolled_over: false,
        };
        machine.read(Domain::Eeprom, eeprom::COURSE, &mut walker.course)?;
        let mut theme = [0];
        machine.read(Domain::Eeprom, eeprom::BONUS_THEME, &mut theme)?;
        walker.bonus_theme = theme[0];
        machine.read(
            Domain::Eeprom,
            eeprom::BONUS_COURSE_NAME,
            &mut walker.bonus_course_name,
        )?;
        machine.read(Domain::Eeprom, eeprom::DIARY, &mut walker.diary)?;
        machine.read(Domain::Eeprom, eeprom::HISTORY, &mut walker.history)?;
        Ok(walker)
    }

    /// StepPacingTick for each step, in one pass.
    fn credit(&mut self, steps: u32) {
        if steps == 0 {
            return;
        }
        let s = &mut self.state;
        let hour = u32::from(s.u16(ram::HOUR_STEPS)).saturating_add(steps);
        s.set_u16(ram::HOUR_STEPS, hour.min(save::HOUR_STEPS_MAX) as u16);
        let today = s.u32(ram::DAILY_STEPS).saturating_add(steps);
        s.set_u32(ram::DAILY_STEPS, today.min(save::DAILY_STEPS_MAX));
        let total = s.u32(save::TOTAL_STEPS).saturating_add(steps);
        s.set_u32(save::TOTAL_STEPS, total.min(save::TOTAL_STEPS_MAX));
        let toward = u32::from(s.byte(save::STEPS_TOWARD_WATT)) + steps;
        let watts = u32::from(s.u16(save::WATTS)).saturating_add(toward / save::STEPS_PER_WATT);
        s.0[save::STEPS_TOWARD_WATT] = (toward % save::STEPS_PER_WATT) as u8;
        s.set_u16(save::WATTS, watts.min(save::WATTS_MAX) as u16);
    }

    /// PokemonMinuteTick for each minute.
    fn minutes(&mut self, minutes: u32) {
        let total = u32::from(self.state.u16(save::POKEMON_MINUTES)).saturating_add(minutes);
        self.state
            .set_u16(save::POKEMON_MINUTES, total.min(0xffff) as u16);
    }

    fn write_save(&mut self) {
        let mut bytes = [0; save::BYTES];
        bytes.copy_from_slice(&self.state.0[..save::BYTES]);
        self.saved = Some(bytes);
    }

    /// RtcHourUpdate at the hour beginning at `boundary`, and the day rollover
    /// it schedules. Returns whether the day rolled over.
    fn hour(&mut self, boundary: u32) -> bool {
        self.state.0[ram::EVENTS] |= ram::BATTERY_CHECK;
        let elapsed = self.state.u32(save::ELAPSED_HOURS);
        if self.state.u32(save::TOTAL_STEPS) < save::TOTAL_STEPS_MAX
            && elapsed < save::ELAPSED_HOURS_MAX
        {
            self.state.set_u32(save::ELAPSED_HOURS, elapsed + 1);
        }
        self.write_save();
        if self.state.byte(ram::FLAGS) & ram::HAS_POKEMON != 0 {
            self.diary_append();
        }
        self.state.set_u16(ram::HOUR_STEPS, 0);
        let hour = time_of_day(boundary).hours;
        if self.state.byte(ram::ROLLOVER_HOUR) != hour {
            return false;
        }
        let days = self.state.u16(save::DAYS);
        if days < save::DAYS_MAX {
            self.state.set_u16(save::DAYS, days + 1);
        }
        self.write_save();
        self.history.copy_within(..eeprom::HISTORY_BYTES - 4, 4);
        self.history[..4].copy_from_slice(&self.state.0[ram::DAILY_STEPS..ram::DAILY_STEPS + 4]);
        self.state.set_u32(ram::DAILY_STEPS, 0);
        self.rolled_over = true;
        true
    }

    /// DiaryAppend of the hourly step entry, which fills only an empty slot.
    fn diary_append(&mut self) {
        let slot = usize::from(self.state.byte(save::DIARY_INDEX));
        let Some(entry) = self
            .diary
            .chunks_mut(eeprom::DIARY_ENTRY_BYTES)
            .nth(slot)
            .filter(|entry| entry[eeprom::diary::ACTION] == 0)
        else {
            return;
        };
        use eeprom::diary as d;
        let course = &self.course;
        entry.fill(0);
        entry[d::RTC_SECONDS..d::RTC_SECONDS + 4]
            .copy_from_slice(&self.state.0[save::RTC_SECONDS..save::RTC_SECONDS + 4]);
        entry[d::POKEMON_ID..d::POKEMON_ID + 2]
            .copy_from_slice(&course[eeprom::course::POKEMON_ID]);
        entry[d::NICKNAME].copy_from_slice(&course[eeprom::course::NICKNAME]);
        entry[d::FRIENDSHIP] = course[eeprom::course::FRIENDSHIP];
        entry[d::OWN_HOUR_STEPS..d::OWN_HOUR_STEPS + 2]
            .copy_from_slice(&self.state.0[ram::HOUR_STEPS..ram::HOUR_STEPS + 2]);
        entry[d::OWN_DAY_STEPS..d::OWN_DAY_STEPS + 4]
            .copy_from_slice(&self.state.0[ram::DAILY_STEPS..ram::DAILY_STEPS + 4]);
        entry[d::ACTION] = d::PERIODIC_STEPS;
        let appearance = course[eeprom::course::APPEARANCE];
        let shiny = course[eeprom::course::SHINY_FLAGS] >> 1 & 1;
        entry[d::OWN_APPEARANCE] = appearance & 0x7f | shiny << 7;
        if self.state.byte(save::SETTINGS) & save::BONUS_COURSE == 0 {
            entry[d::JOURNAL_THEME] = course[eeprom::course::JOURNAL_THEME];
            entry[d::COURSE_NAME].copy_from_slice(&course[eeprom::course::COURSE_NAME]);
        } else {
            entry[d::JOURNAL_THEME] = self.bonus_theme;
            entry[d::COURSE_NAME].copy_from_slice(&self.bonus_course_name);
        }
        self.diary_written[slot] = true;
        self.state.0[save::DIARY_INDEX] = ((slot + 1) % eeprom::DIARY_RING) as u8;
        self.write_save();
    }

    fn write(self, machine: &mut Machine) -> Result<(), Error> {
        if let Some(saved) = self.saved {
            let checksum = saved.iter().fold(1u8, |sum, &b| sum.wrapping_add(b));
            for mirror in [eeprom::SAVE_PRIMARY, eeprom::SAVE_BACKUP] {
                machine.edit(Domain::Eeprom, mirror, &saved)?;
                machine.edit(Domain::Eeprom, mirror + save::BYTES, &[checksum])?;
            }
        }
        for (slot, entry) in self.diary.chunks(eeprom::DIARY_ENTRY_BYTES).enumerate() {
            if self.diary_written[slot] {
                machine.edit(Domain::Eeprom, eeprom::DIARY + slot * entry.len(), entry)?;
            }
        }
        if self.rolled_over {
            machine.edit(Domain::Eeprom, eeprom::HISTORY, &self.history)?;
            for record in 1..=eeprom::PEER_HISTORY_SLOTS {
                let id = eeprom::PEER_RECORDS
                    + record * eeprom::PEER_RECORD_BYTES
                    + eeprom::PEER_DEVICE_ID;
                machine.edit(Domain::Eeprom, id, &[0xff; eeprom::DEVICE_ID_BYTES])?;
            }
        }
        machine.edit(Domain::Ram, 0, &self.state.0)?;
        Ok(())
    }
}

/// The 24-hour RTC calendar for a clock value.
fn time_of_day(clock: u32) -> Calendar {
    let bcd = |v: u32| (((v / 10) << 4) | (v % 10)) as u8;
    Calendar {
        seconds: bcd(clock % 60),
        minutes: bcd(clock / 60 % 60),
        hours: bcd(clock / 3600 % 24),
        day_of_week: 0,
        pm: false,
    }
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}
fn le32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}
