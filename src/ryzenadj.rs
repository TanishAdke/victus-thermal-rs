use crate::adlx::exe_dir;
use crate::telemetry::{SmuBackend, SmuTelemetry};
use libloading::Library;
use std::ffi::c_void;
use std::os::raw::{c_int, c_ulong};

type FnInit = unsafe extern "C" fn() -> *mut c_void;
type FnCleanup = unsafe extern "C" fn(*mut c_void);
type FnRefresh = unsafe extern "C" fn(*mut c_void) -> c_int;
type FnInitTable = unsafe extern "C" fn(*mut c_void) -> c_int;
type FnSetU32 = unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int;
type FnGetF32 = unsafe extern "C" fn(*mut c_void) -> f32;

struct RyzenFns {
    init: FnInit,
    cleanup: FnCleanup,
    init_table: Option<FnInitTable>,
    refresh_table: Option<FnRefresh>,
    set_stapm_limit: Option<FnSetU32>,
    set_fast_limit: Option<FnSetU32>,
    set_slow_limit: Option<FnSetU32>,
    get_tctl_temp_value: Option<FnGetF32>,
    get_socket_power: Option<FnGetF32>,
    get_stapm_value: Option<FnGetF32>,
    get_stapm_limit: Option<FnGetF32>,
    get_apu_skin_temp_value: Option<FnGetF32>,
    get_dgpu_skin_temp_value: Option<FnGetF32>,
}

pub struct RyzenAdjBackend {
    _lib: Option<Library>,
    fns: Option<RyzenFns>,
    handle: *mut c_void,
    table_ready: bool,
    available: bool,
    detail: String,
}

// Safety: Owned exclusively by the dedicated background worker thread.
unsafe impl Send for RyzenAdjBackend {}

impl RyzenAdjBackend {
    pub fn load() -> Self {
        let dir = exe_dir();
        if !dir.join("WinRing0x64.sys").exists() {
            return Self::unavailable(
                "WinRing0x64.sys missing (removed by Windows Defender or not present) — CPPC fallback active"
                    .to_string(),
            );
        }
        let dll_path = dir.join("libryzenadj.dll");
        if !dll_path.exists() {
            return Self::unavailable(format!("Missing {}", dll_path.display()));
        }

        let lib = match unsafe { Library::new(&dll_path) } {
            Ok(l) => l,
            Err(e) => return Self::unavailable(format!("Failed to load libryzenadj.dll: {e}")),
        };

        let init = match unsafe { lib.get::<FnInit>(b"init_ryzenadj\0") } {
            Ok(s) => *s,
            Err(e) => return Self::unavailable(format!("Symbol init_ryzenadj missing: {e}")),
        };
        let cleanup = match unsafe { lib.get::<FnCleanup>(b"cleanup_ryzenadj\0") } {
            Ok(s) => *s,
            Err(e) => return Self::unavailable(format!("Symbol cleanup_ryzenadj missing: {e}")),
        };

        let opt_set = |name: &[u8]| unsafe { lib.get::<FnSetU32>(name).ok().map(|s| *s) };
        let opt_get = |name: &[u8]| unsafe { lib.get::<FnGetF32>(name).ok().map(|s| *s) };
        let opt_init_tbl = |name: &[u8]| unsafe { lib.get::<FnInitTable>(name).ok().map(|s| *s) };
        let opt_refresh = |name: &[u8]| unsafe { lib.get::<FnRefresh>(name).ok().map(|s| *s) };

        let fns = RyzenFns {
            init,
            cleanup,
            init_table: opt_init_tbl(b"init_table\0"),
            refresh_table: opt_refresh(b"refresh_table\0"),
            set_stapm_limit: opt_set(b"set_stapm_limit\0"),
            set_fast_limit: opt_set(b"set_fast_limit\0"),
            set_slow_limit: opt_set(b"set_slow_limit\0"),
            get_tctl_temp_value: opt_get(b"get_tctl_temp_value\0"),
            get_socket_power: opt_get(b"get_socket_power\0"),
            get_stapm_value: opt_get(b"get_stapm_value\0"),
            get_stapm_limit: opt_get(b"get_stapm_limit\0"),
            get_apu_skin_temp_value: opt_get(b"get_apu_skin_temp_value\0"),
            get_dgpu_skin_temp_value: opt_get(b"get_dgpu_skin_temp_value\0"),
        };

        let mut backend = Self {
            _lib: Some(lib),
            fns: Some(fns),
            handle: std::ptr::null_mut(),
            table_ready: false,
            available: false,
            detail: "Loaded libryzenadj.dll".to_string(),
        };

        if let Err(e) = backend.try_reinit() {
            backend.detail = e;
        }
        backend
    }

    fn unavailable(reason: String) -> Self {
        tracing::warn!("RyzenAdj unavailable: {reason}");
        Self {
            _lib: None,
            fns: None,
            handle: std::ptr::null_mut(),
            table_ready: false,
            available: false,
            detail: reason,
        }
    }

    fn cleanup_handle(&mut self) {
        if !self.handle.is_null() {
            if let Some(fns) = &self.fns {
                unsafe { (fns.cleanup)(self.handle) };
            }
            self.handle = std::ptr::null_mut();
        }
        self.table_ready = false;
        self.available = false;
    }

    fn read_metric(f: Option<FnGetF32>, handle: *mut c_void, max_valid: f64) -> Option<f64> {
        let func = f?;
        let val = unsafe { func(handle) } as f64;
        if val.is_finite() && val > 0.0 && val < max_valid {
            Some(val)
        } else {
            None
        }
    }

    fn map_smu_error(name: &str, code: c_int) -> String {
        match code {
            -1 => format!("{name}: not supported on this CPU family (-1)"),
            -2 => format!("{name}: SMU timeout / busy (-2)"),
            -3 => format!("{name}: not supported by SMU (-3)"),
            -4 => format!("{name}: rejected by SMU (-4)"),
            other => format!("{name}: failed with code {other}"),
        }
    }
}

impl Drop for RyzenAdjBackend {
    fn drop(&mut self) {
        self.cleanup_handle();
    }
}

impl SmuBackend for RyzenAdjBackend {
    fn is_available(&self) -> bool {
        self.available && !self.handle.is_null()
    }

    fn try_reinit(&mut self) -> Result<(), String> {
        self.cleanup_handle();
        if !exe_dir().join("WinRing0x64.sys").exists() {
            self.available = false;
            self.detail =
                "WinRing0x64.sys missing (removed by Windows Defender or not present) — CPPC fallback active"
                    .to_string();
            return Err(self.detail.clone());
        }
        let Some(fns) = &self.fns else {
            return Err(self.detail.clone());
        };

        let h = unsafe { (fns.init)() };
        if h.is_null() {
            self.available = false;
            self.detail =
                "init_ryzenadj returned NULL (WinRing0 blocked by EAC/Defender or not Admin)"
                    .to_string();
            tracing::warn!("{}", self.detail);
            return Err(self.detail.clone());
        }

        self.handle = h;
        self.table_ready = match fns.init_table {
            Some(init_tbl) => unsafe { init_tbl(h) == 0 },
            None => false,
        };
        self.available = true;
        self.detail = if self.table_ready {
            "RyzenAdj SMU + PM table active".to_string()
        } else {
            "RyzenAdj SMU active (PM table unavailable)".to_string()
        };
        tracing::info!("{}", self.detail);
        Ok(())
    }

    fn read_telemetry(&mut self) -> SmuTelemetry {
        if !self.is_available() {
            return SmuTelemetry::default();
        }
        let Some(fns) = &self.fns else {
            return SmuTelemetry::default();
        };

        if let Some(refresh) = fns.refresh_table {
            let res = unsafe { refresh(self.handle) };
            if res != 0 {
                return SmuTelemetry::default();
            }
            self.table_ready = true;
        }

        SmuTelemetry {
            tctl_temp_c: Self::read_metric(fns.get_tctl_temp_value, self.handle, 140.0),
            socket_power_w: Self::read_metric(fns.get_socket_power, self.handle, 250.0),
            stapm_value_w: Self::read_metric(fns.get_stapm_value, self.handle, 250.0),
            stapm_limit_w: Self::read_metric(fns.get_stapm_limit, self.handle, 250.0),
            apu_skin_temp_c: Self::read_metric(fns.get_apu_skin_temp_value, self.handle, 120.0),
            dgpu_skin_temp_c: Self::read_metric(fns.get_dgpu_skin_temp_value, self.handle, 120.0),
        }
    }

    fn set_power_limits_w(&mut self, stapm_w: u32, fast_w: u32, slow_w: u32) -> Result<(), String> {
        if !self.is_available() {
            return Err(self.detail.clone());
        }
        let Some(fns) = &self.fns else {
            return Err("libryzenadj.dll not loaded".to_string());
        };

        let stapm_mw = stapm_w.saturating_mul(1000) as c_ulong;
        let fast_mw = fast_w.saturating_mul(1000) as c_ulong;
        let slow_mw = slow_w.saturating_mul(1000) as c_ulong;

        let mut ok_count = 0usize;
        let mut errors = Vec::new();

        for (name, func, val) in [
            ("set_stapm_limit", fns.set_stapm_limit, stapm_mw),
            ("set_fast_limit", fns.set_fast_limit, fast_mw),
            ("set_slow_limit", fns.set_slow_limit, slow_mw),
        ] {
            if let Some(f) = func {
                let code = unsafe { f(self.handle, val) };
                if code == 0 {
                    ok_count += 1;
                } else {
                    errors.push(Self::map_smu_error(name, code));
                }
            }
        }

        if ok_count == 0 {
            let msg = if errors.is_empty() {
                "No RyzenAdj power limit functions available".to_string()
            } else {
                errors.join("; ")
            };
            Err(msg)
        } else {
            if !errors.is_empty() {
                tracing::debug!("Partial SMU write: {}", errors.join("; "));
            }
            Ok(())
        }
    }

    fn status_detail(&self) -> String {
        self.detail.clone()
    }
}
