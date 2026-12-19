// Editor preview. A proxy thread decodes the whole clip once at low resolution
// into RAM, so dragging shows a frame at once. A second thread keeps the reader
// open and decodes the exact 720p frame for the latest requested position.
use crate::{
    media::{self, VIDEO},
    player::{H, W, yield_to_playback},
};
use anyhow::{Context, Result};
use futures::channel::mpsc;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    thread,
};

pub const DW: u32 = 320;
pub const DH: u32 = 180;
/// Frames kept in the proxy at most; longer clips keep every n-th frame.
const PROXY_FRAMES: i64 = 400;

#[derive(Default)]
struct Slot {
    pos: Option<i64>,
    stop: bool,
}
type Shared = Arc<(Mutex<Slot>, Condvar)>;
type Proxy = Arc<Mutex<Vec<(i64, Vec<u8>)>>>;

/// Stops both decoder threads when dropped.
pub struct Scrubber {
    shared: Shared,
    proxy: Proxy,
}
impl Scrubber {
    /// Asks for the exact frame at `pos`; an older pending request is replaced.
    pub fn request(&self, pos: i64) {
        self.shared.0.lock().unwrap().pos = Some(pos);
        self.shared.1.notify_one();
    }
    /// Nearest low-resolution frame, if the proxy has decoded that far.
    pub fn draft(&self, pos: i64) -> Option<Vec<u8>> {
        let p = self.proxy.lock().unwrap();
        let i = p.partition_point(|(t, _)| *t < pos);
        let (t, bytes) = p.get(i).or(p.last())?;
        // Not decoded up to `pos` yet.
        (i < p.len() || pos - t < crate::media::HNS / 10).then(|| bytes.clone())
    }
}
impl Drop for Scrubber {
    fn drop(&mut self) {
        self.shared.0.lock().unwrap().stop = true;
        self.shared.1.notify_one();
    }
}

/// The receiver yields (position, W×H BGRA frame) and closes if the file cannot be decoded.
pub fn spawn(path: PathBuf, duration: i64) -> (Scrubber, mpsc::Receiver<(i64, Vec<u8>)>) {
    let shared = Shared::default();
    let proxy = Proxy::default();
    let (mut tx, rx) = mpsc::channel(1);
    {
        let (path, shared) = (path.clone(), shared.clone());
        thread::spawn(move || {
            let Ok(_com) = media::com_init() else { return };
            let _ = run(&path, &shared, &mut tx);
        });
    }
    {
        let (shared, proxy) = (shared.clone(), proxy.clone());
        thread::spawn(move || {
            let Ok(_com) = media::com_init() else { return };
            let _ = build(&path, duration / PROXY_FRAMES, &shared, &proxy);
        });
    }
    (Scrubber { shared, proxy }, rx)
}

fn build(path: &Path, step: i64, shared: &Shared, proxy: &Proxy) -> Result<()> {
    let r = media::video_reader(path, DW, DH)?;
    let mut next = 0;
    while let Some((_, time, s)) = media::next(&r, VIDEO)? {
        yield_to_playback();
        if shared.0.lock().unwrap().stop {
            break;
        }
        if time >= next {
            let bytes = media::frame_bytes(&s, DW, DH)?;
            proxy.lock().unwrap().push((time, bytes));
            next = time + step;
        }
    }
    Ok(())
}

fn run(path: &Path, shared: &Shared, tx: &mut mpsc::Sender<(i64, Vec<u8>)>) -> Result<()> {
    let r = media::video_reader(path, W, H)?;
    loop {
        let pos = {
            let (lock, cv) = &**shared;
            let mut slot = cv
                .wait_while(lock.lock().unwrap(), |s| s.pos.is_none() && !s.stop)
                .unwrap();
            if slot.stop {
                return Ok(());
            }
            slot.pos.take().unwrap()
        };
        media::seek(&r, pos)?;
        let mut last = None;
        while let Some((_, time, s)) = media::next(&r, VIDEO)? {
            yield_to_playback();
            last = Some(s);
            // A newer request makes this frame useless: abandon the decode.
            if time >= pos || shared.0.lock().unwrap().pos.is_some() {
                break;
            }
        }
        if shared.0.lock().unwrap().pos.is_some() {
            continue;
        }
        let bytes = media::frame_bytes(&last.context("Missing video frame")?, W, H)?;
        // Blocks while the UI is behind; the next request keeps overwriting the slot.
        if futures::executor::block_on(futures::SinkExt::send(tx, (pos, bytes))).is_err() {
            return Ok(());
        }
    }
}
