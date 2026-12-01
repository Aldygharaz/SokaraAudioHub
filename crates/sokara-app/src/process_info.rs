//! Process diagnostics, host detach checks, and Windows window properties (Part B).
//!
//! Provides:
//! - B.3.1 Diagnostics `ProcessInfo`: PID, exe path, isInstalled, parent name & PID,
//!   AUMID, WebView2 child/total counts, window visibility, started minimized.
//! - B.3.2 Host terminal / IDE detection for release detach.
//! - B.3.3 WebView2 process counting and orphan detection.
//! - B.3.4 Per-window `SHGetPropertyStoreForWindow` AUMID and relaunch configuration.

use std::path::Path;

/// Checks if a parent process name matches any known IDE or terminal host (B.3.2).
pub fn is_host_terminal_or_ide(parent_name: &str) -> bool {
    const HOSTS: [&str; 9] = [
        "antigravity.exe",
        "code.exe",
        "cursor.exe",
        "powershell.exe",
        "pwsh.exe",
        "cmd.exe",
        "windowsterminal.exe",
        "openconsole.exe",
        "conhost.exe",
    ];
    let lower = parent_name.to_ascii_lowercase();
    HOSTS.iter().any(|&h| lower == h)
}

#[cfg(windows)]
#[allow(clippy::manual_c_str_literals, clippy::missing_transmute_annotations)]
pub fn get_process_command_line(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle == 0 {
        return None;
    }

    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *mut u16,
    }

    type NtQueryInformationProcessFn =
        unsafe extern "system" fn(isize, u32, *mut std::ffi::c_void, u32, *mut u32) -> i32;

    let ntdll = unsafe {
        windows_sys::Win32::System::LibraryLoader::GetModuleHandleA(b"ntdll.dll\0".as_ptr())
    };
    if ntdll == 0 {
        unsafe { CloseHandle(handle) };
        return None;
    }

    let proc = unsafe {
        windows_sys::Win32::System::LibraryLoader::GetProcAddress(
            ntdll,
            b"NtQueryInformationProcess\0".as_ptr(),
        )
    };
    let nt_query: NtQueryInformationProcessFn = match proc {
        Some(p) => unsafe { std::mem::transmute(p) },
        None => {
            unsafe { CloseHandle(handle) };
            return None;
        }
    };

    // Class 60 = ProcessCommandLineInformation
    let mut cap = 4096usize;
    let mut result = None;
    loop {
        let mut buf = vec![0u8; cap];
        let mut return_len = 0u32;
        let status = unsafe {
            nt_query(
                handle,
                60,
                buf.as_mut_ptr() as *mut _,
                cap as u32,
                &mut return_len,
            )
        };

        if status == 0 {
            if return_len >= std::mem::size_of::<UnicodeString>() as u32 {
                let us = unsafe { &*(buf.as_ptr() as *const UnicodeString) };
                let char_len = (us.length / 2) as usize;
                if !us.buffer.is_null() && char_len > 0 {
                    let slice = unsafe { std::slice::from_raw_parts(us.buffer, char_len) };
                    result = Some(String::from_utf16_lossy(slice));
                }
            }
            break;
        }

        // STATUS_INFO_LENGTH_MISMATCH (0xC0000004) / BUFFER_TOO_SMALL (0xC0000023)
        let st_u32 = status as u32;
        if (st_u32 == 0xC000_0004 || st_u32 == 0xC000_0023) && cap < 65_536 {
            let next_cap = if (return_len as usize) > cap {
                (return_len as usize).max(cap * 2)
            } else {
                cap * 2
            };
            cap = next_cap.min(65_536);
            continue;
        }
        break;
    }

    unsafe { CloseHandle(handle) };
    result
}

#[cfg(not(windows))]
pub fn get_process_command_line(_pid: u32) -> Option<String> {
    None
}

/// Checks whether the parent process creation time is strictly earlier than the current process creation time (Part C.2).
#[cfg(windows)]
pub fn is_parent_start_time_earlier(parent_pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    fn filetime_to_u64(ft: FILETIME) -> u64 {
        ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
    }

    let cur_handle = unsafe { GetCurrentProcess() };
    let mut cur_create: FILETIME = unsafe { std::mem::zeroed() };
    let mut exit_time: FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel_time: FILETIME = unsafe { std::mem::zeroed() };
    let mut user_time: FILETIME = unsafe { std::mem::zeroed() };
    let ok_cur = unsafe {
        GetProcessTimes(
            cur_handle,
            &mut cur_create,
            &mut exit_time,
            &mut kernel_time,
            &mut user_time,
        )
    };
    if ok_cur == 0 {
        return true;
    }

    let parent_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, parent_pid) };
    if parent_handle == 0 {
        return false;
    }

    let mut parent_create: FILETIME = unsafe { std::mem::zeroed() };
    let ok_parent = unsafe {
        GetProcessTimes(
            parent_handle,
            &mut parent_create,
            &mut exit_time,
            &mut kernel_time,
            &mut user_time,
        )
    };
    unsafe { CloseHandle(parent_handle) };

    if ok_parent == 0 {
        return false;
    }

    filetime_to_u64(parent_create) < filetime_to_u64(cur_create)
}

#[cfg(not(windows))]
pub fn is_parent_start_time_earlier(_parent_pid: u32) -> bool {
    true
}

#[cfg(windows)]
pub fn parent_process_info() -> Option<(u32, String)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return None;
    }

    let current_pid = std::process::id();
    let mut entries = Vec::new();
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            entries.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
            if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(snapshot) };

    let parent_pid = entries
        .iter()
        .find(|(pid, _, _)| *pid == current_pid)
        .map(|(_, ppid, _)| *ppid)?;
    if !is_parent_start_time_earlier(parent_pid) {
        return None;
    }
    let parent_name = entries
        .iter()
        .find(|(pid, _, _)| *pid == parent_pid)
        .map(|(_, _, name)| name.clone())
        .unwrap_or_else(|| "unknown".to_string());

    Some((parent_pid, parent_name))
}

#[cfg(not(windows))]
pub fn parent_process_info() -> Option<(u32, String)> {
    None
}

pub fn parent_process_name() -> Option<String> {
    parent_process_info().map(|(_, name)| name)
}

#[cfg(windows)]
pub fn webview_process_counts(current_pid: u32, user_data_dir: &Path) -> (u32, u32) {
    use std::collections::HashSet;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return (0, 0);
    }

    let mut entries = Vec::new();
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            entries.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
            if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(snapshot) };

    // 1. Direct children
    let mut direct_child_pids = HashSet::new();
    for (pid, ppid, name) in &entries {
        if *ppid == current_pid && name.eq_ignore_ascii_case("msedgewebview2.exe") {
            direct_child_pids.insert(*pid);
        }
    }
    let direct_count = direct_child_pids.len() as u32;

    // 2. Descendant tree (children and grandchildren)
    let mut descendant_pids = direct_child_pids.clone();
    let mut changed = true;
    while changed {
        changed = false;
        for (pid, ppid, name) in &entries {
            if name.eq_ignore_ascii_case("msedgewebview2.exe")
                && descendant_pids.contains(ppid)
                && !descendant_pids.contains(pid)
            {
                descendant_pids.insert(*pid);
                changed = true;
            }
        }
    }

    // 3. Any other msedgewebview2.exe using our user data directory
    let user_data_str = user_data_dir.to_string_lossy().to_ascii_lowercase();
    for (pid, _, name) in &entries {
        if name.eq_ignore_ascii_case("msedgewebview2.exe") && !descendant_pids.contains(pid) {
            if let Some(cmd) = get_process_command_line(*pid) {
                if cmd.to_ascii_lowercase().contains(&user_data_str) {
                    descendant_pids.insert(*pid);
                }
            }
        }
    }

    (direct_count, descendant_pids.len() as u32)
}

#[cfg(not(windows))]
pub fn webview_process_counts(_current_pid: u32, _user_data_dir: &Path) -> (u32, u32) {
    (0, 0)
}

#[cfg(windows)]
pub fn count_webview_children(current_pid: u32) -> u32 {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return 0;
    }

    let mut count = 0u32;
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
        loop {
            if entry.th32ParentProcessID == current_pid {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if name.eq_ignore_ascii_case("msedgewebview2.exe") {
                    count += 1;
                }
            }
            if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(snapshot) };
    count
}

#[cfg(not(windows))]
pub fn count_webview_children(_current_pid: u32) -> u32 {
    0
}

#[cfg(windows)]
pub fn check_orphan_webview2(current_pid: u32, user_data_str: &str) -> (bool, u32) {
    use std::collections::HashSet;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return (false, 0);
    }

    let mut entries = Vec::new();
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            entries.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
            if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(snapshot) };

    let living_sokara_pids: HashSet<u32> = entries
        .iter()
        .filter(|(pid, _, name)| {
            *pid == current_pid || name.to_ascii_lowercase().contains("sokara")
        })
        .map(|(pid, _, _)| *pid)
        .collect();

    let mut orphan_count = 0u32;
    for (pid, ppid, name) in &entries {
        if name.eq_ignore_ascii_case("msedgewebview2.exe") && !living_sokara_pids.contains(ppid) {
            if let Some(cmd) = get_process_command_line(*pid) {
                if cmd.to_ascii_lowercase().contains(user_data_str) {
                    orphan_count += 1;
                }
            }
        }
    }

    (orphan_count > 0, orphan_count)
}

#[cfg(not(windows))]
pub fn check_orphan_webview2(_current_pid: u32, _user_data_str: &str) -> (bool, u32) {
    (false, 0)
}

#[cfg(windows)]
pub fn wait_for_orphan_webview2(user_data_dir: &Path, timeout: std::time::Duration) -> u64 {
    let start = std::time::Instant::now();
    let current_pid = std::process::id();
    let user_data_str = user_data_dir.to_string_lossy().to_ascii_lowercase();

    while start.elapsed() < timeout {
        let (orphan_found, _) = check_orphan_webview2(current_pid, &user_data_str);
        if !orphan_found {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    start.elapsed().as_millis() as u64
}

#[cfg(not(windows))]
pub fn wait_for_orphan_webview2(_user_data_dir: &Path, _timeout: std::time::Duration) -> u64 {
    0
}

#[cfg(windows)]
pub fn wait_for_webview_teardown(current_pid: u32, timeout: std::time::Duration) {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        let child_count = count_webview_children(current_pid);
        if child_count == 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(not(windows))]
pub fn wait_for_webview_teardown(_current_pid: u32, _timeout: std::time::Duration) {}

/// Collects complete process diagnostics complying with `ProcessInfo` in API Contract v10.
pub fn collect_process_info(window_visible: bool, started_minimized: bool) -> serde_json::Value {
    let pid = std::process::id();
    let exe_path = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let is_installed = crate::settings::is_running_installed();
    let (parent_pid, parent_name) = parent_process_info().unwrap_or((0, "unknown".to_string()));

    #[cfg(windows)]
    let aumid = match unsafe {
        windows::Win32::UI::Shell::GetCurrentProcessExplicitAppUserModelID()
    } {
        Ok(pwstr) if !pwstr.is_null() => {
            let s = unsafe { pwstr.to_string() }.unwrap_or_else(|_| "Sokara.AudioHub".to_string());
            unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.as_ptr() as *const _)) };
            s
        }
        _ => "Sokara.AudioHub".to_string(),
    };

    #[cfg(not(windows))]
    let aumid = "Sokara.AudioHub".to_string();

    let wv_dir = crate::settings::get_local_appdata_dir()
        .join("Sokara")
        .join("WebView2");
    let (child_count, total_count) = webview_process_counts(pid, &wv_dir);

    serde_json::json!({
        "pid": pid,
        "exePath": exe_path,
        "isInstalled": is_installed,
        "parentProcessName": parent_name,
        "parentPid": parent_pid,
        "aumid": aumid,
        "webviewChildCount": child_count,
        "webviewTotalCount": total_count,
        "windowVisible": window_visible,
        "startedMinimized": started_minimized,
    })
}

/// Applies per-window AppUserModelID and relaunch properties (B.3.4).
#[cfg(windows)]
pub fn set_window_app_properties(hwnd: isize) -> Result<(), String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{HWND, PROPERTYKEY};
    use windows::Win32::System::Com::CoTaskMemAlloc;
    use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PROPVARIANT};
    use windows::Win32::System::Variant::VT_LPWSTR;
    use windows::Win32::UI::Shell::PropertiesSystem::{
        IPropertyStore, SHGetPropertyStoreForWindow,
    };

    let store: IPropertyStore = unsafe {
        SHGetPropertyStoreForWindow(HWND(hwnd as *mut _))
            .map_err(|e| format!("SHGetPropertyStoreForWindow failed: {}", e))?
    };

    let installed_exe = crate::settings::get_installed_exe_path();
    let current_exe = std::env::current_exe().unwrap_or_else(|_| installed_exe.clone());
    let target_exe = if crate::settings::is_running_installed() {
        installed_exe
    } else {
        current_exe
    };

    let props: [(&str, u32); 4] = [
        ("Sokara.AudioHub", 5),                          // PKEY_AppUserModel_ID
        (&format!("\"{}\"", target_exe.display()), 2),   // PKEY_AppUserModel_RelaunchCommand
        ("Sokara Audio Hub", 4), // PKEY_AppUserModel_RelaunchDisplayNameResource
        (&format!("\"{}\",0", target_exe.display()), 3), // PKEY_AppUserModel_RelaunchIconResource
    ];

    for (val, pid) in props {
        let pkey = PROPERTYKEY {
            fmtid: windows::core::GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
            pid,
        };
        let wide: Vec<u16> = val.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes_needed = wide.len() * std::mem::size_of::<u16>();
        let ptr = unsafe { CoTaskMemAlloc(bytes_needed) as *mut u16 };
        if !ptr.is_null() {
            unsafe {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let mut pv = PROPVARIANT::default();
                (*pv.Anonymous.Anonymous).vt = VT_LPWSTR;
                (*pv.Anonymous.Anonymous).Anonymous.pwszVal = PWSTR(ptr);
                let _ = store.SetValue(&pkey, &pv);
                let _ = PropVariantClear(&mut pv);
            }
        }
    }

    unsafe {
        store
            .Commit()
            .map_err(|e| format!("Commit failed: {}", e))?;
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_window_app_properties(_hwnd: isize) -> Result<(), String> {
    Ok(())
}

/// Clears per-window AppUserModelID properties on teardown (B.3.4).
#[cfg(windows)]
pub fn clear_window_app_properties(hwnd: isize) -> Result<(), String> {
    use windows::Win32::Foundation::{HWND, PROPERTYKEY};
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Variant::VT_EMPTY;
    use windows::Win32::UI::Shell::PropertiesSystem::{
        IPropertyStore, SHGetPropertyStoreForWindow,
    };

    let store: IPropertyStore = unsafe {
        SHGetPropertyStoreForWindow(HWND(hwnd as *mut _))
            .map_err(|e| format!("SHGetPropertyStoreForWindow failed: {}", e))?
    };

    let pids = [5u32, 2, 4, 3];
    for pid in pids {
        let pkey = PROPERTYKEY {
            fmtid: windows::core::GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
            pid,
        };
        let mut pv = PROPVARIANT::default();
        unsafe {
            (*pv.Anonymous.Anonymous).vt = VT_EMPTY;
            let _ = store.SetValue(&pkey, &pv);
        }
    }

    unsafe {
        store
            .Commit()
            .map_err(|e| format!("Commit failed: {}", e))?;
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn clear_window_app_properties(_hwnd: isize) -> Result<(), String> {
    Ok(())
}

/// Trims inactive physical memory pages from the process working set,
/// reducing Task Manager memory footprint to baseline.
pub fn trim_process_working_set() {
    #[cfg(windows)]
    unsafe {
        let process = windows_sys::Win32::System::Threading::GetCurrentProcess();
        windows_sys::Win32::System::ProcessStatus::EmptyWorkingSet(process);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn test_process_command_line_buffer_growth() {
        let padding = "A".repeat(5500);
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let mut child = std::process::Command::new("powershell.exe")
            .arg("-NoProfile")
            .arg("-Command")
            .arg(format!("Start-Sleep -Seconds 5 # {}", padding))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("failed to spawn child process for test");

        let pid = child.id();
        let cmd = get_process_command_line(pid);
        let _ = child.kill();
        let _ = child.wait();

        assert!(cmd.is_some(), "Expected command line to be retrieved");
        let cmd_str = cmd.unwrap();
        assert!(
            cmd_str.len() > 5000,
            "Expected command line > 5000 chars, got {}",
            cmd_str.len()
        );
        assert!(
            cmd_str.contains(&padding),
            "Expected command line to contain padding"
        );
    }
}
