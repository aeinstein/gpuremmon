//! Datenmodell für einen Snapshot des Remote-Hosts.

use std::collections::VecDeque;

use crate::procinfo::ModelRef;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuInfo {
    pub index: u32,
    pub uuid: String,
    /// PCI-Bus-ID, z. B. `00000000:01:00.0`
    pub bus_id: String,
    pub name: String,
    /// GPU-Auslastung in %
    pub util: Option<f32>,
    /// VRAM belegt in MiB
    pub mem_used: Option<f32>,
    /// VRAM gesamt in MiB
    pub mem_total: Option<f32>,
    /// Temperatur in °C
    pub temp: Option<f32>,
    /// Leistungsaufnahme in W
    pub power: Option<f32>,
    /// Power-Limit in W
    pub power_limit: Option<f32>,
    /// Lüfter in %
    pub fan: Option<f32>,
}

impl GpuInfo {
    pub fn mem_frac(&self) -> Option<f32> {
        match (self.mem_used, self.mem_total) {
            (Some(u), Some(t)) if t > 0.0 => Some(u / t),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuProcess {
    pub gpu_index: Option<u32>,
    pub pid: u32,
    /// Prozesstyp laut nvidia-smi: `C` (Compute), `G` (Grafik), `C+G`
    pub ptype: String,
    pub user: String,
    pub name: String,
    /// Vollständiger Pfad/Befehl laut nvidia-smi
    pub path: String,
    pub mem_mib: Option<f32>,
    /// Aktuelle CPU-Last in % (ein Kern = 100), aus dem Zuwachs von `cpu_ticks`
    pub cpu_pct: Option<f32>,
    /// Verbrauchte CPU-Zeit (utime + stime aus `/proc/<pid>/stat`) in Clock-Ticks
    pub cpu_ticks: Option<u64>,
    pub etime: String,
    /// Rechenzeit dieses Prozesses in % (nvidia-smi pmon, sm)
    pub sm_pct: Option<f32>,
    /// Speicherbandbreite in % (nvidia-smi pmon, mem)
    pub mem_bw_pct: Option<f32>,
    /// Befehlszeile, Geheimnisse maskiert
    pub args: Vec<String>,
    /// Programmart, z. B. „LM Studio“
    pub kind: Option<&'static str>,
    pub model: Option<ModelRef>,
    /// Gemappte Modelldateien
    pub model_files: Vec<String>,
}

/// CPU-Zähler aus `/proc/stat` (erste Zeile).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CpuTicks {
    pub idle: u64,
    pub total: u64,
}

impl CpuTicks {
    /// Auslastung in % zwischen zwei Messungen.
    pub fn usage_since(&self, prev: &CpuTicks) -> Option<f32> {
        let dt = self.total.checked_sub(prev.total)?;
        let di = self.idle.checked_sub(prev.idle)?;
        if dt == 0 {
            return None;
        }
        Some(100.0 * (dt.saturating_sub(di)) as f32 / dt as f32)
    }
}

/// Summierte Sektorzähler der physischen Datenträger (`/proc/diskstats`, je 512 Byte)
/// samt Zeitpunkt (`/proc/uptime`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DiskTicks {
    pub read_sectors: u64,
    pub write_sectors: u64,
    /// Sekunden seit Systemstart
    pub uptime: f64,
}

impl DiskTicks {
    /// (Lesen, Schreiben) in Byte/s zwischen zwei Messungen.
    pub fn rate_since(&self, prev: &DiskTicks) -> Option<(f64, f64)> {
        let dt = self.uptime - prev.uptime;
        if dt <= 0.0 {
            return None;
        }
        let r = self.read_sectors.checked_sub(prev.read_sectors)?;
        let w = self.write_sectors.checked_sub(prev.write_sectors)?;
        Some((r as f64 * 512.0 / dt, w as f64 * 512.0 / dt))
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostInfo {
    pub cpu_ticks: Option<CpuTicks>,
    /// RAM gesamt in KiB
    pub mem_total_kib: Option<u64>,
    /// RAM verfügbar in KiB
    pub mem_avail_kib: Option<u64>,
    /// Swap gesamt / frei in KiB
    pub swap_total_kib: Option<u64>,
    pub swap_free_kib: Option<u64>,
    pub disk: Option<DiskTicks>,
    /// Anzahl CPU-Kerne
    pub ncpu: Option<u32>,
    /// Zeitpunkt der Prozess-CPU-Messung, Sekunden seit Systemstart (`/proc/uptime`)
    pub proc_uptime: Option<f64>,
    /// Clock-Ticks pro Sekunde (`getconf CLK_TCK`)
    pub clk_tck: Option<u32>,
}

impl HostInfo {
    pub fn mem_frac(&self) -> Option<f32> {
        match (self.mem_total_kib, self.mem_avail_kib) {
            (Some(t), Some(a)) if t > 0 => Some(t.saturating_sub(a) as f32 / t as f32),
            _ => None,
        }
    }

    pub fn swap_frac(&self) -> Option<f32> {
        match (self.swap_total_kib, self.swap_free_kib) {
            (Some(t), Some(f)) if t > 0 => Some(t.saturating_sub(f) as f32 / t as f32),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub gpus: Vec<GpuInfo>,
    pub procs: Vec<GpuProcess>,
    pub host: HostInfo,
    /// Fehlermeldung von nvidia-smi o. ä. (stdout-Abschnitt @@ERR)
    pub remote_error: Option<String>,
}

/// Einfacher Ringpuffer für Sparklines.
#[derive(Debug, Clone)]
pub struct Series {
    cap: usize,
    pub values: VecDeque<f32>,
}

impl Series {
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            values: VecDeque::with_capacity(cap),
        }
    }

    pub fn push(&mut self, v: f32) {
        if self.values.len() == self.cap {
            self.values.pop_front();
        }
        self.values.push_back(v);
    }
}
