use crate::{
    models::AudioDevices,
    settings::{DefaultInputRestore, SettingsStore},
};
use anyhow::{Context, Result, bail};

#[derive(Clone, Copy)]
enum InputRole {
    Console,
    Multimedia,
    Communications,
}

const INPUT_ROLES: [InputRole; 3] = [
    InputRole::Console,
    InputRole::Multimedia,
    InputRole::Communications,
];

#[cfg(all(windows, test))]
pub(crate) fn test_default_input_roles() -> [Option<String>; 3] {
    INPUT_ROLES.map(|role| current_default_endpoint(role).unwrap())
}

#[cfg(windows)]
windows::core::imp::define_interface!(
    IPolicyConfig,
    IPolicyConfig_Vtbl,
    0xf8679f50_850a_41cf_9c72_430f290290c8
);
#[cfg(windows)]
windows::core::imp::interface_hierarchy!(IPolicyConfig, windows::core::IUnknown);

#[cfg(windows)]
#[repr(C)]
#[allow(dead_code)]
pub struct IPolicyConfig_Vtbl {
    base__: windows::core::IUnknown_Vtbl,
    get_mix_format: usize,
    get_device_format: usize,
    reset_device_format: usize,
    set_device_format: usize,
    get_processing_period: usize,
    set_processing_period: usize,
    get_share_mode: usize,
    set_share_mode: usize,
    get_property_value: usize,
    set_property_value: usize,
    set_default_endpoint: unsafe extern "system" fn(
        *mut std::ffi::c_void,
        windows::core::PCWSTR,
        windows::Win32::Media::Audio::ERole,
    ) -> windows::core::HRESULT,
    set_endpoint_visibility: usize,
}

/// Temporarily makes the capture endpoint paired with VB-CABLE the Windows
/// default. The previous defaults are persisted before Windows is changed so a
/// later launch can recover from an unclean shutdown.
pub fn activate(
    store: &mut SettingsStore,
    cpal_endpoint_id: &str,
    session: Option<uuid::Uuid>,
) -> Result<()> {
    let _lock = crate::settings::SettingsLock::acquire()?;
    let target = endpoint_id_from_cpal(cpal_endpoint_id).to_owned();
    if target.trim().is_empty() {
        bail!("Windows no informó el identificador de CABLE Output");
    }

    if store
        .data
        .default_input_restore
        .as_ref()
        .is_some_and(|pending| !same_endpoint(&pending.target_endpoint, &target))
    {
        restore(store).context("No se pudo restaurar la entrada anterior")?;
    }

    if store.data.default_input_restore.is_none() {
        let pending = DefaultInputRestore {
            session,
            target_endpoint: target.clone(),
            console: current_default_endpoint(InputRole::Console).ok().flatten(),
            multimedia: current_default_endpoint(InputRole::Multimedia)
                .ok()
                .flatten(),
            communications: current_default_endpoint(InputRole::Communications)
                .ok()
                .flatten(),
        };
        store.data.default_input_restore = Some(pending);
        store
            .save()
            .context("No se pudo guardar el micrófono que debe restaurarse")?;
    } else if let Some(pending) = store.data.default_input_restore.as_mut()
        && pending.session != session
    {
        pending.session = session;
        store.save()?;
    }

    let failures = select_input_roles(&target, current_default_endpoint, set_default_endpoint);
    if failures.is_empty() {
        return Ok(());
    }

    let activation_error = failures.join("; ");
    let rollback_error = restore(store).err();
    if let Some(rollback_error) = rollback_error {
        bail!(
            "No se pudo seleccionar CABLE Output ({activation_error}) ni restaurar completamente la entrada anterior ({rollback_error:#})"
        );
    }
    bail!("No se pudo seleccionar CABLE Output: {activation_error}")
}

/// Restores only roles that still point at the endpoint selected by Sonidos.
/// A manual change made by the user while Sonidos was open is therefore kept.
pub fn restore(store: &mut SettingsStore) -> Result<()> {
    let Some(mut pending) = store.data.default_input_restore.take() else {
        return Ok(());
    };
    let target = pending.target_endpoint.clone();
    let mut failures = Vec::new();

    for role in INPUT_ROLES {
        let Some(previous) = pending.previous(role).map(ToOwned::to_owned) else {
            continue;
        };
        match current_default_endpoint(role) {
            Ok(Some(current)) if should_restore(&current, &target) => {
                if same_endpoint(&previous, &target) {
                    pending.clear(role);
                } else if let Err(error) = set_default_endpoint(&previous, role) {
                    failures.push(format!("{}: {error:#}", role.label()));
                } else {
                    pending.clear(role);
                }
            }
            Ok(_) => pending.clear(role),
            Err(error) => failures.push(format!("{}: {error:#}", role.label())),
        }
    }

    if !pending.is_empty() {
        store.data.default_input_restore = Some(pending);
    }
    store
        .save()
        .context("No se pudo guardar el estado de restauración de audio")?;

    if failures.is_empty() {
        Ok(())
    } else {
        bail!(
            "No se pudo restaurar completamente el micrófono predeterminado: {}",
            failures.join("; ")
        )
    }
}

/// Selects `target` for every input role that does not use it yet. A role
/// that already points at the cable is left alone: selecting it again still
/// announces a default-device change, and chat apps that follow the Windows
/// default reopen the microphone when they receive it.
fn select_input_roles(
    target: &str,
    current: impl Fn(InputRole) -> Result<Option<String>>,
    mut select: impl FnMut(&str, InputRole) -> Result<()>,
) -> Vec<String> {
    let mut failures = Vec::new();
    for role in INPUT_ROLES {
        if matches!(current(role), Ok(Some(id)) if same_endpoint(&id, target)) {
            continue;
        }
        if let Err(error) = select(target, role) {
            failures.push(format!("{}: {error:#}", role.label()));
        }
    }
    failures
}

fn endpoint_id_from_cpal(id: &str) -> &str {
    id.strip_prefix("wasapi:").unwrap_or(id)
}

fn same_endpoint(left: &str, right: &str) -> bool {
    endpoint_id_from_cpal(left).eq_ignore_ascii_case(endpoint_id_from_cpal(right))
}

/// Physical microphone for the chat: the Windows default, or the one that was
/// the default before Sonidos selected CABLE Output, or else the first one.
/// Without the saved default, a cable left as the default by an unclean exit
/// would make Sonidos capture whatever device Windows lists first.
pub(crate) fn chat_microphone<'a>(
    devices: &'a AudioDevices,
    restore: Option<&DefaultInputRestore>,
) -> Option<&'a str> {
    let physical = || devices.inputs.iter().filter(|device| !device.is_virtual);
    physical()
        .find(|device| device.is_default)
        .or_else(|| {
            let restore = restore?;
            INPUT_ROLES
                .iter()
                .filter_map(|role| restore.previous(*role))
                .find_map(|previous| physical().find(|device| same_endpoint(&device.id, previous)))
        })
        .or_else(|| physical().next())
        .map(|device| device.id.as_str())
}

pub fn verify_activation(target: &str) -> Result<()> {
    check_input_roles(target, current_default_endpoint)
}

fn check_input_roles(
    target: &str,
    current: impl Fn(InputRole) -> Result<Option<String>>,
) -> Result<()> {
    let mut failures = Vec::new();
    for role in INPUT_ROLES {
        match current(role) {
            Ok(Some(id)) if same_endpoint(&id, target) => {}
            Ok(Some(id)) => failures.push(format!("{}: {id}", role.label())),
            Ok(None) => failures.push(format!("{}: sin entrada predeterminada", role.label())),
            Err(error) => failures.push(format!("{}: {error:#}", role.label())),
        }
    }
    if !failures.is_empty() {
        bail!("Entrada esperada {target}. {}", failures.join("; "));
    }
    Ok(())
}

fn should_restore(current: &str, target: &str) -> bool {
    same_endpoint(current, target)
}

impl InputRole {
    fn label(self) -> &'static str {
        match self {
            Self::Console => "uso general",
            Self::Multimedia => "multimedia",
            Self::Communications => "comunicaciones",
        }
    }
}

impl DefaultInputRestore {
    fn previous(&self, role: InputRole) -> Option<&str> {
        match role {
            InputRole::Console => self.console.as_deref(),
            InputRole::Multimedia => self.multimedia.as_deref(),
            InputRole::Communications => self.communications.as_deref(),
        }
    }

    fn clear(&mut self, role: InputRole) {
        match role {
            InputRole::Console => self.console = None,
            InputRole::Multimedia => self.multimedia = None,
            InputRole::Communications => self.communications = None,
        }
    }

    fn is_empty(&self) -> bool {
        self.console.is_none() && self.multimedia.is_none() && self.communications.is_none()
    }
}

#[cfg(windows)]
struct ComApartment(bool);

#[cfg(windows)]
impl ComApartment {
    fn initialize() -> Result<Self> {
        use windows::Win32::{
            Foundation::RPC_E_CHANGED_MODE,
            System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
        };

        let status = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if status == RPC_E_CHANGED_MODE {
            Ok(Self(false))
        } else {
            status
                .ok()
                .context("No se pudo inicializar Windows COM para configurar el audio")?;
            Ok(Self(true))
        }
    }
}

#[cfg(windows)]
impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

#[cfg(windows)]
fn current_default_endpoint(role: InputRole) -> Result<Option<String>> {
    use std::ffi::c_void;
    use windows::{
        Win32::{
            Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eCapture},
            System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
        },
        core::PWSTR,
    };

    let _com = ComApartment::initialize()?;
    let enumerator: IMMDeviceEnumerator = unsafe {
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .context("No se pudo abrir el administrador de dispositivos de audio")?
    };
    let device = match unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, role.windows_role()) }
    {
        Ok(device) => device,
        Err(error) if error.code().0 as u32 == 0x8007_0490 => return Ok(None),
        Err(error) => return Err(error).context("Windows no informó la entrada predeterminada"),
    };
    let id: PWSTR = unsafe { device.GetId() }
        .context("Windows no informó el identificador de la entrada predeterminada")?;
    let converted =
        unsafe { id.to_string() }.context("El identificador del dispositivo de audio no es válido");
    unsafe { CoTaskMemFree(Some(id.0.cast::<c_void>())) };
    converted.map(Some)
}

#[cfg(windows)]
fn set_default_endpoint(endpoint: &str, role: InputRole) -> Result<()> {
    use windows::{
        Win32::System::Com::{CLSCTX_ALL, CoCreateInstance},
        core::{GUID, Interface, PCWSTR},
    };

    const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    let _com = ComApartment::initialize()?;
    let policy: IPolicyConfig = unsafe {
        CoCreateInstance(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)
            .context("Windows no permite cambiar la entrada predeterminada")?
    };
    let endpoint = endpoint
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    unsafe {
        (policy.vtable().set_default_endpoint)(
            policy.as_raw(),
            PCWSTR(endpoint.as_ptr()),
            role.windows_role(),
        )
    }
    .ok()
    .with_context(|| format!("Windows rechazó la entrada para {}", role.label()))
}

#[cfg(windows)]
impl InputRole {
    fn windows_role(self) -> windows::Win32::Media::Audio::ERole {
        use windows::Win32::Media::Audio::{eCommunications, eConsole, eMultimedia};
        match self {
            Self::Console => eConsole,
            Self::Multimedia => eMultimedia,
            Self::Communications => eCommunications,
        }
    }
}

#[cfg(not(windows))]
fn current_default_endpoint(_role: InputRole) -> Result<Option<String>> {
    bail!("El cambio automático de entrada sólo está disponible en Windows")
}

#[cfg(not(windows))]
fn set_default_endpoint(_endpoint: &str, _role: InputRole) -> Result<()> {
    bail!("El cambio automático de entrada sólo está disponible en Windows")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn devices(inputs: &[(&str, bool, bool)]) -> AudioDevices {
        AudioDevices {
            inputs: inputs
                .iter()
                .map(|&(id, is_default, is_virtual)| crate::models::AudioDevice {
                    id: id.into(),
                    name: id.into(),
                    is_default,
                    is_virtual,
                })
                .collect(),
            ..AudioDevices::default()
        }
    }

    #[test]
    fn chat_microphone_prefers_the_physical_windows_default() {
        let devices = devices(&[
            ("wasapi:{webcam}", false, false),
            ("wasapi:{mic}", true, false),
        ]);
        let restore = DefaultInputRestore {
            console: Some("{webcam}".into()),
            ..DefaultInputRestore::default()
        };
        assert_eq!(
            chat_microphone(&devices, Some(&restore)),
            Some("wasapi:{mic}")
        );
    }

    #[test]
    fn chat_microphone_returns_to_the_default_saved_before_the_cable() {
        let devices = devices(&[
            ("wasapi:{webcam}", false, false),
            ("wasapi:{headset}", false, false),
            ("wasapi:{mic}", false, false),
            ("wasapi:{cable}", true, true),
        ]);
        let restore = DefaultInputRestore {
            target_endpoint: "{cable}".into(),
            console: Some("{MIC}".into()),
            communications: Some("{headset}".into()),
            ..DefaultInputRestore::default()
        };
        assert_eq!(
            chat_microphone(&devices, Some(&restore)),
            Some("wasapi:{mic}")
        );

        // A role that pointed at a device no longer listed is skipped.
        let restore = DefaultInputRestore {
            console: Some("{unplugged}".into()),
            communications: Some("{headset}".into()),
            ..DefaultInputRestore::default()
        };
        assert_eq!(
            chat_microphone(&devices, Some(&restore)),
            Some("wasapi:{headset}")
        );
    }

    #[test]
    fn chat_microphone_falls_back_to_the_first_physical_input() {
        let devices = devices(&[
            ("wasapi:{cable}", true, true),
            ("wasapi:{webcam}", false, false),
        ]);
        let restore = DefaultInputRestore {
            console: Some("{cable}".into()),
            ..DefaultInputRestore::default()
        };
        assert_eq!(
            chat_microphone(&devices, Some(&restore)),
            Some("wasapi:{webcam}")
        );
        assert_eq!(chat_microphone(&devices, None), Some("wasapi:{webcam}"));
        assert_eq!(
            chat_microphone(&self::devices(&[("wasapi:{cable}", true, true)]), None),
            None
        );
    }

    #[test]
    fn extracts_the_native_wasapi_endpoint_id() {
        assert_eq!(
            endpoint_id_from_cpal("wasapi:{0.0.1.00000000}.{abc}"),
            "{0.0.1.00000000}.{abc}"
        );
        assert_eq!(endpoint_id_from_cpal("native-id"), "native-id");
    }

    #[test]
    fn restore_only_overwrites_the_endpoint_owned_by_sonidos() {
        let cable = "{0.0.1}.cable";
        assert!(should_restore("{0.0.1}.CABLE", cable));
        assert!(!should_restore("{0.0.1}.headset", cable));
    }

    #[test]
    fn verifies_all_roles_with_cpal_and_native_ids() {
        let cable = "wasapi:{0.0.1}.Cable";
        assert!(check_input_roles(cable, |_| Ok(Some("{0.0.1}.CABLE".into()))).is_ok());
        let error = check_input_roles(cable, |role| match role {
            InputRole::Communications => Ok(Some("{0.0.1}.headset".into())),
            InputRole::Multimedia => Ok(None),
            InputRole::Console => Ok(Some("wasapi:{0.0.1}.cable".into())),
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains("comunicaciones: {0.0.1}.headset"));
        assert!(error.contains("multimedia: sin entrada predeterminada"));
        assert!(!error.contains("uso general"));
    }

    #[test]
    fn selects_only_the_roles_that_do_not_use_the_cable_yet() {
        let cable = "{0.0.1}.cable";
        let mut selected = Vec::new();
        let failures = select_input_roles(
            cable,
            |role| match role {
                InputRole::Console => Ok(Some("wasapi:{0.0.1}.CABLE".into())),
                InputRole::Multimedia => Ok(Some("{0.0.1}.headset".into())),
                InputRole::Communications => Ok(None),
            },
            |_, role| {
                selected.push(role.label());
                Ok(())
            },
        );
        assert!(failures.is_empty());
        assert_eq!(
            selected,
            [
                InputRole::Multimedia.label(),
                InputRole::Communications.label()
            ]
        );

        let mut selected = 0;
        let failures = select_input_roles(
            cable,
            |_| Ok(Some(cable.into())),
            |_, _| {
                selected += 1;
                Ok(())
            },
        );
        assert!(failures.is_empty());
        assert_eq!(selected, 0, "an active route must not be selected again");

        let failures = select_input_roles(
            cable,
            |_| anyhow::bail!("sin acceso"),
            |_, role| match role {
                InputRole::Console => anyhow::bail!("denegado"),
                _ => Ok(()),
            },
        );
        assert_eq!(
            failures,
            [format!("{}: denegado", InputRole::Console.label())]
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "temporarily changes and restores the real Windows default input"]
    fn switches_to_vb_cable_and_restores_every_windows_role() {
        let devices = crate::audio::AudioEngine::list_devices().unwrap();
        let cable = devices
            .chat_input_for_default()
            .expect("CABLE Output installed")
            .to_owned();
        let before = INPUT_ROLES.map(|role| current_default_endpoint(role).unwrap());
        let temporary = tempfile::tempdir().unwrap();
        let mut store = SettingsStore::load(temporary.path()).unwrap();

        let activated = activate(&mut store, &cable, None);
        let during = INPUT_ROLES.map(|role| current_default_endpoint(role).unwrap());
        let restored = restore(&mut store);
        let after = INPUT_ROLES.map(|role| current_default_endpoint(role).unwrap());

        activated.unwrap();
        assert!(during.iter().all(|current| {
            current
                .as_deref()
                .is_some_and(|id| same_endpoint(id, endpoint_id_from_cpal(&cable)))
        }));
        restored.unwrap();
        assert_eq!(after, before);
    }
}
