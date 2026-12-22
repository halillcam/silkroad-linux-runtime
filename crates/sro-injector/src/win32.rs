use std::ffi::{c_char, c_void, CString};
use std::io::Write;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use tracing::{info, warn};

use crate::{
    build_command_line, extract_parent_dir, validate_spec, InjectionSpec, InjectorError,
    INJECT_THREAD_TIMEOUT_MS, MUTEX_LAUNCHER, MUTEX_READY,
};

const EXIT_GRACE_MS: Dword = 500;

type Handle = *mut c_void;
type Hmodule = *mut c_void;
type Dword = u32;
type Bool = i32;
type Word = u16;
type Byte = u8;
type ThreadStartRoutine = unsafe extern "system" fn(*mut c_void) -> Dword;

const CREATE_SUSPENDED: Dword = 0x0000_0004;
const MEM_COMMIT: Dword = 0x0000_1000;
const MEM_RESERVE: Dword = 0x0000_2000;
const MEM_RELEASE: Dword = 0x0000_8000;
const PAGE_READWRITE: Dword = 0x04;
const INFINITE: Dword = 0xFFFF_FFFF;
const WAIT_OBJECT_0: Dword = 0x0000_0000;
const WAIT_TIMEOUT: Dword = 0x0000_0102;
const ERROR_ALREADY_EXISTS: Dword = 183;
const INVALID_FILE_ATTRIBUTES: Dword = 0xFFFF_FFFF;
const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;

#[repr(C)]
#[allow(non_snake_case)]
struct StartupInfoA {
    cb: Dword,
    lpReserved: *mut c_char,
    lpDesktop: *mut c_char,
    lpTitle: *mut c_char,
    dwX: Dword,
    dwY: Dword,
    dwXSize: Dword,
    dwYSize: Dword,
    dwXCountChars: Dword,
    dwYCountChars: Dword,
    dwFillAttribute: Dword,
    dwFlags: Dword,
    wShowWindow: Word,
    cbReserved2: Word,
    lpReserved2: *mut Byte,
    hStdInput: Handle,
    hStdOutput: Handle,
    hStdError: Handle,
}

#[repr(C)]
#[allow(non_snake_case)]
struct ProcessInformation {
    hProcess: Handle,
    hThread: Handle,
    dwProcessId: Dword,
    dwThreadId: Dword,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexA(
        lp_mutex_attributes: *mut c_void,
        b_initial_owner: Bool,
        lp_name: *const c_char,
    ) -> Handle;

    fn CreateProcessA(
        lp_application_name: *const c_char,
        lp_command_line: *mut c_char,
        lp_process_attributes: *mut c_void,
        lp_thread_attributes: *mut c_void,
        b_inherit_handles: Bool,
        dw_creation_flags: Dword,
        lp_environment: *mut c_void,
        lp_current_directory: *const c_char,
        lp_startup_info: *mut StartupInfoA,
        lp_process_information: *mut ProcessInformation,
    ) -> Bool;

    fn GetFileAttributesA(lp_file_name: *const c_char) -> Dword;

    fn GetFullPathNameA(
        lp_file_name: *const c_char,
        n_buffer_length: Dword,
        lp_buffer: *mut c_char,
        lp_file_part: *mut *mut c_char,
    ) -> Dword;

    fn GetModuleHandleA(lp_module_name: *const c_char) -> Hmodule;

    fn GetProcAddress(h_module: Hmodule, lp_proc_name: *const c_char) -> *mut c_void;

    fn VirtualAllocEx(
        h_process: Handle,
        lp_address: *mut c_void,
        dw_size: usize,
        fl_allocation_type: Dword,
        fl_protect: Dword,
    ) -> *mut c_void;

    fn VirtualFreeEx(
        h_process: Handle,
        lp_address: *mut c_void,
        dw_size: usize,
        dw_free_type: Dword,
    ) -> Bool;

    fn WriteProcessMemory(
        h_process: Handle,
        lp_base_address: *mut c_void,
        lp_buffer: *const c_void,
        n_size: usize,
        lp_number_of_bytes_written: *mut usize,
    ) -> Bool;

    fn CreateRemoteThread(
        h_process: Handle,
        lp_thread_attributes: *mut c_void,
        dw_stack_size: usize,
        lp_start_address: Option<ThreadStartRoutine>,
        lp_parameter: *mut c_void,
        dw_creation_flags: Dword,
        lp_thread_id: *mut Dword,
    ) -> Handle;

    fn WaitForSingleObject(h_handle: Handle, dw_milliseconds: Dword) -> Dword;

    fn GetExitCodeThread(h_thread: Handle, lp_exit_code: *mut Dword) -> Bool;

    fn GetExitCodeProcess(h_process: Handle, lp_exit_code: *mut Dword) -> Bool;

    fn ResumeThread(h_thread: Handle) -> Dword;

    fn TerminateProcess(h_process: Handle, u_exit_code: Dword) -> Bool;

    fn CloseHandle(h_object: Handle) -> Bool;

    fn Sleep(dw_milliseconds: Dword);

    fn ExitProcess(u_exit_code: Dword) -> !;

    fn GetLastError() -> Dword;
}

struct OwnedHandle(Handle);

impl OwnedHandle {
    fn new(handle: Handle) -> Option<Self> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(handle))
        }
    }

    fn as_raw(&self) -> Handle {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: `OwnedHandle` exclusively owns a valid non-null Win32 handle.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

struct RemoteAllocation {
    process: Handle,
    ptr: *mut c_void,
    release: bool,
}

impl Drop for RemoteAllocation {
    fn drop(&mut self) {
        if self.release && !self.ptr.is_null() {
            // SAFETY: `ptr` was allocated with `VirtualAllocEx(..., MEM_COMMIT | MEM_RESERVE, ...)`
            // in `process`, which remains alive for the lifetime of this guard.
            unsafe {
                VirtualFreeEx(self.process, self.ptr, 0, MEM_RELEASE);
            }
        }
    }
}

struct SuspendedProcess {
    process: OwnedHandle,
    thread: Option<OwnedHandle>,
    resumed: bool,
}

impl Drop for SuspendedProcess {
    fn drop(&mut self) {
        if !self.resumed {
            // Avoid leaving an orphaned suspended process if DLL injection fails.
            unsafe {
                TerminateProcess(self.process.as_raw(), 1);
            }
        }
    }
}

fn last_error(api: &'static str) -> InjectorError {
    // SAFETY: `GetLastError` has no preconditions.
    let code = unsafe { GetLastError() };
    InjectorError::Win32 { api, code }
}

fn resolve_full_path(path: &str, kind: &'static str) -> Result<String, InjectorError> {
    let c_input = CString::new(path).map_err(|_| InjectorError::InteriorNul(kind))?;

    // Start with MAX_PATH and grow dynamically if Windows/Wine reports a longer path.
    let mut buffer = vec![0u8; 260];
    loop {
        // SAFETY: `c_input` is NUL-terminated and `buffer` has writable capacity `buffer.len()`.
        let written = unsafe {
            GetFullPathNameA(
                c_input.as_ptr(),
                buffer.len() as Dword,
                buffer.as_mut_ptr().cast::<c_char>(),
                null_mut(),
            )
        };
        if written == 0 {
            return Err(last_error("GetFullPathNameA"));
        }
        let needed = written as usize;
        if needed < buffer.len() {
            buffer.truncate(needed);
            let full = String::from_utf8_lossy(&buffer).into_owned();
            let c_full = CString::new(full.as_str()).map_err(|_| InjectorError::InteriorNul(kind))?;
            // SAFETY: `c_full` is NUL-terminated.
            let attrs = unsafe { GetFileAttributesA(c_full.as_ptr()) };
            if attrs == INVALID_FILE_ATTRIBUTES {
                return Err(InjectorError::FileNotFound {
                    kind,
                    path: full,
                });
            }
            return Ok(full);
        }
        buffer.resize(needed + 1, 0);
    }
}

fn create_named_mutex(name: &'static str) -> Result<OwnedHandle, InjectorError> {
    let c_name = CString::new(name).map_err(|_| InjectorError::InteriorNul("mutex"))?;
    // SAFETY: `c_name` is valid and NUL-terminated; bInitialOwner=0 allows multi-client reuse.
    let raw = unsafe { CreateMutexA(null_mut(), 0, c_name.as_ptr()) };
    let handle = OwnedHandle::new(raw).ok_or_else(|| last_error("CreateMutexA"))?;
    // SAFETY: Immediately inspect `GetLastError` after `CreateMutexA`.
    let err = unsafe { GetLastError() };
    if err == ERROR_ALREADY_EXISTS {
        info!(mutex = name, "mutex already existed; attached handle for multi-client");
    } else {
        info!(mutex = name, "created mutex");
    }
    Ok(handle)
}

fn resolve_load_library_a() -> Result<ThreadStartRoutine, InjectorError> {
    // SAFETY: static C-string literals are guaranteed NUL-terminated.
    let kernel32 = unsafe { GetModuleHandleA(c"kernel32.dll".as_ptr()) };
    if kernel32.is_null() {
        return Err(last_error("GetModuleHandleA"));
    }
    let proc = unsafe { GetProcAddress(kernel32, c"LoadLibraryA".as_ptr()) };
    if proc.is_null() {
        return Err(last_error("GetProcAddress(LoadLibraryA)"));
    }
    // SAFETY: On 32-bit Windows/Wine, `LoadLibraryA` uses `stdcall` and matches
    // `LPTHREAD_START_ROUTINE` (`extern "system" fn(*mut c_void) -> u32`).
    let func: ThreadStartRoutine = unsafe { std::mem::transmute(proc) };
    Ok(func)
}

fn spawn_suspended(client_full: &str, client_args: &str) -> Result<SuspendedProcess, InjectorError> {
    let cmd_line_str = build_command_line(client_full, client_args);
    let mut cmd_line = CString::new(cmd_line_str)
        .map_err(|_| InjectorError::InteriorNul("command_line"))?
        .into_bytes_with_nul();

    let cwd_cstr = extract_parent_dir(client_full)
        .map(|dir| CString::new(dir).map_err(|_| InjectorError::InteriorNul("working_dir")))
        .transpose()?;
    let cwd_ptr = cwd_cstr.as_ref().map_or(null(), |s| s.as_ptr());

    // SAFETY: `StartupInfoA` and `ProcessInformation` are plain C structs zero-initialized.
    let mut si: StartupInfoA = unsafe { zeroed() };
    si.cb = size_of::<StartupInfoA>() as Dword;
    let mut pi: ProcessInformation = unsafe { zeroed() };

    let ok = unsafe {
        CreateProcessA(
            null(),
            cmd_line.as_mut_ptr().cast::<c_char>(),
            null_mut(),
            null_mut(),
            0,
            CREATE_SUSPENDED,
            null_mut(),
            cwd_ptr,
            &mut si,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(last_error("CreateProcessA"));
    }

    let process = OwnedHandle::new(pi.hProcess).ok_or_else(|| last_error("CreateProcessA(hProcess)"))?;
    let thread = OwnedHandle::new(pi.hThread).ok_or_else(|| {
        unsafe {
            TerminateProcess(process.as_raw(), 1);
        }
        last_error("CreateProcessA(hThread)")
    })?;

    info!(pid = pi.dwProcessId, tid = pi.dwThreadId, client = client_full, "spawned suspended client");

    Ok(SuspendedProcess {
        process,
        thread: Some(thread),
        resumed: false,
    })
}

fn inject_dll(
    process_handle: Handle,
    load_library: ThreadStartRoutine,
    dll_full: &str,
) -> Result<(), InjectorError> {
    let dll_bytes = CString::new(dll_full)
        .map_err(|_| InjectorError::InteriorNul("dll"))?
        .into_bytes_with_nul();

    // SAFETY: `process_handle` is a valid process handle created by `CreateProcessA`.
    let remote_ptr = unsafe {
        VirtualAllocEx(
            process_handle,
            null_mut(),
            dll_bytes.len(),
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if remote_ptr.is_null() {
        return Err(last_error("VirtualAllocEx"));
    }
    let mut alloc = RemoteAllocation {
        process: process_handle,
        ptr: remote_ptr,
        release: true,
    };

    let mut written: usize = 0;
    let write_ok = unsafe {
        WriteProcessMemory(
            process_handle,
            alloc.ptr,
            dll_bytes.as_ptr().cast::<c_void>(),
            dll_bytes.len(),
            &mut written,
        )
    };
    if write_ok == 0 {
        return Err(last_error("WriteProcessMemory"));
    }
    if written != dll_bytes.len() {
        return Err(InjectorError::IncompleteWrite {
            dll: dll_full.to_string(),
            expected: dll_bytes.len(),
            written,
        });
    }

    let mut remote_tid: Dword = 0;
    let raw_thread = unsafe {
        CreateRemoteThread(
            process_handle,
            null_mut(),
            0,
            Some(load_library),
            alloc.ptr,
            0,
            &mut remote_tid,
        )
    };
    let remote_thread =
        OwnedHandle::new(raw_thread).ok_or_else(|| last_error("CreateRemoteThread"))?;

    let wait_status = unsafe { WaitForSingleObject(remote_thread.as_raw(), INJECT_THREAD_TIMEOUT_MS) };
    if wait_status == WAIT_TIMEOUT {
        // Avoid freeing the remote path buffer while the remote thread might still read it.
        alloc.release = false;
        warn!(dll = dll_full, timeout_ms = INJECT_THREAD_TIMEOUT_MS, "remote LoadLibraryA timed out");
        return Err(InjectorError::InjectTimeout {
            dll: dll_full.to_string(),
            timeout_ms: INJECT_THREAD_TIMEOUT_MS,
        });
    }
    if wait_status != WAIT_OBJECT_0 {
        return Err(last_error("WaitForSingleObject(remote_thread)"));
    }

    let mut module_handle: Dword = 0;
    let code_ok = unsafe { GetExitCodeThread(remote_thread.as_raw(), &mut module_handle) };
    if code_ok == 0 {
        return Err(last_error("GetExitCodeThread"));
    }
    if module_handle == 0 {
        return Err(InjectorError::DllLoadFailed {
            dll: dll_full.to_string(),
        });
    }

    info!(dll = dll_full, module = format_args!("0x{module_handle:08x}"), remote_tid, "injected DLL");
    Ok(())
}

/// Creates Silkroad mutexes, spawns the client suspended, injects DLLs sequentially,
/// resumes the main thread, and waits for process exit so mutexes remain held.
pub fn inject_and_launch(spec: &InjectionSpec) -> Result<String, InjectorError> {
    validate_spec(spec)?;

    let client_full = resolve_full_path(&spec.client, "client")?;
    let mut dlls_full = Vec::with_capacity(spec.dlls.len());
    for dll in &spec.dlls {
        dlls_full.push(resolve_full_path(dll, "dll")?);
    }

    // Keep mutex handles alive for the lifetime of the launched client process.
    let _launcher_mutex = create_named_mutex(MUTEX_LAUNCHER)?;
    let _ready_mutex = create_named_mutex(MUTEX_READY)?;

    let mut suspended = spawn_suspended(&client_full, &spec.args)?;

    if !dlls_full.is_empty() {
        let load_library = resolve_load_library_a()?;
        for dll_full in &dlls_full {
            inject_dll(suspended.process.as_raw(), load_library, dll_full)?;
        }
    }

    let main_thread = suspended
        .thread
        .take()
        .ok_or(InjectorError::Win32 {
            api: "ResumeThread(missing)",
            code: 0,
        })?;

    // SAFETY: `main_thread` is the suspended primary thread from `CreateProcessA`.
    let prev_suspend_count = unsafe { ResumeThread(main_thread.as_raw()) };
    if prev_suspend_count == u32::MAX {
        return Err(last_error("ResumeThread"));
    }
    suspended.resumed = true;
    drop(main_thread);

    info!(client = client_full, dll_count = dlls_full.len(), "resumed client; waiting for exit");

    // Block in kernel wait (0% CPU) until the client exits so mutexes stay alive.
    let wait_status = unsafe { WaitForSingleObject(suspended.process.as_raw(), INFINITE) };
    if wait_status != WAIT_OBJECT_0 {
        return Err(last_error("WaitForSingleObject(client)"));
    }

    let mut exit_code: Dword = 0;
    let code_ok = unsafe { GetExitCodeProcess(suspended.process.as_raw(), &mut exit_code) };
    if code_ok == 0 {
        return Err(last_error("GetExitCodeProcess"));
    }

    // Release mutexes and process handles before graceful short wait + ExitProcess,
    // preventing lingering guard threads from hanging game Exit.
    drop(suspended);
    drop(_ready_mutex);
    drop(_launcher_mutex);

    if exit_code == 0 {
        println!(
            "injected {} dll(s) and exited cleanly: {client_full}",
            dlls_full.len()
        );
        let _ = std::io::stdout().flush();
    } else {
        eprintln!("Error: client process exited with non-zero status: {exit_code}");
        let _ = std::io::stderr().flush();
    }

    // SAFETY: Handles are released and stdio flushed; ExitProcess terminates lingering guard threads cleanly.
    unsafe {
        Sleep(EXIT_GRACE_MS);
        ExitProcess(exit_code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win32_struct_sizes_match_i686_abi() {
        assert_eq!(size_of::<StartupInfoA>(), 68);
        assert_eq!(size_of::<ProcessInformation>(), 16);
    }
}
