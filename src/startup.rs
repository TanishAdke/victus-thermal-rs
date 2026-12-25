use std::os::windows::process::CommandExt;
use std::process::Command;

const TASK_NAME: &str = "HPVictusThermalControllerRs";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Creates or removes a Windows Scheduled Task running at logon with highest privileges
/// so the elevated app launches silently without a UAC prompt.
pub fn set_run_at_startup(enable: bool) -> Result<(), String> {
    let output = if enable {
        let exe = std::env::current_exe()
            .map_err(|e| format!("Could not resolve exe path: {e}"))?;
        let tr = format!("\"{}\"", exe.display());
        Command::new("schtasks")
            .args([
                "/create",
                "/tn",
                TASK_NAME,
                "/tr",
                &tr,
                "/sc",
                "onlogon",
                "/rl",
                "highest",
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    } else {
        Command::new("schtasks")
            .args(["/delete", "/tn", TASK_NAME, "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    };

    let output = output.map_err(|e| format!("Failed to invoke schtasks: {e}"))?;
    if output.status.success() {
        tracing::info!("Startup task {} -> enabled={enable}", TASK_NAME);
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        Err(format!(
            "schtasks failed ({}): {} {}",
            output.status,
            stdout.trim(),
            stderr.trim()
        ))
    }
}
