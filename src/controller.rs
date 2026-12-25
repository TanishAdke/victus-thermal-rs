use crate::config::{ControlAlgorithm, ThermalProfile};
use crate::telemetry::BackendMode;

/// Exponential Moving Average smoother for noisy sensor readings.
#[derive(Debug, Clone)]
pub struct EmaFilter {
    alpha: f64,
    value: Option<f64>,
}

impl EmaFilter {
    pub fn new(alpha: f64) -> Self {
        Self {
            alpha: alpha.clamp(0.05, 1.0),
            value: None,
        }
    }

    pub fn set_alpha(&mut self, alpha: f64) {
        self.alpha = alpha.clamp(0.05, 1.0);
    }

    pub fn update(&mut self, sample: Option<f64>) -> Option<f64> {
        match (self.value, sample) {
            (_, None) => self.value,
            (None, Some(x)) => {
                self.value = Some(x);
                Some(x)
            }
            (Some(prev), Some(x)) => {
                let next = self.alpha * x + (1.0 - self.alpha) * prev;
                self.value = Some(next);
                Some(next)
            }
        }
    }

    pub fn current(&self) -> Option<f64> {
        self.value
    }

    pub fn reset(&mut self) {
        self.value = None;
    }
}

#[derive(Debug, Clone)]
pub struct ControlDecision {
    pub next_mode: BackendMode,
    pub target_power_w: u32,
    pub boost_enabled: bool,
    pub force_apply_smu: bool,
    pub reason: String,
}

/// Core thermostat controller supporting Asymmetric Hysteresis and PID modes,
/// plus clean state-machine transitions for SMU/EAC fallback and thermal emergency.
#[derive(Debug, Clone)]
pub struct ThermostatController {
    pub hotspot_ema: EmaFilter,
    pub cpu_tctl_ema: EmaFilter,
    pub current_power_w: u32,
    pub boost_enabled: bool,
    pub mode: BackendMode,
    integral: f64,
    prev_error: Option<f64>,
    ticks_since_apply: u64,
    boost_dwell_elapsed_s: f64,
}

impl ThermostatController {
    pub fn new(initial_power_w: u32, ema_alpha: f64) -> Self {
        Self {
            hotspot_ema: EmaFilter::new(ema_alpha),
            cpu_tctl_ema: EmaFilter::new(ema_alpha),
            current_power_w: initial_power_w,
            boost_enabled: true,
            mode: BackendMode::Initializing,
            integral: 0.0,
            prev_error: None,
            ticks_since_apply: 0,
            // Allow immediate action on the first tick after startup.
            boost_dwell_elapsed_s: 999.0,
        }
    }

    pub fn reset_pid(&mut self) {
        self.integral = 0.0;
        self.prev_error = None;
    }

    /// Computes normalized thermal error (> 0 means over target, < 0 means headroom).
    /// When `drive_with_cpu_tctl` is true, picks whichever sensor is closest to or over its target.
    fn effective_margin(
        hotspot: Option<f64>,
        cpu_tctl: Option<f64>,
        profile: &ThermalProfile,
        drive_with_cpu_tctl: bool,
    ) -> Option<(f64, &'static str, f64)> {
        let gpu_err = hotspot.map(|t| (t - profile.target_hotspot_c, "GPU Hotspot", t));
        let cpu_err = if drive_with_cpu_tctl {
            cpu_tctl.map(|t| (t - profile.target_cpu_tctl_c, "CPU Tctl", t))
        } else {
            None
        };

        match (gpu_err, cpu_err) {
            (Some(g), Some(c)) => {
                if g.0 >= c.0 {
                    Some(g)
                } else {
                    Some(c)
                }
            }
            (Some(g), None) => Some(g),
            (None, Some(c)) => Some(c),
            (None, None) => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        raw_hotspot: Option<f64>,
        raw_cpu_tctl: Option<f64>,
        profile: &ThermalProfile,
        drive_with_cpu_tctl: bool,
        paused: bool,
        smu_available: bool,
        cppc_only_mode: bool,
        dt_sec: f64,
        reapply_due: bool,
        boost_dwell_s: f64,
        boost_off_power_threshold_w: u32,
    ) -> ControlDecision {
        self.boost_dwell_elapsed_s += dt_sec.max(0.0);
        let smoothed_hotspot = self.hotspot_ema.update(raw_hotspot);
        let smoothed_cpu = self.cpu_tctl_ema.update(raw_cpu_tctl);

        if paused {
            self.mode = BackendMode::Paused;
            self.reset_pid();
            return ControlDecision {
                next_mode: BackendMode::Paused,
                target_power_w: profile.max_power_w,
                boost_enabled: true,
                force_apply_smu: false,
                reason: "Controller paused — monitoring only.".to_string(),
            };
        }

        let Some((error, driver_label, driver_temp)) =
            Self::effective_margin(smoothed_hotspot, smoothed_cpu, profile, drive_with_cpu_tctl)
        else {
            self.mode = BackendMode::Degraded;
            return ControlDecision {
                next_mode: BackendMode::Degraded,
                target_power_w: self.current_power_w,
                boost_enabled: self.boost_enabled,
                force_apply_smu: false,
                reason: "No temperature sensors available (ADLX/SMU).".to_string(),
            };
        };

        let use_smu = smu_available && !cppc_only_mode;
        let base_mode = if use_smu {
            BackendMode::ActiveSmu
        } else {
            BackendMode::CppcFallback
        };

        // Clamp current power cleanly when switching profiles.
        self.current_power_w = self
            .current_power_w
            .clamp(profile.min_power_w, profile.max_power_w);

        // Thermal emergency state check (sticky until cooled below recovery margin).
        let entering_emergency = error >= profile.critical_margin_c;
        let staying_emergency =
            self.mode == BackendMode::ThermalEmergency && error > -profile.recovery_margin_c;

        if entering_emergency || staying_emergency {
            let prev_boost = self.boost_enabled;
            self.mode = BackendMode::ThermalEmergency;
            self.current_power_w = profile.min_power_w;
            self.boost_enabled = false;
            if prev_boost {
                self.boost_dwell_elapsed_s = 0.0;
            }
            self.reset_pid();
            let reason = if use_smu {
                format!(
                    "EMERGENCY: {driver_label} at {driver_temp:.1}°C ({error:+.1}°C vs target). Floor {}W + boost OFF.",
                    profile.min_power_w
                )
            } else {
                format!(
                    "EMERGENCY: {driver_label} at {driver_temp:.1}°C ({error:+.1}°C vs target). CPPC boost OFF (SMU unavailable)."
                )
            };
            return ControlDecision {
                next_mode: BackendMode::ThermalEmergency,
                target_power_w: profile.min_power_w,
                boost_enabled: false,
                force_apply_smu: use_smu,
                reason,
            };
        }

        self.mode = base_mode;
        self.ticks_since_apply += 1;

        let mut new_power = self.current_power_w;
        let prev_boost = self.boost_enabled;
        let mut new_boost = if !profile.allow_cpu_boost {
            false
        } else {
            self.boost_enabled
        };

        let can_toggle_boost = self.boost_dwell_elapsed_s >= boost_dwell_s;

        let reason = match profile.algorithm {
            ControlAlgorithm::Hysteresis => {
                if error > 0.0 {
                    new_power = self
                        .current_power_w
                        .saturating_sub(profile.step_down_w)
                        .max(profile.min_power_w);
                    // Anti-flap: in SMU mode, only disable CPU boost once wattage is already
                    // throttled to/below the cutoff threshold and dwell time has elapsed.
                    let should_cut_boost = if use_smu {
                        new_power <= boost_off_power_threshold_w && can_toggle_boost
                    } else {
                        can_toggle_boost
                    };
                    if should_cut_boost {
                        new_boost = false;
                    }
                    if use_smu {
                        format!(
                            "{driver_label} {driver_temp:.1}°C (+{error:.1}°C) → {new_power}W, boost {}.",
                            if new_boost { "ON" } else { "OFF" }
                        )
                    } else {
                        format!(
                            "{driver_label} {driver_temp:.1}°C (+{error:.1}°C) → CPPC boost {} (EAC-safe).",
                            if new_boost { "ON" } else { "OFF" }
                        )
                    }
                } else if error < -profile.hysteresis_c {
                    if profile.allow_cpu_boost && can_toggle_boost {
                        new_boost = true;
                    }
                    new_power = self
                        .current_power_w
                        .saturating_add(profile.step_up_w)
                        .min(profile.max_power_w);
                    if use_smu {
                        format!(
                            "{driver_label} {driver_temp:.1}°C ({error:.1}°C) → ramping to {new_power}W."
                        )
                    } else {
                        format!(
                            "{driver_label} {driver_temp:.1}°C ({error:.1}°C) → CPPC boost {}.",
                            if new_boost { "ON" } else { "OFF" }
                        )
                    }
                } else if use_smu {
                    format!(
                        "{driver_label} {driver_temp:.1}°C in deadband — holding {new_power}W."
                    )
                } else {
                    format!(
                        "{driver_label} {driver_temp:.1}°C in deadband — CPPC mode ({}).",
                        if new_boost { "boost ON" } else { "boost OFF" }
                    )
                }
            }
            ControlAlgorithm::Pid => {
                let dt = dt_sec.max(0.1);
                // Positive error => too hot => negative delta power.
                self.integral = (self.integral + error * dt).clamp(-200.0, 200.0);
                let derivative = self
                    .prev_error
                    .map(|p| (error - p) / dt)
                    .unwrap_or(0.0);
                self.prev_error = Some(error);

                let adjustment =
                    -(profile.pid_kp * error + profile.pid_ki * self.integral + profile.pid_kd * derivative);
                let raw_target = profile.max_power_w as f64 + adjustment;
                let clamped = raw_target.round().clamp(
                    profile.min_power_w as f64,
                    profile.max_power_w as f64,
                ) as u32;
                new_power = clamped;

                if error > 1.5 {
                    let should_cut = if use_smu {
                        new_power <= boost_off_power_threshold_w && can_toggle_boost
                    } else {
                        can_toggle_boost
                    };
                    if should_cut {
                        new_boost = false;
                    }
                } else if error < -profile.hysteresis_c && profile.allow_cpu_boost && can_toggle_boost {
                    new_boost = true;
                }

                if use_smu {
                    format!(
                        "PID: {driver_label} {driver_temp:.1}°C (err {error:+.1}°C) → {new_power}W."
                    )
                } else {
                    format!(
                        "CPPC fallback: {driver_label} {driver_temp:.1}°C (err {error:+.1}°C), boost {}.",
                        if new_boost { "ON" } else { "OFF" }
                    )
                }
            }
        };

        let power_changed = new_power != self.current_power_w;
        self.current_power_w = new_power;
        self.boost_enabled = new_boost;
        if new_boost != prev_boost {
            self.boost_dwell_elapsed_s = 0.0;
        }

        if power_changed || reapply_due {
            self.ticks_since_apply = 0;
        }

        ControlDecision {
            next_mode: self.mode,
            target_power_w: new_power,
            boost_enabled: new_boost,
            force_apply_smu: use_smu && (power_changed || reapply_due),
            reason,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProfileId;

    #[test]
    fn ema_smooths_spikes() {
        let mut ema = EmaFilter::new(0.5);
        assert_eq!(ema.update(Some(80.0)), Some(80.0));
        assert_eq!(ema.update(Some(100.0)), Some(90.0));
        assert_eq!(ema.update(None), Some(90.0));
    }

    #[test]
    fn hysteresis_throttles_down_fast_and_recovers_slowly() {
        let mut ctrl = ThermostatController::new(55, 1.0);
        let profile = ThermalProfile::preset(ProfileId::Balanced); // target 85, step -3/+1, hyst 3

        // Over target at high wattage (55W > 42W cutoff) -> step down 3W, boost stays ON (anti-flap).
        let d1 = ctrl.step(Some(88.0), Some(75.0), &profile, true, false, true, false, 1.0, false, 12.0, 42);
        assert_eq!(d1.next_mode, BackendMode::ActiveSmu);
        assert_eq!(d1.target_power_w, 52);
        assert!(d1.boost_enabled);
        assert!(d1.force_apply_smu);

        // Inside deadband (83C is between 82 and 85) -> hold 52W.
        let d2 = ctrl.step(Some(83.0), Some(75.0), &profile, true, false, true, false, 1.0, false, 12.0, 42);
        assert_eq!(d2.target_power_w, 52);

        // Below hysteresis (80C < 82C) -> ramp up +1W, boost on.
        let d3 = ctrl.step(Some(80.0), Some(75.0), &profile, true, false, true, false, 1.0, false, 12.0, 42);
        assert_eq!(d3.target_power_w, 53);
        assert!(d3.boost_enabled);
    }

    #[test]
    fn boost_anti_flap_respects_threshold_and_dwell() {
        let mut ctrl = ThermostatController::new(40, 1.0);
        let profile = ThermalProfile::preset(ProfileId::Balanced);

        // At 40W (<= 42W cutoff) with initial dwell satisfied -> boost turns OFF.
        let d1 = ctrl.step(Some(88.0), Some(75.0), &profile, true, false, true, false, 1.0, false, 12.0, 42);
        assert!(!d1.boost_enabled);

        // Cool immediately 2s later -> dwell (12s) blocks boost flapping back ON.
        let d2 = ctrl.step(Some(78.0), Some(70.0), &profile, true, false, true, false, 2.0, false, 12.0, 42);
        assert!(!d2.boost_enabled);

        // After 12s more cool -> boost safely turns back ON.
        let d3 = ctrl.step(Some(78.0), Some(70.0), &profile, true, false, true, false, 12.0, false, 12.0, 42);
        assert!(d3.boost_enabled);
    }

    #[test]
    fn emergency_mode_latches_until_cooled() {
        let mut ctrl = ThermostatController::new(55, 1.0);
        let profile = ThermalProfile::preset(ProfileId::Balanced); // target 85, crit +10, recover -6

        let d1 = ctrl.step(Some(96.0), Some(80.0), &profile, true, false, true, false, 1.0, false, 12.0, 42);
        assert_eq!(d1.next_mode, BackendMode::ThermalEmergency);
        assert_eq!(d1.target_power_w, profile.min_power_w);
        assert!(!d1.boost_enabled);

        // Still warm (84C > 79C recovery threshold) -> stay in emergency.
        let d2 = ctrl.step(Some(84.0), Some(80.0), &profile, true, false, true, false, 1.0, false, 12.0, 42);
        assert_eq!(d2.next_mode, BackendMode::ThermalEmergency);

        // Cooled below 79C -> recover to ActiveSmu.
        let d3 = ctrl.step(Some(78.0), Some(72.0), &profile, true, false, true, false, 1.0, false, 12.0, 42);
        assert_eq!(d3.next_mode, BackendMode::ActiveSmu);
    }

    #[test]
    fn cppc_fallback_when_smu_unavailable() {
        let mut ctrl = ThermostatController::new(55, 1.0);
        let profile = ThermalProfile::preset(ProfileId::Balanced);

        let d = ctrl.step(Some(89.0), Some(80.0), &profile, true, false, false, false, 1.0, true, 12.0, 42);
        assert_eq!(d.next_mode, BackendMode::CppcFallback);
        assert!(!d.boost_enabled);
        assert!(!d.force_apply_smu);
    }

    #[test]
    fn power_is_clamped_to_profile_bounds() {
        let mut ctrl = ThermostatController::new(25, 1.0);
        let profile = ThermalProfile::preset(ProfileId::Silent); // min 20, max 40
        let d = ctrl.step(Some(90.0), Some(85.0), &profile, true, false, true, false, 1.0, false, 12.0, 42);
        assert!(d.target_power_w >= profile.min_power_w);
        assert!(d.target_power_w <= profile.max_power_w);
    }
}
