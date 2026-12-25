use crate::telemetry::{CppcBackend, GpuTelemetry, PowerSource, SmuBackend, SmuTelemetry};
use std::sync::{Arc, Mutex};

#[derive(Debug)]
struct SimState {
    gpu_hotspot_c: f64,
    gpu_core_c: f64,
    cpu_tctl_c: f64,
    power_limit_w: u32,
    boost_enabled: bool,
    tick: u64,
}

impl Default for SimState {
    fn default() -> Self {
        Self {
            gpu_hotspot_c: 76.0,
            gpu_core_c: 64.0,
            cpu_tctl_c: 72.0,
            power_limit_w: 55,
            boost_enabled: true,
            tick: 0,
        }
    }
}

impl SimState {
    fn step_physics(&mut self) {
        self.tick += 1;
        // Simulate a repeating gaming load wave.
        let wave = ((self.tick as f64) * 0.12).sin() * 6.0;
        let boost_heat = if self.boost_enabled { 9.0 } else { 0.0 };
        let power_heat = (self.power_limit_w as f64 - 25.0) * 0.55;

        let target_hotspot = 58.0 + power_heat + boost_heat + wave;
        let target_cpu = 56.0 + power_heat * 0.8 + boost_heat * 1.15 + wave * 0.7;

        self.gpu_hotspot_c += (target_hotspot - self.gpu_hotspot_c) * 0.25;
        self.gpu_core_c = self.gpu_hotspot_c - 11.5 - (wave * 0.1).abs();
        self.cpu_tctl_c += (target_cpu - self.cpu_tctl_c) * 0.25;
    }
}

pub struct MockGpu(Arc<Mutex<SimState>>);
pub struct MockSmu(Arc<Mutex<SimState>>);
pub struct MockCppc(Arc<Mutex<SimState>>);

pub fn create_mock_backends() -> (Box<dyn GpuTelemetry>, Box<dyn SmuBackend>, Box<dyn CppcBackend>)
{
    let state = Arc::new(Mutex::new(SimState::default()));
    (
        Box::new(MockGpu(Arc::clone(&state))),
        Box::new(MockSmu(Arc::clone(&state))),
        Box::new(MockCppc(state)),
    )
}

impl GpuTelemetry for MockGpu {
    fn is_available(&self) -> bool {
        true
    }

    fn read_temps(&mut self) -> (Option<f64>, Option<f64>) {
        if let Ok(mut s) = self.0.lock() {
            s.step_physics();
            (Some(s.gpu_core_c), Some(s.gpu_hotspot_c))
        } else {
            (None, None)
        }
    }

    fn status_detail(&self) -> String {
        "Mock ADLX GPU simulator active".to_string()
    }
}

impl SmuBackend for MockSmu {
    fn is_available(&self) -> bool {
        true
    }

    fn try_reinit(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn read_telemetry(&mut self) -> SmuTelemetry {
        if let Ok(s) = self.0.lock() {
            let draw = (s.power_limit_w as f64) * if s.boost_enabled { 0.96 } else { 0.78 };
            SmuTelemetry {
                tctl_temp_c: Some(s.cpu_tctl_c),
                socket_power_w: Some(draw),
                stapm_value_w: Some(draw * 0.95),
                stapm_limit_w: Some(s.power_limit_w as f64),
                apu_skin_temp_c: Some(41.5 + draw * 0.14),
                dgpu_skin_temp_c: Some(43.0 + draw * 0.18),
            }
        } else {
            SmuTelemetry::default()
        }
    }

    fn set_power_limits_w(&mut self, stapm_w: u32, _fast_w: u32, _slow_w: u32) -> Result<(), String> {
        if let Ok(mut s) = self.0.lock() {
            s.power_limit_w = stapm_w;
        }
        Ok(())
    }

    fn status_detail(&self) -> String {
        "Mock RyzenAdj SMU simulator active".to_string()
    }
}

impl CppcBackend for MockCppc {
    fn set_boost_enabled(&mut self, enable: bool) -> Result<(), String> {
        if let Ok(mut s) = self.0.lock() {
            s.boost_enabled = enable;
        }
        Ok(())
    }

    fn read_power_source(&self) -> PowerSource {
        PowerSource::Ac
    }
}
