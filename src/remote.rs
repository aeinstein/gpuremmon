//! SSH-Verbindung zum Remote-Host und Parser für die Ausgabe von nvidia-smi & Co.
//!
//! Es wird das System-`ssh` verwendet (OpenSSH), damit `~/.ssh/config`, Host-Aliase,
//! Agent und Keys ohne eigenen Code funktionieren. Pro Verbindung läuft auf dem Host
//! eine Schleife, die regelmäßig einen Snapshot mit Abschnittsmarkern ausgibt.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::model::{CpuTicks, DiskTicks, GpuInfo, GpuProcess, HostInfo, Snapshot};
use crate::procinfo;

/// Nachrichten vom SSH-Thread an die UI.
#[derive(Debug)]
pub enum Msg {
    Connecting,
    Snapshot(Box<Snapshot>),
    Disconnected(String),
}

#[derive(Debug, Clone)]
pub struct RemoteConfig {
    pub host: String,
    pub interval_secs: f32,
    pub ssh_bin: String,
    pub ssh_args: Vec<String>,
}

/// Hält den laufenden ssh-Prozess, damit er beim Beenden gekillt werden kann.
pub struct RemoteHandle {
    child: Arc<Mutex<Option<Child>>>,
}

impl Drop for RemoteHandle {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.child.lock()
            && let Some(child) = guard.as_mut()
        {
            let _ = child.kill();
        }
    }
}

const GPU_FIELDS: &str = "index,uuid,pci.bus_id,name,utilization.gpu,memory.used,memory.total,\
temperature.gpu,power.draw,power.limit,fan.speed";

/// Shell-Skript, das per `sh -s` über stdin an den Host geht (kein Quoting-Ärger,
/// unabhängig von der Login-Shell des Users).
fn remote_script(interval_secs: f32) -> String {
    format!(
        r#"export LC_ALL=C
while :; do
  echo @@GPU
  nvidia-smi --query-gpu={GPU_FIELDS} --format=csv,noheader,nounits 2>&1
  echo @@PROC
  P=$(nvidia-smi -q -d PIDS 2>/dev/null | grep -E '^GPU |Process ID|^ +Type|^ +Name|Used GPU Memory')
  [ -n "$P" ] && printf '%s\n' "$P"
  echo @@PS
  PIDS=$(printf '%s\n' "$P" | awk -F': *' '/Process ID/ && $2 ~ /^[0-9]+$/ {{print $2}}' | sort -u | paste -sd, -)
  [ -n "$PIDS" ] && ps -o pid=,user:32=,etime=,comm= -p "$PIDS" 2>/dev/null
  echo @@PSTAT
  echo "t $(cut -d' ' -f1 /proc/uptime)"
  for p in $(echo "$PIDS" | tr , ' '); do
    sed 's/.*) //' /proc/$p/stat 2>/dev/null | awk -v p="$p" '{{print p, $12 + $13}}'
  done
  echo @@PMON
  [ -n "$PIDS" ] && nvidia-smi pmon -c 1 -s u 2>/dev/null
  echo @@CMD
  for p in $(echo "$PIDS" | tr , ' '); do
    printf '%s\t%s\n' "$p" "$(cat /proc/$p/cmdline 2>/dev/null | tr '\000\n' '\037 ' | cut -c1-4000)"
  done
  echo @@MAPS
  for p in $(echo "$PIDS" | tr , ' '); do
    grep -aoE '/.*(\.gguf|\.safetensors|/models--[^/]+/blobs/[^ ]+)' /proc/$p/maps 2>/dev/null | sort -u | head -n 200 |
      while IFS= read -r f; do printf '%s\t%s\n' "$p" "$f"; done
  done
  echo @@CPU
  head -n1 /proc/stat
  echo @@NCPU
  nproc 2>/dev/null
  echo @@MEM
  grep -E '^(MemTotal|MemAvailable|SwapTotal|SwapFree):' /proc/meminfo
  echo @@IO
  awk '$3 ~ /^(sd[a-z]+|nvme[0-9]+n[0-9]+|vd[a-z]+|xvd[a-z]+|hd[a-z]+|mmcblk[0-9]+)$/ {{r+=$6; w+=$10}} END {{printf "%.0f %.0f\n", r, w}}' /proc/diskstats
  echo @@UPTIME
  cut -d' ' -f1 /proc/uptime
  echo @@CLK
  getconf CLK_TCK 2>/dev/null
  echo @@END
  sleep {interval_secs}
done
"#
    )
}

/// Startet den Hintergrund-Thread. `notify` wird nach jeder Nachricht aufgerufen
/// (z. B. `ctx.request_repaint()`).
pub fn spawn(
    cfg: RemoteConfig,
    tx: Sender<Msg>,
    notify: impl Fn() + Send + 'static,
) -> RemoteHandle {
    let child_slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
    let slot = child_slot.clone();

    thread::spawn(move || {
        let mut backoff = Duration::from_secs(2);
        loop {
            if tx.send(Msg::Connecting).is_err() {
                return;
            }
            notify();

            let (got_data, err) = run_once(&cfg, &slot, &tx, &notify);
            if tx.send(Msg::Disconnected(err)).is_err() {
                return;
            }
            notify();

            if got_data {
                backoff = Duration::from_secs(2);
            }
            thread::sleep(backoff);
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
    });

    RemoteHandle { child: child_slot }
}

/// Eine SSH-Sitzung. Rückgabe: (ob Daten kamen, Fehlertext).
fn run_once(
    cfg: &RemoteConfig,
    slot: &Arc<Mutex<Option<Child>>>,
    tx: &Sender<Msg>,
    notify: &impl Fn(),
) -> (bool, String) {
    let mut cmd = Command::new(&cfg.ssh_bin);
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "ServerAliveInterval=10",
        "-o",
        "ServerAliveCountMax=3",
    ])
    .args(&cfg.ssh_args)
    .arg(&cfg.host)
    .arg("sh -s")
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (false, format!("ssh konnte nicht gestartet werden: {e}")),
    };

    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    *slot.lock().unwrap() = Some(child);

    // Skript schicken und stdin schließen.
    if let Some(mut stdin) = stdin {
        let _ = stdin.write_all(remote_script(cfg.interval_secs).as_bytes());
    }

    // stderr parallel einsammeln (sonst kann die Pipe volllaufen).
    let stderr_buf = Arc::new(Mutex::new(String::new()));
    let stderr_thread = stderr.map(|mut err| {
        let buf = stderr_buf.clone();
        thread::spawn(move || {
            let mut s = String::new();
            let _ = err.read_to_string(&mut s);
            buf.lock().unwrap().push_str(&s);
        })
    });

    let mut got_data = false;
    if let Some(out) = stdout {
        let mut reader = BufReader::new(out);
        let mut raw = Vec::new();
        let mut block: Vec<String> = Vec::new();
        // Byteweise lesen: Befehlszeilen müssen kein gültiges UTF-8 sein.
        while matches!(reader.read_until(b'\n', &mut raw), Ok(n) if n > 0) {
            let line = String::from_utf8_lossy(&raw)
                .trim_end_matches(['\r', '\n'])
                .to_string();
            raw.clear();
            if line.trim() == "@@END" {
                let snap = parse_snapshot(&block);
                block.clear();
                got_data = true;
                if tx.send(Msg::Snapshot(Box::new(snap))).is_err() {
                    break;
                }
                notify();
            } else {
                block.push(line);
            }
        }
    }

    let status = slot.lock().unwrap().take().and_then(|mut c| c.wait().ok());
    if let Some(t) = stderr_thread {
        let _ = t.join();
    }
    let stderr_text = stderr_buf.lock().unwrap().trim().to_string();

    let msg = if !stderr_text.is_empty() {
        stderr_text
            .lines()
            .rev()
            .take(3)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        match status {
            Some(s) => format!("Verbindung beendet ({s})"),
            None => "Verbindung beendet".to_string(),
        }
    };
    (got_data, msg)
}

// ---------------------------------------------------------------------------
// Parser

/// Zahl aus nvidia-smi; `[N/A]`, `[Not Supported]` usw. → None.
fn num(s: &str) -> Option<f32> {
    s.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

fn csv_fields(line: &str) -> Vec<&str> {
    line.split(',').map(str::trim).collect()
}

pub fn parse_gpu_line(line: &str) -> Option<GpuInfo> {
    let f = csv_fields(line);
    if f.len() < 11 {
        return None;
    }
    let n = f.len();
    // Der Name könnte theoretisch Kommas enthalten → alles zwischen Bus-ID und util.
    let name = f[3..n - 7].join(", ");
    Some(GpuInfo {
        index: f[0].parse().ok()?,
        uuid: f[1].to_string(),
        bus_id: f[2].to_string(),
        name,
        util: num(f[n - 7]),
        mem_used: num(f[n - 6]),
        mem_total: num(f[n - 5]),
        temp: num(f[n - 4]),
        power: num(f[n - 3]),
        power_limit: num(f[n - 2]),
        fan: num(f[n - 1]),
    })
}

/// GPU-Prozesse aus `nvidia-smi -q -d PIDS` (gefiltert auf die Zeilen `GPU <bus-id>`,
/// `Process ID`, `Type`, `Name`, `Used GPU Memory`). Enthält – anders als
/// `--query-compute-apps` – auch Grafikprozesse (Typ `G`, z. B. Xorg, Browser, Steam).
pub fn parse_pids(lines: &[&str], gpus: &[GpuInfo]) -> Vec<GpuProcess> {
    let mut out: Vec<GpuProcess> = Vec::new();
    // Bei nur einer GPU ist die Zuordnung eindeutig, auch ohne passende Bus-ID.
    let mut gpu_index = (gpus.len() == 1).then(|| gpus[0].index);
    for l in lines {
        let l = l.trim();
        if let Some(bus) = l.strip_prefix("GPU ") {
            let bus = bus.trim();
            gpu_index = gpus
                .iter()
                .find(|g| g.bus_id.eq_ignore_ascii_case(bus))
                .map(|g| g.index)
                .or((gpus.len() == 1).then(|| gpus[0].index));
            continue;
        }
        let Some((key, value)) = l.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "Process ID" => {
                if let Ok(pid) = value.parse() {
                    out.push(GpuProcess {
                        gpu_index,
                        pid,
                        ..Default::default()
                    });
                }
            }
            "Type" => {
                if let Some(p) = out.last_mut() {
                    p.ptype = value.to_string();
                }
            }
            "Name" => {
                if let Some(p) = out.last_mut() {
                    p.name = value.rsplit('/').next().unwrap_or(value).to_string();
                    p.path = value.to_string();
                }
            }
            "Used GPU Memory" => {
                if let Some(p) = out.last_mut() {
                    p.mem_mib = value.strip_suffix("MiB").and_then(num);
                }
            }
            _ => {}
        }
    }
    out
}

/// `pid user etime comm`
pub fn parse_ps_line(line: &str) -> Option<(u32, String, String)> {
    let mut it = line.split_whitespace();
    let pid = it.next()?.parse().ok()?;
    let user = it.next()?.to_string();
    let etime = it.next()?.to_string();
    Some((pid, user, etime))
}

/// `pid cpu_ticks` (utime + stime)
fn parse_pstat_line(line: &str) -> Option<(u32, u64)> {
    let mut it = line.split_whitespace();
    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
}

/// Spaltenpositionen von `sm` und `mem` aus der pmon-Kopfzeile (`# gpu pid type sm mem …`).
/// Je nach Treiber kommen Spalten hinzu, daher nicht fest verdrahtet.
fn parse_pmon_header(line: &str) -> Option<(usize, usize)> {
    let names: Vec<&str> = line.strip_prefix('#')?.split_whitespace().collect();
    let pos = |n: &str| names.iter().position(|c| *c == n);
    Some((pos("sm")?, pos("mem")?))
}

/// → (GPU, PID, sm %, mem %). `-` heißt: keine Aktivität im Messintervall.
fn parse_pmon_line(line: &str, (sm, mem): (usize, usize)) -> Option<(u32, u32, f32, f32)> {
    let f: Vec<&str> = line.split_whitespace().collect();
    let pct = |i: usize| match *f.get(i)? {
        "-" => Some(0.0),
        v => num(v),
    };
    Some((
        f.first()?.parse().ok()?,
        f.get(1)?.parse().ok()?,
        pct(sm)?,
        pct(mem)?,
    ))
}

/// `pid<TAB>wert`
fn parse_pid_value(line: &str) -> Option<(u32, &str)> {
    let (pid, value) = line.split_once('\t')?;
    Some((pid.parse().ok()?, value))
}

/// `cpu  user nice system idle iowait irq softirq steal ...`
pub fn parse_cpu_line(line: &str) -> Option<CpuTicks> {
    let mut it = line.split_whitespace();
    if it.next()? != "cpu" {
        return None;
    }
    let vals: Vec<u64> = it.filter_map(|v| v.parse().ok()).collect();
    if vals.len() < 4 {
        return None;
    }
    // Nur user..steal zählen (guest ist in user bereits enthalten).
    let total: u64 = vals.iter().take(8).sum();
    let idle = vals[3] + vals.get(4).copied().unwrap_or(0);
    Some(CpuTicks { idle, total })
}

fn parse_meminfo_line(line: &str) -> Option<(&str, u64)> {
    let (key, rest) = line.split_once(':')?;
    let v = rest.split_whitespace().next()?.parse().ok()?;
    Some((key.trim(), v))
}

/// `gelesene_sektoren geschriebene_sektoren`
fn parse_io_line(line: &str) -> Option<(u64, u64)> {
    let mut it = line.split_whitespace();
    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
}

pub fn parse_snapshot(lines: &[String]) -> Snapshot {
    let mut snap = Snapshot::default();
    let mut host = HostInfo::default();
    let mut section = "";
    let mut gpu_errors: Vec<&str> = Vec::new();
    let mut proc_lines: Vec<&str> = Vec::new();
    let mut ps_lines: Vec<&str> = Vec::new();
    let mut pstat_lines: Vec<&str> = Vec::new();
    let mut pmon_lines: Vec<&str> = Vec::new();
    let mut cmd_lines: Vec<&str> = Vec::new();
    let mut map_lines: Vec<&str> = Vec::new();
    let mut uptime: Option<f64> = None;

    for line in lines {
        let l = line.trim();
        if let Some(name) = l.strip_prefix("@@") {
            section = match name {
                "GPU" => "gpu",
                "PROC" => "proc",
                "PS" => "ps",
                "PSTAT" => "pstat",
                "PMON" => "pmon",
                "CMD" => "cmd",
                "MAPS" => "maps",
                "CPU" => "cpu",
                "NCPU" => "ncpu",
                "MEM" => "mem",
                "IO" => "io",
                "UPTIME" => "uptime",
                "CLK" => "clk",
                _ => "",
            };
            continue;
        }
        if l.is_empty() {
            continue;
        }
        match section {
            "gpu" => match parse_gpu_line(l) {
                Some(g) => snap.gpus.push(g),
                None => gpu_errors.push(l),
            },
            "proc" => proc_lines.push(l),
            "ps" => ps_lines.push(l),
            "pstat" => match l.strip_prefix("t ") {
                Some(t) => host.proc_uptime = t.trim().parse().ok(),
                None => pstat_lines.push(l),
            },
            "pmon" => pmon_lines.push(l),
            "cmd" => cmd_lines.push(l),
            "maps" => map_lines.push(l),
            "cpu" => host.cpu_ticks = parse_cpu_line(l).or(host.cpu_ticks),
            "ncpu" => host.ncpu = l.parse().ok(),
            "mem" => {
                if let Some((k, v)) = parse_meminfo_line(l) {
                    match k {
                        "MemTotal" => host.mem_total_kib = Some(v),
                        "MemAvailable" => host.mem_avail_kib = Some(v),
                        "SwapTotal" => host.swap_total_kib = Some(v),
                        "SwapFree" => host.swap_free_kib = Some(v),
                        _ => {}
                    }
                }
            }
            "io" => {
                if let Some((r, w)) = parse_io_line(l) {
                    host.disk = Some(DiskTicks {
                        read_sectors: r,
                        write_sectors: w,
                        uptime: 0.0,
                    });
                }
            }
            "uptime" => uptime = l.parse::<f64>().ok(),
            "clk" => host.clk_tck = l.parse().ok().filter(|&t| t > 0),
            _ => {}
        }
    }
    // Ohne Zeitbasis kein Durchsatz
    host.disk = match (host.disk, uptime) {
        (Some(d), Some(t)) => Some(DiskTicks { uptime: t, ..d }),
        _ => None,
    };

    snap.procs = parse_pids(&proc_lines, &snap.gpus);
    // Ein Prozess kann auf mehreren GPUs laufen, daher immer alle Einträge füllen.
    for (pid, user, etime) in ps_lines.into_iter().filter_map(parse_ps_line) {
        for p in snap.procs.iter_mut().filter(|p| p.pid == pid) {
            p.user = user.clone();
            p.etime = etime.clone();
        }
    }
    for (pid, ticks) in pstat_lines.into_iter().filter_map(parse_pstat_line) {
        for p in snap.procs.iter_mut().filter(|p| p.pid == pid) {
            p.cpu_ticks = Some(ticks);
        }
    }
    let mut pmon_cols = None;
    for l in pmon_lines {
        if l.starts_with('#') {
            pmon_cols = pmon_cols.or_else(|| parse_pmon_header(l));
        } else if let Some((gpu, pid, sm, mem)) = pmon_cols.and_then(|c| parse_pmon_line(l, c)) {
            for p in snap
                .procs
                .iter_mut()
                .filter(|p| p.pid == pid && p.gpu_index == Some(gpu))
            {
                p.sm_pct = Some(sm);
                p.mem_bw_pct = Some(mem);
            }
        }
    }
    for (pid, file) in map_lines.into_iter().filter_map(parse_pid_value) {
        for p in snap.procs.iter_mut().filter(|p| p.pid == pid) {
            p.model_files.push(file.to_string());
        }
    }
    for (pid, cmd) in cmd_lines.into_iter().filter_map(parse_pid_value) {
        let args: Vec<String> = cmd
            .trim_end_matches('\x1f')
            .split('\x1f')
            .map(String::from)
            .collect();
        for p in snap.procs.iter_mut().filter(|p| p.pid == pid) {
            p.kind = procinfo::detect_kind(&args);
            p.model = procinfo::detect_model(&p.model_files, &args);
            p.args = procinfo::redact(&args);
        }
    }
    snap.procs.sort_by(|a, b| {
        b.mem_mib
            .unwrap_or(0.0)
            .total_cmp(&a.mem_mib.unwrap_or(0.0))
    });

    if !gpu_errors.is_empty() {
        snap.remote_error = Some(gpu_errors.join("\n"));
    }
    snap.host = host;
    snap
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(String::from).collect()
    }

    const SAMPLE: &str = "@@GPU
0, GPU-aaaa, 00000000:01:00.0, NVIDIA GeForce RTX 4090, 87, 20480, 24564, 71, 312.45, 450.00, 45
1, GPU-bbbb, 00000000:02:00.0, NVIDIA A100-SXM4-40GB, 0, 4, 40960, 34, 55.10, 400.00, [N/A]
@@PROC
GPU 00000000:01:00.0
        Process ID                        : 1234
            Type                          : C
            Name                          : /usr/bin/python3
            Used GPU Memory               : 18000 MiB
        Process ID                        : 4321
            Type                          : C
            Name                          : ollama
            Used GPU Memory               : 2400 MiB
        Process ID                        : 777
            Type                          : G
            Name                          : ./steamwebhelper
            Used GPU Memory               : 65 MiB
GPU 00000000:02:00.0
        Process ID                        : 999
            Type                          : C
            Name                          : /opt/foo/bar
            Used GPU Memory               : N/A
@@PS
 1234 alice    1-02:03:04 python3
 4321 ollama         12:34 ollama
@@PSTAT
t 12344.50
1234 98765
4321 12
@@PMON
# gpu         pid   type     sm    mem    enc    dec    command
# Idx           #    C/G      %      %      %      %    name
    0       1234     C     52     17      -      -    python3
    0       4321     C      -      -      -      -    ollama
@@CMD
1234\tpython3\x1ftrain.py\x1f--api-key\x1fgeheim\x1f
4321\t/usr/bin/ollama\x1frunner\x1f
@@MAPS
1234\t/data/org/my model/model-00001-of-00002.safetensors
@@CPU
cpu  100 0 100 700 100 0 0 0 0 0
@@NCPU
32
@@MEM
MemTotal:       65536000 kB
MemAvailable:   16384000 kB
SwapTotal:       8388608 kB
SwapFree:        6291456 kB
@@IO
2000 1000
@@UPTIME
12345.67
@@CLK
100
";

    #[test]
    fn parses_full_snapshot() {
        let s = parse_snapshot(&lines(SAMPLE));
        assert!(s.remote_error.is_none());
        assert_eq!(s.gpus.len(), 2);
        let g0 = &s.gpus[0];
        assert_eq!(g0.name, "NVIDIA GeForce RTX 4090");
        assert_eq!(g0.util, Some(87.0));
        assert_eq!(g0.power, Some(312.45));
        assert_eq!(s.gpus[1].fan, None);

        assert_eq!(s.procs.len(), 4);
        // nach VRAM sortiert
        assert_eq!(s.procs[0].pid, 1234);
        assert_eq!(s.procs[0].user, "alice");
        assert_eq!(s.procs[0].name, "python3");
        assert_eq!(s.procs[0].cpu_ticks, Some(98765));
        assert_eq!(s.procs[0].cpu_pct, None);
        assert_eq!(s.procs[1].cpu_ticks, Some(12));
        assert_eq!(s.procs[2].cpu_ticks, None);
        assert_eq!(s.host.clk_tck, Some(100));
        assert_eq!(s.host.proc_uptime, Some(12344.5));
        assert_eq!(s.procs[0].etime, "1-02:03:04");
        assert_eq!(s.procs[0].gpu_index, Some(0));
        assert_eq!(s.procs[0].sm_pct, Some(52.0));
        assert_eq!(s.procs[0].mem_bw_pct, Some(17.0));
        assert_eq!(s.procs[0].args.join(" "), "python3 train.py --api-key •••");
        assert_eq!(s.procs[0].model.as_ref().unwrap().name, "my model");
        assert_eq!(s.procs[1].pid, 4321);
        assert_eq!(s.procs[1].sm_pct, Some(0.0));
        assert_eq!(s.procs[1].kind, Some("Ollama"));
        // Grafikprozess (fehlte mit --query-compute-apps)
        assert_eq!(s.procs[2].pid, 777);
        assert_eq!(s.procs[2].ptype, "G");
        assert_eq!(s.procs[2].name, "steamwebhelper");
        assert_eq!(s.procs[2].mem_mib, Some(65.0));
        assert_eq!(s.procs[2].gpu_index, Some(0));
        assert_eq!(s.procs[3].sm_pct, None);
        assert_eq!(s.procs[3].gpu_index, Some(1));
        assert_eq!(s.procs[3].mem_mib, None);

        assert_eq!(s.host.ncpu, Some(32));
        assert!((s.host.swap_frac().unwrap() - 0.25).abs() < 1e-4);
        assert_eq!(
            s.host.disk,
            Some(DiskTicks {
                read_sectors: 2000,
                write_sectors: 1000,
                uptime: 12345.67
            })
        );
        assert_eq!(s.host.mem_total_kib, Some(65_536_000));
        let frac = s.host.mem_frac().unwrap();
        assert!((frac - 0.75).abs() < 1e-4);
        assert_eq!(
            s.host.cpu_ticks,
            Some(CpuTicks {
                idle: 800,
                total: 1000
            })
        );
    }

    #[test]
    fn nvidia_smi_error_is_reported() {
        let s = parse_snapshot(&lines(
            "@@GPU\nNVIDIA-SMI has failed because it couldn't communicate with the NVIDIA driver.\n@@PROC\n",
        ));
        assert!(s.gpus.is_empty());
        assert!(s.remote_error.unwrap().contains("NVIDIA-SMI has failed"));
    }

    #[test]
    fn single_gpu_without_matching_bus_id() {
        let gpus = [GpuInfo {
            index: 0,
            bus_id: "00000000:01:00.0".into(),
            ..Default::default()
        }];
        let p = parse_pids(&["GPU 0000:01:00.0", "Process ID : 5", "Type : G"], &gpus);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].gpu_index, Some(0));
    }

    #[test]
    fn disk_rate() {
        let a = DiskTicks {
            read_sectors: 0,
            write_sectors: 0,
            uptime: 100.0,
        };
        let b = DiskTicks {
            read_sectors: 2048,
            write_sectors: 4096,
            uptime: 102.0,
        };
        assert_eq!(b.rate_since(&a), Some((524_288.0, 1_048_576.0)));
        assert_eq!(a.rate_since(&b), None);
    }

    #[test]
    fn cpu_delta() {
        let a = CpuTicks {
            idle: 800,
            total: 1000,
        };
        let b = CpuTicks {
            idle: 850,
            total: 1200,
        };
        assert_eq!(b.usage_since(&a), Some(75.0));
        assert_eq!(a.usage_since(&a), None);
    }

    #[test]
    fn script_contains_interval() {
        assert!(remote_script(2.5).contains("sleep 2.5"));
    }
}
