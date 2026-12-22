//! Check catch-up against the retail firmware itself:
//!
//! ```sh
//! cargo run --release -p hs-retail --example rom_check -- FIRMWARE EEPROM...
//! ```
//!
//! Each walker rests, then its clock moves to 21:58:20. One copy runs through
//! 22:00, 23:00 and midnight to 00:38:20, once still and once with four walks;
//! the other catches up instantly from the hourly steps the first counted.
//! Each runs again with the firmware's seconds counter 37 s behind the RTC,
//! as merged second interrupts leave it after slow links. The EEPROM, walk and
//! RTC must match. The firmware's runtime state may differ
//! only in its scratch pointer, which it resets before each use, and after
//! walking in what the motion session leaves behind. Both copies must then
//! agree an hour later. Catching up again to the same clock with no new steps
//! must change nothing. Late steps must reach the day they were taken, and
//! setting the clock back must keep it running from there.
//!
//! Before that, a walker 950 ms into an RTC second must reach rest through
//! `run_to_rest`, where checking once a second never finds it at rest.
use hs_core::{Acceleration, Calendar, Domain, Duration, Images, Input, Machine, Time, TimedInput};
use hs_retail::{at_rest, catch_up, run_to_rest, set_clock as set, walk, Error, HourSteps};
use std::time::Instant;

const STATE: usize = 0x44;
const SAMPLE_INDEX: usize = 0x2e;
const STEP_PACING_AND_EVENTS: std::ops::Range<usize> = 0x32..0x36;
const SCRATCH_CURSOR: std::ops::Range<usize> = 0x3e..0x40;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [firmware, saves @ ..] = &args[..] else {
        panic!("usage: rom_check FIRMWARE EEPROM...");
    };
    let firmware = std::fs::read(firmware).expect("firmware");
    let mut failed = false;
    for path in saves {
        let images = Images::new(&firmware, &std::fs::read(path).expect("eeprom")).unwrap();
        println!("{path}");
        failed |= !check(&images);
    }
    if failed {
        std::process::exit(1);
    }
}

fn check(images: &Images) -> bool {
    let mut m = Machine::new(images).unwrap();
    rest(&mut m, Duration::seconds(400));
    if !rests_from_late_in_a_second(&m) {
        return false;
    }
    let since = m.rtc().1;
    set_clock(&mut m, 21 * 3600 + 58 * 60 + 20, since);
    run_for(&mut m, Duration::seconds(3));
    rest(&mut m, Duration::seconds(5));
    let mut ok = late_steps_and_clock(&m);
    for (behind, walking) in [(0, false), (0, true), (37, false), (37, true)] {
        let mut a = m.clone();
        let counter = u32::from_be_bytes(a.ram()[8..12].try_into().unwrap());
        a.edit(Domain::Ram, 8, &(counter - behind).to_be_bytes())
            .unwrap();
        let mut b = a.clone();
        let (start, c0) = (a.now(), clock(&a));
        let held = walk(&b).unwrap().hour_steps;
        let day = c0 - c0 % 86_400;
        let t = |h: u32, mi: u32| f64::from(day + h * 3600 + mi * 60);
        let target = day + 86_400 + 38 * 60 + 20;
        let walks: &[(f64, u64)] = if walking {
            &[
                (t(21, 59), 40),
                (t(22, 30), 120),
                (t(23, 50), 120),
                (t(24, 20), 60),
            ]
        } else {
            &[]
        };
        let to_clock = |m: &mut Machine, c: f64| {
            let end = start.checked_add(seconds(c - f64::from(c0))).unwrap();
            run(m, end, &[]);
        };
        let wall = Instant::now();
        let (mut counted, mut next) = (Vec::new(), 0);
        for hour in 22..=25 {
            let stop = if hour == 25 {
                f64::from(target)
            } else {
                t(hour, 0) - 0.5
            };
            while next < walks.len() && walks[next].0 < stop {
                to_clock(&mut a, walks[next].0);
                walk_for(&mut a, walks[next].1);
                next += 1;
            }
            to_clock(&mut a, stop);
            let steps = u32::from(u16::from_be_bytes([a.ram()[0x20], a.ram()[0x21]]));
            counted.push(HourSteps {
                hour: stop as u32 / 3600,
                steps,
            });
        }
        let emulated = wall.elapsed();
        // Give only what b has not seen: its current hour already holds some.
        let new: Vec<HourSteps> = counted
            .iter()
            .map(|c| HourSteps {
                steps: if c.hour == c0 / 3600 {
                    c.steps - u32::from(held)
                } else {
                    c.steps
                },
                ..*c
            })
            .collect();
        let wall = Instant::now();
        let result = catch_up(&mut b, target, &new).unwrap();
        let instant = wall.elapsed();

        let mut allowed = [false; STATE];
        allowed[SCRATCH_CURSOR].fill(true);
        if walking {
            allowed[SAMPLE_INDEX] = true;
            allowed[STEP_PACING_AND_EVENTS].fill(true);
        }
        let state_ok = (0..STATE).all(|i| allowed[i] || a.ram()[i] == b.ram()[i]);
        let same = |a: &Machine, b: &Machine| {
            walk(a).unwrap() == walk(b).unwrap() && eeprom(a) == eeprom(b)
        };
        let matched = at_rest(&a).is_ok() && same(&a, &b) && a.rtc() == b.rtc() && state_ok;
        let before = b.clone();
        let again = catch_up(&mut b, target, &[]).unwrap();
        let late = catch_up(
            &mut b,
            target + 3600,
            &[HourSteps {
                hour: target / 3600 + 2,
                steps: 1,
            }],
        );
        let idempotent = again.steps == 0 && late == Err(Error::Future) && before == b;
        run_for(&mut a, Duration::seconds(3700));
        run_for(&mut b, Duration::seconds(3700));
        let later = same(&a, &b);
        let pass = matched && idempotent && later;
        ok &= pass;
        println!(
            "  {}{}: {} — {:?} from steps {:?}; emulating took {:.2} s, catch-up {:.0} µs{}",
            if walking { "walking" } else { "still" },
            if behind != 0 {
                format!(", counter {behind} s behind")
            } else {
                String::new()
            },
            if pass { "match" } else { "MISMATCH" },
            result,
            new.iter().map(|c| c.steps).collect::<Vec<_>>(),
            emulated.as_secs_f64(),
            instant.as_secs_f64() * 1e6,
            if pass {
                String::new()
            } else {
                format!(" (matched {matched}, idempotent {idempotent}, later {later})")
            },
        );
    }
    ok
}

fn eeprom(m: &Machine) -> Vec<u8> {
    let mut bytes = vec![0; Domain::Eeprom.size()];
    m.read(Domain::Eeprom, 0, &mut bytes).unwrap();
    bytes
}
fn clock(m: &Machine) -> u32 {
    walk(m).unwrap().clock
}
fn bcd(v: u32) -> u8 {
    (((v / 10) << 4) | (v % 10)) as u8
}
fn seconds(s: f64) -> Duration {
    Duration::from_micros((s * 1e6) as u64)
}
/// Move the firmware's clock and the RTC together to a time of day.
fn set_clock(m: &mut Machine, tod: u32, since: Duration) {
    let c = clock(m);
    let time = [bcd(tod % 60), bcd(tod / 60 % 60), bcd(tod / 3600)];
    m.edit(Domain::Ram, 8, &(c - c % 86_400 + tod).to_be_bytes())
        .unwrap();
    m.edit(Domain::Ram, 0x24, &time).unwrap();
    let (calendar, _) = m.rtc();
    let calendar = Calendar {
        seconds: time[0],
        minutes: time[1],
        hours: time[2],
        ..calendar
    };
    m.set_rtc(calendar, since).unwrap();
}
fn late_steps_and_clock(rested: &Machine) -> bool {
    let mut m = rested.clone();
    let (before, now) = (walk(&m).unwrap(), clock(&m));
    let midnight = (now / 86_400 + 1) * 86_400;
    catch_up(&mut m, midnight + 3600, &[]).unwrap();
    let day = walk(&m).unwrap();
    // A minute before midnight, two days earlier, and an hour ago.
    let late = [(1, 100), (48, 40), (0, 7)].map(|(ago, steps)| HourSteps {
        hour: midnight / 3600 - ago,
        steps,
    });
    catch_up(&mut m, midnight + 3600, &late).unwrap();
    let after = walk(&m).unwrap();
    let credited = if before.registered {
        [100, 40, 7]
    } else {
        [0; 3]
    };
    let days = after.history[0] == day.history[0] + credited[0]
        && after.history[1] == day.history[1] + credited[1]
        && after.today_steps == day.today_steps + credited[2]
        && after.total_steps == day.total_steps + credited.iter().sum::<u32>();
    set(&mut m, now).unwrap();
    let moved = walk(&m).unwrap();
    let back = at_rest(&m).is_ok() && moved.clock == now && moved.history == after.history;
    run_for(&mut m, Duration::seconds(60));
    let runs = clock(&m).abs_diff(now + 60) <= 1;
    println!("  late steps: {days}; clock set back: {back}; then runs: {runs}");
    days && back && runs
}
/// From 950 ms into an RTC second, where the walker is busy until after the
/// tick, a whole-second step keeps landing in the busy window.
fn rests_from_late_in_a_second(rested: &Machine) -> bool {
    let mut m = rested.clone();
    let late = Duration::from_micros(950_000)..Duration::from_micros(955_000);
    while !late.contains(&m.rtc().1) {
        run_for(&mut m, Duration::from_micros(1_000));
    }
    let mut stepped = m.clone();
    let whole_seconds = (0..10).all(|_| {
        run_for(&mut stepped, Duration::seconds(1));
        at_rest(&stepped).is_err()
    });
    let end = m.now().checked_add(Duration::seconds(2)).unwrap();
    let rests = at_rest(&m).is_err() && run_to_rest(&mut m, end).is_ok();
    println!(
        "  from 950 ms into a second: {}; checking once a second {}",
        if rests { "rests" } else { "DOES NOT REST" },
        if whole_seconds {
            "never rests"
        } else {
            "rests too"
        },
    );
    rests && whole_seconds
}
/// Run without input until the walker rests.
fn rest(m: &mut Machine, limit: Duration) {
    let end = m.now().checked_add(limit).unwrap();
    if let Err(why) = run_to_rest(m, end) {
        panic!("the walker did not rest: {why}");
    }
}
fn run_for(m: &mut Machine, d: Duration) {
    let end = m.now().checked_add(d).unwrap();
    run(m, end, &[]);
}
fn run(m: &mut Machine, end: Time, inputs: &[TimedInput]) {
    let mut cursor = 0;
    while m.now() < end {
        cursor += m
            .run_until(end, &inputs[cursor..], &mut ())
            .unwrap()
            .inputs_consumed;
    }
}
/// Walk at 120 steps a minute, as the desktop's walking control does, then stand.
fn walk_for(m: &mut Machine, seconds: u64) {
    let start = m.now();
    let mut phase = 0u64;
    let mut inputs: Vec<TimedInput> = (0..seconds * 1000)
        .map(|ms| {
            phase = (phase + 120) % 120_000;
            let mut a = Acceleration::STILL;
            a.x = wave(phase) * 28 / 100;
            a.y = wave(phase / 2) / 10;
            a.z += wave(phase) * 85 / 100;
            let at = start.checked_add(Duration::from_millis(ms)).unwrap();
            TimedInput {
                at,
                input: Input::Acceleration(a),
            }
        })
        .collect();
    let end = start.checked_add(Duration::seconds(seconds)).unwrap();
    inputs.push(TimedInput {
        at: end,
        input: Input::Acceleration(Acceleration::STILL),
    });
    run(
        m,
        end.checked_add(Duration::from_millis(1)).unwrap(),
        &inputs,
    );
}
fn wave(phase: u64) -> i32 {
    const QUARTER: [i32; 17] = [
        0, 98017, 195090, 290285, 382683, 471397, 555570, 634393, 707107, 773010, 831470, 881921,
        923880, 956940, 980785, 995185, 1000000,
    ];
    let at = phase % 60000 * 64;
    let cell = (at / 60000) as usize;
    let sample = |cell: usize| match cell % 64 {
        cell @ 0..=16 => QUARTER[cell],
        cell @ 17..=32 => QUARTER[32 - cell],
        cell @ 33..=48 => -QUARTER[cell - 32],
        cell => -QUARTER[64 - cell],
    };
    let (a, b) = (sample(cell), sample(cell + 1));
    a + ((i64::from(b - a) * (at % 60000) as i64) / 60000) as i32
}
