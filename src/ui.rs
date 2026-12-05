//! Darstellung als kompaktes egui-Fenster.

use std::collections::BTreeMap;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, Layout, ProgressBar, RichText, Sense, Stroke, Vec2, ViewportCommand,
    WindowLevel,
};

use crate::model::{CpuTicks, Series, Snapshot};
use crate::remote::{Msg, RemoteHandle};

const HISTORY: usize = 150;

const GREEN: Color32 = Color32::from_rgb(80, 200, 120);
const BLUE: Color32 = Color32::from_rgb(90, 160, 255);
const YELLOW: Color32 = Color32::from_rgb(240, 200, 60);
const RED: Color32 = Color32::from_rgb(235, 80, 80);
const DIM: Color32 = Color32::from_gray(140);

enum Status {
    Connecting,
    Connected,
    Disconnected(String),
}

struct GpuHistory {
    util: Series,
    mem: Series,
}

pub struct App {
    host: String,
    rx: Receiver<Msg>,
    _remote: RemoteHandle,
    borderless: bool,
    on_top: bool,

    status: Status,
    snap: Option<Snapshot>,
    last_update: Option<Instant>,
    prev_cpu: Option<CpuTicks>,
    cpu_pct: Option<f32>,
    cpu_hist: Series,
    gpu_hist: BTreeMap<u32, GpuHistory>,
}

impl App {
    pub fn new(
        host: String,
        rx: Receiver<Msg>,
        remote: RemoteHandle,
        borderless: bool,
        on_top: bool,
    ) -> Self {
        Self {
            host,
            rx,
            _remote: remote,
            borderless,
            on_top,
            status: Status::Connecting,
            snap: None,
            last_update: None,
            prev_cpu: None,
            cpu_pct: None,
            cpu_hist: Series::new(HISTORY),
            gpu_hist: BTreeMap::new(),
        }
    }

    fn drain(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Connecting => {
                    if !matches!(self.status, Status::Connected) {
                        self.status = Status::Connecting;
                    }
                }
                Msg::Disconnected(e) => {
                    self.status = Status::Disconnected(e);
                    self.prev_cpu = None;
                }
                Msg::Snapshot(s) => {
                    self.status = Status::Connected;
                    self.ingest(*s);
                }
            }
        }
    }

    fn ingest(&mut self, snap: Snapshot) {
        if let Some(t) = snap.host.cpu_ticks {
            if let Some(prev) = &self.prev_cpu {
                self.cpu_pct = t.usage_since(prev);
                if let Some(c) = self.cpu_pct {
                    self.cpu_hist.push(c);
                }
            }
            self.prev_cpu = Some(t);
        }
        for g in &snap.gpus {
            let h = self.gpu_hist.entry(g.index).or_insert_with(|| GpuHistory {
                util: Series::new(HISTORY),
                mem: Series::new(HISTORY),
            });
            h.util.push(g.util.unwrap_or(0.0));
            h.mem.push(g.mem_frac().unwrap_or(0.0) * 100.0);
        }
        self.snap = Some(snap);
        self.last_update = Some(Instant::now());
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        let resp = ui
            .horizontal(|ui| {
                let (color, text) = match &self.status {
                    Status::Connected => (GREEN, "verbunden"),
                    Status::Connecting => (YELLOW, "verbinde…"),
                    Status::Disconnected(_) => (RED, "getrennt"),
                };
                ui.label(RichText::new("●").color(color))
                    .on_hover_text(text);
                ui.label(RichText::new(&self.host).strong());
                if let Some(t) = self.last_update {
                    let age = t.elapsed().as_secs();
                    if age >= 5 {
                        ui.label(RichText::new(format!("vor {age}s")).color(DIM).small());
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.borderless && ui.small_button("✕").on_hover_text("Beenden").clicked()
                    {
                        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                    }
                    if let Some(snap) = &self.snap {
                        if let Some(f) = snap.host.mem_frac() {
                            let total_gib =
                                snap.host.mem_total_kib.unwrap_or(0) as f32 / 1024.0 / 1024.0;
                            ui.add(
                                ProgressBar::new(f)
                                    .desired_width(70.0)
                                    .fill(bar_color(f, BLUE))
                                    .text(format!("RAM {:.0}%", f * 100.0)),
                            )
                            .on_hover_text(format!(
                                "{:.1} / {:.1} GiB",
                                f * total_gib,
                                total_gib
                            ));
                        }
                        if let Some(c) = self.cpu_pct {
                            let resp = ui.add(
                                ProgressBar::new(c / 100.0)
                                    .desired_width(70.0)
                                    .fill(bar_color(c / 100.0, GREEN))
                                    .text(format!("CPU {c:.0}%")),
                            );
                            if let Some(n) = snap.host.ncpu {
                                resp.on_hover_text(format!("{n} Kerne"));
                            }
                        }
                    }
                });
            })
            .response;

        // Rahmenloses Fenster: Kopfzeile zum Verschieben.
        if self.borderless {
            let drag = ui.interact(resp.rect, ui.scope_id().with("drag"), Sense::drag());
            if drag.drag_started() {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
        }
    }

    fn gpus(&self, ui: &mut egui::Ui) {
        let Some(snap) = &self.snap else { return };
        for g in &snap.gpus {
            egui::Frame::group(ui.style())
                .inner_margin(6.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("[{}]", g.index)).color(DIM));
                        ui.label(RichText::new(short_name(&g.name)).strong())
                            .on_hover_text(format!("{}\n{}", g.name, g.uuid));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if let Some(f) = g.fan {
                                ui.label(RichText::new(format!("🌀{f:.0}%")).color(DIM));
                            }
                            match (g.power, g.power_limit) {
                                (Some(p), Some(l)) => {
                                    ui.label(format!("{p:.0}/{l:.0} W"));
                                }
                                (Some(p), None) => {
                                    ui.label(format!("{p:.0} W"));
                                }
                                _ => {}
                            }
                            if let Some(t) = g.temp {
                                let c = if t >= 85.0 {
                                    RED
                                } else if t >= 70.0 {
                                    YELLOW
                                } else {
                                    GREEN
                                };
                                ui.label(RichText::new(format!("{t:.0}°C")).color(c));
                            }
                        });
                    });

                    let util = g.util.unwrap_or(0.0) / 100.0;
                    ui.add(
                        ProgressBar::new(util)
                            .fill(bar_color(util, GREEN))
                            .text(format!(
                                "GPU {}",
                                g.util.map_or("n/a".into(), |u| format!("{u:.0}%"))
                            )),
                    );
                    let mf = g.mem_frac().unwrap_or(0.0);
                    ui.add(ProgressBar::new(mf).fill(bar_color(mf, BLUE)).text(format!(
                        "MEM {} / {} GiB",
                        gib(g.mem_used),
                        gib(g.mem_total)
                    )));

                    if let Some(h) = self.gpu_hist.get(&g.index) {
                        sparkline(ui, &[(&h.util, GREEN), (&h.mem, BLUE)], 34.0);
                    }
                });
        }
    }

    fn processes(&self, ui: &mut egui::Ui) {
        let Some(snap) = &self.snap else { return };
        if snap.procs.is_empty() {
            ui.label(RichText::new("Keine GPU-Prozesse").color(DIM).small());
            return;
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                egui::Grid::new("procs")
                    .striped(true)
                    .spacing([10.0, 2.0])
                    .show(ui, |ui| {
                        for h in ["GPU", "PID", "USER", "VRAM", "CPU", "TIME", "COMMAND"] {
                            ui.label(RichText::new(h).color(DIM).small());
                        }
                        ui.end_row();
                        for p in &snap.procs {
                            ui.label(p.gpu_index.map_or("?".into(), |i| i.to_string()));
                            ui.label(p.pid.to_string());
                            ui.label(if p.user.is_empty() { "-" } else { &p.user });
                            ui.label(p.mem_mib.map_or("n/a".into(), |m| format!("{m:.0} MiB")));
                            ui.label(p.cpu_pct.map_or("-".into(), |c| format!("{c:.0}%")));
                            ui.label(if p.etime.is_empty() { "-" } else { &p.etime });
                            ui.label(&p.name);
                            ui.end_row();
                        }
                    });
            });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain();
        // Für die "vor Xs"-Anzeige regelmäßig neu zeichnen.
        ui.ctx().request_repaint_after(Duration::from_secs(1));

        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(ui.style()).inner_margin(8.0))
            .show(ui, |ui| {
                self.header(ui);
                ui.add_space(4.0);

                if let Status::Disconnected(e) = &self.status {
                    ui.label(RichText::new(e).color(RED).small());
                }
                if let Some(err) = self.snap.as_ref().and_then(|s| s.remote_error.as_ref()) {
                    ui.label(RichText::new(err).color(RED).small());
                }
                if self.snap.is_none() && matches!(self.status, Status::Connecting) {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("Verbinde mit {} …", self.host));
                    });
                }

                self.gpus(ui);
                ui.add_space(4.0);
                self.processes(ui);
            });

        // Kontextmenü (Rechtsklick irgendwo): always on top, beenden.
        let bg = ui.interact(ui.max_rect(), ui.scope_id().with("bg"), Sense::click());
        bg.context_menu(|ui| {
            if ui
                .checkbox(&mut self.on_top, "Immer im Vordergrund")
                .changed()
            {
                let level = if self.on_top {
                    WindowLevel::AlwaysOnTop
                } else {
                    WindowLevel::Normal
                };
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::WindowLevel(level));
            }
            if ui.button("Beenden").clicked() {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
        });
    }
}

fn bar_color(frac: f32, base: Color32) -> Color32 {
    if frac >= 0.9 {
        RED
    } else if frac >= 0.75 {
        YELLOW
    } else {
        base
    }
}

fn gib(mib: Option<f32>) -> String {
    mib.map_or("n/a".into(), |m| format!("{:.1}", m / 1024.0))
}

fn short_name(name: &str) -> &str {
    name.strip_prefix("NVIDIA ").unwrap_or(name)
}

/// Mini-Liniendiagramm (0–100 %) für mehrere Reihen.
fn sparkline(ui: &mut egui::Ui, series: &[(&Series, Color32)], height: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, Color32::from_black_alpha(60));
    for (s, color) in series {
        let n = s.values.len();
        if n < 2 {
            continue;
        }
        let step = rect.width() / (HISTORY - 1) as f32;
        let x0 = rect.right() - step * (n - 1) as f32;
        let pts: Vec<egui::Pos2> = s
            .values
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let y = rect.bottom() - (v.clamp(0.0, 100.0) / 100.0) * (rect.height() - 2.0) - 1.0;
                egui::pos2(x0 + step * i as f32, y)
            })
            .collect();
        painter.add(egui::Shape::line(pts, Stroke::new(1.5, *color)));
    }
}
