//! Peer play between two retail walkers, with their light carried as bytes:
//!
//! ```sh
//! cargo run --release -p hs-ir --example peer_bytes -- FIRMWARE EEPROM
//! ```
//!
//! The EEPROM needs a walking Pokémon. Each walker gets its own identity, and
//! both press the center button twice, as hachiware's retail link session
//! does. Each walker's pulses become bytes in a [`Decoder`], cross over as
//! whole bursts, and return to light in an [`Encoder`] for the other. The play
//! succeeds when each walker records the other's identity in its peer history.
use hs_core::{Buttons, Domain, Duration, Event, Images, Input, Machine, Output, Time, TimedInput};
use hs_ir::{Decoder, Encoder};
use std::ops::ControlFlow;

const PEER_HISTORY_ID: usize = 0xdc00 + 548 + 8;

/// Feeds the emitter to a decoder, keeping each burst it completes.
struct Light<'a>(&'a mut Decoder, Vec<Vec<u8>>, Option<hs_ir::Error>);
impl Output for Light<'_> {
    fn event(&mut self, event: Event) -> ControlFlow<()> {
        if let Event::Infrared { at, emitting } = event {
            match self.0.edge(at, emitting) {
                Ok(burst) => self.1.extend(burst),
                Err(error) => {
                    self.2 = Some(error);
                    return ControlFlow::Break(());
                }
            }
        }
        ControlFlow::Continue(())
    }
    fn exact_stops(&self) -> bool {
        false
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [firmware, eeprom] = &args[..] else {
        panic!("usage: peer_bytes FIRMWARE EEPROM");
    };
    let firmware = std::fs::read(firmware).expect("firmware");
    let source = std::fs::read(eeprom).expect("eeprom");
    let identities = [0x21u8, 0x42];
    let mut machines = identities.map(|id| {
        Machine::new(&Images::new(&firmware, &peer_image(&source, id)).unwrap()).unwrap()
    });
    let mut pending: [Vec<TimedInput>; 2] = [presses(&[4500, 5000]), presses(&[4550, 5050])];
    let mut decoders = [Decoder::default(), Decoder::default()];
    let mut encoders = [Encoder::default(), Encoder::default()];
    let (mut bursts, mut bytes) = (0, 0);
    let mut sent: [Vec<Vec<u8>>; 2] = Default::default();
    let step = Duration::from_micros(200);
    let end = Time::from_micros(12_000_000);
    let mut now = Time::ZERO;
    while now < end {
        let next = now.checked_add(step).unwrap();
        for side in 0..2 {
            pending[side].sort_by_key(|i| i.at);
            let due = pending[side].partition_point(|i| i.at < next);
            let inputs: Vec<_> = pending[side].drain(..due).collect();
            let mut light = Light(&mut decoders[side], Vec::new(), None);
            let result = machines[side].run_until(next, &inputs, &mut light).unwrap();
            assert!(light.2.is_none(), "{:?}", light.2);
            sent[side] = light.1;
            pending[side].splice(0..0, inputs[result.inputs_consumed..].iter().copied());
        }
        for side in 0..2 {
            sent[side].extend(decoders[side].burst(next).unwrap());
            for burst in std::mem::take(&mut sent[side]) {
                bursts += 1;
                bytes += burst.len();
                encoders[1 - side]
                    .bytes(next, &burst, &mut pending[1 - side])
                    .unwrap();
            }
        }
        now = next;
    }
    let recorded = |m: &Machine| {
        let mut id = [0; 40];
        m.read(Domain::Eeprom, PEER_HISTORY_ID, &mut id).unwrap();
        id
    };
    let ok = recorded(&machines[0]) == [identities[1]; 40]
        && recorded(&machines[1]) == [identities[0]; 40];
    println!(
        "peer play over bytes: {} — {bursts} bursts, {bytes} bytes",
        if ok {
            "each walker recorded the other"
        } else {
            "FAILED"
        }
    );
    if !ok {
        std::process::exit(1);
    }
}

/// Center presses held for 250 ms.
fn presses(at_ms: &[u64]) -> Vec<TimedInput> {
    let center = Buttons {
        center: true,
        ..Buttons::RELEASED
    };
    at_ms
        .iter()
        .flat_map(|&ms| {
            [
                TimedInput {
                    at: Time::from_micros(ms * 1000),
                    input: Input::Buttons(center),
                },
                TimedInput {
                    at: Time::from_micros((ms + 250) * 1000),
                    input: Input::Buttons(Buttons::RELEASED),
                },
            ]
        })
        .collect()
}

/// A save with its own identity and an empty peer history, as hachiware's
/// retail link session prepares it.
fn peer_image(source: &[u8], identity: u8) -> Vec<u8> {
    let mut data = source.to_vec();
    let checksum = |data: &mut Vec<u8>, start: usize, length: usize| {
        data[start + length] = data[start..start + length]
            .iter()
            .fold(1u8, |s, &b| s.wrapping_add(b));
    };
    for start in [0x83, 0x183] {
        data[start..start + 40].fill(identity);
        checksum(&mut data, start, 40);
    }
    for start in [0xed, 0x1ed] {
        assert_eq!(data[start + 91] & 3, 3, "the save needs a walking Pokémon");
        data[start + 16..start + 56].fill(identity);
        checksum(&mut data, start, 104);
    }
    data[0xcc08..0xcc30].fill(identity);
    data[0xdc00..0xdc00 + 548 * 11].fill(0xff);
    data
}
