use std::collections::VecDeque;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PowerSource {
    Ac,
    Battery,
    #[default]
    Unknown,
}

impl PowerSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ac => "AC Power",
            Self::Battery => "Battery",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendMode {
    Initializing,
    ActiveSmu,
    CppcFallback,
    ThermalEmergency,
    Paused,
    Degraded,
}

impl BackendMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Initializing => "Initializing",
            Self::ActiveSmu => "Active SMU (RyzenAdj)",
            Self::CppcFallback => "CPPC Fallback (EAC / Driver Safe)",
            Self::ThermalEmergency => "Thermal Emergency",
            Self::Paused => "Paused",
            Self::Degraded => "Degraded (No Temp Sensors)",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SensorReading {
    pub gpu_core_c: Option<f64>,
    pub gpu_hotspot_c: Option<f64>,
    pub cpu_tctl_c: Option<f64>,
    pub socket_power_w: Option<f64>,
    pub stapm_value_w: Option<f64>,
    pub stapm_limit_w: Option<f64>,
    pub apu_skin_temp_c: Option<f64>,
    pub dgpu_skin_temp_c: Option<f64>,
    pub power_source: PowerSource,
}

#[derive(Debug, Clone)]
pub struct HistoryPoint {
    pub t_sec: f64,
    pub gpu_hotspot_c: Option<f64>,
    pub gpu_core_c: Option<f64>,
    pub cpu_tctl_c: Option<f64>,
    pub target_power_w: f64,
    pub socket_power_w: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct TelemetrySnapshot {
    pub elapsed_sec: f64,
    pub reading: SensorReading,
    pub smoothed_hotspot_c: Option<f64>,
    pub smoothed_cpu_tctl_c: Option<f64>,
    pub mode: BackendMode,
    pub status_message: String,
    pub last_error: Option<String>,
    pub target_power_w: u32,
    pub target_slow_w: u32,
    pub target_fast_w: u32,
    pub boost_enabled: bool,
    pub smu_available: bool,
    pub adlx_available: bool,
    pub winring0_present: bool,
    pub adlx_detail: String,
    pub smu_detail: String,
    pub smu_reset_count: u64,
    pub wake_count: u64,
    pub auto_profile_event: Option<(crate::config::ProfileId, String)>,
    pub peak_hotspot_c: f64,
    pub peak_cpu_tctl_c: f64,
    pub throttle_seconds: f64,
    pub fallback_seconds: f64,
    pub is_mock: bool,
    pub history: Vec<HistoryPoint>,
}

impl TelemetrySnapshot {
    pub fn initial(is_mock: bool) -> Self {
        Self {
            elapsed_sec: 0.0,
            reading: SensorReading::default(),
            smoothed_hotspot_c: None,
            smoothed_cpu_tctl_c: None,
            mode: BackendMode::Initializing,
            status_message: "Initializing hardware interfaces...".to_string(),
            last_error: None,
            target_power_w: 55,
            target_slow_w: 58,
            target_fast_w: 61,
            boost_enabled: true,
            smu_available: false,
            adlx_available: false,
            winring0_present: true,
            adlx_detail: String::new(),
            smu_detail: String::new(),
            smu_reset_count: 0,
            wake_count: 0,
            auto_profile_event: None,
            peak_hotspot_c: 0.0,
            peak_cpu_tctl_c: 0.0,
            throttle_seconds: 0.0,
            fallback_seconds: 0.0,
            is_mock,
            history: Vec::new(),
        }
    }
}

pub struct HistoryRing {
    points: VecDeque<HistoryPoint>,
    max_points: usize,
    start: Instant,
}

impl HistoryRing {
    pub fn new(max_points: usize) -> Self {
        Self {
            points: VecDeque::with_capacity(max_points),
            max_points: max_points.max(30),
            start: Instant::now(),
        }
    }

    pub fn set_capacity(&mut self, max_points: usize) {
        self.max_points = max_points.max(30);
        while self.points.len() > self.max_points {
            self.points.pop_front();
        }
    }

    pub fn elapsed_sec(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    pub fn push(&mut self, mut pt: HistoryPoint) {
        pt.t_sec = self.elapsed_sec();
        if self.points.len() >= self.max_points {
            self.points.pop_front();
        }
        self.points.push_back(pt);
    }

    pub fn to_vec(&self) -> Vec<HistoryPoint> {
        self.points.iter().cloned().collect()
    }
}

/// Hardware abstraction for GPU telemetry (real ADLX DLL or mock).
pub trait GpuTelemetry: Send {
    fn is_available(&self) -> bool;
    fn read_temps(&mut self) -> (Option<f64>, Option<f64>); // (core_c, hotspot_c)
    fn status_detail(&self) -> String;
}

/// Hardware abstraction for CPU/APU SMU control & telemetry (real libryzenadj.dll or mock).
pub trait SmuBackend: Send {
    fn is_available(&self) -> bool;
    fn try_reinit(&mut self) -> Result<(), String>;
    fn read_telemetry(&mut self) -> SmuTelemetry;
    fn set_power_limits_w(&mut self, stapm_w: u32, fast_w: u32, slow_w: u32) -> Result<(), String>;
    fn status_detail(&self) -> String;
}

#[derive(Debug, Clone, Default)]
pub struct SmuTelemetry {
    pub tctl_temp_c: Option<f64>,
    pub socket_power_w: Option<f64>,
    pub stapm_value_w: Option<f64>,
    pub stapm_limit_w: Option<f64>,
    pub apu_skin_temp_c: Option<f64>,
    pub dgpu_skin_temp_c: Option<f64>,
}

/// Abstraction for Windows CPPC boost mode control (`powrprof.dll` or mock).
pub trait CppcBackend: Send {
    fn set_boost_enabled(&mut self, enable: bool) -> Result<(), String>;
    fn read_power_source(&self) -> PowerSource;
}
