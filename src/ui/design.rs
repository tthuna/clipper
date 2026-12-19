use super::*;
use std::time::Instant;
use windows::UI::ViewManagement::{AccessibilitySettings, UISettings};

// GPUI's tab traversal moves focus but does not scroll nested controls into view.
#[derive(Default)]
pub(super) struct KeyboardList {
    pub scroll: ScrollHandle,
    items: Vec<(FocusHandle, Rc<Cell<Bounds<Pixels>>>)>,
}
impl KeyboardList {
    pub fn resize(&mut self, count: usize, cx: &App) {
        self.items.resize_with(count, || {
            (cx.focus_handle().tab_index(0).tab_stop(true), Rc::default())
        });
    }
    pub fn track(&self, index: usize, el: Stateful<Div>) -> Stateful<Div> {
        let (focus, bounds) = &self.items[index];
        let bounds = bounds.clone();
        el.relative().track_focus(focus).child(
            canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
        )
    }
    pub fn reveal(&self, window: &Window) {
        let Some((_, bounds)) = self
            .items
            .iter()
            .find(|(focus, _)| focus.is_focused(window))
        else {
            return;
        };
        let viewport = self.scroll.bounds();
        let item = bounds.get();
        let above = viewport.top() + px(5.) - item.top();
        let below = viewport.bottom() - px(5.) - item.bottom();
        let mut offset = self.scroll.offset();
        if item.size.height > viewport.size.height || above > px(0.) {
            offset.y += above;
        } else if below < px(0.) {
            offset.y += below;
        } else {
            return;
        }
        self.scroll.set_offset(offset);
    }
}

#[derive(Clone, Copy)]
pub(super) struct Preferences {
    motion: bool,
    glass: bool,
    contrast: bool,
}

impl Preferences {
    pub fn read() -> Self {
        let settings = UISettings::new().ok();
        let contrast = AccessibilitySettings::new()
            .and_then(|s| s.HighContrast())
            .unwrap_or(false);
        Self {
            motion: settings
                .as_ref()
                .and_then(|s| s.AnimationsEnabled().ok())
                .unwrap_or(true),
            glass: !contrast
                && settings
                    .and_then(|s| s.AdvancedEffectsEnabled().ok())
                    .unwrap_or(false),
            contrast,
        }
    }
}

// Exact critically damped solution. Retarget without resetting position or speed.
struct Spring {
    value: f32,
    velocity: f32,
}
impl Spring {
    fn new(on: bool) -> Self {
        Self {
            value: on as u8 as f32,
            velocity: 0.,
        }
    }
    fn advance(&mut self, target: bool, dt: f32, response: f32) -> bool {
        let goal = target as u8 as f32;
        let omega = std::f32::consts::TAU / response;
        let x = self.value - goal;
        let b = self.velocity + omega * x;
        let decay = (-omega * dt).exp();
        self.value = goal + (x + b * dt) * decay;
        self.velocity = (self.velocity - omega * b * dt) * decay;
        if (self.value - goal).abs() < 0.001 && self.velocity.abs() < 0.02 {
            *self = Self::new(target);
            false
        } else {
            true
        }
    }
}

pub(super) struct Motion {
    page: Spring,
    switch: Spring,
    last: Instant,
    checked: Instant,
    prefs: Preferences,
}
impl Motion {
    pub fn new(startup: bool, w: &Window) -> Self {
        let prefs = Preferences::read();
        Self::backdrop(w, prefs);
        Self {
            page: Spring::new(false),
            switch: Spring::new(startup),
            last: Instant::now(),
            checked: Instant::now(),
            prefs,
        }
    }
    fn backdrop(w: &Window, prefs: Preferences) {
        w.set_background_appearance(if prefs.glass {
            WindowBackgroundAppearance::Blurred
        } else {
            WindowBackgroundAppearance::Opaque
        });
    }
    pub fn update(&mut self, w: &Window, detail: bool, startup: bool) -> Theme {
        let now = Instant::now();
        if now.duration_since(self.checked).as_secs() >= 1 {
            let prefs = Preferences::read();
            if self.prefs.glass != prefs.glass {
                Self::backdrop(w, prefs);
            }
            self.prefs = prefs;
            self.checked = now;
        }
        let dt = if self.prefs.motion {
            now.duration_since(self.last).as_secs_f32().min(0.032)
        } else {
            1.
        };
        self.last = now;
        let moving = self.page.advance(detail, dt, 0.36);
        if self.switch.advance(startup, dt, 0.30) || moving {
            w.request_animation_frame();
        }
        let mut theme = Theme::new(self.prefs);
        theme.offset = 16. * (detail as u8 as f32 - self.page.value);
        theme.knob = self.switch.value;
        theme
    }
}

#[derive(Clone, Copy)]
pub(super) struct Theme {
    pub bg: u32,
    pub rail: u32,
    pub panel: u32,
    pub control: u32,
    pub hover: u32,
    pub ink: u32,
    pub gray: u32,
    pub green: u32,
    pub red: u32,
    pub accent: u32,
    pub tint: u32,
    pub offset: f32,
    pub knob: f32,
    pub contrast: bool,
    glass: bool,
    motion: bool,
}

impl Theme {
    // Dark only: the library is a screening room for footage, so the UI stays out of the picture.
    pub fn new(prefs: Preferences) -> Self {
        let ink = 0xffffff;
        Self {
            bg: 0x050505,
            rail: 0x0e0e0e,
            panel: 0x1b1b1b,
            control: 0x2a2a2a,
            hover: 0x383838,
            ink,
            gray: if prefs.contrast { ink } else { 0xa6a6a6 },
            green: 0x7be26b,
            red: 0xff8080,
            accent: 0xc8f23a,
            tint: 0x232b0c,
            offset: 0.,
            knob: 0.,
            contrast: prefs.contrast,
            glass: prefs.glass,
            motion: prefs.motion,
        }
    }
    pub fn material(self) -> Rgba {
        rgba((self.rail << 8) | if self.glass { 0xe6 } else { 0xff })
    }
    pub fn surface(self) -> Div {
        column()
            .rounded(px(16.))
            .bg(rgb(self.panel))
            .border_1()
            .border_color(rgb(if self.contrast { self.ink } else { self.control }))
    }
    pub fn interactive(self, el: Stateful<Div>) -> Stateful<Div> {
        self.feedback(el, false)
    }
    fn feedback(self, el: Stateful<Div>, button: bool) -> Stateful<Div> {
        el.tab_index(0)
            .cursor_pointer()
            .when(self.contrast, |s| s.border_1().border_color(rgb(self.ink)))
            .hover(|s| s.bg(rgb(self.hover)))
            .active(|s| {
                let s = s.opacity(0.78);
                if button && self.motion && !self.contrast {
                    // Inset the face while retaining the original layout footprint.
                    s.h(px(32.))
                        .my(px(1.))
                        .border_x_1()
                        .border_color(rgb(self.panel))
                        .px(px(15.))
                } else {
                    s
                }
            })
            .focus_visible(|s| {
                s.shadow(vec![BoxShadow {
                    color: rgb(self.accent).into(),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(2.),
                    inset: true,
                }])
            })
    }
    pub fn button(self, id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
        self.feedback(
            row()
                .id(id)
                .justify_center()
                .flex_none()
                .h(px(34.))
                .px(px(16.))
                .rounded_full()
                .bg(rgb(self.control))
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .child(label.into()),
            true,
        )
    }
    pub fn primary(
        self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Stateful<Div> {
        Self {
            hover: 0xdcdcdc,
            ..self
        }
        .button(id, label)
        .bg(rgb(0xffffff))
        .text_color(rgb(0x050505))
        .font_weight(FontWeight::SEMIBOLD)
    }
    /// Round icon button. `primary` is the single dominant action of a bar.
    pub fn round(
        self,
        id: impl Into<ElementId>,
        glyph: &'static str,
        size: f32,
        primary: bool,
    ) -> Stateful<Div> {
        let theme = Self {
            hover: if primary { 0xdcdcdc } else { self.hover },
            ..self
        };
        theme.feedback(
            row()
                .id(id)
                .justify_center()
                .flex_none()
                .size(px(size))
                .rounded_full()
                .bg(rgb(if primary { 0xffffff } else { self.control }))
                .when(primary, |s| s.text_color(rgb(0x050505)))
                .child(symbol(glyph).text_size(px(size * 0.42))),
            false,
        )
    }
    pub fn keys(self, text: &str) -> Div {
        row().gap(px(4.)).children(text.split('+').map(|k| {
            row()
                .justify_center()
                .min_w(px(26.))
                .h(px(26.))
                .px(px(7.))
                .bg(rgb(self.control))
                .rounded(px(7.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(12.))
                .child(k.to_uppercase())
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::Spring;
    #[test]
    fn spring_reverses_without_a_jump_and_settles() {
        let mut s = Spring::new(false);
        s.advance(true, 0.05, 0.3);
        let before = (s.value, s.velocity);
        s.advance(false, 0., 0.3);
        assert_eq!(before, (s.value, s.velocity));
        for _ in 0..60 {
            s.advance(false, 1. / 60., 0.3);
            assert!((0.0..=1.0).contains(&s.value));
        }
        assert_eq!(s.value, 0.);
        assert!(!s.advance(true, 1., 0.3));
        assert_eq!(s.value, 1.);
    }
}
