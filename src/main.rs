//! Read readsb `--net-json-port` and write one UART frame per position.

use std::process::ExitCode;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use clap::{Parser, Subcommand};

use trck::DEFAULT_PATH;

mod doctor;
mod pump;
mod service;
mod sys;
mod update;
mod writer;

const DEFAULT_UART: &str = "/dev/serial0";
const DEFAULT_BAUD: u32 = 115_200;
const CHECK_PAUSE: Duration = Duration::from_secs(1);
const POLL_SLICE: Duration = Duration::from_millis(200);

#[derive(Parser, Debug)]
#[command(
    about = "Send each readsb position to a UART as it arrives.",
    version,
    args_conflicts_with_subcommands = true
)]
struct Args {
    #[command(subcommand)]
    command: Option<Cmd>,
    /// readsb `--net-json-port` HOST:PORT, or - for stdin. Required unless `--check`.
    #[arg(
        long,
        required_unless_present = "check",
        conflicts_with = "check",
        value_name = "HOST:PORT|-"
    )]
    hex: Option<String>,
    #[command(flatten)]
    output: OutputArgs,
    /// Send the known frames instead of reading readsb, to check the UART.
    #[arg(long)]
    check: bool,
}

#[derive(clap::Args, Debug)]
struct OutputArgs {
    /// UART device, or - for stdout.
    #[arg(long, default_value = DEFAULT_UART)]
    uart: String,
    #[arg(long, default_value_t = DEFAULT_BAUD)]
    baud: u32,
    /// Local CSV of each position queued for UART.
    #[arg(long, default_value = DEFAULT_PATH, value_name = "PATH")]
    table: std::path::PathBuf,
    /// Honor UART REBOOT and SHUTDOWN. Off so noise on the line cannot power the Pi off.
    #[arg(long)]
    allow_power_commands: bool,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Probe this host for UART and CSV setup.
    Doctor,
    /// Replace the service binary, or this binary if the service is not installed, from GitHub Releases.
    Update(update::Args),
    /// Install and enable the systemd unit.
    InstallService {
        /// readsb `--net-json-port` HOST:PORT. Default is 127.0.0.1:30005.
        #[arg(long, value_name = "ADDR")]
        hex: Option<String>,
    },
}

#[derive(Debug)]
struct Stop {
    flag: Mutex<bool>,
    wake: Condvar,
}

impl Stop {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            flag: Mutex::new(false),
            wake: Condvar::new(),
        })
    }

    fn request(&self) {
        *self.flag.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.wake.notify_all();
    }

    fn is_set(&self) -> bool {
        *self.flag.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn install_ctrlc(stop: Arc<Stop>) {
    if ctrlc::set_handler(move || stop.request()).is_err() {
        eprintln!("could not install the interrupt handler");
    }
}

fn fail(err: impl std::fmt::Display) -> ExitCode {
    eprintln!("{err}");
    ExitCode::from(1)
}

fn main() -> ExitCode {
    let args = Args::parse();
    match args.command {
        Some(Cmd::Doctor) => return doctor::run(),
        Some(Cmd::Update(opts)) => return update::run(opts),
        Some(Cmd::InstallService { hex }) => return service::run(hex.as_deref()),
        None => {}
    }
    let stop = Stop::new();
    let table = writer::open_table(&args.output.table);
    let mut writer = match writer::open_output(
        &args.output.uart,
        args.output.baud,
        Arc::clone(&stop),
        table,
        args.output.allow_power_commands,
    ) {
        Ok(writer) => writer,
        Err(err) => return fail(format!("{err:#}")),
    };
    install_ctrlc(Arc::clone(&stop));

    if args.check {
        eprintln!(
            "check uart={} baud={} table={}",
            args.output.uart,
            args.output.baud,
            args.output.table.display()
        );
        return writer::run_check(&mut writer, &stop);
    }

    let Some(text) = args.hex.as_deref() else {
        return fail("pass --hex HOST:PORT, or --check");
    };
    eprintln!(
        "hex={text} uart={} baud={} table={}",
        args.output.uart,
        args.output.baud,
        args.output.table.display()
    );
    if text == "-" {
        return pump::run_hex_stdin(&mut writer, &stop);
    }
    let Some(addrs) = pump::resolve_addr(text) else {
        return fail(format!("hex {text}: expected host:port"));
    };
    pump::run_hex(&addrs, text, &mut writer, &stop)
}

fn sleep_until_stop(stop: &Stop, timeout: Duration) {
    let flag = stop.flag.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = stop
        .wake
        .wait_timeout_while(flag, timeout, |set| !*set)
        .unwrap_or_else(PoisonError::into_inner);
}
