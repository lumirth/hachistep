//! Host access between execution calls: memories, input and output levels,
//! CPU registers, the RTC, program-style bus access and execution stops.
//!
//! Edits change stored state at the current time without bus cycles, events
//! or elapsed time, like a debugger probe. Program-style bus access instead
//! performs the transaction the CPU would, with its side effects and events.
use super::*;
use crate::{
    cpu::WriteOrigin,
    mcu::rtc::{Calendar, BUSY_TICKS, SECOND_TICKS},
    signals::{Domain, Inputs},
    time::Duration,
};

/// Where execution should stop for inspection. Set stops make the CPU run one
/// access at a time, which is several times slower; clear them to run at speed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stops {
    /// Stop as the CPU begins an instruction at one of these addresses,
    /// before its first access. An interrupt taken there instead does not stop.
    pub breakpoints: Vec<u16>,
    /// Stop after an instruction whose data access falls in a watched range.
    pub watches: Vec<Watch>,
}
/// A range of guest addresses whose CPU data accesses stop execution.
/// Instruction fetches are not watched. Devices report their own memory
/// changes as events instead, such as [`Event::NvByte`] for the EEPROM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Watch {
    pub addresses: core::ops::RangeInclusive<u16>,
    pub reads: bool,
    pub writes: bool,
}

/// The board's stops: a setting of the host, so machines that differ only in
/// them are equal.
#[derive(Clone, Debug, Default)]
pub(super) struct Stopping(Option<Box<StopSet>>);
impl PartialEq for Stopping {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for Stopping {}
impl core::ops::Deref for Stopping {
    type Target = Option<Box<StopSet>>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl core::ops::DerefMut for Stopping {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
/// Active stops as the executor consults them, and a watched access waiting
/// for its instruction to finish.
#[derive(Clone, Debug)]
pub(super) struct StopSet {
    /// One bit per even address.
    breakpoints: Box<[u64; 512]>,
    watches: Vec<Watch>,
    pub hit: Option<StopReason>,
}
impl StopSet {
    fn new(stops: Stops) -> Option<Box<Self>> {
        if stops.breakpoints.is_empty() && stops.watches.is_empty() {
            return None;
        }
        let mut breakpoints = Box::new([0u64; 512]);
        for address in stops.breakpoints {
            let bit = usize::from(address >> 1);
            breakpoints[bit / 64] |= 1 << (bit % 64);
        }
        Some(Box::new(Self {
            breakpoints,
            watches: stops.watches,
            hit: None,
        }))
    }
    /// Whether an instruction beginning at `pc` stops, recording the stop.
    pub fn breakpoint(&mut self, pc: u16) -> bool {
        let bit = usize::from(pc >> 1);
        let hit = self.breakpoints[bit / 64] & 1 << (bit % 64) != 0;
        if hit {
            self.hit = Some(StopReason::Breakpoint { address: pc });
        }
        hit
    }
    /// Record a watched data access of `bytes` at `address`.
    pub fn access(&mut self, address: u16, bytes: u8, write: bool) {
        if self.hit.is_some() {
            return;
        }
        let last = address.saturating_add(u16::from(bytes) - 1);
        let watched = self.watches.iter().any(|w| {
            (if write { w.writes } else { w.reads })
                && *w.addresses.start() <= last
                && address <= *w.addresses.end()
        });
        if watched {
            self.hit = Some(StopReason::Watch { address, write });
        }
    }
}

fn span(domain: Domain, offset: usize, len: usize) -> Result<core::ops::Range<usize>, Error> {
    offset
        .checked_add(len)
        .filter(|&end| end <= domain.size())
        .map(|end| offset..end)
        .ok_or(Error::BadInput("access extends beyond the memory"))
}

impl Machine {
    /// Copy bytes from `domain` starting at `offset`, without side effects.
    pub fn read(&self, domain: Domain, offset: usize, buf: &mut [u8]) -> Result<(), Error> {
        let range = span(domain, offset, buf.len())?;
        let board = &self.board;
        match domain {
            Domain::Flash => {
                buf.copy_from_slice(&board.mcu.firmware(board.observation_time())[range]);
            }
            Domain::Ram => buf.copy_from_slice(&board.mcu.ram()[range]),
            Domain::Eeprom => buf.copy_from_slice(&board.eeprom.bytes(board.now)[range]),
            Domain::EepromStatus => buf[0] = board.eeprom.persistent_status(board.now),
            Domain::SensorNonvolatile => {
                buf.copy_from_slice(&board.sensor.nonvolatile(board.now)[range]);
            }
            Domain::LcdRam => buf.copy_from_slice(&board.lcd.ram()[range]),
            Domain::LcdIcons => buf.copy_from_slice(&board.lcd.icons()[range]),
        }
        Ok(())
    }
    /// Replace bytes in `domain` starting at `offset`, as a debugger probe
    /// would: no bus cycle, event or elapsed time. Fetched instructions and
    /// accesses in progress keep the values they already have. Refused edits
    /// change nothing: flash, which changes only by programming, and cells a
    /// nonvolatile write in progress would overwrite when it finishes.
    /// Icon bytes store only DB0.
    pub fn edit(&mut self, domain: Domain, offset: usize, bytes: &[u8]) -> Result<(), Error> {
        self.check_fault()?;
        let range = span(domain, offset, bytes.len())?;
        let board = &mut self.board;
        match domain {
            Domain::Flash => return Err(Error::BadInput("flash changes only by programming")),
            Domain::Ram => board.mcu.ram[range].copy_from_slice(bytes),
            Domain::Eeprom => board.eeprom.edit(offset, bytes)?,
            Domain::EepromStatus => {
                if let Some(&status) = bytes.first() {
                    board.eeprom.edit_status(status)?;
                }
            }
            Domain::SensorNonvolatile => board.sensor.edit_nonvolatile(offset, bytes)?,
            Domain::LcdRam => board.lcd.ram_mut()[range].copy_from_slice(bytes),
            Domain::LcdIcons => {
                for (cell, byte) in board.lcd.icons_mut()[range].iter_mut().zip(bytes) {
                    *cell = byte & 1;
                }
            }
        }
        Ok(())
    }
    /// Current nonvolatile contents, from which [`Machine::new`] starts a
    /// cold boot of this walker.
    pub fn images(&self) -> Images {
        let board = &self.board;
        Images {
            flash: board.mcu.firmware(board.observation_time()),
            eeprom: Box::new(board.eeprom.bytes(board.now)),
            eeprom_status: board.eeprom.persistent_status(board.now),
            sensor_nonvolatile: board.sensor.nonvolatile(board.now),
        }
    }

    /// The value of every [`Input`](crate::Input) as the board has it now.
    pub fn inputs(&self) -> Inputs {
        let board = &self.board;
        Inputs {
            power: board.connected,
            buttons: board.mcu.gpio.buttons(),
            acceleration: board.sensor.input(),
            supply_millivolts: board.conditions.supply_millivolts,
            temperature_millicelsius: board.conditions.temperature_millicelsius,
            infrared: board.incident_light,
            reset_pin: board.power.reset_drive(),
            nmi_pin: board.mcu.control.nmi_level(),
            digital_pins: board.mcu.gpio.digital_levels(),
            analog_pins: board.analog_pins,
        }
    }
    /// Whether the IR LED is lit, as the last [`Event::Infrared`] reported.
    pub fn infrared_emitting(&self) -> bool {
        self.board.emitting
    }
    /// Buzzer drive, as the last [`Event::Buzzer`] reported.
    pub fn buzzer_drive(&self) -> Piezo {
        self.board.piezo
    }

    /// Replace the CPU registers while it is between instructions: at a
    /// breakpoint, while sleeping, or before the first access of its next
    /// instruction. A changed PC refetches. The CPU reissues its next access
    /// from the current time. Unchanged registers change nothing.
    pub fn set_registers(&mut self, registers: Registers) -> Result<(), Error> {
        self.check_fault()?;
        if registers == self.cpu.registers {
            return Ok(());
        }
        if registers.pc & 1 != 0 {
            return Err(Error::BadInput("instruction addresses are even"));
        }
        if self.board.pending.is_some_and(|p| p.lane != 0) {
            return Err(Error::BadInput("the CPU is partway through an instruction"));
        }
        self.cpu.set_registers(registers)?;
        self.board.pending = None;
        Ok(())
    }

    /// The RTC calendar and the time since its last second boundary. During
    /// the calendar update (the last 62.5 ms of a second) the calendar still
    /// shows the outgoing second, as its registers do.
    pub fn rtc(&self) -> (Calendar, Duration) {
        let mut rtc = self.board.mcu.rtc.clone();
        // Counting is lazy; complete it to the observation point on a copy.
        let _ = rtc.sync(self.board.observation_time(), &self.board.mcu.clocks);
        let since = Duration::from_raw((u128::from(rtc.phase()) << 64) / u128::from(SECOND_TICKS));
        (rtc.calendar(), since)
    }
    /// Set the RTC calendar and how far into the current second it is, which
    /// must be less than 937.5 ms, before the calendar update begins.
    /// Subsecond position rounds down to the RTC's 1/8192 s count. This
    /// replaces any calendar update in progress and raises no interrupt flags.
    pub fn set_rtc(&mut self, calendar: Calendar, since_second: Duration) -> Result<(), Error> {
        self.check_fault()?;
        let ticks = (since_second.raw() * u128::from(SECOND_TICKS)) >> 64;
        let phase = u16::try_from(ticks)
            .ok()
            .filter(|&t| t < BUSY_TICKS)
            .unwrap_or(BUSY_TICKS);
        let board = &mut self.board;
        let mut rtc = board.mcu.rtc.clone();
        rtc.sync(board.observation_time(), &board.mcu.clocks)?;
        rtc.set_calendar(calendar, phase)?;
        board.mcu.rtc = rtc;
        let result = board.refresh_peripherals(schedule::RTC);
        self.latch_error(result)
    }

    /// Read a byte as a CPU MOV.B would, with the access's side effects,
    /// such as clearing a status flag, at the current time.
    pub fn bus_read(&mut self, address: u16, out: &mut dyn Output) -> Result<u8, Error> {
        self.bus_access(address, None, out).map(|v| v as u8)
    }
    /// Write a byte as a CPU MOV.B would, with its side effects and events,
    /// at the current time. A write the CPU could not perform faults the
    /// session as it would during execution.
    pub fn bus_write(
        &mut self,
        address: u16,
        value: u8,
        out: &mut dyn Output,
    ) -> Result<(), Error> {
        self.bus_access(address, Some(value), out).map(|_| ())
    }
    fn bus_access(
        &mut self,
        address: u16,
        value: Option<u8>,
        out: &mut dyn Output,
    ) -> Result<u16, Error> {
        self.check_fault()?;
        let access = Mcu::classify(address, Width::Byte, value.is_some());
        if !access.mapped() {
            return Err(Error::BadInput("no register or memory at this address"));
        }
        let result = (|| {
            let board = &mut self.board;
            board.settle_boundary(&mut self.cpu, out)?;
            board.last_effect = board.now;
            let write = value.map(|v| (u16::from(v), WriteOrigin::MovByte));
            let pc = self.cpu.instruction_pc();
            match board.transact(access, write, pc, out)? {
                Some(done) => Ok(done.value),
                None => {
                    board.reset_mcu(&mut self.cpu, true, out)?;
                    Ok(0)
                }
            }
        })();
        self.latch_error(result)
    }

    /// Replace the execution stops. A run that reaches one returns
    /// [`StopReason::Breakpoint`] or [`StopReason::Watch`] with the CPU
    /// between instructions; running again continues from there.
    pub fn set_stops(&mut self, stops: Stops) {
        *self.board.stops = StopSet::new(stops);
    }
}
