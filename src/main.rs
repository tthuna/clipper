#![windows_subsystem = "windows"]
mod audio;
mod encoder;
mod media;
mod pcm;
mod player;
mod recorder;
mod scrub;
mod sys;
mod ui;
use anyhow::Result;
use futures::StreamExt;
use gpui::{
    App, Bounds, Global, QuitMode, SystemNotification, WindowBounds, WindowHandle, WindowOptions,
    prelude::*, px, size,
};
use recorder::Request;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::PathBuf,
    sync::mpsc::{Sender, channel},
    thread,
};
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Config {
    buffer_secs: u32,
    bitrate: u32,
    hotkey: String,
    autostart: bool,
    /// Endpoint id of the recorded output. Empty: Windows default. "off": none.
    output_device: String,
    /// Endpoint id of the recorded microphone. Empty: Windows default. "off": none.
    input_device: String,
    /// Name of a color in `ui::design::ACCENTS`.
    accent: String,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            buffer_secs: 30,
            bitrate: 8,
            hotkey: "Alt+C".into(),
            autostart: false,
            output_device: String::new(),
            input_device: String::new(),
            accent: "Lime".into(),
        }
    }
}
impl Config {
    fn path() -> PathBuf {
        PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Clipper/config.toml")
    }
    fn load() -> Self {
        let mut c: Self = fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default();
        c.buffer_secs = c.buffer_secs.clamp(5, 300);
        c.bitrate = c.bitrate.clamp(1, 50);
        c
    }
    fn store(&self) -> Result<()> {
        let p = Self::path();
        fs::create_dir_all(p.parent().unwrap())?;
        fs::write(p, toml::to_string(self)?)?;
        Ok(())
    }
}
enum Event {
    Open,
    Save,
    Quit,
    Thread(u32),
    Registered(String),
    Active,
    Failed(String),
    Error(String),
}
struct AppState {
    cfg: Config,
    active: bool,
    thread: u32,
    hotkeys: Sender<String>,
    rec: Sender<Request>,
    window: Option<WindowHandle<ui::Library>>,
    opening: bool,
    saving: bool,
}
impl Global for AppState {}
/// Appends a line to %APPDATA%\Clipper\clipper.log, so messages survive even
/// when Windows does not show the notification.
fn log(message: &str) {
    use std::io::Write;
    let path = Config::path().with_file_name("clipper.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() > 1_000_000) {
        let _ = fs::remove_file(&path);
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} {message}", sys::timestamp_name());
    }
}
fn notify(cx: &App, body: impl Into<String>) {
    let body = body.into();
    log(&body);
    cx.show_system_notification(SystemNotification {
        tag: "clip".into(),
        title: "Clipper".into(),
        body: body.into(),
        actions: vec![],
    });
}
fn open_window(cx: &mut App) {
    let state = cx.global::<AppState>();
    if state.opening {
        return;
    }
    if let Some(w) = state.window
        && w.update(cx, |_, w, _| w.activate_window()).is_ok()
    {
        return;
    }
    cx.global_mut::<AppState>().opening = true;
    let bounds = Bounds::centered(None, size(px(1030.), px(780.)), cx);
    let task = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Clipper".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            window_min_size: Some(size(px(660.), px(480.))),
            ..Default::default()
        },
        |w, cx| cx.new(|cx| ui::Library::new(w, cx)),
    );
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let s = cx.global_mut::<AppState>();
            s.opening = false;
            match result {
                Ok(w) => s.window = Some(w),
                Err(e) => notify(cx, e.to_string()),
            }
        });
    })
    .detach();
}
fn save(cx: &mut App) {
    let state = cx.global_mut::<AppState>();
    if state.saving {
        return;
    }
    state.saving = true;
    let rec = state.rec.clone();
    let task = cx.background_spawn(async move {
        let _com = media::com_init()?;
        let path = sys::unique(&sys::timestamp_name());
        recorder::save(&rec, path.clone())?;
        Ok::<_, anyhow::Error>(sys::copy_file(&path))
    });
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let s = cx.global_mut::<AppState>();
            s.saving = false;
            if let Some(w) = s.window {
                let _ = w.update(cx, |v, _, cx| v.refresh(cx));
            }
            if matches!(result, Ok(_)) {
                sys::chime();
            }
            notify(
                cx,
                match result {
                    Ok(Ok(())) => "Clip saved and copied".to_string(),
                    Ok(Err(e)) => format!("Clip saved • {e}"),
                    Err(e) => e.to_string(),
                },
            );
        });
    })
    .detach();
}
fn main() {
    let background = std::env::args().any(|a| a == "--background");
    // A second instance would capture and encode everything twice.
    let Some(relaunch) = sys::claim(!background) else {
        return;
    };
    gpui_platform::application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            cx.set_app_identity("Clipper.Desktop", "Clipper");
            let _ = fs::create_dir_all(sys::folder());
            let cfg = Config::load();
            let (events, mut rx) = futures::channel::mpsc::unbounded();
            let (rec, requests) = channel();
            let (hotkeys, changes) = channel();
            cx.set_global(AppState {
                cfg: cfg.clone(),
                active: false,
                thread: 0,
                rec,
                hotkeys,
                window: None,
                opening: false,
                saving: false,
            });
            let tx = events.clone();
            let initial = cfg.hotkey.clone();
            thread::spawn(move || {
                if let Err(e) = sys::tray(initial, changes, tx.clone()) {
                    let _ = tx.unbounded_send(Event::Error(e.to_string()));
                    let _ = tx.unbounded_send(Event::Open);
                }
            });
            let tx = events.clone();
            thread::spawn(move || {
                sys::on_relaunch(relaunch, || {
                    let _ = tx.unbounded_send(Event::Open);
                })
            });
            // The executable may have moved since the Run entry was written.
            // Debug builds must not take over the entry of the installed one.
            if cfg.autostart
                && !cfg!(debug_assertions)
                && let Err(e) = sys::set_autostart(true)
            {
                notify(cx, e.to_string())
            }
            use windows::Win32::Media::MediaFoundation::*;
            match unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
                Ok(()) => {
                    thread::spawn(move || {
                        recorder::run(requests, cfg, |status| {
                            let _ = events.unbounded_send(match status {
                                Ok(()) => Event::Active,
                                Err(e) => Event::Failed(e.to_string()),
                            });
                        })
                    });
                }
                Err(e) => notify(cx, e.to_string()),
            }
            if !background {
                open_window(cx)
            }
            cx.spawn(async move |cx| {
                while let Some(event) = rx.next().await {
                    cx.update(|cx| {
                        match event {
                            Event::Quit => {
                                let s = cx.global::<AppState>();
                                let _ = s.rec.send(Request::Stop);
                                let _ = sys::wake(s.thread, true);
                                cx.quit();
                            }
                            Event::Open => open_window(cx),
                            Event::Save => save(cx),
                            Event::Active => cx.global_mut::<AppState>().active = true,
                            Event::Failed(e) => {
                                cx.global_mut::<AppState>().active = false;
                                notify(cx, e)
                            }
                            Event::Error(e) => notify(cx, e),
                            Event::Thread(id) => cx.global_mut::<AppState>().thread = id,
                            Event::Registered(text) => {
                                let cfg = &mut cx.global_mut::<AppState>().cfg;
                                if text != cfg.hotkey {
                                    cfg.hotkey = text;
                                    if let Err(e) = cfg.store() {
                                        notify(cx, e.to_string())
                                    }
                                }
                            }
                        }
                        cx.refresh_windows();
                    });
                }
            })
            .detach();
        });
}

#[cfg(test)]
mod capture_test {
    use super::*;
    use crate::media::{HNS, Input};
    use std::time::Duration;
    use windows::Win32::Media::MediaFoundation::*;
    #[test]
    #[ignore = "Records the primary display and system audio on Windows 11"]
    fn replay_and_trim() -> Result<()> {
        let _com = media::com_init()?;
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        }
        let dir = std::env::temp_dir().join(format!(
            "Clipper-test-{}-{}",
            sys::timestamp_name(),
            std::process::id()
        ));
        fs::create_dir(&dir)?;
        let (tx, rx) = channel();
        let (start, ready) = channel();
        let mut cfg = Config {
            buffer_secs: 10,
            ..Config::default()
        };
        let worker = thread::spawn(move || {
            recorder::record(&rx, &mut cfg, || {
                let _ = start.send(());
            })
        });
        if ready.recv_timeout(Duration::from_secs(30)).is_err() {
            let _ = tx.send(Request::Stop);
            if worker.is_finished() {
                worker.join().unwrap()?;
            }
            anyhow::bail!("Capture did not start");
        }
        thread::sleep(Duration::from_secs(13));
        let clip = dir.join("clip.mp4");
        let second = dir.join("second.mp4");
        let trim = dir.join("clip_trim.mp4");
        let saves =
            recorder::save(&tx, clip.clone()).and_then(|_| recorder::save(&tx, second.clone()));
        let _ = tx.send(Request::Stop);
        worker.join().unwrap()?;
        saves?;
        println!("CLIPPER_TEST_DIR={}", dir.display());
        for p in [&clip, &second] {
            let d = media::duration(p)?;
            assert!((9 * HNS..=12 * HNS).contains(&d), "{}: {d}", p.display());
        }
        media::remux(&[Input::File(&clip)], 2 * HNS, 5 * HNS, &trim)?;
        let d = media::duration(&trim)?;
        assert!((2 * HNS..=4 * HNS).contains(&d), "trim: {d}");
        let frame = media::thumbnail(&clip, HNS, 160, 90)?;
        assert_eq!(frame.len(), 160 * 90 * 4);
        assert!(frame.chunks_exact(4).all(|pixel| pixel[3] == 255));
        Ok(())
    }
    #[test]
    #[ignore = "Reports dropouts in the audio of the MP4 in CLIPPER_TEST_CLIP"]
    fn audio_dropouts() -> Result<()> {
        let _com = media::com_init()?;
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            let path = PathBuf::from(std::env::var("CLIPPER_TEST_CLIP")?);
            let r = media::reader_from_path(&path, None)?;
            r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as _, false)?;
            r.SetStreamSelection(media::AUDIO, true)?;
            let t = media::ty(&MFMediaType_Audio, &MFAudioFormat_PCM)?;
            t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            r.SetCurrentMediaType(media::AUDIO, None, &t)?;
            let mut pcm: Vec<i16> = vec![];
            let mut expected = None;
            while let Some((_, ts, s)) = media::next(&r, media::AUDIO)? {
                if let Some(e) = expected
                    && (ts - e as i64).abs() > HNS / 1000
                {
                    println!("TIMESTAMP JUMP at {:.3}s: {:+.1} ms", ts as f64 / 1e7, (ts - e) as f64 / 1e4);
                }
                let b = media::sample_bytes(&s)?;
                expected = Some(ts + (b.len() / 4) as i64 * HNS / 48000);
                pcm.extend(b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])));
            }
            let frames: Vec<i32> = pcm.chunks_exact(2).map(|f| f[0] as i32).collect();
            println!("AUDIO {} frames = {:.2}s", frames.len(), frames.len() as f64 / 48000.);
            // Runs of exact zeros (>= 1 ms) surrounded by signal: inserted silence.
            let (mut run, mut gaps) = (0usize, 0);
            for (i, &v) in frames.iter().enumerate() {
                if v == 0 {
                    run += 1;
                    continue;
                }
                if run >= 48 && i > run && gaps < 40 {
                    println!("GAP {:.3}s len {:.1} ms", (i - run) as f64 / 48000., run as f64 / 48.);
                    gaps += 1;
                }
                run = 0;
            }
            // Clicks: second differences far above their local level.
            let d2: Vec<i32> = frames.windows(3).map(|w| (w[2] - 2 * w[1] + w[0]).abs()).collect();
            let mut clicks = vec![];
            for (k, w) in d2.chunks(480).enumerate() {
                let mut s = w.to_vec();
                s.sort_unstable();
                let med = s[s.len() / 2].max(4);
                for (j, &v) in w.iter().enumerate() {
                    if v > med * 12 {
                        clicks.push(k * 480 + j + 1);
                    }
                }
            }
            println!("CLICKS {} ({:.1}/s)", clicks.len(), clicks.len() as f64 / (frames.len() as f64 / 48000.));
            let mut hist = std::collections::BTreeMap::new();
            for p in clicks.windows(2) {
                *hist.entry(p[1] - p[0]).or_insert(0) += 1;
            }
            let mut common: Vec<_> = hist.into_iter().collect();
            common.sort_by_key(|e| std::cmp::Reverse(e.1));
            println!("CLICK INTERVALS (samples: count) {:?}", &common[..common.len().min(12)]);
            let mut phase = std::collections::BTreeMap::new();
            for p in &clicks {
                *phase.entry(p % 800).or_insert(0) += 1;
            }
            let mut phase: Vec<_> = phase.into_iter().collect();
            phase.sort_by_key(|e| std::cmp::Reverse(e.1));
            println!("CLICK PHASE mod 800 {:?}", &phase[..phase.len().min(8)]);
            // Per 100 ms: RMS and count of large sample-to-sample jumps.
            for (k, w) in frames.chunks(4800).enumerate() {
                let rms = (w.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / w.len() as f64).sqrt();
                let jumps = w.windows(2).filter(|p| (p[1] - p[0]).abs() > 8000).count();
                let zeros = w.iter().filter(|&&v| v == 0).count();
                println!("T {:5.1}s rms {:7.0} jumps {:4} zeros {:5}", k as f64 / 10., rms, jumps, zeros);
            }
        }
        Ok(())
    }
    #[test]
    #[ignore = "Trims the MP4 in CLIPPER_TEST_CLIP into CLIPPER_TEST_OUT"]
    fn trim_file() -> Result<()> {
        let _com = media::com_init()?;
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        }
        let path = PathBuf::from(std::env::var("CLIPPER_TEST_CLIP")?);
        let out = PathBuf::from(std::env::var("CLIPPER_TEST_OUT")?);
        let _ = fs::remove_file(&out);
        let d = media::duration(&path)?;
        media::remux(&[Input::File(&path)], d / 4, d * 3 / 4, &out)?;
        println!("TRIM ok {:.2}s", media::duration(&out)? as f64 / 1e7);
        fs::remove_file(&out)?;
        media::remux(&[Input::File(&path)], 0, d, &out)?;
        println!("FULL ok {:.2}s", media::duration(&out)? as f64 / 1e7);
        Ok(())
    }
    #[test]
    #[ignore = "Prints this machine's audio endpoints"]
    fn lists_audio_devices() -> Result<()> {
        use windows::Win32::Media::Audio::{eCapture, eRender};
        let _com = media::com_init()?;
        for (label, flow) in [("OUTPUT", eRender), ("INPUT", eCapture)] {
            let list = audio::devices(flow)?;
            for (id, name) in &list {
                println!("{label} {name} | {id}");
                assert!(!name.is_empty() && name != id, "no friendly name for {id}");
            }
            audio::endpoint(flow, "")?;
        }
        Ok(())
    }
    #[test]
    #[ignore = "Plays up to 5 s of the MP4 in CLIPPER_TEST_CLIP, with sound"]
    fn playback_keeps_up() -> Result<()> {
        let _com = media::com_init()?;
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        }
        let path = PathBuf::from(std::env::var("CLIPPER_TEST_CLIP")?);
        let to = media::duration(&path)?.min(5 * HNS);
        let started = std::time::Instant::now();
        let (_player, frames) = player::play(path, 0, to, Some(String::new()));
        let count = futures::executor::block_on(frames.count());
        let secs = to as f64 / HNS as f64;
        let fps = count as f64 / secs;
        println!(
            "PLAYBACK frames={count} clip={secs:.2}s wall={:.2}s fps={fps:.1}",
            started.elapsed().as_secs_f64()
        );
        assert!(fps >= 50., "only {fps:.1} images/s");
        Ok(())
    }
}
