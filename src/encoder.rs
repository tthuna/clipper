use crate::media::*;
use anyhow::{Context, Result};
use windows::{
    Storage::Streams::InMemoryRandomAccessStream,
    Win32::{Graphics::Direct3D11::*, Media::MediaFoundation::*},
    core::Interface,
};

pub struct Encoder {
    writer: IMFSinkWriter,
    stream: InMemoryRandomAccessStream,
    video: u32,
    audio: u32,
    pub frames: i64,
}
// The writer and manager are free-threaded. Transfer ownership only between
// MTA workers. The D3D immediate context is multithread protected.
pub struct Transfer<T>(pub T);
unsafe impl Send for Transfer<Encoder> {}
unsafe impl Send for Transfer<IMFDXGIDeviceManager> {}
impl<T> Transfer<T> {
    pub fn take(self) -> T {
        self.0
    }
}
impl Encoder {
    pub fn new(manager: IMFDXGIDeviceManager, width: u32, height: u32, mbps: u32) -> Result<Self> {
        unsafe {
            let stream = InMemoryRandomAccessStream::new()?;
            let bytes = MFCreateMFByteStreamOnStreamEx(&stream)?;
            let a = attrs()?;
            a.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            a.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            a.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            a.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, &manager)?;
            let writer = MFCreateSinkWriterFromURL(windows::core::PCWSTR::null(), &bytes, &a)?;
            let out = ty(&MFMediaType_Video, &MFVideoFormat_H264)?;
            let input = ty(&MFMediaType_Video, &MFVideoFormat_ARGB32)?;
            for (t, x, y) in [(&out, width, height), (&input, width, height)] {
                t.SetUINT64(&MF_MT_FRAME_SIZE, pair(x, y))?;
                t.SetUINT64(&MF_MT_FRAME_RATE, pair(60, 1))?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            }
            out.SetUINT32(&MF_MT_AVG_BITRATE, mbps * 1_000_000)?;
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, width * 4)?;
            let video = writer.AddStream(&out)?;
            let params = attrs()?;
            params.SetUINT32(&CODECAPI_AVEncMPVGOPSize, 60)?;
            params.SetUINT32(
                &CODECAPI_AVEncCommonRateControlMode,
                eAVEncCommonRateControlMode_CBR.0 as u32,
            )?;
            writer.SetInputMediaType(video, &input, &params)?;
            let aac = ty(&MFMediaType_Audio, &MFAudioFormat_AAC)?;
            let pcm = ty(&MFMediaType_Audio, &MFAudioFormat_PCM)?;
            for t in [&aac, &pcm] {
                t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000)?;
                t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            }
            aac.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24000)?;
            pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            pcm.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 192000)?;
            let audio = writer.AddStream(&aac)?;
            writer.SetInputMediaType(audio, &pcm, None)?;
            writer.BeginWriting()?;
            Ok(Self {
                writer,
                stream,
                video,
                audio,
                frames: 0,
            })
        }
    }
    pub fn push(&mut self, texture: &ID3D11Texture2D, pcm: &[u8; 3200]) -> Result<()> {
        unsafe {
            let t = self.frames * HNS / 60;
            let surface = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false).context("DXGISurfaceBuffer")?;
            let length = surface.cast::<IMF2DBuffer>()?.GetContiguousLength().context("ContiguousLength")?;
            surface.SetCurrentLength(length)?;
            let b = MFCreateMemoryBuffer(3200)?;
            let mut ptr = std::ptr::null_mut();
            b.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr(), ptr, 3200);
            b.Unlock()?;
            b.SetCurrentLength(3200)?;
            for (idx, buffer) in [(self.video, surface), (self.audio, b)] {
                let s = MFCreateSample()?;
                s.AddBuffer(&buffer)?;
                s.SetSampleTime(t)?;
                s.SetSampleDuration((self.frames + 1) * HNS / 60 - t)?;
                self.writer.WriteSample(idx, &s).with_context(|| format!("WriteSample stream {idx} frame {}", self.frames))?;
            }
            self.frames += 1;
            Ok(())
        }
    }
    pub fn finish(self) -> Result<Segment> {
        unsafe {
            self.writer.Finalize()?;
        }
        drop(self.writer);
        Ok(Segment {
            data: self.stream,
            span: self.frames * HNS / 60,
        })
    }
}
