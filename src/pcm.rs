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
#[cfg(test)]
mod tests {
    use super::*;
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
