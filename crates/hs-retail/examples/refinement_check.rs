//! Measure what a reader without hachistep's model refinements loses on
//! retail firmware.
//!
//! `refinement_check FIRMWARE EEPROM WALKING_CSV [MINUTES]` walks for MINUTES
//! (default 8) with hachiware's walking timeline repeated, captures at points
//! through the walk, and continues each capture to the end four ways: whole,
//! and without each refinement (`hosc`, `hbma`, `hlcd`) and all three. It
//! reports, per variant, how many continuations ended with a different walk
//! (steps, watts), RAM, EEPROM or display memory than the uninterrupted run.
use hs_core::*;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

#[path = "../../hs-cli/src/timeline.rs"]
mod timeline;

fn without(state: &[u8], strip: &[&[u8; 4]]) -> Vec<u8> {
    let mut out = state[..12].to_vec();
    let mut rest = &state[12..];
    while rest.len() >= 8 {
        let tag: [u8; 4] = rest[..4].try_into().unwrap();
        let size = u32::from_le_bytes(rest[4..8].try_into().unwrap()) as usize;
        if &tag != b"SUM " && !strip.contains(&&tag) {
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

fn run(m: &mut Machine, end: Time, inputs: &[TimedInput]) {
    let mut next = inputs.partition_point(|i| i.at < m.now());
    while m.now() < end {
        next += m
            .run_until(end, &inputs[next..], &mut ())
            .expect("run")
            .inputs_consumed;
    }
}

struct Outcome {
    walk: hs_retail::Walk,
    ram: Vec<u8>,
    eeprom: Vec<u8>,
    lcd: Vec<u8>,
}
fn outcome(m: &Machine) -> Outcome {
    let mut eeprom = vec![0; 0x10000];
    m.read(Domain::Eeprom, 0, &mut eeprom).expect("EEPROM");
    Outcome {
        walk: hs_retail::walk(m).expect("walk"),
        ram: m.ram().to_vec(),
        eeprom,
        lcd: m.lcd_ram().to_vec(),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [firmware, save, walking, rest @ ..] = &args[..] else {
        eprintln!("usage: refinement_check FIRMWARE EEPROM WALKING_CSV [MINUTES]");
        std::process::exit(2);
    };
    let minutes: u64 = rest.first().map_or(8, |m| m.parse().expect("minutes"));
    let images = Images::new(
        &std::fs::read(firmware).expect("firmware"),
        &std::fs::read(save).expect("EEPROM"),
    )
    .expect("images");
    let one = timeline::parse(&std::fs::read_to_string(Path::new(walking)).expect("walking"))
        .expect("timeline");
    // hachiware's walk is 60 s; start after the walker has booted.
    let mut inputs = Vec::new();
    for lap in 0..minutes {
        for i in one.iter().filter(|i| i.at < Time::from_micros(60_000_000)) {
            let at =
                Time::from_raw(Time::from_micros(5_000_000 + lap * 60_000_000).raw() + i.at.raw());
            inputs.push(TimedInput { at, input: i.input });
        }
    }
    let end = Time::from_micros(5_000_000 + minutes * 60_000_000 + 1_000_000);
    let mut whole = Machine::new(&images).expect("machine");
    let base = whole.clone();
    run(&mut whole, end, &inputs);
    let reference = outcome(&whole);
    println!(
        "uninterrupted: {} steps today, {} total, {} watts",
        reference.walk.today_steps, reference.walk.total_steps, reference.walk.watts
    );

    let variants: [(&str, &[&[u8; 4]]); 5] = [
        ("whole", &[]),
        ("no hosc", &[b"hosc"]),
        ("no hbma", &[b"hbma"]),
        ("no hlcd", &[b"hlcd"]),
        ("none", &[b"hosc", b"hbma", b"hlcd"]),
    ];
    let mut tally: BTreeMap<&str, BTreeMap<String, u32>> = BTreeMap::new();
    let mut steps: BTreeMap<&str, Vec<i64>> = BTreeMap::new();
    let points: Vec<Time> = (0..24)
        .map(|k| Time::from_micros(6_000_000 + k * (minutes * 60_000_000 - 2_000_000) / 24 + 7_919))
        .collect();
    for point in points {
        let mut m = base.clone();
        run(&mut m, point, &inputs);
        let next = inputs.partition_point(|i| i.at < m.now());
        let (_, state) = m
            .run_to_save_state(end, &inputs[next..], &mut (), &SaveOptions::default())
            .expect("capture");
        let Some(state) = state else {
            *tally
                .entry("whole")
                .or_default()
                .entry("busy".into())
                .or_default() += 1;
            continue;
        };
        let t0 = m.now();
        for (name, strip) in variants {
            let mut loaded = Machine::from_save_state(&without(&state, strip), None).expect("load");
            let l0 = loaded.now();
            let moved: Vec<TimedInput> = inputs
                .iter()
                .filter(|i| i.at >= t0)
                .map(|i| TimedInput {
                    at: Time::from_raw(i.at.raw() - t0.raw() + l0.raw()),
                    input: i.input,
                })
                .collect();
            run(
                &mut loaded,
                Time::from_raw(end.raw() - t0.raw() + l0.raw()),
                &moved,
            );
            let got = outcome(&loaded);
            let mut wrong = Vec::new();
            if got.walk.today_steps != reference.walk.today_steps {
                wrong.push("steps");
            }
            if got.walk.watts != reference.walk.watts {
                wrong.push("watts");
            }
            if got.ram != reference.ram {
                wrong.push("RAM");
            }
            if got.eeprom != reference.eeprom {
                wrong.push("EEPROM");
            }
            if got.lcd != reference.lcd {
                wrong.push("display");
            }
            let key = if wrong.is_empty() {
                "identical".to_string()
            } else {
                wrong.join("+")
            };
            *tally.entry(name).or_default().entry(key).or_default() += 1;
            steps
                .entry(name)
                .or_default()
                .push(i64::from(got.walk.today_steps) - i64::from(reference.walk.today_steps));
        }
    }
    for (name, _) in variants {
        let deltas = &steps[name];
        let (lo, hi) = (
            deltas.iter().min().copied().unwrap_or(0),
            deltas.iter().max().copied().unwrap_or(0),
        );
        println!("{name}: {:?}; step difference {lo}..={hi}", tally[name]);
    }
}
