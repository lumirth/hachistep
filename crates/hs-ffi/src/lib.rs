//! C interface to hachistep for native frontends, declared in
//! `include/hachistep.h`. A walker handle owns the machine, the inputs queued
//! for it, its infrared link as bytes and an optional audio stream. Time is in
//! microseconds since the machine's power-on.
#![allow(clippy::missing_safety_doc)]
use hs_core::{
    Acceleration, Audio, Buttons, Conditions, Domain, Event, Images, Input, Machine, Output,
    Snapshot, Time, TimedInput,
};
use hs_ir::{Decoder, Encoder};
use hs_retail::{HourSteps, Ledger, Portable};
use std::{
    cell::RefCell,
    collections::VecDeque,
    ffi::c_char,
    ops::ControlFlow,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr, slice,
};

const OK: i32 = 0;
const ERROR: i32 = -1;
const NOT_AT_REST: i32 = -2;
const NOT_RETAIL: i32 = -3;
/// Audio kept for the frontend to take, in seconds.
const AUDIO_SECONDS: usize = 1;

thread_local! {
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

struct Failure(i32, String);
impl<E: std::fmt::Display> From<E> for Failure {
    fn from(error: E) -> Self {
        Self(ERROR, error.to_string())
    }
}
fn retail(error: hs_retail::Error) -> Failure {
    let code = match error {
        hs_retail::Error::Busy(_) => NOT_AT_REST,
        hs_retail::Error::Firmware => NOT_RETAIL,
        _ => ERROR,
    };
    Failure(code, error.to_string())
}
/// Run `f`, recording any failure or panic as this thread's last error.
fn guard(f: impl FnOnce() -> Result<(), Failure>) -> i32 {
    let (code, message) = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => return OK,
        Ok(Err(Failure(code, message))) => (code, message),
        Err(_) => (ERROR, "hachistep panicked".to_owned()),
    };
    LAST_ERROR.with(|last| *last.borrow_mut() = message);
    code
}
unsafe fn bytes<'a>(data: *const u8, len: usize) -> Result<&'a [u8], Failure> {
    if data.is_null() && len != 0 {
        return Err(Failure(ERROR, "null buffer".into()));
    }
    Ok(if len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(data, len) }
    })
}
unsafe fn handle<'a, T>(value: *mut T) -> Result<&'a mut T, Failure> {
    unsafe { value.as_mut() }.ok_or(Failure(ERROR, "null handle".into()))
}
unsafe fn store<T>(out: *mut T, value: T) -> Result<(), Failure> {
    if out.is_null() {
        return Err(Failure(ERROR, "null output".into()));
    }
    unsafe { out.write(value) };
    Ok(())
}

/// Bytes owned by hachistep; release them with `hs_bytes_free`.
#[repr(C)]
pub struct HsBytes {
    pub data: *mut u8,
    pub len: usize,
}
impl HsBytes {
    fn from(bytes: Vec<u8>) -> Self {
        let bytes = bytes.into_boxed_slice();
        let len = bytes.len();
        Self {
            data: Box::into_raw(bytes).cast(),
            len,
        }
    }
}

pub struct HsWalker {
    machine: Machine,
    pending: Vec<TimedInput>,
    decoder: Decoder,
    encoder: Encoder,
    bursts: VecDeque<Vec<u8>>,
    audio: Option<Audio>,
    samples: VecDeque<i16>,
    saved: bool,
}
impl HsWalker {
    fn new(machine: Machine) -> *mut Self {
        Box::into_raw(Box::new(Self {
            machine,
            pending: Vec::new(),
            decoder: Decoder::default(),
            encoder: Encoder::default(),
            bursts: VecDeque::new(),
            audio: None,
            samples: VecDeque::new(),
            saved: false,
        }))
    }
    fn queue(&mut self, at_us: u64, input: Input) {
        let at = Time::from_micros(at_us).max(self.machine.now());
        self.pending.push(TimedInput { at, input });
    }
    fn run(&mut self, end: Time) -> Result<(), Failure> {
        let mut sink = Sink {
            decoder: &mut self.decoder,
            bursts: &mut self.bursts,
            audio: self.audio.as_mut(),
            samples: &mut self.samples,
            saved: &mut self.saved,
            error: None,
        };
        while self.machine.now() < end {
            let now = self.machine.now();
            for input in &mut self.pending {
                input.at = input.at.max(now);
            }
            self.pending.sort_by_key(|i| i.at);
            let result = self.machine.run_until(end, &self.pending, &mut sink)?;
            self.pending.drain(..result.inputs_consumed);
            if let Some(error) = sink.error.take() {
                return Err(Failure(ERROR, error));
            }
        }
        let now = self.machine.now();
        if let Some(audio) = sink.audio {
            let samples = &mut *sink.samples;
            let cap = audio.sample_rate() as usize * AUDIO_SECONDS;
            audio.advance(now, &mut |chunk| keep(samples, chunk, cap))?;
        }
        if let Some(burst) = self.decoder.burst(now)? {
            self.bursts.push_back(burst);
        }
        Ok(())
    }
}
fn keep(samples: &mut VecDeque<i16>, chunk: &[i16], cap: usize) {
    samples.extend(chunk);
    let excess = samples.len().saturating_sub(cap);
    samples.drain(..excess);
}

struct Sink<'a> {
    decoder: &'a mut Decoder,
    bursts: &'a mut VecDeque<Vec<u8>>,
    audio: Option<&'a mut Audio>,
    samples: &'a mut VecDeque<i16>,
    saved: &'a mut bool,
    error: Option<String>,
}
impl Output for Sink<'_> {
    fn event(&mut self, event: Event) -> ControlFlow<()> {
        let result = match event {
            Event::Infrared { at, emitting } => match self.decoder.edge(at, emitting) {
                Ok(burst) => {
                    self.bursts.extend(burst);
                    Ok(())
                }
                Err(error) => Err(error.to_string()),
            },
            Event::NvCommit {
                domain: Domain::Eeprom,
                ..
            } => {
                *self.saved = true;
                Ok(())
            }
            _ => Ok(()),
        };
        let result = result.and_then(|()| match self.audio.as_deref_mut() {
            Some(audio) => {
                let cap = audio.sample_rate() as usize * AUDIO_SECONDS;
                let samples = &mut *self.samples;
                audio
                    .event(event, &mut |chunk| keep(samples, chunk, cap))
                    .map_err(|e| e.to_string())
            }
            None => Ok(()),
        });
        match result {
            Ok(()) => ControlFlow::Continue(()),
            Err(error) => {
                self.error = Some(error);
                ControlFlow::Break(())
            }
        }
    }
    fn exact_stops(&self) -> bool {
        false
    }
}

/// Copy this thread's last error message, NUL-terminated, and return its length.
#[no_mangle]
pub unsafe extern "C" fn hs_last_error(buf: *mut c_char, cap: usize) -> usize {
    LAST_ERROR.with(|last| {
        let last = last.borrow();
        if !buf.is_null() && cap != 0 {
            let n = last.len().min(cap - 1);
            unsafe {
                ptr::copy_nonoverlapping(last.as_ptr().cast(), buf, n);
                *buf.add(n) = 0;
            }
        }
        last.len()
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_bytes_free(bytes: HsBytes) {
    if !bytes.data.is_null() {
        drop(unsafe { Box::from_raw(ptr::slice_from_raw_parts_mut(bytes.data, bytes.len)) });
    }
}

#[no_mangle]
pub unsafe extern "C" fn hs_walker_new(
    firmware: *const u8,
    firmware_len: usize,
    eeprom: *const u8,
    eeprom_len: usize,
    out: *mut *mut HsWalker,
) -> i32 {
    guard(|| {
        let images = Images::new(unsafe { bytes(firmware, firmware_len)? }, unsafe {
            bytes(eeprom, eeprom_len)?
        })?;
        unsafe { store(out, HsWalker::new(Machine::new(&images)?)) }
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_walker_resume(
    snapshot: *const u8,
    len: usize,
    out: *mut *mut HsWalker,
) -> i32 {
    guard(|| {
        let snapshot = Snapshot::decode(unsafe { bytes(snapshot, len)? })?;
        unsafe { store(out, HsWalker::new(Machine::from_snapshot(&snapshot))) }
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_walker_carry(
    firmware: *const u8,
    firmware_len: usize,
    portable: *const u8,
    portable_len: usize,
    out: *mut *mut HsWalker,
) -> i32 {
    guard(|| {
        let portable =
            Portable::decode(unsafe { bytes(portable, portable_len)? }).map_err(retail)?;
        let firmware = unsafe { bytes(firmware, firmware_len)? };
        let machine = portable
            .restore(firmware, Conditions::default(), &mut ())
            .map_err(retail)?;
        unsafe { store(out, HsWalker::new(machine)) }
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_walker_free(walker: *mut HsWalker) {
    if !walker.is_null() {
        drop(unsafe { Box::from_raw(walker) });
    }
}

#[no_mangle]
pub unsafe extern "C" fn hs_now_us(walker: *const HsWalker) -> u64 {
    unsafe { walker.as_ref() }.map_or(0, |w| w.machine.now().as_micros() as u64)
}

#[no_mangle]
pub unsafe extern "C" fn hs_buttons(walker: *mut HsWalker, at_us: u64, mask: u8) -> i32 {
    guard(|| {
        let buttons = Buttons {
            left: mask & 1 != 0,
            center: mask & 2 != 0,
            right: mask & 4 != 0,
        };
        unsafe { handle(walker)? }.queue(at_us, Input::Buttons(buttons));
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_acceleration(
    walker: *mut HsWalker,
    at_us: u64,
    x: i32,
    y: i32,
    z: i32,
) -> i32 {
    guard(|| {
        unsafe { handle(walker)? }.queue(at_us, Input::Acceleration(Acceleration { x, y, z }));
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_run_until(walker: *mut HsWalker, end_us: u64) -> i32 {
    guard(|| unsafe { handle(walker)? }.run(Time::from_micros(end_us)))
}

#[no_mangle]
pub unsafe extern "C" fn hs_display(walker: *const HsWalker, pixels: *mut u8) -> i32 {
    guard(|| {
        let walker = unsafe { walker.as_ref() }.ok_or(Failure(ERROR, "null handle".into()))?;
        if pixels.is_null() {
            return Err(Failure(ERROR, "null output".into()));
        }
        let pixels = unsafe { &mut *pixels.cast::<[u8; 6144]>() };
        walker.machine.display(pixels);
        Ok(())
    })
}

/// The LCD's electronic-volume setting, 0..63, which the panel's darkness follows.
#[no_mangle]
pub unsafe extern "C" fn hs_display_contrast(walker: *const HsWalker) -> u8 {
    unsafe { walker.as_ref() }.map_or(0, |w| w.machine.display_contrast())
}

#[no_mangle]
pub unsafe extern "C" fn hs_display_on(walker: *const HsWalker) -> bool {
    unsafe { walker.as_ref() }.is_some_and(|w| w.machine.display_enabled())
}

#[no_mangle]
pub unsafe extern "C" fn hs_audio_start(walker: *mut HsWalker, sample_rate: u32) -> i32 {
    guard(|| {
        let walker = unsafe { handle(walker)? };
        walker.audio = Some(walker.machine.audio(sample_rate)?);
        walker.samples.clear();
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_audio_take(
    walker: *mut HsWalker,
    samples: *mut i16,
    cap: usize,
) -> usize {
    let Some(walker) = (unsafe { walker.as_mut() }) else {
        return 0;
    };
    if samples.is_null() {
        return 0;
    }
    let n = walker.samples.len().min(cap);
    for (i, sample) in walker.samples.drain(..n).enumerate() {
        unsafe { *samples.add(i) = sample };
    }
    n
}

#[no_mangle]
pub unsafe extern "C" fn hs_saved(walker: *mut HsWalker) -> bool {
    unsafe { walker.as_mut() }.is_some_and(|w| std::mem::take(&mut w.saved))
}

#[no_mangle]
pub unsafe extern "C" fn hs_ir_receive(walker: *mut HsWalker, data: *const u8, len: usize) -> i32 {
    guard(|| {
        let walker = unsafe { handle(walker)? };
        let at = walker.machine.now();
        walker
            .encoder
            .bytes(at, unsafe { bytes(data, len)? }, &mut walker.pending)?;
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_ir_send(walker: *mut HsWalker, buf: *mut u8, cap: usize) -> usize {
    let Some(walker) = (unsafe { walker.as_mut() }) else {
        return 0;
    };
    let Some(len) = walker.bursts.front().map(Vec::len) else {
        return 0;
    };
    if len <= cap && !buf.is_null() {
        let burst = walker.bursts.pop_front().expect("front exists");
        unsafe { ptr::copy_nonoverlapping(burst.as_ptr(), buf, len) };
    }
    len
}

#[no_mangle]
pub unsafe extern "C" fn hs_snapshot(walker: *const HsWalker, out: *mut HsBytes) -> i32 {
    guard(|| {
        let walker = unsafe { walker.as_ref() }.ok_or(Failure(ERROR, "null handle".into()))?;
        unsafe { store(out, HsBytes::from(walker.machine.snapshot().encode()?)) }
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_eeprom(walker: *const HsWalker, out: *mut HsBytes) -> i32 {
    guard(|| {
        let walker = unsafe { walker.as_ref() }.ok_or(Failure(ERROR, "null handle".into()))?;
        let mut eeprom = vec![0; Domain::Eeprom.size()];
        walker.machine.read(Domain::Eeprom, 0, &mut eeprom)?;
        unsafe { store(out, HsBytes::from(eeprom)) }
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_portable(walker: *const HsWalker, out: *mut HsBytes) -> i32 {
    guard(|| {
        let walker = unsafe { walker.as_ref() }.ok_or(Failure(ERROR, "null handle".into()))?;
        let portable = Portable::capture(&walker.machine).map_err(retail)?;
        unsafe { store(out, HsBytes::from(portable.encode())) }
    })
}

#[repr(C)]
pub struct HsWalk {
    pub clock: u32,
    pub total_steps: u32,
    pub today_steps: u32,
    pub hour_steps: u32,
    pub watts: u32,
    pub days: u32,
    pub elapsed_hours: u32,
    pub history: [u32; 7],
    pub registered: bool,
    pub has_pokemon: bool,
}

#[no_mangle]
pub unsafe extern "C" fn hs_walk(walker: *const HsWalker, out: *mut HsWalk) -> i32 {
    guard(|| {
        let walker = unsafe { walker.as_ref() }.ok_or(Failure(ERROR, "null handle".into()))?;
        let w = hs_retail::walk(&walker.machine).map_err(retail)?;
        let walk = HsWalk {
            clock: w.clock,
            total_steps: w.total_steps,
            today_steps: w.today_steps,
            hour_steps: w.hour_steps.into(),
            watts: w.watts.into(),
            days: w.days.into(),
            elapsed_hours: w.elapsed_hours,
            history: w.history,
            registered: w.registered,
            has_pokemon: w.has_pokemon,
        };
        unsafe { store(out, walk) }
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_settle(walker: *mut HsWalker, limit_ms: u32) -> i32 {
    guard(|| {
        let walker = unsafe { handle(walker)? };
        let step = hs_core::Duration::from_millis(100);
        let end = walker
            .machine
            .now()
            .checked_add(hs_core::Duration::from_millis(limit_ms.into()));
        let end = end.ok_or(Failure(ERROR, "limit too far".into()))?;
        loop {
            match hs_retail::at_rest(&walker.machine) {
                Ok(()) => return Ok(()),
                Err(error @ hs_retail::Error::Busy(_)) if walker.machine.now() >= end => {
                    return Err(retail(error))
                }
                Err(hs_retail::Error::Busy(_)) => {
                    let next = walker
                        .machine
                        .now()
                        .checked_add(step)
                        .unwrap_or(end)
                        .min(end);
                    walker.run(next)?;
                }
                Err(error) => return Err(retail(error)),
            }
        }
    })
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HsHourSteps {
    pub hour: u32,
    pub steps: u32,
}
#[repr(C)]
pub struct HsCatchUp {
    pub hours: u32,
    pub days: u32,
    pub steps: u32,
}

#[no_mangle]
pub unsafe extern "C" fn hs_catch_up(
    walker: *mut HsWalker,
    clock: u32,
    counted: *const HsHourSteps,
    count: usize,
    ledger: *mut Ledger,
    out: *mut HsCatchUp,
) -> i32 {
    guard(|| {
        let walker = unsafe { handle(walker)? };
        let ledger = unsafe { handle(ledger)? };
        let counted: Vec<HourSteps> = if count == 0 {
            Vec::new()
        } else if counted.is_null() {
            return Err(Failure(ERROR, "null buffer".into()));
        } else {
            unsafe { slice::from_raw_parts(counted, count) }
                .iter()
                .map(|c| HourSteps {
                    hour: c.hour,
                    steps: c.steps,
                })
                .collect()
        };
        let r =
            hs_retail::catch_up(&mut walker.machine, clock, &counted, ledger).map_err(retail)?;
        if !out.is_null() {
            unsafe {
                out.write(HsCatchUp {
                    hours: r.hours,
                    days: r.days,
                    steps: r.steps,
                })
            };
        }
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_ledger_new() -> *mut Ledger {
    Box::into_raw(Box::default())
}

#[no_mangle]
pub unsafe extern "C" fn hs_ledger_decode(
    data: *const u8,
    len: usize,
    out: *mut *mut Ledger,
) -> i32 {
    guard(|| {
        let ledger = Ledger::decode(unsafe { bytes(data, len)? }).map_err(retail)?;
        unsafe { store(out, Box::into_raw(Box::new(ledger))) }
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_ledger_encode(ledger: *const Ledger, out: *mut HsBytes) -> i32 {
    guard(|| {
        let ledger = unsafe { ledger.as_ref() }.ok_or(Failure(ERROR, "null handle".into()))?;
        unsafe { store(out, HsBytes::from(ledger.encode())) }
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_ledger_observe(ledger: *mut Ledger, walker: *const HsWalker) -> i32 {
    guard(|| {
        let walker = unsafe { walker.as_ref() }.ok_or(Failure(ERROR, "null handle".into()))?;
        unsafe { handle(ledger)? }
            .observe(&walker.machine)
            .map_err(retail)
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_ledger_free(ledger: *mut Ledger) {
    if !ledger.is_null() {
        drop(unsafe { Box::from_raw(ledger) });
    }
}
