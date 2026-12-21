use anyhow::{Context, Result, ensure};
use std::{
    ffi::{OsStr, c_void},
    fs, io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS, LocalFree},
    Security::{
        Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
            EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, SDDL_REVISION_1,
            SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID,
            TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
        },
        CreateRestrictedToken, DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE, FreeSid,
        GetLengthSid, GetSecurityDescriptorSacl,
        Isolation::{CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName},
        LABEL_SECURITY_INFORMATION, SECURITY_CAPABILITIES, SID_AND_ATTRIBUTES,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT, SetTokenInformation, TOKEN_ADJUST_DEFAULT,
        TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
        TokenIntegrityLevel,
    },
    Storage::FileSystem::FILE_ALL_ACCESS,
    System::{
        SystemServices::SE_GROUP_INTEGRITY,
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

const PROFILE: &str = "com.sonidos.desktop.import";
const ENABLED: bool = false;

#[cfg(test)]
pub(super) static ENABLE_FOR_TEST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Copy, Debug)]
pub(super) enum Kind {
    Offline,
    Network,
}

pub(super) fn enabled() -> bool {
    #[cfg(test)]
    if ENABLE_FOR_TEST.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    ENABLED
}

pub(super) fn for_tool(path: &Path) -> Option<Kind> {
    if !enabled() {
        return None;
    }
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    match name.as_str() {
        "tar.exe" | "ffmpeg.exe" | "ffprobe.exe" => Some(Kind::Offline),
        "yt-dlp.exe" | "curl.exe" => Some(Kind::Network),
        _ => None,
    }
}

struct LocalAllocation(*mut c_void);
impl Drop for LocalAllocation {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

pub(super) struct ContainerSid(*mut c_void);
impl Drop for ContainerSid {
    fn drop(&mut self) {
        unsafe {
            FreeSid(self.0);
        }
    }
}

pub(super) enum Sandbox {
    Container(ContainerSid),
    Network(OwnedHandle),
}

impl Sandbox {
    pub(super) fn prepare(kind: Kind, work: &Path) -> Result<Self> {
        let metadata = fs::symlink_metadata(work)?;
        ensure!(
            metadata.is_dir() && !crate::library::is_reparse_point(&metadata),
            "El directorio del trabajo no es válido"
        );
        let path = super::process::wide(work.as_os_str());
        mark_low(&path)?;
        match kind {
            Kind::Offline => {
                let sid = container_sid()?;
                grant(&path, &sid)?;
                Ok(Self::Container(sid))
            }
            Kind::Network => Ok(Self::Network(low_token()?)),
        }
    }

    pub(super) fn capabilities(&self) -> Option<SECURITY_CAPABILITIES> {
        match self {
            Self::Container(sid) => Some(SECURITY_CAPABILITIES {
                AppContainerSid: sid.0,
                ..Default::default()
            }),
            Self::Network(_) => None,
        }
    }
}

fn container_sid() -> Result<ContainerSid> {
    let name = super::process::wide(OsStr::new(PROFILE));
    let mut sid = null_mut();
    // The profile has zero network capabilities. Windows owns its SID namespace.
    let mut hr = unsafe {
        CreateAppContainerProfile(
            name.as_ptr(),
            name.as_ptr(),
            name.as_ptr(),
            null(),
            0,
            &mut sid,
        )
    };
    if hr as u32 == (0x8007_0000 | ERROR_ALREADY_EXISTS) {
        hr = unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid) };
    }
    ensure!(
        hr >= 0 && !sid.is_null(),
        "Windows rechazó el perfil aislado ({hr:#x})"
    );
    Ok(ContainerSid(sid))
}

fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

fn grant(path: &[u16], sid: &ContainerSid) -> Result<()> {
    let mut descriptor = null_mut();
    let mut old = null_mut();
    check(unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old,
            null_mut(),
            &mut descriptor,
        )
    })?;
    let _descriptor = LocalAllocation(descriptor);
    let mut acl = null_mut();
    let access = EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_ALL_ACCESS,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        Trustee: TRUSTEE_W {
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.0.cast(),
            ..Default::default()
        },
    };
    check(unsafe { SetEntriesInAclW(1, &access, old, &mut acl) })?;
    let _acl = LocalAllocation(acl.cast());
    check(unsafe {
        SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            acl,
            null(),
        )
    })
    .context("No se pudo limitar el acceso al directorio del trabajo")
}

fn mark_low(path: &[u16]) -> Result<()> {
    let label = super::process::wide(OsStr::new("S:(ML;OICI;NW;;;LW)"));
    let mut descriptor = null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            label.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    let descriptor = LocalAllocation(descriptor);
    let mut present = 0;
    let mut defaulted = 0;
    let mut label = null_mut();
    if unsafe { GetSecurityDescriptorSacl(descriptor.0, &mut present, &mut label, &mut defaulted) }
        == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(
        present != 0,
        "No se pudo generar la etiqueta de integridad baja"
    );
    check(unsafe {
        SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null(),
            label,
        )
    })
    .context("El espacio de importación no admite integridad baja")
}

fn low_token() -> Result<OwnedHandle> {
    let mut original = null_mut();
    if unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            // CreateRestrictedToken carries these handle rights to the new token.
            TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT | TOKEN_ASSIGN_PRIMARY,
            &mut original,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    let original = unsafe { OwnedHandle::from_raw_handle(original) };
    let mut token = null_mut();
    if unsafe {
        CreateRestrictedToken(
            original.as_raw_handle(),
            DISABLE_MAX_PRIVILEGE,
            0,
            null(),
            0,
            null(),
            0,
            null(),
            &mut token,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let value = super::process::wide(OsStr::new("S-1-16-4096"));
    let mut sid = null_mut();
    if unsafe { ConvertStringSidToSidW(value.as_ptr(), &mut sid) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    let sid = LocalAllocation(sid);
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: sid.0,
            Attributes: SE_GROUP_INTEGRITY as u32,
        },
    };
    let length = size_of::<TOKEN_MANDATORY_LABEL>() as u32 + unsafe { GetLengthSid(sid.0) };
    if unsafe {
        SetTokenInformation(
            token.as_raw_handle(),
            TokenIntegrityLevel,
            (&label as *const TOKEN_MANDATORY_LABEL).cast(),
            length,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(token)
}
