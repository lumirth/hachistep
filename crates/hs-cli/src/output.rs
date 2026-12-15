use crate::digest::sha256;
use hs_core::{diagnostic::Internals, Domain, Event, Machine, Output, StopReason, Time};
use std::{
    fs,
    io::{self, Write},
    ops::ControlFlow,
    path::Path,
};
#[derive(Default)]
pub struct Events {
    pub count: u64,
    pub lcd: u64,
    pub nv: u64,
    pub buzzer: u64,
    pub ir: u64,
    pub trace: Option<io::BufWriter<fs::File>>,
    pub trace_count: u64,
    pub trace_dropped: u64,
    pub trace_limit: u64,
    pub error: Option<io::Error>,
    pub bus_trace: bool,
    pub audio: Option<crate::audio::Capture>,
}
impl Output for Events {
    fn event(&mut self, event: Event) -> ControlFlow<()> {
        if let Some(audio) = &mut self.audio {
            if let Err(e) = audio.event(event) {
                self.error = Some(e);
            }
        }
        let is_bus = match event {
            #[cfg(feature = "trace")]
            Event::Bus { .. } => true,
            _ => false,
        };
        if !is_bus {
            self.count += 1;
        }
        match event {
            Event::LcdWrite { .. } | Event::LcdControl { .. } => self.lcd += 1,
            Event::NvCommit { .. } => self.nv += 1,
            Event::Buzzer { .. } => self.buzzer += 1,
            Event::Infrared { .. } => self.ir += 1,
            _ => {}
        }
        if is_bus && !self.bus_trace {
            return ControlFlow::Continue(());
        }
        if self.trace.is_some() && self.trace_count >= self.trace_limit {
            self.trace_dropped = self.trace_dropped.saturating_add(1);
        }
        if self.error.is_none() && self.trace_count < self.trace_limit {
            if let Some(f) = &mut self.trace {
                if let Err(e) = writeln!(f, "{:032x}\t{event:?}", event.time().raw()) {
                    self.error = Some(e);
                }
                self.trace_count += 1;
            }
        }
        if self.error.is_some() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }
    /// It stops only to abandon the run after an output failure.
    fn exact_stops(&self) -> bool {
        false
    }
}
impl Events {
    pub fn check(&mut self) -> io::Result<()> {
        if let Some(e) = self.error.take() {
            Err(e)
        } else {
            Ok(())
        }
    }
    pub fn finish(&mut self) -> io::Result<()> {
        self.check()?;
        if let Some(f) = &mut self.trace {
            f.flush()?;
            f.get_ref().sync_all()?;
        }
        Ok(())
    }
}
pub fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}
pub fn frame(m: &Machine) -> Vec<u8> {
    let mut pixels = [0u8; 6144];
    m.display(&mut pixels);
    let mut data = b"P5\n96 64\n255\n".to_vec();
    data.extend(pixels.iter().map(|v| 255 - *v));
    data
}
pub struct RunMetadata<'a> {
    pub firmware: &'a str,
    pub initial_eeprom: &'a str,
    pub initial_sensor: &'a str,
    pub initial_eeprom_status: u8,
    pub input_hash: Option<&'a str>,
    pub chunk_us: Option<u64>,
    pub start: Time,
    pub requested: Time,
    pub conditions: hs_core::Conditions,
    /// Breakpoints and watches reached, with the time of each stop.
    pub stops: &'a [(StopReason, Time)],
}
pub fn stop_text(reason: StopReason) -> String {
    match reason {
        StopReason::Breakpoint { address } => format!("breakpoint:{address:04x}"),
        StopReason::Watch { address, write } => {
            format!("{}:{address:04x}", if write { "write" } else { "read" })
        }
        StopReason::Horizon | StopReason::Output => "horizon".into(),
    }
}
fn domain(m: &Machine, domain: Domain) -> Vec<u8> {
    let mut bytes = vec![0; domain.size()];
    m.read(domain, 0, &mut bytes)
        .expect("a whole domain is in range");
    bytes
}
pub fn report(
    m: &Machine,
    e: &Events,
    wall: f64,
    metadata: &RunMetadata<'_>,
    failure: Option<&str>,
) -> String {
    let s = m.statistics();
    let c = metadata.conditions;
    let (serial_tx, serial_rx) = m.ssu_counts();
    let (calendar, since_second) = m.rtc();
    let images = m.images();
    let value = serde_json::json!({
        "schema": 2,
        "model": "hachistep-development-0.2",
        "firmware_sha256": metadata.firmware,
        "initial_eeprom_sha256": metadata.initial_eeprom,
        "initial_sensor_nv_sha256": metadata.initial_sensor,
        "initial_eeprom_status": metadata.initial_eeprom_status,
        "input_sha256": metadata.input_hash,
        "chunk_us": metadata.chunk_us,
        "initial_conditions": {
            "supply_millivolts": c.supply_millivolts,
            "temperature_millicelsius": c.temperature_millicelsius,
            "avcc_override_millivolts": c.avcc_override_millivolts,
            "battery_sense_drop_millivolts": c.battery_sense_drop_millivolts,
            "main_hz": c.clocks.main_hz,
            "watch_hz": c.clocks.watch_hz,
            "on_chip_hz": c.clocks.on_chip_hz,
        },
        "start_time_raw": metadata.start.raw().to_string(),
        "requested_time_raw": metadata.requested.raw().to_string(),
        "time_raw": m.now().raw().to_string(),
        "time_us": m.now().as_micros(),
        "wall_seconds": wall,
        "pc": m.registers().pc,
        "instruction_pc": m.instruction_pc(),
        "phase": m.phase_name(),
        "er": m.registers().er,
        "ccr": m.registers().ccr,
        "retired": m.retired(),
        "interrupt_entries": m.interrupt_entries(),
        "sleeping": m.sleeping(),
        "display_on": m.display_enabled(),
        "display_start": m.display_start_line(),
        "display_contrast": m.display_contrast(),
        "events": e.count,
        "lcd_events": e.lcd,
        "nv_commits": e.nv,
        "buzzer_events": e.buzzer,
        "ir_events": e.ir,
        "serial_tx": serial_tx,
        "serial_rx": serial_rx,
        "bus_reads": s.bus_reads,
        "bus_writes": s.bus_writes,
        "resets": s.resets,
        "ram_sha256": sha256(&domain(m, Domain::Ram)),
        "lcd_ram_sha256": sha256(&domain(m, Domain::LcdRam)),
        "eeprom_sha256": sha256(&images.eeprom[..]),
        "eeprom_status": images.eeprom_status,
        "infrared_emitting": m.infrared_emitting(),
        "buzzer": format!("{:?}", m.buzzer_drive()),
        "rtc": {
            "seconds": calendar.seconds,
            "minutes": calendar.minutes,
            "hours": calendar.hours,
            "day_of_week": calendar.day_of_week,
            "pm": calendar.pm,
            "since_second_raw": since_second.raw().to_string(),
        },
        "stops": metadata.stops.iter().map(|(reason, at)| serde_json::json!({
            "stop": stop_text(*reason),
            "time_raw": at.raw().to_string(),
        })).collect::<Vec<_>>(),
        "fault": failure,
        "trace_records": e.trace_count,
        "trace_limit": e.trace_limit,
        "trace_dropped": e.trace_dropped,
        "trace_complete": e.trace.is_some() && e.trace_dropped == 0,
    });
    // Value formatting owns JSON escaping and arbitrary-width integer output.
    format!("{value:#}\n")
}
pub fn export(m: &Machine, dir: &Path, report: &str) -> io::Result<()> {
    // Caller creates a new directory before running. Each file is create_new;
    // no existing firmware, EEPROM, status sidecar, or user output is replaced.
    for d in Domain::ALL {
        let name = match d {
            Domain::EepromStatus => "eeprom.status".into(),
            _ => format!("{}.bin", d.name()),
        };
        write_new(&dir.join(name), &domain(m, d))?;
    }
    let saved = m.snapshot().encode().map_err(io::Error::other)?;
    write_new(&dir.join("state.bin"), &saved)?;
    write_new(&dir.join("frame.pgm"), &frame(m))?;
    let drive = m.display_drive().map_err(io::Error::other)?;
    let supply = [Some(drive.voltages.target), drive.voltages.pump]
        .into_iter()
        .chain(drive.voltages.levels)
        .flat_map(|v| v.unwrap_or(u32::MAX).to_le_bytes())
        .collect::<Vec<_>>();
    let electrodes = (0..=128)
        .map(|n| drive.common_microvolts(n))
        .chain((0..128).map(|n| drive.segment_microvolts(n)))
        .flat_map(|v| v.unwrap_or(u32::MAX).to_le_bytes())
        .collect::<Vec<_>>();
    write_new(&dir.join("lcd-supply.bin"), &supply)?;
    write_new(&dir.join("lcd-drive.bin"), &electrodes)?;
    write_new(&dir.join("report.json"), report.as_bytes())
}
