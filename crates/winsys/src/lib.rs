//! Windows system calls for the agent's service: protecting the API key
//! with DPAPI, locking down the settings folder, creating the control pipe
//! with a security descriptor, and telling whether a caller is an
//! administrator, starting a program elevated (the tray's settings
//! window), and finding printers on the network (`dnssd`). With
//! `crates/spooler/src/win.rs`, the only `unsafe` code.
#![cfg(windows)]
#![allow(unsafe_code)]

pub mod dnssd;

use std::ffi::c_void;
use std::path::Path;

use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, ServerOptions};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_LOCAL_MACHINE, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    CryptUnprotectData,
};
use windows::Win32::Security::{
    CheckTokenMembership, CreateWellKnownSid, DACL_SECURITY_INFORMATION, GetTokenInformation,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, RevertToSelf,
    SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE, SetFileSecurityW, TOKEN_ELEVATION, TOKEN_QUERY,
    TokenElevation, WinBuiltinAdministratorsSid,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_NONE,
    FILE_WRITE_DATA, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, SYNCHRONIZE,
};
use windows::Win32::System::Pipes::ImpersonateNamedPipeClient;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
};
use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{BOOL, PCWSTR};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A buffer Windows allocated with LocalAlloc, freed on drop.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Windows allocated it with LocalAlloc and it is freed once.
            unsafe { LocalFree(Some(HLOCAL(self.0))) };
        }
    }
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: an open handle, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A security descriptor parsed from SDDL.
struct Descriptor(Local);

impl Descriptor {
    fn parse(sddl: &str) -> windows::core::Result<Self> {
        let text = wide(sddl);
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `text` is NUL-terminated; Windows allocates `sd`, freed by `Local`.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(text.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )?
        };
        Ok(Self(Local(sd.0)))
    }
}

fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    }
}

fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let owner = Local(out.pbData.cast());
    // SAFETY: DPAPI returned `cbData` bytes at `pbData`.
    let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
    drop(owner);
    bytes
}

/// Encrypts `data` with DPAPI in machine scope: any account on this computer
/// can decrypt it, no other computer can. The folder's permissions decide who
/// can read the file.
pub fn protect(data: &[u8]) -> windows::core::Result<Vec<u8>> {
    let input = blob(data);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: `input` points into `data`, which outlives the call.
    unsafe {
        CryptProtectData(
            &input,
            windows::core::w!("Doc Chain print agent key"),
            None,
            None,
            None,
            CRYPTPROTECT_LOCAL_MACHINE | CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )?
    };
    Ok(take(out))
}

/// Decrypts what [`protect`] made.
pub fn unprotect(data: &[u8]) -> windows::core::Result<Vec<u8>> {
    let input = blob(data);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: as in `protect`.
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )?
    };
    Ok(take(out))
}

/// Full control for SYSTEM, Administrators and LOCAL SERVICE (the service's
/// account), inherited by everything inside; nobody else, and nothing
/// inherited from the parent.
pub const SETTINGS_FOLDER_SDDL: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;LS)";

/// Replaces the folder's permissions with [`SETTINGS_FOLDER_SDDL`].
pub fn restrict_folder(path: &Path) -> windows::core::Result<()> {
    let descriptor = Descriptor::parse(SETTINGS_FOLDER_SDDL)?;
    let name = wide(&path.to_string_lossy());
    // SAFETY: `name` is NUL-terminated and the descriptor is valid.
    unsafe {
        SetFileSecurityW(
            PCWSTR(name.as_ptr()),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            PSECURITY_DESCRIPTOR(descriptor.0.0),
        )
    }
    .ok()
}

/// The control pipe: SYSTEM, Administrators and LOCAL SERVICE have full
/// control; signed-in users may read and write (0x12018b: read and write
/// data, read attributes and permissions, synchronize), but not create
/// instances of the pipe, so no one can stand in for the service.
pub const PIPE_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;LS)(A;;0x12018b;;;AU)";

/// Creates one instance of the control pipe. `first` makes creation fail if
/// the pipe already exists (another process holding the name).
pub fn create_pipe(name: &str, first: bool) -> std::io::Result<NamedPipeServer> {
    let descriptor = Descriptor::parse(PIPE_SDDL).map_err(std::io::Error::other)?;
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0.0,
        bInheritHandle: BOOL(0),
    };
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first)
        .reject_remote_clients(true);
    // SAFETY: `attributes` and its descriptor outlive the call.
    unsafe {
        options.create_with_security_attributes_raw(name, (&raw mut attributes).cast::<c_void>())
    }
}

/// Opens the control pipe as a client, asking only to read and write data:
/// the pipe's permissions deny users the rest of "generic write" (which
/// includes creating pipe instances). The service learns who the caller is
/// (identification level) but cannot act as them.
pub fn open_pipe(name: &str) -> std::io::Result<NamedPipeClient> {
    let wname = wide(name);
    let access = FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    // SAFETY: `wname` is NUL-terminated; the handle is handed to tokio, which owns it.
    unsafe {
        let handle = CreateFileW(
            PCWSTR(wname.as_ptr()),
            access.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            None,
        )
        .map_err(|e| std::io::Error::from_raw_os_error(e.code().0 & 0xFFFF))?;
        NamedPipeClient::from_raw_handle(handle.0)
    }
}

fn admins_sid() -> windows::core::Result<[u8; SECURITY_MAX_SID_SIZE as usize]> {
    let mut sid = [0u8; SECURITY_MAX_SID_SIZE as usize];
    let mut size = SECURITY_MAX_SID_SIZE;
    // SAFETY: the buffer holds the largest SID.
    unsafe {
        CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            None,
            Some(PSID(sid.as_mut_ptr().cast())),
            &mut size,
        )?
    };
    Ok(sid)
}

/// Whether the process at the other end of `pipe` runs as an administrator
/// with UAC elevation (an admin's unelevated token has the group disabled).
/// Call it after reading from the pipe: Windows requires that.
pub fn client_is_admin(pipe: &NamedPipeServer) -> bool {
    use std::os::windows::io::AsRawHandle;
    let Ok(mut sid) = admins_sid() else {
        return false;
    };
    let handle = HANDLE(pipe.as_raw_handle());
    // SAFETY: impersonation is undone before this block ends, on the same
    // thread, with no await in between.
    let token = unsafe {
        if ImpersonateNamedPipeClient(handle).is_err() {
            return false;
        }
        let mut token = HANDLE::default();
        let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut token);
        if RevertToSelf().is_err() {
            // Still impersonating: never carry on as the client.
            std::process::abort();
        }
        if opened.is_err() {
            return false;
        }
        Handle(token)
    };
    let mut member = BOOL(0);
    // SAFETY: a valid impersonation token and SID.
    let checked =
        unsafe { CheckTokenMembership(Some(token.0), PSID(sid.as_mut_ptr().cast()), &mut member) };
    checked.is_ok() && member.as_bool()
}

/// Starts `exe` with `args` as administrator, through the UAC prompt.
/// `Ok(false)` when the person declines the prompt.
pub fn run_elevated(exe: &Path, args: &str) -> std::io::Result<bool> {
    const ERROR_CANCELLED: i32 = 1223;
    let file = wide(&exe.to_string_lossy());
    let params = wide(args);
    let verb = wide("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: the strings outlive the call, and the struct's size is set.
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) => Ok(true),
        Err(e) if e.code().0 == (0x8007_0000u32 as i32 | ERROR_CANCELLED) => Ok(false),
        Err(e) => Err(std::io::Error::other(e)),
    }
}

/// Whether this process runs elevated (as an administrator past UAC).
pub fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    // SAFETY: the current process's pseudo-handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
        return false;
    }
    let token = Handle(token);
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0u32;
    // SAFETY: the buffer is a TOKEN_ELEVATION.
    let got = unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
    };
    got.is_ok() && elevation.TokenIsElevated != 0
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// What Windows runs at sign-in for the current user under `name`, if anything.
pub fn run_at_sign_in(name: &str) -> std::io::Result<Option<String>> {
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;
    read_text(HKEY_CURRENT_USER, RUN_KEY, name)
}

/// Whether Windows runs something under `name` at every user's sign-in
/// (the installer's entry, in the machine's part of the registry).
pub fn machine_runs_at_sign_in(name: &str) -> std::io::Result<bool> {
    use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    Ok(read_text(HKEY_LOCAL_MACHINE, RUN_KEY, name)?.is_some())
}

/// A text value from the registry; `None` if it is not there.
fn read_text(
    hive: windows::Win32::System::Registry::HKEY,
    key: &str,
    name: &str,
) -> std::io::Result<Option<String>> {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA};
    use windows::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};
    let (key, value) = (wide(key), wide(name));
    let mut buffer = vec![0u16; 1024];
    loop {
        let mut bytes = (buffer.len() * 2) as u32;
        // SAFETY: `key` and `value` are NUL-terminated; `bytes` is the buffer's size in bytes.
        let status = unsafe {
            RegGetValueW(
                hive,
                PCWSTR(key.as_ptr()),
                PCWSTR(value.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status == ERROR_MORE_DATA {
            buffer = vec![0u16; bytes as usize / 2 + 1];
            continue;
        }
        if status.is_err() {
            return Err(std::io::Error::from_raw_os_error(status.0 as i32));
        }
        let chars = (bytes as usize / 2).min(buffer.len());
        let text = String::from_utf16_lossy(&buffer[..chars]);
        return Ok(Some(text.trim_end_matches(char::from(0)).to_owned()));
    }
}

/// A number the current user's settings keep under `key`; `None` if unset.
pub fn user_number(key: &str, name: &str) -> std::io::Result<Option<u32>> {
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let (key, value) = (wide(key), wide(name));
    let mut number = 0u32;
    let mut bytes = 4u32;
    // SAFETY: `key` and `value` are NUL-terminated; `number` holds the 4 bytes asked for.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut number as *mut u32).cast()),
            Some(&mut bytes),
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status.is_err() {
        return Err(std::io::Error::from_raw_os_error(status.0 as i32));
    }
    Ok(Some(number))
}

/// Keeps a number in the current user's settings under `key`, making the key.
pub fn set_user_number(key: &str, name: &str, number: u32) -> std::io::Result<()> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_DWORD, RegSetKeyValueW};
    let (key, value) = (wide(key), wide(name));
    let data = number.to_le_bytes();
    // SAFETY: `key` and `value` are NUL-terminated; `data` is the 4-byte value.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            REG_DWORD.0,
            Some(data.as_ptr().cast()),
            4,
        )
    };
    if status.is_err() {
        return Err(std::io::Error::from_raw_os_error(status.0 as i32));
    }
    Ok(())
}

/// Has Windows run `command` at sign-in for the current user under `name`,
/// or stops it (`None`).
pub fn set_run_at_sign_in(name: &str, command: Option<&str>) -> std::io::Result<()> {
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW,
    };
    let (key, value) = (wide(RUN_KEY), wide(name));
    let status = match command {
        Some(command) => {
            let data = wide(command);
            // SAFETY: `key`, `value` and `data` are NUL-terminated; the size counts `data`'s NUL.
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    PCWSTR(key.as_ptr()),
                    PCWSTR(value.as_ptr()),
                    REG_SZ.0,
                    Some(data.as_ptr().cast()),
                    (data.len() * 2) as u32,
                )
            }
        }
        // SAFETY: `key` and `value` are NUL-terminated.
        None => match unsafe {
            RegDeleteKeyValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                PCWSTR(value.as_ptr()),
            )
        } {
            ERROR_FILE_NOT_FOUND => return Ok(()),
            status => status,
        },
    };
    if status.is_err() {
        return Err(std::io::Error::from_raw_os_error(status.0 as i32));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trips() {
        let sealed = protect(b"dck_secret").unwrap();
        assert!(!sealed.windows(10).any(|w| w == b"dck_secret"));
        assert_eq!(unprotect(&sealed).unwrap(), b"dck_secret");
    }

    #[test]
    fn sign_in_entries_round_trip() {
        let name = format!("DocChainWinsysTest{}", std::process::id());
        let command = r#""C:\Program Files\Doc Chain\tray.exe" --hidden"#;
        assert_eq!(run_at_sign_in(&name).unwrap(), None);
        set_run_at_sign_in(&name, Some(command)).unwrap();
        let read = run_at_sign_in(&name);
        set_run_at_sign_in(&name, None).unwrap();
        assert_eq!(read.unwrap().as_deref(), Some(command));
        assert_eq!(run_at_sign_in(&name).unwrap(), None);
        // Removing what is not there is fine.
        set_run_at_sign_in(&name, None).unwrap();
    }

    #[test]
    fn user_numbers_round_trip() {
        let key = format!(r"Software\DocChainWinsysTest{}", std::process::id());
        assert_eq!(user_number(&key, "Flag").unwrap(), None);
        set_user_number(&key, "Flag", 0).unwrap();
        let read = user_number(&key, "Flag");
        set_user_number(&key, "Flag", 7).unwrap();
        let again = user_number(&key, "Flag");
        delete_test_key(&key);
        assert_eq!(read.unwrap(), Some(0));
        assert_eq!(again.unwrap(), Some(7));
    }

    fn delete_test_key(key: &str) {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyW};
        let key = wide(key);
        // SAFETY: `key` is NUL-terminated.
        let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr())) };
    }

    #[test]
    fn a_missing_machine_entry_is_not_run() {
        assert!(!machine_runs_at_sign_in("DocChainWinsysTestNoSuchEntry").unwrap());
    }

    #[test]
    fn descriptors_parse() {
        Descriptor::parse(SETTINGS_FOLDER_SDDL).unwrap();
        Descriptor::parse(PIPE_SDDL).unwrap();
    }

    #[tokio::test]
    async fn a_pipe_name_has_one_owner() {
        let name = format!(r"\\.\pipe\docchain-winsys-test-{}", std::process::id());
        let _first = create_pipe(&name, true).unwrap();
        assert!(create_pipe(&name, true).is_err());
        // More instances need the rights the service's account has; an
        // unelevated user (this test, usually) cannot add one.
        assert_eq!(create_pipe(&name, false).is_ok(), is_elevated());
    }

    #[tokio::test]
    async fn a_user_can_connect_but_not_with_generic_write() {
        let name = format!(r"\\.\pipe\docchain-winsys-open-{}", std::process::id());
        let server = create_pipe(&name, true).unwrap();
        let accept = tokio::spawn(async move { server.connect().await });
        // Generic write includes creating instances, which users are denied.
        if !is_elevated() {
            assert!(
                tokio::net::windows::named_pipe::ClientOptions::new()
                    .open(&name)
                    .is_err()
            );
        }
        open_pipe(&name).unwrap();
        accept.await.unwrap().unwrap();
    }
}
