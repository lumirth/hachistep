//! Write the save-state conformance fixtures in `tools/pwstate-fixtures`
//! from hachiware's guests:
//!
//! ```sh
//! cargo run --release -p hs-core --example pwstate_fixtures -- ../hachiware/out/fixtures tools/pwstate-fixtures
//! ```
//!
//! Each fixture is a guest captured where a chunk kind appears, so a reader
//! can be checked against every kind. The guests and their blank EEPROM are
//! hachiware's, so the fixtures hold no private firmware or save.
use hs_core::{Images, Machine, SaveOptions, Time};
use std::path::Path;

const FIXTURES: [(&str, &str, u64, bool); 5] = [
    ("idle", "timer-b1-live-load-and-mode", 6_000, true),
    ("eeprom-write", "serial-eeprom-page-wrap", 1_200, true),
    ("display-command", "lcd-bitplanes", 400, true),
    ("infrared", "infrared-transmit", 120, true),
    (
        "idle-without-flash",
        "timer-b1-live-load-and-mode",
        6_000,
        false,
    ),
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [guests, out] = &args[..] else {
        panic!("usage: pwstate_fixtures GUESTS OUT");
    };
    let (guests, out) = (Path::new(guests), Path::new(out));
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(guests.join("manifest.json")).expect("manifest"))
            .expect("manifest");
    let file = |v: &serde_json::Value| std::fs::read(guests.join(v.as_str().expect("name")));
    let blank = file(&manifest["eeprom"]["file"]).expect("EEPROM");
    for (name, guest, micros, flash) in FIXTURES {
        let case = manifest["cases"]
            .as_array()
            .expect("cases")
            .iter()
            .find(|c| c["name"] == guest)
            .expect("guest");
        let firmware = file(&case["firmware"]).expect("guest");
        let mut m =
            Machine::new(&Images::new(&firmware, &blank).expect("images")).expect("machine");
        m.run_until(Time::from_micros(micros), &[], &mut ())
            .expect("run");
        let options = SaveOptions { flash, wall: None };
        let (_, state) = m.capture(&[], &mut (), &options).expect("capture");
        std::fs::write(out.join(format!("{name}.pwstate")), &state).expect("write");
        if !flash {
            std::fs::write(out.join(format!("{guest}.bin")), &firmware).expect("write");
        }
    }
}
