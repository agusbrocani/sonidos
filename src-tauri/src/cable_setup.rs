use anyhow::Result;
use std::path::Path;

#[cfg(windows)]
pub fn handle_installer_args(identifier: &str) -> Option<i32> {
    use crate::audio::AudioEngine;

    match std::env::args_os().nth(1)?.to_str()? {
        "--needs-vb-cable" => Some(match AudioEngine::list_devices() {
            Ok(devices) if !devices.virtual_available => 0,
            _ => 1,
        }),
        "--install-vb-cable" => Some(
            match AudioEngine::list_devices().and_then(|devices| {
                if devices.virtual_available {
                    Ok(())
                } else {
                    open_installer(&crate::maintenance::local_data_dir(identifier)?)
                }
            }) {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("{error:#}");
                    1
                }
            },
        ),
        _ => None,
    }
}

#[cfg(windows)]
pub fn open_installer(data_dir: &Path) -> Result<()> {
    use anyhow::{Context, bail};
    use std::{os::windows::process::CommandExt, path::PathBuf, process::Command};

    static INSTALLING: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let _guard = INSTALLING
        .try_lock()
        .context("Ya está abierto el asistente de VB-CABLE")?;
    let work = data_dir.join(crate::maintenance::INSTALLER_TEMP);
    std::fs::create_dir_all(&work)?;
    let temporary =
        tempfile::tempdir_in(&work).context("No se pudo preparar el paquete de VB-CABLE")?;
    std::fs::write(
        temporary.path().join("driver.zip"),
        include_bytes!("../vendor/VBCABLE_Driver_Pack46.zip"),
    )
    .context("No se pudo preparar el archivo de instalación de VB-CABLE")?;
    let system_root = std::env::var_os("SystemRoot").context("No se encontró Windows")?;
    let powershell =
        PathBuf::from(system_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");

    // The bundled archive is pinned and the setup executable is checked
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
pub fn open_installer(_data_dir: &Path) -> Result<()> {
    anyhow::bail!("La instalación de VB-CABLE desde Sonidos está disponible en Windows")
}
