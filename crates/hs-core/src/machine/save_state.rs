//! The PWSTATE save state (docs/save-state.md): capture with nothing in
//! flight, chunk encoding, and loading into a new machine.
use super::*;
use crate::{
    cpu::Cpu,
    devices::{bma150::Bma150, m95512, nt7508::Nt7508},
    mcu::RAM_SIZE,
    save_state::{busy, Hidden, Io, Phase, IO_SIZE},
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
/// How long [`Machine::capture`] waits for work a save state cannot hold.
const CAPTURE_LIMIT: Duration = Duration::from_millis(50);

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
    /// Which of hachistep's model refinements this version can apply. A load
    /// continues exactly only with all three; without one, that part starts
    /// as docs/save-state.md describes.
    pub refinements: Refinements,
}
/// hachistep's model refinements a save state carries in a form this version
/// reads: oscillator phases (`hosc`), the sensor's conversion timing, analog
/// response and filter history (`hbma`), and the display scan (`hlcd`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refinements {
    pub oscillators: bool,
    pub sensor: bool,
    pub display: bool,
}
impl Refinements {
    pub fn all(&self) -> bool {
        self.oscillators && self.sensor && self.display
    }
}
/// The revision of each refinement's layout this version reads and writes.
/// A refinement changes revision only when its contents change meaning.
const REFINEMENTS: [(&[u8; 4], u16, usize); 3] = [
    (b"hosc", 1, Phase::OSCILLATORS),
    (b"hbma", 1, Bma150::MODEL_SIZE),
    (b"hlcd", 1, Nt7508::SCAN_SIZE),
];
const HOSC: usize = 0;
const HBMA: usize = 1;
const HLCD: usize = 2;

struct Chunks<'a> {
    critical: [Option<&'a [u8]>; TAGS.len()],
    activities: [Option<&'a [u8]>; ACTIVITIES.len()],
    /// Refinements in a revision this version reads, without their revision.
    refinements: [Option<&'a [u8]>; 3],
    wall: Option<&'a [u8]>,
    cond: Option<&'a [u8]>,
    time: Option<&'a [u8]>,
}
/// Critical chunks and their least sizes.
const TAGS: [(&[u8; 4], usize); 10] = [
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
];
/// Critical chunks present only while what they describe is under way, and
/// their least sizes.
const ACTIVITIES: [(&[u8; 4], usize); 5] = [
    (b"EEPA", m95512::ACTIVITY_SIZE),
    (b"SENA", Bma150::ACTIVITY_SIZE),
    (b"LCDA", Nt7508::ACTIVITY_SIZE),
    (b"SSUA", crate::mcu::ssu::Ssu::ACTIVITY_SIZE),
    (b"SCIA", crate::mcu::sci::Sci::ACTIVITY_SIZE),
];
const INFO: usize = 0;
const CPU: usize = 1;
const RAM: usize = 2;
const IO: usize = 3;
const HIDN: usize = 4;
const EEPR: usize = 5;
const SENS: usize = 6;
const LCD: usize = 7;
const PINS: usize = 8;
const FLSH: usize = 9;

impl<'a> Chunks<'a> {
    fn activity(&self, tag: &[u8; 4]) -> Option<&'a [u8]> {
        let i = ACTIVITIES.iter().position(|(t, _)| *t == tag)?;
        self.activities[i]
    }
    fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        require(
            bytes.len() >= 12 && &bytes[..8] == MAGIC,
            "not a Pokéwalker save state",
        )?;
        if u16::from_le_bytes([bytes[8], bytes[9]]) != VERSION {
            return Err(Error::UnsupportedState(
                "save state from an unknown format version",
            ));
        }
        if bytes[10] != 0 || bytes[11] != 0 {
            return Err(Error::UnsupportedState(
                "save state uses header flags this version does not know",
            ));
        }
        let mut chunks = Self {
            critical: [None; TAGS.len()],
            activities: [None; ACTIVITIES.len()],
            refinements: [None; 3],
            wall: None,
            cond: None,
            time: None,
        };
        let mut rest = &bytes[12..];
        let mut summed = false;
        let mut unknown = false;
        while !rest.is_empty() {
            require(rest.len() >= 8, "truncated save-state chunk")?;
            let tag: [u8; 4] = rest[..4].try_into().expect("sized");
            let size = u32::from_le_bytes(rest[4..8].try_into().expect("sized")) as usize;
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
                summed = true;
                break;
            }
            rest = &rest[8 + size..];
            let slot = if let Some(i) = TAGS.iter().position(|(t, _)| **t == tag) {
                require(payload.len() >= TAGS[i].1, "short save-state chunk")?;
                &mut chunks.critical[i]
            } else if let Some(i) = ACTIVITIES.iter().position(|(t, _)| **t == tag) {
                require(payload.len() >= ACTIVITIES[i].1, "short save-state chunk")?;
                &mut chunks.activities[i]
            } else if let Some(i) = REFINEMENTS.iter().position(|(t, _, _)| **t == tag) {
                let (_, revision, size) = REFINEMENTS[i];
                require(chunks.refinements[i].is_none(), "repeated save-state chunk")?;
                // Another revision is another model's state: skip it.
                if payload.len() >= 2 + size
                    && u16::from_le_bytes([payload[0], payload[1]]) == revision
                {
                    chunks.refinements[i] = Some(&payload[2..]);
                }
                continue;
            } else if &tag == b"wall" {
                require(payload.len() >= 10, "short save-state chunk")?;
                &mut chunks.wall
            } else if &tag == b"cond" {
                require(payload.len() >= 26, "short save-state chunk")?;
                &mut chunks.cond
            } else if &tag == b"time" {
                require(payload.len() >= 16, "short save-state chunk")?;
                &mut chunks.time
            } else if tag[0].is_ascii_uppercase() {
                // The sum is checked first: damage is corruption.
                unknown = true;
                continue;
            } else {
                continue;
            };
            require(slot.is_none(), "repeated save-state chunk")?;
            *slot = Some(payload);
        }
        require(summed, "save state lacks its checksum")?;
        if unknown {
            return Err(Error::UnsupportedState(
                "save state needs a chunk this version does not know",
            ));
        }
        require(
            chunks.critical[..FLSH].iter().all(Option::is_some),
            "save state lacks a required chunk",
        )?;
        if chunks.critical[INFO].expect("required")[32] != POKEWALKER {
            return Err(Error::UnsupportedState("save state is from other hardware"));
        }
        Ok(chunks)
    }
    fn get(&self, i: usize) -> &'a [u8] {
        self.critical[i].expect("required chunks are checked")
    }
    fn info(&self) -> Result<SaveStateInfo, Error> {
        let defaults = Conditions::default();
        let (clocks, battery_sense_drop_millivolts) = match self.cond {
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
            firmware_sha256: self.get(INFO)[..32].try_into().expect("sized"),
            flash: self.critical[FLSH].is_some(),
            wall: self.wall.map(|w| WallClock {
                unix_millis: i64::from_le_bytes(w[..8].try_into().expect("sized")),
                utc_offset_minutes: i16::from_le_bytes([w[8], w[9]]),
            }),
            time: self
                .time
                .map(|t| Time::from_raw(u128::from_le_bytes(t[..16].try_into().expect("sized")))),
            clocks,
            battery_sense_drop_millivolts,
            refinements: Refinements {
                oscillators: self.refinements[HOSC].is_some(),
                sensor: self.refinements[HBMA].is_some(),
                display: self.refinements[HLCD].is_some(),
            },
        })
    }
}

fn require(condition: bool, reason: &'static str) -> Result<(), Error> {
    crate::state::require(condition, reason)
}
fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(tag);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
}
fn mode_byte(mode: crate::mcu::control::Mode) -> u8 {
    mode as u8
}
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
        require(
            bytes.len() >= 12 && &bytes[..8] == MAGIC,
            "not a Pokéwalker save state",
        )?;
        let (mut info, mut eepr, mut sens, mut flsh) = (None, None, None, None);
        let mut rest = &bytes[12..];
        loop {
            require(rest.len() >= 8, "save state lacks its checksum")?;
            let tag: [u8; 4] = rest[..4].try_into().expect("sized");
            let size = u32::from_le_bytes(rest[4..8].try_into().expect("sized")) as usize;
            require(rest.len() - 8 >= size, "truncated save-state chunk")?;
            let payload = &rest[8..8 + size];
            if &tag == b"SUM " {
                let before = bytes.len() - rest.len();
                require(
                    Sha256::digest(&bytes[..before])[..] == payload[..],
                    "save state is corrupt: its checksum does not match",
                )?;
                break;
            }
            match &tag {
                b"INFO" => info = Some(payload),
                b"EEPR" => eepr = Some(payload),
                b"SENS" => sens = Some(payload),
                b"FLSH" => flsh = Some(payload),
                _ => {}
            }
            rest = &rest[8 + size..];
        }
        let info = info.filter(|i| i.len() >= 33);
        let eepr = eepr.filter(|e| e.len() >= 0x10001);
        let sens = sens.filter(|s| s.len() >= 0x3e + 0x13);
        let (Some(info), Some(eepr), Some(sens)) = (info, eepr, sens) else {
            return Err(Error::Corrupt("save state lacks its persistent images"));
        };
        if let Some(firmware) = firmware {
            require(
                Sha256::digest(firmware)[..] == info[..32],
                "the firmware is not the one this save state started from",
            )?;
        }
        let flash = match (flsh, firmware) {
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
    /// Whether loading continues exactly: this version reads every
    /// refinement the state carries. Otherwise it continues compatibly
    /// (docs/save-state.md#compatibility).
    pub fn exact(&self) -> bool {
        self.refinements.all()
    }
    /// Read a save state's identity without loading it. Fails with
    /// [`Error::Corrupt`] for a damaged file and [`Error::UnsupportedState`]
    /// for one this version cannot load.
    pub fn inspect(bytes: &[u8]) -> Result<Self, Error> {
        Chunks::parse(bytes)?.info()
    }
}

impl Machine {
    /// Capture a save state: the walker as its chips define it, portable
    /// across hachistep versions and other emulators, with any transfer or
    /// write under way. Fails with [`Error::Busy`] partway through an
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
            return Err(busy("a watchdog reset"));
        }
        let mut io = Io([0; IO_SIZE]);
        let mut hidden = Hidden::default();
        b.mcu.save_state(now, &mut io, &mut hidden)?;
        let mut activities = b.mcu.save_activity(now)?;
        let cpu = view
            .cpu
            .save_state(mode_byte(view.board.mcu.control.mode))?;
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

        let chunks: usize = TAGS.iter().map(|(_, size)| 8 + size).sum();
        let flash_chunk = 8 + crate::mcu::FLASH_SIZE;
        let mut out = Vec::with_capacity(
            12 + chunks - usize::from(!options.flash) * flash_chunk
                + 8 * 7
                + 6
                + Phase::OSCILLATORS
                + Bma150::MODEL_SIZE
                + Nt7508::SCAN_SIZE
                + 10
                + 26
                + 16
                + SUM_SIZE,
        );
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        let mut info = b.firmware_origin.to_vec();
        info.push(POKEWALKER);
        chunk(&mut out, b"INFO", &info);
        chunk(&mut out, b"CPU ", &cpu);
        chunk(&mut out, b"RAM ", &b.mcu.ram[..]);
        chunk(&mut out, b"IO  ", &io.0);
        chunk(&mut out, b"HIDN", &hidden.encode());
        let mut eepr = eeprom.to_vec();
        eepr.extend_from_slice(&[status, u8::from(wel)]);
        chunk(&mut out, b"EEPR", &eepr);
        chunk(&mut out, b"SENS", &sensor);
        chunk(&mut out, b"LCD ", &lcd);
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
        chunk(&mut out, b"PINS", &pins);
        for (tag, payload) in &activities {
            chunk(&mut out, tag, payload);
        }
        if options.flash {
            chunk(&mut out, b"FLSH", &flash[..]);
        }
        if let Some(wall) = options.wall {
            let mut w = wall.unix_millis.to_le_bytes().to_vec();
            w.extend_from_slice(&wall.utc_offset_minutes.to_le_bytes());
            chunk(&mut out, b"wall", &w);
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
            chunk(&mut out, b"cond", &c);
        }
        for (i, model) in [Phase::encode_all(&hidden.phases), sensor_model, scan]
            .iter()
            .enumerate()
        {
            let (tag, revision, _) = REFINEMENTS[i];
            let mut payload = revision.to_le_bytes().to_vec();
            payload.extend_from_slice(model);
            chunk(&mut out, tag, &payload);
        }
        chunk(&mut out, b"time", &now.raw().to_le_bytes());
        let sum = Sha256::digest(&out);
        chunk(&mut out, b"SUM ", &sum);
        Ok(out)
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
            return Err(busy("a power change"));
        }
        if b.reset_asserted || b.reset_release.is_some() || b.watchdog_reset.is_some() {
            return Err(busy("a reset"));
        }
        if b.pending.is_some() {
            return Err(busy("a bus access"));
        }
        if !self.cpu.capturable() {
            return Err(busy("an instruction"));
        }
        if b.resume_after.is_some() {
            return Err(busy("a sleep or wake transition"));
        }
        Ok(())
    }

    /// Finish the instruction under way and capture a save state at its end.
    /// The run is [`Machine::run_until`] for at most an instruction, with the
    /// same effects and applying `inputs` due meanwhile; a sleeping CPU runs
    /// in 10 µs steps until the work it waits on ends. A frontend calls this
    /// when the user saves, since a run usually ends partway through an
    /// access. Fails with [`Error::Busy`] if what is under way after
    /// `CAPTURE_LIMIT` is something a save state cannot hold.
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
        let limit = self
            .board
            .now
            .checked_add(CAPTURE_LIMIT)
            .ok_or(TimeError::Overflow)?;
        // As in run_until, a debugger's watch hit carried to its next run
        // does not survive a plain run.
        *self.board.stops = None;
        let mut device = None;
        loop {
            // The board check is cheap; a full capture copies the machine.
            let why = match self.board_capturable() {
                Ok(()) => match self.save_state(options) {
                    Ok(state) => return Ok((result, state)),
                    Err(Error::Busy(why)) => {
                        device = Some(why);
                        why
                    }
                    Err(e) => return Err(e),
                },
                Err(Error::Busy(why)) => why,
                Err(e) => return Err(e),
            };
            if self.board.now >= limit {
                return Err(Error::Busy(device.unwrap_or(why)));
            }
            let step = self
                .board
                .now
                .checked_add(Duration::from_micros(10))
                .map_or(limit, |t| t.min(limit));
            *self.board.stops = Some(access::StopSet::every_instruction());
            let run = self.run(step, &inputs[result.inputs_consumed..], out);
            *self.board.stops = None;
            let run = run?;
            result = RunResult {
                now: run.now,
                inputs_consumed: result.inputs_consumed + run.inputs_consumed,
                reason: match (result.reason, run.reason) {
                    (StopReason::Output, _) | (_, StopReason::Output) => StopReason::Output,
                    _ => StopReason::Horizon,
                },
            };
        }
    }

    /// Load a save state into a new machine. `firmware` is the 48 KiB flash
    /// image the walker started from; a state that includes its flash needs
    /// none, and runs from its own flash. Given either way, it must be the
    /// firmware the state names. The machine continues from the state's
    /// recorded time, or from one second when it has none, so that each
    /// oscillator can keep its phase; schedule inputs from [`Machine::now`].
    pub fn from_save_state(bytes: &[u8], firmware: Option<&[u8]>) -> Result<Self, Error> {
        let chunks = Chunks::parse(bytes)?;
        let info = chunks.info()?;
        if let Some(firmware) = firmware {
            require(
                Sha256::digest(firmware)[..] == info.firmware_sha256[..],
                "the firmware is not the one this save state started from",
            )?;
        }
        let flash = match (chunks.critical[FLSH], firmware) {
            (Some(flash), _) => &flash[..crate::mcu::FLASH_SIZE],
            (None, Some(firmware)) => firmware,
            (None, None) => {
                return Err(Error::BadInput(
                    "this save state needs the firmware it started from",
                ))
            }
        };
        let eepr = chunks.get(EEPR);
        let sens = chunks.get(SENS);
        let mut images = Images::new(flash, &eepr[..0x10000])?;
        images.eeprom_status = eepr[0x10000];
        images
            .sensor_nonvolatile
            .copy_from_slice(&sens[0x3e..0x3e + 0x13]);
        let pins = chunks.get(PINS);
        let i32_at = |i: usize| i32::from_le_bytes(pins[i..i + 4].try_into().expect("sized"));
        require(
            pins[0] < 8 && pins[1] < 2,
            "save-state pin level out of range",
        )?;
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
        let io = Io(chunks.get(IO)[..IO_SIZE].try_into().expect("sized"));
        let mut hidden = Hidden::decode(chunks.get(HIDN))?;
        if let Some(phases) = chunks.refinements[HOSC] {
            hidden.phases = Phase::decode_all(phases);
        }
        let cpu = chunks.get(CPU);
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
        b.mcu
            .load_state(&io, &hidden, &chunks.get(RAM)[..RAM_SIZE], mode, now)?;
        b.mcu.load_activity(|tag| chunks.activity(tag), now)?;
        let wel = match eepr[0x10001] {
            0 => false,
            1 => true,
            _ => return Err(Error::Corrupt("save-state flag is neither 0 nor 1")),
        };
        b.eeprom.load_state(wel, chunks.activity(b"EEPA"), now)?;
        b.sensor = Bma150::load_state(
            sens,
            chunks.activity(b"SENA"),
            chunks.refinements[HBMA],
            acceleration,
            conditions.temperature_millicelsius,
            now,
        )?;
        b.lcd.load_state(
            chunks.get(LCD),
            chunks.activity(b"LCDA"),
            chunks.refinements[HLCD],
            now,
        )?;
        m.cpu = Cpu::load_state(
            cpu,
            matches!(
                mode,
                crate::mcu::control::Mode::Sleep
                    | crate::mcu::control::Mode::Subsleep
                    | crate::mcu::control::Mode::Watch
                    | crate::mcu::control::Mode::Standby
            ),
        )?;
        m.cpu.prepare();
        let b = &mut m.board;
        b.assume_serial_levels();
        b.resolve_board(&mut ())?;
        b.changed_peripherals = schedule::ALL;
        b.refresh_deadline()?;
        Ok(m)
    }
}
