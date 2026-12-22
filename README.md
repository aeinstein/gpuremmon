# gpuremmon

Kleines, plattformunabhängiges Desktop-Widget (Rust + egui), das die GPUs eines
Remote-Hosts live anzeigt – ähnlich wie `nvitop`, aber als Mini-Fenster.

- GPU-Auslastung, VRAM, Temperatur, Leistung, Lüfter pro GPU
- Verlauf der letzten Stunde je Messwert, helles/dunkles Farbschema (`--theme`)
- Prozessliste aller GPU-Prozesse (Compute und Grafik, z. B. Xorg, Browser, Steam) mit
  GPU-Auslastung je Prozess (`nvidia-smi pmon`), VRAM, Laufzeit, Nutzer
- Modellerkennung über gemappte `.gguf`-/`.safetensors`-Dateien und die Befehlszeile;
  für Prozesse anderer Nutzer ohne root nur über die Befehlszeile
- API-Keys, Tokens und Passwörter in Befehlszeilen werden maskiert angezeigt
- CPU-, RAM- und Swap-Auslastung des Hosts, Datenträger-Durchsatz (Lesen/Schreiben)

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

### Desktop-Widget

```sh
gpuremmon --widget                                # Position wird gemerkt
gpuremmon --widget --pos 1600,40 --size 420,600   # feste Position/Größe
```

`--widget` macht das Fenster randlos, legt es in der Stapelreihenfolge immer ganz
nach unten (alle anderen Fenster liegen darüber, es kommt nie selbst nach vorne)
und blendet es aus Taskleiste/Alt-Tab aus. „Desktop anzeigen“ lässt es stehen.

- Position und Größe werden in `widget-<host>.txt` gespeichert
  (Windows: `%APPDATA%\gpuremmon\`, sonst `$XDG_CONFIG_HOME/gpuremmon/` bzw.
  `~/.config/gpuremmon/`). `--pos`/`--size` haben Vorrang; mit `--pos` ist das
  Fenster gesperrt.
- Verschieben an der Kopfzeile, Größe ändern am Griff unten rechts.
- Rechtsklick → „Position sperren“: Verschieben/Größe ändern aus, bleibt gespeichert.

Plattformen:

| | |
|---|---|
| Windows | vollständig (Fenster dem Desktop unterstellt, nie aktiviert, immer `HWND_BOTTOM`) |
| macOS | Fensterebene über den Schreibtisch-Symbolen, alle Spaces, bleibt bei „Schreibtisch anzeigen“ stehen, kein Dock-Symbol |
| Linux/X11 | Fenstertyp *Desktop* + *below*; Umsetzung hängt vom Fenstermanager ab, Verschieben per Maus wird ggf. verweigert → `--pos` nutzen |
| Linux/Wayland | keine Wirkung (Wayland erlaubt normalen Fenstern keine Stapelsteuerung) |

## Funktionsweise

Es wird eine einzige SSH-Verbindung gehalten; per `sh -s` läuft auf dem Host eine
Schleife, die regelmäßig `nvidia-smi --query-gpu`, `nvidia-smi -q -d PIDS`,
`nvidia-smi pmon`, `ps`, `/proc/<pid>/stat`, `/proc/<pid>/cmdline`, `/proc/<pid>/maps`, `/proc/stat`,
`/proc/meminfo`, `/proc/diskstats` und `/proc/uptime` ausgibt. Die CPU-Last der Prozesse ist die aktuelle Last
seit der letzten Abfrage (Zuwachs von utime + stime), nicht der Mittelwert über die Laufzeit. Bricht die Verbindung ab, wird mit Backoff (2 s … 30 s) neu verbunden.

## Build

```sh
cargo build --release
```

GitHub Actions (`.github/workflows/build.yml`) baut für Linux x86_64, Windows x86_64,
macOS arm64 und macOS x86_64. Bei einem Tag `v*` werden die Binaries als Release
veröffentlicht.
