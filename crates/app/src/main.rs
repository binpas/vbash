// SPDX-License-Identifier: GPL-3.0-only

#![cfg_attr(windows, windows_subsystem = "windows")]

mod midi;
mod osc;
mod session;
mod ui;
mod watch;

use std::{path::PathBuf, process::ExitCode};

const USAGE: &str = "Usage: vbash [PATCH.vbash]";

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let patch = match (args.next(), args.next()) {
        (None, _) => None,
        (Some(arg), None) if arg == "--help" || arg == "-h" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        (Some(path), None) => Some(PathBuf::from(path)),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    ui::run(patch);
    ExitCode::SUCCESS
}
