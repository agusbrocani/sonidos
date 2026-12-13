use anyhow::Result;

#[cfg(windows)]
pub fn open_installer() -> Result<()> {
    use anyhow::{Context, bail};
    use std::{os::windows::process::CommandExt, path::PathBuf, process::Command};

    static INSTALLING: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let _guard = INSTALLING
        .try_lock()
        .context("Ya está abierto el asistente de VB-CABLE")?;
    let temporary = tempfile::tempdir().context("No se pudo preparar la descarga")?;
    let system_root = std::env::var_os("SystemRoot").context("No se encontró Windows")?;
    let powershell =
        PathBuf::from(system_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");

    // The downloaded archive is pinned and the setup executable is checked
    // again with Authenticode before Windows shows its elevation prompt.
    let output = Command::new(powershell)
        .current_dir(temporary.path())
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("install-vb-cable.ps1"),
        ])
        .output()
        .context("No se pudo iniciar el asistente de VB-CABLE")?;
    if !output.status.success() {
        let details = String::from_utf8_lossy(&output.stderr);
        bail!(
            "No se completó la instalación de VB-CABLE. {}",
            details.trim()
        );
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn open_installer() -> Result<()> {
    anyhow::bail!("La instalación de VB-CABLE desde Sonidos está disponible en Windows")
}
