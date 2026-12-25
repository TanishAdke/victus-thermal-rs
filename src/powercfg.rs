use crate::telemetry::{CppcBackend, PowerSource};
use windows::core::GUID;
use windows::Win32::Foundation::LocalFree;
use windows::Win32::System::Power::{
    GetSystemPowerStatus, PowerGetActiveScheme, PowerSetActiveScheme, PowerWriteACValueIndex,
    PowerWriteDCValueIndex, SYSTEM_POWER_STATUS,
};

// Standard Windows Power Plan subgroup & setting GUIDs (same as powercfg aliases):
// SUB_PROCESSOR: 54533251-82be-4824-96c1-47b60b740d00
const GUID_SUB_PROCESSOR: GUID = GUID::from_u128(0x54533251_82be_4824_96c1_47b60b740d00);
// PROCTHROTTLEMAX: bc5038f7-23e0-4960-96da-33abaf5935ec
const GUID_PROCTHROTTLEMAX: GUID = GUID::from_u128(0xbc5038f7_23e0_4960_96da_33abaf5935ec);
// PERFBOOSTMODE: be337238-0d82-4146-a960-4f3749d470c7
const GUID_PERFBOOSTMODE: GUID = GUID::from_u128(0xbe337238_0d82_4146_a960_4f3749d470c7);

pub struct NativePowerCfg {
    last_boost_state: Option<bool>,
}

impl NativePowerCfg {
    pub fn new() -> Self {
        Self {
            last_boost_state: None,
        }
    }

    fn apply_boost(&self, enable: bool) -> Result<(), String> {
        let max_state: u32 = if enable { 100 } else { 99 };
        // 0 = Disabled, 2 = Aggressive (matches original v1 behavior).
        let boost_mode: u32 = if enable { 2 } else { 0 };

        unsafe {
            let mut scheme_ptr: *mut GUID = std::ptr::null_mut();
            let err = PowerGetActiveScheme(None, &mut scheme_ptr);
            if err.is_err() || scheme_ptr.is_null() {
                return Err(format!("PowerGetActiveScheme failed: {err:?}"));
            }
            let scheme = *scheme_ptr;
            let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(scheme_ptr.cast())));

            let checks = [
                PowerWriteACValueIndex(
                    None,
                    &scheme,
                    Some(&GUID_SUB_PROCESSOR),
                    Some(&GUID_PROCTHROTTLEMAX),
                    max_state,
                )
                .0,
                PowerWriteDCValueIndex(
                    None,
                    &scheme,
                    Some(&GUID_SUB_PROCESSOR),
                    Some(&GUID_PROCTHROTTLEMAX),
                    max_state,
                ),
                PowerWriteACValueIndex(
                    None,
                    &scheme,
                    Some(&GUID_SUB_PROCESSOR),
                    Some(&GUID_PERFBOOSTMODE),
                    boost_mode,
                )
                .0,
                PowerWriteDCValueIndex(
                    None,
                    &scheme,
                    Some(&GUID_SUB_PROCESSOR),
                    Some(&GUID_PERFBOOSTMODE),
                    boost_mode,
                ),
                PowerSetActiveScheme(None, Some(&scheme)).0,
            ];

            for (idx, code) in checks.iter().enumerate() {
                if *code != 0 {
                    return Err(format!("powrprof call #{idx} failed with Win32 error {code}"));
                }
            }
        }

        tracing::info!(
            "CPPC power scheme updated directly via powrprof.dll: boost={}",
            if enable { "ON (100% / Aggressive)" } else { "OFF (99% / Disabled)" }
        );
        Ok(())
    }
}

impl CppcBackend for NativePowerCfg {
    fn set_boost_enabled(&mut self, enable: bool) -> Result<(), String> {
        if self.last_boost_state == Some(enable) {
            return Ok(());
        }
        self.apply_boost(enable)?;
        self.last_boost_state = Some(enable);
        Ok(())
    }

    fn read_power_source(&self) -> PowerSource {
        let mut status = SYSTEM_POWER_STATUS::default();
        let ok = unsafe { GetSystemPowerStatus(&mut status) };
        if ok.is_err() {
            return PowerSource::Unknown;
        }
        match status.ACLineStatus {
            1 => PowerSource::Ac,
            0 => PowerSource::Battery,
            _ => PowerSource::Unknown,
        }
    }
}
