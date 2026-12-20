use crate::media::HNS;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Target {
    Start,
    End,
    Head,
}

struct Drag {
    target: Target,
    offset: i64,
}

/// Keep export positions in Media Foundation units. Only layout uses fractions.
pub(super) struct Timeline {
    pub duration: i64,
    pub start: i64,
    pub end: i64,
    pub head: i64,
    drag: Option<Drag>,
}

impl Timeline {
    pub fn new(duration: i64) -> Self {
        debug_assert!(duration > 0);
        Self {
            duration,
            start: 0,
            end: duration,
            head: 0,
            drag: None,
        }
    }

    pub fn fraction(&self, time: i64) -> f32 {
        (time as f64 / self.duration as f64) as f32
    }

    pub fn time_at(&self, x: f32, left: f32, width: f32) -> Option<i64> {
        if width <= 0.0 {
            return None;
        }
        let fraction = ((x - left) as f64 / width as f64).clamp(0.0, 1.0);
        Some((fraction * self.duration as f64).round() as i64)
    }

    pub fn begin(&mut self, target: Target, pointer: i64) {
        // Grabbing the far side of a handle must not move the cut on mouse-down.
        let offset = match target {
            Target::Start => self.start - pointer,
            Target::End => self.end - pointer,
            Target::Head => 0,
        };
        self.drag = Some(Drag { target, offset });
        self.move_to(pointer);
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn move_to(&mut self, pointer: i64) {
        let Some(drag) = &self.drag else { return };
        let time = pointer.saturating_add(drag.offset);
        let minimum = self.duration.min(HNS / 1000);
        self.head = match drag.target {
            Target::Start => {
                self.start = time.clamp(0, self.end - minimum);
                self.start
            }
            Target::End => {
                self.end = time.clamp(self.start + minimum, self.duration);
                self.end
            }
            Target::Head => time.clamp(0, self.duration),
        };
    }

    pub fn finish(&mut self, pointer: i64) {
        self.move_to(pointer);
        self.drag = None;
    }

    pub fn preview_at(&self) -> i64 {
        // End is exclusive. Request a sample inside the clip at its right edge.
        self.head.min((self.duration - HNS / 30).max(0))
    }

    pub fn step(&self) -> i64 {
        if self.duration <= 30 * HNS {
            2
        } else if self.duration <= 60 * HNS {
            5
        } else {
            10
        }
    }
}

/// Width of a sound bar and distance from one bar to the next, in logical pixels.
pub(super) const BAR: f32 = 3.;
pub(super) const PITCH: f32 = 5.;
/// Below 1 % of full scale a clip counts as silent: its noise is not blown up.
const QUIET: u16 = 328;

/// Height (0 to 1) of each bar of a strip `width` pixels wide. `peaks` covers the
/// whole clip evenly, and its loudest value gives a full bar. A bar stands for the
/// sound under its own pixels, so it lines up with the playhead at any width.
pub(super) fn bars(peaks: &[u16], width: f32) -> Vec<f32> {
    let Some(&loudest) = peaks.iter().max() else {
        return vec![];
    };
    let scale = loudest.max(QUIET) as f32;
    let slot = |x: f32| (x / width * peaks.len() as f32) as usize;
    (0..((width + PITCH - BAR) / PITCH).max(0.) as usize)
        .map(|i| {
            let from = slot(i as f32 * PITCH).min(peaks.len() - 1);
            let to = slot((i + 1) as f32 * PITCH).clamp(from + 1, peaks.len());
            *peaks[from..to].iter().max().unwrap() as f32 / scale
        })
        .collect()
}

pub(super) fn clock(hns: i64) -> String {
    let s = hns.max(0) / HNS;
    format!("{}:{:02}", s / 60, s % 60)
}

pub(super) fn precise(hns: i64) -> String {
    format!("{},{:02}", clock(hns), hns.max(0) % HNS / (HNS / 100))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_changes_at_the_requested_boundaries() {
        for (duration, step) in [
            (30 * HNS, 2),
            (30 * HNS + 1, 5),
            (60 * HNS, 5),
            (61 * HNS, 10),
        ] {
            assert_eq!(Timeline::new(duration).step(), step);
        }
        assert_eq!(clock(65 * HNS), "1:05");
        assert_eq!(precise(619 * HNS / 10), "1:01,90");
    }

    #[test]
    fn seek_accounts_for_origin_and_clamps_outside() {
        let t = Timeline::new(30 * HNS);
        assert_eq!(t.fraction(15 * HNS), 0.5);
        assert_eq!(t.time_at(35., 40., 900.), Some(0));
        assert_eq!(t.time_at(340., 40., 900.), Some(10 * HNS));
        assert_eq!(t.time_at(950., 40., 900.), Some(30 * HNS));
        assert_eq!(t.time_at(35., 40., 0.), None);
    }

    #[test]
    fn handles_do_not_jump_or_cross_and_release_uses_last_position() {
        let mut t = Timeline::new(30 * HNS);
        t.begin(Target::Start, 0);
        t.finish(5 * HNS);
        t.begin(Target::Start, 4 * HNS);
        assert_eq!(t.start, 5 * HNS);
        t.finish(7 * HNS);
        assert_eq!((t.start, t.head), (8 * HNS, 8 * HNS));
        t.begin(Target::End, 30 * HNS);
        t.finish(0);
        assert!(t.end > t.start);
        t.begin(Target::Start, t.start);
        t.finish(t.duration);
        assert!(t.start < t.end && t.end <= t.duration);
        assert!(!t.dragging());
        let cut = (t.start, t.end);
        t.begin(Target::Head, HNS);
        t.finish(t.duration);
        assert_eq!((t.start, t.end), cut);
        assert!(t.preview_at() < t.duration);
    }

    #[test]
    fn tiny_clip_stays_valid() {
        let mut t = Timeline::new(1);
        t.begin(Target::End, 1);
        t.finish(0);
        assert_eq!((t.start, t.end, t.preview_at()), (0, 1, 0));
    }

    #[test]
    fn bars_follow_the_width_and_the_loudest_moment() {
        // A single loud slice three quarters into the clip.
        let mut peaks = vec![1000; 1000];
        peaks[750] = 4000;
        for width in [98., 500., 943., 2400.] {
            let b = bars(&peaks, width);
            assert_eq!(b.len(), ((width + 2.) / 5.) as usize);
            let loud = b.iter().position(|&h| h == 1.).unwrap();
            assert_eq!(loud, (0.7505 * width / PITCH) as usize, "{width}");
            assert!(b.iter().enumerate().all(|(i, &h)| i == loud || h == 0.25));
        }
    }

    #[test]
    fn bars_survive_silence_and_short_clips() {
        assert!(bars(&[], 500.).is_empty());
        assert!(bars(&[0], 0.).is_empty());
        assert_eq!(bars(&[0], 23.), [0.; 5]);
        // Encoder noise stays near the floor instead of filling the strip.
        assert!(bars(&[3; 50], 500.).iter().all(|&h| h < 0.01));
        // Fewer slices than bars: neighbors share one.
        assert_eq!(bars(&[1000, 500], 18.), [1., 1., 0.5, 0.5]);
    }
}
