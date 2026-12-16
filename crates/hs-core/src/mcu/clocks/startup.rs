//! Qualified source availability after physical supply loss or oscillator stop.
use super::SourcePower;
use crate::{
    error::Error,
    time::{Duration, Time, TimeError},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum State {
    Stopped = 0,
    Starting(Time) = 1,
    Ready = 2,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Startup {
    rail: u16,
    sources: [State; 3], // main crystal, ROSC, watch crystal
    cold_main: bool,
}
impl Default for Startup {
    fn default() -> Self {
        Self {
            rail: 3000,
            sources: [State::Ready; 3],
            cold_main: false,
        }
    }
}
impl Startup {
    pub fn supplied(&self) -> bool {
        self.rail >= 1800
    }
    pub fn set_rail(&mut self, rail: u16) {
        self.rail = rail;
        if !self.supplied() {
            self.sources = [State::Stopped; 3];
            self.cold_main = true;
        }
    }
    pub fn deadline(&self) -> Option<Time> {
        self.sources
            .iter()
            .filter_map(|s| match s {
                State::Starting(at) => Some(*at),
                _ => None,
            })
            .min()
    }
    pub fn qualify(
        &mut self,
        mut request: SourcePower,
        now: Time,
        rosc_main: bool,
    ) -> Result<SourcePower, Error> {
        let demanded = [request.oscillator, request.on_chip, request.crystal];
        for (i, demand) in demanded.into_iter().enumerate() {
            if !demand || !self.supplied() {
                self.sources[i] = State::Stopped;
                continue;
            }
            if self.sources[i] == State::Stopped {
                let us = match i {
                    0 if !self.cold_main => 0,
                    0 if self.rail >= 2700 => 300,
                    0 if self.rail >= 2200 => 600,
                    0 => 50000,
                    1 => 15,
                    _ if self.rail >= 2200 => 2_000_000,
                    _ => 4_000_000,
                };
                self.sources[i] = State::Starting(
                    now.checked_add(Duration::from_micros(us))
                        .ok_or(TimeError::Overflow)?,
                );
            }
            if matches!(self.sources[i], State::Starting(at) if at <= now) {
                self.sources[i] = State::Ready;
                if i == 0 {
                    self.cold_main = false;
                }
            }
        }
        request.oscillator &= self.sources[0] == State::Ready;
        request.on_chip &= self.sources[1] == State::Ready;
        request.crystal &= self.sources[2] == State::Ready;
        request.main &= if rosc_main {
            request.on_chip
        } else {
            request.oscillator
        };
        request.watch &= if request.watch_on_chip {
            request.on_chip
        } else {
            request.crystal
        };
        Ok(request)
    }
}

impl Startup {}

impl Startup {
    /// The time until each starting source oscillates, in save-state order:
    /// main crystal, watch crystal, on-chip oscillator; and whether the main
    /// crystal starts cold.
    pub(crate) fn save_state(&self, now: Time) -> ([u128; 3], bool) {
        let left = |state: State| match state {
            State::Starting(at) => at.raw().saturating_sub(now.raw()),
            _ => 0,
        };
        (
            [
                left(self.sources[0]),
                left(self.sources[2]),
                left(self.sources[1]),
            ],
            self.cold_main,
        )
    }
    /// Resume the start-ups a save state recorded. Sources it records as
    /// running are ready.
    pub(crate) fn load_state(
        &mut self,
        starting: [u128; 3],
        cold_main: bool,
        now: Time,
    ) -> Result<(), Error> {
        self.settle();
        for (source, left) in [(0, starting[0]), (2, starting[1]), (1, starting[2])] {
            if left != 0 {
                self.sources[source] = State::Starting(
                    now.raw()
                        .checked_add(left)
                        .map(Time::from_raw)
                        .ok_or(TimeError::Overflow)?,
                );
            }
        }
        self.cold_main = cold_main;
        Ok(())
    }
    /// Sources a loaded machine needs start already running.
    pub(crate) fn settle(&mut self) {
        for source in &mut self.sources {
            if matches!(source, State::Starting(_)) {
                *source = State::Ready;
            }
        }
    }
}
