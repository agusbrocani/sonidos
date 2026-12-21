use crate::settings::{SettingsLock, SettingsStore};
use anyhow::{Context, Result, ensure};
use parking_lot::Mutex;
use std::{
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command},
};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0},
    System::Threading::{
        CREATE_NO_WINDOW, INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    },
};

pub(crate) struct Guardian {
    session: Uuid,
    child: Mutex<Option<Child>>,
}

impl Default for Guardian {
    fn default() -> Self {
        Self {
            session: Uuid::new_v4(),
            child: Mutex::new(None),
        }
    }
}

impl Guardian {
    pub(crate) fn arm(&self) -> Result<Uuid> {
        let mut child = self.child.lock();
        if let Some(child) = child.as_mut()
            && child.try_wait()?.is_none()
        {
            return Ok(self.session);
        }
        *child = Some(
            Command::new(std::env::current_exe()?)
                .arg("--audio-guardian")
                .arg(std::process::id().to_string())
                .arg(self.session.hyphenated().to_string())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .context("No se pudo iniciar el guardián de audio")?,
        );
        Ok(self.session)
    }
}

pub(crate) fn handle_args(identifier: &str) -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()?.to_str()? != "--audio-guardian" {
        return None;
    }
    let result = (|| {
        let pid: u32 = args
            .next()
            .and_then(|value| value.to_str()?.parse().ok())
            .context("Falta el proceso de Sonidos")?;
        let session = args
            .next()
            .and_then(|value| Uuid::parse_str(value.to_str()?).ok())
            .context("Falta la sesión de audio")?;
        ensure!(
            pid > 0 && pid != std::process::id(),
            "Proceso de audio inválido"
        );
        let directory = crate::maintenance::local_data_dir(identifier)?;
        recover_after_parent_exit(pid, &directory, session)
    })();
    Some(match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("Guardián de Sonidos: {error:#}");
            1
        }
    })
}

fn recover_after_parent_exit(pid: u32, directory: &Path, session: Uuid) -> Result<()> {
    wait_for_parent(pid)?;
    recover(directory, session, crate::default_audio::restore)
}

fn wait_for_parent(pid: u32) -> Result<()> {
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            return Ok(());
        }
        return Err(error).context("No se pudo abrir el proceso de Sonidos");
    }
    let outcome = unsafe { WaitForSingleObject(handle, INFINITE) };
    let error = std::io::Error::last_os_error();
    unsafe {
        CloseHandle(handle);
    }
    if outcome == WAIT_OBJECT_0 {
        Ok(())
    } else {
        Err(error).context("No se pudo esperar el cierre de Sonidos")
    }
}

fn recover(
    directory: &Path,
    session: Uuid,
    restore: impl FnOnce(&mut SettingsStore) -> Result<()>,
) -> Result<()> {
    let _lock = SettingsLock::acquire()?;
    if !directory.join("sonidos.json").is_file() {
        return Ok(());
    }
    let mut store = SettingsStore::load(directory)?;
    if store
        .data
        .default_input_restore
        .as_ref()
        .and_then(|pending| pending.session)
        == Some(session)
    {
        restore(&mut store)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::DefaultInputRestore;
    use std::{process::Stdio, time::Duration};

    #[test]
    fn guardian_restores_only_its_session_and_preserves_new_settings() {
        let directory = tempfile::tempdir().unwrap();
        let session = Uuid::new_v4();
        let mut store = SettingsStore::load(directory.path()).unwrap();
        store.data.default_input_restore = Some(DefaultInputRestore {
            session: Some(session),
            ..Default::default()
        });
        store.save().unwrap();
        recover(directory.path(), Uuid::new_v4(), |_| {
            panic!("different session")
        })
        .unwrap();
        let mut store = SettingsStore::load(directory.path()).unwrap();
        store.data.settings.start_minimized = true;
        store.save().unwrap();
        recover(directory.path(), session, |store| {
            store.data.default_input_restore = None;
            store.save()
        })
        .unwrap();
        let finished = SettingsStore::load(directory.path()).unwrap();
        assert!(finished.data.default_input_restore.is_none());
        assert!(finished.data.settings.start_minimized);
    }

    #[test]
    fn waits_for_a_parent_that_is_terminated() {
        let mut parent = spawn_test_parent().unwrap();
        let waiter = std::thread::spawn({
            let pid = parent.id();
            move || wait_for_parent(pid)
        });
        std::thread::sleep(Duration::from_millis(50));
        let waited_while_running = !waiter.is_finished();
        parent.kill().unwrap();
        parent.wait().unwrap();
        waiter.join().unwrap().unwrap();
        assert!(waited_while_running);
    }

    #[test]
    #[ignore = "temporarily changes the real Windows input to VB-CABLE and restores it"]
    fn restores_actual_windows_roles_after_parent_termination() {
        let devices = crate::audio::AudioEngine::list_devices().unwrap();
        let cable = devices.recommended_chat_input.unwrap();
        let before = crate::default_audio::test_default_input_roles();
        let directory = tempfile::tempdir().unwrap();
        let session = Uuid::new_v4();
        let mut store = SettingsStore::load(directory.path()).unwrap();
        let mut parent = spawn_test_parent().unwrap();
        let result = (|| -> Result<()> {
            crate::default_audio::activate(&mut store, &cable, Some(session))?;
            crate::default_audio::verify_activation(&cable)?;
            store.data.settings.start_minimized = true;
            store.save()?;

            let pid = parent.id();
            std::thread::scope(|scope| {
                let waiter =
                    scope.spawn(|| recover_after_parent_exit(pid, directory.path(), session));
                let terminated = parent.kill().and_then(|()| parent.wait());
                waiter.join().expect("guardian thread")?;
                terminated?;
                Ok::<(), anyhow::Error>(())
            })?;
            ensure!(
                crate::default_audio::test_default_input_roles() == before,
                "Windows conservó una entrada de prueba"
            );
            let finished = SettingsStore::load(directory.path())?;
            ensure!(
                finished.data.default_input_restore.is_none(),
                "Quedó una restauración pendiente"
            );
            ensure!(
                finished.data.settings.start_minimized,
                "Se sobrescribió la configuración guardada"
            );
            Ok(())
        })();
        let _ = parent.kill();
        let _ = parent.wait();
        // Also restore the original defaults if a check failed before the guardian ran.
        if result.is_err() {
            crate::default_audio::restore(&mut store).unwrap();
        }
        result.unwrap();
    }

    fn spawn_test_parent() -> std::io::Result<Child> {
        Command::new(std::env::current_exe()?)
            .args(["--exact", "audio_guardian::tests::parent_fixture"])
            .env("SONIDOS_GUARDIAN_TEST_PARENT", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
    }

    #[test]
    fn parent_fixture() {
        if std::env::var_os("SONIDOS_GUARDIAN_TEST_PARENT").is_some() {
            std::thread::sleep(Duration::from_secs(5));
        }
    }
}
