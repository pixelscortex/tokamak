use std::{
    ffi::OsStr,
    io,
    marker::PhantomData,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
};
use tokio::{
    process::{ChildStderr, ChildStdin, ChildStdout},
    task::{JoinHandle, spawn_blocking},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0},
    System::{JobObjects::*, Threading::*},
};

pub struct Child {
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
    exit: Option<JoinHandle<io::Result<u32>>>,
}

impl Child {
    pub async fn wait(&mut self) -> io::Result<Option<u32>> {
        let Some(exit) = &mut self.exit else {
            return Ok(None);
        };
        let status = exit.await;
        self.exit = None;
        status?.map(Some)
    }
}

pub(super) fn spawn(
    path: &Path,
    args: &[&OsStr],
    cwd: Option<&Path>,
    env: Option<&[(String, String)]>,
    extra: &[&OwnedHandle],
) -> io::Result<(Child, OwnedHandle)> {
    spawn_command(path, native_command_line(path, args)?, cwd, env, extra)
}

fn spawn_command(
    path: &Path,
    mut command: Vec<u16>,
    cwd: Option<&Path>,
    env: Option<&[(String, String)]>,
    extra: &[&OwnedHandle],
) -> io::Result<(Child, OwnedHandle)> {
    let (input, stdin) = io::pipe()?;
    let (stdout, output) = io::pipe()?;
    let (stderr, errors) = io::pipe()?;
    let stdin = ChildStdin::from_std(std::process::ChildStdin::from(OwnedHandle::from(stdin)))?;
    let stdout = ChildStdout::from_std(std::process::ChildStdout::from(OwnedHandle::from(stdout)))?;
    let stderr = ChildStderr::from_std(std::process::ChildStderr::from(OwnedHandle::from(stderr)))?;

    let job = create_job()?;
    let pipes = [
        input.as_raw_handle(),
        output.as_raw_handle(),
        errors.as_raw_handle(),
    ];
    let inherited: Vec<_> = pipes
        .into_iter()
        .chain(extra.iter().map(|handle| handle.as_raw_handle()))
        .collect();
    let cwd = cwd.map(|dir| wide(dir.as_os_str())).transpose()?;
    let env = env.map(environment_block).transpose()?;
    let handle = create_process(
        path,
        &mut command,
        cwd.as_deref(),
        env.as_deref(),
        &job,
        &inherited,
    )?;
    let exit = spawn_blocking(move || {
        // SAFETY: The process handle is owned by this wait until it completes.
        unsafe {
            check(WaitForSingleObject(handle.as_raw_handle(), INFINITE) == WAIT_OBJECT_0)?;
            let mut status = 0;
            check(GetExitCodeProcess(handle.as_raw_handle(), &mut status) != 0)?;
            Ok(status)
        }
    });
    Ok((
        Child {
            stdin: Some(stdin),
            stdout: Some(stdout),
            stderr: Some(stderr),
            exit: Some(exit),
        },
        job,
    ))
}

fn create_job() -> io::Result<OwnedHandle> {
    // SAFETY: The job is unnamed and non-inheritable; a successful call returns a new handle.
    unsafe {
        let raw = CreateJobObjectW(null(), null());
        check(!raw.is_null())?;
        let job = OwnedHandle::from_raw_handle(raw);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        check(
            SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            ) != 0,
        )?;
        Ok(job)
    }
}

fn native_command_line(path: &Path, args: &[&OsStr]) -> io::Result<Vec<u16>> {
    let mut command = Vec::new();
    for arg in std::iter::once(path.as_os_str()).chain(args.iter().copied()) {
        // Quote each argument according to the Windows C runtime's argv rules.
        if !command.is_empty() {
            command.push(b' ' as u16);
        }
        command.push(b'"' as u16);
        let mut slashes = 0;
        for unit in arg.encode_wide() {
            match unit {
                0 => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Unexpected NUL",
                    ));
                }
                92 => slashes += 1,
                _ => {
                    command.extend(std::iter::repeat_n(
                        92,
                        slashes
                            + if unit == 34 {
                                slashes + 1
                            } else {
                                0
                            },
                    ));
                    slashes = 0;
                    command.push(unit);
                }
            }
        }
        command.extend(std::iter::repeat_n(92, slashes * 2));
        command.push(b'"' as u16);
    }
    command.push(0);
    Ok(command)
}

fn create_process(
    path: &Path,
    command: &mut [u16],
    cwd: Option<&[u16]>,
    env: Option<&[u16]>,
    job: &OwnedHandle,
    pipes: &[HANDLE],
) -> io::Result<OwnedHandle> {
    let application = wide(path.as_os_str())?;
    let job_list = [job.as_raw_handle()];
    let mut attributes = Attributes::new()?;
    attributes.add(PROC_THREAD_ATTRIBUTE_JOB_LIST, &job_list)?;
    attributes.add(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, pipes)?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of_val(&startup) as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    [
        startup.StartupInfo.hStdInput,
        startup.StartupInfo.hStdOutput,
        startup.StartupInfo.hStdError,
    ] = [pipes[0], pipes[1], pipes[2]];
    startup.lpAttributeList = attributes.as_ptr();
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: The UTF-16 buffers, attribute values and their handles stay valid
    // through CreateProcessW, which fills `process` only on success.
    unsafe {
        for pipe in pipes {
            check(SetHandleInformation(*pipe, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) != 0)?;
        }
        // JOB_LIST assigns the job as part of CreateProcessW (Windows 10+),
        // before any Runner code can run. There is no uncontained process even
        // if the server dies during startup. Neither breakaway flag is enabled.
        check(
            CreateProcessW(
                application.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                env.map_or(null(), |units| units.as_ptr().cast()),
                cwd.map_or(null(), <[u16]>::as_ptr),
                (&raw const startup).cast(),
                &mut process,
            ) != 0,
        )?;
        drop(OwnedHandle::from_raw_handle(process.hThread));
        Ok(OwnedHandle::from_raw_handle(process.hProcess))
    }
}

fn environment_block(env: &[(String, String)]) -> io::Result<Vec<u16>> {
    // Windows looks up environment names case insensitively.
    let mut sorted = std::collections::BTreeMap::new();
    for (key, value) in env {
        if key.is_empty() || key.contains('=') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid environment name",
            ));
        }
        sorted.insert(key.to_uppercase(), (key, value));
    }
    let mut units = Vec::new();
    for (_, (key, value)) in sorted {
        units.extend(wide(OsStr::new(&format!("{key}={value}")))?);
    }
    if units.is_empty() {
        units.push(0);
    }
    units.push(0);
    Ok(units)
}

#[cfg(feature = "local-runtime")]
pub fn spawn_program(
    executable: &str,
    args: &[String],
    cwd: Option<&Path>,
    env: Option<&std::collections::HashMap<String, String>>,
) -> io::Result<(Child, OwnedHandle)> {
    use super::windows_command::{NpmShim, batch_command_line, npm_shim};
    use std::{fs::File, io::Read};

    let lookup = Search::new(env);
    let path = lookup.resolve(executable, cwd)?;
    let env = env.map(|map| {
        map.iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<Vec<_>>()
    });
    let env = env.as_deref();
    let mut argv: Vec<_> = args.iter().map(OsStr::new).collect();
    if !super::windows_command::is_batch(&path) {
        return spawn(&path, &argv, cwd, env, &[]);
    }

    // Bound the read: large or non-UTF-8 batch scripts are not npm shims.
    const SHIM_LIMIT: u64 = 16 * 1024;
    let mut text = String::new();
    if File::open(&path)?
        .take(SHIM_LIMIT + 1)
        .read_to_string(&mut text)
        .is_ok()
        && text.len() as u64 <= SHIM_LIMIT
        && let Some(shim) = npm_shim(&text)
        && let Some(dir) = path.parent()
    {
        match shim {
            NpmShim::Exe(exe) => return spawn(&dir.join(exe), &argv, cwd, env, &[]),
            NpmShim::Node(script) => {
                let script = dir.join(script);
                let node = dir.join("node.exe");
                let node = if node.is_file() {
                    node
                } else {
                    lookup.resolve("node.exe", cwd)?
                };
                argv.insert(0, script.as_os_str());
                return spawn(&node, &argv, cwd, env, &[]);
            }
        }
    }

    let command = dunce::simplified(&path)
        .to_str()
        .and_then(|path| batch_command_line(path, args))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Batch file path or argument cannot be passed safely to cmd.exe",
            )
        })?;
    spawn_command(&system_shell()?, wide(OsStr::new(&command))?, cwd, env, &[])
}

#[cfg(feature = "local-runtime")]
struct Search {
    path: Option<std::ffi::OsString>,
    fresh: bool,
    pathext: Option<std::ffi::OsString>,
}

#[cfg(feature = "local-runtime")]
impl Search {
    fn new(env: Option<&std::collections::HashMap<String, String>>) -> Self {
        let read = |name| match env {
            Some(env) => env
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.into()),
            None => std::env::var_os(name),
        };
        Self {
            // Without a caller PATH, read the search path at each lookup: a
            // plugin host lives long, and tools get installed while it runs.
            path: env.and_then(|_| read("PATH")),
            fresh: env.is_none_or(|_| read("PATH").is_none()),
            pathext: read("PATHEXT"),
        }
    }

    fn resolve(&self, executable: &str, cwd: Option<&Path>) -> io::Result<std::path::PathBuf> {
        let path = Path::new(executable);
        if path.is_absolute() || path.components().count() != 1 {
            let file = if path.extension().is_none() {
                path.with_extension("exe")
            } else {
                path.to_owned()
            };
            return if file.is_absolute() {
                Ok(file)
            } else {
                let cwd = match cwd {
                    Some(dir) => std::path::absolute(dir)?,
                    None => std::env::current_dir()?,
                };
                Ok(cwd.join(file))
            };
        }
        let dirs: Vec<_> = if self.fresh {
            super::discovery::search_paths()
        } else {
            self.path.iter().flat_map(std::env::split_paths).collect()
        };
        let dirs = dirs.into_iter().filter(|dir| dir.is_absolute());
        super::windows_command::find_program(
            path,
            dirs,
            self.pathext.as_deref().and_then(OsStr::to_str),
            Path::is_file,
        )
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("Program not found: {executable}"),
            )
        })
    }
}

#[cfg(feature = "local-runtime")]
fn system_shell() -> io::Result<std::path::PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    // Use the system cmd.exe even when the caller supplied a custom PATH.
    let mut directory = [0; 260];
    // SAFETY: The buffer has room for the declared number of UTF-16 units.
    let len =
        unsafe { GetSystemDirectoryW(directory.as_mut_ptr(), directory.len() as u32) } as usize;
    check(len != 0)?;
    if len >= directory.len() {
        return Err(io::Error::other(
            "Windows system directory exceeds MAX_PATH",
        ));
    }
    Ok(Path::new(&OsString::from_wide(&directory[..len])).join("cmd.exe"))
}

fn check(success: bool) -> io::Result<()> {
    if success {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn wide(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut units: Vec<_> = value.encode_wide().collect();
    if units.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Unexpected NUL",
        ));
    }
    units.push(0);
    Ok(units)
}

struct Attributes<'a> {
    storage: Vec<usize>,
    handles: PhantomData<&'a [HANDLE]>,
}

impl<'a> Attributes<'a> {
    fn new() -> io::Result<Self> {
        let mut bytes = 0;
        // SAFETY: A null list asks Windows for the required allocation size.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes) };
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        // SAFETY: The backing heap allocation has the requested size and pointer alignment.
        check(
            unsafe {
                InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), 2, 0, &mut bytes)
            } != 0,
        )?;
        Ok(Self {
            storage,
            handles: PhantomData,
        })
    }

    fn as_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.storage.as_mut_ptr().cast()
    }

    fn add(&mut self, kind: u32, handles: &'a [HANDLE]) -> io::Result<()> {
        // SAFETY: The list was initialized and the borrowed values outlive it.
        check(
            unsafe {
                UpdateProcThreadAttribute(
                    self.as_ptr(),
                    0,
                    kind as usize,
                    handles.as_ptr().cast(),
                    size_of_val(handles),
                    null_mut(),
                    null(),
                )
            } != 0,
        )
    }
}

impl Drop for Attributes<'_> {
    fn drop(&mut self) {
        // SAFETY: Only an initialized list reaches Drop, with its storage still live.
        unsafe { DeleteProcThreadAttributeList(self.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use windows_sys::Win32::Foundation::WAIT_TIMEOUT;

    #[tokio::test]
    async fn closing_job_stops_process_and_descendant() {
        let shell = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let script = r#"$p = Start-Process -NoNewWindow -PassThru -FilePath "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -ArgumentList '-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60'
Write-Output "$PID $($p.Id)"
Start-Sleep -Seconds 30"#;
        let (mut child, job) = spawn(
            &shell,
            &[
                "-NoProfile".as_ref(),
                "-NonInteractive".as_ref(),
                "-Command".as_ref(),
                script.as_ref(),
            ],
            None,
            None,
            &[],
        )
        .unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let line = tokio::time::timeout(Duration::from_secs(15), output.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let handles: Vec<_> = line
            .split_ascii_whitespace()
            .map(|id| {
                // Open before cancellation so PID reuse cannot make the check pass.
                let pid = id.parse().unwrap();
                unsafe {
                    let raw = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
                    assert!(!raw.is_null(), "{}", io::Error::last_os_error());
                    let handle = OwnedHandle::from_raw_handle(raw);
                    assert_eq!(WaitForSingleObject(handle.as_raw_handle(), 0), WAIT_TIMEOUT);
                    handle
                }
            })
            .collect();
        assert_eq!(handles.len(), 2);
        drop(job);
        for handle in handles {
            // SAFETY: The test owns the process handle until the wait returns.
            assert_eq!(
                unsafe { WaitForSingleObject(handle.as_raw_handle(), 5000) },
                WAIT_OBJECT_0
            );
        }
        child.wait().await.unwrap();
    }
}
