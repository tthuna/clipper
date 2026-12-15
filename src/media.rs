//! Media Foundation helpers: segment writers, lossless remux (clip save + trim),
//! duration probe and thumbnail decode.

use std::path::Path;
use windows::Storage::Streams::{IRandomAccessStream, InMemoryRandomAccessStream};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::{GUID, HSTRING, Interface, Result};

pub const HNS: i64 = 10_000_000;
pub const FPS: u32 = 60;
pub const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u32 = 2;

pub fn com_init() {
    // S_FALSE when already initialized on this thread: harmless.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

/// Leaves the calling thread's COM mode alone: GPUI needs its main thread in STA (OLE).
pub fn startup() -> Result<()> {
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
}

fn attributes(n: u32) -> Result<IMFAttributes> {
    let mut a = None;
    unsafe { MFCreateAttributes(&mut a, n)? };
    a.ok_or_else(|| E_FAIL.into())
}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

/// A sink writer that encodes BGRA D3D11 textures (NVENC through MF hardware
/// transforms) and 16-bit PCM into an MP4 held in memory.
pub struct SegmentWriter {
    pub writer: IMFSinkWriter,
    pub stream: IRandomAccessStream,
    pub video: u32,
    pub audio: u32,
}

pub fn new_segment_writer(
    manager: &IMFDXGIDeviceManager,
    width: u32,
    height: u32,
    bitrate_mbps: u32,
) -> Result<SegmentWriter> {
    unsafe {
        // An HGLOBAL IStream reports itself read-only to MF; this WinRT stream is writable.
        let stream: IRandomAccessStream = InMemoryRandomAccessStream::new()?.cast()?;
        let byte_stream = MFCreateMFByteStreamOnStreamEx(&stream)?;
        let attrs = attributes(4)?;
        attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        attrs.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, manager)?;
        attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
        attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        let writer = MFCreateSinkWriterFromURL(None, &byte_stream, &attrs).map_err(ctx("create sink writer"))?;

        let out = MFCreateMediaType()?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_mbps * 1_000_000)?;
        out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        // Encode at most 1080 lines; the MF video processor scales on the GPU.
        let (ow, oh) = if height > 1080 { ((width * 1080 / height) & !1, 1080) } else { (width, height) };
        out.SetUINT64(&MF_MT_FRAME_SIZE, pack(ow, oh))?;
        out.SetUINT64(&MF_MT_FRAME_RATE, pack(FPS, 1))?;
        out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        let video = writer.AddStream(&out).map_err(ctx("H.264 stream"))?;

        let input = MFCreateMediaType()?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_ARGB32)?;
        input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        input.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
        input.SetUINT64(&MF_MT_FRAME_RATE, pack(FPS, 1))?;
        input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        // One keyframe per second (trims and clip starts precise to ~1 s without re-encoding),
        // constant bitrate (predictable file size). Passed as encoding parameters: NVENC ignores
        // ICodecAPI changes made after its types are set.
        let params = attributes(2)?;
        params.SetUINT32(&CODECAPI_AVEncMPVGOPSize, FPS)?;
        params.SetUINT32(&CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_CBR.0 as u32)?;
        writer.SetInputMediaType(video, &input, &params).map_err(ctx("video input"))?;

        let aout = MFCreateMediaType()?;
        aout.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        aout.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
        aout.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        aout.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)?;
        aout.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        aout.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)?;
        let audio = writer.AddStream(&aout).map_err(ctx("AAC stream"))?;

        let ain = MFCreateMediaType()?;
        ain.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        ain.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        ain.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        ain.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)?;
        ain.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        ain.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, CHANNELS * 2)?;
        ain.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SAMPLE_RATE * CHANNELS * 2)?;
        writer.SetInputMediaType(audio, &ain, None).map_err(ctx("audio input"))?;

        writer.BeginWriting().map_err(ctx("begin writing"))?;
        Ok(SegmentWriter { writer, stream, video, audio })
    }
}

pub fn pcm_sample(pcm: &[u8], time: i64) -> Result<IMFSample> {
    unsafe {
        let buf = MFCreateMemoryBuffer(pcm.len() as u32)?;
        let mut ptr = std::ptr::null_mut();
        buf.Lock(&mut ptr, None, None)?;
        std::ptr::copy_nonoverlapping(pcm.as_ptr(), ptr, pcm.len());
        buf.Unlock()?;
        buf.SetCurrentLength(pcm.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buf)?;
        sample.SetSampleTime(time)?;
        sample.SetSampleDuration(pcm.len() as i64 / 4 * HNS / SAMPLE_RATE as i64)?;
        Ok(sample)
    }
}

pub fn reader_from_stream(stream: &IRandomAccessStream) -> Result<IMFSourceReader> {
    unsafe {
        // Independent position: the same segment may be read by two saves.
        let s = stream.CloneStream()?;
        s.Seek(0)?;
        let bs = MFCreateMFByteStreamOnStreamEx(&s)?;
        MFCreateSourceReaderFromByteStream(&bs, None)
    }
}

pub fn reader_from_path(path: &Path) -> Result<IMFSourceReader> {
    unsafe { MFCreateSourceReaderFromURL(&HSTRING::from(path), None) }
}

/// Native stream indexes of the first video and first audio stream.
fn stream_indexes(r: &IMFSourceReader) -> Result<(u32, Option<u32>)> {
    let (mut video, mut audio) = (None, None);
    for i in 0..8u32 {
        let Ok(t) = (unsafe { r.GetNativeMediaType(i, 0) }) else { break };
        let major = unsafe { t.GetGUID(&MF_MT_MAJOR_TYPE)? };
        if major == MFMediaType_Video && video.is_none() {
            video = Some(i);
        } else if major == MFMediaType_Audio && audio.is_none() {
            audio = Some(i);
        }
    }
    Ok((video.ok_or_else(|| windows::core::Error::from(E_FAIL))?, audio))
}

pub struct Input {
    pub reader: IMFSourceReader,
    /// Absolute time of this input's t=0, in 100 ns units.
    pub offset: i64,
}

fn read(r: &IMFSourceReader, stream: u32) -> Result<(u32, u32, i64, Option<IMFSample>)> {
    let (mut idx, mut flags, mut ts, mut s) = (0u32, 0u32, 0i64, None);
    unsafe { r.ReadSample(stream, 0, Some(&mut idx), Some(&mut flags), Some(&mut ts), Some(&mut s))? };
    Ok((idx, flags, ts, s))
}

fn is_key(s: &IMFSample) -> bool {
    unsafe { s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0 }
}

const EOS: u32 = MF_SOURCE_READERF_ENDOFSTREAM.0 as u32;

/// Absolute time of the last keyframe at or before `from`, else the first keyframe after it.
fn find_start(inputs: &[Input], from: i64) -> Result<Option<i64>> {
    let mut best = None;
    for inp in inputs {
        let (v, _) = stream_indexes(&inp.reader)?;
        loop {
            let (_, flags, ts, s) = read(&inp.reader, v)?;
            if flags & EOS != 0 {
                break;
            }
            let Some(s) = s else { continue };
            if !is_key(&s) {
                continue;
            }
            let abs = inp.offset + ts;
            if abs <= from || best.is_none() {
                best = Some(abs);
            }
            if abs >= from {
                return Ok(best);
            }
        }
    }
    Ok(best)
}

/// Copies the compressed samples in [from, to) of `inputs` (in order) into an MP4 at `out`,
/// starting on a keyframe. No re-encoding.
pub fn remux(inputs: &[Input], from: i64, to: i64, out: &Path) -> Result<()> {
    let first = &inputs.first().ok_or_else(|| windows::core::Error::from(E_FAIL))?.reader;
    let (v0, a0) = stream_indexes(first)?;
    let Some(base) = find_start(inputs, from)? else { return Err(E_FAIL.into()) };
    unsafe {
        let attrs = attributes(1)?;
        attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(out), None, &attrs)?;
        let vt = first.GetNativeMediaType(v0, 0)?;
        let wv = writer.AddStream(&vt)?;
        writer.SetInputMediaType(wv, &vt, None)?;
        let wa = match a0 {
            Some(a) => {
                let at = first.GetNativeMediaType(a, 0)?;
                let w = writer.AddStream(&at)?;
                writer.SetInputMediaType(w, &at, None)?;
                Some(w)
            }
            None => None,
        };
        writer.BeginWriting()?;
        for inp in inputs {
            let r = &inp.reader;
            r.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(0i64))?;
            let (v, a) = stream_indexes(r)?;
            let streams = [Some((v, wv)), a.zip(wa)];
            for (src, dst) in streams.into_iter().flatten() {
                loop {
                    let (_, flags, ts, s) = read(r, src)?;
                    if flags & EOS != 0 {
                        break;
                    }
                    let Some(s) = s else { continue };
                    let abs = inp.offset + ts;
                    if abs < base || abs >= to {
                        continue;
                    }
                    s.SetSampleTime(abs - base)?;
                    // The MP4 sink computes durations from decode timestamps: shift them too.
                    if let Ok(dts) = s.GetUINT64(&MFSampleExtension_DecodeTimestamp) {
                        s.SetUINT64(&MFSampleExtension_DecodeTimestamp, (dts as i64 + inp.offset - base) as u64)?;
                    }
                    writer.WriteSample(dst, &s)?;
                }
            }
        }
        writer.Finalize()
    }
}

pub fn duration(path: &Path) -> Result<i64> {
    unsafe {
        let r = reader_from_path(path)?;
        let pv = r.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)?;
        Ok(u64::try_from(&pv)? as i64)
    }
}

/// Decodes the frame at `pos` (100 ns) scaled to `w`x`h`, as BGRA with opaque alpha.
pub fn thumbnail(path: &Path, pos: i64, w: u32, h: u32) -> Result<Vec<u8>> {
    thumbnails(path, &[pos], w, h)?.pop().ok_or_else(|| E_FAIL.into())
}

/// Same as [`thumbnail`] for several positions, with one decoder (timeline filmstrip).
pub fn thumbnails(path: &Path, positions: &[i64], w: u32, h: u32) -> Result<Vec<Vec<u8>>> {
    unsafe {
        let attrs = attributes(1)?;
        attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attrs)?;
        let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
        t.SetUINT32(&MF_MT_DEFAULT_STRIDE, w * 4)?;
        r.SetCurrentMediaType(video, None, &t)?;
        let mut frames = Vec::with_capacity(positions.len());
        for &pos in positions {
            r.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(pos))?;
            let mut last = None;
            loop {
                let (_, flags, ts, s) = read(&r, video)?;
                if flags & EOS != 0 {
                    break;
                }
                if let Some(s) = s {
                    let done = ts + HNS / FPS as i64 >= pos;
                    last = Some(s);
                    if done {
                        break;
                    }
                }
            }
            let s = last.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            let buf = s.ConvertToContiguousBuffer()?;
            let (mut ptr, mut len) = (std::ptr::null_mut(), 0u32);
            buf.Lock(&mut ptr, None, Some(&mut len))?;
            let n = (len as usize).min((w * h * 4) as usize);
            let mut out = std::slice::from_raw_parts(ptr, n).to_vec();
            buf.Unlock()?;
            out.resize((w * h * 4) as usize, 0);
            for px in out.chunks_exact_mut(4) {
                px[3] = 255;
            }
            frames.push(out);
        }
        Ok(frames)
    }
}

/// Prefixes a Media Foundation error with the step that failed.
pub fn ctx(step: &'static str) -> impl Fn(windows::core::Error) -> windows::core::Error {
    move |e| windows::core::Error::new(e.code(), format!("{step}: {}", e.message()))
}
