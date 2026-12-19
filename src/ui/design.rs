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
    pub fn update(&mut self, w: &Window, startup: bool, accent: &str) -> Theme {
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
        if self.switch.advance(startup, dt, 0.30) {
            w.request_animation_frame();
        }
        let mut theme = Theme::new(self.prefs, accent);
        theme.knob = self.switch.value;
        theme
    }
}

/// Accent colors of the settings, all light enough for dark text. The first is the default.
pub(super) const ACCENTS: [(&str, u32); 8] = [
    ("Lime", 0xc8f23a),
    ("Green", 0x4ade80),
    ("Cyan", 0x4dd8e6),
    ("Blue", 0x6aa8ff),
    ("Violet", 0xb18cff),
    ("Pink", 0xff8ac4),
    ("Orange", 0xffa04d),
    ("Yellow", 0xffd84d),
];
/// `color` darkened to `percent` of its brightness.
pub(super) fn shade(color: u32, percent: u32) -> u32 {
    [16, 8, 0]
        .iter()
        .fold(0, |c, s| c | ((color >> s & 0xff) * percent / 100) << s)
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
    pub knob: f32,
    pub contrast: bool,
    glass: bool,
    pub motion: bool,
}

impl Theme {
    // Dark only: the library is a screening room for footage, so the UI stays out of the picture.
    pub fn new(prefs: Preferences, accent: &str) -> Self {
        let ink = 0xffffff;
        let accent = ACCENTS.iter().find(|a| a.0 == accent).unwrap_or(&ACCENTS[0]).1;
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
            accent,
            tint: shade(accent, 18),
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
            hover: shade(self.accent, 86),
            // The focus ring must stand out from the accent fill.
            accent: self.ink,
            ..self
        }
        .button(id, label)
        .bg(rgb(self.accent))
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
            hover: if primary { shade(self.accent, 86) } else { self.hover },
            accent: if primary { self.ink } else { self.accent },
            ..self
        };
        theme.feedback(
            row()
                .id(id)
                .justify_center()
                .flex_none()
                .size(px(size))
                .rounded_full()
                .bg(rgb(if primary { self.accent } else { self.control }))
                .when(primary, |s| s.text_color(rgb(0x050505)))
                .child(symbol(glyph).text_size(px(size * 0.42))),
            false,
        )
    }
    /// Round color choice, checked when it is the current one.
    pub fn swatch(self, id: impl Into<ElementId>, color: u32, selected: bool) -> Stateful<Div> {
        Self {
            hover: shade(color, 86),
            accent: self.ink,
            ..self
        }
        .interactive(row().id(id))
        .justify_center()
        .flex_none()
        .size(px(32.))
        .rounded_full()
        .bg(rgb(color))
        .text_color(rgb(0x050505))
        .when(selected, |s| s.child(symbol("\u{e73e}").text_size(px(14.))))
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
    use super::{ACCENTS, Spring, shade};
    #[test]
    fn accents_keep_dark_text_readable() {
        let luminance = |color: u32| {
            let channel = |s: u32| ((color >> s & 0xff) as f32 / 255.).powf(2.2);
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        };
        for (name, color) in ACCENTS {
            for fill in [color, shade(color, 86)] {
                let contrast = (luminance(fill) + 0.05) / (luminance(0x050505) + 0.05);
                assert!(contrast >= 4.5, "{name}: {contrast}");
            }
        }
        assert_eq!(shade(0xff8040, 50), 0x7f4020);
    }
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
