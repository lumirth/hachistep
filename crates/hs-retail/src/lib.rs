//! What the retail Pokéwalker firmware keeps, for hachistep frontends: read the
//! walk, and bring a resting walker up to date at once instead of emulating the
//! time it spent away.
//!
//! Layouts and behavior come from the firmware's decompilation
//! (<https://github.com/lumirth/pw>); `src/firmware.rs` cites each one. Catch-up
//! reproduces what the firmware would keep or show after the same time and
//! steps, and nothing a resting walker never looks at again.
mod firmware;
mod input;
pub use input::LiveButtons;

use firmware::{eeprom, ram, save};
use hs_core::{Calendar, Domain, Duration, Machine, Time};
use std::collections::BTreeMap;

/// SHA-256 of the retail flash image whose layouts this crate knows.
pub const FIRMWARE_SHA256: [u8; 32] = [
    0xf9, 0xe2, 0x10, 0xa3, 0xb7, 0x4a, 0xfb, 0xbd, 0x12, 0xc5, 0xa6, 0x6a, 0x51, 0xcc, 0x05, 0xcb,
    0x9f, 0xba, 0xc9, 0x86, 0x80, 0x5f, 0xf0, 0xa3, 0xbf, 0xb4, 0xbe, 0x60, 0x74, 0xd1, 0x56, 0x07,
];
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The machine runs firmware other than [`FIRMWARE_SHA256`].
    Firmware,
    /// The walker is not at rest. [`run_to_rest`] runs it until it is.
    Busy(&'static str),
    /// The requested clock is earlier than the walker's.
    Past,
    /// Steps for an hour after the requested clock's.
    Future,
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
            Self::Future => f.write_str("steps for an hour after the clock's"),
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

/// Run without input until the walker rests, or until `end`, and report
/// [`at_rest`] then. Events from the run are discarded.
///
/// The walker is busy for the last 62.5 ms of each RTC second and until the
/// firmware reads the new time after it, so it checks every 100 ms: a step of
/// whole seconds can land in those windows every time.
pub fn run_to_rest(machine: &mut Machine, end: Time) -> Result<(), Error> {
    identify(machine)?;
    loop {
        let rest = at_rest(machine);
        let now = machine.now();
        if rest.is_ok() || now >= end {
            return rest;
        }
        let step = now
            .checked_add(Duration::from_millis(100))
            .map_or(end, |next| next.min(end));
        while machine.now() < step {
            machine.run_until(step, &[], &mut ())?;
        }
    }
}

/// Bring a resting walker to `clock`, adding `steps` as the firmware would
/// have kept them had it counted them through the hours between. Each entry is
/// steps the walker has not seen yet; the frontend tracks which counts it has
/// already given, so a repeated call adds them again. Steps for hours the
/// walker has already finished count toward its current hour, or toward the
/// day they were taken once that day has ended. Past the seven days it keeps,
/// they count only toward the total and watts.
///
/// Like a walker that slept through those hours, the result carries each
/// hour's save and diary entry, each day's history and peer-record clearing,
/// and the clock. The machine's own time does not advance, and nothing changes
/// unless every check passes. An unregistered walker counts no steps.
pub fn catch_up(machine: &mut Machine, clock: u32, steps: &[HourSteps]) -> Result<CatchUp, Error> {
    identify(machine)?;
    let rest = Rest::read(machine)?;
    let mut walker = Walker::read(machine, rest.state)?;
    let start = walker.state.time();
    let drift = walker.state.drift();
    if clock < start {
        return Err(Error::Past);
    }
    let (first, last) = (start / 3600, clock / 3600);
    if steps.iter().any(|s| s.hour > last) {
        return Err(Error::Future);
    }
    let mut result = CatchUp::default();
    let mut credits = BTreeMap::<u32, u32>::new();
    if walker.state.byte(ram::FLAGS) & ram::REGISTERED != 0 {
        for s in steps {
            let days = walker.day(first) - walker.day(s.hour.min(first));
            if days > 0 {
                walker.credit_past(days, s.steps);
                result.steps = result.steps.saturating_add(s.steps);
                continue;
            }
            let credit = credits.entry(s.hour.max(first)).or_default();
            *credit = credit.saturating_add(s.steps);
        }
    }

    let mut minute = start / 60;
    for hour in first..=last {
        let steps = credits.get(&hour).copied().unwrap_or(0);
        walker.credit(steps);
        result.steps = result.steps.saturating_add(steps);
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
    let seconds = clock - start;
    let sample =
        (u32::from(walker.state.byte(ram::SAMPLE_INDEX)) + seconds % ram::SAMPLES) % ram::SAMPLES;
    walker.state.0[ram::SAMPLE_INDEX] = sample as u8;
    let social = u32::from(walker.state.u16(ram::SOCIAL_SECONDS)).saturating_add(seconds);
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

    // Apply to a copy so a failure leaves the machine as it was.
    let mut caught_up = machine.clone();
    walker.write(&mut caught_up)?;
    caught_up.set_rtc(calendar, rest.since_second)?;
    *machine = caught_up;
    Ok(result)
}

/// Set a resting walker's clock, forward or back, as a link with the game does
/// (`StatusApplyTime`, `src/startup/h8_resetprg.c`): its seconds counter and the RTC take the new
/// time, and no hours or days pass. Going back over midnight ends that day
/// again when midnight returns.
pub fn set_clock(machine: &mut Machine, clock: u32) -> Result<(), Error> {
    identify(machine)?;
    let rest = Rest::read(machine)?;
    let mut state = rest.state;
    state.set_u32(save::RTC_SECONDS, clock);
    let time = time_of_day(clock);
    state.0[ram::TIME..ram::TIME + 3].copy_from_slice(&[time.seconds, time.minutes, time.hours]);
    let calendar = Calendar {
        day_of_week: rest.calendar.day_of_week,
        ..time
    };
    let mut moved = machine.clone();
    moved.edit(Domain::Ram, 0, &state.0)?;
    moved.set_rtc(calendar, rest.since_second)?;
    *machine = moved;
    Ok(())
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
    /// Zero until the firmware has read a valid time from the RTC, as just
    /// after boot.
    fn drift(&self) -> u32 {
        let digits = |bcd: u8, limit: u32| {
            let (tens, ones) = (u32::from(bcd >> 4), u32::from(bcd & 15));
            (ones < 10 && tens * 10 + ones < limit).then_some(tens * 10 + ones)
        };
        let shadow = &self.0[ram::TIME..ram::TIME + 3];
        let (Some(hours), Some(minutes), Some(seconds)) = (
            digits(shadow[2], 24),
            digits(shadow[1], 60),
            digits(shadow[0], 60),
        ) else {
            return 0;
        };
        let rtc = hours * 3600 + minutes * 60 + seconds;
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
    history_changed: bool,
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
            history_changed: false,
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
        self.credit_walk(steps);
    }

    /// The day an hour of the walker's clock belongs to, by its rollover hour.
    fn day(&self, hour: u32) -> u32 {
        let rollover = self.state.byte(ram::ROLLOVER_HOUR);
        let rollover = u32::from(rollover >> 4) * 10 + u32::from(rollover & 15);
        (hour + 24 - rollover.min(23)) / 24
    }

    /// Steps the walker never got from a day it has already ended. They earn
    /// the same watts, and belong to that day's history.
    fn credit_past(&mut self, days_ago: u32, steps: u32) {
        let at = (days_ago as usize - 1) * 4;
        if at < eeprom::HISTORY_BYTES {
            let day = be32(&self.history[at..]).saturating_add(steps);
            self.history[at..at + 4].copy_from_slice(&day.min(save::DAILY_STEPS_MAX).to_be_bytes());
            self.history_changed = true;
        }
        self.credit_walk(steps);
    }

    fn credit_walk(&mut self, steps: u32) {
        let s = &mut self.state;
        let total = s.u32(save::TOTAL_STEPS).saturating_add(steps);
        s.set_u32(save::TOTAL_STEPS, total.min(save::TOTAL_STEPS_MAX));
        // Whole watts and the remainder, without summing past u32::MAX.
        let pending = u32::from(s.byte(save::STEPS_TOWARD_WATT));
        let earned = steps / save::STEPS_PER_WATT
            + (pending + steps % save::STEPS_PER_WATT) / save::STEPS_PER_WATT;
        let watts = u32::from(s.u16(save::WATTS)).saturating_add(earned);
        s.0[save::STEPS_TOWARD_WATT] =
            ((pending + steps % save::STEPS_PER_WATT) % save::STEPS_PER_WATT) as u8;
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
        self.history_changed = true;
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
        if self.history_changed {
            machine.edit(Domain::Eeprom, eeprom::HISTORY, &self.history)?;
        }
        if self.rolled_over {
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
