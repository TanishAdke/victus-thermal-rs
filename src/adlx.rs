use crate::telemetry::GpuTelemetry;
use libloading::Library;
use std::path::PathBuf;

type FnInit = unsafe extern "C" fn() -> bool;
type FnCleanup = unsafe extern "C" fn();
type FnGetTemp = unsafe extern "C" fn() -> f64;

pub struct AdlxBackend {
    _lib: Option<Library>,
    fn_cleanup: Option<FnCleanup>,
    fn_hotspot: Option<FnGetTemp>,
    fn_core: Option<FnGetTemp>,
    available: bool,
    detail: String,
}

// Safety: ADLX wrapper functions are only ever called from the single dedicated worker thread.
unsafe impl Send for AdlxBackend {}

impl AdlxBackend {
    pub fn load() -> Self {
        let dll_path = exe_dir().join("ThermalInterop.dll");
        if !dll_path.exists() {
            return Self::unavailable(format!("Missing {}", dll_path.display()));
        }

        let lib = match unsafe { Library::new(&dll_path) } {
            Ok(l) => l,
            Err(e) => return Self::unavailable(format!("Failed to load ThermalInterop.dll: {e}")),
        };

        let init: FnInit = match unsafe { lib.get::<FnInit>(b"InitADLX\0") } {
            Ok(s) => *s,
            Err(e) => return Self::unavailable(format!("Symbol InitADLX missing: {e}")),
        };
        let cleanup: FnCleanup = match unsafe { lib.get::<FnCleanup>(b"CleanupADLX\0") } {
            Ok(s) => *s,
            Err(e) => return Self::unavailable(format!("Symbol CleanupADLX missing: {e}")),
        };
        let hotspot: FnGetTemp = match unsafe { lib.get::<FnGetTemp>(b"GetGPUHotspotTemp\0") } {
            Ok(s) => *s,
            Err(e) => return Self::unavailable(format!("Symbol GetGPUHotspotTemp missing: {e}")),
        };
        let core: FnGetTemp = match unsafe { lib.get::<FnGetTemp>(b"GetGPUCoreTemp\0") } {
            Ok(s) => *s,
            Err(e) => return Self::unavailable(format!("Symbol GetGPUCoreTemp missing: {e}")),
        };

        if unsafe { init() } {
            tracing::info!("ADLX initialized via {}", dll_path.display());
            Self {
                _lib: Some(lib),
                fn_cleanup: Some(cleanup),
                fn_hotspot: Some(hotspot),
                fn_core: Some(core),
                available: true,
                detail: "ADLX connected (ThermalInterop.dll)".to_string(),
            }
        } else {
            Self::unavailable("InitADLX returned false (check AMD GPU drivers)".to_string())
        }
    }

    fn unavailable(reason: String) -> Self {
        tracing::warn!("ADLX unavailable: {reason}");
        Self {
            _lib: None,
            fn_cleanup: None,
            fn_hotspot: None,
            fn_core: None,
            available: false,
            detail: reason,
        }
    }
}

impl Drop for AdlxBackend {
    fn drop(&mut self) {
        if self.available {
            if let Some(cleanup) = self.fn_cleanup {
                unsafe { cleanup() };
            }
        }
    }
}

impl GpuTelemetry for AdlxBackend {
    fn is_available(&self) -> bool {
        self.available
    }

    fn read_temps(&mut self) -> (Option<f64>, Option<f64>) {
        if !self.available {
            return (None, None);
        }
        let core = self.fn_core.map(|f| unsafe { f() }).filter(|v| v.is_finite() && *v > 0.0 && *v < 150.0);
        let hotspot = self
            .fn_hotspot
            .map(|f| unsafe { f() })
            .filter(|v| v.is_finite() && *v > 0.0 && *v < 150.0);
        (core, hotspot)
    }

    fn status_detail(&self) -> String {
        self.detail.clone()
    }
}

pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}
