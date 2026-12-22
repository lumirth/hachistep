//! Check that a loaded save state continues as the walker it came from.
//!
//! `save_state_check FIXTURES` runs every hachiware guest in a fixture
//! directory that hachiware's `build.py` wrote, capturing at twelve points,
//! then `partial_pulses`.
//! `save_state_check FIRMWARE EEPROM` runs a 70-second retail session: menus,
//! a walk, menus again. It captures every few seconds, then every 10.007 ms.
//!
//! Each case captures with `capture`, loads the state, and runs both machines
//! on with the same inputs. RAM, display RAM, registers, the flash, EEPROM and
//! sensor images, and every event must match, and capturing the loaded machine
//! must give the same bytes. A capture may be refused only while a test
//! fixture is held or for the work `EXPECTED` names. Exits nonzero on any
//! mismatch or other refusal.
//!
//! `--strip hosc,hbma,hlcd,hfla` removes those model refinements before loading,
//! as a reader without them would see the state, and reports how each
//! continuation diverges instead of failing.
use hs_core::*;
use std::{collections::BTreeMap, path::Path, process::ExitCode};

#[path = "../../hs-cli/src/timeline.rs"]
mod timeline;

/// Work a save state does not hold yet.
const EXPECTED: [&str; 3] = ["a power change", "an IIC2 transfer", "flash programming"];

struct Events(Vec<Event>);
impl Output for Events {
    fn event(&mut self, e: Event) -> std::ops::ControlFlow<()> {
        self.0.push(e);
        std::ops::ControlFlow::Continue(())
    }
}

fn run(m: &mut Machine, end: Time, inputs: &[TimedInput], out: &mut dyn Output) {
    let mut next = inputs.partition_point(|i| i.at < m.now());
    while m.now() < end {
        next += m
            .run_until(end, &inputs[next..], out)
            .expect("run")
            .inputs_consumed;
    }
}

/// The state without the chunks tagged `strip`.
fn without(state: &[u8], strip: &[[u8; 4]]) -> Vec<u8> {
    let file = StateFile::parse(state).expect("state");
    let mut out = StateWriter::new();
    for (tag, payload) in file.chunks() {
        if !strip.contains(tag) {
            out.chunk(*tag, payload);
        }
    }
    out.finish()
}

#[derive(Default)]
struct Tally {
    strip: Vec<[u8; 4]>,
    /// For stripped loads: what differed.
    diverged: BTreeMap<String, u32>,
    attempts: u32,
    matched: u32,
    refused: BTreeMap<String, u32>,
    failed: u32,
}
impl Tally {
    /// Capture at `point`, then compare continuations to `end`.
    fn check(&mut self, name: &str, base: &Machine, point: Time, end: Time, inputs: &[TimedInput]) {
        self.attempts += 1;
        let mut original = base.clone();
        run(&mut original, point, inputs, &mut ());
        let next = inputs.partition_point(|i| i.at < original.now());
        let options = SaveOptions::default();
        let state = match original.capture(&inputs[next..], &mut (), &options) {
            Ok((_, state)) => state,
            Err(e) => {
                let expected = match e {
                    Error::Busy(why) => EXPECTED.contains(&why),
                    Error::BadInput(why) => why == "save states hold no test fixtures",
                    _ => false,
                };
                if !expected {
                    println!("{name} at {point:?}: unexpected refusal: {e}");
                    self.failed += 1;
                }
                *self.refused.entry(e.to_string()).or_default() += 1;
                return;
            }
        };
        let stripped = !self.strip.is_empty();
        let state = if stripped {
            without(&state, &self.strip)
        } else {
            state
        };
        let mut loaded = Machine::from_save_state(&state, None).expect("load");
        let again = stripped || loaded.save_state(&options).is_ok_and(|b| b == state);
        let (mut a, mut b) = (Events(Vec::new()), Events(Vec::new()));
        let end = end.max(original.now());
        run(&mut original, end, inputs, &mut a);
        run(&mut loaded, end, inputs, &mut b);
        // Device settings appear in none of the images below. Activity chunks
        // can keep a finished transfer's counters, which a load clears.
        let settled = |m: &Machine| {
            let (_, state) = m.clone().capture(&[], &mut (), &options)?;
            Ok::<_, Error>(without(&state, &[*b"SSUA", *b"EEPA", *b"SENA"]))
        };
        let state = stripped || settled(&original) == settled(&loaded);
        let first = (0..a.0.len().max(b.0.len())).find(|&i| a.0.get(i) != b.0.get(i));
        let checks = [
            ("RAM", original.ram() == loaded.ram()),
            ("display", original.lcd_ram() == loaded.lcd_ram()),
            ("images", original.images() == loaded.images()),
            ("registers", original.registers() == loaded.registers()),
            ("events", first.is_none()),
            ("recapture", again),
            ("state", state),
        ];
        if checks.iter().all(|c| c.1) {
            self.matched += 1;
            return;
        }
        let wrong: Vec<&str> = checks.iter().filter(|c| !c.1).map(|c| c.0).collect();
        if stripped {
            *self.diverged.entry(wrong.join("+")).or_default() += 1;
            return;
        }
        self.failed += 1;
        println!("{name} at {point:?}: {wrong:?} differ");
        if let Some(i) = first {
            println!("  original {:?}", a.0.get(i));
            println!("  loaded   {:?}", b.0.get(i));
        }
    }
}

fn guests(dir: &Path, tally: &mut Tally) {
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).expect("manifest.json"))
            .expect("manifest");
    let file =
        |name: &serde_json::Value| std::fs::read(dir.join(name.as_str().expect("file name")));
    let blank = file(&manifest["eeprom"]["file"]).expect("EEPROM");
    for case in manifest["cases"].as_array().expect("cases") {
        let name = case["name"].as_str().expect("name");
        let inputs = match &case["input"] {
            serde_json::Value::Null => Vec::new(),
            f => timeline::parse(&String::from_utf8(file(f).expect("input")).expect("text"))
                .expect("timeline"),
        };
        let flash = file(&case["firmware"]).expect("guest");
        let base = Machine::new(&Images::new(&flash, &blank).expect("images")).expect("machine");
        let us = case["milliseconds"].as_u64().expect("milliseconds") * 1000;
        for k in 1..=12 {
            let point = Time::from_micros(us * k / 13);
            tally.check(name, &base, point, Time::from_micros(us), &inputs);
        }
    }
}

/// A RAM guest that programs flash byte 9000H in three pulses of about a
/// third of the time a byte needs, leaving charge the byte doesn't show
/// between them; the loader and pulse sequence follow hachiware's flash cases.
fn partial_pulses(tally: &mut Tally) {
    let mut body = Vec::new();
    let write = |b: &mut Vec<u8>, address: u16, value: u8| {
        b.extend([0xf8, value, 0x6a, 0x88]);
        b.extend(address.to_be_bytes());
    };
    let delay = |b: &mut Vec<u8>, count: u16| {
        b.extend([0x79, 0x02]);
        b.extend(count.to_be_bytes());
        b.extend([0x1b, 0x52, 0x46, 0xfc]);
    };
    for _ in 0..3 {
        write(&mut body, 0xf02b, 0x80);
        for (control, count) in [(0x40, 1), (0x50, 31), (0x51, 400), (0x50, 3), (0x40, 3)] {
            write(&mut body, 0xf020, control);
            delay(&mut body, count);
            if count == 1 {
                write(&mut body, 0x9000, 0);
            }
        }
        write(&mut body, 0xf020, 0);
        delay(&mut body, 0xffff);
    }
    body.extend([0x40, 0xfe]);
    let mut flash = vec![0; 0xc000];
    flash[..2].copy_from_slice(&[1, 0]);
    let mut loader = vec![
        0x79, 0x07, 0xff, 0x70, 0x79, 0x05, 0x04, 0x00, 0x79, 0x06, 0xf9, 0x80,
    ];
    loader.extend([0x79, 0x04]);
    loader.extend((body.len() as u16).to_be_bytes());
    loader.extend([0x7b, 0xd4, 0x59, 0x8f, 0x5a, 0x00, 0xf9, 0x80]);
    flash[0x100..0x100 + loader.len()].copy_from_slice(&loader);
    flash[0x400..0x400 + body.len()].copy_from_slice(&body);
    flash[0x8f80..0x9100].fill(0xff);
    let images = Images::new(&flash, &[0xff; 0x10000]).expect("images");
    let base = Machine::new(&images).expect("machine");
    for k in 1..=12 {
        let point = Time::from_micros(400_000 * k / 13);
        tally.check(
            "partial flash pulses",
            &base,
            point,
            Time::from_micros(400_000),
            &[],
        );
    }
}

fn retail(firmware: &Path, save: &Path, tally: &mut Tally) {
    let images = Images::new(
        &std::fs::read(firmware).expect("firmware"),
        &std::fs::read(save).expect("EEPROM"),
    )
    .expect("images");
    let press = |ms: u64, buttons: Buttons| TimedInput {
        at: Time::from_micros(ms * 1000),
        input: Input::Buttons(buttons),
    };
    let one = |n: usize| {
        let mut b = Buttons::default();
        *[&mut b.left, &mut b.center, &mut b.right][n] = true;
        b
    };
    let (l, c, r) = (one(0), one(1), one(2));
    let mut inputs = Vec::new();
    let menus = [
        (5_000, c),
        (6_000, r),
        (6_800, r),
        (7_600, c),
        (9_000, l),
        (10_000, c),
        (12_000, r),
        (13_000, l),
        (14_000, l),
        (15_000, c),
        (50_000, c),
        (52_000, r),
        (53_000, c),
    ];
    for (ms, b) in menus {
        inputs.push(press(ms, b));
        inputs.push(press(ms + 150, Buttons::default()));
    }
    // A 20-second walk at one step per 0.6 s.
    for ms in 20_000..40_000u64 {
        let phase = (ms % 600) as f64 / 600.0 * std::f64::consts::TAU;
        let swing = (phase.sin() * 1_000_000.0) as i32;
        let mut a = Acceleration::STILL;
        a.x = swing * 28 / 100;
        a.z += swing * 85 / 100;
        inputs.push(TimedInput {
            at: Time::from_micros(ms * 1000),
            input: Input::Acceleration(a),
        });
    }
    inputs.push(TimedInput {
        at: Time::from_micros(40_000_000),
        input: Input::Acceleration(Acceleration::STILL),
    });
    inputs.sort_by_key(|i| i.at);
    let base = Machine::new(&images).expect("machine");
    for s in (2..70).step_by(3) {
        let point = Time::from_micros(s * 1_000_000 + 7_000);
        let end = Time::from_micros(s * 1_000_000 + 3_007_000);
        tally.check("retail", &base, point, end, &inputs);
    }
    // The firmware draws and samples at fixed phases of each second. An odd
    // step reaches transfers under way that the points above always miss.
    let mut base = base;
    for i in 1..70_000_000 / 10_007 {
        let point = Time::from_micros(i * 10_007);
        run(&mut base, point, &inputs, &mut ());
        let end = Time::from_micros(i * 10_007 + 5_000);
        tally.check("retail, dense", &base, point, end, &inputs);
    }
}

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut tally = Tally::default();
    if args.first().map(String::as_str) == Some("--strip") && args.len() > 1 {
        tally.strip = args[1]
            .split(',')
            .map(|t| {
                let mut tag = [b' '; 4];
                tag[..t.len().min(4)].copy_from_slice(&t.as_bytes()[..t.len().min(4)]);
                tag
            })
            .collect();
        args.drain(..2);
    }
    match &args[..] {
        [dir] => {
            guests(Path::new(dir), &mut tally);
            partial_pulses(&mut tally);
        }
        [firmware, save] => retail(Path::new(firmware), Path::new(save), &mut tally),
        _ => {
            eprintln!("usage: save_state_check [--strip TAGS] FIXTURES | FIRMWARE EEPROM");
            return ExitCode::from(2);
        }
    }
    println!(
        "{} of {} captures continued identically",
        tally.matched, tally.attempts
    );
    for (why, n) in &tally.refused {
        println!("  {n} refused: {why}");
    }
    for (what, n) in &tally.diverged {
        println!("  {n} diverged: {what}");
    }
    if tally.failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
