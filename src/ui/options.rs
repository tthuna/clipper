use super::*;
use crate::audio::{self, OFF};
use windows::Win32::Media::Audio::{eCapture, eRender};
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Section {
    #[default]
    Capture,
    Audio,
    General,
}
impl Library {
    pub(super) fn open_options(&mut self, cx: &mut Context<Self>) {
        self.listening = false;
        let task = cx.background_spawn(async {
            let _com = media::com_init()?;
            Ok::<_, anyhow::Error>((audio::devices(eRender)?, audio::devices(eCapture)?))
        });
        let task = cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                if let Some(o) = &mut v.options {
                    o.loaded = true;
                    match result {
                        Ok((outputs, inputs)) => {
                            o.outputs = outputs;
                            o.inputs = inputs;
                        }
                        Err(e) => o.error = Some(e.to_string()),
                    }
                    cx.notify()
                }
            });
        });
        self.options = Some(AudioOptions {
            _task: Some(task),
            ..Default::default()
        });
        cx.notify()
    }
    fn device_list(
        &self,
        options: &AudioOptions,
        input: bool,
        selected: &str,
        cx: &Context<Self>,
    ) -> Div {
        let (devices, base) = if input {
            (&options.inputs, options.outputs.len() + 3)
        } else {
            (&options.outputs, 0)
        };
        let mut choices = vec![(String::new(), "Windows default".to_string())];
        choices.extend(devices.iter().cloned());
        // Keep a chosen device visible even while it is unplugged.
        if !selected.is_empty() && selected != OFF && !devices.iter().any(|(id, _)| id == selected)
        {
            choices.push((selected.to_string(), "Device disconnected".to_string()));
        }
        choices.push((OFF.to_string(), "Off".to_string()));
        column()
            .gap(px(4.))
            .children(choices.into_iter().enumerate().map(|(i, (id, name))| {
                let active = id == selected;
                self.ui
                    .interactive(row().id((if input { "input" } else { "output" }, i)))
                    .map(|el| options.list.track(base + i, el))
                    .h(px(42.))
                    .px(px(14.))
                    .rounded_full()
                    .when(active, |s| {
                        s.bg(rgb(self.ui.tint))
                            .text_color(rgb(self.ui.accent))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(name == "Device disconnected", |s| {
                        s.text_color(rgb(self.ui.red))
                    })
                    .child(
                        symbol(if active { "\u{e73e}" } else { "" })
                            .flex_none()
                            .w(px(16.))
                            .text_size(px(14.)),
                    )
                    .child(div().min_w_0().truncate().child(name))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        let id = id.clone();
                        v.configure(
                            |c| {
                                if input {
                                    c.input_device = id
                                } else {
                                    c.output_device = id
                                }
                            },
                            cx,
                        )
                    }))
            }))
    }
    /// One setting: what it does on the left, its control on the right.
    fn setting(&self, label: &'static str, help: impl Into<SharedString>) -> Div {
        row().justify_between().gap(px(24.)).px(px(20.)).py(px(16.)).child(
            column()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(self.ui.gray))
                        .child(help.into()),
                ),
        )
    }
    fn stepper(
        &self,
        id: &'static str,
        value: String,
        change: fn(&mut Config, i32),
        cx: &Context<Self>,
    ) -> Div {
        let step = |delta: i32, glyph| {
            self.ui
                .round((id, (delta + 1) as usize), glyph, 34., false)
                .on_click(cx.listener(move |v, _, _, cx| v.configure(|c| change(c, delta), cx)))
        };
        row()
            .flex_none()
            .gap(px(6.))
            .child(step(-1, "\u{e738}"))
            .child(
                div()
                    .w(px(72.))
                    .text_center()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(value),
            )
            .child(step(1, "\u{e710}"))
    }
    fn capture_section(&self, cfg: &Config, cx: &Context<Self>) -> Div {
        let line = || div().h(px(1.)).mx(px(20.)).bg(rgb(self.ui.control));
        self.ui
            .surface()
            .child(
                self.setting(
                    "Clip shortcut",
                    "Also works while you play.",
                )
                .child(
                    row()
                        .flex_none()
                        .gap(px(12.))
                        .when(!self.listening, |el| el.child(self.ui.keys(&cfg.hotkey)))
                        .child(
                            self.ui
                                .button(
                                    "capture-key",
                                    if self.listening {
                                        "Press a key…"
                                    } else {
                                        "Change"
                                    },
                                )
                                .when(self.listening, |el| {
                                    el.bg(rgb(self.ui.tint)).text_color(rgb(self.ui.accent))
                                })
                                .on_click(cx.listener(|v, _, w, cx| {
                                    v.focus.focus(w, cx);
                                    v.listening = true;
                                    cx.notify()
                                })),
                        ),
                ),
            )
            .child(line())
            .child(
                self.setting(
                    "Clip duration",
                    "Gameplay kept from before you press the shortcut.",
                )
                .child(self.stepper(
                    "buffer",
                    format!("{} s", cfg.buffer_secs),
                    |c, d| c.buffer_secs = (c.buffer_secs as i32 + d * 5).clamp(5, 300) as _,
                    cx,
                )),
            )
            .child(line())
            .child(
                self.setting(
                    "Video bitrate",
                    "Higher values give a sharper picture and a larger file.",
                )
                .child(self.stepper(
                    "bitrate",
                    format!("{} Mb/s", cfg.bitrate),
                    |c, d| c.bitrate = (c.bitrate as i32 + d).clamp(1, 50) as _,
                    cx,
                )),
            )
    }
    fn audio_section(&self, o: &AudioOptions, cfg: &Config, cx: &Context<Self>) -> Div {
        if let Some(e) = &o.error {
            return div().text_color(rgb(self.ui.red)).child(e.clone());
        }
        if !o.loaded {
            return div()
                .text_color(rgb(self.ui.gray))
                .child("Looking for devices…");
        }
        let group = |label, help: &'static str, list: Div| {
            self.ui
                .surface()
                .child(self.setting(label, help))
                .child(list.px(px(8.)).pb(px(10.)))
        };
        column()
            .gap(px(16.))
            .child(group(
                "Audio output",
                "Used to record PC sound and play clips.",
                self.device_list(o, false, &cfg.output_device, cx),
            ))
            .child(group(
                "Microphone",
                "Your voice is mixed with the PC sound.",
                self.device_list(o, true, &cfg.input_device, cx),
            ))
    }
    fn general_section(&self, cfg: &Config, cx: &Context<Self>) -> Div {
        let startup = self
            .ui
            .interactive(
                self.setting(
                    "Start with Windows",
                    "Clipper starts when you sign in.",
                )
                .id("startup")
                .rounded(px(15.)),
            )
            .on_click(
                cx.listener(|v, _, _, cx| v.configure(|c| c.autostart = !c.autostart, cx)),
            )
            .child(
                row()
                    .flex_none()
                    .rounded_full()
                    .w(px(40.))
                    .h(px(24.))
                    .px(px(3.))
                    .bg(rgb(if cfg.autostart {
                        self.ui.accent
                    } else {
                        0x5c5c5c
                    }))
                    .child(
                        div()
                            .relative()
                            .left(px(16. * self.ui.knob))
                            .size(px(18.))
                            .rounded_full()
                            .shadow_sm()
                            .bg(rgb(if cfg.autostart { 0x050505 } else { 0xffffff })),
                    ),
            );
        let swatches = design::ACCENTS.into_iter().enumerate().map(|(i, (name, color))| {
            self.ui
                .swatch(("accent", i), color, color == self.ui.accent)
                .on_click(cx.listener(move |v, _, _, cx| v.configure(|c| c.accent = name.into(), cx)))
        });
        self.ui
            .surface()
            .child(startup)
            .child(div().h(px(1.)).mx(px(20.)).bg(rgb(self.ui.control)))
            .child(self.setting(
                "Accent color",
                "Used for the logo, selections, timeline and main buttons.",
            ))
            .child(row().flex_wrap().gap(px(10.)).px(px(20.)).pb(px(20.)).children(swatches))
    }
    pub(super) fn options_view(
        &self,
        o: &AudioOptions,
        width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let cfg = &cx.global::<AppState>().cfg;
        let tab = |section: Section, id: &'static str, glyph, label: &'static str| {
            let active = o.section == section;
            self.ui
                .interactive(row().id(id))
                .h(px(40.))
                .px(px(12.))
                .gap(px(12.))
                .rounded(px(12.))
                .text_color(rgb(if active { self.ui.ink } else { self.ui.gray }))
                .when(active, |s| {
                    s.bg(rgb(self.ui.control)).font_weight(FontWeight::SEMIBOLD)
                })
                .child(symbol(glyph))
                .child(label)
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.listening = false;
                    if let Some(o) = &mut v.options {
                        o.section = section;
                        o.list.scroll.set_offset(point(px(0.), px(0.)));
                    }
                    cx.notify()
                }))
        };
        let (heading, content) = match o.section {
            Section::Capture => ("Capture", self.capture_section(cfg, cx)),
            Section::Audio => ("Audio", self.audio_section(o, cfg, cx)),
            Section::General => ("General", self.general_section(cfg, cx)),
        };
        row()
            .items_start()
            .gap_0()
            .bg(rgb(self.ui.bg))
            .flex_1()
            .min_h_0()
            .child(
                column()
                    .flex_none()
                    .w(px(if width < 800. { 160. } else { 220. }))
                    .h_full()
                    .px(px(12.))
                    .pt(px(24.))
                    .gap(px(4.))
                    .bg(rgb(self.ui.rail))
                    .child(
                        div()
                            .px(px(12.))
                            .pb(px(16.))
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(20.))
                            .child("Settings"),
                    )
                    .child(tab(Section::Capture, "tab-capture", "\u{e714}", "Capture"))
                    .child(tab(Section::Audio, "tab-audio", "\u{e767}", "Audio"))
                    .child(tab(Section::General, "tab-general", "\u{e770}", "General")),
            )
            .child(
                div()
                    .id("options-scroll")
                    .track_scroll(&o.list.scroll)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .px(px(24.))
                    .pt(px(24.))
                    .pb(px(32.))
                    .child(
                        column()
                            .w_full()
                            .max_w(px(760.))
                            .mx_auto()
                            .gap(px(16.))
                            .child(
                                div()
                                    .font_weight(FontWeight::BOLD)
                                    .text_size(px(26.))
                                    .child(heading),
                            )
                            .child(content),
                    ),
            )
            .into_any_element()
    }
}
