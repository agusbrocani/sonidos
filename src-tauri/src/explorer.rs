use std::{collections::HashMap, path::Path};

pub type FolderOrders = HashMap<String, Vec<String>>;

#[cfg(not(windows))]
pub fn folder_orders(_root: &Path) -> FolderOrders {
    FolderOrders::new()
}

#[cfg(windows)]
pub use windows_view::folder_orders;

#[cfg(windows)]
mod windows_view {
    use super::*;
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
    use windows::{
        Win32::{
            System::{
                Com::{
                    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                    CoTaskMemFree, CoUninitialize, IServiceProvider,
                },
                Variant::{VARIANT, VT_I4},
            },
            UI::Shell::{
                _SVGIO, IFolderView, IPersistFolder2, IShellBrowser, IShellItemArray,
                IShellWindows, SHGetNameFromIDList, SID_STopLevelBrowser, SIGDN_FILESYSPATH,
                SVGIO_ALLVIEW, SVGIO_FLAG_VIEWORDER, ShellWindows,
            },
        },
        core::{Interface, PWSTR},
    };

    struct Apartment;

    impl Apartment {
        fn initialize() -> windows::core::Result<Self> {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
            Ok(Self)
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    pub fn folder_orders(root: &Path) -> FolderOrders {
        read_folder_orders(root).unwrap_or_default()
    }

    fn read_folder_orders(root: &Path) -> windows::core::Result<FolderOrders> {
        let _apartment = Apartment::initialize()?;
        let shell: IShellWindows = unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)? };
        let count = unsafe { shell.Count()? };
        let root = comparable_path(root);
        let foreground =
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        let mut orders = FolderOrders::new();
        for index in 0..count {
            if let Ok(Some((category, sounds, focused))) =
                read_view(&shell, index, &root, foreground)
            {
                if focused {
                    orders.insert(category, sounds);
                } else {
                    orders.entry(category).or_insert(sounds);
                }
            }
        }
        Ok(orders)
    }

    fn read_view(
        shell: &IShellWindows,
        index: i32,
        root: &Path,
        foreground: windows_sys::Win32::Foundation::HWND,
    ) -> windows::core::Result<Option<(String, Vec<String>, bool)>> {
        unsafe {
            let mut variant = VARIANT::default();
            let value = &mut *variant.Anonymous.Anonymous;
            value.vt = VT_I4;
            value.Anonymous.lVal = index;
            let service: IServiceProvider = shell.Item(&variant)?.cast()?;
            let browser: IShellBrowser = service.QueryService(&SID_STopLevelBrowser)?;
            let view: IFolderView = browser.QueryActiveShellView()?.cast()?;
            let folder = view.GetFolder::<IPersistFolder2>()?;
            let id_list = folder.GetCurFolder()?;
            let name = SHGetNameFromIDList(id_list, SIGDN_FILESYSPATH);
            CoTaskMemFree(Some(id_list.cast()));
            let path = comparable_path(&owned_path(name?));
            let Ok(relative) = path.strip_prefix(root) else {
                return Ok(None);
            };
            let category = relative.to_string_lossy().into_owned();

            let items =
                view.Items::<IShellItemArray>(_SVGIO(SVGIO_ALLVIEW.0 | SVGIO_FLAG_VIEWORDER.0))?;
            let mut sounds = Vec::new();
            for index in 0..items.GetCount()? {
                if let Ok(name) = items
                    .GetItemAt(index)
                    .and_then(|item| item.GetDisplayName(SIGDN_FILESYSPATH))
                {
                    let path = owned_path(name);
                    // Keep every supported format, so "Ordenar por tipo" and
                    // mixed MP3, WAV, OGG and FLAC folders follow the view.
                    if crate::library::is_sound_file(&path, true)
                        && let Some(name) = path.file_name()
                    {
                        sounds.push(name.to_string_lossy().to_lowercase());
                    }
                }
            }
            let focused = browser
                .GetWindow()
                .is_ok_and(|window| window.0 == foreground);
            Ok(Some((category, sounds, focused)))
        }
    }

    fn owned_path(value: PWSTR) -> PathBuf {
        unsafe {
            let result = PathBuf::from(OsString::from_wide(value.as_wide()));
            CoTaskMemFree(Some(value.0.cast()));
            result
        }
    }

    fn comparable_path(path: &Path) -> PathBuf {
        let path = path.to_string_lossy().to_lowercase();
        if let Some(unc) = path.strip_prefix(r"\\?\unc\") {
            PathBuf::from(format!(r"\\{unc}"))
        } else {
            PathBuf::from(path.strip_prefix(r"\\?\").unwrap_or(&path))
        }
    }
}
