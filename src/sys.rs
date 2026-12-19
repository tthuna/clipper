use crate::Event;
use anyhow::{Result, ensure};
use global_hotkey::{hotkey::HotKey, *};
use std::{
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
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
        System::{
            Registry::*,
            SystemInformation::GetLocalTime,
            Threading::{CreateEventW, GetCurrentThreadId, INFINITE, SetEvent, WaitForSingleObject},
        },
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
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Videos").join("Clipper")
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
/// Claims the single instance of this Windows session. None: Clipper already
/// runs; with `open`, its library window is brought up.
pub fn claim(open: bool) -> Option<OwnedHandle> {
    unsafe {
        // Access denied means that an elevated instance owns the event.
        let event = CreateEventW(None, false, false, w!("Local\\Clipper.Desktop")).ok()?;
        let taken = GetLastError() == ERROR_ALREADY_EXISTS;
        if taken && open {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = SetEvent(event);
        }
        let event = OwnedHandle::from_raw_handle(event.0);
        (!taken).then_some(event)
    }
}
/// Calls `open` each time another launch finds this instance.
pub fn on_relaunch(event: OwnedHandle, open: impl Fn()) {
    while unsafe { WaitForSingleObject(HANDLE(event.as_raw_handle()), INFINITE) } == WAIT_OBJECT_0 {
        open()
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
    let _icon = TrayIconBuilder::new()
        .with_tooltip("Clipper")
        .with_icon(Icon::from_resource(1, None)?)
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
/// Short two-note chime, synthesized once and played asynchronously.
pub fn chime() {
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    static WAV: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let wav = WAV.get_or_init(|| {
        const RATE: u32 = 44_100;
        let notes = [(1318.5f32, 0.0f32), (1760.0, 0.09)];
        let n = (RATE as f32 * 0.4) as usize;
        let pcm: Vec<i16> = (0..n)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let s: f32 = notes
                    .iter()
                    .filter(|(_, start)| t >= *start)
                    .map(|(f, start)| {
                        let u = t - start;
                        (u * f * std::f32::consts::TAU).sin() * (-u * 11.).exp() * (u * 600.).min(1.)
                    })
                    .sum();
                (s * 0.3 * i16::MAX as f32) as i16
            })
            .collect();
        let data = (pcm.len() * 2) as u32;
        let mut w = Vec::with_capacity(44 + data as usize);
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36 + data).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&[1, 0, 1, 0]);
        w.extend_from_slice(&RATE.to_le_bytes());
        w.extend_from_slice(&(RATE * 2).to_le_bytes());
        w.extend_from_slice(&[2, 0, 16, 0]);
        w.extend_from_slice(b"data");
        w.extend_from_slice(&data.to_le_bytes());
        pcm.iter().for_each(|s| w.extend_from_slice(&s.to_le_bytes()));
        w
    });
    unsafe {
        let _ = PlaySoundW(PCWSTR(wav.as_ptr() as _), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}
