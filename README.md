# gpuremmon

Kleines, plattformunabhängiges Desktop-Widget (Rust + egui), das die GPUs eines
Remote-Hosts live anzeigt – ähnlich wie `nvitop`, aber als Mini-Fenster.

- GPU-Auslastung, VRAM, Temperatur, Leistung, Lüfter pro GPU
- Verlauf der letzten Stunde je Messwert, helles/dunkles Farbschema (`--theme`)
- Prozessliste mit GPU-Auslastung je Prozess (`nvidia-smi pmon`), VRAM, Laufzeit, Nutzer
- Modellerkennung über gemappte `.gguf`-/`.safetensors`-Dateien und die Befehlszeile;
  für Prozesse anderer Nutzer ohne root nur über die Befehlszeile
- API-Keys, Tokens und Passwörter in Befehlszeilen werden maskiert angezeigt
- CPU- und RAM-Auslastung des Hosts

## Voraussetzungen

- Lokal: OpenSSH-Client (`ssh`) im `PATH` (bei Windows 10+, Linux, macOS vorhanden).
- Login auf dem Host **ohne Passwort** (SSH-Key/Agent), Host-Key bereits bekannt:
  ```sh
  ssh kimmy nvidia-smi   # einmal manuell ausführen und Host-Key bestätigen
  ```
- Auf dem Host: Linux mit `nvidia-smi`, `ps`, `awk`, `/proc`. Sonst nichts zu installieren.

## Benutzung

```sh
gpuremmon                       # Host "kimmy", alle 2 s
gpuremmon -H user@gpu-server -i 1
gpuremmon --on-top --borderless # rahmenloses Widget, immer im Vordergrund
gpuremmon --ssh-arg=-p --ssh-arg=2222
```

Rechtsklick ins Fenster: „Immer im Vordergrund“ umschalten / Beenden.
Im rahmenlosen Modus wird das Fenster über die Kopfzeile verschoben.

## Funktionsweise

Es wird eine einzige SSH-Verbindung gehalten; per `sh -s` läuft auf dem Host eine
Schleife, die regelmäßig `nvidia-smi --query-gpu/--query-compute-apps`,
`nvidia-smi pmon`, `ps`, `/proc/<pid>/cmdline`, `/proc/<pid>/maps`, `/proc/stat`
und `/proc/meminfo` ausgibt. Bricht die Verbindung ab, wird mit Backoff (2 s … 30 s) neu verbunden.

## Build

```sh
cargo build --release
```

GitHub Actions (`.github/workflows/build.yml`) baut für Linux x86_64, Windows x86_64,
macOS arm64 und macOS x86_64. Bei einem Tag `v*` werden die Binaries als Release
veröffentlicht.
