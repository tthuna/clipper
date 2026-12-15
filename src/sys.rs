//! Windows integration: tray icon + global hotkey thread, clipboard, recycle bin, autostart.

use futures::channel::mpsc::UnboundedSender;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

#[derive(Debug)]
pub enum Event {
    SaveClip,
    OpenWindow,
    Quit,
}

/// Handle to the thread that owns the tray icon and the global hotkey (both need its message loop).
pub struct Tray {
    thread_id: u32,
    request: Arc<Mutex<(String, Option<mpsc::Sender<bool>>)>>,
}

fn icon() -> Icon {
    // Red record dot, drawn in code to ship no asset.
    let n = 32u32;
    let mut rgba = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 - 15.5, y as f32 - 15.5);
            let inside = dx * dx + dy * dy <= 13.0 * 13.0;
            rgba.extend_from_slice(if inside { &[230, 40, 50, 255] } else { &[0, 0, 0, 0] });
        }
    }
    Icon::from_rgba(rgba, n, n).expect("valid icon")
}

pub fn spawn_tray(hotkey: String, tx: UnboundedSender<Event>) -> Tray {
    let request = Arc::new(Mutex::new((hotkey, None::<mpsc::Sender<bool>>)));
    let (id_tx, id_rx) = mpsc::channel();
    let req = request.clone();
    std::thread::spawn(move || {
        let manager = GlobalHotKeyManager::new().expect("hotkey manager");
        let mut current = HotKey::from_str(&req.lock().unwrap().0).ok();
        if let Some(h) = current {
            if let Err(e) = manager.register(h) {
                eprintln!("hotkey: {e}");
            }
        }

        let open = MenuItem::new("Ouvrir Clipper", true, None);
        let quit = MenuItem::new("Quitter", true, None);
        let menu = Menu::new();
        let _ = menu.append_items(&[&open, &quit]);
        let _tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("Clipper")
            .with_icon(icon())
            .build()
            .expect("tray icon");

        let t = tx.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            if e.state == HotKeyState::Pressed {
                let _ = t.unbounded_send(Event::SaveClip);
            }
        }));
        let t = tx.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                let _ = t.unbounded_send(Event::OpenWindow);
            }
        }));
        let (open_id, quit_id) = (open.id().clone(), quit.id().clone());
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let ev = if e.id == open_id {
                Event::OpenWindow
            } else if e.id == quit_id {
                Event::Quit
            } else {
                return;
            };
            let _ = tx.unbounded_send(ev);
        })));

        let _ = id_tx.send(unsafe { GetCurrentThreadId() });
        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
            if msg.hwnd.is_invalid() && msg.message == WM_APP {
                let mut r = req.lock().unwrap();
                let ok = match HotKey::from_str(&r.0) {
                    Ok(new) => {
                        if let Some(old) = current {
                            let _ = manager.unregister(old);
                        }
                        if manager.register(new).is_ok() {
                            current = Some(new);
                            true
                        } else {
                            // Taken by another app: keep the old one.
                            if let Some(old) = current {
                                let _ = manager.register(old);
                            }
                            false
                        }
                    }
                    Err(_) => false,
                };
                if let Some(reply) = r.1.take() {
                    let _ = reply.send(ok);
                }
                continue;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
    Tray { thread_id: id_rx.recv().expect("tray thread"), request }
}

impl Tray {
    /// Re-registers the global hotkey. Returns false if it is invalid or taken.
    pub fn set_hotkey(&self, hotkey: &str) -> bool {
        let (reply, rx) = mpsc::channel();
        *self.request.lock().unwrap() = (hotkey.to_string(), Some(reply));
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_APP, WPARAM(0), LPARAM(0));
        }
        rx.recv_timeout(Duration::from_secs(2)).unwrap_or(false)
    }
}

/// Puts the file on the clipboard as a file (CF_HDROP): Ctrl+V in Discord or Explorer pastes the video.
pub fn copy_file(path: &Path) -> bool {
    let Ok(_clip) = clipboard_win::Clipboard::new_attempts(10) else { return false };
    clipboard_win::raw::set_file_list_with(&[path.to_string_lossy()], clipboard_win::options::DoClear).is_ok()
}

pub fn recycle(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
    from.extend([0, 0]); // double-null-terminated list
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    unsafe { SHFileOperationW(&mut op) == 0 }
}

pub fn set_autostart(enabled: bool) {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            None,
            KEY_SET_VALUE,
            &mut key,
        )
        .is_err()
        {
            return;
        }
        if enabled {
            let exe = std::env::current_exe().unwrap_or_default();
            let value = HSTRING::from(format!("\"{}\" --background", exe.display()));
            let bytes = std::slice::from_raw_parts(value.as_ptr() as *const u8, (value.len() + 1) * 2);
            let _ = RegSetValueExW(key, w!("Clipper"), None, REG_SZ, Some(bytes));
        } else {
            let _ = RegDeleteValueW(key, w!("Clipper"));
        }
        let _ = RegCloseKey(key);
    }
}

/// "Clip_2026-12-15_14-03-22" in local time.
pub fn timestamp_name(prefix: &str) -> String {
    let t = unsafe { GetLocalTime() };
    format!(
        "{prefix}_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}
