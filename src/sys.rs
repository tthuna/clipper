use crate::Event;
use anyhow::{Result, ensure};
use global_hotkey::{hotkey::HotKey, *};
use std::{
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem},
    *,
};
use windows::{
    Win32::{
        Foundation::*,
        System::{Registry::*, SystemInformation::GetLocalTime, Threading::GetCurrentThreadId},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, w},
};
pub fn timestamp_name() -> String {
    let t = unsafe { GetLocalTime() };
    format!(
        "Clip_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}
pub fn folder() -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Videos/Clipper")
}
pub fn unique(name: &str) -> PathBuf {
    let dir = folder();
    let mut p = dir.join(format!("{name}.mp4"));
    for n in 2.. {
        if !p.exists() {
            break;
        }
        p = dir.join(format!("{name}_{n}.mp4"))
    }
    p
}
pub fn copy_file(path: &Path) -> Result<()> {
    use clipboard_win::{Clipboard, raw};
    let _clip = Clipboard::new_attempts(10).map_err(|e| anyhow::anyhow!("{e}"))?;
    raw::empty()
        .and_then(|_| raw::set_file_list(&[path.to_string_lossy()]))
        .map_err(|e| anyhow::anyhow!("{e}"))
}
pub fn recycle(path: &Path) -> Result<()> {
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT).0 as u16,
        ..Default::default()
    };
    let rc = unsafe { SHFileOperationW(&mut op) };
    ensure!(
        rc == 0 && !op.fAnyOperationsAborted.as_bool(),
        "Recycle failed ({rc})"
    );
    Ok(())
}
pub fn set_autostart(on: bool) -> Result<()> {
    unsafe {
        let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        if on {
            let value: Vec<u16> =
                format!("\"{}\" --background", std::env::current_exe()?.display())
                    .encode_utf16()
                    .chain([0])
                    .collect();
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key,
                w!("Clipper"),
                REG_SZ.0,
                Some(value.as_ptr().cast()),
                value.len() as u32 * 2,
            )
            .ok()?;
        } else {
            let code = RegDeleteKeyValueW(HKEY_CURRENT_USER, key, w!("Clipper"));
            if code != ERROR_FILE_NOT_FOUND {
                code.ok()?;
            }
        }
        Ok(())
    }
}
pub fn wake(id: u32, quit: bool) -> Result<()> {
    unsafe {
        PostThreadMessageW(
            id,
            if quit { WM_QUIT } else { WM_APP },
            WPARAM(0),
            LPARAM(0),
        )?;
    }
    Ok(())
}
pub fn tray(
    initial: String,
    changes: Receiver<String>,
    events: futures::channel::mpsc::UnboundedSender<Event>,
) -> Result<()> {
    let _com = crate::media::com_init()?;
    let open = MenuItem::new("Open", true, None);
    let quit = MenuItem::new("Quit", true, None);
    let mut pixels = Vec::new();
    for y in 0..32 {
        for x in 0..32 {
            let r = (2 * x - 31) * (2 * x - 31) + (2 * y - 31) * (2 * y - 31);
            pixels.extend([247, 58, 71, if r <= 625 { 255 } else { 0 }]);
        }
    }
    let _icon = TrayIconBuilder::new()
        .with_tooltip("Clipper")
        .with_icon(Icon::from_rgba(pixels, 32, 32)?)
        .with_menu_on_left_click(false)
        .with_menu(Box::new(Menu::with_items(&[&open, &quit])?))
        .build()?;
    let manager = GlobalHotKeyManager::new()?;
    let mut current = None;
    let mut register = |text: String| {
        let result = (|| -> Result<()> {
            let key: HotKey = text.parse()?;
            if current == Some(key) {
                return Ok(());
            }
            manager.register(key)?;
            if let Some(old) = current.replace(key) {
                let _ = manager.unregister(old);
            }
            Ok(())
        })();
        let _ = events.unbounded_send(match result {
            Ok(()) => Event::Registered(text),
            Err(e) => Event::Error(e.to_string()),
        });
    };
    register(initial);
    let _ = events.unbounded_send(Event::Thread(unsafe { GetCurrentThreadId() }));
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if msg.hwnd.0.is_null() && msg.message == WM_APP {
            for text in changes.try_iter() {
                register(text)
            }
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        for e in TrayIconEvent::receiver().try_iter() {
            if matches!(
                e,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                let _ = events.unbounded_send(Event::Open);
            }
        }
        for e in MenuEvent::receiver().try_iter() {
            if e.id() == quit.id() {
                let _ = events.unbounded_send(Event::Quit);
                return Ok(());
            }
            if e.id() == open.id() {
                let _ = events.unbounded_send(Event::Open);
            }
        }
        for e in GlobalHotKeyEvent::receiver().try_iter() {
            if e.state == HotKeyState::Pressed {
                let _ = events.unbounded_send(Event::Save);
            }
        }
    }
    Ok(())
}
