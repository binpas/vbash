// SPDX-License-Identifier: GPL-3.0-only

#![cfg_attr(windows, windows_subsystem = "windows")]

mod midi;
mod osc;
mod session;
mod ui;
mod update;
mod watch;

use std::{path::PathBuf, process::ExitCode};

const USAGE: &str = "Usage: vbash [PATCH.vbash]\n       vbash --check-media   lists the GStreamer elements vbash needs; exits 1 if any is missing";

fn main() -> ExitCode {
    // SAFETY: first thing in main, before any thread starts.
    unsafe { vbash_engine::gst_runtime::use_bundled_gstreamer() };
    let mut args = std::env::args_os().skip(1);
    let patch = match (args.next(), args.next()) {
        (None, _) => None,
        (Some(arg), None) if arg == "--help" || arg == "-h" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        (Some(arg), None) if arg == "--check-media" => {
            return match vbash_engine::gst_runtime::check_media() {
                Ok(report) => { print!("{report}"); ExitCode::SUCCESS }
                Err(report) => { print!("{report}"); ExitCode::FAILURE }
            };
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
