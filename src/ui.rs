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
        let mut v = Self {
            ui: Theme::new(Preferences::read()),
            motion: Motion::new(cx.global::<AppState>().cfg.autostart, window),
            detail: false,
            focus,
            clips: vec![],
            grid_list: Default::default(),
            loading: None,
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
                notify(cx, "Utilisez un modificateur ou une touche F1 à F24");
                return;
            };
            let s = cx.global::<AppState>();
            if s.hotkeys.send(text).is_err() || sys::wake(s.thread, false).is_err() {
                notify(cx, "Raccourci indisponible")
            }
        }
        self.listening = false;
        cx.notify();
    }
    /// Status and shortcut strip above the page.
    fn header(&self, cx: &Context<Self>) -> Div {
        let s = cx.global::<AppState>();
        let c = &s.cfg;
        let color = if s.active { self.ui.green } else { self.ui.red };
        row()
            .w_full()
            .flex_none()
            .h(px(56.))
            .bg(self.ui.material())
            .px(px(20.))
            .gap(px(14.))
            .text_size(px(13.))
            .child(
                row()
                    .gap(px(8.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(color))
                    .child(div().size(px(8.)).rounded_full().bg(rgb(color)))
                    .child(if s.active {
                        "Capture active"
                    } else {
                        "Capture indisponible"
                    }),
            )
            .child(div().flex_1())
            .child(
                row()
                    .gap(px(10.))
                    .child(self.ui.keys(&c.hotkey))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Clip de {} s", c.buffer_secs)),
                    ),
            )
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
            .child(
                row()
                    .size(px(42.))
                    .justify_center()
                    .mb(px(8.))
                    .child(
                        svg()
                            .data(include_bytes!("../logo/clipper-symbol.svg"))
                            .size(px(34.))
                            .text_color(rgb(self.ui.accent)),
                    ),
            )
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
    fn card(&self, i: usize, c: &Clip, width: f32, cx: &Context<Self>) -> AnyElement {
        let name = title(&c.path);
        let size = format!("{:.1}", c.size as f64 / 1_000_000.).replace('.', ",");
        let mut meta = format!("{size} Mo");
        if let Some(d) = date(&name) {
            meta.push_str(&format!("  •  {d}"))
        }
        let path = c.path.clone();
        let remove = path.clone();
        let poster = row()
            .relative()
            .justify_center()
            .w_full()
            .h(px(width * 9. / 16.))
            .rounded(px(14.))
            .overflow_hidden()
            .bg(rgb(self.ui.panel))
            .text_color(rgb(self.ui.gray))
            .map(|el| {
                if let Some(p) = &c.poster {
                    el.child(
                        img(p.clone())
                            .size_full()
                            .object_fit(ObjectFit::Cover),
                    )
                } else {
                    el.child(if c.loaded {
                        "Aperçu indisponible"
                    } else {
                        "Chargement…"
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
            });
        column()
            .w(px(width))
            .flex_none()
            .gap(px(10.))
            .child(
                self.ui
                    .interactive(column().id(("clip", i)).rounded(px(14.)).gap(px(10.)))
                    .map(|el| self.grid_list.track(3 * i, el))
                    .on_click(cx.listener(move |v, _, w, cx| v.edit(i, w, cx)))
                    .child(poster)
                    .child(
                        column()
                            .px(px(2.))
                            .pb(px(4.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(rgb(self.ui.gray))
                                    .child(meta),
                            ),
                    ),
            )
            .child(
                row()
                    .justify_between()
                    .child(
                        self.ui
                            .primary(("copy", i), "Copier")
                            .map(|el| self.grid_list.track(3 * i + 1, el))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                match sys::copy_file(&path) {
                                    Ok(()) => notify(cx, "Clip copié"),
                                    Err(e) => notify(cx, e.to_string()),
                                }
                            })),
                    )
                    .child(
                        self.ui
                            .button(("delete", i), "Supprimer")
                            .map(|el| self.grid_list.track(3 * i + 2, el))
                            .text_color(rgb(self.ui.red))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                match sys::recycle(&remove) {
                                    Ok(()) => v.refresh(cx),
                                    Err(e) => notify(cx, e.to_string()),
                                }
                            })),
                    ),
            )
            .into_any_element()
    }
    fn grid(&self, width: f32, cx: &Context<Self>) -> AnyElement {
        let available = (width - 48.).min(1400.);
        let cols = ((available + 16.) / 290.).floor().max(1.);
        let card_width = ((available + 16.) / cols - 16.).floor();
        let cfg = &cx.global::<AppState>().cfg;
        let list = column()
            .w_full()
            .gap(px(18.))
            .child(
                row()
                    .gap(px(12.))
                    .items_baseline()
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(26.))
                            .child("Mes clips"),
                    )
                    .child(
                        div()
                            .text_color(rgb(self.ui.gray))
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(15.))
                            .child(self.clips.len().to_string()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(16.))
                    .gap_y(px(22.))
                    .children(
                        self.clips
                            .iter()
                            .enumerate()
                            .map(|(i, c)| self.card(i, c, card_width, cx)),
                    ),
            )
            .when(self.clips.is_empty(), |el| {
                el.child(
                    column()
                        .items_center()
                        .pt(px(40.))
                        .gap(px(12.))
                        .child(
                            row()
                                .size(px(60.))
                                .rounded_full()
                                .bg(rgb(self.ui.tint))
                                .justify_center()
                                .child(
                                    symbol("\u{e8b2}")
                                        .text_color(rgb(self.ui.accent))
                                        .text_size(px(28.)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(20.))
                                .font_weight(FontWeight::BOLD)
                                .child("Aucun clip pour le moment"),
                        )
                        .child(
                            row()
                                .child(self.ui.keys(&cfg.hotkey))
                                .child(div().text_color(rgb(self.ui.gray)).child(format!(
                                    "pour enregistrer les {} dernières secondes",
                                    cfg.buffer_secs
                                ))),
                        ),
                )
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
                    .pt(px(24.))
                    .px(px(24.))
                    .pb(px(32.))
                    .child(list.max_w(px(1400.)).mx_auto()),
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
        self.ui = self
            .motion
            .update(w, detail, cx.global::<AppState>().cfg.autostart);
        column()
            .overflow_hidden()
            .when(self.ui.offset != 0., |el| el.bg(rgb(self.ui.bg)))
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key))
            .size_full()
            .font_family("Segoe UI")
            .text_size(px(14.))
            .text_color(rgb(self.ui.ink))
            .child(
                row()
                    .size_full()
                    .items_start()
                    .gap_0()
                    .child(self.rail(cx))
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.header(cx))
                            .child(
                                column()
                                    .flex_1()
                                    .min_h_0()
                                    .relative()
                                    .left(px(self.ui.offset))
                                    .opacity(1. - self.ui.offset.abs() * 0.012)
                                    .child(match (&self.options, &self.editor) {
                                        (Some(o), _) => self.options_view(o, width, cx),
                                        (None, Some(e)) => self.editor_view(e, width, cx),
                                        (None, None) => self.grid(width, cx),
                                    }),
                            ),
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
