//! A registered walker's main menu, with movement sounds on.
use hs_core::{Buttons, Images, Input, Machine, Time, TimedInput};
use hs_retail::LiveButtons;
use std::{env, fs};

const UP: Buttons = Buttons::RELEASED;
const CENTER: Buttons = Buttons { center: true, ..UP };
const LEFT: Buttons = Buttons { left: true, ..UP };
const RIGHT: Buttons = Buttons { right: true, ..UP };
// RuntimeState.menuSelection and .view in pw/include/globals.h.
const SELECTION: usize = 0x2a;
const VIEW: usize = 0x31;

fn at(ms: u64) -> Time {
    Time::from_micros(ms * 1000)
}
fn button(ms: u64, value: Buttons) -> TimedInput {
    TimedInput {
        at: at(ms),
        input: Input::Buttons(value),
    }
}

fn compare_raw(source: &Machine, inputs: &[TimedInput], end: Time) {
    let mut raw = source.clone();
    let mut live = source.clone();
    let mut expected = Vec::new();
    let mut actual = Vec::new();
    raw.run_until(end, inputs, &mut expected).unwrap();
    LiveButtons::default()
        .run_until(&mut live, end, inputs, &mut actual)
        .unwrap();
    let capture = |machine: &mut Machine| {
        machine
            .capture(&[], &mut (), &Default::default())
            .unwrap()
            .1
    };
    assert!(expected == actual && capture(&mut raw) == capture(&mut live));
}

fn main() {
    let mut args = env::args_os().skip(1);
    let mut read = || fs::read(args.next().expect("supply firmware and EEPROM")).unwrap();
    let mut menu = Machine::new(&Images::new(&read(), &read()).unwrap()).unwrap();
    menu.run_until(at(4900), &[button(4000, LEFT), button(4200, UP)], &mut ())
        .unwrap();
    assert_eq!(menu.ram()[VIEW], 1);
    assert_eq!(menu.ram()[SELECTION], 5);

    compare_raw(
        &menu,
        &[
            button(5080, LEFT),
            button(
                5083,
                Buttons {
                    right: true,
                    ..LEFT
                },
            ),
            button(5100, RIGHT),
            button(5102, UP),
        ],
        at(5500),
    );
    let mut asleep = menu.clone();
    asleep.run_until(at(135000), &[], &mut ()).unwrap();
    assert!(!asleep.display_enabled());
    compare_raw(
        &asleep,
        &[button(135300, CENTER), button(136300, UP)],
        at(137000),
    );

    for (hold, period, alternating) in [(70, 150, false), (125, 150, false), (70, 150, true)] {
        for phase in (0..250).step_by(5) {
            let start = 5000 + phase;
            let inputs = (0..4)
                .flat_map(|i| {
                    let t = start + i * period;
                    let key = if alternating && i % 2 == 1 {
                        RIGHT
                    } else {
                        LEFT
                    };
                    [button(t, key), button(t + hold, UP)]
                })
                .collect::<Vec<_>>();
            let mut machine = menu.clone();
            let mut live = LiveButtons::default();
            let mut used = 0;
            let mut previous = 5;
            let mut selections = Vec::new();
            let mut events = Vec::new();
            for t in (4901..=start + 900).step_by(4) {
                used += live
                    .run_until(&mut machine, at(t), &inputs[used..], &mut events)
                    .unwrap()
                    .inputs_consumed;
                let selected = machine.ram()[SELECTION];
                if selected != previous {
                    selections.push(selected);
                    previous = selected;
                }
            }
            assert_eq!(used, inputs.len());
            assert_eq!(machine.inputs().buttons, UP);
            assert_eq!(
                selections,
                if alternating {
                    [4, 5, 4, 5]
                } else {
                    [4, 3, 2, 1]
                },
                "phase {phase} ms"
            );
            let mut once = menu.clone();
            let mut whole = Vec::new();
            LiveButtons::default()
                .run_until(&mut once, machine.now(), &inputs, &mut whole)
                .unwrap();
            assert_eq!(machine.ram(), once.ram());
            assert!(events == whole, "host cadence changed device output");
        }
    }
}
