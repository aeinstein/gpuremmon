#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod desktop;
mod model;
mod procinfo;
mod remote;
mod theme;
mod ui;
mod winpos;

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
    #[arg(long, conflicts_with = "widget")]
    on_top: bool,

    /// Desktop-Widget: randlos, immer ganz unten, ohne Taskleisteneintrag,
    /// übersteht „Desktop anzeigen“; Position wird gespeichert
    /// (Windows, macOS, Linux/X11 – nicht unter Wayland)
    #[arg(long)]
    widget: bool,

    /// Fensterposition X,Y (fixiert das Fenster)
    #[arg(long, value_parser = parse_pair, value_name = "X,Y")]
    pos: Option<[f32; 2]>,

    /// Fenstergröße B,H
    #[arg(long, value_parser = parse_pair, value_name = "B,H")]
    size: Option<[f32; 2]>,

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

fn parse_pair(s: &str) -> Result<[f32; 2], String> {
    let (a, b) = s
        .split_once([',', 'x', 'X'])
        .ok_or_else(|| format!("erwartet zwei Zahlen, z. B. 100,200: {s}"))?;
    let p = |v: &str| v.trim().parse::<f32>().map_err(|e| format!("{v}: {e}"));
    Ok([p(a)?, p(b)?])
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let interval = args.interval.clamp(0.5, 60.0);
    let borderless = args.borderless || args.widget;

    // Vorrang: CLI > gespeichert (nur Widget-Modus) > Standard
    let saved = if args.widget {
        winpos::load(&args.host)
    } else {
        None
    };
    let pos = args.pos.or(saved.map(|s| s.pos));
    let size = args
        .size
        .or(saved.map(|s| s.size))
        .unwrap_or([520.0, 700.0]);
    let locked = args.pos.is_some() || saved.is_some_and(|s| s.locked);

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(format!("GPU – {}", args.host))
        .with_inner_size(size)
        .with_min_inner_size([320.0, 200.0])
        .with_decorations(!borderless);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")) {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }
    if let Some(p) = pos {
        viewport = viewport.with_position(p);
    }
    if args.on_top {
        viewport = viewport.with_always_on_top();
    }
    if args.widget {
        viewport = viewport
            .with_taskbar(false)
            .with_active(false)
            .with_resizable(!locked);
        #[cfg(not(windows))]
        {
            viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
        // X11: Desktop-Fenstertyp → unten, auf allen Arbeitsflächen, nicht in der
        // Taskleiste, von „Desktop anzeigen“ unberührt. (Wayland ignoriert das.)
        #[cfg(target_os = "linux")]
        {
            viewport = viewport.with_window_type(egui::X11WindowType::Desktop);
        }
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
            if args.widget {
                desktop::attach(cc);
            }
            let (tx, rx) = mpsc::channel();
            let ctx = cc.egui_ctx.clone();
            let handle = remote::spawn(cfg, tx, move || ctx.request_repaint());
            Ok(Box::new(ui::App::new(
                args.host,
                interval,
                rx,
                handle,
                ui::WindowMode {
                    borderless,
                    on_top: args.on_top,
                    widget: args.widget,
                    locked,
                },
            )))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}
