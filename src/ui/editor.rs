use super::*;
/// Width of the action panel, in logical pixels.
fn panel_width(page: f32) -> f32 {
    if page < 800. { 260. } else { 320. }
}
impl Library {
    pub(super) fn edit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.clips.get(index) else {
            return;
        };
        if c.duration <= 0 {
            notify(
                cx,
                if c.loaded {
                    "Duration unavailable"
                } else {
                    "Loading clip…"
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
        let (scrub, mut frames) = crate::scrub::spawn(c.path.clone(), c.duration);
        let want = Some(line.preview_at());
        scrub.request(line.preview_at());
        let preview_task = cx.spawn_in(window, async move |this, cx| {
            use futures::StreamExt;
            while let Some((pos, bytes)) = frames.next().await {
                let Some(pic) = picture(bytes, crate::player::W, crate::player::H) else {
                    continue;
                };
                let alive = this.update_in(cx, |v, window, cx| {
                    if let Some(e) = &mut v.editor
                        && e.playback.is_none()
                        && e.want == Some(pos)
                    {
                        e.failed = false;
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
            // The decoder gave up: no frame will come.
            let _ = this.update(cx, |v, cx| {
                if let Some(e) = &mut v.editor
                    && e.preview.is_none()
                {
                    e.failed = true;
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
            scrub,
            want,
            _preview_task: preview_task,
            _strip_task: Some(strip_task),
            busy: false,
            failed: false,
            playback: None,
            status: None,
        });
    }
    pub(super) fn close_editor(&mut self, cx: &mut Context<Self>) {
        if !self.editor.as_ref().is_some_and(|e| e.busy) {
            self.editor = None;
        }
        cx.notify()
    }
    /// Index of the clip before or after the open one.
    fn neighbor(&self, next: bool) -> Option<usize> {
        let e = self.editor.as_ref().filter(|e| !e.busy)?;
        let i = self.clips.iter().position(|c| c.path == e.path)?;
        let i = if next { i + 1 } else { i.checked_sub(1)? };
        (i < self.clips.len()).then_some(i)
    }
    fn seek(&mut self, time: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = &mut self.editor else { return };
        if e.busy || e.line.dragging() {
            return;
        }
        e.playback = None;
        e.line.begin(Target::Head, time);
        e.line.finish(time);
        self.show(window, cx);
        cx.notify()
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
        // A frame still being decoded must not replace the paused image later.
        e.want = None;
        let (player, mut frames) =
            crate::player::play(e.path.clone(), line.head, line.end, Some(output));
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
                        Ok(()) => format!("Exported and copied: {name}"),
                        Err(err) => format!("Exported: {name} (copy failed: {err})"),
                    };
                    Status::Exported(out, text)
                }
                Err(err) => Status::Failed(format!("Export failed: {err:#}")),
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
    /// Shows the proxy frame at once, then the exact one when it is decoded.
    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = &mut self.editor else { return };
        let pos = e.line.preview_at();
        e.want = Some(pos);
        e.scrub.request(pos);
        if let Some(pic) = e
            .scrub
            .draft(pos)
            .and_then(|b| picture(b, crate::scrub::DW, crate::scrub::DH))
        {
            e.failed = false;
            if let Some(old) = e.preview.replace(pic) {
                cx.drop_image(old, Some(window));
            }
        }
    }
    pub(super) fn nudge(
        &mut self,
        right: bool,
        start: bool,
        end: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        self.show(window, cx);
        cx.notify();
    }
    fn pointer(
        &mut self,
        x: Pixels,
        target: Option<Target>,
        up: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
            e.line.finish(t)
        } else {
            e.line.move_to(t)
        }
        self.show(window, cx);
        cx.notify()
    }
    fn release(&mut self, ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.pointer(ev.position.x, None, true, window, cx)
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
                            8.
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
                .bg(rgb(self.ui.accent))
                .hover(|s| s.bg(rgb(design::shade(self.ui.accent, 86))))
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
                    cx.listener(move |v, ev: &MouseDownEvent, w, cx| {
                        cx.stop_propagation();
                        v.pointer(ev.position.x, Some(target), false, w, cx)
                    }),
                )
                .child(div().w(px(2.)).h(px(15.)).rounded_full().bg(rgb(self.ui.tint)))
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
                    .border_color(rgb(self.ui.accent)),
            );
        column()
            .relative()
            .w_full()
            .cursor(CursorStyle::Crosshair)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, ev: &MouseDownEvent, w, cx| {
                    v.pointer(ev.position.x, Some(Target::Head), false, w, cx)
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
                    .bg(rgb(0xffffff))
                    .shadow_sm()
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(-4.))
                            .size(px(10.))
                            .rounded_full()
                            .bg(rgb(0xffffff))
                            .shadow_sm(),
                    ),
            )
    }
    fn panel(&self, e: &Editor, width: f32, cx: &Context<Self>) -> Div {
        let line = &e.line;
        let trimmed = line.start > 0 || line.end < line.duration;
        let name = title(&e.path);
        let path = e.path.clone();
        let heading = |text: &'static str| {
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(15.))
                .child(text)
        };
        let field = |label: &'static str, value: String| {
            row()
                .justify_between()
                .child(div().text_color(rgb(self.ui.gray)).child(label))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(value))
        };
        let hint = |label: &'static str, keys: &str| {
            row()
                .justify_between()
                .text_color(rgb(self.ui.gray))
                .child(label)
                .child(self.ui.keys(keys))
        };
        column()
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(rgb(self.ui.rail))
            .child(
                column()
                    .id("details")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(20.))
                    .gap(px(28.))
                    .child(
                        column()
                            .gap(px(4.))
                            .child(
                                div()
                                    .font_weight(FontWeight::BOLD)
                                    .text_size(px(18.))
                                    .child(name.clone()),
                            )
                            .when_some(date(&name), |el, d| {
                                el.child(div().text_color(rgb(self.ui.gray)).child(d))
                            }),
                    )
                    .child(
                        column()
                            .gap(px(10.))
                            .child(
                                row()
                                    .h(px(28.))
                                    .justify_between()
                                    .child(heading("Trim"))
                                    .when(trimmed && !e.busy, |el| {
                                        el.child(
                                            self.ui
                                                .button("reset", "Reset")
                                                .on_click(cx.listener(|v, _, _, cx| {
                                                    if let Some(e) = &mut v.editor
                                                        && !e.busy
                                                    {
                                                        e.playback = None;
                                                        e.line.start = 0;
                                                        e.line.end = e.line.duration;
                                                        cx.notify()
                                                    }
                                                })),
                                        )
                                    }),
                            )
                            .child(field("Start", precise(line.start)))
                            .child(field("End", precise(line.end)))
                            .child(field("Duration", precise(line.end - line.start))),
                    )
                    .child(
                        column()
                            .gap(px(8.))
                            .child(heading("Shortcuts"))
                            .child(hint("Play or pause", "Space"))
                            .child(hint("Move the playhead", "←+→"))
                            .child(hint("Move the start", "Shift+←+→"))
                            .child(hint("Move the end", "Ctrl+←+→")),
                    ),
            )
            .child(
                column()
                    .flex_none()
                    .p(px(20.))
                    .gap(px(10.))
                    .border_t_1()
                    .border_color(rgb(self.ui.control))
                    .when_some(e.status.as_ref(), |el, status| {
                        let (color, text, out) = match status {
                            Status::Exported(out, text) => {
                                (self.ui.green, text.clone(), Some(out.clone()))
                            }
                            Status::Failed(text) => (self.ui.red, text.clone(), None),
                        };
                        el.child(div().text_color(rgb(color)).child(text))
                            .when_some(out, |el, out| {
                                el.child(
                                    self.ui
                                        .button("reveal", "Show in Explorer")
                                        .on_click(move |_, _, cx| reveal(&out, cx)),
                                )
                            })
                    })
                    .child(
                        self.ui
                            .button("copy-clip", "Copy the full clip")
                            .on_click(move |_, _, cx| match sys::copy_file(&path) {
                                Ok(()) => notify(cx, "Clip copied"),
                                Err(e) => notify(cx, e.to_string()),
                            }),
                    )
                    .child(
                        self.ui
                            .primary(
                                "export",
                                if e.busy {
                                    "Exporting…"
                                } else {
                                    "Export trim"
                                },
                            )
                            .when(e.busy, |s| s.opacity(0.65).cursor_default())
                            .on_click(cx.listener(|v, _, _, cx| v.export_trim(cx))),
                    ),
            )
    }
    /// Arrow beside the preview. Keeps its place when there is no clip that way.
    fn arrow(&self, next: bool, cx: &Context<Self>) -> Div {
        div()
            .flex_none()
            .size(px(40.))
            .when_some(self.neighbor(next), |el, _| {
                el.child(
                    self.ui
                        .round(
                            if next { "next-clip" } else { "previous-clip" },
                            if next { "\u{e76c}" } else { "\u{e76b}" },
                            40.,
                            false,
                        )
                        .on_click(cx.listener(move |v, _, w, cx| {
                            if let Some(i) = v.neighbor(next) {
                                v.edit(i, w, cx);
                                cx.notify()
                            }
                        })),
                )
            })
    }
    fn transport(&self, e: &Editor, width: f32, cx: &Context<Self>) -> Div {
        let line = &e.line;
        // The side labels repeat the panel and the ruler, so they go first.
        let wide = width >= 480.;
        let jump = |id: &'static str, glyph, time: i64| {
            self.ui
                .round(id, glyph, 36., false)
                .on_click(cx.listener(move |v, _, w, cx| v.seek(time, w, cx)))
        };
        row()
            .flex_none()
            .h(px(72.))
            .px(px(24.))
            .child(
                row()
                    .flex_1()
                    .gap(px(6.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(precise(line.head)),
                    )
                    .when(wide, |el| {
                        el.child(
                            div()
                                .text_color(rgb(self.ui.gray))
                                .child(format!("/ {}", precise(line.duration))),
                        )
                    }),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(12.))
                    .child(jump("to-start", "\u{e892}", line.start))
                    .child(
                        self.ui
                            .round(
                                "play",
                                if e.playback.is_some() {
                                    "\u{e769}"
                                } else {
                                    "\u{e768}"
                                },
                                48.,
                                true,
                            )
                            .on_click(cx.listener(|v, _, w, cx| v.toggle_play(w, cx))),
                    )
                    .child(jump("to-end", "\u{e893}", line.end)),
            )
            .child(
                row()
                    .flex_1()
                    .justify_end()
                    .text_color(rgb(self.ui.accent))
                    .when(wide, |el| {
                        el.child(format!("Selection {}", precise(line.end - line.start)))
                    }),
            )
    }
    pub(super) fn editor_view(&self, e: &Editor, width: f32, cx: &Context<Self>) -> AnyElement {
        let panel = panel_width(width);
        let main = width - panel;
        row()
            .items_start()
            .gap_0()
            .bg(rgb(self.ui.bg))
            .flex_1()
            .min_h_0()
            .on_mouse_move(cx.listener(|v, ev: &MouseMoveEvent, w, cx| {
                v.pointer(ev.position.x, None, !ev.dragging(), w, cx)
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::release))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release))
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(
                        row().flex_none().px(px(16.)).pt(px(12.)).child(
                            self.ui
                                .button("back", "")
                                .child(symbol("\u{e72b}").text_size(px(12.)))
                                .child("My clips")
                                .on_click(cx.listener(|v, _, _, cx| v.close_editor(cx))),
                        ),
                    )
                    .child(
                        row()
                            .flex_1()
                            .min_h_0()
                            .px(px(16.))
                            .pt(px(12.))
                            .gap(px(16.))
                            .child(self.arrow(false, cx))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .justify_center()
                                    .text_color(rgb(self.ui.gray))
                                    .map(|el| {
                                        if let Some(p) = &e.preview {
                                            el.child(
                                                img(p.clone())
                                                    .size_full()
                                                    .object_fit(ObjectFit::Contain),
                                            )
                                        } else {
                                            el.child(if e.failed {
                                                "Preview unavailable"
                                            } else {
                                                "Loading…"
                                            })
                                        }
                                    }),
                            )
                            .child(self.arrow(true, cx)),
                    )
                    .child(self.transport(e, main, cx))
                    .child(
                        div()
                            .flex_none()
                            .px(px(36.))
                            .pt(px(10.))
                            .pb(px(20.))
                            .bg(rgb(self.ui.rail))
                            .child(self.ruler(e, main - 72., cx)),
                    ),
            )
            .child(self.panel(e, panel, cx))
            .into_any_element()
    }
}
