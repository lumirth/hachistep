//! The walker's infrared signal as bytes, for links that carry bytes instead of
//! light: network peers, emulated consoles and other walkers.
//!
//! The firmware drives its emitter through the SCI at 115200 baud, 8N1, with
//! IrDA SIR encoding (`IrConfigure` in the pw decompilation): each zero bit,
//! the start bit included, is a pulse of 3/16 of a bit time, and a one bit is
//! dark. Peers frame packets by silence, so bytes travel in bursts that end
//! when the line stays idle for three bit times.
use hs_core::{Duration, Input, Time, TimedInput};

/// One bit time at 115200 baud.
pub const BIT: Duration = Duration::from_raw((1u128 << 64) / 115_200);
/// Bit times a burst's line stays idle before it is complete.
pub const IDLE_BITS: u128 = 3;
/// Longest burst returned at once.
pub const MAX_BURST: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A frame lacked its stop bit: the signal is not 115200 baud 8N1.
    Framing,
    /// A time beyond the representable range.
    Overflow,
    /// An edge earlier than one already taken.
    Order,
}
impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Framing => "infrared signal is not 115200 baud 8N1",
            Self::Overflow => "infrared time overflow",
            Self::Order => "infrared edges arrived out of time order",
        })
    }
}
impl std::error::Error for Error {}

/// Turns the walker's emitter edges, from `Event::Infrared`, into bursts of
/// bytes.
#[derive(Clone, Debug, Default)]
pub struct Decoder {
    /// Start of the frame being received, and which of its bit cells pulsed.
    frame: Option<(Time, u16)>,
    burst: Vec<u8>,
    /// End of the last complete frame.
    end: Time,
}
impl Decoder {
    /// Take one emitter edge. Edges arrive in time order. Returns the burst
    /// that was complete before this edge, so a burst never runs into the next.
    pub fn edge(&mut self, at: Time, emitting: bool) -> Result<Option<Vec<u8>>, Error> {
        let done = self.burst(at)?;
        if !emitting {
            return Ok(done);
        }
        match &mut self.frame {
            None => self.frame = Some((at, 1)),
            Some((start, pulses)) => {
                let since = at.raw().checked_sub(start.raw()).ok_or(Error::Order)?;
                let cell = (since + BIT.raw() / 2) / BIT.raw();
                if cell < 10 {
                    *pulses |= 1 << cell;
                } else {
                    // A start bit at the frame's end, as with bytes sent back
                    // to back, begins the next frame even when rounding puts
                    // it a moment early; a receiver resynchronizes on it.
                    let end = Time::from_raw(start.raw() + BIT.raw() * 10);
                    self.settle(end)?;
                    self.frame = Some((at, 1));
                }
            }
        }
        Ok(done)
    }
    /// The burst complete by `now`, once the line has stayed idle long enough
    /// or [`MAX_BURST`] bytes have arrived.
    pub fn burst(&mut self, now: Time) -> Result<Option<Vec<u8>>, Error> {
        self.settle(now)?;
        let quiet = self.end.raw().saturating_add(BIT.raw() * IDLE_BITS);
        let done = self.frame.is_none() && (now.raw() >= quiet || self.burst.len() >= MAX_BURST);
        Ok((done && !self.burst.is_empty()).then(|| std::mem::take(&mut self.burst)))
    }
    /// Whether a byte or burst is still being received.
    pub fn busy(&self) -> bool {
        self.frame.is_some() || !self.burst.is_empty()
    }
    /// The end of the last complete byte.
    pub fn end(&self) -> Time {
        self.end
    }
    fn settle(&mut self, now: Time) -> Result<(), Error> {
        let Some((start, pulses)) = self.frame else {
            return Ok(());
        };
        let end = start
            .raw()
            .checked_add(BIT.raw() * 10)
            .ok_or(Error::Overflow)?;
        if now.raw() < end {
            return Ok(());
        }
        self.frame = None;
        if pulses & 1 << 9 != 0 {
            return Err(Error::Framing);
        }
        self.burst.push(!(pulses >> 1) as u8);
        self.end = Time::from_raw(end);
        Ok(())
    }
}

/// Turns received bytes into the pulses a peer's emitter would produce, as
/// inputs for the receiving walker.
#[derive(Clone, Debug, Default)]
pub struct Encoder {
    end: Time,
}
impl Encoder {
    /// Pulses for `bytes`, sent back to back from `at` or the end of the
    /// previous byte, whichever is later.
    pub fn bytes(
        &mut self,
        at: Time,
        bytes: &[u8],
        inputs: &mut Vec<TimedInput>,
    ) -> Result<(), Error> {
        for &byte in bytes {
            let start = at.max(self.end);
            for cell in 0..9u128 {
                if cell == 0 || byte & (1 << (cell - 1)) == 0 {
                    let rise = start
                        .raw()
                        .checked_add(BIT.raw() * cell)
                        .ok_or(Error::Overflow)?;
                    let fall = rise
                        .checked_add(BIT.raw() * 3 / 16)
                        .ok_or(Error::Overflow)?;
                    inputs.push(TimedInput {
                        at: Time::from_raw(rise),
                        input: Input::InfraredLevel(true),
                    });
                    inputs.push(TimedInput {
                        at: Time::from_raw(fall),
                        input: Input::InfraredLevel(false),
                    });
                }
            }
            let end = start
                .raw()
                .checked_add(BIT.raw() * 10)
                .ok_or(Error::Overflow)?;
            self.end = Time::from_raw(end);
        }
        Ok(())
    }
    /// The end of the last byte sent.
    pub fn end(&self) -> Time {
        self.end
    }
    /// Send nothing before `at`, so the next bytes start a separate burst.
    pub fn hold(&mut self, at: Time) {
        self.end = self.end.max(at);
    }
}
