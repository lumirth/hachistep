mod document;
mod files;
#[cfg(test)]
#[path = "../tests/guest/mod.rs"]
mod guest;
#[cfg(test)]
mod input_tests;
mod melonds;
mod motion;
mod optical;
mod sound;
mod state;
mod tcp;

use anyhow::{ensure, Context, Result};
pub use files::{metadata, recovered, recovered_document, Export, Source};
use files::{Job, Keep, Reply, Save};
pub use gilrs::Button as GamepadButton;
pub use hs_core::Buttons;
use hs_core::{Audio, Event, Input, Machine, Output, Time, TimedInput};
use motion::Motion;
use optical::{Edge, Link};
use sound::{Samples, Sound};
use std::{
    collections::{BTreeMap, VecDeque},
    ops::ControlFlow,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
pub use tcp::Connection;

pub type Id = u64;

#[derive(Clone)]
pub struct Player {
    id: Id,
    commands: Sender<(Id, Command, Instant)>,
    worker: thread::Thread,
    presentation: Arc<Mutex<Presentation>>,
}

impl Player {
    pub fn id(&self) -> Id {
        self.id
    }
    pub fn send(&self, command: Command) {
        let _ = self.commands.send((self.id, command, Instant::now()));
        self.worker.unpark();
    }
    pub fn presentation(&self) -> Presentation {
        self.presentation.lock().unwrap().clone()
    }
}

#[derive(Clone)]
pub struct Runtime {
    next: Arc<AtomicU64>,
    commands: Sender<(Id, Command, Instant)>,
    worker: thread::Thread,
    gamepad_press: Arc<Mutex<Option<(u64, GamepadButton)>>>,
}

impl Runtime {
    /// A runtime that keeps each session's recovery snapshot in `recovery`.
    pub fn new(recovery: PathBuf) -> Self {
        let (commands, receiver) = mpsc::channel();
        let gamepad_press = Arc::new(Mutex::new(None));
        let presses = gamepad_press.clone();
        let worker = thread::Builder::new()
            .name("hachistep-machines".into())
            .spawn(move || Worker::new(receiver, presses, recovery).run())
            .expect("create emulation worker")
            .thread()
            .clone();
        Self {
            next: Arc::new(AtomicU64::new(1)),
            commands,
            worker,
            gamepad_press,
        }
    }
    pub fn player(&self) -> Player {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let presentation = Arc::new(Mutex::new(Presentation::default()));
        let player = Player {
            id,
            commands: self.commands.clone(),
            worker: self.worker.clone(),
            presentation: presentation.clone(),
        };
        player.send(Command::Attach(presentation));
        player
    }
    /// Whether sessions with a document save it as they run.
    pub fn autosave(&self, enabled: bool) {
        let _ = self
            .commands
            .send((0, Command::Autosave(enabled), Instant::now()));
        self.worker.unpark();
    }
    pub fn retry_audio(&self) {
        let _ = self.commands.send((0, Command::RetryAudio, Instant::now()));
        self.worker.unpark();
    }
    pub fn gamepad_mapping(&self, mapping: [GamepadButton; 3]) {
        let _ = self
            .commands
            .send((0, Command::GamepadMapping(mapping), Instant::now()));
        self.worker.unpark();
    }
    pub fn gamepad_press(&self) -> Option<(u64, GamepadButton)> {
        *self.gamepad_press.lock().unwrap()
    }
}

pub enum Command {
    Attach(Arc<Mutex<Presentation>>),
    /// Open a walker. `firmware` lists firmware files to try, preferred
    /// first: a new walker, an EEPROM image, and a forced or restarted state
    /// start from the first; a state without its flash takes the one whose
    /// contents it names. Without one, the view reports `needs_firmware`.
    Open {
        source: Source,
        firmware: Vec<PathBuf>,
        /// Keep nothing for the next launch until the walker is saved.
        scratch: bool,
    },
    ReloadFirmware(PathBuf),
    Buttons(Buttons),
    Focus(bool),
    Release,
    Pause,
    Reset,
    Turbo(bool),
    ToggleTurbo,
    Speed(u16),
    TurboRate(u16),
    Walking(bool),
    Cadence(u16),
    Mute(bool),
    RetryAudio,
    GamepadMapping([gilrs::Button; 3]),
    /// Write the session document, to a new path or the current one.
    Save(Option<PathBuf>),
    ExportEeprom(PathBuf),
    /// Write a copy: a save state, or with metadata a document.
    Export(Export),
    /// The desktop's metadata, kept in the session document.
    Metadata(Vec<u8>),
    /// Whether to save documents as they run. Applies to every session.
    Autosave(bool),
    /// Bring the clock to now, as the firmware would have counted the time
    /// since the session was saved.
    CatchUp,
    LoadState(PathBuf),
    /// Undo the last state load or firmware reload.
    Undo,
    WriteFile {
        path: PathBuf,
        bytes: Vec<u8>,
    },
    Link(Id),
    Tcp {
        address: String,
        listen: bool,
        allow_remote: bool,
    },
    MelonDs {
        port: u16,
    },
    Disconnect,
    /// Close the session, writing its document first with `save`. With
    /// `keep`, its recovery snapshot stays, to reopen at the next launch.
    Close {
        save: bool,
        keep: bool,
    },
}

#[derive(Clone)]
#[non_exhaustive]
pub struct Presentation {
    pub pixels: Arc<[u8; 6144]>,
    pub contrast: u8,
    pub ready: bool,
    pub paused: bool,
    /// What undoing would reverse.
    pub undo: Option<Undoable>,
    /// SHA-256 of the firmware the walker started from.
    pub firmware_sha256: [u8; 32],
    /// The firmware has rewritten its own flash since it started, so its
    /// copies include the flash and a reload loses those changes.
    pub rewritten: bool,
    pub walking: bool,
    pub cadence: u16,
    pub muted: bool,
    pub speed: f64,
    pub speed_percent: u16,
    pub turbo_percent: u16,
    pub turbo: bool,
    pub time: Time,
    pub document: Option<PathBuf>,
    /// The firmware file the walker opened with, when it read one.
    pub firmware: Option<PathBuf>,
    /// Opening failed for want of firmware: any at all, or the firmware a
    /// state without its flash names.
    pub needs_firmware: bool,
    /// The desktop's metadata as the opened file held it.
    pub metadata: Arc<[u8]>,
    /// Seconds the clock fell behind while the session was closed.
    pub behind: Option<u64>,
    /// The document a kept snapshot continued, which changed since, so the
    /// snapshot opened untitled.
    pub detached: Option<PathBuf>,
    pub peer: Option<Id>,
    pub connection: Connection,
    pub connection_address: Option<String>,
    pub melon_ds: bool,
    pub modified: bool,
    pub save_error: Option<String>,
    pub error: Option<String>,
    pub audio_error: Option<String>,
    pub connection_error: Option<String>,
    pub motion_samples: Arc<[hs_core::Acceleration]>,
    pub activity: Arc<[InfraredActivity]>,
    pub display_enabled: bool,
    pub closed: bool,
    pub completion: Option<(u64, Completion)>,
}

impl Presentation {
    /// Whether the walker runs the Pokéwalker's original firmware, which
    /// alone can catch up.
    pub fn retail(&self) -> bool {
        self.firmware_sha256 == hs_retail::FIRMWARE_SHA256 && !self.rewritten
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undoable {
    LoadState,
    ReloadFirmware,
}

#[derive(Clone, Copy)]
pub struct InfraredActivity {
    pub at: Time,
    pub sent: u32,
    pub received: u32,
}

#[derive(Clone)]
pub enum Completion {
    /// A file written: the document, a save state or an export.
    Saved(PathBuf),
    /// Caught the clock up by this many seconds.
    CaughtUp(u64),
    /// Catch Up waits until the Pokéwalker rests.
    CatchUpWaits,
    LoadedState,
    Undid(Undoable),
    ReloadedFirmware(PathBuf),
}

impl Default for Presentation {
    fn default() -> Self {
        Self {
            pixels: Arc::new([0; 6144]),
            contrast: 32,
            ready: false,
            paused: false,
            undo: None,
            firmware_sha256: [0; 32],
            rewritten: false,
            walking: false,
            cadence: 120,
            muted: false,
            speed: 0.,
            speed_percent: 100,
            turbo_percent: 400,
            turbo: false,
            time: Time::ZERO,
            document: None,
            firmware: None,
            needs_firmware: false,
            metadata: Arc::from([]),
            behind: None,
            detached: None,
            peer: None,
            connection: Connection::Disconnected,
            connection_address: None,
            melon_ds: false,
            modified: false,
            save_error: None,
            error: None,
            audio_error: None,
            connection_error: None,
            motion_samples: Arc::from([]),
            activity: Arc::from([]),
            display_enabled: false,
            closed: false,
            completion: None,
        }
    }
}

impl Presentation {
    fn completed(&mut self, result: Completion) {
        let next = self
            .completion
            .as_ref()
            .map_or(1, |(id, _)| id.saturating_add(1));
        self.completion = Some((next, result));
    }
    pub fn is_connection_active(&self) -> bool {
        self.peer.is_some() || self.connection.is_active()
    }

    pub fn connection_name(&self) -> String {
        if self.peer.is_some() {
            "Local link".into()
        } else if self.melon_ds && self.connection == Connection::Connected {
            "Connected to melonDS".into()
        } else {
            self.connection.to_string()
        }
    }
}

/// Files waiting for a captured state.
#[derive(Default)]
struct Wants {
    document: Option<Save>,
    exports: Vec<Export>,
    /// Bring the recovery record up to date.
    keep: bool,
    /// Close afterwards, keeping the recovery record or removing it.
    close: Option<bool>,
}

impl Wants {
    fn any(&self) -> bool {
        self.document.is_some() || !self.exports.is_empty() || self.keep || self.close.is_some()
    }
}

struct Session {
    machine: Machine,
    motion: Motion,
    next_motion: Time,
    reset_release: Option<Time>,
    keyboard: Buttons,
    live: hs_retail::LiveButtons,
    last_button: Option<(Time, Time, Buttons)>,
    gamepads: BTreeMap<usize, Buttons>,
    inputs: VecDeque<TimedInput>,
    paused: bool,
    fast: bool,
    turbo_toggle: bool,
    speed_percent: u16,
    turbo_percent: u16,
    muted: bool,
    document: Option<PathBuf>,
    metadata: Vec<u8>,
    /// The recovery record, without extension.
    recovery: PathBuf,
    /// Counts changes to the walker and its metadata.
    revision: u64,
    /// The revision the document holds.
    saved: Option<u64>,
    /// The revision the recovery record holds.
    kept: Option<u64>,
    /// The document's digest as this session last read or wrote it.
    base: Option<[u8; 32]>,
    /// The document leaves out the firmware.
    document_bare: bool,
    /// Catch up once the walker rests.
    catch_up: bool,
    /// When the flash was last compared with the starting firmware.
    flash_checked: Option<Instant>,
    rewritten: bool,
    /// Autosave stops after a failure until a save succeeds.
    autosave_failed: bool,
    scratch: bool,
    persisted: Instant,
    behind: Option<u64>,
    wants: Wants,
    /// Running until it can be captured, then closing.
    closing: bool,
    faulted: bool,
    undo: Option<Box<state::Undo>>,
    anchor: Instant,
    anchor_time: Time,
    speed_start: (Instant, Time),
    speed: f64,
    sound: Audio,
    samples: Samples,
    motion_samples: VecDeque<hs_core::Acceleration>,
    motion_sample: u8,
    activity: VecDeque<InfraredActivity>,
    tcp: Option<tcp::Tcp>,
}

impl Session {
    fn new(machine: Machine, recovery: PathBuf, samples: Samples, rate: u32) -> Result<Self> {
        let now = machine.now();
        let wall = Instant::now();
        let sound = machine.audio(rate)?;
        let mut session = Self {
            machine,
            motion: Motion::default(),
            next_motion: now,
            reset_release: None,
            keyboard: Buttons::RELEASED,
            live: Default::default(),
            last_button: None,
            gamepads: BTreeMap::new(),
            inputs: VecDeque::new(),
            paused: false,
            fast: false,
            turbo_toggle: false,
            speed_percent: 100,
            turbo_percent: 400,
            muted: false,
            document: None,
            metadata: Vec::new(),
            recovery,
            revision: 0,
            document_bare: false,
            flash_checked: None,
            rewritten: false,
            catch_up: false,
            saved: None,
            kept: None,
            base: None,
            autosave_failed: false,
            scratch: false,
            persisted: wall,
            behind: None,
            wants: Wants::default(),
            closing: false,
            faulted: false,
            undo: None,
            anchor: wall,
            anchor_time: now,
            speed_start: (wall, now),
            speed: 0.,
            sound,
            samples,
            motion_samples: VecDeque::new(),
            motion_sample: 0,
            activity: VecDeque::new(),
            tcp: None,
        };
        session.release_held();
        Ok(session)
    }
    /// Release what the walker holds, since no key or peer holds it now.
    fn release_held(&mut self) {
        self.release();
        if self.machine.inputs().infrared {
            let at = self.machine.now();
            self.inputs.push_back(TimedInput {
                at,
                input: Input::InfraredLevel(false),
            });
        }
    }
    fn reanchor(&mut self) {
        self.anchor = Instant::now();
        self.anchor_time = self.machine.now();
    }
    fn clear_audio(&mut self, rate: u32) -> Result<()> {
        let mut channel = self.samples.lock().unwrap();
        channel.queue.clear();
        channel.enabled = false;
        channel.primed = false;
        self.sound = self.machine.audio(rate)?;
        Ok(())
    }
    fn release(&mut self) {
        self.keyboard = Buttons::RELEASED;
        self.gamepads.clear();
        self.last_button = None;
        self.live = Default::default();
        self.inputs
            .retain(|i| !matches!(i.input, Input::Buttons(_)));
        if self.machine.inputs().buttons != Buttons::RELEASED {
            self.inputs.push_front(TimedInput {
                at: self.machine.now(),
                input: Input::Buttons(Buttons::RELEASED),
            });
        }
    }

    fn queue_buttons(&mut self, sent: Instant) {
        let buttons = self.buttons();
        let stamp = self.device_time(sent);
        let mut at = self.machine.now().max(stamp);
        if let Some((previous, due, last)) = self.last_button {
            if buttons == last {
                return;
            }
            // Preserve both halves of a burst delivered late. A fresh tap
            // after a quiet quarter second can use the original clock again.
            let gap = stamp.raw().saturating_sub(previous.raw());
            if last != Buttons::RELEASED || gap < hs_core::Duration::from_millis(250).raw() {
                at = at.max(Time::from_raw(due.raw() + gap));
            }
        } else if buttons == Buttons::RELEASED {
            return;
        }
        if let Some(last) = self.inputs.back() {
            at = at.max(Time::from_raw(last.at.raw() + 1));
        }
        self.last_button = Some((stamp, at, buttons));
        self.inputs.push_back(TimedInput {
            at,
            input: Input::Buttons(buttons),
        });
    }
    fn target(&self) -> Time {
        self.device_time(Instant::now())
    }
    fn device_time(&self, when: Instant) -> Time {
        let micros = when
            .saturating_duration_since(self.anchor)
            .as_micros()
            .min(u64::MAX as u128) as u64;
        Time::from_raw(
            self.anchor_time.raw()
                + hs_core::Duration::from_micros(micros).raw()
                    * u128::from(if self.fast {
                        self.turbo_percent
                    } else {
                        self.speed_percent
                    })
                    / 100,
        )
    }
    fn buttons(&self) -> Buttons {
        self.gamepads.values().fold(self.keyboard, |a, b| Buttons {
            left: a.left || b.left,
            center: a.center || b.center,
            right: a.right || b.right,
        })
    }
    fn planned_inputs(&self, end: Time, mut inputs: Vec<TimedInput>) -> Vec<TimedInput> {
        let now = self.machine.now();
        inputs.extend(
            self.inputs
                .iter()
                .take_while(|input| input.at < end)
                .copied(),
        );
        if let Some(at) = self.reset_release.filter(|&at| at < end) {
            inputs.push(TimedInput {
                at: at.max(now),
                input: Input::ResetPin(true),
            });
        }
        let mut next_motion = self.next_motion;
        inputs.extend(self.motion.clone().inputs(&mut next_motion, now, end));
        inputs.sort_by_key(|input| input.at);
        inputs
    }
    fn advance(
        &mut self,
        end: Time,
        mut inputs: Vec<TimedInput>,
        stop_on_ir: bool,
    ) -> Result<Vec<Edge>> {
        let now = self.machine.now();
        if let Some(tcp) = &mut self.tcp {
            inputs.extend(tcp.inputs(now, end, self.anchor, self.anchor_time)?);
        }
        let inputs = self.planned_inputs(end, inputs);
        let mut sink = Sink {
            sound: &mut self.sound,
            samples: Vec::new(),
            edges: Vec::new(),
            error: None,
            stop_on_ir,
        };
        self.revision += 1;
        self.live
            .run_until(&mut self.machine, end, &inputs, &mut sink)?;
        if let Some(error) = sink.error {
            return Err(error);
        }
        let Sink { edges, samples, .. } = sink;
        let end = self.machine.now();
        let count = self.inputs.partition_point(|input| input.at < end);
        self.inputs.drain(..count);
        if self.reset_release.is_some_and(|at| at < end) {
            self.reset_release = None;
        }
        for input in self.motion.inputs(&mut self.next_motion, now, end) {
            if let Input::Acceleration(sample) = input.input {
                self.motion_sample = (self.motion_sample + 1) % 4;
                if self.motion_sample == 0 {
                    if self.motion_samples.len() == 512 {
                        self.motion_samples.pop_front();
                    }
                    self.motion_samples.push_back(sample);
                }
            }
        }
        for input in inputs.iter().take_while(|input| input.at < end) {
            if matches!(input.input, Input::InfraredLevel(true)) {
                self.record_activity(input.at, false);
            }
        }
        for edge in &edges {
            if edge.emitting {
                self.record_activity(edge.at, true);
            }
        }
        if let Some(tcp) = &mut self.tcp {
            if tcp.connected() {
                for edge in &edges {
                    tcp.emit(edge)?;
                }
                tcp.finish(end)?;
            }
        }
        self.enqueue_audio(samples);
        Ok(edges)
    }
    /// Finish the instruction under way and capture a save state. Sound
    /// from the interval is dropped.
    fn snapshot(&mut self) -> Result<Vec<u8>> {
        let end = self
            .machine
            .now()
            .checked_add(hs_core::Duration::from_millis(50))
            .context("Walker time overflow")?;
        let inputs = self.planned_inputs(end, Vec::new());
        let mut sink = Sink {
            sound: &mut self.sound,
            samples: Vec::new(),
            edges: Vec::new(),
            error: None,
            stop_on_ir: false,
        };
        let before = self.machine.now();
        let (_, state) = self.machine.capture(&inputs, &mut sink, &state_options())?;
        if self.machine.now() != before {
            self.revision += 1;
        }
        if let Some(error) = sink.error {
            return Err(error);
        }
        let now = self.machine.now();
        let count = self.inputs.partition_point(|input| input.at < now);
        self.inputs.drain(..count);
        self.next_motion = self.next_motion.max(now);
        if self.reset_release.is_some_and(|at| at < now) {
            self.reset_release = None;
        }
        if self.paused {
            self.reanchor();
        }
        Ok(state)
    }
    fn finish_audio(&mut self) -> Result<()> {
        let mut samples = Vec::new();
        self.sound.advance(self.machine.now(), &mut |block| {
            samples.extend_from_slice(block)
        })?;
        self.enqueue_audio(samples);
        Ok(())
    }
    fn enqueue_audio(&self, samples: Vec<i16>) {
        if samples.is_empty() || self.muted || self.fast || self.paused || self.speed_percent != 100
        {
            return;
        }
        let mut channel = self.samples.lock().unwrap();
        channel.enabled = true;
        let available = channel
            .prefill
            .saturating_mul(3)
            .saturating_sub(channel.queue.len());
        channel.queue.extend(samples.into_iter().take(available));
    }
    fn record_activity(&mut self, at: Time, transmit: bool) {
        let at = Time::from_raw((at.raw() >> 59) << 59);
        let index = match self.activity.binary_search_by_key(&at, |sample| sample.at) {
            Ok(index) => index,
            Err(index) => {
                self.activity.insert(
                    index,
                    InfraredActivity {
                        at,
                        sent: 0,
                        received: 0,
                    },
                );
                index
            }
        };
        let sample = &mut self.activity[index];
        let count = if transmit {
            &mut sample.sent
        } else {
            &mut sample.received
        };
        *count = count.saturating_add(1);
        while self
            .activity
            .front()
            .is_some_and(|sample| at.raw().saturating_sub(sample.at.raw()) > (12_u128 << 64))
        {
            self.activity.pop_front();
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A recovery record's name, unique across runs.
fn token(id: Id) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seed = format!("{nanos}-{}-{id}", std::process::id());
    hex(&document::hash(seed.as_bytes()))[..16].to_owned()
}

fn retail(error: hs_retail::Error) -> anyhow::Error {
    match error {
        hs_retail::Error::Firmware => anyhow::anyhow!("Catching up needs the retail firmware"),
        error => anyhow::anyhow!("{error}"),
    }
}

/// Whether the walker started from the retail firmware and still runs it:
/// a state loaded onto other firmware keeps the retail hash.
fn runs_retail(machine: &Machine) -> bool {
    machine.firmware_origin() == hs_retail::FIRMWARE_SHA256
        && document::hash(&machine.images().flash[..]) == hs_retail::FIRMWARE_SHA256
}

fn state_options() -> hs_core::SaveOptions {
    let now = chrono::Local::now();
    hs_core::SaveOptions {
        wall: Some(hs_core::WallClock {
            unix_millis: now.timestamp_millis(),
            utc_offset_minutes: (now.offset().local_minus_utc() / 60) as i16,
        }),
        ..hs_core::SaveOptions::default()
    }
}
struct Sink<'a> {
    sound: &'a mut Audio,
    samples: Vec<i16>,
    edges: Vec<Edge>,
    error: Option<anyhow::Error>,
    stop_on_ir: bool,
}
impl Output for Sink<'_> {
    fn exact_stops(&self) -> bool {
        self.stop_on_ir
    }
    fn event(&mut self, event: Event) -> ControlFlow<()> {
        match event {
            Event::Buzzer { .. } => {
                if let Err(error) = self.sound.event(event, &mut |samples| {
                    self.samples.extend_from_slice(samples)
                }) {
                    self.error = Some(error.into());
                }
            }
            Event::Infrared { at, emitting } => {
                self.edges.push(Edge { at, emitting });
                if self.stop_on_ir {
                    return ControlFlow::Break(());
                }
            }
            _ => (),
        }
        ControlFlow::Continue(())
    }
}

struct Worker {
    receive: Receiver<(Id, Command, Instant)>,
    views: BTreeMap<Id, Arc<Mutex<Presentation>>>,
    sessions: BTreeMap<Id, Session>,
    links: Vec<Link>,
    jobs: files::Files,
    replies: Receiver<Reply>,
    sound: Sound,
    gamepads: Option<gilrs::Gilrs>,
    gamepad_press: Arc<Mutex<Option<(u64, GamepadButton)>>>,
    mapping: [gilrs::Button; 3],
    focused: Option<Id>,
    recovery: PathBuf,
    autosave: bool,
}

impl Worker {
    fn new(
        receive: Receiver<(Id, Command, Instant)>,
        gamepad_press: Arc<Mutex<Option<(u64, GamepadButton)>>>,
        recovery: PathBuf,
    ) -> Self {
        let (jobs, replies) = files::start();
        Self {
            receive,
            jobs,
            replies,
            views: BTreeMap::new(),
            sessions: BTreeMap::new(),
            links: Vec::new(),
            sound: Sound::new(),
            gamepads: gilrs::Gilrs::new().ok(),
            gamepad_press,
            mapping: [
                gilrs::Button::DPadLeft,
                gilrs::Button::South,
                gilrs::Button::DPadRight,
            ],
            focused: None,
            recovery,
            autosave: true,
        }
    }
    fn view(&self, id: Id, update: impl FnOnce(&mut Presentation)) {
        if let Some(view) = self.views.get(&id) {
            update(&mut view.lock().unwrap());
        }
    }
    /// Catch a session up that wants it, once its walker rests. Returns
    /// whether it is done.
    fn catch_up(&mut self, id: Id) -> Result<bool> {
        let Some(session) = self.sessions.get_mut(&id) else {
            return Ok(true);
        };
        let Some(behind) = session.behind.filter(|_| session.catch_up) else {
            session.catch_up = false;
            return Ok(true);
        };
        let clock = hs_retail::walk(&session.machine)
            .map_err(retail)?
            .clock
            .saturating_add(u32::try_from(behind).unwrap_or(u32::MAX));
        match hs_retail::catch_up(&mut session.machine, clock, &[]) {
            Err(hs_retail::Error::Busy(_)) => return Ok(false),
            result => result.map_err(|error| {
                session.catch_up = false;
                retail(error)
            })?,
        };
        session.behind = None;
        session.catch_up = false;
        session.revision += 1;
        self.publish();
        self.view(id, |view| view.completed(Completion::CaughtUp(behind)));
        Ok(true)
    }

    fn run(&mut self) {
        let mut last = Instant::now();
        let mut publish = Instant::now();
        let mut audio_check = Instant::now();
        loop {
            let behind = self.sessions.values().any(|s| {
                !s.paused
                    && s.target().raw().saturating_sub(s.machine.now().raw())
                        > hs_core::Duration::from_micros(2000).raw()
            });
            if !behind {
                thread::park_timeout(Duration::from_millis(1));
            }
            for _ in 0..256 {
                match self.receive.try_recv() {
                    Ok((id, command, sent)) => self.dispatch(id, command, sent),
                    Err(mpsc::TryRecvError::Disconnected) => return,
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            while let Ok(reply) = self.replies.try_recv() {
                self.reply(reply);
            }
            if audio_check.elapsed() >= Duration::from_secs(1) {
                if self.sound.needs_restart() {
                    if let Err(error) = self.restart_audio() {
                        *self.sound.error.lock().unwrap() = Some(error.to_string());
                    }
                }
                audio_check = Instant::now();
            }
            self.poll_gamepads();
            if last.elapsed() > Duration::from_millis(500) {
                let linked: Vec<_> = self.links.iter().flat_map(|link| link.ids).collect();
                for (&id, session) in &mut self.sessions {
                    if linked.contains(&id) || session.tcp.as_ref().is_some_and(tcp::Tcp::active) {
                        continue;
                    }
                    session.release();
                    session.fast = false;
                    session.turbo_toggle = false;
                    session.reanchor();
                    let _ = session.clear_audio(self.sound.rate);
                }
            }
            last = Instant::now();
            self.advance();
            self.persist();
            if publish.elapsed() >= Duration::from_millis(16) {
                let waiting: Vec<Id> = self
                    .sessions
                    .iter()
                    .filter(|(_, session)| session.catch_up)
                    .map(|(&id, _)| id)
                    .collect();
                for id in waiting {
                    if let Err(error) = self.catch_up(id) {
                        let message = format!("{error:#}");
                        self.view(id, |view| view.error = Some(message));
                    }
                }
                self.publish();
                publish = Instant::now();
            }
        }
    }
    fn restart_audio(&mut self) -> Result<()> {
        self.sound = Sound::new();
        for (&id, session) in &mut self.sessions {
            session.samples = self.sound.add(id);
            session.clear_audio(self.sound.rate)?;
        }
        Ok(())
    }

    fn dispatch(&mut self, id: Id, command: Command, sent: Instant) {
        for link in &mut self.links {
            link.prediction = [None, None];
        }
        if let Err(error) = self.command(id, command, sent) {
            self.view(id, |view| view.error = Some(format!("{error:#}")));
        }
    }
    fn command(&mut self, id: Id, command: Command, sent: Instant) -> Result<()> {
        // Controls pressed in a window without a walker do nothing.
        if !self.sessions.contains_key(&id)
            && matches!(
                command,
                Command::Release
                    | Command::Buttons(_)
                    | Command::Turbo(_)
                    | Command::ToggleTurbo
                    | Command::Pause
                    | Command::Reset
                    | Command::Walking(_)
            )
        {
            return Ok(());
        }
        match command {
            Command::Attach(view) => {
                self.views.insert(id, view);
                return Ok(());
            }
            Command::Open {
                source,
                firmware,
                scratch,
            } => {
                ensure!(
                    !self.sessions.contains_key(&id),
                    "Close this walker before opening another"
                );
                self.view(id, |view| {
                    view.error = None;
                    view.needs_firmware = false;
                });
                self.jobs.send(Job::Open {
                    id,
                    source,
                    firmware,
                    scratch,
                })?;
                return Ok(());
            }
            Command::Autosave(enabled) => {
                self.autosave = enabled;
                return Ok(());
            }
            Command::ReloadFirmware(firmware) => {
                ensure!(self.sessions.contains_key(&id), "Open firmware first");
                self.disconnect(id)?;
                self.jobs.send(Job::ReadFirmware { id, firmware })?;
                return Ok(());
            }
            Command::RetryAudio => return self.restart_audio(),
            Command::GamepadMapping(mapping) => {
                if self.mapping != mapping {
                    self.mapping = mapping;
                    for session in self.sessions.values_mut() {
                        session.release();
                    }
                }
                return Ok(());
            }
            Command::Link(peer) => {
                let error = self
                    .connect(id, peer)
                    .err()
                    .map(|error| format!("{error:#}"));
                self.view(id, |view| view.connection_error = error);
                return Ok(());
            }
            Command::Disconnect => return self.disconnect(id),
            Command::LoadState(path) => {
                self.jobs.send(Job::Load { id, path })?;
                return Ok(());
            }
            Command::WriteFile { path, bytes } => {
                self.jobs.send(Job::Write { id, path, bytes })?;
                return Ok(());
            }
            Command::Undo => {
                let kind = self.undo_load(id)?;
                self.publish();
                self.view(id, |view| {
                    view.error = None;
                    view.completed(Completion::Undid(kind));
                });
                return Ok(());
            }
            Command::Export(export) => {
                let session = self.sessions.get_mut(&id).context("Open firmware first")?;
                session.wants.exports.push(export);
                self.serve();
                return Ok(());
            }
            Command::Save(path) => {
                let session = self.sessions.get_mut(&id).context("Open firmware first")?;
                let path = path
                    .or_else(|| session.document.clone())
                    .context("Choose where to save")?;
                session.wants.document = Some(Save {
                    path,
                    guard: None,
                    user: true,
                });
                session.wants.keep = true;
                self.view(id, |view| view.save_error = None);
                self.serve();
                return Ok(());
            }
            Command::Close { save, keep } => {
                self.disconnect(id)?;
                let Some(session) = self.sessions.get_mut(&id) else {
                    self.closed(id);
                    return Ok(());
                };
                if save {
                    let path = session.document.clone().context("Choose where to save")?;
                    // A close that saves because autosave is on is an
                    // autosave, and never replaces changes made elsewhere.
                    let autosaving = self.autosave && !session.autosave_failed;
                    session.wants.document = Some(Save {
                        path,
                        guard: session.base.filter(|_| autosaving),
                        user: true,
                    });
                }
                session.release();
                session.closing = true;
                session.reanchor();
                session.wants.close = Some(keep);
                self.view(id, |view| view.save_error = None);
                self.serve();
                return Ok(());
            }
            Command::Release => {
                if let Some(session) = self.sessions.get_mut(&id) {
                    session.release();
                }
                return Ok(());
            }
            Command::Buttons(buttons) => {
                if let Some(session) = self.sessions.get_mut(&id) {
                    if !session.paused {
                        session.keyboard = buttons;
                        session.queue_buttons(sent);
                    }
                }
                return Ok(());
            }
            Command::Focus(active) => {
                if active {
                    for session in self.sessions.values_mut() {
                        session.release();
                    }
                    self.focused = Some(id);
                } else if self.focused == Some(id) {
                    self.focused = None;
                }
                if let Some(session) = self.sessions.get_mut(&id) {
                    session.release();
                }
                return Ok(());
            }
            Command::Pause => {
                let paused = self
                    .sessions
                    .get(&id)
                    .context("Open firmware first")?
                    .paused;
                let ids = if paused {
                    self.links
                        .iter()
                        .find(|link| link.ids.contains(&id))
                        .map(|link| link.ids.to_vec())
                        .unwrap_or_else(|| vec![id])
                } else {
                    self.disconnect(id)?;
                    vec![id]
                };
                for id in ids {
                    let session = self.sessions.get_mut(&id).context("Player closed")?;
                    session.paused = !paused;
                    session.fast = false;
                    session.turbo_toggle = false;
                    session.release();
                    session.reanchor();
                    session.clear_audio(self.sound.rate)?;
                }
                return Ok(());
            }
            Command::Turbo(_)
            | Command::ToggleTurbo
            | Command::Speed(_)
            | Command::TurboRate(_) => {
                let linked = self.links.iter().any(|link| link.ids.contains(&id));
                let session = self.sessions.get_mut(&id).context("Open firmware first")?;
                let connected = linked || session.tcp.as_ref().is_some_and(tcp::Tcp::active);
                let previous = (session.fast, session.speed_percent);
                match command {
                    Command::Turbo(fast) => {
                        ensure!(!fast || !connected, "Connections require 100% speed");
                        session.fast = fast || session.turbo_toggle;
                    }
                    Command::ToggleTurbo => {
                        ensure!(!connected, "Connections require 100% speed");
                        session.turbo_toggle = !session.turbo_toggle;
                        session.fast = session.turbo_toggle;
                    }
                    Command::Speed(percent) => {
                        ensure!(
                            (25..=800).contains(&percent),
                            "Choose a speed between 25% and 800%"
                        );
                        ensure!(
                            percent == 100 || !connected,
                            "Connections require 100% speed"
                        );
                        session.speed_percent = percent;
                        session.fast = false;
                        session.turbo_toggle = false;
                    }
                    Command::TurboRate(percent) => {
                        ensure!(
                            (100..=800).contains(&percent),
                            "Choose a turbo speed between 100% and 800%"
                        );
                        session.turbo_percent = percent;
                    }
                    _ => unreachable!(),
                }
                if previous != (session.fast, session.speed_percent) {
                    session.reanchor();
                    session.clear_audio(self.sound.rate)?;
                }
                return Ok(());
            }
            Command::Reset | Command::Tcp { .. } | Command::MelonDs { .. } => {
                if !matches!(command, Command::Reset) {
                    ensure!(
                        !self
                            .sessions
                            .get(&id)
                            .and_then(|session| session.tcp.as_ref())
                            .is_some_and(tcp::Tcp::active),
                        "Disconnect before starting another connection"
                    );
                }
                if let Command::MelonDs { port } = command {
                    let address = format!("127.0.0.1:{port}");
                    if self.sessions.iter().any(|(&other, session)| {
                        other != id
                            && session.tcp.as_ref().is_some_and(|tcp| {
                                tcp.melon_ds
                                    && tcp.active()
                                    && tcp.address.lock().unwrap().as_ref() == Some(&address)
                            })
                    }) {
                        self.view(id, |view| view.connection_error = Some(
                            "melonDS is connected to another Pokéwalker. Disconnect it there first.".into()
                        ));
                        return Ok(());
                    }
                }
                self.disconnect(id)?;
            }
            _ => (),
        }
        let session = self.sessions.get_mut(&id).context("Open firmware first")?;
        match command {
            Command::Reset => {
                session.release();
                session.fast = false;
                session.turbo_toggle = false;
                let now = session.machine.now();
                session.reset_release = None;
                session.advance(
                    Time::from_raw(now.raw() + 1),
                    vec![TimedInput {
                        at: now,
                        input: Input::ResetPin(false),
                    }],
                    false,
                )?;
                session.reset_release = Some(Time::from_raw(
                    session.machine.now().raw() + hs_core::Duration::from_micros(1000).raw(),
                ));
                session.reanchor();
                session.clear_audio(self.sound.rate)?;
            }
            Command::Walking(walking) => session.motion.walking = walking,
            Command::Cadence(cadence) => {
                ensure!(
                    (30..=240).contains(&cadence),
                    "Cadence must be between 30 and 240 steps/min"
                );
                session.motion.cadence = cadence;
            }
            Command::Mute(muted) => {
                session.muted = muted;
                session.clear_audio(self.sound.rate)?;
            }
            Command::ExportEeprom(path) => {
                let bytes = document::images(&session.machine)?.eeprom.to_vec();
                self.jobs.send(Job::Write { id, path, bytes })?;
            }
            Command::Metadata(metadata) => {
                if session.metadata != metadata {
                    session.metadata = metadata;
                    session.revision += 1;
                }
            }
            Command::CatchUp => {
                session.behind.context("The clock is current")?;
                ensure!(
                    runs_retail(&session.machine),
                    "Catch Up works only with the Pokéwalker's original firmware"
                );
                session.catch_up = true;
                if !self.catch_up(id)? {
                    self.view(id, |view| view.completed(Completion::CatchUpWaits));
                }
            }
            Command::Tcp {
                address,
                listen,
                allow_remote,
            } => {
                ensure!(!session.paused, "Resume emulation before connecting");
                session.fast = false;
                session.turbo_toggle = false;
                session.speed_percent = 100;
                session.reanchor();
                session.clear_audio(self.sound.rate)?;
                session.tcp = Some(tcp::Tcp::start(
                    address,
                    listen,
                    allow_remote,
                    thread::current(),
                ));
            }
            Command::MelonDs { port } => {
                ensure!(!session.paused, "Resume emulation before connecting");
                ensure!(
                    port != 0,
                    "Choose an ARM9 debugger port between 1 and 65535"
                );
                session.fast = false;
                session.turbo_toggle = false;
                session.speed_percent = 100;
                session.reanchor();
                session.clear_audio(self.sound.rate)?;
                session.tcp = Some(tcp::Tcp::melon_ds(port, thread::current()));
            }
            _ => (),
        }
        self.view(id, |view| view.error = None);
        Ok(())
    }
    fn connect(&mut self, id: Id, peer: Id) -> Result<()> {
        ensure!(id != peer, "Choose another player");
        ensure!(
            !self
                .links
                .iter()
                .any(|l| l.ids.contains(&id) || l.ids.contains(&peer)),
            "A player is already linked"
        );
        let a = self.sessions.get(&id).context("Open firmware first")?;
        let b = self
            .sessions
            .get(&peer)
            .context("The other player closed")?;
        ensure!(
            a.tcp.as_ref().is_none_or(|tcp| !tcp.active())
                && b.tcp.as_ref().is_none_or(|tcp| !tcp.active()),
            "Disconnect TCP before linking local players"
        );
        let link = Link::new(
            [id, peer],
            [a.machine.now(), b.machine.now()],
            [a.machine.infrared_emitting(), b.machine.infrared_emitting()],
        );
        ensure!(!a.paused && !b.paused, "Resume both players before linking");
        for id in [id, peer] {
            let session = self.sessions.get_mut(&id).unwrap();
            session.tcp = None;
            let changed = session.fast || session.speed_percent != 100;
            session.fast = false;
            session.turbo_toggle = false;
            session.speed_percent = 100;
            session
                .inputs
                .retain(|input| !matches!(input.input, Input::InfraredLevel(_)));
            session.reanchor();
            if changed {
                session.clear_audio(self.sound.rate)?;
            }
        }
        self.links.push(link);
        Ok(())
    }
    fn disconnect(&mut self, id: Id) -> Result<()> {
        let ids = if let Some(ix) = self.links.iter().position(|l| l.ids.contains(&id)) {
            self.links.remove(ix).ids.to_vec()
        } else {
            vec![id]
        };
        for id in ids {
            self.view(id, |view| view.connection_error = None);
            if let Some(session) = self.sessions.get_mut(&id) {
                if let Some(tcp) = &session.tcp {
                    if tcp.active() {
                        tcp.stop();
                    } else {
                        session.tcp = None;
                    }
                }
                let now = session.machine.now();
                session
                    .inputs
                    .retain(|input| !matches!(input.input, Input::InfraredLevel(_)));
                session.inputs.push_back(TimedInput {
                    at: now,
                    input: Input::InfraredLevel(false),
                });
                session
                    .inputs
                    .make_contiguous()
                    .sort_by_key(|input| input.at);
                session.reanchor();
            }
        }
        Ok(())
    }
    fn reply(&mut self, reply: Reply) {
        match reply {
            Reply::Opened(id, opened) => {
                let files::Opened {
                    machine,
                    firmware,
                    document,
                    base,
                    current,
                    document_bare,
                    recovery,
                    metadata,
                    behind,
                    detached,
                    scratch,
                } = *opened;
                let kept = recovery.is_some();
                let recovery = recovery.unwrap_or_else(|| self.recovery.join(token(id)));
                match Session::new(machine, recovery, self.sound.add(id), self.sound.rate) {
                    Ok(mut session) => {
                        session.saved = current.then_some(session.revision);
                        session.kept = kept.then_some(session.revision);
                        session.document = document.clone();
                        session.base = base;
                        session.document_bare = document_bare;
                        session.metadata = metadata.clone();
                        session.behind = behind;
                        session.scratch = scratch;
                        let firmware_sha256 = session.machine.firmware_origin();
                        self.sessions.insert(id, session);
                        self.view(id, |view| {
                            view.ready = true;
                            view.firmware_sha256 = firmware_sha256;
                            view.modified = !current;
                            view.document = document;
                            view.firmware = firmware;
                            view.metadata = metadata.into();
                            view.behind = behind;
                            view.detached = detached;
                        });
                    }
                    Err(error) => self.view(id, |view| view.error = Some(error.to_string())),
                }
            }
            Reply::FirmwareLoaded { id, firmware, path } => {
                let result = (|| -> Result<()> {
                    let session = self.sessions.get_mut(&id).context("Player closed")?;
                    let current = document::images(&session.machine)?;
                    let mut images = hs_core::Images::new(&firmware, &current.eeprom[..])?;
                    images.eeprom_status = current.eeprom_status;
                    images.sensor_nonvolatile = current.sensor_nonvolatile;
                    session.reload(Machine::new(&images)?, self.sound.rate)
                })();
                match result {
                    Ok(()) => {
                        self.publish();
                        self.view(id, |view| {
                            view.behind = None;
                            view.error = None;
                            view.completed(Completion::ReloadedFirmware(path));
                        });
                    }
                    Err(error) => self.view(id, |view| view.error = Some(format!("{error:#}"))),
                }
            }
            Reply::Written { id, path } => {
                self.view(id, |view| view.completed(Completion::Saved(path)));
            }
            Reply::Failed { id, error } => self.view(id, |view| view.error = Some(error)),
            Reply::NeedsFirmware(id) => self.view(id, |view| view.needs_firmware = true),
            Reply::Committed(committed) => self.committed(*committed),
            Reply::Loaded { id, bytes } => {
                let result = self.restore(id, &bytes);
                if result.is_ok() {
                    self.publish();
                }
                self.view(id, |view| match result {
                    Ok(()) => {
                        view.error = None;
                        view.completed(Completion::LoadedState);
                    }
                    Err(error) => view.error = Some(format!("{error:#}")),
                });
            }
        }
    }
    fn advance(&mut self) {
        let linked: Vec<_> = self.links.iter().flat_map(|l| l.ids).collect();
        let ids: Vec<_> = self
            .sessions
            .keys()
            .copied()
            .filter(|id| !linked.contains(id))
            .collect();
        for id in ids {
            let session = self.sessions.get_mut(&id).unwrap();
            if session.paused && !session.closing {
                continue;
            }
            let target = session.target();
            let end = Time::from_raw(
                session.machine.now().raw() + hs_core::Duration::from_micros(4000).raw(),
            )
            .min(target);
            if end > session.machine.now() {
                if let Err(error) = session.advance(end, Vec::new(), false) {
                    session.paused = true;
                    session.faulted = true;
                    self.view(id, |view| view.error = Some(format!("{error:#}")));
                }
            }
        }
        for ix in 0..self.links.len() {
            let started = Instant::now();
            let ids = self.links[ix].ids;
            if self.sessions.get(&ids[0]).is_none_or(|s| s.paused) {
                continue;
            }
            let session = &self.sessions[&ids[0]];
            let target = session.target();
            let budget = target
                .raw()
                .saturating_sub(session.machine.now().raw())
                .min(hs_core::Duration::from_micros(4000).raw());
            let end = Time::from_raw(self.links[ix].elapsed.raw() + budget);
            let result = (|| -> Result<()> {
                while self.links[ix].elapsed < end {
                    let first = usize::from(self.links[ix].sender);
                    let other = 1 - first;
                    if self.links[ix].prediction[first].is_none() {
                        let link = &self.links[ix];
                        let session = &self.sessions[&ids[first]];
                        let horizon = Time::from_raw(link.origins[first].raw() + end.raw());
                        let inputs = session.planned_inputs(horizon, link.inputs(first, end));
                        self.links[ix].prediction[first] = Some(Box::new(optical::predict(
                            &session.machine,
                            session.live.clone(),
                            horizon,
                            &inputs,
                        )?));
                    }
                    let link = &self.links[ix];
                    let prediction = link.prediction[first].as_ref().unwrap();
                    let horizon = prediction
                        .edges
                        .front()
                        .map_or(prediction.end, |edge| Time::from_raw(edge.at.raw() + 1))
                        .min(prediction.end);
                    let to = Time::from_raw(horizon.raw() - link.origins[first].raw()).min(end);
                    let inputs = link.inputs(other, to);
                    let horizon = Time::from_raw(link.origins[other].raw() + to.raw());
                    let other_edges = self
                        .sessions
                        .get_mut(&ids[other])
                        .unwrap()
                        .advance(horizon, inputs, true)?;
                    let to = Time::from_raw(
                        self.sessions[&ids[other]].machine.now().raw()
                            - self.links[ix].origins[other].raw(),
                    );
                    let inputs = self.links[ix].inputs(first, to);
                    let horizon = Time::from_raw(self.links[ix].origins[first].raw() + to.raw());
                    let first_edges = self
                        .sessions
                        .get_mut(&ids[first])
                        .unwrap()
                        .advance(horizon, inputs, false)?;
                    let link = &mut self.links[ix];
                    for side in [first, other] {
                        link.consume(side, to);
                        if let Some(prediction) = &mut link.prediction[side] {
                            let horizon = Time::from_raw(link.origins[side].raw() + to.raw());
                            while prediction
                                .edges
                                .front()
                                .is_some_and(|edge| edge.at < horizon)
                            {
                                prediction.edges.pop_front();
                            }
                            if prediction.end <= horizon {
                                link.prediction[side] = None;
                            }
                        }
                    }
                    link.transmit(first, first_edges.into_iter())?;
                    link.transmit(other, other_edges.into_iter())?;
                    link.elapsed = to;
                    if started.elapsed() >= Duration::from_millis(4) {
                        break;
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                for id in ids {
                    self.sessions.get_mut(&id).unwrap().paused = true;
                    self.view(id, |view| view.error = Some(format!("{error:#}")));
                }
            }
        }
        self.serve();
        for (&id, session) in &mut self.sessions {
            if let Err(error) = session.finish_audio() {
                session.paused = true;
                if let Some(view) = self.views.get(&id) {
                    view.lock().unwrap().error = Some(error.to_string());
                }
            }
        }
    }
    /// Write what each session wants from a captured state. A walker
    /// finishes the instruction under way first, unless it is linked or
    /// connected, where that would leave its peer behind; then it waits for
    /// an instruction to end as it runs. A busy walker runs on until it can
    /// be captured, closing ones too. A closing walker with no document to
    /// save closes even when it cannot be captured, keeping its last record.
    fn serve(&mut self) {
        let linked: Vec<_> = self.links.iter().flat_map(|link| link.ids).collect();
        let mut failures = Vec::new();
        for (&id, session) in &mut self.sessions {
            if !session.wants.any() {
                continue;
            }
            let keeps =
                !session.scratch && (session.wants.keep || session.wants.close == Some(true));
            let current = session.document.is_some() && session.saved == Some(session.revision);
            let capture = session.wants.document.is_some()
                || !session.wants.exports.is_empty()
                || (keeps && !current);
            let state = if !capture {
                Ok(None)
            } else if linked.contains(&id) || session.tcp.as_ref().is_some_and(tcp::Tcp::active) {
                session
                    .machine
                    .save_state(&state_options())
                    .map(Some)
                    .map_err(anyhow::Error::from)
            } else {
                session.snapshot().map(Some)
            };
            let state = match state {
                Ok(state) => state,
                Err(error) => {
                    let busy = matches!(
                        error.downcast_ref::<hs_core::Error>(),
                        Some(hs_core::Error::Busy(_))
                    );
                    if busy && !session.faulted && (!session.paused || session.closing) {
                        continue;
                    }
                    let error = if busy {
                        "Resume to finish saving.".to_owned()
                    } else {
                        format!("{error:#}")
                    };
                    let wants = std::mem::take(&mut session.wants);
                    if !wants.exports.is_empty() || (wants.keep && wants.close.is_none()) {
                        failures.push((id, false, error.clone()));
                    }
                    if let Some(save) = wants.document {
                        session.autosave_failed |= !save.user;
                        session.closing = false;
                        failures.push((id, true, error));
                        continue;
                    }
                    // Nothing to save: close, keeping the last record.
                    let Some(keep) = wants.close else {
                        continue;
                    };
                    session.wants.close = Some(keep);
                    None
                }
            };
            let wants = std::mem::take(&mut session.wants);
            let bare = (wants.document.is_some() && session.document_bare
                || wants.exports.iter().any(|export| !export.flash))
            .then(|| {
                let options = hs_core::SaveOptions {
                    flash: false,
                    ..state_options()
                };
                // The full state was captured here, so only a rewritten
                // flash refuses this one.
                session.machine.save_state(&options).map_err(|_| {
                    "The firmware has rewritten its own flash, so the copy has to include it"
                        .to_owned()
                })
            })
            .filter(|_| state.is_some());
            let keep = match wants.close {
                Some(false) => Keep::Remove,
                _ if keeps && (state.is_some() || current) => Keep::Session {
                    document: session.document.clone(),
                    base: session.base,
                    current,
                },
                _ => Keep::Leave,
            };
            let commit = files::Commit {
                id,
                revision: session.revision,
                state,
                metadata: session.metadata.clone(),
                document: wants.document,
                bare,
                document_bare: session.document_bare,
                exports: wants.exports,
                recovery: session.recovery.clone(),
                keep,
                close: wants.close.is_some(),
            };
            if wants.close.is_some() {
                session.paused = true;
            }
            if let Err(error) = self.jobs.send(Job::Commit(Box::new(commit))) {
                failures.push((id, false, format!("{error:#}")));
            }
        }
        for (id, saving, error) in failures {
            self.view(id, |view| {
                if saving {
                    view.save_error = Some(error);
                } else {
                    view.error = Some(format!("Save state: {error}"));
                }
            });
        }
    }
    fn committed(&mut self, committed: files::Committed) {
        let files::Committed {
            id,
            revision,
            document,
            exports,
            kept,
            close,
            closed,
        } = committed;
        if let Some(session) = self.sessions.get_mut(&id) {
            if let Some((path, user, Ok(digest))) = &document {
                if *user {
                    session.document = Some(path.clone());
                    session.autosave_failed = false;
                    session.scratch = false;
                }
                if session.document.as_ref() == Some(path) {
                    session.saved = Some(revision);
                    session.base = Some(*digest);
                }
            }
            if let Some((_, false, Err(_))) = &document {
                session.autosave_failed = true;
            }
            if let Some(Ok(())) = kept {
                session.kept = Some(revision);
            }
            if close && !closed {
                session.closing = false;
            }
        }
        let modified = self
            .sessions
            .get(&id)
            .map(|session| session.saved != Some(session.revision));
        self.view(id, |view| {
            view.modified = modified.unwrap_or(view.modified);
            match document {
                Some((path, user, Ok(_))) => {
                    view.save_error = None;
                    if user {
                        view.document = Some(path.clone());
                        view.completed(Completion::Saved(path));
                    }
                }
                Some((_, _, Err(error))) => view.save_error = Some(error),
                None => (),
            }
            for (path, result) in exports {
                match result {
                    Ok(()) => view.completed(Completion::Saved(path)),
                    Err(error) => view.error = Some(format!("Save state: {error}")),
                }
            }
            match kept {
                Some(Err(error)) if close => {
                    view.save_error = Some(format!(
                        "Couldn't keep this Pokéwalker for the next launch: {error}"
                    ))
                }
                Some(Err(error)) => {
                    view.error = Some(format!("Could not keep a recovery copy: {error}"))
                }
                _ => (),
            }
        });
        if closed {
            self.closed(id);
        }
    }
    fn closed(&mut self, id: Id) {
        self.sessions.remove(&id);
        self.sound.remove(id);
        self.view(id, |view| {
            view.ready = false;
            view.closed = true;
        });
        self.views.remove(&id);
    }
    /// Every half minute, bring each session's recovery record and, with
    /// autosave, its document up to date, as the next frame serves.
    fn persist(&mut self) {
        let autosave = self.autosave;
        for session in self.sessions.values_mut() {
            if session.closing || session.persisted.elapsed() < Duration::from_secs(30) {
                continue;
            }
            session.persisted = Instant::now();
            if autosave && !session.autosave_failed && session.saved != Some(session.revision) {
                if let Some(path) = session.document.clone() {
                    session.wants.document.get_or_insert(Save {
                        path,
                        guard: session.base,
                        user: false,
                    });
                }
            }
            session.wants.keep |= !session.scratch && session.kept != Some(session.revision);
        }
    }
    fn publish(&mut self) {
        for (&id, session) in &mut self.sessions {
            let wall = session.speed_start.0.elapsed().as_secs_f64();
            if wall >= 1. {
                session.speed = session
                    .machine
                    .now()
                    .raw()
                    .saturating_sub(session.speed_start.1.raw())
                    as f64
                    / (1u64 << 63) as f64
                    / 2.
                    / wall;
                session.speed_start = (Instant::now(), session.machine.now());
            }
            let mut pixels = [0; 6144];
            session.machine.display(&mut pixels);
            if let Some(view) = self.views.get(&id) {
                let mut view = view.lock().unwrap();
                view.pixels = Arc::new(pixels);
                view.contrast = session.machine.display_contrast();
                view.paused = session.paused;
                view.undo = session.undo.as_ref().map(|undo| undo.kind);
                if session
                    .flash_checked
                    .is_none_or(|checked| checked.elapsed() >= Duration::from_secs(1))
                {
                    session.flash_checked = Some(Instant::now());
                    session.rewritten = document::hash(&session.machine.images().flash[..])
                        != session.machine.firmware_origin();
                }
                view.firmware_sha256 = session.machine.firmware_origin();
                view.rewritten = session.rewritten;
                view.walking = session.motion.walking;
                view.cadence = session.motion.cadence;
                view.muted = session.muted;
                view.time = session.machine.now();
                view.speed = session.speed;
                view.speed_percent = session.speed_percent;
                view.turbo_percent = session.turbo_percent;
                view.turbo = session.fast;
                view.modified = session.saved != Some(session.revision);
                view.document = session.document.clone();
                view.behind = session.behind;
                view.peer = self.links.iter().find(|l| l.ids.contains(&id)).map(|l| {
                    if l.ids[0] == id {
                        l.ids[1]
                    } else {
                        l.ids[0]
                    }
                });
                view.melon_ds = session.tcp.as_ref().is_some_and(|tcp| tcp.melon_ds);
                view.connection = session
                    .tcp
                    .as_ref()
                    .map(|tcp| tcp.state.lock().unwrap().clone())
                    .unwrap_or(Connection::Disconnected);
                view.connection_address = session
                    .tcp
                    .as_ref()
                    .and_then(|tcp| tcp.address.lock().unwrap().clone());
                view.audio_error = self.sound.error.lock().unwrap().clone();
                view.motion_samples = session.motion_samples.iter().copied().collect();
                view.activity = session.activity.iter().copied().collect();
                view.display_enabled = session.machine.display_enabled();
            }
        }
    }
    fn poll_gamepads(&mut self) {
        let Some(gamepads) = &mut self.gamepads else {
            return;
        };
        while let Some(event) = gamepads.next_event() {
            let now = Instant::now();
            let sent = now
                .checked_sub(event.time.elapsed().unwrap_or_default())
                .unwrap_or(now);
            for link in &mut self.links {
                link.prediction = [None, None];
            }
            match event.event {
                gilrs::EventType::Disconnected => {
                    for session in self.sessions.values_mut() {
                        session.gamepads.remove(&usize::from(event.id));
                        session.queue_buttons(sent);
                    }
                }
                gilrs::EventType::ButtonPressed(button, _)
                | gilrs::EventType::ButtonReleased(button, _) => {
                    if matches!(event.event, gilrs::EventType::ButtonPressed(..)) {
                        let mut press = self.gamepad_press.lock().unwrap();
                        let next = press.map_or(1, |(id, _)| id.saturating_add(1));
                        *press = Some((next, button));
                    }
                    if let Some(session) = self.focused.and_then(|id| self.sessions.get_mut(&id)) {
                        let pressed = matches!(event.event, gilrs::EventType::ButtonPressed(..));
                        if session.paused {
                            continue;
                        }
                        let buttons = session.gamepads.entry(usize::from(event.id)).or_default();
                        if button == self.mapping[0] {
                            buttons.left = pressed;
                        }
                        if button == self.mapping[1] {
                            buttons.center = pressed;
                        }
                        if button == self.mapping[2] {
                            buttons.right = pressed;
                        }
                        session.queue_buttons(sent);
                    }
                }
                _ => (),
            }
        }
    }
}
