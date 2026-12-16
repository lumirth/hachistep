//! CLI declarations, defaults and help share one definition.
use clap::{Args, Parser, Subcommand};
use hs_core::{Calendar, Domain, Duration, Watch};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "hachistep",
    version,
    about = "Deterministic Pokéwalker emulator core",
    arg_required_else_help = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}
#[derive(Subcommand)]
pub enum Command {
    /// Inspect input identities without advancing hardware.
    Inspect(Options),
    /// Execute to an exclusive absolute emulated horizon.
    Run(Options),
    /// Connect two devices through an optical channel.
    Link(LinkOptions),
}
#[derive(Args)]
pub struct LinkOptions {
    #[command(flatten)]
    pub run: Options,
    #[arg(long)]
    pub peer_eeprom: PathBuf,
    #[arg(long)]
    pub peer_input: Option<PathBuf>,
    /// Optical propagation delay and maximum run-ahead, in microseconds.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u64).range(1..))]
    pub delay_us: u64,
}
#[derive(Args, Clone)]
pub struct Options {
    /// Firmware image. With --load-state, optional, and checked against the
    /// state's firmware hash.
    #[arg(
        long,
        required_unless_present_any = ["load_checkpoint", "load_state"],
        conflicts_with = "load_checkpoint"
    )]
    pub firmware: Option<PathBuf>,
    #[arg(
        long,
        required_unless_present_any = ["load_checkpoint", "load_state"],
        conflicts_with_all = ["load_checkpoint", "load_state"]
    )]
    pub eeprom: Option<PathBuf>,
    /// Load a save state (docs/save-state.md). The device resumes at 1000 ms.
    #[arg(long, conflicts_with_all = ["load_checkpoint", "sensor_nv", "status", "supply_mv", "avcc_mv", "battery_drop_mv"])]
    pub load_state: Option<PathBuf>,
    /// After the run, run on to the first instant a save state can be
    /// captured, at most a second, and write it to a new file there.
    #[arg(long)]
    pub save_state: Option<PathBuf>,
    /// Restore a checkpoint: the full session, including flash and all nonvolatile contents.
    #[arg(long, conflicts_with_all = ["sensor_nv", "status", "supply_mv", "avcc_mv", "battery_drop_mv"])]
    pub load_checkpoint: Option<PathBuf>,
    /// Write a checkpoint of the final state to a new file.
    #[arg(long)]
    pub save_checkpoint: Option<PathBuf>,
    /// Exclusive absolute horizon, in milliseconds from device time zero.
    #[arg(long, default_value_t = 1000)]
    pub milliseconds: u64,
    /// Physical input CSV, with absolute device timestamps.
    #[arg(long)]
    pub input: Option<PathBuf>,
    /// New directory for display, persistent images, state and report.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// New binary PGM screenshot.
    #[arg(long)]
    pub frame: Option<PathBuf>,
    /// New product-event trace.
    #[arg(long)]
    pub trace: Option<PathBuf>,
    /// Include bus effects; requires a build with the trace feature.
    #[arg(long)]
    pub bus_trace: bool,
    #[arg(long, default_value_t = 100000)]
    pub trace_limit: u64,
    /// Optional 19-byte sensor nonvolatile image.
    #[arg(long)]
    pub sensor_nv: Option<PathBuf>,
    /// EEPROM persistent status, decimal or 0x hexadecimal.
    #[arg(long, default_value = "0", value_parser = status)]
    pub status: u8,
    #[arg(long, default_value_t = 3000)]
    pub supply_mv: u16,
    /// External AVCC fixture; defaults to the board supply.
    #[arg(long)]
    pub avcc_mv: Option<u16>,
    #[arg(long, default_value_t = 600)]
    pub battery_drop_mv: u16,
    /// Bound each host call in microseconds; otherwise advance to the requested horizon.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub chunk_us: Option<u64>,
    /// Side-effect-free final inspection at a hexadecimal address; repeatable.
    #[arg(long, value_parser = address)]
    pub peek: Vec<u16>,
    /// Edit memory before execution: DOMAIN:OFFSET:BYTES, offset and bytes in
    /// hexadecimal. Domains: flash (read-only), ram, eeprom, eeprom-status,
    /// sensor-nv, lcd-ram, lcd-icons. Repeatable.
    #[arg(long, value_parser = memory_edit)]
    pub edit: Vec<(Domain, usize, Vec<u8>)>,
    /// Set the RTC before execution: [WEEKDAY/]HH:MM:SS[.FRACTION] in
    /// 24-hour time, weekday 0 (Sunday) to 6.
    #[arg(long, value_parser = rtc)]
    pub rtc: Option<(Calendar, Duration)>,
    /// Stop before the instruction at a hexadecimal address. Repeatable.
    #[arg(long = "break", value_parser = address)]
    pub breakpoints: Vec<u16>,
    /// Stop after a CPU data access in `START[-END][:r|w|rw]`, hexadecimal.
    /// Repeatable.
    #[arg(long, value_parser = watch)]
    pub watch: Vec<Watch>,
    /// Report each stop and keep running to the horizon.
    #[arg(long = "continue")]
    pub keep_going: bool,
    /// Capture mono 48 kHz signed 16-bit audio in a new WAV file.
    #[arg(long)]
    pub audio: Option<PathBuf>,
}
fn memory_edit(text: &str) -> Result<(Domain, usize, Vec<u8>), String> {
    let mut parts = text.splitn(3, ':');
    let (Some(name), Some(offset), Some(hex)) = (parts.next(), parts.next(), parts.next()) else {
        return Err("expected DOMAIN:OFFSET:BYTES".into());
    };
    let domain = Domain::ALL
        .into_iter()
        .find(|d| d.name() == name)
        .ok_or_else(|| format!("unknown domain {name}"))?;
    let offset =
        usize::from_str_radix(offset.trim_start_matches("0x"), 16).map_err(|e| e.to_string())?;
    if hex.is_empty() || !hex.len().is_multiple_of(2) || !hex.is_ascii() {
        return Err("expected nonempty hexadecimal bytes".into());
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((domain, offset, bytes))
}
fn rtc(text: &str) -> Result<(Calendar, Duration), String> {
    let (weekday, time) = text.split_once('/').unwrap_or(("0", text));
    let (whole, fraction) = time.split_once('.').unwrap_or((time, ""));
    let fields = whole
        .split(':')
        .map(|v| v.parse::<u8>().map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let &[hours, minutes, seconds] = fields.as_slice() else {
        return Err("expected HH:MM:SS".into());
    };
    if hours > 23 || minutes > 59 || seconds > 59 {
        return Err("time out of range".into());
    }
    let bcd = |v: u8| ((v / 10) << 4) | (v % 10);
    let micros = if fraction.is_empty() {
        0
    } else if fraction.len() <= 6 && fraction.bytes().all(|b| b.is_ascii_digit()) {
        format!("{fraction:0<6}")
            .parse::<u64>()
            .map_err(|e| e.to_string())?
    } else {
        return Err("expected up to six fractional digits".into());
    };
    Ok((
        Calendar {
            seconds: bcd(seconds),
            minutes: bcd(minutes),
            hours: bcd(hours),
            day_of_week: weekday
                .parse()
                .map_err(|e: std::num::ParseIntError| e.to_string())?,
            pm: false,
        },
        Duration::from_micros(micros),
    ))
}
fn watch(text: &str) -> Result<Watch, String> {
    let (range, access) = text.split_once(':').unwrap_or((text, "rw"));
    let (start, end) = range.split_once('-').unwrap_or((range, range));
    let start = address(start).map_err(|e| e.to_string())?;
    let end = address(end).map_err(|e| e.to_string())?;
    if end < start {
        return Err("range ends before it starts".into());
    }
    let (reads, writes) = match access {
        "r" => (true, false),
        "w" => (false, true),
        "rw" => (true, true),
        _ => return Err("access is r, w or rw".into()),
    };
    Ok(Watch {
        addresses: start..=end,
        reads,
        writes,
    })
}
fn status(text: &str) -> Result<u8, std::num::ParseIntError> {
    text.strip_prefix("0x")
        .map_or_else(|| text.parse(), |hex| u8::from_str_radix(hex, 16))
}
fn address(text: &str) -> Result<u16, std::num::ParseIntError> {
    u16::from_str_radix(text.trim_start_matches("0x"), 16)
}
