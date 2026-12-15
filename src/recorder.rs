//! Replay buffer: Windows Graphics Capture (primary monitor) + WASAPI loopback,
//! encoded on the GPU into in-memory MP4 segments. Saving a clip remuxes the
//! last segments into one file without re-encoding.

use crate::media::{self, FPS, HNS, Input, SAMPLE_RATE, SegmentWriter};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{E_FAIL, HMODULE, POINT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Storage::Streams::IRandomAccessStream;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{IInspectable, Interface, Result};

/// COM pointers used only under the `Shared` mutex or moved whole to one thread.
struct Unshared<T>(T);
unsafe impl<T> Send for Unshared<T> {}

impl<T> Unshared<T> {
    // A method call makes closures capture the whole wrapper, not its (non-Send) field.
    fn into_inner(self) -> T {
        self.0
    }
}

/// Current time on the same clock as capture timestamps (QPC, in 100 ns units).
pub fn now_hns() -> i64 {
    let (mut c, mut f) = (0i64, 0i64);
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    (c as i128 * HNS as i128 / f.max(1) as i128) as i64
}

struct Writer {
    seg: SegmentWriter,
    /// Absolute time of t=0 in this segment.
    start: i64,
    /// End of the last written sample, relative to `start`.
    last: i64,
    /// Relative time where the next audio sample must start (keeps AAC gap-free).
    audio_next: i64,
}

struct Segment {
    stream: IRandomAccessStream,
    start: i64,
    end: i64,
}

struct Shared {
    manager: IMFDXGIDeviceManager,
    width: u32,
    height: u32,
    bitrate_mbps: u32,
    buffer_secs: u32,
    current: Option<Writer>,
    spare: Option<SegmentWriter>,
    spare_pending: bool,
    finalizing: Vec<JoinHandle<Option<Unshared<Segment>>>>,
    done: VecDeque<Segment>,
}

type SharedRef = Arc<Mutex<Unshared<Shared>>>;

pub struct Recorder {
    shared: SharedRef,
    stop_audio: Arc<AtomicBool>,
    _capture: Unshared<(GraphicsCaptureSession, Direct3D11CaptureFramePool)>,
}

unsafe impl Sync for Recorder {}

impl Shared {
    fn new_segment(&self) -> Result<SegmentWriter> {
        media::new_segment_writer(&self.manager, self.width, self.height, self.bitrate_mbps)
    }

    fn collect_finished(&mut self) {
        let (ready, pending): (Vec<_>, Vec<_>) = self.finalizing.drain(..).partition(|h| h.is_finished());
        self.finalizing = pending;
        for h in ready {
            if let Ok(Some(Unshared(seg))) = h.join() {
                self.done.push_back(seg);
            }
        }
        let keep_from = self.current.as_ref().map_or(i64::MAX, |w| w.start) - self.buffer_secs as i64 * HNS;
        while self.done.front().is_some_and(|s| s.end < keep_from) {
            self.done.pop_front();
        }
    }
}

/// Starts a new segment at `now`; the previous one is finalized on a worker thread.
fn rotate(arc: &SharedRef, sh: &mut Shared, now: i64) {
    let seg = match sh.spare.take().map(Ok).unwrap_or_else(|| sh.new_segment()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("segment writer: {e}");
            return;
        }
    };
    let next = Writer { seg, start: now, last: 0, audio_next: 0 };
    if let Some(old) = sh.current.replace(next) {
        let old = Unshared(old);
        sh.finalizing.push(std::thread::spawn(move || {
            media::com_init();
            let w = old.into_inner();
            unsafe { w.seg.writer.Finalize() }.ok()?;
            Some(Unshared(Segment { stream: w.seg.stream, start: w.start, end: w.start + w.last }))
        }));
    }
    sh.collect_finished();
    // Prepare the next encoder off the capture thread so rotation never stalls frames.
    if !sh.spare_pending {
        sh.spare_pending = true;
        let arc = arc.clone();
        let params = Unshared((sh.manager.clone(), sh.width, sh.height, sh.bitrate_mbps));
        std::thread::spawn(move || {
            media::com_init();
            let (manager, w, h, bitrate) = params.into_inner();
            // Built without the lock: encoder setup takes ~100 ms.
            let made = media::new_segment_writer(&manager, w, h, bitrate).ok();
            let mut g = arc.lock().unwrap();
            if g.0.bitrate_mbps == bitrate {
                g.0.spare = made;
            }
            g.0.spare_pending = false;
        });
    }
}

fn write_video(arc: &SharedRef, tex: &ID3D11Texture2D, t: i64) -> Result<()> {
    let mut g = arc.lock().unwrap();
    let sh = &mut g.0;
    let seg_len = sh.buffer_secs.max(10) as i64 * HNS;
    if sh.current.as_ref().is_none_or(|w| t - w.start >= seg_len) {
        rotate(arc, sh, t);
    }
    let Some(w) = sh.current.as_mut() else { return Ok(()) };
    let rel = t - w.start;
    if rel < 0 {
        return Ok(());
    }
    unsafe {
        let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)?;
        let len = buf.cast::<IMF2DBuffer>()?.GetContiguousLength()?;
        buf.SetCurrentLength(len)?;
        let s = MFCreateSample()?;
        s.AddBuffer(&buf)?;
        s.SetSampleTime(rel)?;
        s.SetSampleDuration(HNS / FPS as i64)?;
        w.seg.writer.WriteSample(w.seg.video, &s)?;
    }
    w.last = w.last.max(rel + HNS / FPS as i64);
    Ok(())
}

fn frames_to_hns(frames: i64) -> i64 {
    frames * HNS / SAMPLE_RATE as i64
}

fn hns_to_frames(t: i64) -> i64 {
    t * SAMPLE_RATE as i64 / HNS
}

/// Writes interleaved 16-bit stereo PCM captured at absolute time `t`.
fn write_audio(arc: &SharedRef, pcm: &[u8], t: i64) -> Result<()> {
    let mut g = arc.lock().unwrap();
    let Some(w) = g.0.current.as_mut() else { return Ok(()) };
    let mut rel = t - w.start;
    let mut data = pcm;
    // Drop what overlaps audio already written (or predates the segment).
    if rel < w.audio_next {
        let skip = (hns_to_frames(w.audio_next - rel) * 4) as usize;
        if skip >= data.len() {
            return Ok(());
        }
        data = &data[skip..];
        rel = w.audio_next;
    }
    // Fill holes with silence: the MP4 audio track ignores timestamps, so gaps would desync it.
    let gap = hns_to_frames(rel - w.audio_next);
    if gap > SAMPLE_RATE as i64 / 100 {
        let silence = vec![0u8; gap as usize * 4];
        unsafe { w.seg.writer.WriteSample(w.seg.audio, &media::pcm_sample(&silence, w.audio_next)?)? };
        w.audio_next += frames_to_hns(gap);
    }
    unsafe { w.seg.writer.WriteSample(w.seg.audio, &media::pcm_sample(data, w.audio_next)?)? };
    w.audio_next += frames_to_hns(data.len() as i64 / 4);
    w.last = w.last.max(w.audio_next);
    Ok(())
}

fn audio_loop(arc: SharedRef, stop: Arc<AtomicBool>) {
    media::com_init();
    while !stop.load(Ordering::Relaxed) {
        if let Err(e) = audio_session(&arc, &stop) {
            // Device removed or changed (headset plugged...): reopen the default one.
            eprintln!("audio: {e}");
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

fn audio_session(arc: &SharedRef, stop: &AtomicBool) -> Result<()> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = en.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            HNS, // 1 s device buffer
            0,
            &fmt,
            None,
        )?;
        let cap: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        let mut pos = now_hns();
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
            let mut got = false;
            while cap.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags, mut qpc) = (std::ptr::null_mut(), 0u32, 0u32, 0u64);
                cap.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))?;
                let len = frames as usize * 4;
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                let pcm = if silent { vec![0u8; len] } else { std::slice::from_raw_parts(data, len).to_vec() };
                cap.ReleaseBuffer(frames)?;
                let _ = write_audio(arc, &pcm, qpc as i64);
                pos = qpc as i64 + frames_to_hns(frames as i64);
                got = true;
            }
            // Loopback delivers nothing while the PC is silent: write silence ourselves.
            let now = now_hns();
            if !got && now - pos > HNS / 5 {
                let frames = hns_to_frames(now - HNS / 10 - pos);
                let _ = write_audio(arc, &vec![0u8; frames as usize * 4], pos);
                pos += frames_to_hns(frames);
            }
        }
        client.Stop()?;
        Ok(())
    }
}

impl Recorder {
    pub fn start(bitrate_mbps: u32, buffer_secs: u32) -> Result<Self> {
        unsafe {
            let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let item: GraphicsCaptureItem = interop.CreateForMonitor(monitor)?;
            let size = item.Size()?;

            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device: ID3D11Device = device.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            let context: ID3D11DeviceContext = context.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            // The encoder uses the device from its own threads.
            let _ = device.cast::<ID3D10Multithread>()?.SetMultithreadProtected(true);

            let (mut token, mut manager) = (0u32, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            manager.ResetDevice(&device, token)?;

            let shared: SharedRef = Arc::new(Mutex::new(Unshared(Shared {
                manager,
                width: size.Width as u32 & !1,
                height: size.Height as u32 & !1,
                bitrate_mbps,
                buffer_secs,
                current: None,
                spare: None,
                spare_pending: false,
                finalizing: Vec::new(),
                done: VecDeque::new(),
            })));

            let winrt_device: IDirect3DDevice =
                CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast()?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &winrt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                size,
            )?;
            let session = pool.CreateCaptureSession(&item)?;
            let _ = session.SetIsBorderRequired(false);
            let _ = session.SetIsCursorCaptureEnabled(true);
            let _ = session.SetMinUpdateInterval(TimeSpan { Duration: HNS / FPS as i64 });

            // Small ring of copies: the pool recycles its 2 surfaces, the encoder may still read ours.
            let ring: Arc<Mutex<Unshared<(Vec<ID3D11Texture2D>, usize, i64)>>> =
                Arc::new(Mutex::new(Unshared((Vec::new(), 0, 0))));
            let arc = shared.clone();
            let (dev, ctx) = (Unshared(device), Unshared(context));
            let handler = TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |pool, _| {
                let (dev, ctx) = (&dev.0, &ctx.0);
                let Some(pool) = pool.as_ref() else { return Ok(()) };
                let frame = pool.TryGetNextFrame()?;
                let t = frame.SystemRelativeTime()?.Duration;
                let mut r = ring.lock().unwrap();
                let (textures, next, last_t) = &mut r.0;
                if t - *last_t < HNS / FPS as i64 - 20_000 {
                    return Ok(()); // pace to 60 fps on a 144 Hz screen
                }
                *last_t = t;
                let src: ID3D11Texture2D = frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                src.GetDesc(&mut desc);
                if textures.is_empty() {
                    desc.BindFlags = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
                    desc.MiscFlags = 0;
                    desc.CPUAccessFlags = 0;
                    desc.Usage = D3D11_USAGE_DEFAULT;
                    for _ in 0..8 {
                        let mut tex = None;
                        dev.CreateTexture2D(&desc, None, Some(&mut tex))?;
                        textures.extend(tex);
                    }
                }
                let dst = &textures[*next % textures.len()];
                *next += 1;
                let mut dst_desc = D3D11_TEXTURE2D_DESC::default();
                dst.GetDesc(&mut dst_desc);
                if (dst_desc.Width, dst_desc.Height) != (desc.Width, desc.Height) {
                    // shortcut: resolution changes mid-session are skipped; restart the app to pick them up.
                    return Ok(());
                }
                ctx.CopyResource(dst, &src);
                if let Err(e) = write_video(&arc, dst, t) {
                    eprintln!("video: {e}");
                }
                Ok(())
            });
            pool.FrameArrived(&handler)?;
            session.StartCapture()?;

            let stop_audio = Arc::new(AtomicBool::new(false));
            {
                let (arc, stop) = (shared.clone(), stop_audio.clone());
                std::thread::spawn(move || audio_loop(arc, stop));
            }
            Ok(Self { shared, stop_audio, _capture: Unshared((session, pool)) })
        }
    }

    pub fn set_settings(&self, bitrate_mbps: u32, buffer_secs: u32) {
        let mut g = self.shared.lock().unwrap();
        if g.0.bitrate_mbps != bitrate_mbps {
            g.0.spare = None; // spare was built with the old bitrate
        }
        g.0.bitrate_mbps = bitrate_mbps;
        g.0.buffer_secs = buffer_secs;
    }

    /// Writes the last `buffer_secs` seconds to `out`. Blocks: call off the UI thread.
    pub fn save_clip(&self, out: &Path) -> Result<()> {
        media::com_init();
        let (handles, buffer_secs) = {
            let mut g = self.shared.lock().unwrap();
            if g.0.current.is_none() {
                return Err(E_FAIL.into()); // nothing captured yet
            }
            rotate(&self.shared, &mut g.0, now_hns());
            (std::mem::take(&mut g.0.finalizing), g.0.buffer_secs)
        };
        let finished: Vec<_> = handles.into_iter().filter_map(|h| h.join().ok().flatten()).collect();
        let segments: Vec<(IRandomAccessStream, i64, i64)> = {
            let mut g = self.shared.lock().unwrap();
            for Unshared(seg) in finished {
                g.0.done.push_back(seg);
            }
            g.0.done.iter().map(|s| (s.stream.clone(), s.start, s.end)).collect()
        };
        let end = segments.iter().map(|s| s.2).max().ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let from = end - buffer_secs as i64 * HNS;
        let inputs = segments
            .iter()
            .filter(|s| s.2 > from)
            .map(|(stream, start, _)| Ok(Input { reader: media::reader_from_stream(stream)?, offset: *start }))
            .collect::<Result<Vec<_>>>()?;
        media::remux(&inputs, from, end, out)
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop_audio.store(true, Ordering::Relaxed);
        let _ = self._capture.0.0.Close();
        let _ = self._capture.0.1.Close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records the real screen and audio, then checks save, trim and thumbnail.
    /// Run with: cargo test -- --ignored --nocapture
    #[test]
    #[ignore = "needs a real screen, GPU and audio device"]
    fn record_save_trim() {
        media::com_init();
        media::startup().unwrap();
        let rec = Recorder::start(8, 10).unwrap();
        std::thread::sleep(Duration::from_secs(13));
        let dir = std::env::temp_dir().join("clipper_selftest");
        std::fs::create_dir_all(&dir).unwrap();

        let clip = dir.join("clip.mp4");
        rec.save_clip(&clip).unwrap();
        let d = media::duration(&clip).unwrap();
        println!("clip: {:.2} s, {} bytes", d as f64 / HNS as f64, std::fs::metadata(&clip).unwrap().len());
        assert!((9 * HNS..=12 * HNS).contains(&d), "clip duration {d}");

        let trim = dir.join("trim.mp4");
        let input = media::Input { reader: media::reader_from_path(&clip).unwrap(), offset: 0 };
        media::remux(&[input], 2 * HNS, 5 * HNS, &trim).unwrap();
        let t = media::duration(&trim).unwrap();
        println!("trim: {:.2} s", t as f64 / HNS as f64);
        assert!((2 * HNS..=4 * HNS).contains(&t), "trim duration {t}");

        let px = media::thumbnail(&clip, HNS, 320, 180).unwrap();
        assert_eq!(px.len(), 320 * 180 * 4);

        // A second save right after must work too (back-to-back hotkey presses).
        std::thread::sleep(Duration::from_secs(2));
        let clip2 = dir.join("clip2.mp4");
        rec.save_clip(&clip2).unwrap();
        println!("clip2: {:.2} s", media::duration(&clip2).unwrap() as f64 / HNS as f64);
    }
}

