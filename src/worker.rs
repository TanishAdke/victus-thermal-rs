use crate::adlx::AdlxBackend;
use crate::config::{AppConfig, ProfileId};
use crate::controller::ThermostatController;
use crate::mock::create_mock_backends;
use crate::powercfg::NativePowerCfg;
use crate::ryzenadj::RyzenAdjBackend;
use crate::telemetry::{
    BackendMode, CppcBackend, GpuTelemetry, HistoryPoint, HistoryRing, PowerSource, SensorReading,
    SmuBackend, TelemetrySnapshot,
};
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Clone)]
pub enum WorkerCommand {
    UpdateConfig(AppConfig),
    ApplyNow(AppConfig),
    SetPaused(bool),
    ForceSmuProbe,
    RestoreDefaultsNow,
    Shutdown,
}

pub struct WorkerHandle {
    pub cmd_tx: Sender<WorkerCommand>,
    pub snap_rx: Receiver<TelemetrySnapshot>,
    join: Option<JoinHandle<()>>,
}

impl WorkerHandle {
    pub fn send(&self, cmd: WorkerCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn shutdown(&mut self) {
        let _ = self.cmd_tx.send(WorkerCommand::Shutdown);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn spawn_worker(initial_config: AppConfig) -> WorkerHandle {
    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
    // Bounded(2) keeps only the freshest snapshots for the UI thread.
    let (snap_tx, snap_rx) = crossbeam_channel::bounded(2);

    let join = thread::Builder::new()
        .name("thermal-worker".to_string())
        .spawn(move || run_worker(initial_config, cmd_rx, snap_tx))
        .expect("Failed to spawn thermal worker thread");

    WorkerHandle {
        cmd_tx,
        snap_rx,
        join: Some(join),
    }
}

fn build_backends(
    mock_mode: bool,
) -> (Box<dyn GpuTelemetry>, Box<dyn SmuBackend>, Box<dyn CppcBackend>) {
    if mock_mode {
        tracing::info!("Starting in MOCK simulator mode.");
        create_mock_backends()
    } else {
        (
            Box::new(AdlxBackend::load()),
            Box::new(RyzenAdjBackend::load()),
            Box::new(NativePowerCfg::new()),
        )
    }
}

fn restore_defaults(
    smu: &mut dyn SmuBackend,
    cppc: &mut dyn CppcBackend,
    restore_power_w: u32,
) {
    tracing::info!(
        "Restoring system defaults: boost=ON, STAPM/Fast/Slow={}W",
        restore_power_w
    );
    if let Err(e) = cppc.set_boost_enabled(true) {
        tracing::warn!("Failed to restore CPPC boost: {e}");
    }
    if smu.is_available() {
        if let Err(e) = smu.set_power_limits_w(restore_power_w, restore_power_w, restore_power_w) {
            tracing::warn!("Failed to restore SMU power limit: {e}");
        }
    }
}

fn run_worker(
    mut config: AppConfig,
    cmd_rx: Receiver<WorkerCommand>,
    snap_tx: Sender<TelemetrySnapshot>,
) {
    let (mut gpu, mut smu, mut cppc) = build_backends(config.mock_mode);
    let mut active_mock = config.mock_mode;

    let mut paused = !config.start_active;
    let init_profile = config.active_profile_settings();
    let mut controller = ThermostatController::new(init_profile.max_power_w, config.ema_alpha);

    let max_pts = ((config.history_seconds as u64 * 1000) / config.poll_interval_ms.max(250)) as usize;
    let mut history = HistoryRing::new(max_pts);

    let mut smu_failures: u32 = 0;
    let mut smu_healthy = smu.is_available();
    let mut last_smu_probe = Instant::now();
    let mut last_reapply = Instant::now();
    let mut last_tick = Instant::now();
    let mut last_wall = SystemTime::now();
    let mut prev_power_source = cppc.read_power_source();
    let mut last_error: Option<String> = None;

    // Session metrics
    let mut peak_hotspot_c = 0.0_f64;
    let mut peak_cpu_tctl_c = 0.0_f64;
    let mut throttle_seconds = 0.0_f64;
    let mut fallback_seconds = 0.0_f64;
    let mut smu_reset_count = 0_u64;
    let mut wake_count = 0_u64;

    let mut pending_cmd: Option<WorkerCommand> = None;

    loop {
        // Drain pending commands first.
        let mut should_exit = false;
        while let Some(cmd) = pending_cmd.take().or_else(|| match cmd_rx.try_recv() {
            Ok(c) => Some(c),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                should_exit = true;
                None
            }
        }) {
            match cmd {
                WorkerCommand::UpdateConfig(new_cfg) => {
                    let mock_changed = new_cfg.mock_mode != active_mock;
                    config = new_cfg;
                    controller.hotspot_ema.set_alpha(config.ema_alpha);
                    controller.cpu_tctl_ema.set_alpha(config.ema_alpha);
                    let pts = ((config.history_seconds as u64 * 1000)
                        / config.poll_interval_ms.max(250)) as usize;
                    history.set_capacity(pts);

                    if mock_changed {
                        restore_defaults(smu.as_mut(), cppc.as_mut(), config.default_restore_power_w);
                        let (g, s, c) = build_backends(config.mock_mode);
                        gpu = g;
                        smu = s;
                        cppc = c;
                        active_mock = config.mock_mode;
                        smu_failures = 0;
                        smu_healthy = smu.is_available();
                        last_smu_probe = Instant::now();
                        last_error = None;
                        controller.hotspot_ema.reset();
                        controller.cpu_tctl_ema.reset();
                        controller.reset_pid();
                    }
                }
                WorkerCommand::ApplyNow(new_cfg) => {
                    let mock_changed = new_cfg.mock_mode != active_mock;
                    config = new_cfg;
                    paused = false;
                    controller.hotspot_ema.set_alpha(config.ema_alpha);
                    controller.cpu_tctl_ema.set_alpha(config.ema_alpha);
                    controller.reset_pid();
                    let pts = ((config.history_seconds as u64 * 1000)
                        / config.poll_interval_ms.max(250)) as usize;
                    history.set_capacity(pts);
                    if mock_changed {
                        restore_defaults(smu.as_mut(), cppc.as_mut(), config.default_restore_power_w);
                        let (g, s, c) = build_backends(config.mock_mode);
                        gpu = g;
                        smu = s;
                        cppc = c;
                        active_mock = config.mock_mode;
                        smu_failures = 0;
                        smu_healthy = smu.is_available();
                        last_smu_probe = Instant::now();
                        last_error = None;
                    }
                    // Force an immediate SMU write on this tick.
                    last_reapply = Instant::now() - Duration::from_secs(config.reapply_interval_s + 1);
                    tracing::info!(
                        "Applied config: profile={:?}, target_hotspot={}°C, {}-{}W",
                        config.active_profile,
                        config.active_profile_settings().target_hotspot_c,
                        config.active_profile_settings().min_power_w,
                        config.active_profile_settings().max_power_w
                    );
                }
                WorkerCommand::SetPaused(p) => {
                    paused = p;
                    if paused {
                        restore_defaults(smu.as_mut(), cppc.as_mut(), config.default_restore_power_w);
                    }
                }
                WorkerCommand::ForceSmuProbe => {
                    if !active_mock {
                        match smu.try_reinit() {
                            Ok(()) => {
                                smu_healthy = true;
                                smu_failures = 0;
                                last_error = None;
                                tracing::info!("Manual SMU re-probe succeeded.");
                            }
                            Err(e) => {
                                smu_healthy = false;
                                last_error = Some(e);
                            }
                        }
                        last_smu_probe = Instant::now();
                    }
                }
                WorkerCommand::RestoreDefaultsNow => {
                    restore_defaults(smu.as_mut(), cppc.as_mut(), config.default_restore_power_w);
                }
                WorkerCommand::Shutdown => {
                    should_exit = true;
                    break;
                }
            }
        }

        if should_exit || crate::win_hooks::is_shutdown_requested() {
            break;
        }

        let now = Instant::now();
        let now_wall = SystemTime::now();
        let wall_gap_s = now_wall
            .duration_since(last_wall)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let dt_sec = now.duration_since(last_tick).as_secs_f64().max(0.05);
        last_tick = now;
        last_wall = now_wall;

        // Detect sleep/hibernate/Modern Standby wake via wall-clock or monotonic gap.
        let wake_threshold_s = (config.poll_interval_ms as f64 / 1000.0) + 8.0;
        let woke_from_sleep = wall_gap_s > wake_threshold_s || dt_sec > wake_threshold_s;
        if woke_from_sleep {
            wake_count += 1;
            tracing::info!(
                "System resume detected (gap {:.1}s) — re-initializing RyzenAdj SMU & re-applying profile.",
                wall_gap_s.max(dt_sec)
            );
            controller.hotspot_ema.reset();
            controller.cpu_tctl_ema.reset();
            controller.reset_pid();
            if !active_mock && !config.cppc_only_mode {
                match smu.try_reinit() {
                    Ok(()) => {
                        smu_healthy = true;
                        smu_failures = 0;
                        last_error = None;
                    }
                    Err(e) => {
                        smu_healthy = false;
                        last_error = Some(e);
                    }
                }
            }
            last_reapply = now - Duration::from_secs(config.reapply_interval_s + 1);
        }

        // Read telemetry
        let (gpu_core_c, gpu_hotspot_c) = gpu.read_temps();
        let smu_tel = if smu_healthy {
            smu.read_telemetry()
        } else {
            Default::default()
        };
        let power_source = cppc.read_power_source();

        // Track WinRing0x64.sys presence (honest detection — no Defender bypass/auto-restore).
        let winring0_present = active_mock || crate::adlx::exe_dir().join("WinRing0x64.sys").exists();

        // Auto-switch to Gaming preset & activate when charger is plugged in (Battery -> AC).
        let mut auto_profile_event: Option<(ProfileId, String)> = None;
        if config.ac_auto_gaming
            && prev_power_source == PowerSource::Battery
            && power_source == PowerSource::Ac
        {
            config.active_profile = ProfileId::Gaming;
            paused = false;
            controller.reset_pid();
            last_reapply = now - Duration::from_secs(config.reapply_interval_s + 1);
            let msg = "Charger connected — switched to Gaming preset".to_string();
            tracing::info!("{msg}");
            auto_profile_event = Some((ProfileId::Gaming, msg));
        } else if config.battery_auto_silent
            && prev_power_source == PowerSource::Ac
            && power_source == PowerSource::Battery
        {
            let msg = "On battery — using Silent preset".to_string();
            tracing::info!("{msg}");
            auto_profile_event = Some((ProfileId::Silent, msg));
        }
        prev_power_source = power_source;

        let reading = SensorReading {
            gpu_core_c,
            gpu_hotspot_c,
            cpu_tctl_c: smu_tel.tctl_temp_c,
            socket_power_w: smu_tel.socket_power_w,
            stapm_value_w: smu_tel.stapm_value_w,
            stapm_limit_w: smu_tel.stapm_limit_w,
            apu_skin_temp_c: smu_tel.apu_skin_temp_c,
            dgpu_skin_temp_c: smu_tel.dgpu_skin_temp_c,
            power_source,
        };

        if let Some(h) = reading.gpu_hotspot_c {
            if h > peak_hotspot_c {
                peak_hotspot_c = h;
            }
        }
        if let Some(c) = reading.cpu_tctl_c {
            if c > peak_cpu_tctl_c {
                peak_cpu_tctl_c = c;
            }
        }

        // Auto-select Silent profile when running on battery if enabled.
        let effective_profile = if config.battery_auto_silent && power_source == PowerSource::Battery {
            crate::config::ThermalProfile::preset(ProfileId::Silent)
        } else {
            config.active_profile_settings()
        };

        // Detect HP SmartShift resetting our STAPM limit behind our back.
        let mut smartshift_reset = false;
        if smu_healthy && !paused && !config.cppc_only_mode {
            if let Some(actual_limit) = reading.stapm_limit_w {
                if (actual_limit - controller.current_power_w as f64).abs() > 2.5 {
                    smartshift_reset = true;
                    smu_reset_count += 1;
                }
            }
        }

        // Periodic SMU re-probe when currently in fallback (skip if WinRing0x64.sys is missing).
        if !smu_healthy
            && winring0_present
            && !config.cppc_only_mode
            && !paused
            && now.duration_since(last_smu_probe) >= Duration::from_secs(config.smu_probe_interval_s)
        {
            last_smu_probe = now;
            if smu.try_reinit().is_ok() {
                tracing::info!("SMU re-probe succeeded — leaving CPPC fallback.");
                smu_healthy = true;
                smu_failures = 0;
                last_error = None;
            }
        }

        let reapply_due =
            woke_from_sleep || smartshift_reset || now.duration_since(last_reapply) >= Duration::from_secs(config.reapply_interval_s);

        let decision = controller.step(
            reading.gpu_hotspot_c,
            reading.cpu_tctl_c,
            &effective_profile,
            config.drive_with_cpu_tctl,
            paused,
            smu_healthy,
            config.cppc_only_mode,
            dt_sec,
            reapply_due,
            config.boost_dwell_seconds as f64,
            config.boost_off_power_threshold_w,
        );

        // Separate STAPM / Slow / Fast power limits for snappier bursts at the same sustained temp.
        let stapm_w = decision.target_power_w;
        let max_slow_cap = effective_profile.max_power_w.saturating_add(config.slow_boost_offset_w);
        let max_fast_cap = effective_profile.max_power_w.saturating_add(config.fast_boost_offset_w);
        let slow_w = stapm_w.saturating_add(config.slow_boost_offset_w).min(max_slow_cap);
        let fast_w = stapm_w.saturating_add(config.fast_boost_offset_w).min(max_fast_cap);

        let mut status_message = decision.reason;

        if !paused && decision.next_mode != BackendMode::Degraded {
            if let Err(e) = cppc.set_boost_enabled(decision.boost_enabled) {
                tracing::warn!("CPPC update failed: {e}");
                last_error = Some(e);
            }

            if decision.force_apply_smu && smu_healthy && !config.cppc_only_mode {
                match smu.set_power_limits_w(stapm_w, fast_w, slow_w) {
                    Ok(()) => {
                        smu_failures = 0;
                        last_reapply = now;
                    }
                    Err(e) => {
                        smu_failures += 1;
                        tracing::warn!(
                            "SMU write failure #{smu_failures}/{}: {e}",
                            config.smu_failure_threshold
                        );
                        last_error = Some(e);
                        if smu_failures >= config.smu_failure_threshold {
                            smu_healthy = false;
                            last_smu_probe = now;
                            status_message =
                                "SMU blocked (EAC / WinRing0) — switched to CPPC fallback."
                                    .to_string();
                        }
                    }
                }
            }
        }

        if !paused && decision.target_power_w < effective_profile.max_power_w {
            throttle_seconds += dt_sec;
        }
        if !paused && decision.next_mode == BackendMode::CppcFallback {
            fallback_seconds += dt_sec;
        }

        history.push(HistoryPoint {
            t_sec: 0.0,
            gpu_hotspot_c: reading.gpu_hotspot_c,
            gpu_core_c: reading.gpu_core_c,
            cpu_tctl_c: reading.cpu_tctl_c,
            target_power_w: decision.target_power_w as f64,
            socket_power_w: reading.socket_power_w,
        });

        let snapshot = TelemetrySnapshot {
            elapsed_sec: history.elapsed_sec(),
            reading,
            smoothed_hotspot_c: controller.hotspot_ema.current(),
            smoothed_cpu_tctl_c: controller.cpu_tctl_ema.current(),
            mode: decision.next_mode,
            status_message,
            last_error: last_error.clone(),
            target_power_w: stapm_w,
            target_slow_w: slow_w,
            target_fast_w: fast_w,
            boost_enabled: decision.boost_enabled,
            smu_available: smu_healthy,
            adlx_available: gpu.is_available(),
            winring0_present,
            adlx_detail: gpu.status_detail(),
            smu_detail: smu.status_detail(),
            smu_reset_count,
            wake_count,
            auto_profile_event,
            peak_hotspot_c,
            peak_cpu_tctl_c,
            throttle_seconds,
            fallback_seconds,
            is_mock: active_mock,
            history: history.to_vec(),
        };

        // Non-blocking send: drop stale frame if UI is busy/minimized.
        let _ = snap_tx.try_send(snapshot);

        // Sleep using recv_timeout so commands respond instantly.
        let wait = Duration::from_millis(config.poll_interval_ms);
        if let Ok(cmd) = cmd_rx.recv_timeout(wait) {
            pending_cmd = Some(cmd);
        }
    }

    // Guaranteed cleanup on worker exit.
    restore_defaults(smu.as_mut(), cppc.as_mut(), config.default_restore_power_w);
    tracing::info!("Thermal worker exited cleanly.");
}
