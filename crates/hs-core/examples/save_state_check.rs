//! Check that a loaded save state continues as the walker it came from.
//!
//! `save_state_check FIXTURES` runs every hachiware guest in a fixture
//! directory that hachiware's `build.py` wrote. `save_state_check FIRMWARE EEPROM`
//! runs a 70-second retail session: menus, a walk, menus again.
//!
//! Each case captures at several points with `capture`, loads the
//! state, and runs both machines on with the same inputs. RAM, EEPROM,
//! display RAM, registers and every event (relative to capture) must match,
//! and capturing the loaded machine must give the same bytes. States are
//! refused while a test fixture is held. Exits nonzero on any mismatch.
//!
//! `--strip hosc,hbma,hlcd` removes those model refinements before loading,
//! as a reader without them would see the state, and reports how each
//! continuation diverges instead of failing.
use hs_core::*;
use std::{collections::BTreeMap, path::Path, process::ExitCode};

#[path = "../../hs-cli/src/timeline.rs"]
mod timeline;

struct Events(Vec<(Time, String)>);
impl Output for Events {
    fn event(&mut self, e: Event) -> std::ops::ControlFlow<()> {
        let at = match e {
            Event::Power { at, .. }
            | Event::LcdWrite { at, .. }
            | Event::LcdControl { at, .. }
            | Event::Buzzer { at, .. }
            | Event::Infrared { at, .. }
            | Event::NvByte { at, .. }
            | Event::NvCommit { at, .. }
            | Event::NvInterrupted { at, .. }
            | Event::Reset { at, .. } => at,
            #[allow(unreachable_patterns)]
            _ => Time::ZERO,
        };
        self.0.push((at, without_time(&format!("{e:?}"))));
        std::ops::ControlFlow::Continue(())
    }
}
fn without_time(s: &str) -> String {
    let Some(i) = s.find("at: ") else {
        return s.to_string();
    };
    let rest = &s[i..];
    let j = rest
        .find(", ")
        .map_or_else(|| rest.find(" }").unwrap_or(rest.len()), |j| j + 2);
    format!("{}{}", &s[..i], &rest[j..])
}

fn after(t: Time, d: Time) -> Time {
    Time::from_raw(t.raw() + d.raw())
}
fn since(t: Time, base: Time) -> Time {
    Time::from_raw(t.raw() - base.raw())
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
fn eeprom(m: &Machine) -> Vec<u8> {
    let mut b = vec![0; Domain::Eeprom.size()];
    m.read(Domain::Eeprom, 0, &mut b).expect("eeprom");
    b
}

/// Remove the chunks tagged `strip` and re-sum the container.
/// Each chunk's tag and payload.
fn chunks(state: &[u8]) -> Vec<(String, &[u8])> {
    let mut out = Vec::new();
    let mut rest = &state[12..];
    while rest.len() >= 8 {
        let size = u32::from_le_bytes(rest[4..8].try_into().unwrap()) as usize;
        out.push((
            String::from_utf8_lossy(&rest[..4]).into(),
            &rest[8..8 + size],
        ));
        rest = &rest[8 + size..];
    }
    out
}

fn without(state: &[u8], strip: &[[u8; 4]]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut out = state[..12].to_vec();
    let mut rest = &state[12..];
    while rest.len() >= 8 {
        let tag: [u8; 4] = rest[..4].try_into().unwrap();
        let size = u32::from_le_bytes(rest[4..8].try_into().unwrap()) as usize;
        if &tag != b"SUM " && !strip.contains(&tag) {
            out.extend_from_slice(&rest[..8 + size]);
        }
        rest = &rest[8 + size..];
    }
    let sum = Sha256::digest(&out);
    out.extend_from_slice(b"SUM ");
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&sum);
    out
}

#[derive(Default)]
struct Tally {
    strip: Vec<[u8; 4]>,
    /// For stripped loads: what differed, and the first divergent event's
    /// delay after capture.
    diverged: BTreeMap<String, u32>,
    first: Vec<Time>,
    attempts: u32,
    matched: u32,
    refused: BTreeMap<String, u32>,
    failed: u32,
}
impl Tally {
    /// Capture at `point` or after, then compare continuations to `end`.
    fn check(&mut self, name: &str, base: &Machine, point: Time, end: Time, inputs: &[TimedInput]) {
        self.attempts += 1;
        let mut original = base.clone();
        run(&mut original, point, inputs, &mut ());
        let next = inputs.partition_point(|i| i.at < original.now());
        let options = SaveOptions::default();
        let state = match original.capture(&inputs[next..], &mut (), &options) {
            Ok((_, state)) => state,
            Err(e) => {
                *self.refused.entry(e.to_string()).or_default() += 1;
                return;
            }
        };
        let t0 = original.now();
        let stripped = !self.strip.is_empty();
        let state = if stripped {
            without(&state, &self.strip)
        } else {
            state
        };
        let mut loaded = Machine::from_save_state(&state, None).expect("load");
        let again = if stripped {
            Ok(true)
        } else {
            loaded.save_state(&options).map(|b| {
                let (x, y) = (chunks(&state), chunks(&b));
                if let Some(c) = x.iter().find(|c| !y.contains(c) && c.0 != "SUM ") {
                    println!("  {name}: recaptured {} differs", c.0);
                }
                b == state
            })
        };
        let l0 = loaded.now();
        let moved: Vec<TimedInput> = inputs
            .iter()
            .filter(|i| i.at >= t0)
            .map(|i| TimedInput {
                at: after(since(i.at, t0), l0),
                input: i.input,
            })
            .collect();
        let (mut a, mut b) = (Events(Vec::new()), Events(Vec::new()));
        run(&mut original, end.max(t0), inputs, &mut a);
        run(
            &mut loaded,
            after(since(end.max(t0), t0), l0),
            &moved,
            &mut b,
        );
        let first = (0..a.0.len().max(b.0.len())).find(|&i| match (a.0.get(i), b.0.get(i)) {
            (Some(x), Some(y)) => x.1 != y.1 || since(x.0, t0) != since(y.0, l0),
            _ => true,
        });
        let checks = [
            ("RAM", original.ram() == loaded.ram()),
            ("display", original.lcd_ram() == loaded.lcd_ram()),
            ("EEPROM", eeprom(&original) == eeprom(&loaded)),
            ("registers", original.registers() == loaded.registers()),
            ("events", first.is_none()),
            ("recapture", again == Ok(true)),
        ];
        if checks.iter().all(|c| c.1) {
            self.matched += 1;
            return;
        }
        if stripped {
            let wrong: Vec<&str> = checks.iter().filter(|c| !c.1).map(|c| c.0).collect();
            *self.diverged.entry(wrong.join("+")).or_default() += 1;
            if let Some(i) = first {
                let at = |e: Option<&(Time, String)>, base| e.map(|e| since(e.0, base));
                self.first.push(
                    [at(a.0.get(i), t0), at(b.0.get(i), l0)]
                        .into_iter()
                        .flatten()
                        .min()
                        .unwrap_or(Time::ZERO),
                );
            }
            if std::env::var_os("VERBOSE").is_some() {
                println!("{name} at {t0:?}: {wrong:?} differ");
            }
            return;
        }
        self.failed += 1;
        let wrong: Vec<&str> = checks.iter().filter(|c| !c.1).map(|c| c.0).collect();
        println!("{name} at {t0:?}: {wrong:?} differ");
        if let Some(i) = first {
            let show = |e: Option<&(Time, String)>, base: Time| {
                e.map(|(at, text)| format!("{:?} {text}", since(*at, base)))
            };
            println!("  original {:?}", show(a.0.get(i), t0));
            println!("  loaded   {:?}", show(b.0.get(i), l0));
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
        let ms = case["milliseconds"].as_u64().expect("milliseconds");
        for k in 1..=4 {
            let point = Time::from_micros(ms * 1000 * k / 5);
            tally.check(name, &base, point, Time::from_micros(ms * 1000), &inputs);
        }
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
    let (c, l, r) = (
        Buttons {
            center: true,
            ..Default::default()
        },
        Buttons {
            left: true,
            ..Default::default()
        },
        Buttons {
            right: true,
            ..Default::default()
        },
    );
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
        tally.check(
            "retail",
            &base,
            point,
            after(point, Time::from_micros(3_000_000)),
            &inputs,
        );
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
        [dir] => guests(Path::new(dir), &mut tally),
        [firmware, save] => retail(Path::new(firmware), Path::new(save), &mut tally),
        _ => {
            eprintln!("usage: save_state_check FIXTURES | FIRMWARE EEPROM");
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
    if !tally.first.is_empty() {
        tally.first.sort();
        let pick = |q: usize| tally.first[(tally.first.len() - 1) * q / 100];
        println!(
            "  first divergent event after capture: min {:?}, median {:?}, max {:?}",
            pick(0),
            pick(50),
            pick(100)
        );
    }
    if tally.failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
