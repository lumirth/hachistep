use crate::time::Time;
use core::ops::ControlFlow;

/// Electrical pin drive. Board pulls and drivers resolve high impedance.
#[derive(borsh::BorshSerialize, borsh::BorshDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
#[borsh(use_discriminant = true)]
pub enum Drive {
    Floating = 0,
    Low = 1,
    High = 2,
}
/// Differential buzzer polarity. It contains no voltage amplitude or measured
/// acoustic response.
#[derive(borsh::BorshSerialize, borsh::BorshDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
#[borsh(use_discriminant = true)]
pub enum Piezo {
    Negative = 0,
    Neutral = 1,
    Positive = 2,
}
/// A memory on the board. Nonvolatile events, [`crate::Machine::read`] and
/// [`crate::Machine::edit`] address its bytes by offset from its start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Domain {
    /// H8 internal flash at guest address 0. Changes only through flash
    /// programming, so edits are refused.
    Flash,
    /// H8 on-chip RAM at guest address `0xF780`.
    Ram,
    /// M95512 EEPROM array. Edits overlapping a page being programmed are
    /// refused, since its programming would overwrite them.
    Eeprom,
    /// The M95512 status register's nonvolatile bits: SRWD, BP1 and BP0.
    /// Other bits, and edits during status programming, are refused.
    EepromStatus,
    /// BMA150 nonvolatile image, registers `0x2B..=0x3D`. The sensor's
    /// working registers load edits at its next image copy, as after reset.
    /// Edits during nonvolatile programming are refused.
    SensorNonvolatile,
    /// NT7508 display data RAM, in controller order.
    LcdRam,
    /// NT7508 icon plane; only DB0 of each byte is stored, so edits keep
    /// that bit.
    LcdIcons,
}
impl Domain {
    pub const ALL: [Self; 7] = [
        Self::Flash,
        Self::Ram,
        Self::Eeprom,
        Self::EepromStatus,
        Self::SensorNonvolatile,
        Self::LcdRam,
        Self::LcdIcons,
    ];
    /// Length in bytes.
    pub const fn size(self) -> usize {
        match self {
            Self::Flash => crate::mcu::FLASH_SIZE,
            Self::Ram => crate::mcu::RAM_SIZE,
            Self::Eeprom => 0x10000,
            Self::EepromStatus => 1,
            Self::SensorNonvolatile => 0x13,
            Self::LcdRam => 4096,
            Self::LcdIcons => 256,
        }
    }
    /// Where the CPU addresses the first byte, for memories on its bus.
    pub const fn guest_address(self) -> Option<u16> {
        match self {
            Self::Flash => Some(0),
            Self::Ram => Some(crate::mcu::RAM_START),
            _ => None,
        }
    }
    /// Whether the contents survive the loss of power; see [`crate::Images`].
    pub const fn nonvolatile(self) -> bool {
        matches!(
            self,
            Self::Flash | Self::Eeprom | Self::EepromStatus | Self::SensorNonvolatile
        )
    }
    /// Lowercase name, for command lines and reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Flash => "flash",
            Self::Ram => "ram",
            Self::Eeprom => "eeprom",
            Self::EepromStatus => "eeprom-status",
            Self::SensorNonvolatile => "sensor-nv",
            Self::LcdRam => "lcd-ram",
            Self::LcdIcons => "lcd-icons",
        }
    }
}

/// Timed hardware output delivered through [`Output`]. Inspection and capture
/// emit no events. Use [`Event::time`] for the exact timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Power {
        at: Time,
        on: bool,
    },
    #[cfg(feature = "trace")]
    Bus {
        at: Time,
        pc: u16,
        address: u16,
        width: u8,
        write: bool,
        value: u16,
    },
    LcdWrite {
        at: Time,
        page: u8,
        column_byte: u16,
        value: u8,
    },
    LcdControl {
        at: Time,
        command: u8,
        parameter: Option<u8>,
    },
    Buzzer {
        at: Time,
        drive: Piezo,
    },
    Infrared {
        at: Time,
        emitting: bool,
    },
    /// Persistent progress in a nonvolatile [`Domain`].
    NvByte {
        at: Time,
        domain: Domain,
        offset: u16,
        value: u8,
    },
    NvCommit {
        at: Time,
        domain: Domain,
        offset: u16,
        length: u16,
    },
    NvInterrupted {
        at: Time,
        domain: Domain,
        offset: u16,
        length: u16,
    },
    Reset {
        at: Time,
        watchdog: bool,
    },
}
/// Receives synchronous hardware events. A closure returning `ControlFlow<()>`,
/// `Vec<Event>` and `()` also implement this trait.
///
/// NvByte reports persistent data when an operation's physical progress is
/// settled; NvCommit/NvInterrupted close its
/// enclosing address range after all affected bytes have been delivered. A
/// wrapped EEPROM write encloses the whole page. A flash pulse can
/// report progress before it ends. The callback must not re-enter the machine.
///
/// Events arrive in timestamp order, unless the sink accepts late output
/// (`exact_stops`): then each source's events are still in order, but a serial
/// device's events (LCD, EEPROM) and the infrared transmitter's can follow
/// other events with later timestamps. Every event carries its exact time.
///
/// Return `Break(())` to end `Machine::run_until` after all effects at the
/// current timestamp finish. Further events at that timestamp are still
/// delivered. The returned exclusive horizon is one time quantum after those
/// effects, or the CPU's later position for a sink that accepts late output.
/// Immediate power operations finish completely regardless of this return value.
pub trait Output {
    fn event(&mut self, event: Event) -> ControlFlow<()>;
    /// Whether a `Break` must end the run one quantum after the event that
    /// returned it. A sink that never stops, or stops only to abandon the run,
    /// returns false; the core may then perform plain serial work and infrared
    /// transmission late, when it is next observed, delivering its events after other sources' later
    /// events and ending a stopped run at the CPU's position. Hardware behavior
    /// and every source's event order are the same either way.
    fn exact_stops(&self) -> bool {
        true
    }
}
impl<F: FnMut(Event) -> ControlFlow<()>> Output for F {
    fn event(&mut self, event: Event) -> ControlFlow<()> {
        self(event)
    }
}
impl Output for () {
    fn event(&mut self, _: Event) -> ControlFlow<()> {
        ControlFlow::Continue(())
    }
    fn exact_stops(&self) -> bool {
        false
    }
}
impl Output for Vec<Event> {
    fn event(&mut self, event: Event) -> ControlFlow<()> {
        self.push(event);
        ControlFlow::Continue(())
    }
    fn exact_stops(&self) -> bool {
        false
    }
}

/// Specific force in micro-g in sensor coordinates, including gravity. Input
/// values are held until the next acceleration input, forming a piecewise-constant
/// trajectory. The sensor samples and filters it independently.
#[derive(borsh::BorshSerialize, borsh::BorshDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Acceleration {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}
impl Acceleration {
    /// Specific force in micro-g in sensor coordinates. Includes gravity.
    pub const STILL: Self = Self {
        x: 0,
        y: 0,
        z: 1_000_000,
    };
}
#[derive(
    borsh::BorshSerialize, borsh::BorshDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq,
)]
pub struct Buttons {
    pub left: bool,
    pub center: bool,
    pub right: bool,
}
impl Buttons {
    pub const RELEASED: Self = Self {
        left: false,
        center: false,
        right: false,
    };
}
/// A package analog node driven by an electrical fixture. `None` releases
/// the override and restores the voltage supplied by the board.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AnalogPin {
    Pb0,
    Pb1,
    Pb2,
    Pb3,
    Pb4,
    Pb5,
    Vcref,
}
impl AnalogPin {
    pub const fn index(self) -> usize {
        self as usize
    }
}
/// Package nodes exposed for electrical fixtures.
/// A level is used only while the selected pin function is an input; release
/// restores the board pull. Output contention remains outside this fixture API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DigitalPin {
    P10,
    P11,
    P12,
    P30,
    P31,
    P32,
    P90,
    P91,
    P92,
    P93,
    Adtrg,
}
impl DigitalPin {
    pub const fn index(self) -> usize {
        self as usize
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// Connect or remove the board's common power supply.
    Power(bool),
    Buttons(Buttons),
    Acceleration(Acceleration),
    SupplyMillivolts(u16),
    TemperatureMillicelsius(i32),
    InfraredLevel(bool),
    ResetPin(bool),
    /// Electrical fixture for the dedicated NMI pin, which idles high in user mode.
    NmiPin(bool),
    DigitalPin {
        pin: DigitalPin,
        level: Option<bool>,
    },
    AnalogPin {
        pin: AnalogPin,
        millivolts: Option<u16>,
    },
}
/// The value of every [`Input`] as the board has it, whether from the
/// initial [`crate::Conditions`] or a later input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inputs {
    pub power: bool,
    pub buttons: Buttons,
    pub acceleration: Acceleration,
    pub supply_millivolts: u16,
    pub temperature_millicelsius: i32,
    /// Incident light at the IR receiver.
    pub infrared: bool,
    /// The drive on RES; `None` until an input drives it.
    pub reset_pin: Option<bool>,
    pub nmi_pin: bool,
    /// Fixture levels, indexed by [`DigitalPin::index`].
    pub digital_pins: [Option<bool>; 11],
    /// Fixture voltages, indexed by [`AnalogPin::index`].
    pub analog_pins: [Option<u16>; 7],
}
/// One physical change at an absolute emulated timestamp. Same-time independent
/// properties form a batch; duplicate assignments to a property are rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedInput {
    pub at: Time,
    pub input: Input,
}

impl Event {
    /// Exact 64.64 timestamp, independent of human-readable Debug formatting.
    pub fn time(self) -> Time {
        match self {
            Event::Power { at, .. }
            | Event::LcdWrite { at, .. }
            | Event::LcdControl { at, .. }
            | Event::Buzzer { at, .. }
            | Event::Infrared { at, .. }
            | Event::NvByte { at, .. }
            | Event::NvCommit { at, .. }
            | Event::NvInterrupted { at, .. }
            | Event::Reset { at, .. } => at,
            #[cfg(feature = "trace")]
            Event::Bus { at, .. } => at,
        }
    }
}
