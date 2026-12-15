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

    pub fn strip_positions(&self) -> [i64; 10] {
        std::array::from_fn(|i| self.duration * (2 * i as i64 + 1) / 20)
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
        assert_eq!(t.strip_positions()[0], HNS * 3 / 2);
        assert_eq!(t.strip_positions()[9], HNS * 57 / 2);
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
        assert_eq!(t.strip_positions(), [0; 10]);
    }
}
