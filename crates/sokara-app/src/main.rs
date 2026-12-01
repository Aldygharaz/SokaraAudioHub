#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! Sokara Audio Hub — Native Windows Desktop Application
//!
//! Ultra-lightweight real-time AI noise suppression desktop studio for Windows.
//! 100% Native Rust GUI powered by `eframe` and `egui` (glow OpenGL hardware acceleration).
//! Zero WebView2 runtime, zero child processes, single-process Task Manager EXE footprint (Option B).

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use global_hotkey::GlobalHotKeyManager;

pub mod control;
pub mod event_sender;
mod ipc;
pub mod native_audio_player;
pub mod native_ui;
pub mod process_info;
mod settings;
pub mod voice_test;

use control::ControlHandle;
pub use event_sender::AppEventSender;
use native_ui::SokaraNativeApp;
use settings::{get_local_appdata_dir, AppSettings};
use voice_test::VoiceTestStore;

/// Shared window title constant across single-instance check and window builder.
pub const WINDOW_TITLE: &str = "Sokara Audio Hub";

pub static SINGLE_INSTANCE: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static MAIN_THREAD_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn release_single_instance_mutex() {
    #[cfg(windows)]
    {
        let main_id = MAIN_THREAD_ID.load(std::sync::atomic::Ordering::SeqCst);
        if main_id != 0 {
            let cur_id =
                unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() } as usize;
            debug_assert_eq!(
                cur_id, main_id,
                "release_single_instance_mutex must only be called from the main thread"
            );
        }
        let handle = SINGLE_INSTANCE.swap(0, std::sync::atomic::Ordering::SeqCst);
        if handle != 0 {
            unsafe {
                windows_sys::Win32::System::Threading::ReleaseMutex(handle as _);
                windows_sys::Win32::Foundation::CloseHandle(handle as _);
            }
        }
    }
}

#[derive(Debug)]
pub enum UserEvent {
    Telemetry(String),
    StateEvent(String),
    Devices(String),
    IpcResponse(String, String),
    VoiceTestEvent(String),
    SoundReportEvent(String),
    MonitorEvent(String),
    Tray(tray_icon::TrayIconEvent),
    Menu(tray_icon::menu::MenuEvent),
    GlobalHotkey(global_hotkey::GlobalHotKeyEvent),
    ShowWindow,
    SetUiVisible(bool),
    SyncTrayParams {
        mute: bool,
        bypass: bool,
        tooltip: Option<String>,
    },
    RelaunchInstalled(std::path::PathBuf),
    UpdateHotkey(Box<AppSettings>),
    SetWebviewMemoryTarget(bool),
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn init_logging_and_panic_hook() {
    let log_dir = get_local_appdata_dir().join("Sokara").join("logs");
    let _ = fs::create_dir_all(&log_dir);
    let log_file_path = log_dir.join("sokara.log");

    // Panic hook writes to disk non-blocking
    std::panic::set_hook(Box::new(move |panic_info| {
        let msg = format!("[PANIC] {}\n", panic_info);
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_file_path)
        {
            let _ = f.write_all(msg.as_bytes());
        }
    }));
}

fn main() {
    #[cfg(all(windows, not(debug_assertions)))]
    if !std::env::args().any(|a| a == "--no-detach" || a == "--minimized")
        && !settings::is_dev_build()
    {
        if let Some(parent) = process_info::parent_process_name() {
            if process_info::is_host_terminal_or_ide(&parent) {
                if let Ok(exe) = std::env::current_exe() {
                    let _ = std::process::Command::new("explorer.exe").arg(&exe).spawn();
                    return;
                }
            }
        }
    }

    #[cfg(windows)]
    MAIN_THREAD_ID.store(
        unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() } as usize,
        std::sync::atomic::Ordering::SeqCst,
    );

    init_logging_and_panic_hook();

    // AppUserModelID explicit registration for stable Windows taskbar grouping & pinning
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(
            to_wide_null("Sokara.AudioHub").as_ptr(),
        );
    }

    // Handle CLI arguments
    let start_minimized = std::env::args().any(|a| a == "--minimized");

    // Selftest panic CLI argument
    if std::env::args().any(|a| a == "--selftest-panic") {
        println!("[selftest-panic] Testing panic unwinding and non-blocking hook...");
        let mut caught = 0;
        for i in 1..=4 {
            let res = std::panic::catch_unwind(|| {
                panic!("Selftest injected panic {}", i);
            });
            if res.is_err() {
                caught += 1;
            }
        }
        println!(
            "[selftest-panic] Caught {}/4 panics cleanly. Exiting with 0.",
            caught
        );
        if caught == 4 {
            std::process::exit(0);
        } else {
            std::process::exit(1);
        }
    }

    // Handle --uninstall CLI argument
    if std::env::args().any(|a| a == "--uninstall") {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::*;
            let title = to_wide_null("Uninstall Sokara Audio Hub");
            let prompt = to_wide_null(
                "Are you sure you want to uninstall Sokara Audio Hub and remove its shortcuts and autostart registration?",
            );
            let confirm = MessageBoxW(
                0,
                prompt.as_ptr(),
                title.as_ptr(),
                MB_YESNO | MB_ICONQUESTION,
            );
            if confirm == IDYES {
                settings::sync_autostart_registry(false);
                settings::unregister_uninstall_entry();
                settings::remove_start_menu_shortcut();

                let delete_data_title = to_wide_null("Delete User Data");
                let delete_data_prompt = to_wide_null(
                    "Also delete user settings, logs, and recordings from your user profile?",
                );
                let confirm_data = MessageBoxW(
                    0,
                    delete_data_prompt.as_ptr(),
                    delete_data_title.as_ptr(),
                    MB_YESNO | MB_ICONQUESTION,
                );
                if confirm_data == IDYES {
                    let roaming = settings::get_appdata_dir().join("Sokara");
                    let _ = fs::remove_dir_all(&roaming);
                    let local = get_local_appdata_dir().join("Sokara");
                    let _ = fs::remove_dir_all(&local);
                }

                let done_title = to_wide_null("Sokara Audio Hub Uninstalled");
                let done_msg = to_wide_null(
                    "Sokara Audio Hub has been successfully uninstalled from this PC.",
                );
                MessageBoxW(
                    0,
                    done_msg.as_ptr(),
                    done_title.as_ptr(),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
        }
        std::process::exit(0);
    }

    // 1. Single Instance Protection via Named Mutex & Shared Memory HWND
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::*;
        use windows_sys::Win32::System::Memory::*;
        use windows_sys::Win32::System::Threading::*;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;

        const SYNCHRONIZE: u32 = 0x0010_0000;

        let mutex_name = to_wide_null("Local\\SokaraAudioHub");
        let mutex = CreateMutexW(core::ptr::null(), 1, mutex_name.as_ptr());
        if mutex != 0 {
            SINGLE_INSTANCE.store(mutex as isize, Ordering::SeqCst);
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let relaunch_ev_name = to_wide_null("Local\\SokaraAudioHub.Relaunching");
            let relaunch_ev = OpenEventW(SYNCHRONIZE, 0, relaunch_ev_name.as_ptr());
            let should_wait = relaunch_ev != 0;
            if relaunch_ev != 0 {
                CloseHandle(relaunch_ev);
            }

            let wait_res = if should_wait {
                WaitForSingleObject(mutex, 3000)
            } else {
                WAIT_TIMEOUT
            };
            if wait_res != WAIT_OBJECT_0 && wait_res != WAIT_ABANDONED {
                // v0.17: preferred path - signal the running instance; it restores itself via
                // UserEvent::ShowWindow (resets its tray flag, resumes the visualizer).
                // A foreign ShowWindow(SW_RESTORE) bypasses egui's state.
                const EVENT_MODIFY_STATE: u32 = 0x0002;
                let show_ev_name = to_wide_null("Local\\SokaraAudioHub.Show");
                let show_ev = OpenEventW(EVENT_MODIFY_STATE, 0, show_ev_name.as_ptr());
                if show_ev != 0 {
                    SetEvent(show_ev);
                    CloseHandle(show_ev);
                    release_single_instance_mutex();
                    return;
                }
                // fallback for an older running version without the event:
                let map_name = to_wide_null("Local\\SokaraAudioHub.hwnd");
                let mapping = OpenFileMappingW(FILE_MAP_READ, 0, map_name.as_ptr());
                let mut restored = false;
                let show_msg_name = to_wide_null("Sokara.AudioHub.Show");
                let show_msg = RegisterWindowMessageW(show_msg_name.as_ptr());

                if mapping != 0 {
                    let view =
                        MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, std::mem::size_of::<isize>());
                    if !view.Value.is_null() {
                        let target_hwnd = *(view.Value as *const isize);
                        if target_hwnd != 0 && IsWindow(target_hwnd as HWND) != 0 {
                            if show_msg != 0 {
                                PostMessageW(target_hwnd as HWND, show_msg, 0, 0);
                            }
                            ShowWindow(target_hwnd as HWND, SW_RESTORE);
                            SetForegroundWindow(target_hwnd as HWND);
                            restored = true;
                        }
                        UnmapViewOfFile(view);
                    }
                    CloseHandle(mapping);
                }
                if !restored {
                    let window_title_w = to_wide_null(WINDOW_TITLE);
                    let hwnd = FindWindowW(core::ptr::null(), window_title_w.as_ptr());
                    if hwnd != 0 {
                        if show_msg != 0 {
                            PostMessageW(hwnd, show_msg, 0, 0);
                        }
                        ShowWindow(hwnd, SW_RESTORE);
                        SetForegroundWindow(hwnd);
                    }
                }
                release_single_instance_mutex();
                return;
            }
        }
    }

    // 2. Initialize Settings
    let saved_settings = AppSettings::load();
    let init_width = saved_settings.window_width.clamp(1000.0, 2560.0);
    let init_height = saved_settings.window_height.clamp(680.0, 1600.0);

    // 3. Create Event Dispatcher Channel
    let (event_tx, event_rx) = std::sync::mpsc::channel();
    let event_sender = AppEventSender::new(event_tx);

    // 4. Spawn Dedicated Audio Control Thread
    let ui_visible = Arc::new(AtomicBool::new(!start_minimized));
    let vt_store = VoiceTestStore::new();
    let (control_handle, control_worker) = ControlHandle::new(
        event_sender.clone(),
        saved_settings.clone(),
        vt_store.clone(),
        Arc::clone(&ui_visible),
        start_minimized,
    );
    control_handle.set_worker(control_worker); // v0.17: Quit waits for the final settings flush

    // v0.17: "show yourself" event for a second launch (desktop shortcut while in tray)
    #[cfg(windows)]
    {
        let name = to_wide_null("Local\\SokaraAudioHub.Show");
        let ev = unsafe {
            windows_sys::Win32::System::Threading::CreateEventW(
                core::ptr::null(),
                0,
                0,
                name.as_ptr(),
            )
        };
        if ev != 0 {
            let proxy = event_sender.clone();
            let _ = std::thread::Builder::new()
                .name("sokara-show-listener".into())
                .spawn(move || {
                    sokara_audio::set_background_thread();
                    loop {
                        let r = unsafe {
                            windows_sys::Win32::System::Threading::WaitForSingleObject(ev, u32::MAX)
                        };
                        if r != 0 {
                            break; // WAIT_OBJECT_0 == 0
                        }
                        if proxy.send_event(UserEvent::ShowWindow).is_err() {
                            break;
                        }
                    }
                });
        }
    }

    // 5. Initialize System Tray Icon
    let tray_handles = {
        use tray_icon::{
            menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem},
            TrayIconBuilder,
        };

        let tray_menu = Menu::new();
        let item_open = MenuItem::new("Open Sokara Audio Hub", true, None);
        let item_mute = CheckMenuItem::new("Mute", true, saved_settings.mute, None);
        let item_orig = CheckMenuItem::new("Original", true, saved_settings.bypass, None);
        let item_sep = PredefinedMenuItem::separator();
        let item_quit = MenuItem::new("Quit", true, None);

        let _ =
            tray_menu.append_items(&[&item_open, &item_mute, &item_orig, &item_sep, &item_quit]);

        let mut builder = TrayIconBuilder::new()
            .with_menu(Box::new(tray_menu))
            // v0.17: left click = open window, right click = menu (default showed BOTH)
            .with_menu_on_left_click(false)
            .with_tooltip("Sokara Audio Hub");

        #[cfg(windows)]
        {
            if let Ok(tray_ico) = tray_icon::Icon::from_resource(1, None) {
                builder = builder.with_icon(tray_ico);
            }
        }

        let tray = builder.build().ok();
        native_ui::TrayHandles {
            tray,
            id_open: item_open.id().clone(),
            id_mute: item_mute.id().clone(),
            id_orig: item_orig.id().clone(),
            id_quit: item_quit.id().clone(),
            item_mute,
            item_orig,
        }
    };
    let mut tray_slot = Some(tray_handles);

    let proxy_tray = event_sender.clone();
    tray_icon::TrayIconEvent::set_event_handler(Some(move |event| {
        let _ = proxy_tray.send_event(UserEvent::Tray(event));
    }));

    let proxy_menu = event_sender.clone();
    tray_icon::menu::MenuEvent::set_event_handler(Some(move |event| {
        let _ = proxy_menu.send_event(UserEvent::Menu(event));
    }));

    // 6. Global Mute Hotkey
    let (hotkey_manager, current_hotkey) = {
        let mgr = GlobalHotKeyManager::new().ok();
        let mut cur = None;
        if saved_settings.hotkey_mute.enabled {
            if let Ok(hk) = saved_settings
                .hotkey_mute
                .combo
                .parse::<global_hotkey::hotkey::HotKey>()
            {
                if let Some(ref m) = mgr {
                    if m.register(hk).is_ok() {
                        cur = Some(hk);
                    }
                }
            }
        }
        (mgr, cur)
    };
    let mut hotkey_slot = hotkey_manager.map(|mgr| (mgr, current_hotkey));

    let proxy_hotkey = event_sender.clone();
    global_hotkey::GlobalHotKeyEvent::set_event_handler(Some(move |event| {
        let _ = proxy_hotkey.send_event(UserEvent::GlobalHotkey(event));
    }));

    // 7. Background registration of Start Menu shortcut and Windows Uninstall entry
    std::thread::spawn(|| {
        sokara_audio::set_background_thread();
        let _ = settings::ensure_start_menu_shortcut();
        settings::register_uninstall_entry();
    });

    // 8. Configure eframe NativeOptions
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(WINDOW_TITLE)
        .with_inner_size([init_width as f32, init_height as f32])
        .with_min_inner_size([1000.0, 680.0])
        .with_active(!start_minimized)
        .with_visible(!start_minimized);

    if let Ok(icon) =
        eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/png/sokara-64.png"))
    {
        viewport = viewport.with_icon(icon);
    }

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let control_for_run = control_handle.clone();
    let settings_for_run = saved_settings.clone();

    // 9. Launch Native Pure Standalone Desktop App (Single Process)
    let _ = eframe::run_native(
        WINDOW_TITLE,
        native_options,
        Box::new(move |cc| {
            event_sender.set_context(cc.egui_ctx.clone());

            // Save HWND for single instance restore
            #[cfg(windows)]
            unsafe {
                let window_title_w = to_wide_null(WINDOW_TITLE);
                let hwnd = windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW(
                    core::ptr::null(),
                    window_title_w.as_ptr(),
                );
                if hwnd != 0 {
                    let _ = process_info::set_window_app_properties(hwnd as isize);
                    let map_name = to_wide_null("Local\\SokaraAudioHub.hwnd");
                    let mapping = windows_sys::Win32::System::Memory::CreateFileMappingW(
                        windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE,
                        core::ptr::null(),
                        windows_sys::Win32::System::Memory::PAGE_READWRITE,
                        0,
                        std::mem::size_of::<isize>() as u32,
                        map_name.as_ptr(),
                    );
                    if mapping != 0 {
                        let view = windows_sys::Win32::System::Memory::MapViewOfFile(
                            mapping,
                            windows_sys::Win32::System::Memory::FILE_MAP_WRITE,
                            0,
                            0,
                            std::mem::size_of::<isize>(),
                        );
                        if !view.Value.is_null() {
                            *(view.Value as *mut isize) = hwnd as isize;
                            windows_sys::Win32::System::Memory::UnmapViewOfFile(view);
                        }
                    }
                    if start_minimized {
                        windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                            hwnd as _,
                            windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE,
                        );
                    }
                }
            }

            Ok(Box::new(SokaraNativeApp::new(
                cc,
                control_for_run,
                event_rx,
                settings_for_run,
                vt_store,
                tray_slot.take(),
                hotkey_slot.take(),
            )))
        }),
    );

    // 10. Clean exit
    control_handle.shutdown();
    release_single_instance_mutex();
}
