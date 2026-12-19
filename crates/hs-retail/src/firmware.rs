//! Retail firmware layouts. Names follow the decompilation at
//! <https://github.com/lumirth/pw>; paths below are in that repository.

/// Interrupt enable register 1; bit 7 enables RTC interrupts, which
/// `CaptureSample` masks while it samples (`src/application/pw_main.c`).
pub const IENR1: u16 = 0xfff3;
pub const IENRTC: u8 = 0x80;
/// RTC interrupt flags: second, minute and hour.
pub const RTCFLG: u16 = 0xf067;
pub const RTC_TICKS: u8 = 0x1c;
/// RTC control 1; `RtcSetTime` selects 24-hour counting.
pub const RTCCR1: u16 = 0xf06c;
pub const HOUR_24: u8 = 0x40;

/// `RuntimeState g_state` (`include/globals.h`), which the linker places at the
/// start of RAM. Offsets are within RAM.
pub mod ram {
    pub const STATE_BYTES: usize = 0x44;
    /// InputScan finishes each scan here (src/application/pw_player_input.c).
    pub const PREVIOUS_BUTTONS: usize = 0x19;
    pub const DAILY_STEPS: usize = 0x1c;
    pub const HOUR_STEPS: usize = 0x20;
    pub const SOCIAL_SECONDS: usize = 0x22;
    /// `RtcTimeShadow`: BCD second, minute and hour, then pending updates.
    pub const TIME: usize = 0x24;
    pub const PENDING_UPDATES: u8 = 0x07;
    pub const ROLLOVER_HOUR: usize = 0x28;
    /// Position in the 64-sample motion ring.
    pub const SAMPLE_INDEX: usize = 0x2e;
    pub const SAMPLES: u32 = 64;
    pub const EVENTS: usize = 0x35;
    pub const BATTERY_CHECK: u8 = 0x04;
    pub const IR_REQUESTED: u8 = 0x20;
    pub const FLAGS: usize = 0x36;
    pub const REGISTERED: u8 = 0x02;
    pub const HAS_POKEMON: u8 = 0x04;
    /// `SYSTEM_MODE_MASK`; zero is `SYSTEM_MODE_INACTIVE` (`include/flags.h`).
    pub const MODE: u8 = 0x18;
    pub const INTERACTIVE: u8 = 0x10;
}

/// `SaveData` (`include/save.h`), big-endian, at the start of `g_state` and in
/// both EEPROM mirrors.
pub mod save {
    pub const BYTES: usize = 24;
    pub const TOTAL_STEPS: usize = 0;
    pub const ELAPSED_HOURS: usize = 4;
    pub const RTC_SECONDS: usize = 8;
    pub const DAYS: usize = 12;
    pub const WATTS: usize = 14;
    pub const POKEMON_MINUTES: usize = 16;
    pub const STEPS_TOWARD_WATT: usize = 18;
    pub const DIARY_INDEX: usize = 19;
    pub const SETTINGS: usize = 23;
    pub const BONUS_COURSE: u8 = 0x01;
    pub const TOTAL_STEPS_MAX: u32 = 9_999_999;
    pub const ELAPSED_HOURS_MAX: u32 = 9_999_999;
    pub const HOUR_STEPS_MAX: u32 = 9_999;
    pub const DAILY_STEPS_MAX: u32 = 99_999;
    pub const WATTS_MAX: u32 = 9_999;
    pub const STEPS_PER_WATT: u32 = 20;
    /// `ELAPSED_DAYS_MAX` (`src/application/pw_rtc.c`).
    pub const DAYS_MAX: u16 = 9_999;
}

/// EEPROM layout (`include/eeprom_map.h`, `include/records.h`).
pub mod eeprom {
    /// Each mirror is the save followed by a checksum: 1 plus the sum of its
    /// bytes (`EepromMirrorWrite`, `src/application/pw_eeprom_m95512_io.c`).
    pub const SAVE_PRIMARY: usize = 0x0156;
    pub const SAVE_BACKUP: usize = 0x0256;
    pub const COURSE: usize = 0x8f00;
    pub const COURSE_BYTES: usize = 190;
    pub const COURSE_NAME_BYTES: usize = 42;
    /// `BonusCourse` fields at `EEPROM_BONUS_COURSE` (`0xBF00`).
    pub const BONUS_THEME: usize = 0xbf06;
    pub const BONUS_COURSE_NAME: usize = 0xbf50;
    /// `WalkData.dailySteps`: seven big-endian days, most recent first.
    pub const HISTORY: usize = 0xcef0;
    pub const HISTORY_BYTES: usize = 28;
    /// `WalkData.diary`. Appends rotate through the first 23 entries.
    pub const DIARY: usize = 0xcf0c;
    pub const DIARY_ENTRIES: usize = 24;
    pub const DIARY_RING: usize = 23;
    pub const DIARY_ENTRY_BYTES: usize = 136;
    /// `PeerRecords` at `EEPROM_PEER_RECORDS`; slots 1 to 10 keep history.
    pub const PEER_RECORDS: usize = 0xdc00;
    pub const PEER_RECORD_BYTES: usize = 548;
    pub const PEER_DEVICE_ID: usize = 8;
    pub const PEER_HISTORY_SLOTS: usize = 10;
    pub const DEVICE_ID_BYTES: usize = 40;

    /// `Course` fields used by the diary.
    pub mod course {
        use core::ops::Range;
        pub const POKEMON_ID: Range<usize> = 0..2;
        /// Form in bits 0 to 4 and sex in bits 5 and 6.
        pub const APPEARANCE: usize = 13;
        /// Shiny in bit 1.
        pub const SHINY_FLAGS: usize = 14;
        pub const NICKNAME: Range<usize> = 16..38;
        pub const FRIENDSHIP: usize = 38;
        pub const JOURNAL_THEME: usize = 39;
        pub const COURSE_NAME: Range<usize> = 40..82;
    }
    /// `DiaryEntry` fields of the hourly step entry (`DiaryAppend`,
    /// `src/application/pw_diary.c`).
    pub mod diary {
        use core::ops::Range;
        pub const RTC_SECONDS: usize = 0;
        pub const POKEMON_ID: usize = 10;
        pub const NICKNAME: Range<usize> = 32..54;
        pub const COURSE_NAME: Range<usize> = 76..118;
        pub const JOURNAL_THEME: usize = 118;
        pub const FRIENDSHIP: usize = 119;
        pub const OWN_HOUR_STEPS: usize = 120;
        pub const OWN_DAY_STEPS: usize = 124;
        pub const ACTION: usize = 132;
        pub const OWN_APPEARANCE: usize = 133;
        /// `PW_DIARY_ACTION_PERIODIC_STEPS`.
        pub const PERIODIC_STEPS: u8 = 0x1b;
    }
}
