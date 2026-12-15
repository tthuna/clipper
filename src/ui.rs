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
const BG: u32 = 0x0e0e10;
const PANEL: u32 = 0x18181b;
const CONTROL: u32 = 0x29292f;
const HOVER: u32 = 0x393940;
const GRAY: u32 = 0xa7a7b1;
const GREEN: u32 = 0x6ee7a4;
const RED: u32 = 0xff818a;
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
fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    row()
        .id(id)
        .justify_center()
        .h(px(32.))
        .px(px(12.))
        .rounded(px(7.))
        .bg(rgb(CONTROL))
        .hover(|s| s.bg(rgb(HOVER)))
        .cursor_pointer()
        .whitespace_nowrap()
        .child(label.into())
}
fn keys(text: &str) -> Div {
    row().gap(px(4.)).children(text.split('+').map(|k| {
        row()
            .justify_center()
            .min_w(px(26.))
            .h(px(26.))
            .px(px(7.))
            .bg(rgb(CONTROL))
            .border_b_2()
            .border_color(rgb(0x434349))
            .rounded(px(6.))
            .font_weight(FontWeight::BOLD)
            .text_size(px(11.))
            .child(k.to_uppercase())
    }))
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
                "" | "SHIFT" | "CTRL" | "CONTROL" | "ALT" | "SUPER"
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
    preview_task: Option<Task<()>>,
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
/// Active endpoints as (id, name), loaded when the options page opens.
#[derive(Default)]
struct AudioOptions {
    outputs: Vec<(String, String)>,
    inputs: Vec<(String, String)>,
    loaded: bool,
    error: Option<String>,
    _task: Option<Task<()>>,
}
pub struct Library {
    // shortcut: add a disk cache for thumbnails if the library gets large.
    clips: Vec<Clip>,
    loading: Option<Task<()>>,
    editor: Option<Editor>,
    options: Option<AudioOptions>,
    focus: FocusHandle,
    listening: bool,
}
impl Library {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut v = Self {
            focus,
            clips: vec![],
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
            if e.keystroke.key == "space" && !e.is_held && self.editor.is_some() {
                cx.stop_propagation();
                self.toggle_play(window, cx);
            }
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
    fn header(&self, cx: &Context<Self>) -> Div {
        let s = cx.global::<AppState>();
        let c = &s.cfg;
        let color = if s.active { GREEN } else { RED };
        row()
            .w_full()
            .flex_none()
            .h(px(60.))
            .bg(rgb(PANEL))
            .px(px(24.))
            .gap(px(24.))
            .border_b_1()
            .border_color(rgb(CONTROL))
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(21.))
                    .child("Clipper"),
            )
            .child(div().h(px(22.)).w(px(1.)).bg(rgb(HOVER)))
            .child(
                row()
                    .text_color(rgb(color))
                    .child(div().size(px(8.)).rounded_full().bg(rgb(color)))
                    .child(if s.active {
                        "Buffer actif"
                    } else {
                        "Capture indisponible"
                    }),
            )
            .child(
                row()
                    .child(keys(&c.hotkey))
                    .child(format!("Clip {}s", c.buffer_secs)),
            )
    }
    fn card(&self, i: usize, c: &Clip, width: f32, cx: &Context<Self>) -> AnyElement {
        let name = title(&c.path);
        let size = format!("{:.1}", c.size as f64 / 1_000_000.).replace('.', ",");
        let mut meta = format!("Sur l’appareil  •  {size} Mo");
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
            .bg(rgb(0x222228))
            .text_color(rgb(GRAY))
            .map(|el| {
                if let Some(p) = &c.poster {
                    el.child(
                        img(p.clone())
                            .size_full()
                            .rounded_t(px(10.))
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
                        .bottom(px(9.))
                        .right(px(9.))
                        .rounded(px(5.))
                        .bg(rgba(0x060609dc))
                        .text_color(rgb(0xffffff))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .px(px(7.))
                        .py(px(2.))
                        .child(clock(c.duration + HNS / 2)),
                )
            });
        column()
            .w(px(width))
            .flex_none()
            .rounded(px(10.))
            .overflow_hidden()
            .bg(rgb(PANEL))
            .child(
                column()
                    .id(("clip", i))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0x222227)))
                    .on_click(cx.listener(move |v, _, _, cx| v.edit(i, cx)))
                    .child(poster)
                    .child(
                        column()
                            .p(px(12.))
                            .gap(px(4.))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(rgb(GRAY))
                                    .child(meta),
                            ),
                    ),
            )
            .child(
                row()
                    .border_t_1()
                    .border_color(rgb(CONTROL))
                    .p(px(8.))
                    .justify_between()
                    .child(button(("copy", i), "Copier").on_click(cx.listener(
                        move |_, _, _, cx| match sys::copy_file(&path) {
                            Ok(()) => notify(cx, "Clip copié"),
                            Err(e) => notify(cx, e.to_string()),
                        },
                    )))
                    .child(
                        button(("delete", i), "Supprimer")
                            .bg(rgb(PANEL))
                            .text_color(rgb(GRAY))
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
        let available = width - 48.;
        let cols = ((available + 16.) / 300.).floor().max(1.);
        let card_width = ((available + 16.) / cols - 16.).floor().min(380.);
        column()
            .flex_1()
            .min_h_0()
            .child(
                row()
                    .flex_none()
                    .h(px(72.))
                    .px(px(24.))
                    .justify_between()
                    .child(
                        column()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                row()
                                    .gap(px(12.))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(20.))
                                            .child("Mes clips"),
                                    )
                                    .child(
                                        div()
                                            .text_color(rgb(GRAY))
                                            .child(self.clips.len().to_string()),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(rgb(GRAY))
                                    .child(format!("Enregistrés dans {}", sys::folder().display())),
                            ),
                    )
                    .child(
                        row()
                            .child(
                                button("audio-options", "Options audio")
                                    .on_click(cx.listener(|v, _, _, cx| v.open_options(cx))),
                            )
                            .child(button("folder", "Ouvrir le dossier").on_click(|_, _, cx| {
                                if let Err(e) = std::process::Command::new("explorer.exe")
                                    .arg(sys::folder())
                                    .spawn()
                                {
                                    notify(cx, e.to_string())
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .id("scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(24.))
                    .pb(px(24.))
                    .child(
                        div().flex().flex_wrap().gap(px(16.)).children(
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
                                .pt(px(90.))
                                .gap(px(16.))
                                .text_color(rgb(GRAY))
                                .child("Aucun clip pour le moment")
                                .child(keys(&cx.global::<AppState>().cfg.hotkey)),
                        )
                    }),
            )
            .child(self.settings(cx))
            .into_any_element()
    }
    fn settings(&self, cx: &Context<Self>) -> Div {
        let cfg = &cx.global::<AppState>().cfg;
        let stepper = |buffer: bool, label: &'static str, value: String| {
            let step = |delta: i32| {
                button(
                    (label, (delta + 1) as usize),
                    if delta < 0 { "−" } else { "+" },
                )
                .w(px(28.))
                .px_0()
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.configure(
                        |c| {
                            if buffer {
                                c.buffer_secs =
                                    (c.buffer_secs as i32 + delta * 5).clamp(5, 300) as _
                            } else {
                                c.bitrate = (c.bitrate as i32 + delta).clamp(1, 50) as _
                            }
                        },
                        cx,
                    )
                }))
            };
            column()
                .gap(px(6.))
                .child(div().text_color(rgb(GRAY)).text_size(px(12.)).child(label))
                .child(
                    row()
                        .child(step(-1))
                        .child(div().min_w(px(54.)).text_center().child(value))
                        .child(step(1)),
                )
        };
        row()
            .flex_none()
            .flex_wrap()
            .justify_between()
            .gap(px(12.))
            .px(px(24.))
            .py(px(14.))
            .bg(rgb(PANEL))
            .border_t_1()
            .border_color(rgb(CONTROL))
            .child(stepper(true, "Buffer", format!("{} s", cfg.buffer_secs)))
            .child(stepper(false, "Débit", format!("{} Mb/s", cfg.bitrate)))
            .child(
                column()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_color(rgb(GRAY))
                            .text_size(px(12.))
                            .child("Raccourci"),
                    )
                    .child(
                        row()
                            .h(px(32.))
                            .id("capture-key")
                            .cursor_pointer()
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.focus.focus(w, cx);
                                v.listening = true;
                                cx.notify()
                            }))
                            .map(|el| {
                                if self.listening {
                                    el.text_color(rgb(GREEN)).child("Appuyez sur une touche…")
                                } else {
                                    el.child(keys(&cfg.hotkey))
                                }
                            }),
                    ),
            )
            .child(
                row()
                    .id("startup")
                    .cursor_pointer()
                    .on_click(
                        cx.listener(|v, _, _, cx| v.configure(|c| c.autostart = !c.autostart, cx)),
                    )
                    .child(
                        row()
                            .rounded_full()
                            .w(px(36.))
                            .h(px(20.))
                            .px(px(3.))
                            .bg(rgb(if cfg.autostart { GREEN } else { HOVER }))
                            .when(cfg.autostart, |el| el.justify_end())
                            .child(div().size(px(14.)).rounded_full().bg(rgb(if cfg.autostart {
                                BG
                            } else {
                                0xffffff
                            }))),
                    )
                    .child("Démarrer avec Windows"),
            )
    }
}
impl Render for Library {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = w.viewport_size().width.as_f32();
        column()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .size_full()
            .bg(rgb(BG))
            .font_family("Segoe UI")
            .text_size(px(14.))
            .text_color(rgb(0xf5f5f7))
            .child(self.header(cx))
            .child(match (&self.options, &self.editor) {
                (Some(o), _) => self.options_view(o, cx),
                (None, Some(e)) => self.editor_view(e, width, cx),
                (None, None) => self.grid(width, cx),
            })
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
