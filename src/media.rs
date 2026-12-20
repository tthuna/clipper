use anyhow::{Context, Result, ensure};
use std::{path::Path, sync::Arc};
use windows::{
    Storage::Streams::InMemoryRandomAccessStream,
    Win32::{
        Media::MediaFoundation::*,
        System::{Com::StructuredStorage::PropVariantToInt64, Com::*},
    },
    core::*,
};
pub const HNS: i64 = 10_000_000;
pub const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as _;
pub const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as _;
pub struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
pub fn com_init() -> Result<Apartment> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    }
    Ok(Apartment)
}
pub fn attrs() -> Result<IMFAttributes> {
    unsafe {
        let mut a = None;
        MFCreateAttributes(&mut a, 8)?;
        Ok(a.unwrap())
    }
}
pub fn pair(x: u32, y: u32) -> u64 {
    ((x as u64) << 32) | y as u64
}
pub fn ty(major: &GUID, sub: &GUID) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, major)?;
        t.SetGUID(&MF_MT_SUBTYPE, sub)?;
        Ok(t)
    }
}
fn reader_from_path(path: &Path, a: Option<&IMFAttributes>) -> Result<IMFSourceReader> {
    unsafe {
        Ok(MFCreateSourceReaderFromURL(
            &HSTRING::from(path.as_os_str()),
            a,
        )?)
    }
}
fn length(r: &IMFSourceReader) -> Result<i64> {
    unsafe {
        let v = r.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as _, &MF_PD_DURATION)?;
        Ok(PropVariantToInt64(&v)?)
    }
}
pub fn duration(p: &Path) -> Result<i64> {
    length(&reader_from_path(p, None)?)
}
pub fn seek(r: &IMFSourceReader, t: i64) -> Result<()> {
    unsafe {
        r.SetCurrentPosition(&GUID::zeroed(), &t.into())?;
    }
    Ok(())
}
pub fn next(r: &IMFSourceReader, stream: u32) -> Result<Option<(u32, i64, IMFSample)>> {
    unsafe {
        loop {
            let (mut i, mut f, mut t, mut s) = (0, 0, 0, None);
            r.ReadSample(
                stream,
                0,
                Some(&mut i),
                Some(&mut f),
                Some(&mut t),
                Some(&mut s),
            )?;
            if let Some(s) = s {
                return Ok(Some((i, t, s)));
            }
            ensure!(f & 1 == 0, "Media Foundation read failed");
            if f & 2 != 0 {
                return Ok(None);
            }
        }
    }
}
/// A reader that only delivers the video stream, scaled to w×h BGRA.
pub fn video_reader(path: &Path, w: u32, h: u32) -> Result<IMFSourceReader> {
    unsafe {
        let a = attrs()?;
        a.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        let r = reader_from_path(path, Some(&a))?;
        r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as _, false)?;
        r.SetStreamSelection(VIDEO, true)?;
        let t = ty(&MFMediaType_Video, &MFVideoFormat_RGB32)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pair(w, h))?;
        t.SetUINT32(&MF_MT_DEFAULT_STRIDE, w * 4)?;
        r.SetCurrentMediaType(VIDEO, None, &t)?;
        Ok(r)
    }
}
/// 48 kHz stereo s16.
pub fn pcm() -> Result<IMFMediaType> {
    unsafe {
        let t = ty(&MFMediaType_Audio, &MFAudioFormat_PCM)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 192000)?;
        Ok(t)
    }
}
/// A reader that only delivers the audio stream, as 48 kHz stereo s16.
pub fn audio_reader(path: &Path) -> Result<IMFSourceReader> {
    unsafe {
        let r = reader_from_path(path, None)?;
        r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as _, false)?;
        r.SetStreamSelection(AUDIO, true)?;
        r.SetCurrentMediaType(AUDIO, None, &pcm()?)?;
        Ok(r)
    }
}
/// Loudest sample of each 10 ms slice of the clip, spread evenly over `duration`.
pub fn peaks(path: &Path, duration: i64) -> Result<Vec<u16>> {
    let r = audio_reader(path)?;
    let mut peaks = vec![0; (duration / (HNS / 100)).max(1) as usize];
    while let Some((_, time, s)) = next(&r, AUDIO)? {
        crate::pcm::peaks(&mut peaks, &sample_bytes(&s)?, time, duration);
    }
    Ok(peaks)
}
/// Opaque w×h pixels of a sample from `video_reader`.
pub fn frame_bytes(sample: &IMFSample, w: u32, h: u32) -> Result<Vec<u8>> {
    let mut bytes = sample_bytes(sample)?;
    ensure!(bytes.len() == (w * h * 4) as usize, "Unexpected RGB stride");
    for a in bytes.iter_mut().skip(3).step_by(4) {
        *a = 255
    }
    Ok(bytes)
}
pub fn sample_bytes(sample: &IMFSample) -> Result<Vec<u8>> {
    unsafe {
        let b = sample.ConvertToContiguousBuffer()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0);
        b.Lock(&mut p, None, Some(&mut n))?;
        let bytes = std::slice::from_raw_parts(p, n as usize).to_vec();
        b.Unlock()?;
        Ok(bytes)
    }
}
pub fn thumbnail(path: &Path, pos: i64, w: u32, h: u32) -> Result<Vec<u8>> {
    let r = video_reader(path, w, h)?;
    seek(&r, pos)?;
    let mut last = None;
    while let Some((_, time, s)) = next(&r, VIDEO)? {
        crate::player::yield_to_playback();
        last = Some(s);
        if time >= pos {
            break;
        }
    }
    frame_bytes(&last.context("Missing video frame")?, w, h)
}

pub struct Segment {
    pub data: InMemoryRandomAccessStream,
    pub span: i64,
}
pub enum Input<'a> {
    File(&'a Path),
    Ram(Arc<Segment>),
}
impl Input<'_> {
    fn reader(&self) -> Result<IMFSourceReader> {
        unsafe {
            match self {
                Self::File(p) => reader_from_path(p, None),
                Self::Ram(s) => {
                    let clone = s.data.CloneStream()?;
                    clone.Seek(0)?;
                    let b = MFCreateMFByteStreamOnStreamEx(&clone)?;
                    Ok(MFCreateSourceReaderFromByteStream(&b, None)?)
                }
            }
        }
    }
}
// Scan compressed video only. A source-reader seek can land one GOP early.
fn keyframe(input: &Input, from: i64) -> Result<i64> {
    let r = input.reader()?;
    unsafe {
        r.SetStreamSelection(AUDIO, false)?;
    }
    if from > 0 {
        seek(&r, from)?
    }
    let mut key = None;
    while let Some((_, t, s)) = next(&r, VIDEO)? {
        if t > from && key.is_some() {
            break;
        }
        if unsafe { s.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0 {
            key = Some(t);
            if t >= from {
                break;
            }
        }
    }
    key.context("No H.264 keyframe")
}
pub fn remux(inputs: &[Input], from: i64, to: i64, out: &Path) -> Result<()> {
    ensure!(to > from && !inputs.is_empty(), "Empty trim");
    ensure!(!out.exists(), "Output already exists");
    let tmp = out.with_extension("partial.mp4");
    let result = write_mp4(inputs, from, to, &tmp);
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result?;
    std::fs::rename(tmp, out)?;
    Ok(())
}
fn write_mp4(inputs: &[Input], from: i64, to: i64, out: &Path) -> Result<()> {
    unsafe {
        let a = attrs()?;
        a.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        let w = MFCreateSinkWriterFromURL(&HSTRING::from(out.as_os_str()), None, &a)?;
        let (mut base, mut origin) = (0, None);
        let mut tracks = [0; 2];
        for input in inputs {
            let r = input.reader()?;
            let span = match input {
                Input::Ram(s) => s.span,
                Input::File(_) => length(&r)?,
            };
            if base + span <= from {
                base += span;
                continue;
            }
            if base >= to {
                break;
            }
            let start = if origin.is_none() {
                let key = keyframe(input, (from - base).max(0))?;
                for (j, k) in [VIDEO, AUDIO].into_iter().enumerate() {
                    let t = r.GetCurrentMediaType(k)?;
                    tracks[j] = w.AddStream(&t)?;
                    w.SetInputMediaType(tracks[j], &t, None)?;
                }
                w.BeginWriting()?;
                origin = Some(base + key);
                key
            } else {
                0
            };
            if start > 0 {
                seek(&r, start)?
            }
            let offset = base - origin.unwrap();
            // The MP4 source may enumerate audio first, regardless of writer order.
            let first = r.GetCurrentMediaType(0)?.GetGUID(&MF_MT_MAJOR_TYPE)?;
            let mapping = if first == MFMediaType_Audio {
                [tracks[1], tracks[0]]
            } else {
                tracks
            };
            while let Some((i, t, s)) = next(&r, MF_SOURCE_READER_ANY_STREAM.0 as _)? {
                if t >= span.min(to - base) {
                    if t >= span.min(to - base) + HNS / 4 {
                        break;
                    }
                    continue;
                }
                if t < start || i > 1 {
                    continue;
                }
                s.SetSampleTime(t + offset)?;
                if let Ok(d) = s.GetUINT64(&MFSampleExtension_DecodeTimestamp) {
                    s.SetUINT64(
                        &MFSampleExtension_DecodeTimestamp,
                        ((d as i64) + offset) as u64,
                    )?;
                }
                w.WriteSample(mapping[i as usize], &s)?;
            }
            base += span;
        }
        ensure!(origin.is_some(), "Nothing to save");
        w.Finalize()?;
        Ok(())
    }
}
