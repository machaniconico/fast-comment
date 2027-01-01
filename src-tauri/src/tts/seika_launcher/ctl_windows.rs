//! Only the short-lived CLI goes in the Job. No shell, inherited handles or
//! interval between process creation and Job membership.
use super::{ControlProcess, Stage};
use std::{
    io,
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{JobObjects::*, Threading::*},
};

// Older .NET Framework applications may fail during startup when passed
// canonicalize()'s verbatim path. Only shorten it if Windows resolves the
// ordinary spelling back to the exact same canonical path.
pub(super) fn launch_path(exe: PathBuf) -> PathBuf {
    let Some(path) = exe.to_str().and_then(|s| s.strip_prefix(r"\\?\")) else {
        return exe;
    };
    let ordinary = match path.strip_prefix(r"UNC\") {
        Some(share) => PathBuf::from(format!(r"\\{share}")),
        None => PathBuf::from(path),
    };
    if ordinary.is_absolute() && ordinary.canonicalize().is_ok_and(|p| p == exe) {
        ordinary
    } else {
        exe
    }
}

struct Child {
    job: OwnedHandle,
    process: OwnedHandle,
}

fn checked(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

struct Attributes(LPPROC_THREAD_ATTRIBUTE_LIST);
impl Drop for Attributes {
    fn drop(&mut self) {
        // Only constructed for an initialized list, before its storage drops.
        unsafe { DeleteProcThreadAttributeList(self.0) }
    }
}

pub(super) fn start(exe: &Path, stage: Stage) -> io::Result<Box<dyn ControlProcess>> {
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let application = wide(exe);
    let directory = wide(exe.parent().ok_or(io::ErrorKind::InvalidInput)?);
    let mut command: Vec<u16> = [b'"' as u16]
        .into_iter()
        .chain(exe.as_os_str().encode_wide())
        .chain(format!("\" {}", stage.args()).encode_utf16())
        .chain([0])
        .collect();

    // The Job handle, attribute value and aligned list storage all outlive
    // CreateProcessW. Each successfully created handle has a single owner.
    unsafe {
        let handle = CreateJobObjectW(null(), null());
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        checked(SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ))?;

        let mut bytes = 0;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let ptr = storage.as_mut_ptr().cast();
        checked(InitializeProcThreadAttributeList(ptr, 1, 0, &mut bytes))?;
        let list = Attributes(ptr);
        checked(UpdateProcThreadAttribute(
            list.0,
            0,
            PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
            (&raw const handle).cast(),
            size_of_val(&handle),
            null_mut(),
            null(),
        ))?;

        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of_val(&startup) as u32;
        startup.lpAttributeList = list.0;
        let mut info = PROCESS_INFORMATION::default();
        checked(CreateProcessW(
            application.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
            null(),
            directory.as_ptr(),
            &startup.StartupInfo,
            &mut info,
        ))?;
        drop(OwnedHandle::from_raw_handle(info.hThread));
        Ok(Box::new(Child {
            job,
            process: OwnedHandle::from_raw_handle(info.hProcess),
        }))
    }
}

impl ControlProcess for Child {
    fn poll(&self) -> io::Result<Option<u32>> {
        let process = self.process.as_raw_handle();
        // Wait first so exit code 259 is distinguishable from STILL_ACTIVE.
        unsafe {
            match WaitForSingleObject(process, 0) {
                WAIT_TIMEOUT => Ok(None),
                WAIT_OBJECT_0 => {
                    let mut code = 0;
                    checked(GetExitCodeProcess(process, &mut code))?;
                    Ok(Some(code))
                }
                _ => Err(io::Error::last_os_error()),
            }
        }
    }

    fn reap(&self) -> io::Result<()> {
        let job = self.job.as_raw_handle();
        let until = Instant::now() + Duration::from_secs(5);
        // Termination is asynchronous. The root handle alone cannot prove
        // that grandchildren have exited. Fail closed on any uncertainty.
        unsafe {
            checked(TerminateJobObject(job, 1))?;
            loop {
                let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
                checked(QueryInformationJobObject(
                    job,
                    JobObjectBasicAccountingInformation,
                    (&raw mut accounting).cast(),
                    size_of_val(&accounting) as u32,
                    null_mut(),
                ))?;
                if accounting.ActiveProcesses == 0 && self.poll()?.is_some() {
                    return Ok(());
                }
                if Instant::now() >= until {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
