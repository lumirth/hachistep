use crate::firmware::ram;
use crate::{identify, time_of_day, Error, Rest};
use hs_core::{Conditions, Domain, Duration, Images, Machine, Output};

const MAGIC: &[u8; 8] = b"hswalker";
const VERSION: u8 = 1;
const EEPROM_BYTES: usize = 0x10000;
const SENSOR_BYTES: usize = 0x13;
const ENCODED_BYTES: usize =
    MAGIC.len() + 1 + EEPROM_BYTES + 1 + SENSOR_BYTES + ram::STATE_BYTES + 3;
/// RTC counts in a second.
const RTC_TICKS: u32 = 8192;
/// Runtime fields the battery keeps that booting would not restore, as
/// ranges of `g_state`: the live save, today's and this hour's steps, the
/// social interval, the day's rollover hour, motion sampling and step pacing, and
/// the PRNG. Restore takes them from a portable walker; the clock comes with
/// the save.
const CARRIED: [core::ops::Range<usize>; 6] = [
    0..24,
    ram::DAILY_STEPS..ram::TIME,
    ram::ROLLOVER_HOUR..ram::ROLLOVER_HOUR + 1,
    ram::SAMPLE_INDEX..ram::SAMPLE_INDEX + 1,
    ram::STEP_PACING..ram::STEP_PACING + 3,
    ram::RANDOM_STATE..ram::STATE_BYTES,
];
/// Battery-low and battery-check events, which the firmware rechecks only
/// in a later motion session.
const CARRIED_EVENTS: u8 = 0x06;

/// A resting walker in a form that moves between devices and hachistep
/// versions: what survives removing the battery, plus what the firmware keeps
/// only while it has power. Booting from the EEPROM alone would lose today's
/// and this hour's steps, the daily rollover hour and the clock since the last
/// hourly save. The firmware image is not included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Portable {
    eeprom: Box<[u8; EEPROM_BYTES]>,
    eeprom_status: u8,
    sensor_nonvolatile: [u8; SENSOR_BYTES],
    state: [u8; ram::STATE_BYTES],
    rtc_ticks: u16,
    day_of_week: u8,
}

impl Portable {
    /// Capture a resting walker.
    pub fn capture(machine: &Machine) -> Result<Self, Error> {
        identify(machine)?;
        let rest = Rest::read(machine)?;
        let images = machine.images();
        let ticks = (rest.since_second.raw() * u128::from(RTC_TICKS)) >> 64;
        Ok(Self {
            eeprom: images.eeprom,
            eeprom_status: images.eeprom_status,
            sensor_nonvolatile: images.sensor_nonvolatile,
            state: rest.state.0,
            rtc_ticks: ticks as u16,
            day_of_week: rest.calendar.day_of_week,
        })
    }

    /// Boot `firmware` with this walker's nonvolatile memories, let it come to
    /// rest, then return what the battery kept: the walker as captured, at a
    /// new machine time. Output receives the boot's events.
    pub fn restore(
        &self,
        firmware: &[u8],
        conditions: Conditions,
        out: &mut dyn Output,
    ) -> Result<Machine, Error> {
        let mut images = Images::new(firmware, &self.eeprom[..])?;
        images.eeprom_status = self.eeprom_status;
        images.sensor_nonvolatile = self.sensor_nonvolatile;
        let mut machine = Machine::with_conditions(&images, conditions)?;
        identify(&machine)?;
        crate::settle(&mut machine, out, Duration::seconds(400))?;
        let mut state = [0; ram::STATE_BYTES];
        state.copy_from_slice(&machine.ram()[..ram::STATE_BYTES]);
        for range in CARRIED {
            state[range.clone()].copy_from_slice(&self.state[range]);
        }
        state[ram::EVENTS] =
            state[ram::EVENTS] & !CARRIED_EVENTS | self.state[ram::EVENTS] & CARRIED_EVENTS;
        let clock = u32::from_be_bytes(self.state[8..12].try_into().expect("four bytes"));
        let time = time_of_day(clock);
        state[ram::TIME..ram::TIME + 3].copy_from_slice(&[time.seconds, time.minutes, time.hours]);
        machine.edit(Domain::Ram, 0, &state)?;
        let since = Duration::from_raw((u128::from(self.rtc_ticks) << 64) / u128::from(RTC_TICKS));
        let calendar = hs_core::Calendar {
            day_of_week: self.day_of_week,
            ..time
        };
        machine.set_rtc(calendar, since)?;
        Ok(machine)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(ENCODED_BYTES);
        bytes.extend(MAGIC);
        bytes.push(VERSION);
        bytes.extend(&self.eeprom[..]);
        bytes.push(self.eeprom_status);
        bytes.extend(self.sensor_nonvolatile);
        bytes.extend(self.state);
        bytes.extend(self.rtc_ticks.to_le_bytes());
        bytes.push(self.day_of_week);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let bad = Error::Portable;
        if bytes.len() != ENCODED_BYTES || &bytes[..8] != MAGIC || bytes[8] != VERSION {
            return Err(bad);
        }
        let mut rest = &bytes[9..];
        let mut take = |n: usize| {
            let (head, tail) = rest.split_at(n);
            rest = tail;
            head
        };
        let eeprom: Box<[u8; EEPROM_BYTES]> = take(EEPROM_BYTES)
            .to_vec()
            .try_into()
            .map_err(|_| bad.clone())?;
        let eeprom_status = take(1)[0];
        let sensor_nonvolatile = take(SENSOR_BYTES).try_into().map_err(|_| bad.clone())?;
        let state = take(ram::STATE_BYTES).try_into().map_err(|_| bad.clone())?;
        let rtc_ticks = u16::from_le_bytes(take(2).try_into().map_err(|_| bad.clone())?);
        let day_of_week = take(1)[0];
        if u32::from(rtc_ticks) >= RTC_TICKS || day_of_week > 7 {
            return Err(bad);
        }
        Ok(Self {
            eeprom,
            eeprom_status,
            sensor_nonvolatile,
            state,
            rtc_ticks,
            day_of_week,
        })
    }
}
