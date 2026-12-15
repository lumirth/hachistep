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
//! agree an hour later, and the counts again must change nothing.
//!
//! Then a walker that has walked today, its counter 37 s behind, is carried as a [`Portable`] into a
//! freshly booted machine. It must match the original there and two hours
//! later across midnight, apart from the scratch pointer and up to one RTC
//! count (1/8192 s) of the new machine's crystal phase. A walk afterwards is
//! reported for both: their timers sample motion at different phases.
use hs_core::{Acceleration, Calendar, Domain, Duration, Images, Input, Machine, Time, TimedInput};
use hs_retail::{at_rest, catch_up, settle, walk, HourSteps, Ledger, Portable};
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
        failed |= !carry(&images);
    }
    if failed {
        std::process::exit(1);
    }
}

fn check(images: &Images) -> bool {
    let mut m = Machine::new(images).unwrap();
    settle(&mut m, &mut (), Duration::seconds(400)).unwrap();
    let since = m.rtc().1;
    set_clock(&mut m, 21 * 3600 + 58 * 60 + 20, since);
    run_for(&mut m, Duration::seconds(3));
    settle(&mut m, &mut (), Duration::seconds(5)).unwrap();
    let mut ok = true;
    for (behind, walking) in [(0, false), (0, true), (37, false), (37, true)] {
        let mut a = Machine::new(images).unwrap();
        a.restore(&m.snapshot()).unwrap();
        let counter = u32::from_be_bytes(a.ram()[8..12].try_into().unwrap());
        a.edit(Domain::Ram, 8, &(counter - behind).to_be_bytes())
            .unwrap();
        let mut b = Machine::new(images).unwrap();
        b.restore(&a.snapshot()).unwrap();
        let (start, c0) = (a.now(), clock(&a));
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
        let wall = Instant::now();
        let mut ledger = Ledger::default();
        let result = catch_up(&mut b, target, &counted, &mut ledger).unwrap();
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
        let before = b.snapshot().encode().unwrap();
        let again = catch_up(&mut b, target, &counted, &mut ledger).unwrap();
        let idempotent = again.steps == 0 && before == b.snapshot().encode().unwrap();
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
            counted.iter().map(|c| c.steps).collect::<Vec<_>>(),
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

fn carry(images: &Images) -> bool {
    let mut original = Machine::new(images).unwrap();
    settle(&mut original, &mut (), Duration::seconds(400)).unwrap();
    let since = original.rtc().1;
    set_clock(&mut original, 23 * 3600 + 30 * 60, since);
    // A counter behind the RTC must stay behind it by as much.
    let counter = u32::from_be_bytes(original.ram()[8..12].try_into().unwrap());
    original
        .edit(Domain::Ram, 8, &(counter - 37).to_be_bytes())
        .unwrap();
    walk_for(&mut original, 90);
    settle(&mut original, &mut (), Duration::seconds(300)).unwrap();
    let encoded = Portable::capture(&original).unwrap().encode();
    let portable = Portable::decode(&encoded).unwrap();
    let conditions = original.conditions();
    let mut carried = portable
        .restore(&images.flash[..], conditions, &mut ())
        .unwrap();
    let mut cold = Machine::new(&original.images()).unwrap();
    settle(&mut cold, &mut (), Duration::seconds(400)).unwrap();

    let state_same = |a: &Machine, b: &Machine| {
        (0..STATE).all(|i| SCRATCH_CURSOR.contains(&i) || a.ram()[i] == b.ram()[i])
    };
    // The new machine's watch crystal keeps its own phase below one RTC count.
    let tick = Duration::from_raw(1 << 51);
    let rtc_same = |a: &Machine, b: &Machine| {
        let ((ca, sa), (cb, sb)) = (a.rtc(), b.rtc());
        let gap = sa.raw().abs_diff(sb.raw());
        ca == cb && gap <= tick.raw()
    };
    let same = |a: &Machine, b: &Machine| {
        walk(a).unwrap() == walk(b).unwrap() && eeprom(a) == eeprom(b) && rtc_same(a, b)
    };
    let now = same(&original, &carried) && state_same(&original, &carried);
    if !now {
        explain(&original, &carried);
    }
    let (o, c) = (walk(&original).unwrap(), walk(&cold).unwrap());
    for m in [&mut original, &mut carried] {
        run_for(m, Duration::seconds(7200));
    }
    let later = same(&original, &carried) && state_same(&original, &carried);
    if !later {
        explain(&original, &carried);
    }
    // Timers sample motion at the new machine's own phase, so a walk counts
    // as another walker would count it.
    let walked: Vec<u32> = [&mut original, &mut carried]
        .into_iter()
        .map(|m| {
            let before = walk(m).unwrap().total_steps;
            walk_for(m, 120);
            settle(m, &mut (), Duration::seconds(300)).unwrap();
            walk(m).unwrap().total_steps - before
        })
        .collect();
    let pass = now && later;
    println!(
        "  carried: {} — {} bytes; today {} steps, this hour {} (a cold boot has {} and {}); \
         two hours on at {:02x}:{:02x}; a walk then counts {} and {}",
        if pass { "match" } else { "MISMATCH" },
        encoded.len(),
        o.today_steps,
        o.hour_steps,
        c.today_steps,
        c.hour_steps,
        carried.rtc().0.hours,
        carried.rtc().0.minutes,
        walked[0],
        walked[1],
    );
    pass
}

/// Name what differs between two walkers.
fn explain(a: &Machine, b: &Machine) {
    let differ = |x: &[u8], y: &[u8], base: usize| -> Vec<String> {
        (0..x.len())
            .filter(|&i| x[i] != y[i])
            .map(|i| format!("{:04x}", base + i))
            .collect()
    };
    println!(
        "    walk {:?}\n      vs {:?}",
        walk(a).unwrap(),
        walk(b).unwrap()
    );
    println!("    rtc {:?} vs {:?}", a.rtc(), b.rtc());
    println!(
        "    eeprom differs at {:?}",
        differ(&eeprom(a), &eeprom(b), 0)
    );
    println!(
        "    state differs at {:?}",
        differ(&a.ram()[..STATE], &b.ram()[..STATE], 0xf780)
    );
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
