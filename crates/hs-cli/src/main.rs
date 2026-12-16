//! Deterministic frontend. Input files are never overwritten.
#![recursion_limit = "256"] // Expansion depth of the report's JSON object.
mod args;
mod audio;
mod digest;
mod link;
mod output;
mod timeline;
use hs_core::{
    diagnostic::Internals, Conditions, Duration, Images, Machine, SaveOptions, StopReason, Stops,
    Time,
};
use std::{fs, io, process::ExitCode, time::Instant};
fn run() -> Result<(), Box<dyn std::error::Error>> {
    use clap::Parser;
    use std::io::Read;
    let (options, inspect, peer) = match args::Cli::parse().command {
        args::Command::Inspect(options) => (options, true, None),
        args::Command::Run(options) => (options, false, None),
        args::Command::Link(options) => (options.run.clone(), false, Some(options)),
    };
    let args::Options {
        firmware,
        eeprom,
        load_state,
        save_state,
        milliseconds,
        input: inputs,
        out: out_dir,
        frame,
        trace,
        bus_trace,
        trace_limit,
        sensor_nv,
        status,
        supply_mv,
        avcc_mv,
        battery_drop_mv,
        chunk_us: chunk,
        peek: peeks,
        edit,
        rtc,
        breakpoints,
        watch,
        keep_going,
        audio,
    } = options;
    if peer.is_some() && !(breakpoints.is_empty() && watch.is_empty()) {
        return Err("link does not support --break or --watch".into());
    }
    if bus_trace && !cfg!(feature = "trace") {
        return Err("--bus-trace requires cargo build -p hs-cli --features trace".into());
    }
    if peer.is_some() && save_state.is_some() {
        return Err("link does not capture save states".into());
    }
    let mut m = if let Some(path) = load_state {
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(16 << 20)
            .read_to_end(&mut bytes)?;
        let firmware = firmware.map(fs::read).transpose()?;
        Machine::from_save_state(&bytes, firmware.as_deref())?
    } else {
        let firmware = fs::read(firmware.ok_or("--firmware is required")?)?;
        let eeprom = fs::read(eeprom.ok_or("--eeprom is required")?)?;
        let mut images = Images::new(&firmware, &eeprom)?;
        images.eeprom_status = status;
        if let Some(path) = sensor_nv {
            images.sensor_nonvolatile = fs::read(path)?
                .try_into()
                .map_err(|_| "sensor nonvolatile image is not 19 bytes")?;
        }
        Machine::with_conditions(
            &images,
            Conditions {
                supply_millivolts: supply_mv,
                avcc_override_millivolts: avcc_mv,
                battery_sense_drop_millivolts: battery_drop_mv,
                ..Conditions::default()
            },
        )?
    };
    for (domain, offset, bytes) in edit {
        m.edit(domain, offset, &bytes)?;
    }
    if let Some((calendar, since_second)) = rtc {
        m.set_rtc(calendar, since_second)?;
    }
    let stops = Stops {
        breakpoints,
        watches: watch,
    };
    let debugging = stops != Stops::default();
    let start = m.now();
    let conditions = m.conditions();
    let initial = m.images();
    let status = initial.eeprom_status;
    let firmware_hash = m
        .firmware_origin()
        .iter()
        .map(|v| format!("{v:02x}"))
        .collect::<String>();
    let eeprom_hash = digest::sha256(&initial.eeprom[..]);
    let sensor_hash = digest::sha256(&initial.sensor_nonvolatile);
    drop(initial);
    println!(
        "firmware_sha256={firmware_hash}\neeprom_sha256={eeprom_hash}\ntime={:?}",
        m.now()
    );
    if inspect {
        return Ok(());
    }
    let end = Time::ZERO
        .checked_add(Duration::from_millis(milliseconds))
        .ok_or("time overflow")?;
    if end < m.now() {
        return Err("requested horizon precedes the loaded state".into());
    }
    let timeline_text = inputs.map(fs::read_to_string).transpose()?;
    let input_hash = timeline_text
        .as_ref()
        .map(|text| digest::sha256(text.as_bytes()));
    let changes = timeline_text
        .as_deref()
        .map(timeline::parse)
        .transpose()?
        .unwrap_or_default();
    if let Some(dir) = &out_dir {
        fs::create_dir(dir)?;
    }
    let trace = trace
        .map(|p| {
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(p)
                .map(io::BufWriter::new)
        })
        .transpose()?;
    let mut events = output::Events {
        trace,
        trace_limit,
        bus_trace,
        ..Default::default()
    };
    if let Some(path) = &audio {
        events.audio = Some(audio::Capture::new(&m, path)?);
    }
    let wall = Instant::now();
    let mut failure = None;
    let mut cursor = changes.partition_point(|input| input.at < m.now());
    let mut reached = Vec::new();
    if let Some(options) = peer {
        link::run(&mut m, &mut events, &changes, end, &options)?;
    } else {
        while m.now() < end {
            let to = match chunk {
                Some(chunk) => m
                    .now()
                    .checked_add(Duration::from_micros(chunk))
                    .ok_or("time overflow")?
                    .min(end),
                None => end,
            };
            let mut stop = cursor;
            while stop < changes.len() && changes[stop].at < to {
                stop += 1;
            }
            let inputs = &changes[cursor..stop];
            let run = if debugging {
                m.debugger().run_until(to, inputs, &mut events, &stops)
            } else {
                m.run_until(to, inputs, &mut events)
            };
            match run {
                Ok(result) => {
                    cursor += result.inputs_consumed;
                    if !matches!(result.reason, StopReason::Horizon | StopReason::Output) {
                        println!(
                            "stop={} time={:?}",
                            output::stop_text(result.reason),
                            m.now()
                        );
                        reached.push((result.reason, m.now()));
                        if !keep_going {
                            events.check()?;
                            break;
                        }
                    }
                }
                Err(e) => {
                    failure = Some(e);
                    break;
                }
            }
            events.check()?;
        }
    }
    let state = match save_state {
        Some(path) if failure.is_none() => {
            Some((path, capture(&mut m, &changes[cursor..], &mut events, end)?))
        }
        _ => None,
    };
    let elapsed = wall.elapsed().as_secs_f64();
    events.finish()?;
    if audio.is_some() {
        events
            .audio
            .take()
            .ok_or("missing audio renderer")?
            .finish(m.now())?;
    }
    let failure_message = failure.as_ref().map(ToString::to_string);
    let report = output::report(
        &m,
        &events,
        elapsed,
        &output::RunMetadata {
            firmware: &firmware_hash,
            initial_eeprom: &eeprom_hash,
            initial_sensor: &sensor_hash,
            initial_eeprom_status: status,
            input_hash: input_hash.as_deref(),
            chunk_us: chunk,
            start,
            requested: end,
            conditions,
            stops: &reached,
        },
        failure_message.as_deref(),
    );
    if let Some((path, state)) = state {
        output::write_new(&path, &state)?;
        println!("save_state_time={:?}", m.now());
    }
    if let Some(path) = frame {
        output::write_new(&path, &output::frame(&m))?;
    }
    if let Some(dir) = out_dir {
        output::export(&m, &dir, &report)?;
    }
    println!("time={:?} wall_seconds={elapsed:.6} pc={:04x} instruction_pc={:04x} phase={} retired={} interrupts={} sleeping={} display_on={} display_start={}",
        m.now(),m.registers().pc,m.instruction_pc(),m.phase_name(),m.retired(),m.interrupt_entries(),m.sleeping(),m.display_enabled(),m.display_start_line());
    println!(
        "events={} lcd={} nv_commits={} buzzer={} infrared={} serial={:?} statistics={:?}",
        events.count,
        events.lcd,
        events.nv,
        events.buzzer,
        events.ir,
        m.ssu_counts(),
        m.statistics()
    );
    println!("er={:08x?} ccr={:02x}", m.registers().er, m.registers().ccr);
    for a in peeks {
        println!("peek_{a:04x}={:?}", m.peek(a));
    }
    if let Some(e) = failure {
        return Err(e.into());
    }
    Ok(())
}
/// A save state where the run ended. After a stop, only that instant will
/// do; after the horizon, run on to the first instant one can be captured,
/// applying inputs scheduled meanwhile.
fn capture(
    m: &mut Machine,
    inputs: &[hs_core::TimedInput],
    events: &mut output::Events,
    end: Time,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let options = SaveOptions::default();
    if m.now() < end {
        return Ok(m.save_state(&options)?);
    }
    let limit = m
        .now()
        .checked_add(Duration::from_millis(1000))
        .ok_or("time overflow")?;
    let (_, state) = m.run_to_save_state(limit, inputs, events, &options)?;
    events.check()?;
    Ok(state.ok_or("the device stayed busy for a second past the horizon")?)
}
fn main() -> ExitCode {
    let r = run();
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
