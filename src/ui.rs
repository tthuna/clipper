//! The on-demand GPUI window: clip list, trim, settings.

use crate::config::clips_dir;
use crate::media::{self, HNS};
use crate::{AppState, notify, sys};
use gpui::prelude::*;
use gpui::{
    App, ClickEvent, Context, Div, FocusHandle, KeyDownEvent, MouseButton, RenderImage, SharedString, Stateful,
    Window, div, img, px, rgb,
};
use std::path::PathBuf;
use std::sync::Arc;

const THUMB_W: u32 = 320;
const THUMB_H: u32 = 180;

#[derive(Clone)]
pub struct Clip {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub secs: u32,
}

struct Trim {
    start: u32,
    end: u32,
    thumb_start: Option<Arc<RenderImage>>,
    thumb_end: Option<Arc<RenderImage>>,
}

pub struct MainView {
    clips: Vec<Clip>,
    selected: Option<usize>,
    trim: Option<Trim>,
    capturing_key: bool,
    focus: FocusHandle,
    status: SharedString,
}

fn load_clips() -> Vec<Clip> {
    media::com_init();
    let mut clips: Vec<Clip> = std::fs::read_dir(clips_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("mp4")))
        .map(|e| {
            let path = e.path();
            Clip {
                name: path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
                size: e.metadata().map(|m| m.len()).unwrap_or(0),
                secs: media::duration(&path).map(|d| ((d + HNS / 2) / HNS) as u32).unwrap_or(0),
                path,
            }
        })
        .collect();
    clips.sort_by(|a, b| b.name.cmp(&a.name)); // names are timestamps: newest first
    clips
}

fn button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(gpui::ElementId::Name(id.into()))
        .px_3()
        .py_1()
        .rounded_md()
        .bg(rgb(0x3f3f46))
        .hover(|s| s.bg(rgb(0x52525b)))
        .active(|s| s.bg(rgb(0x71717a)))
        .cursor_pointer()
        .child(label.into())
}

pub fn pretty_hotkey(s: &str) -> String {
    s.split('+')
        .map(|p| {
            let mut c = p.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        })
        .collect::<Vec<String>>()
        .join("+")
}

impl MainView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let view = Self {
            clips: Vec::new(),
            selected: None,
            trim: None,
            capturing_key: false,
            focus: cx.focus_handle(),
            status: "".into(),
        };
        view.focus.focus(window, cx);
        view.refresh(cx);
        view
    }

    pub fn refresh(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let clips = cx.background_spawn(async move { load_clips() }).await;
            let _ = this.update(cx, |this, cx| {
                let selected_path = this.selected.and_then(|i| this.clips.get(i)).map(|c| c.path.clone());
                this.clips = clips;
                this.selected = selected_path.and_then(|p| this.clips.iter().position(|c| c.path == p));
                if this.selected.is_none() {
                    this.trim = None;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(clip) = self.clips.get(ix) else { return };
        self.selected = Some(ix);
        self.trim = Some(Trim { start: 0, end: clip.secs.max(1), thumb_start: None, thumb_end: None });
        self.load_thumb(true, cx);
        self.load_thumb(false, cx);
        cx.notify();
    }

    fn load_thumb(&self, start: bool, cx: &mut Context<Self>) {
        let (Some(clip), Some(trim)) = (self.selected.and_then(|i| self.clips.get(i)), self.trim.as_ref()) else {
            return;
        };
        let path = clip.path.clone();
        // End thumbnail shows the last frame kept, just before the end mark.
        let pos = if start { trim.start as i64 * HNS } else { (trim.end as i64 * HNS - HNS / 10).max(0) };
        cx.spawn(async move |this, cx| {
            let pixels = cx
                .background_spawn(async move {
                    media::com_init();
                    media::thumbnail(&path, pos, THUMB_W, THUMB_H).ok()
                })
                .await;
            let image = pixels
                .and_then(|p| image::RgbaImage::from_raw(THUMB_W, THUMB_H, p))
                .map(|buf| Arc::new(RenderImage::new(vec![image::Frame::new(buf)])));
            let _ = this.update(cx, |this, cx| {
                if let Some(t) = this.trim.as_mut() {
                    if start {
                        t.thumb_start = image;
                    } else {
                        t.thumb_end = image;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn set_mark(&mut self, second: u32, start: bool, cx: &mut Context<Self>) {
        let Some(t) = self.trim.as_mut() else { return };
        if start {
            t.start = second.min(t.end.saturating_sub(1));
        } else {
            t.end = (second + 1).max(t.start + 1);
        }
        self.load_thumb(start, cx);
        cx.notify();
    }

    fn export_trim(&mut self, cx: &mut Context<Self>) {
        let (Some(clip), Some(t)) = (self.selected.and_then(|i| self.clips.get(i)), self.trim.as_ref()) else {
            return;
        };
        let src = clip.path.clone();
        let out = src.with_file_name(format!("{}_trim.mp4", sys::timestamp_name("Clip")));
        let (from, to) = (t.start as i64 * HNS, t.end as i64 * HNS);
        self.status = "Export en cours…".into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    media::com_init();
                    let input = media::Input { reader: media::reader_from_path(&src)?, offset: 0 };
                    media::remux(&[input], from, to, &out).map(|_| out)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.status = match result {
                    Ok(out) => {
                        let copied = sys::copy_file(&out);
                        notify(cx, "Découpe prête", if copied { "Copiée dans le presse-papier" } else { "Enregistrée" });
                        "Découpe exportée et copiée.".into()
                    }
                    Err(e) => format!("Échec de l'export : {e}").into(),
                };
                this.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.capturing_key {
            return;
        }
        let k = &ev.keystroke;
        if k.key == "escape" {
            self.capturing_key = false;
            cx.notify();
            return;
        }
        let m = &k.modifiers;
        let is_fkey = k.key.len() > 1 && k.key.starts_with('f') && k.key[1..].parse::<u8>().is_ok();
        if !(m.control || m.alt || m.shift || m.platform || is_fkey) {
            self.status = "Ajoute Ctrl, Alt ou Shift (ou une touche F1–F24).".into();
            cx.notify();
            return;
        }
        let mut parts = Vec::new();
        for (on, name) in [(m.control, "ctrl"), (m.alt, "alt"), (m.shift, "shift"), (m.platform, "super")] {
            if on {
                parts.push(name.to_string());
            }
        }
        parts.push(k.key.clone());
        let hotkey = parts.join("+");
        let ok = cx.global::<AppState>().tray.set_hotkey(&hotkey);
        if ok {
            let state = cx.global_mut::<AppState>();
            state.config.hotkey = hotkey.clone();
            state.config.save();
            self.status = format!("Raccourci : {}", pretty_hotkey(&hotkey)).into();
        } else {
            self.status = format!("{} est invalide ou déjà pris.", pretty_hotkey(&hotkey)).into();
        }
        self.capturing_key = false;
        cx.notify();
    }

    fn change_setting(&mut self, f: impl FnOnce(&mut crate::config::Config), cx: &mut Context<Self>) {
        let state = cx.global_mut::<AppState>();
        f(&mut state.config);
        state.config.save();
        if let Some(r) = &state.recorder {
            r.set_settings(state.config.bitrate_mbps, state.config.buffer_secs);
        }
        cx.notify();
    }

    fn render_clip(&self, ix: usize, clip: &Clip, cx: &mut Context<Self>) -> gpui::AnyElement {
        let selected = self.selected == Some(ix);
        let path = clip.path.clone();
        let path2 = clip.path.clone();
        div()
            .id(ix)
            .flex()
            .items_center()
            .gap_2()
            .p_2()
            .rounded_md()
            .bg(rgb(if selected { 0x3b3b55 } else { 0x27272a }))
            .hover(|s| s.bg(rgb(0x34343c)))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.select(ix, cx)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .child(div().text_sm().child(clip.name.clone()))
                    .child(div().text_xs().text_color(rgb(0xa1a1aa)).child(format!(
                        "{} s · {:.1} Mo",
                        clip.secs,
                        clip.size as f64 / 1_000_000.0
                    ))),
            )
            .child(button(format!("copy{ix}"), "Copier").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.status = if sys::copy_file(&path) { "Clip copié.".into() } else { "Copie impossible.".into() };
                cx.notify();
            })))
            .child(button(format!("del{ix}"), "Suppr").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if sys::recycle(&path2) {
                    this.status = "Clip mis à la corbeille.".into();
                    if this.selected == Some(ix) {
                        this.selected = None;
                        this.trim = None;
                    }
                }
                this.refresh(cx);
            })))
            .into_any_element()
    }

    fn render_trim(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(t) = self.trim.as_ref() else {
            return div().text_color(rgb(0xa1a1aa)).child("Sélectionne un clip pour le découper.");
        };
        let secs = self.selected.and_then(|i| self.clips.get(i)).map_or(1, |c| c.secs.max(1));
        let thumb = |label: String, image: Option<Arc<RenderImage>>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_sm().child(label))
                .child(match image {
                    Some(i) => img(i).w(px(THUMB_W as f32)).h(px(THUMB_H as f32)).into_any_element(),
                    None => div().w(px(THUMB_W as f32)).h(px(THUMB_H as f32)).bg(rgb(0x000000)).into_any_element(),
                })
        };
        let bar = div().flex().h(px(28.)).w_full().gap(px(1.)).children((0..secs).map(|s| {
            let inside = s >= t.start && s < t.end;
            div()
                .id(("sec", s as usize))
                .flex_1()
                .h_full()
                .bg(rgb(if inside { 0x6366f1 } else { 0x3f3f46 }))
                .hover(|st| st.opacity(0.8))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| this.set_mark(s, true, cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| this.set_mark(s, false, cx)))
        }));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(thumb(format!("Début : {} s", t.start), t.thumb_start.clone()))
                    .child(thumb(format!("Fin : {} s", t.end), t.thumb_end.clone())),
            )
            .child(bar)
            .child(div().text_xs().text_color(rgb(0xa1a1aa)).child(format!(
                "Clic gauche = début, clic droit = fin. Durée gardée : {} s. Coupe précise à ~1 s, sans réencodage.",
                t.end - t.start
            )))
            .child(
                div().flex().child(
                    button("export", "Exporter la découpe")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.export_trim(cx))),
                ),
            )
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let cfg = cx.global::<AppState>().config.clone();
        let stepper = |id: &'static str, label: String, dec: fn(&mut crate::config::Config), inc: fn(&mut crate::config::Config), cx: &mut Context<Self>| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(button(format!("{id}-"), "−").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.change_setting(dec, cx))))
                .child(label)
                .child(button(format!("{id}+"), "+").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.change_setting(inc, cx))))
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_4()
            .pt_3()
            .border_t_1()
            .border_color(rgb(0x3f3f46))
            .child(stepper(
                "buf",
                format!("Buffer : {} s", cfg.buffer_secs),
                |c| c.buffer_secs = c.buffer_secs.saturating_sub(5).max(5),
                |c| c.buffer_secs = (c.buffer_secs + 5).min(300),
                cx,
            ))
            .child(stepper(
                "rate",
                format!("Débit : {} Mb/s", cfg.bitrate_mbps),
                |c| c.bitrate_mbps = c.bitrate_mbps.saturating_sub(1).max(1),
                |c| c.bitrate_mbps = (c.bitrate_mbps + 1).min(50),
                cx,
            ))
            .child(
                button(
                    "hotkey",
                    if self.capturing_key {
                        "Appuie sur une touche… (Échap annule)".to_string()
                    } else {
                        format!("Raccourci clip : {}", pretty_hotkey(&cfg.hotkey))
                    },
                )
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.capturing_key = true;
                    this.focus.focus(window, cx);
                    cx.notify();
                })),
            )
            .child(
                button("autostart", format!("[{}] Démarrer avec Windows", if cfg.autostart { "x" } else { " " }))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.change_setting(
                            |c| {
                                c.autostart = !c.autostart;
                                sys::set_autostart(c.autostart);
                            },
                            cx,
                        )
                    })),
            )
    }
}

impl Render for MainView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let recording = cx.global::<AppState>().recorder.is_some();
        let clips = self.clips.clone();
        let rows: Vec<_> = clips.iter().enumerate().map(|(i, c)| self.render_clip(i, c, cx)).collect();
        let list = div()
            .id("clips")
            .flex()
            .flex_col()
            .gap_1()
            .w(px(380.))
            .h_full()
            .overflow_y_scroll()
            .children(rows)
            .when(self.clips.is_empty(), |d| {
                d.child(div().text_color(rgb(0xa1a1aa)).child("Aucun clip. Appuie sur ton raccourci en jeu."))
            });
        div()
            .key_context("Clipper")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .flex()
            .flex_col()
            .size_full()
            .gap_3()
            .p_4()
            .bg(rgb(0x18181b))
            .text_color(rgb(0xf4f4f5))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().text_xl().child("Clipper"))
                    .child(div().text_sm().text_color(rgb(if recording { 0x4ade80 } else { 0xf87171 })).child(
                        if recording { "● Buffer actif" } else { "● Capture indisponible" },
                    ))
                    .child(div().flex_1())
                    .child(button("folder", "Ouvrir le dossier").on_click(|_: &ClickEvent, _, cx: &mut App| {
                        cx.open_with_system(&clips_dir());
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_4()
                    .child(list)
                    .child(div().flex_1().child(self.render_trim(cx))),
            )
            .child(div().text_sm().text_color(rgb(0xa1a1aa)).child(self.status.clone()))
            .child(self.render_settings(cx))
    }
}
