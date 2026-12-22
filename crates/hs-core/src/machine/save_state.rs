//! The PWSTATE save state (docs/save-state.md): capture with nothing in
//! flight, chunk encoding, and loading into a new machine.
use super::*;
use crate::{
    cpu::Cpu,
    devices::{bma150::Bma150, m95512, nt7508::Nt7508},
    mcu::RAM_SIZE,
    save_state::{require, Hidden, Io, Phase, IO_SIZE},
    signals::{Acceleration, Buttons},
    time::Duration,
};

const MAGIC: &[u8; 8] = b"PWSTATE\0";
const VERSION: u16 = 1;
const POKEWALKER: u8 = 0;
const PINS_SIZE: usize = 20;
const EEPROM_CHUNK: usize = 0x10000 + 2;
/// A loaded machine's first instant when the state has no `time` chunk. It
/// leaves room for each oscillator's last edge before capture.
const LOADED_START: Time = Time::from_raw(1 << 64);
const SUM_SIZE: usize = 32;
/// How far [`Machine::capture`] runs to finish an instruction.
const INSTRUCTION_LIMIT: Duration = Duration::from_millis(10);

/// What a save state includes besides the hardware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveOptions {
    /// Include the flash, so the state alone is a whole walker. Without it,
    /// loading needs the firmware the walker started from, and capture fails
    /// if the firmware has reprogrammed the flash since.
    pub flash: bool,
    /// When the state was captured, for frontends that move a walker's
    /// clock on by the real time since.
    pub wall: Option<WallClock>,
}
impl Default for SaveOptions {
    fn default() -> Self {
        Self {
            flash: true,
            wall: None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WallClock {
    pub unix_millis: i64,
    /// Minutes east of UTC.
    pub utc_offset_minutes: i16,
}
/// A save state's identity, read without loading it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveStateInfo {
    /// SHA-256 of the firmware the walker started from.
    pub firmware_sha256: [u8; 32],
    /// Whether the state holds the flash, or needs that firmware to load.
    pub flash: bool,
    pub wall: Option<WallClock>,
    /// The emulated time at capture, when the writer recorded it. A loaded
    /// machine continues from here.
    pub time: Option<Time>,
    pub clocks: Frequencies,
    /// The board's battery-sensing drop, as [`Conditions`] names it.
    pub battery_sense_drop_millivolts: u16,
}

/// Critical chunks this version reads, with their least sizes: those before
/// `FLSH` are required, the rest present only when they apply.
const CRITICAL: [(&[u8; 4], usize); 15] = [
    (b"INFO", 33),
    (b"CPU ", Cpu::SAVE_STATE_SIZE),
    (b"RAM ", RAM_SIZE),
    (b"IO  ", IO_SIZE),
    (b"HIDN", Hidden::SIZE),
    (b"EEPR", EEPROM_CHUNK),
    (b"SENS", Bma150::SAVE_STATE_SIZE),
    (b"LCD ", Nt7508::SAVE_STATE_SIZE),
    (b"PINS", PINS_SIZE),
    (b"FLSH", crate::mcu::FLASH_SIZE),
    (b"EEPA", m95512::ACTIVITY_SIZE),
    (b"SENA", Bma150::ACTIVITY_SIZE),
    (b"LCDA", Nt7508::ACTIVITY_SIZE),
    (b"SSUA", crate::mcu::ssu::Ssu::ACTIVITY_SIZE),
    (b"SCIA", crate::mcu::sci::Sci::ACTIVITY_SIZE),
];
const REQUIRED: usize = 9;
/// Each refinement with the revision this version reads and writes, which
/// changes only when its contents change meaning, and its size.
const REFINEMENTS: [(&[u8; 4], u16, usize); 4] = [
    (b"hosc", 1, Phase::OSCILLATORS),
    (b"hbma", 1, Bma150::MODEL_SIZE),
    (b"hlcd", 1, Nt7508::SCAN_SIZE),
    (b"hfla", 1, 0),
];
/// Ancillary chunks this version reads, with their least sizes; a shorter
/// one is skipped.
const ANCILLARY: [(&[u8; 4], usize); 3] = [(b"wall", 10), (b"cond", 26), (b"time", 16)];

/// A save-state container whose header, framing and checksum check out
/// (docs/save-state.md#container): the chunks in file order, `SUM ` aside.
/// Frontends use it to add or read chunks of their own.
pub struct StateFile<'a> {
    pub version: u16,
    pub flags: u16,
    chunks: Vec<([u8; 4], &'a [u8])>,
}
impl<'a> StateFile<'a> {
    /// Fails with [`Error::Corrupt`] when the container is damaged.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        require(
            bytes.len() >= 12 && &bytes[..8] == MAGIC,
            "not a Pokéwalker save state",
        )?;
        let mut chunks = Vec::new();
        let mut rest = &bytes[12..];
        loop {
            require(rest.len() >= 8, "save state lacks its checksum")?;
            let tag: [u8; 4] = rest[..4].try_into().expect("sized");
            let size = u32::from_le_bytes(rest[4..8].try_into().expect("sized")) as usize;
            require(
                tag.iter().all(|b| b.is_ascii_graphic() || *b == b' '),
                "save-state chunk tag is not ASCII",
            )?;
            require(rest.len() - 8 >= size, "truncated save-state chunk")?;
            let payload = &rest[8..8 + size];
            if &tag == b"SUM " {
                let before = bytes.len() - rest.len();
                require(
                    size == SUM_SIZE && rest.len() == 8 + SUM_SIZE,
                    "save state continues past its checksum",
                )?;
                require(
                    Sha256::digest(&bytes[..before])[..] == payload[..],
                    "save state is corrupt: its checksum does not match",
                )?;
                return Ok(Self {
                    version: u16::from_le_bytes([bytes[8], bytes[9]]),
                    flags: u16::from_le_bytes([bytes[10], bytes[11]]),
                    chunks,
                });
            }
            chunks.push((tag, payload));
            rest = &rest[8 + size..];
        }
    }
    pub fn chunks(&self) -> &[([u8; 4], &'a [u8])] {
        &self.chunks
    }
    /// The first chunk tagged `tag`.
    pub fn get(&self, tag: &[u8; 4]) -> Option<&'a [u8]> {
        self.chunks.iter().find(|(t, _)| t == tag).map(|c| c.1)
    }
    /// The file with `chunks` in place of any it holds with those tags; an
    /// empty payload removes its tag.
    pub fn with(&self, chunks: &[([u8; 4], &[u8])]) -> Vec<u8> {
        let mut out = StateWriter::new();
        for (tag, payload) in &self.chunks {
            if !chunks.iter().any(|(t, _)| t == tag) {
                out.chunk(*tag, payload);
            }
        }
        for (tag, payload) in chunks {
            if !payload.is_empty() {
                out.chunk(*tag, payload);
            }
        }
        out.finish()
    }
}

/// Writes a save-state container of this format version: chunks in order,
/// then the checksum.
pub struct StateWriter(Vec<u8>);
impl Default for StateWriter {
    fn default() -> Self {
        Self::new()
    }
}
impl StateWriter {
    pub fn new() -> Self {
        let mut out = Vec::with_capacity(128 << 10);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        Self(out)
    }
    pub fn chunk(&mut self, tag: [u8; 4], payload: &[u8]) -> &mut Self {
        self.0.extend_from_slice(&tag);
        self.0
            .extend_from_slice(&(payload.len() as u32).to_le_bytes());
        self.0.extend_from_slice(payload);
        self
    }
    pub fn finish(mut self) -> Vec<u8> {
        let sum = Sha256::digest(&self.0);
        self.chunk(*b"SUM ", &sum);
        self.0
    }
}

/// A save state this version can load, its contents checked for size.
struct Chunks<'a>(StateFile<'a>);
impl<'a> Chunks<'a> {
    /// Judge a file as docs/save-state.md#reading orders it.
    fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        let file = StateFile::parse(bytes)?;
        if file.version != VERSION {
            return Err(Error::UnsupportedState(
                "save state from an unknown format version",
            ));
        }
        if file.flags != 0 {
            return Err(Error::UnsupportedState(
                "save state uses header flags this version does not know",
            ));
        }
        let critical = |tag: &[u8; 4]| CRITICAL.iter().find(|(t, _)| *t == tag);
        if file
            .chunks()
            .iter()
            .any(|(tag, _)| tag[0].is_ascii_uppercase() && critical(tag).is_none())
        {
            return Err(Error::UnsupportedState(
                "save state needs a chunk this version does not know",
            ));
        }
        if file
            .get(b"INFO")
            .and_then(|info| info.get(32))
            .is_some_and(|&hardware| hardware != POKEWALKER)
        {
            return Err(Error::UnsupportedState("save state is from other hardware"));
        }
        for (i, (tag, payload)) in file.chunks().iter().enumerate() {
            require(
                file.chunks()[..i].iter().all(|(t, _)| t != tag),
                "repeated save-state chunk",
            )?;
            let least = match (critical(tag), REFINEMENTS.iter().find(|r| r.0 == tag)) {
                (Some((_, size)), _) => *size,
                // A refinement in another revision is another model's state.
                (_, Some((_, revision, size)))
                    if revision.to_le_bytes() == payload[..2.min(payload.len())] =>
                {
                    2 + size
                }
                _ => 0,
            };
            require(payload.len() >= least, "short save-state chunk")?;
        }
        require(
            CRITICAL[..REQUIRED]
                .iter()
                .all(|(tag, _)| file.get(tag).is_some()),
            "save state lacks a required chunk",
        )?;
        Ok(Self(file))
    }
    fn required(&self, tag: &[u8; 4]) -> &'a [u8] {
        self.0.get(tag).expect("required chunks are checked")
    }
    fn optional(&self, tag: &[u8; 4]) -> Option<&'a [u8]> {
        self.0.get(tag)
    }
    /// A refinement in the revision this version reads, without its revision.
    fn refinement(&self, i: usize) -> Option<&'a [u8]> {
        let (tag, revision, _) = REFINEMENTS[i];
        let payload = self.0.get(tag)?;
        (payload.len() >= 2 && payload[..2] == revision.to_le_bytes()).then(|| &payload[2..])
    }
    fn ancillary(&self, tag: &[u8; 4]) -> Option<&'a [u8]> {
        let (_, size) = ANCILLARY.iter().find(|(t, _)| *t == tag)?;
        self.0.get(tag).filter(|p| p.len() >= *size)
    }
    fn info(&self) -> Result<SaveStateInfo, Error> {
        let defaults = Conditions::default();
        let (clocks, battery_sense_drop_millivolts) = match self.ancillary(b"cond") {
            Some(c) => {
                let hz =
                    |i: usize| u64::from_le_bytes(c[i * 8..i * 8 + 8].try_into().expect("sized"));
                let clocks = Frequencies {
                    main_hz: hz(0),
                    watch_hz: hz(1),
                    on_chip_hz: hz(2),
                };
                require(
                    clocks.main_hz > 0 && clocks.watch_hz > 0 && clocks.on_chip_hz > 0,
                    "save-state clock frequency is zero",
                )?;
                (clocks, u16::from_le_bytes([c[24], c[25]]))
            }
            None => (defaults.clocks, defaults.battery_sense_drop_millivolts),
        };
        Ok(SaveStateInfo {
            firmware_sha256: self.required(b"INFO")[..32].try_into().expect("sized"),
            flash: self.optional(b"FLSH").is_some(),
            wall: self.ancillary(b"wall").map(|w| WallClock {
                unix_millis: i64::from_le_bytes(w[..8].try_into().expect("sized")),
                utc_offset_minutes: i16::from_le_bytes([w[8], w[9]]),
            }),
            time: self
                .ancillary(b"time")
                .map(|t| Time::from_raw(u128::from_le_bytes(t[..16].try_into().expect("sized")))),
            clocks,
            battery_sense_drop_millivolts,
        })
    }
}
const HOSC: usize = 0;
const HBMA: usize = 1;
const HLCD: usize = 2;
const HFLA: usize = 3;

fn mode_from(byte: u8) -> Result<crate::mcu::control::Mode, Error> {
    use crate::mcu::control::Mode;
    Ok(match byte {
        0 => Mode::Active,
        1 => Mode::Subactive,
        2 => Mode::Sleep,
        3 => Mode::Subsleep,
        4 => Mode::Watch,
        5 => Mode::Standby,
        _ => return Err(Error::Corrupt("save-state CPU mode out of range")),
    })
}

impl Images {
    /// Recovery: the persistent images of an intact save state, read even
    /// when this version cannot load it. A walker started from them powers
    /// on afresh, losing RAM, the clock and steps since the firmware's last
    /// save, so a frontend offers this only as the user's choice. Without
    /// `FLSH`, `firmware` supplies the flash and must match the state's hash.
    pub fn recover(bytes: &[u8], firmware: Option<&[u8]>) -> Result<Self, Error> {
        Self::from_state(&StateFile::parse(bytes)?, firmware, true)
    }
    /// [`Images::recover`] onto `flash` whatever firmware the state names,
    /// when the user has chosen to start the state's EEPROM on other
    /// firmware. A state's own flash, when it has one, still wins.
    pub fn recover_onto(bytes: &[u8], flash: &[u8]) -> Result<Self, Error> {
        Self::from_state(&StateFile::parse(bytes)?, Some(flash), false)
    }
    fn from_state(file: &StateFile, firmware: Option<&[u8]>, check: bool) -> Result<Self, Error> {
        let info = file.get(b"INFO").filter(|i| i.len() >= 33);
        let eepr = file.get(b"EEPR").filter(|e| e.len() >= 0x10001);
        let sens = file.get(b"SENS").filter(|s| s.len() >= 0x3e + 0x13);
        let (Some(info), Some(eepr), Some(sens)) = (info, eepr, sens) else {
            return Err(Error::Corrupt("save state lacks its persistent images"));
        };
        if let Some(firmware) = firmware.filter(|_| check) {
            require(
                Sha256::digest(firmware)[..] == info[..32],
                "the firmware is not the one this save state started from",
            )?;
        }
        let flash = match (file.get(b"FLSH"), firmware) {
            (Some(f), _) if f.len() >= crate::mcu::FLASH_SIZE => &f[..crate::mcu::FLASH_SIZE],
            (_, Some(firmware)) => firmware,
            _ => {
                return Err(Error::BadInput(
                    "this save state needs the firmware it started from",
                ))
            }
        };
        let mut images = Images::new(flash, &eepr[..0x10000])?;
        images.eeprom_status = eepr[0x10000] & 0x8c;
        images
            .sensor_nonvolatile
            .copy_from_slice(&sens[0x3e..0x3e + 0x13]);
        Ok(images)
    }
}

impl SaveStateInfo {
    /// Read a save state's identity without loading it. Fails with
    /// [`Error::Corrupt`] for a damaged file and [`Error::UnsupportedState`]
    /// for one this version cannot load.
    pub fn inspect(bytes: &[u8]) -> Result<Self, Error> {
        Chunks::parse(bytes)?.info()
    }
}

impl Machine {
    /// Capture a save state: the walker as its chips define it, with any
    /// transfer or write under way, in the format docs/save-state.md
    /// specifies. Fails with [`Error::Busy`] partway through an
    /// instruction, which [`Machine::capture`] finishes first. This neither
    /// advances the machine nor changes it.
    pub fn save_state(&self, options: &SaveOptions) -> Result<Vec<u8>, Error> {
        self.board_capturable()?;
        let inputs = self.inputs();
        let mut view = self.clone_state();
        let b = &mut view.board;
        let now = b.now;
        b.sensor.sync_local_until(now, true)?;
        if b.mcu.sync(now, &mut ())? {
            return Err(Error::Busy("a watchdog reset"));
        }
        let mut io = Io([0; IO_SIZE]);
        let mut hidden = Hidden::default();
        b.mcu.save_state(now, &mut io, &mut hidden)?;
        let mut activities = b.mcu.save_activity(now)?;
        let cpu = view.cpu.save_state(
            view.board.mcu.control.mode as u8,
            view.code_at(view.cpu.registers.pc),
            view.board.mcu.control.sleeping(),
        )?;
        let b = &view.board;
        let (eeprom, status, wel) = b.eeprom.save_state();
        activities.extend(b.eeprom.save_activity(now).map(|a| (*b"EEPA", a)));
        let (sensor, sensor_model) = b.sensor.save_state(now)?;
        activities.extend(b.sensor.save_activity(now).map(|a| (*b"SENA", a)));
        let (lcd, scan) = b.lcd.save_state(now)?;
        activities.extend(b.lcd.save_activity(now).map(|a| (*b"LCDA", a)));
        let flash = b.mcu.firmware(now);
        if !options.flash && Sha256::digest(&flash[..])[..] != b.firmware_origin[..] {
            return Err(Error::BadInput(
                "the firmware has reprogrammed the flash, so the state must include it",
            ));
        }

        let mut out = StateWriter::new();
        let mut info = b.firmware_origin.to_vec();
        info.push(POKEWALKER);
        out.chunk(*b"INFO", &info);
        out.chunk(*b"CPU ", &cpu);
        out.chunk(*b"RAM ", &b.mcu.ram[..]);
        out.chunk(*b"IO  ", &io.0);
        out.chunk(*b"HIDN", &hidden.encode());
        let mut eepr = eeprom.to_vec();
        eepr.extend_from_slice(&[status, u8::from(wel)]);
        out.chunk(*b"EEPR", &eepr);
        out.chunk(*b"SENS", &sensor);
        out.chunk(*b"LCD ", &lcd);
        let mut pins = Vec::with_capacity(PINS_SIZE);
        let buttons = inputs.buttons;
        pins.push(
            u8::from(buttons.left) | u8::from(buttons.center) << 1 | u8::from(buttons.right) << 2,
        );
        pins.push(u8::from(inputs.infrared));
        for v in [
            inputs.acceleration.x,
            inputs.acceleration.y,
            inputs.acceleration.z,
        ] {
            pins.extend_from_slice(&v.to_le_bytes());
        }
        pins.extend_from_slice(&inputs.supply_millivolts.to_le_bytes());
        pins.extend_from_slice(&inputs.temperature_millicelsius.to_le_bytes());
        out.chunk(*b"PINS", &pins);
        for (tag, payload) in &activities {
            out.chunk(*tag, payload);
        }
        if options.flash {
            out.chunk(*b"FLSH", &flash[..]);
        }
        if let Some(wall) = options.wall {
            let mut w = wall.unix_millis.to_le_bytes().to_vec();
            w.extend_from_slice(&wall.utc_offset_minutes.to_le_bytes());
            out.chunk(*b"wall", &w);
        }
        let (conditions, defaults) = (b.conditions, Conditions::default());
        if conditions.clocks != defaults.clocks
            || conditions.battery_sense_drop_millivolts != defaults.battery_sense_drop_millivolts
        {
            let clocks = conditions.clocks;
            let mut c = Vec::with_capacity(26);
            for hz in [clocks.main_hz, clocks.watch_hz, clocks.on_chip_hz] {
                c.extend_from_slice(&hz.to_le_bytes());
            }
            c.extend_from_slice(&conditions.battery_sense_drop_millivolts.to_le_bytes());
            out.chunk(*b"cond", &c);
        }
        let exposure = b.mcu.flash.exposure();
        let mut oscillators = Phase::encode_all(&hidden.phases);
        oscillators.extend_from_slice(&hidden.dividers);
        for (i, model) in [oscillators, sensor_model, scan, exposure]
            .iter()
            .enumerate()
        {
            if i == HFLA && model.is_empty() {
                continue;
            }
            let (tag, revision, _) = REFINEMENTS[i];
            let mut payload = revision.to_le_bytes().to_vec();
            payload.extend_from_slice(model);
            out.chunk(*tag, &payload);
        }
        out.chunk(*b"time", &now.raw().to_le_bytes());
        Ok(out.finish())
    }

    /// The word memory holds at `pc`, which a loaded CPU holds as fetched
    /// ahead of the next instruction.
    fn code_at(&self, pc: u16) -> Option<u16> {
        if usize::from(pc) + 1 < crate::mcu::FLASH_SIZE {
            let mut word = [0; 2];
            self.board
                .mcu
                .read_flash(usize::from(pc), &mut word, self.board.now);
            return Some(u16::from_be_bytes(word));
        }
        let at = usize::from(pc.checked_sub(crate::mcu::RAM_START)?);
        let ram = self.board.mcu.ram();
        Some(u16::from_be_bytes([*ram.get(at)?, *ram.get(at + 1)?]))
    }
    fn cpu_capturable(&self) -> bool {
        let code = self.code_at(self.cpu.registers.pc);
        self.cpu.capturable(code, self.board.mcu.control.sleeping())
    }
    /// What [`Machine::save_state`] can check without copying the machine:
    /// test fixtures, faults, and work in flight on the board or in the CPU.
    fn board_capturable(&self) -> Result<(), Error> {
        let inputs = self.inputs();
        if inputs.reset_pin == Some(false)
            || !inputs.nmi_pin
            || inputs.digital_pins.iter().any(Option::is_some)
            || inputs.analog_pins.iter().any(Option::is_some)
            || self.board.conditions.avcc_override_millivolts.is_some()
        {
            return Err(Error::BadInput("save states hold no test fixtures"));
        }
        let b = &self.board;
        if b.fault.is_some() {
            return Err(Error::BadInput("the machine has faulted"));
        }
        if !b.connected || b.power.deadline().is_some() || !b.power.mcu() {
            return Err(Error::Busy("a power change"));
        }
        if b.reset_asserted || b.reset_release.is_some() || b.watchdog_reset.is_some() {
            return Err(Error::Busy("a reset"));
        }
        if b.pending.is_some() {
            return Err(Error::Busy("a bus access"));
        }
        if !self.cpu_capturable() {
            return Err(Error::Busy("an instruction"));
        }
        if b.resume_after.is_some() {
            return Err(Error::Busy("a sleep or wake transition"));
        }
        Ok(())
    }

    /// Finish the instruction under way and capture a save state at its end.
    /// The run is [`Machine::run_until`] up to the next instruction boundary,
    /// with the same effects and applying `inputs` due meanwhile. A frontend
    /// calls this when the user saves, since a run usually ends partway
    /// through an access. Fails with [`Error::Busy`] while something a save
    /// state cannot hold is under way; a frontend that wants to wait for it
    /// runs on and tries again.
    pub fn capture(
        &mut self,
        inputs: &[TimedInput],
        out: &mut dyn Output,
        options: &SaveOptions,
    ) -> Result<(RunResult, Vec<u8>), Error> {
        let mut result = RunResult {
            now: self.board.now,
            inputs_consumed: 0,
            reason: StopReason::Horizon,
        };
        // As in run_until, a debugger's watch hit carried to its next run
        // does not survive a plain run.
        *self.board.stops = None;
        if self.board.pending.is_some()
            || self.board.resume_after.is_some()
            || !self.cpu_capturable()
        {
            // An instruction at the slowest system clock ends well within this.
            let horizon = self
                .board
                .now
                .checked_add(INSTRUCTION_LIMIT)
                .ok_or(TimeError::Overflow)?;
            *self.board.stops = Some(access::StopSet::every_instruction());
            let run = self.run(horizon, inputs, out);
            *self.board.stops = None;
            result = run?;
        }
        Ok((result, self.save_state(options)?))
    }

    /// Load a save state into a new machine. `firmware` is the 48 KiB flash
    /// image the walker started from; a state that includes its flash needs
    /// none, and runs from its own flash. Given either way, it must be the
    /// firmware the state names. The machine continues from the state's
    /// recorded time, or from one second when it has none, so that each
    /// oscillator can keep its phase; schedule inputs from [`Machine::now`].
    pub fn from_save_state(bytes: &[u8], firmware: Option<&[u8]>) -> Result<Self, Error> {
        Self::load_state(bytes, firmware, true)
    }

    /// Load a state onto `flash` whatever firmware the state names, when the
    /// user has chosen to try it without that firmware. Code that moved
    /// between the two makes the walker crash or misbehave. A state's own
    /// flash, when it has one, still wins. The machine keeps the firmware
    /// hash the state names, so its later states include the flash.
    pub fn from_save_state_onto(bytes: &[u8], flash: &[u8]) -> Result<Self, Error> {
        Self::load_state(bytes, Some(flash), false)
    }

    fn load_state(bytes: &[u8], firmware: Option<&[u8]>, check: bool) -> Result<Self, Error> {
        let chunks = Chunks::parse(bytes)?;
        let info = chunks.info()?;
        let images = Images::from_state(&chunks.0, firmware, check)?;
        let (eepr, sens) = (chunks.required(b"EEPR"), chunks.required(b"SENS"));
        let pins = chunks.required(b"PINS");
        let i32_at = |i: usize| i32::from_le_bytes(pins[i..i + 4].try_into().expect("sized"));
        let acceleration = Acceleration {
            x: i32_at(2),
            y: i32_at(6),
            z: i32_at(10),
        };
        let conditions = Conditions {
            clocks: info.clocks,
            battery_sense_drop_millivolts: info.battery_sense_drop_millivolts,
            supply_millivolts: u16::from_le_bytes([pins[14], pins[15]]),
            temperature_millicelsius: i32_at(16),
            ..Conditions::default()
        };
        require(
            conditions.supply_millivolts >= 1800,
            "save state's supply holds the walker in reset",
        )?;
        // The oscillators' last edges before capture need room before it.
        let mut m = Self::starting(&images, conditions, info.time.unwrap_or(LOADED_START))?;
        let io = Io(chunks.required(b"IO  ")[..IO_SIZE]
            .try_into()
            .expect("sized"));
        let mut hidden = Hidden::decode(chunks.required(b"HIDN"))?;
        if let Some(phases) = chunks.refinement(HOSC) {
            hidden.phases = Phase::decode_all(phases);
            // States written before the dividers were recorded end here.
            if let Some(dividers) = phases[Phase::OSCILLATORS..].first_chunk() {
                hidden.dividers = *dividers;
            }
        }
        if let Some(exposure) = chunks.refinement(HFLA) {
            m.board.mcu.flash.load_exposure(exposure)?;
        }
        let cpu = chunks.required(b"CPU ");
        let mode = mode_from(cpu[35])?;
        let b = &mut m.board;
        let now = b.now;
        b.firmware_origin = info.firmware_sha256;
        b.mcu.gpio.set_buttons(Buttons {
            left: pins[0] & 1 != 0,
            center: pins[0] & 2 != 0,
            right: pins[0] & 4 != 0,
        });
        b.incident_light = pins[1] != 0;
        b.mcu.load_state(
            &io,
            &hidden,
            &chunks.required(b"RAM ")[..RAM_SIZE],
            mode,
            now,
        )?;
        b.mcu.load_activity(|tag| chunks.optional(tag), now)?;
        b.eeprom
            .load_state(eepr[0x10001] != 0, chunks.optional(b"EEPA"), now)?;
        b.sensor = Bma150::load_state(
            sens,
            chunks.optional(b"SENA"),
            chunks.refinement(HBMA),
            acceleration,
            conditions.temperature_millicelsius,
            now,
        )?;
        b.lcd.load_state(
            chunks.required(b"LCD "),
            chunks.optional(b"LCDA"),
            chunks.refinement(HLCD),
            now,
        )?;
        let code = m.code_at(u16::from_le_bytes([cpu[32], cpu[33]]));
        m.cpu = Cpu::load_state(cpu, m.board.mcu.control.sleeping(), code)?;
        m.cpu.prepare();
        let b = &mut m.board;
        b.assume_serial_levels();
        b.resolve_board(&mut ())?;
        b.changed_peripherals = schedule::ALL;
        b.refresh_deadline()?;
        Ok(m)
    }
}
