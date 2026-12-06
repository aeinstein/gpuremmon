#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod model;
mod procinfo;
mod remote;
mod theme;
mod ui;

use std::sync::mpsc;

use clap::Parser;
use eframe::egui;

/// Mini-GPU-Monitor (nvitop-artig) für einen Remote-Host via SSH + nvidia-smi.
#[derive(Parser, Debug)]
#[command(version, about)]
struct Args {
    /// SSH-Ziel (Host-Alias aus ~/.ssh/config oder user@host)
    #[arg(long, short = 'H', default_value = "kimmy")]
    host: String,

    /// Abfrageintervall in Sekunden
    #[arg(long, short, default_value_t = 2.0)]
    interval: f32,

    /// Fenster immer im Vordergrund
    #[arg(long)]
    on_top: bool,

    /// Fenster ohne Rahmen/Titelleiste (Verschieben über die Kopfzeile)
    #[arg(long)]
    borderless: bool,

    /// Farbschema: system, light oder dark
    #[arg(long, default_value = "system", value_parser = ["system", "light", "dark"])]
    theme: String,

    /// Pfad zum ssh-Programm
    #[arg(long, default_value = "ssh")]
    ssh: String,

    /// Zusätzliche Argumente für ssh (mehrfach möglich), z. B. --ssh-arg=-p --ssh-arg=2222
    #[arg(long = "ssh-arg", allow_hyphen_values = true)]
    ssh_args: Vec<String>,
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let interval = args.interval.clamp(0.5, 60.0);

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(format!("GPU – {}", args.host))
        .with_inner_size([520.0, 700.0])
        .with_min_inner_size([320.0, 200.0])
        .with_decorations(!args.borderless);
    if args.on_top {
        viewport = viewport.with_always_on_top();
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let cfg = remote::RemoteConfig {
        host: args.host.clone(),
        interval_secs: interval,
        ssh_bin: args.ssh,
        ssh_args: args.ssh_args,
    };

    eframe::run_native(
        "gpuremmon",
        options,
        Box::new(move |cc| {
            let pref = match args.theme.as_str() {
                "light" => egui::ThemePreference::Light,
                "dark" => egui::ThemePreference::Dark,
                _ => egui::ThemePreference::System,
            };
            cc.egui_ctx.set_theme(pref);
            theme::install_fonts(&cc.egui_ctx);
            theme::apply_visuals(&cc.egui_ctx);
            let (tx, rx) = mpsc::channel();
            let ctx = cc.egui_ctx.clone();
            let handle = remote::spawn(cfg, tx, move || ctx.request_repaint());
            Ok(Box::new(ui::App::new(
                args.host,
                interval,
                rx,
                handle,
                args.borderless,
                args.on_top,
            )))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}
