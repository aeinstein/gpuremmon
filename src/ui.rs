//! Darstellung im Stil der voicedb-GPU-Seite: GPU-Abschnitt mit vier Kacheln
//! (Auslastung, VRAM, Leistung, Temperatur – je Wert, Balken, Verlaufslinie),
//! Host-Kacheln und Prozesstabelle.

use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontFamily, FontId, Label, Layout, Margin, RichText, Sense,
    Stroke, TextStyle, Vec2, ViewportCommand, WindowLevel,
};

use crate::desktop;
use crate::model::{CpuTicks, DiskTicks, GpuInfo, GpuProcess, Series, Snapshot};
use crate::remote::{Msg, RemoteHandle};
use crate::theme::{self, Pal, SEMIBOLD};
use crate::winpos::{self, Saved};

const HINT_UTIL: &str = "Anteil der Zeit, in der im letzten Messintervall ein Kernel auf der GPU lief \
(nvidia-smi utilization.gpu) — kein Maß für die Auslastung der Rechenwerke.";
const HINT_MEM: &str = "Belegter Grafikspeicher (VRAM) über alle Prozesse.";
const HINT_POWER: &str = "Aktuelle Leistungsaufnahme / Leistungslimit der Karte.";
const HINT_TEMP: &str = "GPU-Kerntemperatur.";
const HINT_CPU: &str = "CPU-Auslastung des Hosts über alle Kerne (/proc/stat).";
const HINT_RAM: &str = "Belegter Arbeitsspeicher des Hosts (MemTotal − MemAvailable).";
const HINT_SWAP: &str = "Belegter Auslagerungsspeicher des Hosts (SwapTotal − SwapFree).";
const HINT_IO: &str = "Datenträger-Durchsatz Lesen / Schreiben, summiert über die physischen \
Datenträger (/proc/diskstats; ohne loop, md, dm). Verlauf: Lesen blau, Schreiben gelb, \
automatisch skaliert.";

/// Zeilenhöhe in der Prozesstabelle (zwei Zeilen je Prozess)
const LINE_H: f32 = 17.0;

enum Status {
    Connecting,
    Connected,
    Disconnected(String),
}

struct GpuHistory {
    util: Series,
    mem: Series,
    power: Series,
    temp: Series,
}

/// Fensterverhalten (aus der Kommandozeile)
pub struct WindowMode {
    pub borderless: bool,
    pub on_top: bool,
    /// Desktop-Widget-Modus (Position wird gespeichert)
    pub widget: bool,
    /// Position/Größe gesperrt
    pub locked: bool,
}

pub struct App {
    host: String,
    interval: f32,
    rx: Receiver<Msg>,
    _remote: RemoteHandle,
    borderless: bool,
    on_top: bool,
    widget: bool,
    locked: bool,
    /// Zuletzt gesehene Fenstergeometrie und Zeitpunkt der letzten Änderung
    geom: Option<Saved>,
    geom_dirty: Option<Instant>,
    history_len: usize,

    status: Status,
    snap: Option<Snapshot>,
    last_update: Option<Instant>,
    prev_cpu: Option<CpuTicks>,
    prev_disk: Option<DiskTicks>,
    /// CPU-Ticks je PID und Zeitpunkt der letzten Prozessmessung
    prev_proc_ticks: HashMap<u32, u64>,
    prev_proc_uptime: Option<f64>,
    /// Lesen/Schreiben in Byte/s
    disk_rate: Option<(f64, f64)>,
    swap_hist: Series,
    /// Durchsatz in MB/s
    io_read_hist: Series,
    io_write_hist: Series,
    cpu_pct: Option<f32>,
    cpu_hist: Series,
    ram_hist: Series,
    gpu_hist: BTreeMap<u32, GpuHistory>,
    /// GPU-Auslastung je (GPU, PID)
    proc_hist: BTreeMap<(Option<u32>, u32), Series>,
}

impl App {
    pub fn new(
        host: String,
        interval: f32,
        rx: Receiver<Msg>,
        remote: RemoteHandle,
        mode: WindowMode,
    ) -> Self {
        // Verlauf: letzte Stunde.
        let history_len = ((3600.0 / interval).round() as usize).clamp(60, 7200);
        Self {
            host,
            interval,
            rx,
            _remote: remote,
            borderless: mode.borderless,
            on_top: mode.on_top,
            widget: mode.widget,
            locked: mode.locked,
            geom: None,
            geom_dirty: None,
            history_len,
            status: Status::Connecting,
            snap: None,
            last_update: None,
            prev_cpu: None,
            prev_disk: None,
            prev_proc_ticks: HashMap::new(),
            prev_proc_uptime: None,
            disk_rate: None,
            swap_hist: Series::new(history_len),
            io_read_hist: Series::new(history_len),
            io_write_hist: Series::new(history_len),
            cpu_pct: None,
            cpu_hist: Series::new(history_len),
            ram_hist: Series::new(history_len),
            gpu_hist: BTreeMap::new(),
            proc_hist: BTreeMap::new(),
        }
    }

    /// Widget-Modus: Fenstergeometrie beobachten und nach kurzer Ruhe speichern.
    fn track_geometry(&mut self, ctx: &egui::Context) {
        if !self.widget {
            return;
        }
        let (outer, inner) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().inner_rect));
        let (Some(outer), Some(inner)) = (outer, inner) else {
            return;
        };
        let now = Saved {
            pos: [outer.min.x, outer.min.y],
            size: [inner.width(), inner.height()],
            locked: self.locked,
        };
        match self.geom {
            None => self.geom = Some(now),
            Some(g) if g != now => {
                self.geom = Some(now);
                self.geom_dirty = Some(Instant::now());
            }
            _ => {}
        }
        if let Some(t) = self.geom_dirty {
            if t.elapsed() >= Duration::from_secs(1) {
                self.save_geometry();
            } else {
                ctx.request_repaint_after(Duration::from_millis(300));
            }
        }
    }

    fn save_geometry(&mut self) {
        if let Some(g) = self.geom {
            winpos::save(&self.host, &g);
        }
        self.geom_dirty = None;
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
                    self.prev_disk = None;
                    self.prev_proc_ticks.clear();
                    self.prev_proc_uptime = None;
                }
                Msg::Snapshot(s) => {
                    self.status = Status::Connected;
                    self.ingest(*s);
                }
            }
        }
    }

    fn ingest(&mut self, mut snap: Snapshot) {
        self.proc_cpu(&mut snap);
        if let Some(t) = snap.host.cpu_ticks {
            if let Some(prev) = &self.prev_cpu {
                self.cpu_pct = t.usage_since(prev);
                if let Some(c) = self.cpu_pct {
                    self.cpu_hist.push(c);
                }
            }
            self.prev_cpu = Some(t);
        }
        if let Some(f) = snap.host.mem_frac() {
            self.ram_hist.push(f * 100.0);
        }
        if let Some(f) = snap.host.swap_frac() {
            self.swap_hist.push(f * 100.0);
        }
        if let Some(d) = snap.host.disk {
            if let Some(prev) = &self.prev_disk {
                self.disk_rate = d.rate_since(prev);
                if let Some((r, w)) = self.disk_rate {
                    self.io_read_hist.push((r / 1e6) as f32);
                    self.io_write_hist.push((w / 1e6) as f32);
                }
            }
            self.prev_disk = Some(d);
        }
        let n = self.history_len;
        for g in &snap.gpus {
            let h = self.gpu_hist.entry(g.index).or_insert_with(|| GpuHistory {
                util: Series::new(n),
                mem: Series::new(n),
                power: Series::new(n),
                temp: Series::new(n),
            });
            h.util.push(g.util.unwrap_or(0.0));
            h.mem.push(g.mem_frac().unwrap_or(0.0) * 100.0);
            h.power.push(match (g.power, g.power_limit) {
                (Some(p), Some(l)) if l > 0.0 => p / l * 100.0,
                (Some(p), _) => p / 6.0, // ohne Limit: Skala 0–600 W
                _ => 0.0,
            });
            h.temp.push(g.temp.unwrap_or(0.0));
        }
        // Verlauf beendeter Prozesse verwerfen (nicht bei einem nvidia-smi-Aussetzer).
        if snap.remote_error.is_none() {
            self.proc_hist
                .retain(|key, _| snap.procs.iter().any(|p| (p.gpu_index, p.pid) == *key));
        }
        for p in &snap.procs {
            if let Some(sm) = p.sm_pct {
                self.proc_hist
                    .entry((p.gpu_index, p.pid))
                    .or_insert_with(|| Series::new(n))
                    .push(sm);
            }
        }
        self.snap = Some(snap);
        self.last_update = Some(Instant::now());
    }

    /// Aktuelle CPU-Last je Prozess aus dem Zuwachs der CPU-Zeit seit der letzten Messung
    /// (`ps pcpu` wäre nur der Mittelwert über die gesamte Laufzeit).
    fn proc_cpu(&mut self, snap: &mut Snapshot) {
        let now = snap.host.proc_uptime;
        let dt = match (now, self.prev_proc_uptime) {
            (Some(n), Some(p)) if n > p => Some(n - p),
            _ => None,
        };
        let tck = f64::from(snap.host.clk_tck.unwrap_or(100));
        for p in &mut snap.procs {
            if let (Some(t), Some(dt), Some(prev)) =
                (p.cpu_ticks, dt, self.prev_proc_ticks.get(&p.pid))
            {
                p.cpu_pct = t
                    .checked_sub(*prev)
                    .map(|d| (d as f64 / tck / dt * 100.0) as f32);
            }
        }
        self.prev_proc_ticks = snap
            .procs
            .iter()
            .filter_map(|p| Some((p.pid, p.cpu_ticks?)))
            .collect();
        self.prev_proc_uptime = now;
    }

    // -----------------------------------------------------------------------

    fn top_line(&mut self, ui: &mut egui::Ui, p: &Pal) {
        let resp = ui
            .horizontal(|ui| {
                let (dot, hover) = match &self.status {
                    Status::Connected => (p.emerald, "verbunden"),
                    Status::Connecting => (p.amber, "verbinde …"),
                    Status::Disconnected(_) => (p.rose, "getrennt"),
                };
                ui.label(RichText::new("●").color(dot).size(11.0))
                    .on_hover_text(hover);
                ui.label(semibold(&self.host, 13.0, p.heading));
                let mut info = format!(
                    "alle {} s aktualisiert · Verlauf: letzte Stunde",
                    fmt_num(self.interval)
                );
                if let Some(t) = self.last_update {
                    let age = t.elapsed().as_secs();
                    if age as f32 > self.interval * 2.5 + 1.0 {
                        info = format!("Stand vor {age} s · {info}");
                    }
                }
                ui.add(Label::new(RichText::new(info).size(12.0).color(p.muted)).truncate());

                if self.borderless {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new(RichText::new("✕").color(p.muted)).frame(false))
                            .on_hover_text("Beenden")
                            .clicked()
                        {
                            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                        }
                    });
                }
            })
            .response;

        if self.borderless && !self.locked {
            let drag = ui.interact(resp.rect, ui.scope_id().with("drag"), Sense::drag());
            handle_drag(
                ui.ctx(),
                &drag,
                desktop::Drag::BeginMove,
                ViewportCommand::StartDrag,
            );
        }
    }

    /// Griff zum Vergrößern in der unteren rechten Ecke (randloses Fenster).
    fn resize_grip(&self, ctx: &egui::Context, p: &Pal) {
        const G: f32 = 16.0;
        egui::Area::new(egui::Id::unique("resize_grip"))
            .order(egui::Order::Foreground)
            .fixed_pos(ctx.content_rect().max - Vec2::splat(G))
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(Vec2::splat(G), Sense::drag());
                let resp = resp
                    .on_hover_cursor(egui::CursorIcon::ResizeNwSe)
                    .on_hover_text("Größe ändern");
                let color = if resp.hovered() || resp.dragged() {
                    p.text
                } else {
                    p.muted
                };
                for i in 1..=3 {
                    let o = i as f32 * 4.0;
                    ui.painter().line_segment(
                        [
                            egui::pos2(rect.max.x - o, rect.max.y - 2.0),
                            egui::pos2(rect.max.x - 2.0, rect.max.y - o),
                        ],
                        Stroke::new(1.2, color),
                    );
                }
                handle_drag(
                    ctx,
                    &resp,
                    desktop::Drag::BeginResize,
                    ViewportCommand::BeginResize(egui::viewport::ResizeDirection::SouthEast),
                );
            });
    }

    fn gpu_section(&self, ui: &mut egui::Ui, p: &Pal, g: &GpuInfo) {
        let h = self.gpu_hist.get(&g.index);
        section(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.add(
                    Label::new(semibold(
                        &format!("GPU {} · {}", g.index, g.name),
                        14.0,
                        p.text,
                    ))
                    .truncate(),
                )
                .on_hover_text(&g.uuid);
                if let Some(f) = g.fan {
                    ui.label(
                        RichText::new(format!("Lüfter {f:.0} %"))
                            .size(14.0)
                            .color(p.muted),
                    );
                }
            });

            let tiles = [
                Tile {
                    label: "Auslastung",
                    hint: HINT_UTIL,
                    value: g.util.map_or("–".into(), |u| format!("{u:.0} %")),
                    frac: g.util.map(|u| u / 100.0),
                    series: h.map(|h| (&h.util, p.sky)).into_iter().collect(),
                    scale: 100.0,
                },
                Tile {
                    label: "VRAM",
                    hint: HINT_MEM,
                    value: gib_of(g.mem_used, g.mem_total),
                    frac: g.mem_frac(),
                    series: h.map(|h| (&h.mem, p.violet)).into_iter().collect(),
                    scale: 100.0,
                },
                Tile {
                    label: "Leistung",
                    hint: HINT_POWER,
                    value: match g.power {
                        None => "–".into(),
                        Some(pw) => format!(
                            "{pw:.0} / {} W",
                            g.power_limit.map_or("?".into(), |l| format!("{l:.0}"))
                        ),
                    },
                    frac: match (g.power, g.power_limit) {
                        (Some(pw), Some(l)) if l > 0.0 => Some(pw / l),
                        _ => None,
                    },
                    series: h.map(|h| (&h.power, p.amber)).into_iter().collect(),
                    scale: 100.0,
                },
                Tile {
                    label: "Temperatur",
                    hint: HINT_TEMP,
                    value: g.temp.map_or("–".into(), |t| format!("{t:.0} °C")),
                    frac: g.temp.map(|t| t / 100.0),
                    series: h.map(|h| (&h.temp, p.rose)).into_iter().collect(),
                    scale: 100.0,
                },
            ];
            tile_grid(ui, p, &tiles, self.history_len);
        });
    }

    fn host_section(&self, ui: &mut egui::Ui, p: &Pal, snap: &Snapshot) {
        let host = &snap.host;
        section(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.label(semibold(&format!("Host · {}", self.host), 14.0, p.text));
                if let Some(n) = host.ncpu {
                    ui.label(
                        RichText::new(format!("{n} Kerne"))
                            .size(14.0)
                            .color(p.muted),
                    );
                }
            });
            let total = host.mem_total_kib.map(|k| k as f32 / 1024.0);
            let used = match (host.mem_total_kib, host.mem_avail_kib) {
                (Some(t), Some(a)) => Some(t.saturating_sub(a) as f32 / 1024.0),
                _ => None,
            };
            let swap_total = host.swap_total_kib.map(|k| k as f32 / 1024.0);
            let swap_used = match (host.swap_total_kib, host.swap_free_kib) {
                (Some(t), Some(f)) => Some(t.saturating_sub(f) as f32 / 1024.0),
                _ => None,
            };
            let tiles = [
                Tile {
                    label: "CPU",
                    hint: HINT_CPU,
                    value: self.cpu_pct.map_or("–".into(), |c| format!("{c:.0} %")),
                    frac: self.cpu_pct.map(|c| c / 100.0),
                    series: vec![(&self.cpu_hist, p.emerald)],
                    scale: 100.0,
                },
                Tile {
                    label: "RAM",
                    hint: HINT_RAM,
                    value: gib_of(used, total),
                    frac: host.mem_frac(),
                    series: vec![(&self.ram_hist, p.violet)],
                    scale: 100.0,
                },
                Tile {
                    label: "Swap",
                    hint: HINT_SWAP,
                    value: gib_of(swap_used, swap_total),
                    frac: host.swap_frac(),
                    series: vec![(&self.swap_hist, p.rose)],
                    scale: 100.0,
                },
                Tile {
                    label: "Disk-IO",
                    hint: HINT_IO,
                    value: self.disk_rate.map_or("–".into(), |(r, w)| rate_pair(r, w)),
                    frac: None,
                    series: vec![(&self.io_read_hist, p.sky), (&self.io_write_hist, p.amber)],
                    scale: self
                        .io_read_hist
                        .values
                        .iter()
                        .chain(&self.io_write_hist.values)
                        .fold(1.0, |m, v| m.max(*v)),
                },
            ];
            tile_grid(ui, p, &tiles, self.history_len);
        });
    }

    fn process_table(&self, ui: &mut egui::Ui, p: &Pal, snap: &Snapshot) {
        card(ui, p, Margin::same(12), |ui| {
            ui.label(semibold("Prozesse auf der GPU", 13.0, p.text));
            ui.add_space(2.0);

            // Spalten (Kürzel, Überschrift, Breite – 0 = Rest, rechtsbündig)
            let mut cols: Vec<(Col, &str, f32, bool)> = vec![
                (Col::Pid, "PID", 60.0, false),
                (Col::Gpu, "GPU", 32.0, false),
                (Col::User, "NUTZER", 80.0, false),
                (Col::Cmd, "MODELL / BEFEHL", 0.0, false),
                (Col::Util, "AUSLASTUNG", 96.0, false),
                (Col::Cpu, "CPU", 44.0, true),
                (Col::Vram, "VRAM", 68.0, true),
                (Col::Time, "LAUFZEIT", 76.0, true),
            ];
            let spacing = 8.0;
            let avail = ui.available_width();
            let rest_of = |cols: &[(Col, &str, f32, bool)]| {
                avail - cols.iter().map(|c| c.2).sum::<f32>() - spacing * (cols.len() - 1) as f32
            };
            // Bei nur einer GPU ist die GPU-Spalte überflüssig; bei wenig Platz
            // fallen nacheinander CPU, Nutzer, Laufzeit und PID weg.
            if snap.gpus.len() <= 1 {
                cols.retain(|c| c.0 != Col::Gpu);
            }
            for drop in [Col::Cpu, Col::User, Col::Time, Col::Pid] {
                if rest_of(&cols) < 120.0 {
                    cols.retain(|c| c.0 != drop);
                }
            }
            let rest = rest_of(&cols).max(40.0);
            let widths: Vec<f32> = cols
                .iter()
                .map(|c| if c.2 == 0.0 { rest } else { c.2 })
                .collect();
            let right: Vec<bool> = cols.iter().map(|c| c.3).collect();

            ui.spacing_mut().item_spacing = egui::vec2(spacing, 0.0);
            table_row(ui, &widths, spacing, 22.0, |ui, i, rect| {
                let text = RichText::new(cols[i].1).size(11.5).color(p.muted);
                text_cell(ui, rect, right[i], text);
            });

            if snap.procs.is_empty() {
                hline(ui, p);
                ui.add_space(4.0);
                ui.label(
                    RichText::new("kein Prozess auf der GPU")
                        .size(13.0)
                        .color(p.faint),
                );
                return;
            }
            for proc in &snap.procs {
                hline(ui, p);
                let hist = self.proc_hist.get(&(proc.gpu_index, proc.pid));
                table_row(ui, &widths, spacing, 2.0 * LINE_H + 6.0, |ui, i, rect| {
                    let rect = rect.shrink2(Vec2::new(0.0, 3.0));
                    let (line1, line2) = rect.split_top_bottom_at_fraction(0.5);
                    let text = match cols[i].0 {
                        Col::Cmd => {
                            let (a, b) = describe(proc, p);
                            text_cell(ui, line2, false, b);
                            a
                        }
                        Col::Util => {
                            util_cell(ui, p, line1, line2, proc.sm_pct, hist, self.history_len);
                            return;
                        }
                        Col::Pid => mono(&proc.pid.to_string(), p.text),
                        Col::Gpu => mono(
                            &proc.gpu_index.map_or("–".into(), |i| i.to_string()),
                            p.text,
                        ),
                        Col::User => mono(or_dash(&proc.user), p.text),
                        Col::Cpu => mono(&percent(proc.cpu_pct), p.text),
                        Col::Vram => mono(&gib(proc.mem_mib), p.text),
                        Col::Time => mono(or_dash(&proc.etime), p.text),
                    };
                    text_cell(ui, line1, right[i], text);
                })
                .on_hover_text(proc_tooltip(proc));
            }
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain();
        self.track_geometry(ui.ctx());
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        let p = theme::pal(ui.ctx().theme());

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(Margin::same(12)))
            .show(ui, |ui| {
                // Kontextmenü (Rechtsklick auf freie Fläche); vor dem Inhalt registriert,
                // damit die Widgets darüber Vorrang haben.
                let bg = ui.interact(ui.max_rect(), ui.scope_id().with("bg"), Sense::click());
                bg.context_menu(|ui| {
                    if self.widget {
                        if ui.checkbox(&mut self.locked, "Position sperren").changed() {
                            ui.ctx()
                                .send_viewport_cmd(ViewportCommand::Resizable(!self.locked));
                            if let Some(g) = &mut self.geom {
                                g.locked = self.locked;
                            }
                            self.save_geometry();
                        }
                    } else if ui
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

                ui.spacing_mut().item_spacing.y = 12.0;
                self.top_line(ui, &p);

                if let Status::Disconnected(e) = &self.status {
                    error_box(ui, &p, e);
                }
                if let Some(err) = self.snap.as_ref().and_then(|s| s.remote_error.clone()) {
                    error_box(ui, &p, &format!("Keine GPU-Daten (nvidia-smi): {err}"));
                }
                if self.snap.is_none() && matches!(self.status, Status::Connecting) {
                    ui.label(RichText::new("lade …").color(p.muted));
                }

                let Some(snap) = self.snap.clone() else {
                    return;
                };
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 12.0;
                        for g in &snap.gpus {
                            self.gpu_section(ui, &p, g);
                        }
                        self.process_table(ui, &p, &snap);
                        self.host_section(ui, &p, &snap);
                    });
            });

        if self.borderless && !self.locked {
            let ctx = ui.ctx().clone();
            self.resize_grip(&ctx, &p);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.geom_dirty.is_some() {
            self.save_geometry();
        }
    }
}

// ---------------------------------------------------------------------------
// Bausteine

/// Mindestgröße des Fensters (Punkte)
pub const MIN_SIZE: [f32; 2] = [320.0, 200.0];

/// Ziehen an Kopfzeile/Eckgriff: im Windows-Widget-Modus selbst erledigt,
/// sonst über das System (`fallback`).
fn handle_drag(
    ctx: &egui::Context,
    resp: &egui::Response,
    begin: desktop::Drag,
    fallback: ViewportCommand,
) {
    if resp.drag_started() && !desktop::drag(begin) {
        ctx.send_viewport_cmd(fallback);
    }
    if resp.dragged() {
        let s = ctx.pixels_per_point();
        desktop::drag(desktop::Drag::Update {
            min: [(MIN_SIZE[0] * s) as i32, (MIN_SIZE[1] * s) as i32],
        });
    }
    if resp.drag_stopped() {
        desktop::drag(desktop::Drag::End);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Col {
    Pid,
    Gpu,
    User,
    Cmd,
    Util,
    Cpu,
    Vram,
    Time,
}

struct Tile<'a> {
    label: &'static str,
    hint: &'static str,
    value: String,
    frac: Option<f32>,
    /// Verlaufslinien (gemeinsame Skala)
    series: Vec<(&'a Series, Color32)>,
    /// Wert, der der vollen Höhe des Verlaufs entspricht
    scale: f32,
}

/// Abschnitt (rounded border zinc-200, bg zinc-50, p-3).
fn section(ui: &mut egui::Ui, p: &Pal, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(p.section)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            add(ui);
        });
}

/// Karte (rounded border zinc-200, bg white).
fn card(ui: &mut egui::Ui, p: &Pal, margin: Margin, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            add(ui);
        });
}

/// Kacheln responsiv: 4 / 2 / 1 Spalten je nach Breite.
fn tile_grid(ui: &mut egui::Ui, p: &Pal, tiles: &[Tile<'_>], history_len: usize) {
    let w = ui.available_width();
    let cols = if w >= 720.0 {
        4
    } else if w >= 300.0 {
        2
    } else {
        1
    }
    .min(tiles.len());
    for chunk in tiles.chunks(cols) {
        ui.columns(cols, |columns| {
            for (col, t) in columns.iter_mut().zip(chunk) {
                tile(col, p, t, history_len);
            }
        });
    }
}

fn tile(ui: &mut egui::Ui, p: &Pal, t: &Tile<'_>, history_len: usize) {
    card(ui, p, Margin::symmetric(12, 8), |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(t.label.to_uppercase())
                    .size(11.5)
                    .color(p.muted)
                    .extra_letter_spacing(0.6),
            )
            .on_hover_text(t.hint);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(&t.value)
                        .font(FontId::new(15.0, FontFamily::Monospace))
                        .color(p.heading)
                        .strong(),
                );
            });
        });
        // Platz für den Balken immer belegen, damit alle Kacheln gleich hoch sind.
        match t.frac {
            Some(f) => bar(ui, p, f),
            None => {
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.0), Sense::hover());
            }
        }
        if !t.series.is_empty() {
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), Sense::hover());
            for (s, color) in &t.series {
                paint_sparkline(ui, p, rect, s, *color, history_len, t.scale);
            }
        }
    });
}

/// Balken h-2: zinc-100, Füllung sky-600 bzw. amber-500 über 90 %.
fn bar(ui: &mut egui::Ui, p: &Pal, frac: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.0), Sense::hover());
    paint_bar(ui, p, rect, frac);
}

fn paint_bar(ui: &egui::Ui, p: &Pal, rect: egui::Rect, frac: f32) {
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(2), p.track);
    let f = frac.clamp(0.0, 1.0);
    if f > 0.0 {
        let mut fill = rect;
        fill.set_width(rect.width() * f);
        let color = if frac > 0.9 { p.amber_bar } else { p.sky };
        painter.rect_filled(fill, CornerRadius::same(2), color);
    }
}

/// Verlaufslinie (Grundlinie zinc-200), Werte 0–`scale`.
fn paint_sparkline(
    ui: &egui::Ui,
    p: &Pal,
    rect: egui::Rect,
    s: &Series,
    color: Color32,
    history_len: usize,
    scale: f32,
) {
    let painter = ui.painter_at(rect);
    painter.hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, p.border),
    );
    let n = s.values.len();
    if n < 2 {
        return;
    }
    let step = rect.width() / (history_len.max(2) - 1) as f32;
    let x0 = rect.right() - step * (n - 1) as f32;
    let pts: Vec<egui::Pos2> = s
        .values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let f = (v / scale.max(f32::EPSILON)).clamp(0.0, 1.0);
            let y = rect.bottom() - 1.0 - f * (rect.height() - 2.0);
            egui::pos2(x0 + step * i as f32, y)
        })
        .collect();
    painter.add(egui::Shape::line(pts, Stroke::new(1.5, color)));
}

/// Zeile exakt in der verfügbaren Breite anlegen; die Zellen werden fest positioniert,
/// damit nichts über den Kartenrand hinausläuft.
fn table_row(
    ui: &mut egui::Ui,
    widths: &[f32],
    spacing: f32,
    height: f32,
    cell: impl Fn(&mut egui::Ui, usize, egui::Rect),
) -> egui::Response {
    let (row, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let mut x = row.left();
    for (i, w) in widths.iter().enumerate() {
        let rect = egui::Rect::from_min_size(egui::pos2(x, row.top()), Vec2::new(*w, height));
        cell(ui, i, rect);
        x += w + spacing;
    }
    resp
}

/// Einzeiliger, gekürzter Text ohne eigene Interaktion (der Tooltip hängt an der Zeile).
fn text_cell(ui: &mut egui::Ui, rect: egui::Rect, right: bool, text: RichText) {
    let layout = if right {
        Layout::right_to_left(Align::Center)
    } else {
        Layout::left_to_right(Align::Center)
    };
    ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout))
        .add(
            Label::new(text)
                .truncate()
                .selectable(false)
                .show_tooltip_when_elided(false),
        );
}

/// GPU-Auslastung eines Prozesses: Wert + Balken, darunter der Verlauf.
fn util_cell(
    ui: &mut egui::Ui,
    p: &Pal,
    line1: egui::Rect,
    line2: egui::Rect,
    sm_pct: Option<f32>,
    hist: Option<&Series>,
    history_len: usize,
) {
    let (value, bar) = line1.split_left_right_at_x(line1.left() + 40.0);
    let Some(sm) = sm_pct else {
        text_cell(ui, value, true, mono("–", p.faint));
        return;
    };
    text_cell(ui, value, true, mono(&percent(sm_pct), p.text));
    let bar = egui::Rect::from_center_size(
        bar.center() + Vec2::new(3.0, 0.0),
        Vec2::new(bar.width() - 6.0, 8.0),
    );
    paint_bar(ui, p, bar, sm / 100.0);
    if let Some(h) = hist {
        paint_sparkline(ui, p, line2, h, p.sky, history_len, 100.0);
    }
}

/// Zwei Zeilen: Programmart/Modell + Herkunft, sonst Programm + Argumente.
fn describe(proc: &GpuProcess, p: &Pal) -> (RichText, RichText) {
    let program = proc.args.first().unwrap_or(&proc.path);
    let title: Vec<&str> = proc
        .model
        .as_ref()
        .map(|m| m.name.as_str())
        .into_iter()
        .chain(proc.kind)
        .collect();
    if title.is_empty() {
        let rest = proc.args.get(1..).unwrap_or_default().join(" ");
        return (mono(program, p.cmd), mono(&rest, p.muted).size(11.5));
    }
    let source = proc.model.as_ref().map_or(program, |m| &m.source);
    (
        semibold(&title.join(" · "), 13.0, p.text),
        mono(source, p.muted).size(11.5),
    )
}

fn proc_tooltip(proc: &GpuProcess) -> String {
    let mut cmd = proc.args.join(" ");
    if cmd.is_empty() {
        cmd.clone_from(&proc.path);
    }
    if cmd.chars().count() > 600 {
        cmd = cmd.chars().take(600).chain(['…']).collect();
    }
    let ptype = match proc.ptype.as_str() {
        "C" => "Compute",
        "G" => "Grafik",
        "C+G" => "Compute + Grafik",
        "" => "–",
        other => other,
    };
    let mut out = format!(
        "Typ {ptype} · Rechenzeit {} · Speicherbandbreite {}\nPID {} · Nutzer {} · CPU {} · Laufzeit {}\n\n{cmd}",
        percent(proc.sm_pct),
        percent(proc.mem_bw_pct),
        proc.pid,
        or_dash(&proc.user),
        percent(proc.cpu_pct),
        or_dash(&proc.etime),
    );
    if !proc.model_files.is_empty() {
        out.push_str("\n\nModelldateien:");
        for f in proc.model_files.iter().take(6) {
            out.push('\n');
            out.push_str(f);
        }
        if proc.model_files.len() > 6 {
            out.push_str(&format!("\n… und {} weitere", proc.model_files.len() - 6));
        }
    }
    out
}

fn or_dash(s: &str) -> &str {
    if s.is_empty() { "–" } else { s }
}

fn percent(v: Option<f32>) -> String {
    v.map_or("–".into(), |v| format!("{v:.0} %"))
}

fn hline(ui: &mut egui::Ui, p: &Pal) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0, p.row_line),
    );
}

fn error_box(ui: &mut egui::Ui, p: &Pal, text: &str) {
    egui::Frame::new()
        .stroke(Stroke::new(1.0, p.rose))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(text).size(13.0).color(p.rose));
        });
}

fn semibold(text: &str, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .font(FontId::new(size, FontFamily::Name(SEMIBOLD.into())))
        .color(color)
}

fn mono(text: &str, color: Color32) -> RichText {
    RichText::new(text)
        .text_style(TextStyle::Monospace)
        .size(12.5)
        .color(color)
}

fn gib(mib: Option<f32>) -> String {
    mib.map_or("–".into(), |m| format!("{:.1} GiB", m / 1024.0))
}

/// `63.9 / 95.6 GiB`
fn gib_of(used: Option<f32>, total: Option<f32>) -> String {
    let used = used.map_or("–".into(), |m| format!("{:.1}", m / 1024.0));
    format!("{used} / {}", gib(total))
}

/// Lese-/Schreibrate mit gemeinsamer Einheit: `120 / 4.5 MB/s`
fn rate_pair(read: f64, write: f64) -> String {
    let max = read.max(write);
    let (div, unit) = if max >= 1e9 {
        (1e9, "GB/s")
    } else if max >= 1e6 {
        (1e6, "MB/s")
    } else if max >= 1e3 {
        (1e3, "kB/s")
    } else {
        (1.0, "B/s")
    };
    let f = |v: f64| {
        let v = v / div;
        if v >= 10.0 || v == 0.0 {
            format!("{v:.0}")
        } else {
            format!("{v:.1}")
        }
    };
    format!("{} / {} {unit}", f(read), f(write))
}

fn fmt_num(v: f32) -> String {
    if v.fract() == 0.0 {
        format!("{v:.0}")
    } else {
        format!("{v}")
    }
}
