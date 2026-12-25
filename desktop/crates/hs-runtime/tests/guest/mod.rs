#![allow(dead_code, reason = "each user needs only some of it")]

/// A program that drives the EEPROM and LCD, built an instruction at a time.
pub struct Guest {
    pub code: Vec<u8>,
}

impl Guest {
    pub fn new() -> Self {
        let mut g = Self {
            code: vec![0x79, 0x07, 0xff, 0x80], // mov.w #0xff80, r7
        };
        // Initialize SSU + GPIO for M95512 EEPROM and NT7508 LCD.
        for (addr, val) in [
            (0xFFFB, 0x14),
            (0xF0E0, 0x8C),
            (0xF0E1, 0x40),
            (0xF0E2, 0x86),
            (0xF0E3, 0xC0),
            (0xFFE4, 0x07),
            (0xFFD4, 0x05),
            (0xF087, 0x08),
            (0xFFEC, 0x01),
            (0xFFDC, 0x01),
        ] {
            g.byte(addr, val);
        }
        g
    }

    pub fn byte(&mut self, addr: u16, val: u8) {
        self.code
            .extend_from_slice(&[0xF8, val, 0x6A, 0x88, (addr >> 8) as u8, addr as u8]);
    }

    pub fn spi(&mut self, val: u8) {
        self.byte(0xF0EB, val);
        // Poll SSSR.TEND (bit 3), then read SSRDR.
        self.code.extend_from_slice(&[
            0x6A, 0x08, 0xF0, 0xE4, 0xE8, 0x08, 0x47, 0xF8, 0x6A, 0x08, 0xF0, 0xE9,
        ]);
    }

    pub fn lcd(&mut self, data: bool, bytes: &[u8]) {
        for &b in bytes {
            self.byte(0xFFD4, if data { 6 } else { 4 });
            self.spi(b);
            self.byte(0xFFD4, 5);
        }
    }

    pub fn enable_lcd(&mut self) {
        self.lcd(false, &[0x44, 32, 0x48, 64, 0xAB, 0x2F, 0xE8, 0xAF]);
        self.lcd(
            false,
            &[
                0x8A, 0x33, 0x8B, 0x33, 0x8C, 0x66, 0x8D, 0x66, 0x8E, 0x99, 0x8F, 0x99,
            ],
        );
        self.lcd(true, &[1, 0, 0, 1, 1, 1]);
    }

    pub fn write_eeprom(&mut self, addr: u16, data: &[u8]) {
        // A write from before a reset can still be under way, and the chip
        // ignores everything but a status read until it ends.
        self.byte(0xFFD4, 1);
        self.spi(0x05); // RDSR
        let poll = self.code.len();
        self.spi(0xFF);
        // btst #0, r0l; bne poll
        self.code.extend_from_slice(&[0x73, 0x08]);
        let back = poll as isize - (self.code.len() as isize + 2);
        self.code
            .extend_from_slice(&[0x46, i8::try_from(back).unwrap() as u8]);
        self.byte(0xFFD4, 5);
        self.byte(0xFFD4, 1);
        self.spi(0x06); // WREN
        self.byte(0xFFD4, 5);
        self.byte(0xFFD4, 1);
        self.spi(0x02); // WRITE
        self.spi((addr >> 8) as u8);
        self.spi(addr as u8);
        for &b in data {
            self.spi(b);
        }
        self.byte(0xFFD4, 5);
    }

    pub fn wait_center_button(&mut self) {
        // mov.b @0xffde, r0l; btst #0, r0l; beq -8
        self.code
            .extend_from_slice(&[0x6A, 0x08, 0xFF, 0xDE, 0x73, 0x08, 0x47, 0xF8]);
    }

    pub fn finish(mut self, tag: u8) -> Vec<u8> {
        self.code.extend_from_slice(&[0x40, 0xFE]); // bra .
        let mut image = vec![0u8; 49_152];
        image[0] = 0x01;
        image[1] = 0x00;
        image[0x100..0x100 + self.code.len()].copy_from_slice(&self.code);
        // Embed a distinct non-executing tag byte so ROM builds have distinct hashes.
        image[49_151] = tag;
        image
    }
}
