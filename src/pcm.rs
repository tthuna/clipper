// PCM is stereo s16, four bytes per frame. Keep only the part of a
// timestamped packet that intersects the unsubmitted audio timeline.
pub fn place(window: &mut [u8], samples: &[u8], offset: i64) {
    let src = offset.saturating_neg().max(0) as usize;
    let dst = offset.max(0) as usize;
    let count = (samples.len() / 4)
        .saturating_sub(src)
        .min((window.len() / 4).saturating_sub(dst));
    if count > 0 {
        window[dst * 4..(dst + count) * 4].copy_from_slice(&samples[src * 4..(src + count) * 4]);
    }
}
// Adds s16 little-endian samples of `other` into `into`, saturating.
pub fn mix(into: &mut [u8], other: &[u8]) {
    for (a, b) in into.chunks_exact_mut(2).zip(other.chunks_exact(2)) {
        let v = i16::from_le_bytes([a[0], a[1]]).saturating_add(i16::from_le_bytes([b[0], b[1]]));
        a.copy_from_slice(&v.to_le_bytes());
    }
}
// Raises each slice of `peaks`, which together span `duration`, to the loudest
// sample (either channel) that a packet starting at `time` has inside it.
pub fn peaks(peaks: &mut [u16], samples: &[u8], time: i64, duration: i64) {
    let count = peaks.len() as i128;
    for (i, frame) in samples.chunks_exact(4).enumerate() {
        let at = time as i128 + i as i128 * 10_000_000 / 48000;
        if at < 0 || at >= duration as i128 {
            continue;
        }
        let level = i16::from_le_bytes([frame[0], frame[1]])
            .unsigned_abs()
            .max(i16::from_le_bytes([frame[2], frame[3]]).unsigned_abs());
        let slot = &mut peaks[(at * count / duration as i128) as usize];
        *slot = level.max(*slot);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn peaks_follow_time_and_keep_the_loudest_channel() {
        let packet = |l: i16, r: i16, frames: usize| {
            [l.to_le_bytes(), r.to_le_bytes()].concat().repeat(frames)
        };
        // Four slices of 10 ms, 480 frames each.
        let (mut p, duration) = ([0; 4], 400_000);
        peaks(&mut p, &packet(100, -900, 480), 100_000, duration);
        peaks(&mut p, &packet(i16::MIN, 0, 480), 300_000, duration);
        assert_eq!(p, [0, 900, 0, 32768]);
        // A quieter packet does not lower a slice; sound outside the clip is ignored.
        peaks(&mut p, &packet(5, 5, 480), 100_000, duration);
        peaks(&mut p, &packet(7, 7, 480), 400_000, duration);
        peaks(&mut p, &packet(7, 7, 480), -100_000, duration);
        assert_eq!(p, [0, 900, 0, 32768]);
    }
    #[test]
    fn mix_adds_and_saturates() {
        let s = |v: &[i16]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let mut a = s(&[1000, 30000, -30000]);
        mix(&mut a, &s(&[-200, 10000, -10000]));
        assert_eq!(a, s(&[800, i16::MAX, i16::MIN]));
    }
    #[test]
    fn silence_and_late_packets() {
        let mut w = [0; 16];
        place(&mut w, &[1; 8], 2);
        place(&mut w, &[3, 3, 3, 3, 4, 4, 4, 4], -1);
        assert_eq!(w, [4, 4, 4, 4, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1]);
    }
    #[test]
    fn overlapping_packets_do_not_extend_audio() {
        let mut w = [0; 12];
        place(&mut w, &[1; 8], 0);
        place(&mut w, &[2; 12], 1);
        assert_eq!(w, [1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2]);
    }
    #[test]
    fn out_of_range_is_ignored() {
        let mut w = [0; 8];
        place(&mut w, &[1; 8], -20);
        place(&mut w, &[2; 8], 20);
        assert_eq!(w, [0; 8]);
    }
}
