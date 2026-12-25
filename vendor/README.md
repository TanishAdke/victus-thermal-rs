# Runtime Binaries (`vendor/`)

Compiled binaries are excluded from git. Drop the following x64 files into this folder before building (they are copied automatically next to the `.exe` by `build.rs`):

| File | Source | Purpose |
| :--- | :--- | :--- |
| `ThermalInterop.dll` | Built from `Interop/ThermalInterop.cpp` in [ADLX-Thermal-control](https://github.com/TanishAdke/ADLX-Thermal-control) (uses AMD ADLX SDK) | GPU core & hotspot temps |
| `libryzenadj.dll` | [FlyGoat/RyzenAdj](https://github.com/FlyGoat/RyzenAdj) releases | Direct SMU telemetry & power limits |
| `WinRing0x64.dll` | Bundled with RyzenAdj | User-mode bridge for WinRing0 |
| `WinRing0x64.sys` | Bundled with RyzenAdj | Kernel driver for SMU access (optional; CPPC fallback works without it) |
| `inpoutx64.dll` | Bundled with RyzenAdj | Required runtime dependency of RyzenAdj on Windows |

If you only want the driverless CPPC-only mode, `ThermalInterop.dll` is enough to read GPU temperatures and toggle Windows boost mode via `powrprof.dll`.
