use crate::{
    Config,
    audio::{self, Audio},
    encoder::{Encoder, Transfer},
    media::{self, HNS, Input, Segment},
};
use anyhow::{Context, Result};
use std::{
    cell::RefCell,
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, mpsc::*},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    Foundation::TimeSpan,
    Graphics::{
        Capture::*,
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Foundation::*,
        Graphics::{
            Direct3D::*,
            Direct3D11::*,
            Dxgi::{IDXGIDevice, IDXGISurface1},
            Gdi::*,
        },
        Media::MediaFoundation::*,
        UI::WindowsAndMessaging::*,
        System::WinRT::{Direct3D11::*, Graphics::Capture::*},
    },
    core::{Interface, factory},
};

pub enum Request {
    Save(PathBuf, Sender<Result<()>>),
    Settings(Config),
    Stop,
}
pub fn save(tx: &Sender<Request>, path: PathBuf) -> Result<()> {
    let (s, r) = channel();
    tx.send(Request::Save(path, s))
        .map_err(|_| anyhow::anyhow!("Capture unavailable"))?;
    r.recv().context("Capture unavailable")?
}
type Pending = JoinHandle<Result<Arc<Segment>>>;
fn collect(
    jobs: &mut VecDeque<Pending>,
    segments: &mut VecDeque<Arc<Segment>>,
    limit: i64,
    wait: bool,
) -> Result<()> {
    while jobs.front().is_some_and(|j| wait || j.is_finished()) {
        segments.push_back(
            jobs.pop_front()
                .unwrap()
                .join()
                .ok()
                .context("Finalize worker failed")??,
        );
    }
    let mut total = segments.iter().map(|s| s.span).sum::<i64>();
    while let Some(first) = segments.front()
        && total - first.span >= limit
    {
        total -= first.span;
        segments.pop_front();
    }
    Ok(())
}
/// Windows Graphics Capture leaves the cursor out when a fullscreen game is
/// presented directly (independent flip, as Minecraft does): paint it ourselves.
/// Drawn over a cursor that was already captured, it lands on the same pixels.
fn draw_cursor(texture: &ID3D11Texture2D) {
    unsafe {
        let mut info = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if GetCursorInfo(&mut info).is_err() || info.flags.0 & CURSOR_SHOWING.0 == 0 {
            return;
        }
        let mut icon = ICONINFO::default();
        if GetIconInfo(info.hCursor.into(), &mut icon).is_err() {
            return;
        }
        let (x, y) = (
            info.ptScreenPos.x - icon.xHotspot as i32,
            info.ptScreenPos.y - icon.yHotspot as i32,
        );
        let _ = DeleteObject(icon.hbmMask.into());
        let _ = DeleteObject(icon.hbmColor.into());
        let Ok(surface) = texture.cast::<IDXGISurface1>() else {
            return;
        };
        let Ok(dc) = surface.GetDC(false) else {
            return;
        };
        let _ = DrawIconEx(dc, x, y, info.hCursor.into(), 0, 0, 0, None, DI_NORMAL);
        let _ = surface.ReleaseDC(None);
    }
}
/// Records until `Stop`. A GPU driver reset or a display change makes `record`
/// fail: report it, then start again with the latest settings.
pub fn run(rx: Receiver<Request>, mut cfg: Config, status: impl Fn(Result<()>)) {
    let last = RefCell::new(String::new());
    loop {
        let result = record(&rx, &mut cfg, || {
            last.borrow_mut().clear();
            status(Ok(()))
        });
        let Err(e) = result else { return };
        // The same error on every attempt is reported once.
        let text = e.to_string();
        if last.replace(text.clone()) != text {
            status(Err(e))
        }
        if !wait(&rx, &mut cfg, Duration::from_secs(5)) {
            return;
        }
    }
}
/// Answers requests while nothing records. False: stop for good.
fn wait(rx: &Receiver<Request>, cfg: &mut Config, delay: Duration) -> bool {
    let end = Instant::now() + delay;
    loop {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(Request::Save(_, s)) => {
                let _ = s.send(Err(anyhow::anyhow!("Capture unavailable")));
            }
            Ok(Request::Settings(c)) => *cfg = c,
            Ok(Request::Stop) | Err(RecvTimeoutError::Disconnected) => return false,
            Err(RecvTimeoutError::Timeout) => return true,
        }
    }
}
pub fn record(rx: &Receiver<Request>, cfg: &mut Config, ready: impl FnOnce()) -> Result<()> {
    unsafe {
        let _com = media::com_init()?;
        let (mut device, mut context) = (None, None);
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
        let (device, context) = (device.unwrap(), context.unwrap());
        let _ = context
            .cast::<ID3D11Multithread>()?
            .SetMultithreadProtected(true);
        let (mut token, mut mgr) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut mgr)?;
        let mgr = mgr.unwrap();
        mgr.ResetDevice(&device, token)?;
        let d: IDirect3DDevice =
            CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast()?;
        let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let item: GraphicsCaptureItem =
            factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?
                .CreateForMonitor(monitor)?;
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &d,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            3,
            size,
        )?;
        let session = pool.CreateCaptureSession(&item)?;
        session.SetIsCursorCaptureEnabled(true)?;
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetMinUpdateInterval(TimeSpan { Duration: HNS / 60 });
        let prepare = |rate: u32| {
            let manager = Transfer(mgr.clone());
            thread::spawn(move || -> Result<Transfer<Encoder>> {
                let _com = media::com_init()?;
                Ok(Transfer(Encoder::new(
                    manager.take(),
                    size.Width as _,
                    size.Height as _,
                    rate,
                )?))
            })
        };
        let take = |job: JoinHandle<Result<Transfer<Encoder>>>| -> Result<Encoder> {
            Ok(job.join().ok().context("Encoder worker failed")??.take())
        };
        let mut encoder = take(prepare(cfg.bitrate))?;
        let mut spare = prepare(cfg.bitrate);
        let mut jobs = VecDeque::new();
        let mut history = VecDeque::new();
        let mut textures: Vec<ID3D11Texture2D> = Vec::with_capacity(8);
        let mut audio = Audio::new(cfg);
        session.StartCapture()?;
        let mut frame = 0i64;
        let mut origin = audio::now()?;
        let mut signal = Some(ready);
        let mut requested_rate = cfg.bitrate;
        let mut pending_save = None;
        loop {
            let deadline = origin + frame * HNS / 60;
            let delay = deadline - audio::now()?;
            if delay > 0 {
                thread::sleep(Duration::from_nanos(delay as u64 * 100));
            }
            if delay < -HNS / 2 {
                origin -= delay;
            }
            while pending_save.is_none() {
                match rx.try_recv() {
                    Ok(Request::Stop) | Err(TryRecvError::Disconnected) => {
                        session.Close()?;
                        pool.Close()?;
                        return Ok(());
                    }
                    Ok(Request::Settings(c)) => {
                        audio.configure(&c);
                        *cfg = c
                    }
                    Ok(Request::Save(p, s)) => {
                        pending_save = Some((p, s));
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
            let index = frame as usize % 8;
            let current = pool.TryGetNextFrame().ok();
            if let Some(f) = current {
                let src: ID3D11Texture2D = f
                    .Surface()?
                    .cast::<IDirect3DDxgiInterfaceAccess>()?
                    .GetInterface()?;
                if textures.is_empty() {
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    src.GetDesc(&mut desc);
                    desc.MiscFlags = D3D11_RESOURCE_MISC_GDI_COMPATIBLE.0 as _;
                    desc.BindFlags = (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as _;
                    for _ in 0..8 {
                        let mut tex = None;
                        device.CreateTexture2D(&desc, None, Some(&mut tex))?;
                        textures.push(tex.unwrap());
                    }
                }
                context.CopyResource(&textures[index], &src);
                f.Close()?;
                draw_cursor(&textures[index]);
            } else if textures.is_empty() {
                if let Some((_, s)) = pending_save.take() {
                    let _ = s.send(Err(anyhow::anyhow!("Waiting for first frame")));
                }
                thread::sleep(Duration::from_millis(10));
                origin = audio::now()?;
                continue;
            } else {
                context.CopyResource(&textures[index], &textures[(index + 7) % 8]);
            }
            // Delay both tracks by two frames so loopback packets arrive before
            // their corresponding video frame is submitted.
            frame += 1;
            if frame <= 2 {
                continue;
            }
            let output = frame - 3;
            encoder.push(
                &textures[output as usize % 8],
                &audio.read(origin + output * HNS / 60),
            )?;
            // Allow even consecutive saves to collect at least one AAC packet.
            let request = if encoder.frames >= 4 {
                pending_save.take()
            } else {
                None
            };
            if let Some(f) = signal.take() {
                f()
            }
            let limit = cfg.buffer_secs as i64 * HNS;
            let changed = cfg.bitrate != requested_rate && encoder.frames >= 4;
            if changed {
                let old = std::mem::replace(&mut spare, prepare(cfg.bitrate));
                thread::spawn(move || {
                    let _com = media::com_init();
                    drop(old.join());
                });
                requested_rate = cfg.bitrate;
            }
            if encoder.frames >= cfg.buffer_secs.max(10) as i64 * 60 || request.is_some() || changed
            {
                let next = take(spare)?;
                let old = Transfer(std::mem::replace(&mut encoder, next));
                jobs.push_back(thread::spawn(move || {
                    let _com = media::com_init()?;
                    Ok(Arc::new(old.take().finish()?))
                }));
                spare = prepare(cfg.bitrate);
            }
            collect(&mut jobs, &mut history, limit, request.is_some())?;
            if let Some((out, reply)) = request {
                let segments = history.clone();
                thread::spawn(move || {
                    let result = (|| {
                        let _com = media::com_init()?;
                        let end = segments.iter().map(|s| s.span).sum::<i64>();
                        let list = segments.into_iter().map(Input::Ram).collect::<Vec<_>>();
                        media::remux(&list, (end - limit).max(0), end, &out)
                    })();
                    let _ = reply.send(result);
                });
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waiting_refuses_saves_keeps_settings_and_stops() {
        let (tx, rx) = channel();
        let (reply, answer) = channel();
        let mut cfg = Config::default();
        let changed = Config {
            buffer_secs: 45,
            ..Config::default()
        };
        tx.send(Request::Settings(changed)).unwrap();
        tx.send(Request::Save(PathBuf::new(), reply)).unwrap();
        assert!(wait(&rx, &mut cfg, Duration::ZERO));
        assert_eq!(cfg.buffer_secs, 45);
        assert!(answer.recv().unwrap().is_err());
        tx.send(Request::Stop).unwrap();
        assert!(!wait(&rx, &mut cfg, Duration::from_secs(60)));
    }
}
