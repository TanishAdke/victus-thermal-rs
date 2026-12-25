use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlAlgorithm {
    Hysteresis,
    Pid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProfileId {
    Silent,
    Balanced,
    Gaming,
    Custom,
}

impl ProfileId {
    pub fn label(self) -> &'static str {
        match self {
            Self::Silent => "Silent",
            Self::Balanced => "Balanced",
            Self::Gaming => "Gaming",
            Self::Custom => "Custom",
        }
    }

    pub const ALL: [ProfileId; 4] = [
        ProfileId::Silent,
        ProfileId::Balanced,
        ProfileId::Gaming,
        ProfileId::Custom,
    ];
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThermalProfile {
    pub target_hotspot_c: f64,
    pub target_cpu_tctl_c: f64,
    pub min_power_w: u32,
    pub max_power_w: u32,
    pub step_down_w: u32,
    pub step_up_w: u32,
    pub hysteresis_c: f64,
    pub critical_margin_c: f64,
    pub recovery_margin_c: f64,
    pub allow_cpu_boost: bool,
    pub algorithm: ControlAlgorithm,
    pub pid_kp: f64,
    pub pid_ki: f64,
    pub pid_kd: f64,
}

impl ThermalProfile {
    pub fn preset(id: ProfileId) -> Self {
        match id {
            ProfileId::Silent => Self {
                target_hotspot_c: 78.0,
                target_cpu_tctl_c: 80.0,
                min_power_w: 20,
                max_power_w: 40,
                step_down_w: 4,
                step_up_w: 1,
                hysteresis_c: 3.0,
                critical_margin_c: 8.0,
                recovery_margin_c: 5.0,
                allow_cpu_boost: false,
                algorithm: ControlAlgorithm::Hysteresis,
                pid_kp: 2.0,
                pid_ki: 0.25,
                pid_kd: 0.8,
            },
            ProfileId::Balanced => Self {
                target_hotspot_c: 85.0,
                target_cpu_tctl_c: 88.0,
                min_power_w: 25,
                max_power_w: 55,
                step_down_w: 3,
                step_up_w: 1,
                hysteresis_c: 3.0,
                critical_margin_c: 10.0,
                recovery_margin_c: 6.0,
                allow_cpu_boost: true,
                algorithm: ControlAlgorithm::Hysteresis,
                pid_kp: 2.2,
                pid_ki: 0.30,
                pid_kd: 0.9,
            },
            ProfileId::Gaming => Self {
                target_hotspot_c: 90.0,
                target_cpu_tctl_c: 93.0,
                min_power_w: 30,
                max_power_w: 65,
                step_down_w: 3,
                step_up_w: 1,
                hysteresis_c: 2.5,
                critical_margin_c: 8.0,
                recovery_margin_c: 5.0,
                allow_cpu_boost: true,
                algorithm: ControlAlgorithm::Pid,
                pid_kp: 2.5,
                pid_ki: 0.35,
                pid_kd: 1.0,
            },
            ProfileId::Custom => Self::preset(ProfileId::Balanced),
        }
    }

    pub fn sanitize(&mut self) {
        self.min_power_w = self.min_power_w.clamp(10, 100);
        self.max_power_w = self.max_power_w.clamp(self.min_power_w, 120);
        self.step_down_w = self.step_down_w.clamp(1, 15);
        self.step_up_w = self.step_up_w.clamp(1, 10);
        self.target_hotspot_c = self.target_hotspot_c.clamp(60.0, 100.0);
        self.target_cpu_tctl_c = self.target_cpu_tctl_c.clamp(60.0, 102.0);
        self.hysteresis_c = self.hysteresis_c.clamp(0.5, 10.0);
        self.critical_margin_c = self.critical_margin_c.clamp(3.0, 20.0);
        self.recovery_margin_c = self.recovery_margin_c.clamp(1.0, 15.0);
        self.pid_kp = self.pid_kp.clamp(0.0, 20.0);
        self.pid_ki = self.pid_ki.clamp(0.0, 5.0);
        self.pid_kd = self.pid_kd.clamp(0.0, 10.0);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub active_profile: ProfileId,
    pub custom_profile: ThermalProfile,
    pub poll_interval_ms: u64,
    pub reapply_interval_s: u64,
    pub ema_alpha: f64,
    pub smu_probe_interval_s: u64,
    pub smu_failure_threshold: u32,
    pub default_restore_power_w: u32,
    pub drive_with_cpu_tctl: bool,
    pub cppc_only_mode: bool,
    pub battery_auto_silent: bool,
    pub ac_auto_gaming: bool,
    pub boost_dwell_seconds: u64,
    pub boost_off_power_threshold_w: u32,
    pub fast_boost_offset_w: u32,
    pub slow_boost_offset_w: u32,
    pub minimize_to_tray_on_close: bool,
    pub start_minimized: bool,
    pub run_at_startup: bool,
    pub start_active: bool,
    pub mock_mode: bool,
    pub history_seconds: usize,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            active_profile: ProfileId::Balanced,
            custom_profile: ThermalProfile::preset(ProfileId::Balanced),
            poll_interval_ms: 1000,
            reapply_interval_s: 3,
            ema_alpha: 0.35,
            smu_probe_interval_s: 15,
            smu_failure_threshold: 2,
            default_restore_power_w: 65,
            drive_with_cpu_tctl: true,
            cppc_only_mode: false,
            battery_auto_silent: true,
            ac_auto_gaming: true,
            boost_dwell_seconds: 12,
            boost_off_power_threshold_w: 42,
            fast_boost_offset_w: 6,
            slow_boost_offset_w: 3,
            minimize_to_tray_on_close: true,
            start_minimized: false,
            run_at_startup: false,
            start_active: true,
            mock_mode: false,
            history_seconds: 180,
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        let base = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("config.toml")
    }

    pub fn active_profile_settings(&self) -> ThermalProfile {
        match self.active_profile {
            ProfileId::Custom => self.custom_profile.clone(),
            other => ThermalProfile::preset(other),
        }
    }

    pub fn sanitize(&mut self) {
        self.custom_profile.sanitize();
        self.poll_interval_ms = self.poll_interval_ms.clamp(250, 10_000);
        self.reapply_interval_s = self.reapply_interval_s.clamp(1, 30);
        self.ema_alpha = self.ema_alpha.clamp(0.05, 1.0);
        self.smu_probe_interval_s = self.smu_probe_interval_s.clamp(5, 120);
        self.smu_failure_threshold = self.smu_failure_threshold.clamp(1, 10);
        self.default_restore_power_w = self.default_restore_power_w.clamp(25, 120);
        self.boost_dwell_seconds = self.boost_dwell_seconds.clamp(0, 60);
        self.boost_off_power_threshold_w = self.boost_off_power_threshold_w.clamp(15, 100);
        self.fast_boost_offset_w = self.fast_boost_offset_w.clamp(0, 25);
        self.slow_boost_offset_w = self.slow_boost_offset_w.clamp(0, self.fast_boost_offset_w);
        self.history_seconds = self.history_seconds.clamp(60, 600);
    }

    pub fn load_from(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(raw) => match toml::from_str::<Self>(&raw) {
                Ok(mut cfg) => {
                    cfg.sanitize();
                    cfg
                }
                Err(e) => {
                    tracing::warn!("Failed to parse {}: {e}. Using defaults.", path.display());
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        let mut clean = self.clone();
        clean.sanitize();
        let serialized =
            toml::to_string_pretty(&clean).map_err(|e| format!("TOML serialize failed: {e}"))?;
        fs::write(path, serialized).map_err(|e| format!("Write {} failed: {e}", path.display()))
    }
}
