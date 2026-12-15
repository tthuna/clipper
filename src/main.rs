#![windows_subsystem = "windows"] // no console window

mod config;
mod media;
mod recorder;
mod sys;
mod ui;

use config::{Config, clips_dir};
use futures::StreamExt;
use gpui::prelude::*;
use gpui::{App, Bounds, Global, SystemNotification, TitlebarOptions, WindowBounds, WindowHandle, WindowOptions, px, size};
use gpui_platform::application;
use recorder::Recorder;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use sys::Event;

pub struct AppState {
    pub config: Config,
    pub recorder: Option<Arc<Recorder>>,
    pub tray: sys::Tray,
    window: Option<WindowHandle<ui::MainView>>,
    saving: Arc<AtomicBool>,
}

impl Global for AppState {}

pub fn notify(cx: &mut App, title: &str, body: &str) {
    cx.show_system_notification(SystemNotification {
        tag: "clipper".into(),
        title: title.to_string().into(),
        body: body.to_string().into(),
        actions: Vec::new(),
    });
}

fn refresh_window(cx: &mut App) {
    if let Some(w) = cx.global::<AppState>().window {
        let _ = w.update(cx, |view, _, cx| view.refresh(cx));
    }
}

fn open_window(cx: &mut App) {
    if let Some(w) = cx.global::<AppState>().window {
        if w.update(cx, |_, window, _| window.activate_window()).is_ok() {
            return;
        }
    }
    let bounds = Bounds::centered(None, size(px(1080.), px(680.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some("Clipper".into()), ..Default::default() }),
        ..Default::default()
    };
    let task = cx.open_window(options, |window, cx| cx.new(|cx| ui::MainView::new(window, cx)));
    cx.spawn(async move |cx| {
        if let Ok(handle) = task.await {
            cx.update(|cx| cx.global_mut::<AppState>().window = Some(handle));
        }
    })
    .detach();
}

fn save_clip(cx: &mut App) {
    let state = cx.global::<AppState>();
    let Some(recorder) = state.recorder.clone() else {
        notify(cx, "Clipper", "La capture n'a pas démarré.");
        return;
    };
    let saving = state.saving.clone();
    if saving.swap(true, Ordering::SeqCst) {
        return; // a save is already running
    }
    let path = clips_dir().join(format!("{}.mp4", sys::timestamp_name("Clip")));
    cx.spawn(async move |cx| {
        let result = cx
            .background_spawn(async move {
                std::fs::create_dir_all(clips_dir()).map_err(|e| e.to_string())?;
                recorder.save_clip(&path).map_err(|e| e.to_string())?;
                Ok::<_, String>(path)
            })
            .await;
        saving.store(false, Ordering::SeqCst);
        cx.update(|cx| {
            match result {
                Ok(path) => {
                    let copied = sys::copy_file(&path);
                    let body = if copied { "Copié : Ctrl+V pour l'envoyer." } else { "Enregistré dans Vidéos\\Clipper." };
                    notify(cx, "Clip sauvegardé", body);
                }
                Err(e) => notify(cx, "Échec du clip", &e),
            }
            refresh_window(cx);
        });
    })
    .detach();
}

fn main() {
    let config = Config::load();
    application().run(move |cx: &mut App| {
        if let Err(e) = media::startup() {
            eprintln!("Media Foundation: {e}");
        }
        cx.set_app_identity("Clipper.App", "Clipper");
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let tray = sys::spawn_tray(config.hotkey.clone(), tx);
        let recorder = match Recorder::start(config.bitrate_mbps, config.buffer_secs) {
            Ok(r) => Some(Arc::new(r)),
            Err(e) => {
                eprintln!("capture: {e}");
                None
            }
        };
        let failed = recorder.is_none();
        cx.set_global(AppState { config, recorder, tray, window: None, saving: Arc::new(AtomicBool::new(false)) });
        if failed {
            notify(cx, "Clipper", "Impossible de démarrer la capture d'écran.");
        }
        cx.spawn(async move |cx| {
            while let Some(event) = rx.next().await {
                cx.update(|cx| match event {
                    Event::SaveClip => save_clip(cx),
                    Event::OpenWindow => open_window(cx),
                    Event::Quit => cx.quit(),
                });
            }
        })
        .detach();
        // Started by hand: show the window. Started with Windows: stay in the tray.
        if !std::env::args().any(|a| a == "--background") {
            open_window(cx);
        }
    });
}
