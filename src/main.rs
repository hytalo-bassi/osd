//! `osd` — a tiny native Wayland OSD for keyboard-layout notifications.
//!
//! The first invocation becomes a short-lived layer-shell server; later
//! invocations hand their content to it over a per-user Unix socket and exit
//! immediately. The server exits as soon as its notification has faded out.

mod animation;
mod cli;
mod color;
mod config;
mod icon_provider;
mod icons;
mod ipc;
mod keyboard_layout;
mod level;
mod logging;
mod osd;
mod renderer;
mod sessiond;
mod wayland;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use log::{debug, error, info, warn};

use cli::{Command, USAGE};
use ipc::Delivery;
use renderer::content::Content;

fn main() -> ExitCode {
    logging::init();

    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();

    let parsed = match cli::parse(args) {
        Ok(parsed) => parsed,
        Err(err) => {
            error!("{err}");
            eprintln!();
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };

    match parsed.command {
        Command::Help => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Command::Version => {
            println!("osd {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Command::KeyboardLayout(content) => {
            if let Err(err) = run(Content::Keyboard(content), parsed.config) {
                error!("{err}");
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Command::Level(content) => {
            if let Err(err) = run(Content::Level(content), parsed.config) {
                error!("{err}");
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
    }
}

fn run(
    content: Content,
    config_override: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let home = home_dir();
    let config_path = config_override.unwrap_or_else(|| config::default_path(&home));

    let paths = ipc::SocketPaths::from_env()?;
    match ipc::deliver(&content, &paths)? {
        Delivery::Sent => {
            info!("delivered update to the running OSD");
            Ok(())
        }
        Delivery::Server(server) => {
            // Only the process that owns the surface renders, so it reads the
            // sessiond snapshot here and keeps the common update path free of
            // D-Bus calls.
            let snapshot = match sessiond::fetch() {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    warn!(
                        "sessiond configuration unavailable ({error}); \
                         using the configuration file and defaults"
                    );
                    sessiond::Snapshot::default()
                }
            };
            let (config, warnings) = config::load_with_snapshot(&config_path, &home, &snapshot);
            for warning in warnings {
                warn!("{warning}");
            }
            debug!("sessiond snapshot: {snapshot:?}");
            debug!("effective configuration: {config:?}");
            info!("loaded configuration from {}", config_path.display());
            osd::run(content, config, server)?;
            Ok(())
        }
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new("/").to_path_buf())
}
