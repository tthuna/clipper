mod editor;
mod options;
mod timeline;
use crate::{
    AppState, Config, Request,
    media::{self, HNS},
    notify, sys,
};
use gpui::{img, prelude::*, *};
use std::{
    cell::Cell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use timeline::{Target, Timeline, clock, precise};
mod design;
use design::{Motion, Preferences, Theme};
/// Width of the navigation rail, in logical pixels.
const RAIL: f32 = 64.;
/// Height of the title bar drawn by the app.
const TITLEBAR: f32 = 40.;
type Picture = Arc<RenderImage>;
fn picture(bytes: Vec<u8>, w: u32, h: u32) -> Option<Picture> {
    let pixels = image::RgbaImage::from_raw(w, h, bytes)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}
fn row() -> Div {
    div().flex().items_center().gap(px(8.))
}
fn column() -> Div {
    div().flex().flex_col()
}
fn symbol(glyph: &'static str) -> Div {
    div()
        .font_family("Segoe Fluent Icons")
        .text_size(px(16.))
        .child(glyph)
}
fn title(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
fn date(name: &str) -> Option<String> {
    let s = name.strip_prefix("Clip_")?.get(..19)?;
    if !s.bytes().zip(b"0000-00-00_00-00-00").all(|(a, &b)| {
        if b == b'0' {
            a.is_ascii_digit()
        } else {
            a == b
        }
    }) {
        return None;
    }
    Some(format!(
        "{}/{} {}:{}",
        &s[8..10],
        &s[5..7],
        &s[11..13],
        &s[14..16]
    ))
}
fn hotkey(k: &Keystroke) -> Option<String> {
    let mut parts = vec![];
    let m = k.modifiers;
    if m.control {
        parts.push("Ctrl")
    }
    if m.alt {
        parts.push("Alt")
    }
    if m.shift {
        parts.push("Shift")
    }
    if m.platform {
        parts.push("Super")
    }
    let key = k.key.to_uppercase();
    let function = key
        .strip_prefix('F')
        .and_then(|v| v.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n));
    if !function
        && (parts.is_empty()
            || matches!(
                key.as_str(),
                "" | "SHIFT" | "CTRL" | "self.ui.control" | "ALT" | "SUPER"
            ))
    {
        return None;
    }
    parts.push(&key);
    let text = parts.join("+");
    text.parse::<global_hotkey::hotkey::HotKey>()
        .ok()
        .map(|_| text)
}
#[derive(Default)]
struct Clip {
    path: PathBuf,
    size: u64,
    modified: Option<std::time::SystemTime>,
    poster: Option<Picture>,
    duration: i64,
    loaded: bool,
}
struct Editor {
    path: PathBuf,
    line: Timeline,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    strip: Vec<Picture>,
    preview: Option<Picture>,
    scrub: crate::scrub::Scrubber,
    /// Position of the exact frame being decoded; other frames are stale.
    want: Option<i64>,
    _preview_task: Task<()>,
    _strip_task: Option<Task<()>>,
    busy: bool,
    failed: bool,
    playback: Option<Playback>,
    /// Outcome of the last export, shown under the preview.
    status: Option<Status>,
}
enum Status {
    Exported(PathBuf, String),
    Failed(String),
}
/// Opens Explorer with `path` selected.
fn reveal(path: &Path, cx: &App) {
    let mut arg = std::ffi::OsString::from("/select,");
    arg.push(path.as_os_str());
    if let Err(e) = std::process::Command::new("explorer.exe").arg(arg).spawn() {
        notify(cx, e.to_string())
    }
}
/// Dropping it stops the decoder threads and the frame task.
struct Playback {
    _player: crate::player::Player,
    _task: Task<()>,
}
/// Muted loop of the newest clip on the home page. Dropping the task stops it.
#[derive(Default)]
struct Hero {
    path: PathBuf,
    frame: Option<Picture>,
    /// Where to resume after a pause.
    at: i64,
    task: Option<Task<()>>,
}
/// Settings tab. Active endpoints as (id, name), loaded when it opens.
#[derive(Default)]
struct AudioOptions {
    section: options::Section,
    list: design::KeyboardList,
    outputs: Vec<(String, String)>,
    inputs: Vec<(String, String)>,
    loaded: bool,
    error: Option<String>,
    _task: Option<Task<()>>,
}
pub struct Library {
    // shortcut: add a disk cache for thumbnails if the library gets large.
    clips: Vec<Clip>,
    grid_list: design::KeyboardList,
    loading: Option<Task<()>>,
    _watch: Task<()>,
    hero: Hero,
    editor: Option<Editor>,
    options: Option<AudioOptions>,
    ui: Theme,
    motion: Motion,
    detail: bool,
    focus: FocusHandle,
    listening: bool,
}
impl Library {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        // The home video only plays while the window is in front.
        cx.observe_window_activation(window, |_, _, cx| cx.notify())
            .detach();
        let cfg = &cx.global::<AppState>().cfg;
        let mut v = Self {
            ui: Theme::new(Preferences::read(), &cfg.accent),
            motion: Motion::new(cfg.autostart, window),
            detail: false,
            focus,
            clips: vec![],
            grid_list: Default::default(),
            loading: None,
            // shortcut: polls every 2 s, swap for ReadDirectoryChangesW if it ever costs.
            _watch: cx.spawn(async move |this, cx| {
                let mut last = None;
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(2))
                        .await;
                    let seen = cx
                        .background_spawn(async {
                            let files = std::fs::read_dir(sys::folder()).ok()?;
                            let mut seen = (0usize, None);
                            for e in files.flatten() {
                                let p = e.path();
                                if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mp4"))
                                    && !p.to_string_lossy().ends_with(".partial.mp4")
                                {
                                    let m = e.metadata().ok()?.modified().ok();
                                    seen = (seen.0 + 1, seen.1.max(m));
                                }
                            }
                            Some(seen)
                        })
                        .await;
                    if seen != last {
                        last = seen;
                        if this.update(cx, |v, cx| v.refresh(cx)).is_err() {
                            break;
                        }
                    }
                }
            }),
            hero: Hero::default(),
            editor: None,
            options: None,
            listening: false,
        };
        v.refresh(cx);
        v
    }
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let files = cx.background_spawn(async {
            let mut clips = vec![];
            for entry in std::fs::read_dir(sys::folder())?.flatten() {
                let p = entry.path();
                if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mp4"))
                    || p.to_string_lossy().ends_with(".partial.mp4")
                {
                    continue;
                }
                if let Ok(m) = entry.metadata()
                    && m.is_file()
                {
                    clips.push(Clip {
                        path: p,
                        size: m.len(),
                        modified: m.modified().ok(),
                        ..Default::default()
                    });
                }
            }
            clips.sort_by_key(|c| std::cmp::Reverse(c.modified));
            Ok::<_, std::io::Error>(clips)
        });
        // The window owns this task. Decode one poster at a time, newest first.
        self.loading = Some(cx.spawn(async move |this, cx| {
            let result = files.await;
            let Ok(queue) = this.update(cx, |v, cx| {
                let mut clips = match result {
                    Ok(c) => c,
                    Err(e) => {
                        notify(cx, e.to_string());
                        return vec![];
                    }
                };
                let mut old: HashMap<_, _> =
                    v.clips.drain(..).map(|c| (c.path.clone(), c)).collect();
                let mut queue = vec![];
                for (i, c) in clips.iter_mut().enumerate() {
                    if let Some(prev) = old.remove(&c.path)
                        && prev.modified == c.modified
                        && prev.size == c.size
                        && prev.loaded
                    {
                        *c = prev
                    } else {
                        queue.push((i, c.path.clone()))
                    }
                }
                v.clips = clips;
                cx.notify();
                queue
            }) else {
                return;
            };
            for (index, p) in queue {
                let result = cx
                    .background_spawn(async move {
                        let _com = media::com_init().ok()?;
                        let duration = media::duration(&p).ok()?.max(1);
                        let poster = media::thumbnail(&p, HNS.min(duration / 2), 320, 180)
                            .ok()
                            .and_then(|b| picture(b, 320, 180));
                        Some((duration, poster))
                    })
                    .await;
                if this
                    .update(cx, |v, cx| {
                        if let Some(c) = v.clips.get_mut(index) {
                            c.loaded = true;
                            if let Some((d, p)) = result {
                                c.duration = d;
                                c.poster = p;
                            }
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }
    /// Starts or stops the home video to match what is on screen.
    fn update_hero(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let clip = self.clips.first().filter(|c| c.duration > 0);
        let visible = self.options.is_none()
            && self.editor.is_none()
            && self.ui.motion
            && window.is_window_active();
        let Some(c) = clip.filter(|_| visible) else {
            self.hero.task = None;
            return;
        };
        if self.hero.path != c.path {
            let old = std::mem::replace(
                &mut self.hero,
                Hero {
                    path: c.path.clone(),
                    ..Default::default()
                },
            );
            if let Some(frame) = old.frame {
                cx.drop_image(frame, Some(window));
            }
        }
        if self.hero.task.is_some() {
            return;
        }
        let (path, duration, mut from) = (c.path.clone(), c.duration, self.hero.at);
        self.hero.task = Some(cx.spawn_in(window, async move |this, cx| {
            use futures::StreamExt;
            loop {
                let (_player, mut frames) =
                    crate::player::play(path.clone(), from, duration, None);
                let mut shown = false;
                while let Some((time, bytes)) = frames.next().await {
                    let Some(pic) = picture(bytes, crate::player::W, crate::player::H) else {
                        continue;
                    };
                    shown = true;
                    let alive = this.update_in(cx, |v, window, cx| {
                        v.hero.at = time;
                        // Free the previous frame's GPU texture, or the atlas grows every frame.
                        if let Some(old) = v.hero.frame.replace(pic) {
                            cx.drop_image(old, Some(window));
                        }
                        cx.notify()
                    });
                    if alive.is_err() {
                        return;
                    }
                }
                // Undecodable clip: keep the poster instead of retrying forever.
                if !shown && from == 0 {
                    return;
                }
                from = 0;
            }
        }));
    }
    fn configure(&mut self, change: impl FnOnce(&mut Config), cx: &mut Context<Self>) {
        let s = cx.global_mut::<AppState>();
        let mut cfg = s.cfg.clone();
        change(&mut cfg);
        if cfg.autostart != s.cfg.autostart
            && let Err(e) = sys::set_autostart(cfg.autostart)
        {
            notify(cx, e.to_string());
            return;
        }
        if let Err(e) = cfg.store() {
            notify(cx, e.to_string());
            return;
        }
        s.cfg = cfg.clone();
        let _ = s.rec.send(Request::Settings(cfg));
        cx.notify()
    }
    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.listening {
            let k = &e.keystroke;
            match k.key.as_str() {
                "tab" => {
                    if k.modifiers.shift {
                        window.focus_prev(cx)
                    } else {
                        window.focus_next(cx)
                    }
                    if let Some(options) = &self.options {
                        options.list.reveal(window);
                    } else if self.editor.is_none() {
                        self.grid_list.reveal(window);
                    }
                }
                "escape" if !e.is_held => {
                    if self.options.is_some() {
                        self.options = None;
                    } else if self.editor.as_ref().is_some_and(|e| !e.busy) {
                        self.editor = None;
                    }
                    cx.notify();
                }
                "space" if self.editor.is_some() => {
                    if !e.is_held {
                        self.toggle_play(window, cx);
                    }
                }
                "left" | "right" if self.editor.is_some() && !k.modifiers.platform => {
                    self.nudge(k.key == "right", k.modifiers.shift, k.modifiers.control, window, cx);
                }
                _ => return,
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if e.is_held {
            return;
        }
        cx.stop_propagation();
        if e.keystroke.key != "escape" {
            let Some(text) = hotkey(&e.keystroke) else {
                notify(cx, "Use a modifier or a key from F1 to F24");
                return;
            };
            let s = cx.global::<AppState>();
            if s.hotkeys.send(text).is_err() || sys::wake(s.thread, false).is_err() {
                notify(cx, "Shortcut unavailable")
            }
        }
        self.listening = false;
        cx.notify();
    }
    /// Window caption button; the native hit test handles the click.
    fn caption(&self, glyph: &'static str, area: WindowControlArea) -> Div {
        let close = area == WindowControlArea::Close;
        row()
            .window_control_area(area)
            .justify_center()
            .w(px(46.))
            .h_full()
            .text_color(rgb(self.ui.ink))
            .hover(move |s| s.bg(rgb(if close { 0xc42b1c } else { self.ui.control })))
            .child(symbol(glyph).text_size(px(10.)))
    }
    /// Title bar drawn by the app: logo, shortcut, capture state and window controls.
    fn titlebar(&self, w: &Window, cx: &Context<Self>) -> Div {
        let s = cx.global::<AppState>();
        let c = &s.cfg;
        let color = if s.active { self.ui.green } else { self.ui.red };
        row()
            .w_full()
            .flex_none()
            .h(px(TITLEBAR))
            .bg(self.ui.material())
            .gap(px(10.))
            .child(
                row()
                    .window_control_area(WindowControlArea::Drag)
                    .flex_1()
                    .h_full()
                    .pl(px(14.))
                    .gap(px(10.))
                    .child(
                        svg()
                            .data(include_bytes!("../logo/clipper-symbol.svg"))
                            .size(px(18.))
                            .text_color(rgb(self.ui.accent)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Clipper"),
                    )
                    .child(div().flex_1())
                    // No label: the dot alone says whether capture runs.
                    .child(div().size(px(8.)).rounded_full().bg(rgb(color)))
                    .child(self.ui.keys(&c.hotkey))
                    .child(
                        div()
                            .pr(px(8.))
                            .text_size(px(12.))
                            .text_color(rgb(self.ui.gray))
                            .child(format!("{} s clip", c.buffer_secs)),
                    ),
            )
            .child(self.caption("\u{e921}", WindowControlArea::Min))
            .child(self.caption(
                if w.is_maximized() { "\u{e923}" } else { "\u{e922}" },
                WindowControlArea::Max,
            ))
            .child(self.caption("\u{e8bb}", WindowControlArea::Close))
    }
    fn rail_button(
        &self,
        id: &'static str,
        glyph: &'static str,
        active: bool,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        self.ui
            .interactive(
                row()
                    .id(id)
                    .justify_center()
                    .size(px(42.))
                    .rounded_full()
                    .text_color(rgb(if active { self.ui.ink } else { self.ui.gray }))
                    .when(active, |s| s.bg(rgb(self.ui.control))),
            )
            .child(symbol(glyph).text_size(px(20.)))
            .on_click(cx.listener(move |v, _, w, cx| on_click(v, w, cx)))
    }
    fn rail(&self, cx: &Context<Self>) -> Div {
        column()
            .flex_none()
            .w(px(RAIL))
            .h_full()
            .items_center()
            .py(px(14.))
            .gap(px(10.))
            .bg(self.ui.material())
            .child(self.rail_button(
                "nav-clips",
                "\u{e80f}",
                self.options.is_none(),
                |v, _, cx| {
                    v.listening = false;
                    v.options = None;
                    v.close_editor(cx)
                },
                cx,
            ))
            .child(self.rail_button(
                "nav-folder",
                "\u{e838}",
                false,
                |_, _, cx| {
                    if let Err(e) = std::process::Command::new("explorer.exe")
                        .arg(sys::folder())
                        .spawn()
                    {
                        notify(cx, e.to_string())
                    }
                },
                cx,
            ))
            .child(div().flex_1())
            .child(self.rail_button(
                "nav-settings",
                "\u{e713}",
                self.options.is_some(),
                |v, _, cx| {
                    if v.options.is_none() {
                        v.open_options(cx)
                    }
                },
                cx,
            ))
    }
    fn poster(&self, c: &Clip, width: f32) -> Div {
        row()
            .relative()
            .justify_center()
            .w(px(width))
            .h(px((width * 9. / 16.).floor()))
            .flex_none()
            .rounded(px(14.))
            .overflow_hidden()
            .bg(rgb(self.ui.panel))
            .text_color(rgb(self.ui.gray))
            .map(|el| {
                let live = self.hero.frame.as_ref().filter(|_| self.hero.path == c.path);
                if let Some(p) = live.or(c.poster.as_ref()) {
                    el.child(img(p.clone()).size_full().object_fit(ObjectFit::Cover))
                } else {
                    el.child(if c.loaded {
                        "Preview unavailable"
                    } else {
                        "Loading…"
                    })
                }
            })
            .when(c.duration > 0, |el| {
                el.child(
                    div()
                        .absolute()
                        .bottom(px(8.))
                        .right(px(8.))
                        .rounded_full()
                        .bg(rgba(0x000000d9))
                        .text_color(rgb(0xffffff))
                        .text_size(px(12.))
                        .font_weight(FontWeight::BOLD)
                        .px(px(9.))
                        .py(px(2.))
                        .child(clock(c.duration + HNS / 2)),
                )
            })
    }
    fn meta(&self, c: &Clip) -> String {
        let size = format!("{:.1}", c.size as f64 / 1_000_000.);
        let mut meta = format!("{size} MB");
        if let Some(d) = date(&title(&c.path)) {
            meta.push_str(&format!("  •  {d}"))
        }
        meta
    }
    fn copy_clip(path: PathBuf, cx: &mut App) {
        match sys::copy_file(&path) {
            Ok(()) => notify(cx, "Clip copied"),
            Err(e) => notify(cx, e.to_string()),
        }
    }
    fn delete_clip(&mut self, path: &Path, cx: &mut Context<Self>) {
        match sys::recycle(path) {
            Ok(()) => self.refresh(cx),
            Err(e) => notify(cx, e.to_string()),
        }
    }
    /// Newest clip, shown large with its actions beside it.
    fn latest(&self, c: &Clip, width: f32, cx: &Context<Self>) -> AnyElement {
        let wide = width >= 760.;
        let pw = if wide { (width * 0.6).floor() } else { width };
        let (copy, remove) = (c.path.clone(), c.path.clone());
        let preview = self
            .ui
            .interactive(column().id(("clip", 0usize)).rounded(px(14.)))
            .map(|el| self.grid_list.track(0, el))
            .on_click(cx.listener(|v, _, w, cx| v.edit(0, w, cx)))
            .child(self.poster(c, pw));
        let info = column()
            .flex_1()
            .min_w_0()
            .gap(px(14.))
            .justify_center()
            .child(
                row()
                    .gap(px(8.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(self.ui.accent))
                    .child(div().size(px(6.)).rounded_full().bg(rgb(self.ui.accent)))
                    .child("Latest clip"),
            )
            .child(
                div()
                    .text_size(px(26.))
                    .font_weight(FontWeight::BOLD)
                    .line_height(px(32.))
                    .child(title(&c.path)),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(self.ui.gray))
                    .child(self.meta(c)),
            )
            .child(
                row()
                    .gap(px(10.))
                    .pt(px(6.))
                    .child(
                        self.ui
                            .primary(("copy", 0usize), "Copy")
                            .map(|el| self.grid_list.track(1, el))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                Self::copy_clip(copy.clone(), cx)
                            })),
                    )
                    .child(
                        self.ui
                            .button(("delete", 0usize), "Delete")
                            .map(|el| self.grid_list.track(2, el))
                            .text_color(rgb(self.ui.red))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.delete_clip(&remove, cx)
                            })),
                    ),
            );
        div()
            .flex()
            .gap(px(28.))
            .map(|el| if wide { el.flex_row() } else { el.flex_col() })
            .child(preview)
            .child(info)
            .into_any_element()
    }
    fn card(&self, i: usize, c: &Clip, width: f32, cx: &Context<Self>) -> AnyElement {
        let (copy, remove) = (c.path.clone(), c.path.clone());
        let icon = |id: &'static str, glyph, slot| {
            self.ui
                .round((id, i), glyph, 32., false)
                .map(|el| self.grid_list.track(3 * i + slot, el))
        };
        column()
            .w(px(width))
            .flex_none()
            .gap(px(8.))
            .child(
                self.ui
                    .interactive(column().id(("clip", i)).rounded(px(14.)))
                    .map(|el| self.grid_list.track(3 * i, el))
                    .on_click(cx.listener(move |v, _, w, cx| v.edit(i, w, cx)))
                    .child(self.poster(c, width)),
            )
            .child(
                row()
                    .gap(px(8.))
                    .px(px(2.))
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(title(&c.path)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(rgb(self.ui.gray))
                                    .child(self.meta(c)),
                            ),
                    )
                    .child(icon("copy", "\u{e8c8}", 1).on_click(cx.listener(
                        move |_, _, _, cx| Self::copy_clip(copy.clone(), cx),
                    )))
                    .child(
                        icon("delete", "\u{e74d}", 2)
                            .text_color(rgb(self.ui.red))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.delete_clip(&remove, cx)
                            })),
                    ),
            )
            .into_any_element()
    }
    fn grid(&self, width: f32, cx: &Context<Self>) -> AnyElement {
        let available = (width - 64.).min(1200.);
        let cols = ((available + 20.) / 280.).floor().max(1.);
        let card_width = ((available + 20.) / cols - 20.).floor();
        let cfg = &cx.global::<AppState>().cfg;
        let heading = |text: &'static str| {
            row()
                .gap(px(10.))
                .items_baseline()
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(text),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(self.ui.gray))
                        .child(self.clips.len().saturating_sub(1).to_string()),
                )
        };
        let list = column()
            .w_full()
            .gap(px(32.))
            .map(|el| match self.clips.split_first() {
                None => el.child(
                    column()
                        .items_center()
                        .pt(px(72.))
                        .gap(px(18.))
                        .child(self.ui.keys(&cfg.hotkey).mb(px(10.)))
                        .child(
                            div()
                                .text_size(px(22.))
                                .font_weight(FontWeight::BOLD)
                                .child("No clips yet"),
                        )
                        .child(
                            div().text_color(rgb(self.ui.gray)).child(format!(
                                "Press the shortcut to keep the last {} seconds.",
                                cfg.buffer_secs
                            )),
                        ),
                ),
                Some((first, rest)) => el
                    .child(self.latest(first, available, cx))
                    .when(!rest.is_empty(), |el| {
                        el.child(
                            column().gap(px(16.)).child(heading("Earlier")).child(
                                div().flex().flex_wrap().gap(px(20.)).children(
                                    rest.iter()
                                        .enumerate()
                                        .map(|(k, c)| self.card(k + 1, c, card_width, cx)),
                                ),
                            ),
                        )
                    }),
            });
        column()
            .flex_1()
            .min_h_0()
            .bg(rgb(self.ui.bg))
            .child(
                div()
                    .id("scroll")
                    .track_scroll(&self.grid_list.scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pt(px(28.))
                    .px(px(32.))
                    .pb(px(40.))
                    .child(list.max_w(px(1200.)).mx_auto()),
            )
            .into_any_element()
    }
}
impl Render for Library {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = w.viewport_size().width.as_f32() - RAIL;
        if let Some(options) = &mut self.options {
            // Each group also offers default, disconnected and disabled.
            options
                .list
                .resize(options.inputs.len() + options.outputs.len() + 6, cx);
        } else if self.editor.is_none() {
            self.grid_list.resize(self.clips.len() * 3, cx);
        }
        let detail = self.options.is_some() || self.editor.is_some();
        if self.detail != detail {
            self.focus.focus(w, cx);
            self.detail = detail;
        }
        let cfg = &cx.global::<AppState>().cfg;
        self.ui = self.motion.update(w, cfg.autostart, &cfg.accent);
        self.update_hero(w, cx);
        column()
            .overflow_hidden()
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key))
            .size_full()
            .font_family("Segoe UI")
            .text_size(px(14.))
            .text_color(rgb(self.ui.ink))
            .child(self.titlebar(w, cx))
            .child(
                row()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .gap_0()
                    .child(self.rail(cx))
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(match (&self.options, &self.editor) {
                                (Some(o), _) => self.options_view(o, width, cx),
                                (None, Some(e)) => self.editor_view(e, width, cx),
                                (None, None) => self.grid(width, cx),
                            }),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Keystroke, date, hotkey};
    #[test]
    fn dates_require_a_clipper_name() {
        assert_eq!(
            date("Clip_2026-12-15_20-33-10_trim").as_deref(),
            Some("15/12 20:33")
        );
        assert_eq!(date("gameplay"), None);
        assert_eq!(date("Clip_épisode_2026-12-15_20-33-10"), None);
    }
    #[test]
    fn shortcut_requires_a_modifier_or_function_key() {
        let mut key = Keystroke {
            key: "c".into(),
            ..Default::default()
        };
        assert!(hotkey(&key).is_none());
        key.modifiers.alt = true;
        assert_eq!(hotkey(&key).as_deref(), Some("Alt+C"));
        key.modifiers.alt = false;
        key.key = "f8".into();
        assert_eq!(hotkey(&key).as_deref(), Some("F8"));
    }
}
