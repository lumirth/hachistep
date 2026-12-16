//! NT7508 serial command parser and controller RAM. The visible 96x64 view
//! derives from that RAM and the controller settings. A chip-select boundary
//! clears a partial serial byte but does not erase a pending command parameter.
use crate::{
    error::Error,
    signals::{Event, Output},
    time::{Duration, Time, TimeError},
};
mod scan;
mod voltage;
pub use scan::LcdDrive;
pub use voltage::LcdVoltages;
pub const LCD_WIDTH: usize = 96;
pub const LCD_HEIGHT: usize = 64;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nt7508 {
    ram: [u8; 4096],
    icons: [u8; 256],
    selected: bool,
    data: bool,
    shift: u8,
    bits: u8,
    pending: Option<u8>,
    page: u8,
    column_byte: u16,
    start_line: u8,
    icon_enabled: bool,
    display_on: bool,
    entire_on: bool,
    reverse: bool,
    segment_reverse: bool,
    common_reverse: bool,
    power_save: bool,
    contrast: u8,
    saved_column: Option<u16>,
    initial_com: u8,
    duty: u8,
    inversion_lines: u8,
    regulator: u8,
    power_control: u8,
    booster: u8,
    bias: u8,
    gray_mode: u8,
    palette: [u8; 8],
    temperature_slope: u8,
    oscillator_control: u8,
    oscillator_frequency: u8,
    contrast_trim: u8,
    otp_control: u8,
    oscillator_enabled: bool,
    scan: scan::Scan,
    supplied: bool,
    supply_millivolts: u16,
    temperature_millicelsius: i32,
    cold: bool,
    ready: Option<Time>,
}
impl Default for Nt7508 {
    fn default() -> Self {
        Self::new()
    }
}
impl Nt7508 {
    /// Serial clock edges until the byte completes, from the clock's level.
    pub(crate) fn serial_effect_edges(&self, clock_high: bool) -> u8 {
        if self.selected {
            (8 - self.bits) * 2 - u8::from(!clock_high)
        } else {
            16
        }
    }
    pub fn new() -> Self {
        Self {
            ram: [0; 4096],
            icons: [0; 256],
            selected: false,
            data: false,
            shift: 0,
            bits: 0,
            pending: None,
            page: 0,
            column_byte: 0,
            start_line: 0,
            icon_enabled: false,
            display_on: false,
            entire_on: false,
            reverse: false,
            segment_reverse: false,
            common_reverse: false,
            power_save: false,
            contrast: 0x20,
            saved_column: None,
            initial_com: 0,
            duty: 128,
            inversion_lines: 0,
            regulator: 0,
            power_control: 0,
            booster: 0,
            bias: 7,
            gray_mode: 0,
            palette: [0, 0, 0, 0, 255, 255, 255, 255],
            temperature_slope: 0,
            oscillator_control: 0,
            oscillator_frequency: 0,
            contrast_trim: 0,
            otp_control: 0,
            oscillator_enabled: false,
            scan: scan::Scan::default(),
            supplied: true,
            supply_millivolts: 3000,
            temperature_millicelsius: 20_000,
            cold: false,
            ready: None,
        }
    }
    pub(crate) fn set_supply(&mut self, rail: u16, now: Time) -> Result<(), Error> {
        let supplied = rail >= 1650;
        if self.supplied && !supplied {
            self.scan = self.project_scan(now)?;
            self.scan.stop();
            self.select(false);
            self.ready = None;
        }
        if rail == 0 {
            self.cold = true;
        }
        if supplied && !self.supplied {
            if self.cold {
                let (ram, icons, temperature) =
                    (self.ram, self.icons, self.temperature_millicelsius);
                *self = Self::new();
                self.temperature_millicelsius = temperature;
                self.ram = ram;
                self.icons = icons;
                self.cold = true;
                self.ready = Some(
                    now.checked_add(Duration::from_micros(21))
                        .ok_or(TimeError::Overflow)?,
                );
            } else {
                self.update_clock(now, true)?;
            }
        }
        self.supplied = supplied;
        self.supply_millivolts = rail;
        Ok(())
    }
    pub(crate) fn set_temperature(&mut self, millicelsius: i32) {
        self.temperature_millicelsius = millicelsius;
    }
    pub(crate) fn lose_volatile(&mut self) {
        self.ram.fill(0);
        self.icons.fill(0);
        self.cold = true;
    }
    pub(crate) fn deadline(&self) -> Option<Time> {
        self.ready
    }
    pub(crate) fn at_deadline(&mut self, now: Time) {
        if self.ready == Some(now) {
            self.ready = None;
            self.cold = false;
        }
    }
    pub fn select(&mut self, selected: bool) {
        if self.selected != selected {
            self.shift = 0;
            self.bits = 0;
        }
        self.selected = selected;
    }
    pub fn command_data(&mut self, data: bool) {
        self.data = data;
    }
    pub fn rising(&mut self, mosi: bool, now: Time, output: &mut dyn Output) -> Result<(), Error> {
        if !self.selected || !self.supplied || self.ready.is_some() {
            return Ok(());
        }
        self.shift = self.shift << 1 | u8::from(mosi);
        self.bits += 1;
        if self.bits == 8 {
            let v = self.shift;
            self.bits = 0;
            self.shift = 0;
            self.scan = self.project_scan(now)?;
            self.retain_latch(self.data.then_some(self.page));
            let was_running = self.oscillator_enabled && !self.power_save;
            if self.data {
                self.write_data(v, now, output);
            } else {
                self.command(v, now, output)?;
            }
            self.update_clock(now, was_running)?;
        }
        Ok(())
    }
    /// `count` rising edges, oldest bit first in `bits`, as `rising` takes
    /// them; a byte they complete is performed at `now`.
    pub(crate) fn shift_in(
        &mut self,
        bits: u8,
        count: u8,
        now: Time,
        output: &mut dyn Output,
    ) -> Result<(), Error> {
        if count == 0 || !self.selected || !self.supplied || self.ready.is_some() {
            return Ok(());
        }
        let needed = 8 - self.bits;
        if count < needed {
            self.shift = self.shift << count | bits;
            self.bits += count;
            return Ok(());
        }
        // The bits before the completing one only shift; the completing bit
        // and any after it take `rising`.
        let rest = count - needed;
        let head = bits >> rest;
        self.shift = self.shift << (needed - 1) | head >> 1;
        self.bits += needed - 1;
        self.rising(head & 1 != 0, now, output)?;
        for i in (0..rest).rev() {
            self.rising(bits >> i & 1 != 0, now, output)?;
        }
        Ok(())
    }
    pub fn ram(&self) -> &[u8; 4096] {
        &self.ram
    }
    pub fn icons(&self) -> &[u8; 256] {
        &self.icons
    }
    pub(crate) fn ram_mut(&mut self) -> &mut [u8; 4096] {
        &mut self.ram
    }
    pub(crate) fn icons_mut(&mut self) -> &mut [u8; 256] {
        &mut self.icons
    }
    pub fn contrast(&self) -> u8 {
        self.contrast
    }
    pub fn start_line(&self) -> u8 {
        self.start_line
    }
    pub fn enabled(&self) -> bool {
        self.supplied
            && self.supply_millivolts >= 2400
            && self.ready.is_none()
            && self.display_on
            && !self.power_save
    }
    pub fn write_counted_fixture(
        &mut self,
        data: bool,
        byte: u8,
        now: Time,
        out: &mut dyn Output,
    ) -> Result<(), Error> {
        self.select(true);
        self.command_data(data);
        for n in (0..8).rev() {
            self.rising(byte & (1 << n) != 0, now, out)?;
        }
        self.select(false);
        Ok(())
    }
    fn write_data(&mut self, byte: u8, now: Time, output: &mut dyn Output) {
        let col = usize::from(self.column_byte & 255);
        if self.page == 16 {
            self.icons[col] = byte & 1;
        } else {
            self.ram[usize::from(self.page & 15) * 256 + col] = byte;
        }
        let _ = output.event(Event::LcdWrite {
            at: now,
            page: self.page,
            column_byte: self.column_byte,
            value: byte,
        });
        // NT7508 p.15 locks the column counter at the end of RAM.
        self.column_byte = (self.column_byte + 1).min(255);
    }
    fn command(&mut self, byte: u8, now: Time, output: &mut dyn Output) -> Result<(), Error> {
        if let Some(command) = self.pending.take() {
            match command {
                0x40..=0x43 => self.start_line = byte & 127,
                0x44..=0x47 => self.initial_com = byte & 127,
                0x48..=0x4b if (16..=128).contains(&byte) => self.duty = byte,
                0x48..=0x4b => {}
                0x4c..=0x4f => {
                    // NT7508 p.40: zero selects frame inversion; the other
                    // register values encode intervals from three to 33 lines.
                    let value = byte & 31;
                    self.inversion_lines = if value == 0 { 0 } else { value + 2 };
                }
                0x81 => self.contrast = byte & 0x3f,
                0x88..=0x8f => self.palette[usize::from(command - 0x88)] = byte,
                0xf1 => self.temperature_slope = byte & 1,
                0xf7 => self.oscillator_control = byte & 3,
                0xf6 => self.oscillator_frequency = byte & 31,
                0xf3 => self.contrast_trim = byte & 15,
                0xf4 => self.otp_control = byte & 3,
                _ => return Err(Error::Internal("unrecognized pending LCD parameter")),
            }
            let _ = output.event(Event::LcdControl {
                at: now,
                command,
                parameter: Some(byte),
            });
            return Ok(());
        }
        match byte {
            0x00..=0x0f => {
                self.column_byte = ((self.column_byte >> 1 & 0x70) | u16::from(byte)) << 1
            }
            0x10..=0x17 => {
                self.column_byte = ((self.column_byte >> 1 & 0x0f) | u16::from(byte & 7) << 4) << 1
            }
            0x40..=0x4f | 0x81 | 0x88..=0x8f | 0xf1 | 0xf3 | 0xf4 | 0xf6 | 0xf7 => {
                self.pending = Some(byte);
                return Ok(());
            }
            0xb0..=0xbf => self.page = byte & 15,
            0xa0 => self.segment_reverse = false,
            0xa1 => self.segment_reverse = true,
            0xa2 => self.icon_enabled = false,
            0xa3 => {
                self.icon_enabled = true;
                self.page = 16;
            }
            0xa4 => self.entire_on = false,
            0xa5 => self.entire_on = true,
            0xa6 => self.reverse = false,
            0xa7 => self.reverse = true,
            0xa8 => self.power_save = false,
            0xab => self.oscillator_enabled = true,
            0xa9 => self.power_save = true,
            0xae => self.display_on = false,
            0xaf => self.display_on = true,
            0xc0..=0xc7 => self.common_reverse = false,
            0xc8..=0xcf => self.common_reverse = true,
            0xe0 => self.saved_column = Some(self.column_byte),
            0xe1 => self.power_save = false,
            0xe2 => {
                self.page = 0;
                self.column_byte = 0;
                self.start_line = 0;
                self.saved_column = None;
                self.regulator = 0;
                self.contrast = 32;
                self.gray_mode = 0;
                self.palette = [0, 0, 0, 0, 255, 255, 255, 255];
                self.pending = None;
            }
            0xee => {
                if let Some(column) = self.saved_column.take() {
                    self.column_byte = column;
                }
            }
            0xe3 => {}
            0xe4 => self.inversion_lines = 0,
            0x20..=0x27 => self.regulator = byte & 7,
            0x28..=0x2f => self.power_control = byte & 7,
            0x64..=0x67 | 0x6c..=0x6f => self.booster = byte & 11,
            0x50..=0x57 => self.bias = byte & 7,
            0x90..=0x97 => self.gray_mode = byte & 7,
            // E8 belongs to the unbonded three-wire interface. Unassigned and
            // factory-test bytes have no modeled effect on this board.
            _ => {}
        }
        let _ = output.event(Event::LcdControl {
            at: now,
            command: byte,
            parameter: None,
        });
        Ok(())
    }
    fn shade(&self, row: usize, segment: usize) -> u8 {
        if self.entire_on {
            return 3;
        }
        let column = if self.segment_reverse {
            127 - segment
        } else {
            segment
        };
        let (high, low) = if row == 128 {
            (self.icons[2 * column], self.icons[2 * column + 1])
        } else {
            let index = (row / 8) * 256 + column * 2;
            (
                self.ram[index] >> (row & 7),
                self.ram[index + 1] >> (row & 7),
            )
        };
        let shade = ((high & 1) << 1) | (low & 1);
        if self.reverse {
            shade ^ 3
        } else {
            shade
        }
    }
}

impl Nt7508 {
    pub(crate) fn validate(&self, now: Time) -> Result<(), Error> {
        crate::state::require(
            self.bits < 8
                && self.page <= 16
                && self.column_byte < 256
                && self.saved_column.is_none_or(|v| v < 256)
                && self.start_line < 128
                && self.initial_com < 128
                && (16..=128).contains(&self.duty)
                && (self.inversion_lines == 0 || (3..=33).contains(&self.inversion_lines))
                && self.oscillator_frequency <= 31
                && self.gray_mode <= 7
                && self.contrast <= 63
                && self.regulator <= 7
                && self.power_control <= 7
                && self.booster & !11 == 0
                && self.bias <= 7
                && self.temperature_slope <= 1
                && self.contrast_trim <= 15
                && self.otp_control <= 3
                && self.supplied == (self.supply_millivolts >= 1650)
                && self.oscillator_control <= 3,
            "invalid LCD controller",
        )?;
        self.scan.validate(now)?;
        crate::state::future(self.ready, now)
    }
}

impl Nt7508 {
    pub(crate) const SAVE_STATE_SIZE: usize = 4389;
    pub(crate) const SCAN_SIZE: usize = scan::Scan::SAVE_STATE_SIZE;
    pub(crate) const ACTIVITY_SIZE: usize = 4 + 17;
    /// The `LCDA` chunk while a byte is partly shifted in, a two-byte
    /// command awaits its second byte, or the controller is starting up.
    pub(crate) fn save_activity(&self, now: Time) -> Option<Vec<u8>> {
        if self.bits == 0 && self.pending.is_none() && self.ready.is_none() {
            return None;
        }
        let mut w = crate::save_state::Writer::default();
        w.u8(self.shift).u8(self.bits);
        w.flag(self.pending.is_some()).u8(self.pending.unwrap_or(0));
        w.after(self.ready, now);
        Some(w.0)
    }
    fn load_activity(&mut self, b: &[u8], now: Time) -> Result<(), Error> {
        let mut r = crate::save_state::Reader::new(b);
        let (shift, bits) = (r.u8()?, r.u8()?);
        let (pending, byte) = (r.flag()?, r.u8()?);
        let ready = r.after(now)?;
        crate::state::require(bits < 8, "invalid LCD activity")?;
        (self.shift, self.bits) = (shift, bits);
        self.pending = pending.then_some(byte);
        self.ready = ready;
        Ok(())
    }
    /// The controller's memory and settings, then the `hlcd` refinement: the
    /// scan as hachistep models it.
    pub(crate) fn save_state(&self, now: Time) -> Result<(Vec<u8>, Vec<u8>), Error> {
        let mut b = Vec::with_capacity(Self::SAVE_STATE_SIZE);
        b.extend_from_slice(&self.ram);
        b.extend_from_slice(&self.icons);
        b.push(self.page);
        b.extend_from_slice(&self.column_byte.to_le_bytes());
        b.push(self.start_line);
        for flag in [
            self.icon_enabled,
            self.display_on,
            self.entire_on,
            self.reverse,
            self.segment_reverse,
            self.common_reverse,
            self.power_save,
        ] {
            b.push(u8::from(flag));
        }
        b.extend_from_slice(&[
            self.contrast,
            self.initial_com,
            self.duty,
            self.inversion_lines,
            self.regulator,
            self.power_control,
            self.booster,
            self.bias,
            self.gray_mode,
        ]);
        b.extend_from_slice(&self.palette);
        b.extend_from_slice(&[
            self.temperature_slope,
            self.oscillator_control,
            self.oscillator_frequency,
            self.contrast_trim,
            self.otp_control,
            u8::from(self.oscillator_enabled),
            u8::from(self.saved_column.is_some()),
        ]);
        b.extend_from_slice(&self.saved_column.unwrap_or(0).to_le_bytes());
        debug_assert_eq!(b.len(), Self::SAVE_STATE_SIZE);
        let mut scan = Vec::with_capacity(Self::SCAN_SIZE);
        self.save_scan(now, &mut scan)?;
        Ok((b, scan))
    }
    /// Settings take effect as at the end of their commands. The scan
    /// continues where it was, or without its refinement starts a frame.
    pub(crate) fn load_state(
        &mut self,
        b: &[u8],
        activity: Option<&[u8]>,
        scan: Option<&[u8]>,
        now: Time,
    ) -> Result<(), Error> {
        let flag = |i: usize| match b[i] {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Corrupt("save-state flag is neither 0 nor 1")),
        };
        self.ram.copy_from_slice(&b[..4096]);
        self.icons.copy_from_slice(&b[4096..4352]);
        self.page = b[4352];
        self.column_byte = u16::from_le_bytes([b[4353], b[4354]]);
        self.start_line = b[4355];
        self.icon_enabled = flag(4356)?;
        self.display_on = flag(4357)?;
        self.entire_on = flag(4358)?;
        self.reverse = flag(4359)?;
        self.segment_reverse = flag(4360)?;
        self.common_reverse = flag(4361)?;
        self.power_save = flag(4362)?;
        self.contrast = b[4363];
        self.initial_com = b[4364];
        self.duty = b[4365];
        self.inversion_lines = b[4366];
        self.regulator = b[4367];
        self.power_control = b[4368];
        self.booster = b[4369];
        self.bias = b[4370];
        self.gray_mode = b[4371];
        self.palette.copy_from_slice(&b[4372..4380]);
        self.temperature_slope = b[4380];
        self.oscillator_control = b[4381];
        self.oscillator_frequency = b[4382];
        self.contrast_trim = b[4383];
        self.otp_control = b[4384];
        self.oscillator_enabled = flag(4385)?;
        self.saved_column = flag(4386)?.then(|| u16::from_le_bytes([b[4387], b[4388]]));
        self.cold = false;
        self.ready = None;
        if let Some(a) = activity {
            self.load_activity(a, now)?;
        }
        match scan {
            Some(scan) => {
                self.scan = scan::Scan::load_state(scan, now)?;
                crate::state::require(
                    self.scan.running()
                        == (self.oscillator_enabled
                            && !self.power_save
                            && self.oscillator_control & 1 == 0),
                    "save-state LCD scan runs while its oscillator is stopped",
                )?;
            }
            None => {
                self.scan = scan::Scan::default();
                self.update_clock(now, false)?;
            }
        }
        self.validate(now)
    }
}
