// Clip playback: one thread decodes video frames and releases each one at its
// wall-clock time, another plays the audio track through WASAPI. Both start
// from the same instant, so they stay in step for clip-length playback.
use crate::{
    audio,
    media::{self, AUDIO, HNS, VIDEO},
};
use anyhow::Result;
use futures::channel::mpsc;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{Media::Audio::*, Media::MediaFoundation::*, System::Com::CLSCTX_ALL};

pub const W: u32 = 1280;
pub const H: u32 = 720;
/// Least time for the audio device to open before the first frame is due.
const LEAD: Duration = Duration::from_millis(250);
/// Players with sound that are alive.
static PLAYING: AtomicUsize = AtomicUsize::new(0);
/// Blocks a background decoder during playback: together they starve the player.
pub fn yield_to_playback() {
    while PLAYING.load(Relaxed) > 0 {
        thread::sleep(Duration::from_millis(20))
    }
}

/// Stops its threads when dropped.
pub struct Player {
    stop: Arc<AtomicBool>,
    muted: bool,
}
impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if !self.muted {
            PLAYING.fetch_sub(1, Relaxed);
        }
    }
}
/// Plays `path` from `from` to `to` (100 ns units), muted without an `output`.
/// Sound gives playback priority over the background decoders. The receiver yields
/// (timestamp, W×H BGRA pixels) and closes when playback ends.
pub fn play(
    path: PathBuf,
    from: i64,
    to: i64,
    output: Option<String>,
) -> (Player, mpsc::Receiver<(i64, Vec<u8>)>) {
    let stop = Arc::new(AtomicBool::new(false));
    let (mut tx, rx) = mpsc::channel(1);
    let muted = output.is_none();
    if !muted {
        PLAYING.fetch_add(1, Relaxed);
    }
    let floor = Instant::now() + LEAD;
    // Set once the first frame is decoded, so a slow start delays playback instead of dropping frames.
    let clock = Arc::new(OnceLock::new());
    {
        let (path, stop, clock) = (path.clone(), stop.clone(), clock.clone());
        thread::spawn(move || {
            if let Ok(_com) = media::com_init() {
                let _ = video(&path, from, to, floor, &clock, &stop, &mut tx);
            }
            // Never leave the sound waiting after a failure.
            let _ = clock.set(Instant::now());
        });
    }
    if let Some(output) = output {
        let stop = stop.clone();
        thread::spawn(move || {
            let Ok(_com) = media::com_init() else { return };
            let _ = sound(&path, from, to, &output, &clock, &stop);
        });
    }
    (Player { stop, muted }, rx)
}
fn at(t0: Instant, offset: i64) -> Instant {
    t0 + Duration::from_nanos(offset.max(0) as u64 * 100)
}
fn video(
    path: &Path,
    from: i64,
    to: i64,
    floor: Instant,
    clock: &OnceLock<Instant>,
    stop: &AtomicBool,
    tx: &mut mpsc::Sender<(i64, Vec<u8>)>,
) -> Result<()> {
    let r = media::video_reader(path, W, H)?;
    if from > 0 {
        media::seek(&r, from)?
    }
    while let Some((_, t, s)) = media::next(&r, VIDEO)? {
        if stop.load(Relaxed) || t >= to {
            break;
        }
        // The seek lands on the previous keyframe: decode up to the start.
        if t + HNS / 60 <= from {
            continue;
        }
        let t0 = *clock.get_or_init(|| Instant::now().max(floor));
        let due = at(t0, t - from);
        let now = Instant::now();
        if now > due + Duration::from_millis(40) {
            continue; // Behind schedule: drop the frame, keep the clock.
        }
        if due > now {
            thread::sleep(due - now)
        }
        let bytes = media::frame_bytes(&s, W, H)?;
        if let Err(e) = tx.try_send((t, bytes))
            && e.is_disconnected()
        {
            break;
        }
    }
    Ok(())
}
fn sound(
    path: &Path,
    from: i64,
    to: i64,
    output: &str,
    clock: &OnceLock<Instant>,
    stop: &AtomicBool,
) -> Result<()> {
    unsafe {
        let r = media::reader_from_path(path, None)?;
        r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as _, false)?;
        r.SetStreamSelection(AUDIO, true)?;
        let t = media::ty(&MFMediaType_Audio, &MFAudioFormat_PCM)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 192000)?;
        r.SetCurrentMediaType(AUDIO, None, &t)?;
        if from > 0 {
            media::seek(&r, from)?
        }
        // Playback goes to the output chosen for recording ("off" = default).
        let c: IAudioClient = audio::endpoint(eRender, output)
            .or_else(|_| audio::endpoint(eRender, ""))?
            .Activate(CLSCTX_ALL, None)?;
        c.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            HNS / 5,
            0,
            &audio::FORMAT,
            None,
        )?;
        let render: IAudioRenderClient = c.GetService()?;
        let size = c.GetBufferSize()? as usize;
        let mut left = ((to - from) as i128 * 48000 / HNS as i128) as usize;
        let mut pending: Vec<u8> = vec![];
        let (mut done, mut started) = (false, false);
        while !stop.load(Relaxed) {
            let free = size - c.GetCurrentPadding()? as usize;
            while !done && pending.len() / 4 < free {
                match media::next(&r, AUDIO)? {
                    None => done = true,
                    Some((_, t, s)) => {
                        let bytes = media::sample_bytes(&s)?;
                        let skip = if t < from {
                            ((from - t) as i128 * 48000 / HNS as i128) as usize * 4
                        } else {
                            0
                        };
                        pending.extend_from_slice(bytes.get(skip..).unwrap_or_default());
                    }
                }
            }
            let n = free.min(pending.len() / 4).min(left);
            if n > 0 {
                let p = render.GetBuffer(n as u32)?;
                std::ptr::copy_nonoverlapping(pending.as_ptr(), p, n * 4);
                render.ReleaseBuffer(n as u32, 0)?;
                pending.drain(..n * 4);
                left -= n;
            }
            if !started {
                let t0 = *clock.wait();
                thread::sleep(t0.saturating_duration_since(Instant::now()));
                c.Start()?;
                started = true;
            }
            if left == 0 || (done && pending.len() < 4) {
                while !stop.load(Relaxed) && c.GetCurrentPadding()? > 0 {
                    thread::sleep(Duration::from_millis(10))
                }
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = c.Stop();
        Ok(())
    }
}
