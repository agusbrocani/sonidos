use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::{OsStr, OsString, c_void},
    fs::{File, OpenOptions},
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_JOB_MEMORY,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
        },
        SystemInformation::GetSystemDirectoryW,
        Threading::{
            BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT,
            CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
            GetCurrentProcess, GetExitCodeProcess, InitializeProcThreadAttributeList,
            LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
            STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};

pub(super) struct Operation {
    pub cancelled: AtomicBool,
    pub deadline: Instant,
}

#[derive(Debug, thiserror::Error)]
#[error("Una herramienta excedió el tiempo permitido.")]
pub(super) struct ProcessTimeout;

impl Operation {
    pub fn check(&self) -> Result<()> {
        ensure!(
            !self.cancelled.load(Ordering::Acquire),
            "Importación cancelada."
        );
        ensure!(
            Instant::now() < self.deadline,
            "Se agotó el tiempo de la importación."
        );
        Ok(())
    }

    pub fn run(
        &self,
        executable: &Path,
        args: &[OsString],
        work: &Path,
        stdout: Option<&File>,
        timeout: Duration,
        check_output: impl FnMut() -> Result<()>,
    ) -> Result<bool> {
        self.run_status(executable, args, work, stdout, timeout, check_output)
            .map(|code| code == 0)
    }

    pub fn run_status(
        &self,
        executable: &Path,
        args: &[OsString],
        work: &Path,
        stdout: Option<&File>,
        timeout: Duration,
        mut check_output: impl FnMut() -> Result<()>,
    ) -> Result<u32> {
        self.check()?;
        let deadline = self.deadline.min(Instant::now() + timeout);
        let mut child = Child::spawn(executable, args, work, stdout)
            .context("No se pudo iniciar una herramienta de importación")?;
        loop {
            self.check()?;
            ensure!(Instant::now() < deadline, ProcessTimeout);
            check_output()?;
            if let Some(code) = child.wait(85)? {
                check_output()?;
                self.check()?;
                return Ok(code);
            }
        }
    }
}

pub(super) fn system_tool(name: &str) -> Result<PathBuf> {
    let path = system_directory()?.join(name);
    ensure!(
        path.is_file(),
        "Falta {name}, un componente de Windows necesario para importar."
    );
    Ok(path)
}

fn system_directory() -> Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut buffer = [0_u16; 32768];
    // The Windows API writes at most the supplied number of UTF-16 code units.
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    ensure!(
        length > 0 && length < buffer.len(),
        "No se pudo resolver el directorio de Windows."
    );
    Ok(PathBuf::from(OsString::from_wide(&buffer[..length])))
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

fn command_line(executable: &Path, args: &[OsString]) -> Vec<u16> {
    // CreateProcessW receives one mutable string. Quote each argument according to the
    // Windows C runtime rules, including runs of backslashes before a quote or the end.
    let mut output = Vec::new();
    for argument in
        std::iter::once(executable.as_os_str()).chain(args.iter().map(OsString::as_os_str))
    {
        if !output.is_empty() {
            output.push(b' ' as u16);
        }
        output.push(b'"' as u16);
        let mut slashes = 0;
        for unit in argument.encode_wide() {
            if unit == b'\\' as u16 {
                slashes += 1;
                continue;
            }
            let count = if unit == b'"' as u16 {
                2 * slashes + 1
            } else {
                slashes
            };
            output.extend(std::iter::repeat_n(b'\\' as u16, count));
            output.push(unit);
            slashes = 0;
        }
        output.extend(std::iter::repeat_n(b'\\' as u16, 2 * slashes));
        output.push(b'"' as u16);
    }
    output.push(0);
    output
}

struct Attributes {
    // usize storage provides the alignment required by the Windows attribute list.
    storage: Vec<usize>,
}

impl Attributes {
    fn new() -> io::Result<Self> {
        let mut bytes = 0;
        // The first call asks for the allocation size and is expected to fail.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes) };
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0_usize; bytes.div_ceil(size_of::<usize>())];
        if unsafe {
            InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), 2, 0, &mut bytes)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { storage })
    }

    fn raw(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.storage.as_mut_ptr().cast()
    }

    fn handles(&mut self, attribute: u32, handles: &[HANDLE]) -> io::Result<()> {
        // Handles and their backing arrays remain live through CreateProcessW.
        if unsafe {
            UpdateProcThreadAttribute(
                self.raw(),
                0,
                attribute as usize,
                handles.as_ptr().cast(),
                size_of_val(handles),
                null_mut(),
                null(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.raw()) };
    }
}

fn inheritable(file: &File) -> io::Result<OwnedHandle> {
    let mut handle = null_mut();
    // Duplicate only the standard streams, with inheritance scoped by HANDLE_LIST.
    unsafe {
        let current = GetCurrentProcess();
        if DuplicateHandle(
            current,
            file.as_raw_handle(),
            current,
            &mut handle,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle::from_raw_handle(handle))
    }
}

struct Child {
    job: OwnedHandle,
    process: OwnedHandle,
}

impl Child {
    fn spawn(
        executable: &Path,
        args: &[OsString],
        work: &Path,
        stdout: Option<&File>,
    ) -> Result<Self> {
        let null_file = OpenOptions::new().read(true).write(true).open(r"\\.\NUL")?;
        let input = inheritable(&null_file)?;
        let output = inheritable(stdout.unwrap_or(&null_file))?;
        let error = inheritable(&null_file)?;
        // The unnamed and non-inheritable job is assigned by Windows at process creation.
        let job = unsafe {
            let handle = CreateJobObjectW(null(), null());
            if handle.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            OwnedHandle::from_raw_handle(handle)
        };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_JOB_MEMORY;
        limits.BasicLimitInformation.ActiveProcessLimit = 4;
        limits.JobMemoryLimit = 768 * 1024 * 1024;
        if unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&limits) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error().into());
        }

        let jobs = [job.as_raw_handle()];
        let streams = [
            input.as_raw_handle(),
            output.as_raw_handle(),
            error.as_raw_handle(),
        ];
        let mut attributes = Attributes::new()?;
        attributes.handles(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        attributes.handles(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &streams)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            startup.StartupInfo.hStdInput,
            startup.StartupInfo.hStdOutput,
            startup.StartupInfo.hStdError,
        ] = streams;
        startup.lpAttributeList = attributes.raw();
        let mut info = PROCESS_INFORMATION::default();
        let mut arguments = command_line(executable, args);
        let windows = system_directory()?
            .parent()
            .context("No se encontró Windows")?
            .to_path_buf();
        // Python unpacking, ffmpeg configuration, curl proxy settings and PATH are scoped
        // to the per-job directory. No user-level proxy, cookies or credentials are inherited.
        let mut environment = Vec::new();
        for (key, value) in [
            ("APPDATA", work.as_os_str()),
            ("HOME", work.as_os_str()),
            ("LOCALAPPDATA", work.as_os_str()),
            ("PATH", OsStr::new("")),
            ("SystemRoot", windows.as_os_str()),
            ("TEMP", work.as_os_str()),
            ("TMP", work.as_os_str()),
            ("USERPROFILE", work.as_os_str()),
        ] {
            environment.extend(key.encode_utf16().chain([b'=' as u16]).chain(wide(value)));
        }
        environment.push(0);
        // Absolute executable and working directory. Buffers and inherited handles stay live
        // until CreateProcessW returns. No shell interprets the command line.
        let started = unsafe {
            CreateProcessW(
                wide(executable.as_os_str()).as_ptr(),
                arguments.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_NO_WINDOW
                    | CREATE_UNICODE_ENVIRONMENT
                    | BELOW_NORMAL_PRIORITY_CLASS
                    | EXTENDED_STARTUPINFO_PRESENT,
                environment.as_ptr().cast::<c_void>(),
                wide(work.as_os_str()).as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        };
        if started == 0 {
            return Err(io::Error::last_os_error().into());
        }
        // Both handles are owned by this call. The thread handle is unused after creation.
        let (process, _thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(info.hProcess),
                OwnedHandle::from_raw_handle(info.hThread),
            )
        };
        Ok(Self { job, process })
    }

    fn wait(&mut self, millis: u32) -> Result<Option<u32>> {
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), millis) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0;
                if unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) } == 0 {
                    return Err(io::Error::last_os_error().into());
                }
                Ok(Some(code))
            }
            _ => bail!(io::Error::last_os_error()),
        }
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) };
        let _ = self.wait(1500);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};

    #[test]
    fn subprocess_fixture() {
        if !Path::new("spawn-import-test-child").is_file() {
            return;
        }
        let mut descendant = Command::new(system_tool("PING.EXE").unwrap())
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        fs::write("descendant.pid", descendant.id().to_string()).unwrap();
        let _ = descendant.wait();
    }

    #[test]
    fn cancellation_finishes_the_process_tree() {
        let work = tempfile::tempdir().unwrap();
        fs::write(work.path().join("spawn-import-test-child"), b"").unwrap();
        let executable = std::env::current_exe().unwrap();
        let args = [
            "--exact".into(),
            "import_audio::process::tests::subprocess_fixture".into(),
        ];
        let operation = Operation {
            cancelled: AtomicBool::new(false),
            deadline: Instant::now() + Duration::from_secs(10),
        };
        let mut observed = None;
        let result = operation.run(
            &executable,
            &args,
            work.path(),
            None,
            Duration::from_secs(8),
            || {
                if let Ok(pid) = fs::read_to_string(work.path().join("descendant.pid"))
                    && let Ok(pid) = pid.parse()
                {
                    // Hold an independent handle so the exit can be checked after the job closes.
                    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
                    if !process.is_null() {
                        observed = Some(unsafe { OwnedHandle::from_raw_handle(process) });
                        operation.cancelled.store(true, Ordering::Release);
                    }
                }
                Ok(())
            },
        );
        assert!(result.unwrap_err().to_string().contains("cancelada"));
        let descendant = observed.expect("fixture spawned a descendant");
        assert_eq!(
            unsafe { WaitForSingleObject(descendant.as_raw_handle(), 2000) },
            WAIT_OBJECT_0
        );
    }

    #[test]
    fn timeout_and_tool_failure_are_reported() {
        let work = tempfile::tempdir().unwrap();
        let operation = Operation {
            cancelled: AtomicBool::new(false),
            deadline: Instant::now() + Duration::from_secs(4),
        };
        let ping = system_tool("PING.EXE").unwrap();
        let args = ["-n".into(), "30".into(), "127.0.0.1".into()];
        assert!(
            operation
                .run(
                    &ping,
                    &args,
                    work.path(),
                    None,
                    Duration::from_millis(300),
                    || Ok(())
                )
                .unwrap_err()
                .is::<ProcessTimeout>()
        );
        let args = ["-argumento-invalido".into()];
        assert!(
            !operation
                .run(
                    &ping,
                    &args,
                    work.path(),
                    None,
                    Duration::from_secs(2),
                    || Ok(())
                )
                .unwrap()
        );
    }

    #[test]
    fn windows_arguments_round_trip_without_reinterpreting_special_characters() {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::{Foundation::LocalFree, UI::Shell::CommandLineToArgvW};
        let string = OsString::from(r#"x" & --exec "C:\test\"#);
        let program = Path::new(r"C:\Program Files\tool.exe");
        let mut count = 0;
        let line = command_line(program, &[string.clone(), OsString::new()]);
        // CommandLineToArgvW allocates an array of nul-terminated strings.
        unsafe {
            let argv = CommandLineToArgvW(line.as_ptr(), &mut count);
            assert!(!argv.is_null());
            assert_eq!(count, 3);
            let argument = *argv.add(1);
            let length = (0..).take_while(|index| *argument.add(*index) != 0).count();
            assert_eq!(
                OsString::from_wide(std::slice::from_raw_parts(argument, length)),
                string
            );
            assert_eq!(**argv.add(2), 0);
            LocalFree(argv.cast());
        }
    }
}
