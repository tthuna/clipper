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
        let mut theme = Theme::new(w, self.prefs);
        theme.offset = 16. * (detail as u8 as f32 - self.page.value);
        theme.knob = self.switch.value;
        theme
    }
}

#[derive(Clone, Copy)]
pub(super) struct Theme {
    pub bg: u32,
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
    pub fn new(w: &Window, prefs: Preferences) -> Self {
        let dark = matches!(
            w.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let pick = |light, night| if dark { night } else { light };
        let ink = pick(0x141821, 0xf5f6fa);
        Self {
            bg: pick(0xf2f4f8, 0x111318),
            panel: pick(0xffffff, 0x202329),
            control: pick(0xe9edf4, 0x30343d),
            hover: pick(0xdbe3ef, 0x414855),
            ink,
            gray: if prefs.contrast {
                ink
            } else {
                pick(0x535e71, 0xb4becf)
            },
            green: pick(0x007143, 0x68e3aa),
            red: pick(0xb52236, 0xff939a),
            accent: pick(0x005fc7, 0x7db9ff),
            tint: pick(0xe2efff, 0x203b5d),
            offset: 0.,
            knob: 0.,
            contrast: prefs.contrast,
            glass: prefs.glass,
            motion: prefs.motion,
        }
    }
    pub fn material(self) -> Rgba {
        rgba((self.panel << 8) | if self.glass { 0xe6 } else { 0xff })
    }
    pub fn surface(self) -> Div {
        column()
            .rounded(px(18.))
            .bg(rgb(self.panel))
            .when(self.contrast, |s| s.border_1().border_color(rgb(self.ink)))
            .shadow(vec![BoxShadow {
                color: rgba(0x08152d14).into(),
                offset: point(px(0.), px(4.)),
                blur_radius: px(14.),
                spread_radius: px(0.),
                inset: false,
            }])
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
                        .px(px(12.))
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
                .px(px(13.))
                .rounded(px(10.))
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
            hover: 0x0056b5,
            accent: 0xffffff,
            ..self
        }
        .button(id, label)
        .bg(rgb(0x0065cf))
        .text_color(rgb(0xffffff))
        .font_weight(FontWeight::SEMIBOLD)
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
