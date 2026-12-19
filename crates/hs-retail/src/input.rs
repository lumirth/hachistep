use crate::{firmware::ram, FIRMWARE_SHA256};
use hs_core::{
    Buttons, Duration, Error, Input, Machine, Output, RunResult, StopReason, Time, TimedInput,
};

/// Human input for one retail walker. Keep this alongside the machine during
/// live play. Use Machine::run_until directly for physical traces and replays.
#[derive(Clone, Default)]
pub struct LiveButtons {
    held: Buttons,
    // One additional tap can arrive while the previous release is unseen.
    press: Option<Buttons>,
    retry: Option<Time>,
    expires: Time,
    passthrough: bool,
}

fn chord(b: Buttons) -> bool {
    u8::from(b.left) + u8::from(b.center) + u8::from(b.right) > 1
}

impl LiveButtons {
    /// Run to the same exclusive horizon as Machine::run_until. Only sample
    /// RAM while a press or release would otherwise go unseen by InputScan.
    pub fn run_until(
        &mut self,
        machine: &mut Machine,
        end: Time,
        inputs: &[TimedInput],
        out: &mut dyn Output,
    ) -> Result<RunResult, Error> {
        let is_button = |i: &TimedInput| matches!(i.input, Input::Buttons(_));
        if machine.firmware_origin() != FIRMWARE_SHA256
            || (self.retry.is_none() && !inputs.iter().any(is_button))
            || end <= machine.now()
        {
            return machine.run_until(end, inputs, out);
        }
        // Validate the original timeline before changing any button levels.
        machine.run_until(machine.now(), inputs, out)?;
        let mut used = 0;
        loop {
            let now = machine.now();
            let rest = &inputs[used..];
            let batch = &rest[..rest.partition_point(|i| i.at == now)];
            let change = batch.iter().find_map(|i| match i.input {
                Input::Buttons(b) => Some(b),
                _ => None,
            });
            let mut result = if change.is_some() || self.retry.is_some_and(|at| at <= now) {
                let mut current: Vec<_> = batch.iter().copied().filter(|i| !is_button(i)).collect();
                let buttons = self.drive(machine, change);
                if machine.inputs().buttons != buttons {
                    current.push(TimedInput {
                        at: now,
                        input: Input::Buttons(buttons),
                    });
                }
                let until = rest.get(batch.len()).map_or(end, |i| end.min(i.at));
                let mut result =
                    machine.run_until(until.min(self.retry.unwrap_or(end)), &current, out)?;
                // The caller supplied a button edge even if the pin didn't move.
                result.inputs_consumed = batch.len();
                result
            } else {
                let next = rest
                    .iter()
                    .find(|i| is_button(i))
                    .map_or(end, |i| end.min(i.at));
                machine.run_until(next.min(self.retry.unwrap_or(end)), rest, out)?
            };
            used += result.inputs_consumed;
            if result.now == end || result.reason != StopReason::Horizon {
                result.inputs_consumed = used;
                return Ok(result);
            }
        }
    }

    fn drive(&mut self, machine: &Machine, change: Option<Buttons>) -> Buttons {
        let now = machine.now();
        let level = machine.inputs().buttons;
        let ram = machine.ram();
        // A newly attached controller releases any pins held by a saved state.
        if self.retry.is_none() && self.held != level {
            self.passthrough = true;
        }
        if let Some(next) = change {
            if next != self.held && next != Buttons::RELEASED {
                self.press = Some(next);
            }
            self.held = next;
        }

        // Pass a wake hold or chord through its final release. A screen that
        // stops scanning must never accumulate a sequence of future actions.
        let interactive = ram[ram::FLAGS] & ram::MODE == ram::INTERACTIVE;
        if !interactive
            || self.passthrough
            || chord(self.held)
            || (self.retry.is_some() && now >= self.expires)
        {
            self.passthrough = self.held != Buttons::RELEASED;
            self.press = None;
            self.retry = None;
            return self.held;
        }

        // include/application/pw_player_input.h uses different bits from the
        // C API. A different direction can replace a sampled press directly.
        let bits = ram[ram::PREVIOUS_BUTTONS];
        let sampled = Buttons {
            left: bits & 4 != 0,
            center: bits & 2 != 0,
            right: bits & 8 != 0,
        };
        let next = if level != Buttons::RELEASED && sampled != level {
            level
        } else if let Some(press) = self.press {
            if sampled == press {
                Buttons::RELEASED
            } else {
                self.press = None;
                press
            }
        } else {
            self.held
        };
        if next == self.held && self.press.is_none() {
            self.retry = None;
        } else {
            if self.retry.is_none() {
                // Three 16 Hz scan periods cover a redraw and the next scan.
                self.expires = now
                    .checked_add(Duration::from_micros(187_500))
                    .unwrap_or(Time::MAX);
            }
            self.retry = Some(
                now.checked_add(Duration::from_millis(1))
                    .unwrap_or(Time::MAX)
                    .min(self.expires),
            );
        }
        next
    }
}
