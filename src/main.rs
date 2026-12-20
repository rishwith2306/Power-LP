mod hardware;
mod ui;

use clap::Parser;
use hardware::{apply_settings, probe_capabilities, PowerSettings};
use std::process::ExitCode;

#[derive(Parser, Debug)]
#[command(
    name = "power-lp",
    version,
    about = "Native Linux power telemetry & hardware kill-switch GUI"
)]
struct Cli {
    /// Privileged helper mode: apply a JSON PowerSettings payload to /sys (invoked via pkexec).
    #[arg(long, value_name = "JSON")]
    apply: Option<String>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    if let Some(json_payload) = cli.apply {
        let settings: PowerSettings = match serde_json::from_str(&json_payload) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Invalid JSON payload: {}", e);
                return ExitCode::FAILURE;
            }
        };
        let caps = probe_capabilities();
        match apply_settings(&settings, &caps) {
            Ok(logs) => {
                if logs.is_empty() {
                    println!("No matching hardware controls to update.");
                } else {
                    println!("{}", logs.join(" | "));
                }
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("{}", err);
                return ExitCode::FAILURE;
            }
        }
    }

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([760.0, 820.0])
            .with_min_inner_size([560.0, 520.0]),
        ..Default::default()
    };

    match eframe::run_native(
        "Power-LP — Linux Power & Hardware Control",
        options,
        Box::new(|cc| Ok(Box::new(ui::PowerLpApp::new(cc)))),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("GUI error: {}", e);
            ExitCode::FAILURE
        }
    }
}
