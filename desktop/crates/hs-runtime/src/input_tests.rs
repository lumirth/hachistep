use super::*;

#[test]
fn delayed_input_keeps_press_and_release_intervals() {
    let mut flash = [0; 49152];
    flash[0] = 1;
    flash[0x100..0x102].copy_from_slice(&[0x40, 0xfe]); // bra .
    let images = hs_core::Images::new(&flash, &[0xff; 65536]).unwrap();
    let machine = Machine::new(&images).unwrap();
    let mut session = Session::new(machine, PathBuf::new(), Default::default(), 48000).unwrap();
    let at = |ms: u64| Time::from_micros(ms * 1000);
    let left = Buttons {
        left: true,
        ..Buttons::RELEASED
    };
    let up = Buttons::RELEASED;

    // The first press came in 15 ms late. Its release and the second
    // tap reached the worker before it caught up to the host clock.
    session.advance(at(25), vec![], false).unwrap();
    for (ms, buttons) in [(10, left), (60, up), (110, left), (160, up)] {
        session.keyboard = buttons;
        session.queue_buttons(session.anchor + Duration::from_millis(ms));
    }
    for (ms, expected) in [
        (26, left),
        (74, left),
        (76, up),
        (124, up),
        (126, left),
        (174, left),
        (176, up),
    ] {
        session.advance(at(ms), vec![], false).unwrap();
        assert_eq!(session.machine.inputs().buttons, expected, "at {ms} ms");
    }
    session.keyboard = left;
    session.queue_buttons(session.anchor + Duration::from_millis(500));
    session.advance(at(501), vec![], false).unwrap();
    assert_eq!(session.machine.inputs().buttons, left);
    session.keyboard = up;
    session.queue_buttons(session.anchor + Duration::from_millis(550));
    session.keyboard = left;
    session.queue_buttons(session.anchor + Duration::from_millis(600));
    session.release();
    session.advance(at(601), vec![], false).unwrap();
    assert_eq!(session.machine.inputs().buttons, up);
}
