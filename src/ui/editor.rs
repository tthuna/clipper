use super::*;
impl Library {
    pub(super) fn edit(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(c) = self.clips.get(index) else {
            return;
        };
        if c.duration <= 0 {
            notify(
                cx,
                if c.loaded {
                    "Durée indisponible"
                } else {
                    "Chargement du clip…"
                },
            );
            return;
        }
        self.listening = false;
        let line = Timeline::new(c.duration);
        let positions = line.strip_positions();
        let path = c.path.clone();
        let task = cx.background_spawn(async move {
            let _com = media::com_init().ok()?;
            let frames = media::thumbnails(&path, &positions, 160, 90).ok()?;
            Some(
                frames
                    .into_iter()
                    .filter_map(|b| picture(b, 160, 90))
                    .collect(),
            )
        });
        let strip_task = cx.spawn(async move |this, cx| {
            let frames = task.await;
            let _ = this.update(cx, |v, cx| {
                if let Some(e) = &mut v.editor {
                    e.strip = frames.unwrap_or_default();
                    cx.notify()
                }
            });
        });
        self.editor = Some(Editor {
            path: c.path.clone(),
            line,
            bounds: Rc::default(),
            strip: vec![],
            preview: c.poster.clone(),
            preview_task: None,
            _strip_task: Some(strip_task),
            busy: false,
            failed: false,
            playback: None,
            status: None,
        });
        self.preview(cx);
    }
    /// Plays the selection from the playhead, or pauses at the current frame.
    pub(super) fn toggle_play(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let output = cx.global::<AppState>().cfg.output_device.clone();
        let Some(e) = &mut self.editor else { return };
        if e.playback.take().is_some() || e.busy {
            cx.notify();
            return;
        }
        let line = &mut e.line;
        if line.head < line.start || line.head >= line.end - HNS / 20 {
            line.head = line.start;
        }
        let (player, mut frames) = crate::player::play(e.path.clone(), line.head, line.end, output);
        e.preview_task = None;
        let task = cx.spawn_in(window, async move |this, cx| {
            use futures::StreamExt;
            while let Some((time, bytes)) = frames.next().await {
                let Some(pic) = picture(bytes, crate::player::W, crate::player::H) else {
                    continue;
                };
                let alive = this.update_in(cx, |v, window, cx| {
                    if let Some(e) = &mut v.editor {
                        e.line.head = time.clamp(0, e.line.duration);
                        // Free the previous frame's GPU texture, or the atlas grows every frame.
                        if let Some(old) = e.preview.replace(pic) {
                            cx.drop_image(old, Some(window));
                        }
                        cx.notify()
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |v, cx| {
                if let Some(e) = &mut v.editor {
                    e.playback = None;
                    cx.notify()
                }
            });
        });
        e.playback = Some(Playback {
            _player: player,
            _task: task,
        });
        cx.notify()
    }
    fn preview(&mut self, cx: &mut Context<Self>) {
        let Some(e) = &mut self.editor else { return };
        let path = e.path.clone();
        let pos = e.line.preview_at();
        let task = cx.background_spawn(async move {
            let _com = media::com_init().ok()?;
            picture(media::thumbnail(&path, pos, 1280, 720).ok()?, 1280, 720)
        });
        // Replacing the task cancels the previous response, including after Back.
        e.preview_task = Some(cx.spawn(async move |this, cx| {
            let pic = task.await;
            let _ = this.update(cx, |v, cx| {
                if let Some(e) = &mut v.editor {
                    e.failed = pic.is_none();
                    e.preview = pic;
                    cx.notify()
                }
            });
        }));
        cx.notify();
    }
    fn export_trim(&mut self, cx: &mut Context<Self>) {
        let Some(e) = &mut self.editor else { return };
        if e.busy {
            return;
        }
        e.busy = true;
        e.status = None;
        e.playback = None;
        cx.notify();
        let (path, from, to) = (e.path.clone(), e.line.start, e.line.end);
        crate::log(&format!(
            "Export {} {:.2}s → {:.2}s",
            path.display(),
            from as f64 / HNS as f64,
            to as f64 / HNS as f64
        ));
        let task = cx.background_spawn(async move {
            let _com = media::com_init()?;
            let out = sys::unique(&format!("{}_trim", title(&path)));
            media::remux(&[media::Input::File(&path)], from, to, &out)?;
            Ok::<_, anyhow::Error>((sys::copy_file(&out), out))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let status = match result {
                Ok((copied, out)) => {
                    let name = out
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    let text = match copied {
                        Ok(()) => format!("Exporté et copié : {name}"),
                        Err(err) => format!("Exporté : {name} (copie impossible : {err})"),
                    };
                    Status::Exported(out, text)
                }
                Err(err) => Status::Failed(format!("Échec de l’export : {err:#}")),
            };
            cx.update(|cx| {
                notify(
                    cx,
                    match &status {
                        Status::Exported(out, text) => format!("{text} ({})", out.display()),
                        Status::Failed(text) => text.clone(),
                    },
                )
            });
            let _ = this.update(cx, |v, cx| {
                if matches!(status, Status::Exported(..)) {
                    v.refresh(cx)
                }
                if let Some(e) = &mut v.editor {
                    e.busy = false;
                    e.status = Some(status);
                }
                cx.notify()
            });
        })
        .detach()
    }
    pub(super) fn nudge(&mut self, right: bool, start: bool, end: bool, cx: &mut Context<Self>) {
        let Some(e) = &mut self.editor else { return };
        if e.busy || e.line.dragging() {
            return;
        }
        e.playback = None;
        let t = &mut e.line;
        let (target, time) = if start {
            (Target::Start, t.start)
        } else if end {
            (Target::End, t.end)
        } else {
            (Target::Head, t.head)
        };
        t.begin(target, time);
        t.finish(time.saturating_add(if right { HNS / 10 } else { -HNS / 10 }));
        self.preview(cx);
        cx.notify();
    }
    fn pointer(&mut self, x: Pixels, target: Option<Target>, up: bool, cx: &mut Context<Self>) {
        let Some(e) = &mut self.editor else { return };
        if e.busy || target.is_none() && !e.line.dragging() {
            return;
        }
        if target.is_some() {
            e.playback = None; // Grabbing the timeline pauses playback.
        }
        let bounds = e.bounds.get();
        let Some(t) = e.line.time_at(
            x.as_f32(),
            bounds.origin.x.as_f32(),
            bounds.size.width.as_f32(),
        ) else {
            return;
        };
        if let Some(target) = target {
            e.line.begin(target, t)
        } else if up {
            e.line.finish(t);
            self.preview(cx);
            return;
        } else {
            e.line.move_to(t)
        }
        cx.notify()
    }
    fn release(&mut self, ev: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.pointer(ev.position.x, None, true, cx)
    }
    fn ruler(&self, e: &Editor, width: f32, cx: &Context<Self>) -> Div {
        let t = &e.line;
        let a = t.fraction(t.start);
        let b = t.fraction(t.end);
        let bounds = e.bounds.clone();
        let step = t.step() * HNS;
        let mut ticks = div().relative().w_full().h(px(40.));
        let spacing = width * step as f32 / t.duration as f32;
        let stride = (46. / spacing).ceil().max(1.) as i64;
        for i in 0..=t.duration * 2 / step {
            let time = i * step / 2;
            let x = t.fraction(time);
            let major = i % 2 == 0;
            let mark = div()
                .absolute()
                .left(relative(x))
                .bottom(px(4.))
                .w(px(1.))
                .h(px(if major { 10. } else { 5. }))
                .bg(rgb(if major { self.ui.gray } else { self.ui.hover }));
            ticks = ticks.child(mark);
            if i % (stride * 2) == 0 {
                ticks = ticks.child(
                    div()
                        .absolute()
                        .left(relative(x))
                        .ml(px(if x < 0.02 {
                            0.
                        } else if x > 0.975 {
                            -34.
                        } else {
                            -14.
                        }))
                        .top(px(2.))
                        .text_size(px(12.))
                        .text_color(rgb(self.ui.gray))
                        .child(clock(time)),
                );
            }
        }
        let handle = |target: Target, f: f32| {
            let start = target == Target::Start;
            row()
                .absolute()
                .bottom_0()
                .left(relative(f))
                .ml(px(if start { -13. } else { -1. }))
                .w(px(14.))
                .h(px(68.))
                .justify_center()
                .bg(rgb(0xffcf43))
                .hover(|s| s.bg(rgb(0xffdf79)))
                .shadow_sm()
                .map(|el| {
                    if start {
                        el.rounded_l(px(7.))
                    } else {
                        el.rounded_r(px(7.))
                    }
                })
                .cursor(CursorStyle::ResizeLeftRight)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        v.pointer(ev.position.x, Some(target), false, cx)
                    }),
                )
                .child(div().w(px(2.)).h(px(15.)).rounded_full().bg(rgb(0x392702)))
        };
        let strip = div()
            .relative()
            .w_full()
            .h(px(68.))
            .rounded(px(7.))
            .overflow_hidden()
            .bg(rgb(self.ui.control))
            .child(
                canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(div().flex().size_full().children(e.strip.iter().map(|p| {
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .child(img(p.clone()).size_full().object_fit(ObjectFit::Cover))
            })))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .h_full()
                    .w(relative(a))
                    .bg(rgba(0x040407ac)),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .h_full()
                    .w(relative(1. - b))
                    .bg(rgba(0x040407ac)),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(relative(a))
                    .w(relative(b - a))
                    .h_full()
                    .border_y_2()
                    .border_color(rgb(0xffcf43)),
            );
        column()
            .relative()
            .w_full()
            .cursor(CursorStyle::Crosshair)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, ev: &MouseDownEvent, _, cx| {
                    v.pointer(ev.position.x, Some(Target::Head), false, cx)
                }),
            )
            .child(ticks)
            .child(strip)
            .child(handle(Target::Start, a))
            .child(handle(Target::End, b))
            .child(
                div()
                    .absolute()
                    .left(relative(t.fraction(t.head)))
                    .ml(px(-1.))
                    .bottom_0()
                    .h(px(114.))
                    .w(px(2.))
                    .bg(rgb(0xff5353))
                    .shadow_sm()
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(-4.))
                            .size(px(10.))
                            .rounded_full()
                            .bg(rgb(0xff5353))
                            .shadow_sm(),
                    ),
            )
    }
    pub(super) fn editor_view(&self, e: &Editor, width: f32, cx: &Context<Self>) -> AnyElement {
        let line = &e.line;
        column()
            .bg(rgb(self.ui.bg))
            .flex_1()
            .min_h_0()
            .on_mouse_move(cx.listener(|v, ev: &MouseMoveEvent, _, cx| {
                v.pointer(ev.position.x, None, !ev.dragging(), cx)
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::release))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release))
            .child(
                row()
                    .flex_none()
                    .h(px(60.))
                    .px(px(24.))
                    .gap(px(18.))
                    .child(self.ui.button("back", "←  Retour").on_click(cx.listener(
                        |v, _, _, cx| {
                            if !v.editor.as_ref().is_some_and(|e| e.busy) {
                                v.editor = None;
                                cx.notify()
                            }
                        },
                    )))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .child(title(&e.path)),
                    ),
            )
            .child(
                row()
                    .min_h_0()
                    .flex_1()
                    .mx(px(24.))
                    .rounded(px(16.))
                    .overflow_hidden()
                    .bg(rgb(0x070708))
                    .shadow_sm()
                    .justify_center()
                    .map(|el| {
                        if let Some(p) = &e.preview {
                            el.child(
                                img(p.clone())
                                    .size_full()
                                    .rounded(px(16.))
                                    .object_fit(ObjectFit::Contain),
                            )
                        } else {
                            el.text_color(rgb(0xc4cbd6)).child(if e.failed {
                                "Aperçu indisponible"
                            } else {
                                "Chargement…"
                            })
                        }
                    }),
            )
            .child(
                row()
                    .px(px(24.))
                    .flex_none()
                    .h(px(62.))
                    .gap(px(6.))
                    .justify_between()
                    .child(
                        row()
                            .gap(px(9.))
                            .child(
                                self.ui
                                    .button(
                                        "play",
                                        if e.playback.is_some() {
                                            "❚❚  Pause"
                                        } else {
                                            "▶  Lire"
                                        },
                                    )
                                    .w(px(96.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .on_click(cx.listener(|v, _, w, cx| v.toggle_play(w, cx))),
                            )
                            .child(
                                div()
                                    .text_color(rgb(self.ui.accent))
                                    .child(precise(line.head)),
                            )
                            .child(
                                div()
                                    .text_color(rgb(self.ui.gray))
                                    .child(format!("/  {}", clock(line.duration))),
                            ),
                    )
                    .child(
                        row()
                            .text_size(px(13.))
                            .text_color(rgb(self.ui.gray))
                            .child(format!(
                                "{}   →   {}",
                                precise(line.start),
                                precise(line.end)
                            )),
                    )
                    .child(
                        self.ui
                            .primary(
                                "export",
                                if e.busy {
                                    "Export en cours…"
                                } else {
                                    "Exporter la découpe"
                                },
                            )
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(e.busy, |s| s.opacity(0.65).cursor_default())
                            .on_click(cx.listener(|v, _, _, cx| v.export_trim(cx))),
                    ),
            )
            .when_some(e.status.as_ref(), |el, status| {
                let (color, text, out) = match status {
                    Status::Exported(out, text) => (self.ui.green, text.clone(), Some(out.clone())),
                    Status::Failed(text) => (self.ui.red, text.clone(), None),
                };
                el.child(
                    row()
                        .flex_none()
                        .px(px(24.))
                        .pb(px(10.))
                        .gap(px(12.))
                        .child(div().flex_1().truncate().text_color(rgb(color)).child(text))
                        .when_some(out, |el, out| {
                            el.child(
                                self.ui
                                    .button("reveal", "Afficher dans l’Explorateur")
                                    .on_click(move |_, _, cx| reveal(&out, cx)),
                            )
                        }),
                )
            })
            .child(
                div()
                    .flex_none()
                    .px(px(36.))
                    .pt(px(10.))
                    .pb(px(16.))
                    .bg(rgb(self.ui.panel))
                    .child(self.ruler(e, width - 72., cx))
                    .child(
                        row()
                            .mt(px(10.))
                            .justify_between()
                            .text_size(px(12.))
                            .text_color(rgb(self.ui.gray))
                            .child(
                                "← →   Lecture ±0,1 s     ·     Maj   Début     ·     Ctrl   Fin",
                            )
                            .child(
                                div().font_weight(FontWeight::SEMIBOLD).child(format!(
                                    "Sélection  {}",
                                    precise(line.end - line.start)
                                )),
                            ),
                    ),
            )
            .into_any_element()
    }
}
