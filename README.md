# victus-thermal-rs

A small Windows desktop app in Rust that keeps HP Victus (AMD SmartShift) laptops from cooking their GPU hotspot while gaming.

![Rust](https://img.shields.io/badge/rust-stable-orange?logo=rust)
![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6?logo=windows)
![License](https://img.shields.io/badge/license-MIT-green)

![HP Victus Thermal Controller dashboard](docs/dashboard.png)

This is a ground-up rewrite of my earlier C#/WPF version ([ADLX-Thermal-control](https://github.com/TanishAdke/ADLX-Thermal-control)). The original spawned `ryzenadj.exe` and multiple `powercfg.exe` processes on every timer tick; this version calls `libryzenadj.dll`, `ThermalInterop.dll`, and Windows' `powrprof.dll` directly in-process from a background worker thread.

On my HP Victus under DX12 load, hotspot temps dropped from **99°C (33 FPS)** to **~81°C (locked 60 FPS)** without hitting manual OEM tuning locks.

| Before (Stock / Uncapped — 99°C, 33 FPS) | After (Active SMU — 81°C, 60 FPS) |
| :---: | :---: |
| ![Before: 99C GPU hotspot and 33 FPS](docs/before.jpg) | ![After: 81C GPU hotspot and 60 FPS](docs/after.jpg) |

---

## How it works

```mermaid
flowchart LR
    ADLX["ThermalInterop.dll\n(ADLX GPU temps)"] --> Worker["Background Worker\n(EMA + Hysteresis / PID)"]
    SMU["libryzenadj.dll\n(Tctl, socket W, STAPM)"] --> Worker
    Worker -->|"STAPM / Slow / Fast"| SMU
    Worker -->|"Boost mode (powrprof.dll)"| CPPC["Windows Power API\n(EAC-safe fallback)"]
    Worker --> UI["egui Dashboard\n+ System Tray"]
```

- **SMU mode (`Active SMU`):** Keeps a single `libryzenadj.dll` handle open and adjusts STAPM, slow, and fast power limits directly to hold your target GPU hotspot (and optionally CPU `Tctl`).
- **CPPC fallback (`EAC / Driver Safe`):** When `WinRing0x64.sys` is blocked (e.g., Easy Anti-Cheat) or missing, it stops retrying SMU writes and manages heat via native `powrprof.dll` calls (`PROCTHROTTLEMAX` / `PERFBOOSTMODE`) with zero subprocesses.
- **Anti-flap & safety:** Uses EMA smoothing, a dwell timer so CPU boost doesn't toggle every few seconds and cause stutter, a sticky thermal emergency floor, sleep/resume re-init, and restores defaults automatically on exit/pause.

## Profiles

| Profile | Target Hotspot | CPU `Tctl` | Power Range | Boost | Controller |
| :--- | :---: | :---: | :---: | :---: | :--- |
| **Silent** | 78°C | 80°C | 20–40 W | Off | Hysteresis |
| **Balanced** | 85°C | 88°C | 25–55 W | On | Hysteresis |
| **Gaming** | 90°C | 93°C | 30–65 W | On | PID |
| **Custom** | User | User | User | Configurable | Hysteresis / PID |

- Plugging in the charger (`Battery → AC`) automatically switches to **Gaming** and activates the controller (toggleable in Settings).
- Unplugging switches to **Silent** (also toggleable).

## Features

- Live GPU core, GPU hotspot, core-to-hotspot delta, CPU `Tctl`, and socket draw
- Interactive rolling chart with toggleable series chips (`Hotspot`, `Core`, `CPU`, `Limit`, `Draw`)
- Split **STAPM / Slow / Fast** limits (`Fast +6W` / `Slow +3W` burst headroom by default)
- Boost anti-flap dwell timer and power cutoff threshold
- Sleep / Modern Standby wake detection with automatic SMU re-init
- Explicit **Apply** button so slider tweaks don't hit hardware until you're ready
- System tray icon (closing the window minimizes to tray; right-click tray → **Exit & Restore Defaults** to quit)
- Optional logon startup via Windows Scheduled Task (highest privileges, no UAC prompt)
- Portable `config.toml` and rolling daily logs in `logs/` next to the `.exe`
- Built-in `--mock` simulator mode for testing the UI and controller without touching hardware

## Building

Requires Rust (`stable-x86_64-pc-windows-msvc`) and the **Desktop development with C++** Build Tools workload (`link.exe` + Windows SDK).

1. Place the required x64 runtime binaries inside `vendor/` (see [vendor/README.md](vendor/README.md)). `build.rs` copies them next to the compiled executable automatically.
2. Run tests or build:

```powershell
# Unit tests (controller logic, hysteresis, emergency latch, anti-flap)
cargo test

# Safe simulator run (no Admin required, won't modify your config)
cargo run -- --mock

# Release build (embeds UAC requireAdministrator manifest)
cargo build --release
```

Output lands in `target\release\thermal-controller-rs.exe` alongside the copied DLLs.

## Notes & Troubleshooting

- **Admin / UAC:** Real SMU tuning needs Administrator privileges. Debug builds skip the UAC manifest so `cargo test` and `--mock` work without prompts; release builds embed `requireAdministrator` automatically.
- **Anti-cheat games (EAC):** Easy Anti-Cheat blocks `WinRing0x64.sys`. When that happens the app falls back to `CPPC Fallback` automatically and periodically probes again once the game closes.
- **Windows Defender & `WinRing0x64.sys`:** Defender frequently flags `WinRing0x64.sys` as a vulnerable kernel driver. This app intentionally does not try to bypass Defender or restore quarantined files; if it's missing, Diagnostics shows it clearly and the app stays usable in `CPPC` mode.
- **Auto-start on charger plug-in from fully exited:** Keep **Run at Windows Logon** + **Start Minimized to Tray** enabled so the watcher stays alive. If you also want Task Scheduler to launch the `.exe` when plugging in AC after a full exit, add an event trigger on `HPVictusThermalControllerRs` for Log `System`, Source `Kernel-Power`, Event ID `105`.
- **Closing the app:** Clicking **X** minimizes to the system tray by default. To exit completely (and restore default power/boost), right-click the tray icon and choose **Exit & Restore Defaults**.

## License

[MIT](LICENSE)
