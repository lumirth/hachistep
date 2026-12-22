//! C interface to hachistep for native frontends, declared in
//! `include/hachistep.h`. Each function mirrors one in hs-core, hs-ir or
//! hs-retail; the frontend owns its inputs, events, audio and links.
#![allow(clippy::missing_safety_doc)]
use hs_core::{
    Acceleration, Audio, Buttons, Calendar, Domain, Duration, Error, Event, Images, Input, Machine,
    Output, Piezo, RunResult, SaveOptions, SaveStateInfo, StateFile, StopReason, Time, TimedInput,
    WallClock,
};
use hs_ir::{Decoder, Encoder};
use hs_retail::{HourSteps, LiveButtons};
use std::{
    cell::RefCell,
    ffi::{c_char, c_void},
    ops::ControlFlow,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr, slice,
};

const OK: i32 = 0;
const ERROR: i32 = -1;
const BUSY: i32 = -2;
const NOT_RETAIL: i32 = -3;
const CORRUPT: i32 = -4;
const UNSUPPORTED: i32 = -5;

thread_local! {
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

struct Failure(i32, String);
impl<E: std::fmt::Display> From<E> for Failure {
    fn from(error: E) -> Self {
        Self(ERROR, error.to_string())
    }
}
fn core(error: Error) -> Failure {
    let code = match error {
        Error::Busy(_) => BUSY,
        Error::Corrupt(_) => CORRUPT,
        Error::UnsupportedState(_) => UNSUPPORTED,
        _ => ERROR,
    };
    Failure(code, error.to_string())
}
fn retail(error: hs_retail::Error) -> Failure {
    let code = match error {
        hs_retail::Error::Busy(_) => BUSY,
        hs_retail::Error::Firmware => NOT_RETAIL,
        _ => ERROR,
    };
    Failure(code, error.to_string())
}
fn fail(message: &str) -> Failure {
    Failure(ERROR, message.into())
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
    match (data.is_null(), len) {
        (_, 0) => Ok(&[]),
        (true, _) => Err(fail("null buffer")),
        (false, _) => Ok(unsafe { slice::from_raw_parts(data, len) }),
    }
}
unsafe fn bytes_mut<'a>(data: *mut u8, len: usize) -> Result<&'a mut [u8], Failure> {
    match (data.is_null(), len) {
        (_, 0) => Ok(&mut []),
        (true, _) => Err(fail("null buffer")),
        (false, _) => Ok(unsafe { slice::from_raw_parts_mut(data, len) }),
    }
}
unsafe fn handle<'a, T>(value: *mut T) -> Result<&'a mut T, Failure> {
    unsafe { value.as_mut() }.ok_or(fail("null handle"))
}
unsafe fn shared<'a, T>(value: *const T) -> Result<&'a T, Failure> {
    unsafe { value.as_ref() }.ok_or(fail("null handle"))
}
unsafe fn store<T>(out: *mut T, value: T) -> Result<(), Failure> {
    if out.is_null() {
        return Err(fail("null output"));
    }
    unsafe { out.write(value) };
    Ok(())
}
fn new_handle<T>(value: T, out: *mut *mut T) -> Result<(), Failure> {
    if out.is_null() {
        return Err(fail("null output"));
    }
    unsafe { out.write(Box::into_raw(Box::new(value))) };
    Ok(())
}

/// Nanoseconds to the first instant at or after them, so `ns(time(x)) == x`.
fn time(ns: u64) -> Time {
    Time::from_raw((u128::from(ns) << 64).div_ceil(1_000_000_000))
}
fn ns(time: Time) -> u64 {
    u64::try_from(time.raw().saturating_mul(1_000_000_000) >> 64).unwrap_or(u64::MAX)
}

/// Bytes owned by hachistep; release them with `hs_bytes_free`.
#[repr(C)]
pub struct HsBytes {
    pub data: *mut u8,
    pub len: usize,
}
impl HsBytes {
    const EMPTY: Self = Self {
        data: ptr::null_mut(),
        len: 0,
    };
    fn from(bytes: Vec<u8>) -> Self {
        let bytes = bytes.into_boxed_slice();
        let len = bytes.len();
        Self {
            data: Box::into_raw(bytes).cast(),
            len,
        }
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

// Machines.

#[derive(Clone)]
pub struct HsMachine(Machine, LiveButtons);

#[no_mangle]
pub unsafe extern "C" fn hs_machine_new(
    firmware: *const u8,
    firmware_len: usize,
    eeprom: *const u8,
    eeprom_len: usize,
    out: *mut *mut HsMachine,
) -> i32 {
    guard(|| {
        let firmware = unsafe { bytes(firmware, firmware_len)? };
        let images = Images::new(firmware, unsafe { bytes(eeprom, eeprom_len)? })?;
        new_handle(
            HsMachine(Machine::new(&images)?, LiveButtons::default()),
            out,
        )
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_machine_load(
    state: *const u8,
    len: usize,
    firmware: *const u8,
    firmware_len: usize,
    out: *mut *mut HsMachine,
) -> i32 {
    guard(|| {
        let state = unsafe { bytes(state, len)? };
        let firmware = match firmware.is_null() {
            true => None,
            false => Some(unsafe { bytes(firmware, firmware_len)? }),
        };
        new_handle(
            HsMachine(
                Machine::from_save_state(state, firmware).map_err(core)?,
                LiveButtons::default(),
            ),
            out,
        )
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_machine_clone(
    machine: *const HsMachine,
    out: *mut *mut HsMachine,
) -> i32 {
    guard(|| {
        let machine = unsafe { shared(machine)? };
        new_handle(machine.clone(), out)
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_machine_free(machine: *mut HsMachine) {
    if !machine.is_null() {
        drop(unsafe { Box::from_raw(machine) });
    }
}

#[no_mangle]
pub unsafe extern "C" fn hs_now_ns(machine: *const HsMachine) -> u64 {
    unsafe { machine.as_ref() }.map_or(0, |m| ns(m.0.now()))
}

// Running.

const INPUT_POWER: u32 = 0;
const INPUT_BUTTONS: u32 = 1;
const INPUT_ACCELERATION: u32 = 2;
const INPUT_SUPPLY: u32 = 3;
const INPUT_TEMPERATURE: u32 = 4;
const INPUT_INFRARED: u32 = 5;
const INPUT_RESET: u32 = 6;
const INPUT_NMI: u32 = 7;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HsInput {
    pub at_ns: u64,
    pub kind: u32,
    pub value: [i32; 3],
}
fn input(i: &HsInput) -> Result<TimedInput, Failure> {
    let [a, b, c] = i.value;
    let input = match i.kind {
        INPUT_POWER => Input::Power(a != 0),
        INPUT_BUTTONS => Input::Buttons(Buttons {
            left: a & 1 != 0,
            center: a & 2 != 0,
            right: a & 4 != 0,
        }),
        INPUT_ACCELERATION => Input::Acceleration(Acceleration { x: a, y: b, z: c }),
        INPUT_SUPPLY => {
            Input::SupplyMillivolts(u16::try_from(a).map_err(|_| fail("supply out of range"))?)
        }
        INPUT_TEMPERATURE => Input::TemperatureMillicelsius(a),
        INPUT_INFRARED => Input::InfraredLevel(a != 0),
        INPUT_RESET => Input::ResetPin(a != 0),
        INPUT_NMI => Input::NmiPin(a != 0),
        _ => return Err(fail("unknown input kind")),
    };
    Ok(TimedInput {
        at: time(i.at_ns),
        input,
    })
}
unsafe fn inputs(data: *const HsInput, count: usize) -> Result<Vec<TimedInput>, Failure> {
    match (data.is_null(), count) {
        (_, 0) => Ok(Vec::new()),
        (true, _) => Err(fail("null inputs")),
        (false, _) => unsafe { slice::from_raw_parts(data, count) }
            .iter()
            .map(input)
            .collect(),
    }
}

const EVENT_POWER: u32 = 0;
const EVENT_LCD_WRITE: u32 = 1;
const EVENT_LCD_CONTROL: u32 = 2;
const EVENT_BUZZER: u32 = 3;
const EVENT_INFRARED: u32 = 4;
const EVENT_NV_BYTE: u32 = 5;
const EVENT_NV_COMMIT: u32 = 6;
const EVENT_NV_INTERRUPTED: u32 = 7;
const EVENT_RESET: u32 = 8;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HsEvent {
    pub at_ns: u64,
    pub kind: u32,
    pub value: [u32; 3],
}
fn domain_index(domain: Domain) -> u32 {
    Domain::ALL
        .iter()
        .position(|&d| d == domain)
        .expect("listed") as u32
}
fn domain(index: u32) -> Result<Domain, Failure> {
    Domain::ALL
        .get(index as usize)
        .copied()
        .ok_or(fail("unknown domain"))
}
fn event(event: &Event) -> Option<HsEvent> {
    let (at, kind, value) = match *event {
        Event::Power { at, on } => (at, EVENT_POWER, [u32::from(on), 0, 0]),
        Event::LcdWrite {
            at,
            page,
            column_byte,
            value,
        } => (
            at,
            EVENT_LCD_WRITE,
            [page.into(), column_byte.into(), value.into()],
        ),
        Event::LcdControl {
            at,
            command,
            parameter,
        } => (
            at,
            EVENT_LCD_CONTROL,
            [
                command.into(),
                parameter.unwrap_or(0).into(),
                u32::from(parameter.is_some()),
            ],
        ),
        Event::Buzzer { at, drive } => (at, EVENT_BUZZER, [drive as u32, 0, 0]),
        Event::Infrared { at, emitting } => (at, EVENT_INFRARED, [u32::from(emitting), 0, 0]),
        Event::NvByte {
            at,
            domain,
            offset,
            value,
        } => (
            at,
            EVENT_NV_BYTE,
            [domain_index(domain), offset.into(), value.into()],
        ),
        Event::NvCommit {
            at,
            domain,
            offset,
            length,
        } => (
            at,
            EVENT_NV_COMMIT,
            [domain_index(domain), offset.into(), length.into()],
        ),
        Event::NvInterrupted {
            at,
            domain,
            offset,
            length,
        } => (
            at,
            EVENT_NV_INTERRUPTED,
            [domain_index(domain), offset.into(), length.into()],
        ),
        Event::Reset { at, watchdog } => (at, EVENT_RESET, [u32::from(watchdog), 0, 0]),
        // Only `Event::Bus` reaches here: it exists when another crate in the
        // build enables hs-core's `trace` feature, so it can't be named here.
        #[allow(unreachable_patterns)]
        _ => return None,
    };
    Some(HsEvent {
        at_ns: ns(at),
        kind,
        value,
    })
}

/// Receives each event; with `HS_RUN_STOPS`, nonzero ends the run after
/// the event's instant.
pub type HsEventFn =
    Option<unsafe extern "C" fn(context: *mut c_void, event: *const HsEvent) -> i32>;
const RUN_STOPS: u32 = 1;
const RUN_LIVE_BUTTONS: u32 = 2;

struct Callback {
    f: HsEventFn,
    context: *mut c_void,
    stops: bool,
}
impl Callback {
    fn new(f: HsEventFn, context: *mut c_void, flags: u32) -> Self {
        Self {
            f,
            context,
            stops: flags & RUN_STOPS != 0,
        }
    }
}
impl Output for Callback {
    fn event(&mut self, e: Event) -> ControlFlow<()> {
        let (Some(f), Some(e)) = (self.f, event(&e)) else {
            return ControlFlow::Continue(());
        };
        if unsafe { f(self.context, &e) } != 0 && self.stops {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }
    fn exact_stops(&self) -> bool {
        self.stops
    }
}

#[repr(C)]
pub struct HsRunResult {
    pub now_ns: u64,
    pub inputs_consumed: usize,
    pub stopped: bool,
}
fn run_result(r: RunResult) -> HsRunResult {
    HsRunResult {
        now_ns: ns(r.now),
        inputs_consumed: r.inputs_consumed,
        stopped: r.reason == StopReason::Output,
    }
}

#[no_mangle]
pub unsafe extern "C" fn hs_run_until(
    machine: *mut HsMachine,
    end_ns: u64,
    input: *const HsInput,
    count: usize,
    on_event: HsEventFn,
    context: *mut c_void,
    flags: u32,
    out: *mut HsRunResult,
) -> i32 {
    guard(|| {
        let machine = unsafe { handle(machine)? };
        let inputs = unsafe { inputs(input, count)? };
        let mut callback = Callback::new(on_event, context, flags);
        let end = time(end_ns);
        let result = if flags & RUN_LIVE_BUTTONS != 0 {
            machine
                .1
                .run_until(&mut machine.0, end, &inputs, &mut callback)
        } else {
            machine.1 = LiveButtons::default();
            machine.0.run_until(end, &inputs, &mut callback)
        }
        .map_err(core)?;
        if !out.is_null() {
            unsafe { out.write(run_result(result)) };
        }
        Ok(())
    })
}

// Save states.

#[repr(C)]
pub struct HsSaveOptions {
    pub flash: bool,
    pub has_wall: bool,
    pub unix_millis: i64,
    pub utc_offset_minutes: i16,
}
unsafe fn options(options: *const HsSaveOptions) -> SaveOptions {
    match unsafe { options.as_ref() } {
        None => SaveOptions::default(),
        Some(o) => SaveOptions {
            flash: o.flash,
            wall: o.has_wall.then_some(WallClock {
                unix_millis: o.unix_millis,
                utc_offset_minutes: o.utc_offset_minutes,
            }),
        },
    }
}

#[no_mangle]
pub unsafe extern "C" fn hs_save_state(
    machine: *const HsMachine,
    save: *const HsSaveOptions,
    out: *mut HsBytes,
) -> i32 {
    guard(|| {
        let machine = unsafe { shared(machine)? };
        let state = machine
            .0
            .save_state(&unsafe { options(save) })
            .map_err(core)?;
        unsafe { store(out, HsBytes::from(state)) }
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_capture(
    machine: *mut HsMachine,
    input: *const HsInput,
    count: usize,
    on_event: HsEventFn,
    context: *mut c_void,
    flags: u32,
    save: *const HsSaveOptions,
    result: *mut HsRunResult,
    out: *mut HsBytes,
) -> i32 {
    guard(|| {
        let machine = unsafe { handle(machine)? };
        let inputs = unsafe { inputs(input, count)? };
        let mut callback = Callback::new(on_event, context, flags);
        let save = unsafe { options(save) };
        let captured = machine.0.capture(&inputs, &mut callback, &save);
        if !result.is_null() {
            let now = machine.0.now();
            let run = match &captured {
                Ok((run, _)) => *run,
                Err(_) => RunResult {
                    now,
                    inputs_consumed: inputs.partition_point(|i| i.at < now),
                    reason: StopReason::Horizon,
                },
            };
            unsafe { result.write(run_result(run)) };
        }
        let (_, state) = captured.map_err(core)?;
        unsafe { store(out, HsBytes::from(state)) }
    })
}

#[repr(C)]
pub struct HsSaveStateInfo {
    pub firmware_sha256: [u8; 32],
    pub flash: bool,
    pub has_wall: bool,
    pub unix_millis: i64,
    pub utc_offset_minutes: i16,
}

#[no_mangle]
pub unsafe extern "C" fn hs_save_state_inspect(
    state: *const u8,
    len: usize,
    out: *mut HsSaveStateInfo,
) -> i32 {
    guard(|| {
        let info = SaveStateInfo::inspect(unsafe { bytes(state, len)? }).map_err(core)?;
        let info = HsSaveStateInfo {
            firmware_sha256: info.firmware_sha256,
            flash: info.flash,
            has_wall: info.wall.is_some(),
            unix_millis: info.wall.map_or(0, |w| w.unix_millis),
            utc_offset_minutes: info.wall.map_or(0, |w| w.utc_offset_minutes),
        };
        unsafe { store(out, info) }
    })
}

/// A tag for an application's own chunk: device state isn't editable here.
unsafe fn tag(tag: *const u8) -> Result<[u8; 4], Failure> {
    let tag: [u8; 4] = unsafe { bytes(tag, 4)? }.try_into().expect("sized");
    if tag.iter().all(u8::is_ascii_lowercase) {
        Ok(tag)
    } else {
        Err(fail("an application's chunk has four lowercase letters"))
    }
}

#[no_mangle]
pub unsafe extern "C" fn hs_state_chunk(
    state: *const u8,
    len: usize,
    name: *const u8,
    out: *mut HsBytes,
) -> i32 {
    guard(|| {
        let file = StateFile::parse(unsafe { bytes(state, len)? }).map_err(core)?;
        let payload = file.get(&unsafe { tag(name)? }).unwrap_or_default();
        unsafe { store(out, HsBytes::from(payload.to_vec())) }
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_state_with_chunk(
    state: *const u8,
    len: usize,
    name: *const u8,
    payload: *const u8,
    payload_len: usize,
    out: *mut HsBytes,
) -> i32 {
    guard(|| {
        let file = StateFile::parse(unsafe { bytes(state, len)? }).map_err(core)?;
        let payload = unsafe { bytes(payload, payload_len)? };
        let state = file.with(&[(unsafe { tag(name)? }, payload)]);
        unsafe { store(out, HsBytes::from(state)) }
    })
}

// The device.

#[no_mangle]
pub unsafe extern "C" fn hs_read(
    machine: *const HsMachine,
    domain_index: u32,
    offset: usize,
    buf: *mut u8,
    len: usize,
) -> i32 {
    guard(|| {
        let machine = unsafe { shared(machine)? };
        let buf = unsafe { bytes_mut(buf, len)? };
        machine.0.read(domain(domain_index)?, offset, buf)?;
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_edit(
    machine: *mut HsMachine,
    domain_index: u32,
    offset: usize,
    data: *const u8,
    len: usize,
) -> i32 {
    guard(|| {
        let machine = unsafe { handle(machine)? };
        let data = unsafe { bytes(data, len)? };
        machine.0.edit(domain(domain_index)?, offset, data)?;
        Ok(())
    })
}

#[repr(C)]
pub struct HsInputs {
    pub power: bool,
    pub buttons: u8,
    pub acceleration: [i32; 3],
    pub supply_millivolts: u16,
    pub temperature_millicelsius: i32,
    pub infrared: bool,
}

#[no_mangle]
pub unsafe extern "C" fn hs_inputs(machine: *const HsMachine, out: *mut HsInputs) -> i32 {
    guard(|| {
        let i = unsafe { shared(machine)? }.0.inputs();
        let b = i.buttons;
        let inputs = HsInputs {
            power: i.power,
            buttons: u8::from(b.left) | u8::from(b.center) << 1 | u8::from(b.right) << 2,
            acceleration: [i.acceleration.x, i.acceleration.y, i.acceleration.z],
            supply_millivolts: i.supply_millivolts,
            temperature_millicelsius: i.temperature_millicelsius,
            infrared: i.infrared,
        };
        unsafe { store(out, inputs) }
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_display(machine: *const HsMachine, pixels: *mut u8) -> i32 {
    guard(|| {
        let machine = unsafe { shared(machine)? };
        if pixels.is_null() {
            return Err(fail("null output"));
        }
        machine
            .0
            .display(unsafe { &mut *pixels.cast::<[u8; 6144]>() });
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_display_on(machine: *const HsMachine) -> bool {
    unsafe { machine.as_ref() }.is_some_and(|m| m.0.display_enabled())
}

#[no_mangle]
pub unsafe extern "C" fn hs_display_contrast(machine: *const HsMachine) -> u8 {
    unsafe { machine.as_ref() }.map_or(0, |m| m.0.display_contrast())
}

#[repr(C)]
pub struct HsCalendar {
    pub seconds: u8,
    pub minutes: u8,
    pub hours: u8,
    pub day_of_week: u8,
    pub pm: bool,
    pub since_second_ns: u64,
}

#[no_mangle]
pub unsafe extern "C" fn hs_rtc(machine: *const HsMachine, out: *mut HsCalendar) -> i32 {
    guard(|| {
        let (c, since) = unsafe { shared(machine)? }.0.rtc();
        let calendar = HsCalendar {
            seconds: c.seconds,
            minutes: c.minutes,
            hours: c.hours,
            day_of_week: c.day_of_week,
            pm: c.pm,
            since_second_ns: ns(Time::from_raw(since.raw())),
        };
        unsafe { store(out, calendar) }
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_set_rtc(machine: *mut HsMachine, calendar: *const HsCalendar) -> i32 {
    guard(|| {
        let machine = unsafe { handle(machine)? };
        let c = unsafe { shared(calendar)? };
        let calendar = Calendar {
            seconds: c.seconds,
            minutes: c.minutes,
            hours: c.hours,
            day_of_week: c.day_of_week,
            pm: c.pm,
        };
        let since = Duration::from_raw(time(c.since_second_ns).raw());
        machine.0.set_rtc(calendar, since)?;
        Ok(())
    })
}

// Audio.

pub struct HsAudio(Audio);
/// Receives rendered samples.
pub type HsSamplesFn =
    Option<unsafe extern "C" fn(context: *mut c_void, samples: *const i16, count: usize)>;
fn samples(f: HsSamplesFn, context: *mut c_void) -> impl FnMut(&[i16]) {
    move |chunk: &[i16]| {
        if let Some(f) = f {
            unsafe { f(context, chunk.as_ptr(), chunk.len()) };
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn hs_audio_new(
    machine: *const HsMachine,
    sample_rate: u32,
    out: *mut *mut HsAudio,
) -> i32 {
    guard(|| {
        let audio = unsafe { shared(machine)? }.0.audio(sample_rate)?;
        new_handle(HsAudio(audio), out)
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_audio_event(
    audio: *mut HsAudio,
    event: *const HsEvent,
    on_samples: HsSamplesFn,
    context: *mut c_void,
) -> i32 {
    guard(|| {
        let audio = unsafe { handle(audio)? };
        let e = unsafe { shared(event)? };
        if e.kind != EVENT_BUZZER {
            return Ok(());
        }
        let drive = match e.value[0] {
            0 => Piezo::Negative,
            1 => Piezo::Neutral,
            2 => Piezo::Positive,
            _ => return Err(fail("unknown buzzer drive")),
        };
        let at = time(e.at_ns);
        audio.0.event(
            Event::Buzzer { at, drive },
            &mut samples(on_samples, context),
        )?;
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_audio_advance(
    audio: *mut HsAudio,
    end_ns: u64,
    on_samples: HsSamplesFn,
    context: *mut c_void,
) -> i32 {
    guard(|| {
        let audio = unsafe { handle(audio)? };
        audio
            .0
            .advance(time(end_ns), &mut samples(on_samples, context))?;
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_audio_free(audio: *mut HsAudio) {
    if !audio.is_null() {
        drop(unsafe { Box::from_raw(audio) });
    }
}

// Infrared as bytes.

pub struct HsIrDecoder(Decoder);
pub struct HsIrEncoder(Encoder);

#[no_mangle]
pub unsafe extern "C" fn hs_ir_decoder_new(out: *mut *mut HsIrDecoder) -> i32 {
    guard(|| new_handle(HsIrDecoder(Decoder::default()), out))
}

#[no_mangle]
pub unsafe extern "C" fn hs_ir_decoder_edge(
    decoder: *mut HsIrDecoder,
    at_ns: u64,
    emitting: bool,
    burst: *mut HsBytes,
) -> i32 {
    guard(|| {
        let decoder = unsafe { handle(decoder)? };
        let done = decoder.0.edge(time(at_ns), emitting)?;
        unsafe { store(burst, done.map_or(HsBytes::EMPTY, HsBytes::from)) }
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_ir_decoder_burst(
    decoder: *mut HsIrDecoder,
    now_ns: u64,
    burst: *mut HsBytes,
) -> i32 {
    guard(|| {
        let decoder = unsafe { handle(decoder)? };
        let done = decoder.0.burst(time(now_ns))?;
        unsafe { store(burst, done.map_or(HsBytes::EMPTY, HsBytes::from)) }
    })
}

/// Whether a byte or burst is still arriving; false for a null decoder.
#[no_mangle]
pub unsafe extern "C" fn hs_ir_decoder_busy(decoder: *const HsIrDecoder) -> bool {
    unsafe { decoder.as_ref() }.is_some_and(|d| d.0.busy())
}

#[no_mangle]
pub unsafe extern "C" fn hs_ir_decoder_free(decoder: *mut HsIrDecoder) {
    if !decoder.is_null() {
        drop(unsafe { Box::from_raw(decoder) });
    }
}

#[no_mangle]
pub unsafe extern "C" fn hs_ir_encoder_new(out: *mut *mut HsIrEncoder) -> i32 {
    guard(|| new_handle(HsIrEncoder(Encoder::default()), out))
}

#[no_mangle]
pub unsafe extern "C" fn hs_ir_encoder_bytes(
    encoder: *mut HsIrEncoder,
    at_ns: u64,
    data: *const u8,
    len: usize,
    inputs: *mut HsInput,
    cap: usize,
    count: *mut usize,
) -> i32 {
    guard(|| {
        let encoder = unsafe { handle(encoder)? };
        let data = unsafe { bytes(data, len)? };
        let needed = data
            .len()
            .checked_mul(18)
            .ok_or_else(|| fail("too many bytes"))?;
        if cap < needed || (inputs.is_null() && !data.is_empty()) {
            return Err(fail("inputs need room for 18 per byte"));
        }
        let mut pulses = Vec::with_capacity(needed);
        encoder.0.bytes(time(at_ns), data, &mut pulses)?;
        for (i, pulse) in pulses.iter().enumerate() {
            let Input::InfraredLevel(light) = pulse.input else {
                unreachable!("the encoder makes light levels");
            };
            let input = HsInput {
                at_ns: ns(pulse.at),
                kind: INPUT_INFRARED,
                value: [i32::from(light), 0, 0],
            };
            unsafe { inputs.add(i).write(input) };
        }
        unsafe { store(count, pulses.len()) }
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_ir_encoder_hold(encoder: *mut HsIrEncoder, at_ns: u64) {
    if let Some(encoder) = unsafe { encoder.as_mut() } {
        encoder.0.hold(time(at_ns));
    }
}

#[no_mangle]
pub unsafe extern "C" fn hs_ir_encoder_free(encoder: *mut HsIrEncoder) {
    if !encoder.is_null() {
        drop(unsafe { Box::from_raw(encoder) });
    }
}

// The retail walker.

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
pub unsafe extern "C" fn hs_walk(machine: *const HsMachine, out: *mut HsWalk) -> i32 {
    guard(|| {
        let w = hs_retail::walk(&unsafe { shared(machine)? }.0).map_err(retail)?;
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
pub unsafe extern "C" fn hs_at_rest(machine: *const HsMachine) -> i32 {
    guard(|| hs_retail::at_rest(&unsafe { shared(machine)? }.0).map_err(retail))
}

#[no_mangle]
pub unsafe extern "C" fn hs_run_to_rest(machine: *mut HsMachine, end_ns: u64) -> i32 {
    guard(|| {
        hs_retail::run_to_rest(&mut unsafe { handle(machine)? }.0, time(end_ns)).map_err(retail)
    })
}

#[repr(C)]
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
    machine: *mut HsMachine,
    clock: u32,
    steps: *const HsHourSteps,
    count: usize,
    out: *mut HsCatchUp,
) -> i32 {
    guard(|| {
        let machine = unsafe { handle(machine)? };
        let steps: Vec<HourSteps> = match (steps.is_null(), count) {
            (_, 0) => Vec::new(),
            (true, _) => return Err(fail("null steps")),
            (false, _) => unsafe { slice::from_raw_parts(steps, count) }
                .iter()
                .map(|s| HourSteps {
                    hour: s.hour,
                    steps: s.steps,
                })
                .collect(),
        };
        let result = hs_retail::catch_up(&mut machine.0, clock, &steps).map_err(retail)?;
        if !out.is_null() {
            unsafe {
                out.write(HsCatchUp {
                    hours: result.hours,
                    days: result.days,
                    steps: result.steps,
                })
            };
        }
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn hs_set_clock(machine: *mut HsMachine, clock: u32) -> i32 {
    guard(|| hs_retail::set_clock(&mut unsafe { handle(machine)? }.0, clock).map_err(retail))
}
