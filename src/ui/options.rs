use super::*;
use crate::audio::{self, OFF};
use windows::Win32::Media::Audio::{eCapture, eRender};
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
        let mut choices = vec![(String::new(), "Réglage Windows par défaut".to_string())];
        choices.extend(devices.iter().cloned());
        // Keep a chosen device visible even while it is unplugged.
        if !selected.is_empty() && selected != OFF && !devices.iter().any(|(id, _)| id == selected)
        {
            choices.push((selected.to_string(), "Appareil déconnecté".to_string()));
        }
        choices.push((OFF.to_string(), "Désactivé".to_string()));
        column()
            .gap(px(4.))
            .children(choices.into_iter().enumerate().map(|(i, (id, name))| {
                let active = id == selected;
                self.ui
                    .interactive(row().id((if input { "input" } else { "output" }, i)))
                    .map(|el| options.list.track(base + i, el))
                    .h(px(42.))
                    .px(px(12.))
                    .rounded(px(10.))
                    .when(active, |s| {
                        s.bg(rgb(self.ui.tint))
                            .text_color(rgb(self.ui.accent))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(name == "Appareil déconnecté", |s| {
                        s.text_color(rgb(self.ui.red))
                    })
                    .child(
                        div()
                            .w(px(16.))
                            .text_color(rgb(self.ui.accent))
                            .child(if active { "✓" } else { "" }),
                    )
                    .child(div().truncate().child(name))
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
    pub(super) fn options_view(&self, o: &AudioOptions, cx: &Context<Self>) -> AnyElement {
        let cfg = &cx.global::<AppState>().cfg;
        let section = |heading: &'static str, help: &'static str, list: Div| {
            self.ui
                .surface()
                .flex_1()
                .min_w(px(280.))
                .gap(px(10.))
                .p(px(18.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(16.))
                        .child(heading),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(self.ui.gray))
                        .child(help),
                )
                .child(list)
        };
        column()
            .bg(rgb(self.ui.bg))
            .flex_1()
            .min_h_0()
            .child(
                row()
                    .flex_none()
                    .h(px(72.))
                    .px(px(24.))
                    .gap(px(18.))
                    .child(
                        self.ui
                            .button("options-back", "←  Retour")
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.options = None;
                                cx.notify()
                            })),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(23.))
                            .child("Options audio"),
                    ),
            )
            .child(
                div()
                    .id("options-scroll")
                    .track_scroll(&o.list.scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pt(px(6.))
                    .px(px(24.))
                    .pb(px(24.))
                    .map(|el| {
                        if let Some(e) = &o.error {
                            el.text_color(rgb(self.ui.red)).child(e.clone())
                        } else if !o.loaded {
                            el.text_color(rgb(self.ui.gray))
                                .child("Recherche des appareils…")
                        } else {
                            el.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(16.))
                                    .child(section(
                                        "Sortie audio",
                                        "Pour la capture du son du PC et la lecture des clips.",
                                        self.device_list(o, false, &cfg.output_device, cx),
                                    ))
                                    .child(section(
                                        "Entrée micro",
                                        "Votre voix sera mixée avec le son du PC.",
                                        self.device_list(o, true, &cfg.input_device, cx),
                                    )),
                            )
                        }
                    }),
            )
            .into_any_element()
    }
}
