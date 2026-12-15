use crate::{Config, media::HNS};
use anyhow::Result;
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        Media::Audio::*,
        System::{
            Com::{StructuredStorage::PropVariantToStringAlloc, *},
            Performance::*,
        },
    },
    core::{GUID, HSTRING},
};

/// Device setting meaning "record nothing from this side".
pub const OFF: &str = "off";
// PKEY_Device_FriendlyName
const FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};
pub const FORMAT: WAVEFORMATEX = WAVEFORMATEX {
    wFormatTag: 1,
    nChannels: 2,
    nSamplesPerSec: 48000,
    nAvgBytesPerSec: 192000,
    nBlockAlign: 4,
    wBitsPerSample: 16,
    cbSize: 0,
};

pub fn now() -> Result<i64> {
    unsafe {
        let (mut n, mut f) = (0, 0);
        QueryPerformanceFrequency(&mut f)?;
        QueryPerformanceCounter(&mut n)?;
        Ok((n as i128 * HNS as i128 / f as i128) as i64)
    }
}
/// The endpoint with this id, or the Windows default when the id is empty.
pub fn endpoint(flow: EDataFlow, id: &str) -> Result<IMMDevice> {
    unsafe {
        let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        Ok(if id.is_empty() || id == OFF {
            e.GetDefaultAudioEndpoint(flow, eConsole)?
        } else {
            e.GetDevice(&HSTRING::from(id))?
        })
    }
}
/// Active endpoints as (id, friendly name). Needs COM on the calling thread.
pub fn devices(flow: EDataFlow) -> Result<Vec<(String, String)>> {
    unsafe {
        let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let list = e.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        let mut out = vec![];
        for i in 0..list.GetCount()? {
            let d = list.Item(i)?;
            let raw = d.GetId()?;
            let id = raw.to_string()?;
            CoTaskMemFree(Some(raw.0 as _));
            let name = d
                .OpenPropertyStore(STGM_READ)
                .and_then(|s| s.GetValue(&FRIENDLY_NAME))
                .ok()
                .and_then(|v| {
                    let p = PropVariantToStringAlloc(&v).ok()?;
                    let s = p.to_string().ok();
                    CoTaskMemFree(Some(p.0 as _));
                    s
                })
                .unwrap_or_else(|| id.clone());
            out.push((id, name));
        }
        out.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        Ok(out)
    }
}
struct Device {
    _client: IAudioClient,
    capture: IAudioCaptureClient,
    /// Timeline frame where the next packet continues the previous one.
    next: Option<i64>,
}
/// Within this distance a packet is treated as contiguous with the previous
/// one: timestamp rounding jitter must not leave gaps or overlaps (clicks).
const JITTER: i64 = 480;
fn frames_at(hns: i64) -> i64 {
    (hns as i128 * 48000 / HNS as i128) as i64
}
impl Device {
    // eRender captures what an output plays (loopback), eCapture a microphone.
    fn open(flow: EDataFlow, id: &str) -> Result<Self> {
        unsafe {
            let c: IAudioClient = endpoint(flow, id)?.Activate(CLSCTX_ALL, None)?;
            c.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                if flow == eRender { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 }
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                HNS / 5,
                0,
                &FORMAT,
                None,
            )?;
            let capture = c.GetService()?;
            c.Start()?;
            Ok(Self {
                _client: c,
                capture,
                next: None,
            })
        }
    }
    /// Places every pending packet in `buffer`, whose first slot is timeline frame `base`.
    fn drain(&mut self, base: i64, buffer: &mut [u8]) -> Result<()> {
        unsafe {
            let c = &self.capture;
            while c.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags, mut stamp) = (std::ptr::null_mut(), 0, 0, 0);
                c.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut stamp))?;
                let pos = contiguous(self.next, frames_at(stamp as i64));
                self.next = Some(pos + frames as i64);
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 && !data.is_null() {
                    let samples = std::slice::from_raw_parts(data, frames as usize * 4);
                    crate::pcm::place(buffer, samples, pos - base);
                }
                c.ReleaseBuffer(frames)?;
            }
            Ok(())
        }
    }
}
/// Keeps a packet glued to the end of the previous one unless its timestamp
/// is clearly elsewhere (a real gap, a device restart or accumulated drift).
fn contiguous(next: Option<i64>, stamped: i64) -> i64 {
    match next {
        Some(n) if (stamped - n).abs() < JITTER => n,
        _ => stamped,
    }
}
// A rolling PCM timeline. Unwritten positions stay silent, late packets
// are clipped and overlapping packets occupy the same time slots.
struct Source {
    flow: EDataFlow,
    id: String,
    device: Option<Device>,
    retry: i64,
    buf: Box<[u8; 32000]>,
}
// Sound of the chosen output (loopback) mixed with the chosen microphone.
// A missing device is retried every second; "off" records silence.
pub struct Audio {
    system: Source,
    mic: Source,
    /// Timeline frame of the next block: advances exactly 800 per video frame.
    cursor: Option<i64>,
}
impl Audio {
    pub fn new(cfg: &Config) -> Self {
        Self {
            system: Source::new(eRender, &cfg.output_device),
            mic: Source::new(eCapture, &cfg.input_device),
            cursor: None,
        }
    }
    pub fn configure(&mut self, cfg: &Config) {
        self.system.select(&cfg.output_device);
        self.mic.select(&cfg.input_device);
    }
    /// The 800 frames of audio that belong to the video frame at `time`.
    pub fn read(&mut self, time: i64) -> [u8; 3200] {
        let (base, resync) = block_start(self.cursor, frames_at(time));
        if resync {
            // The video clock jumped: buffered audio no longer lines up.
            self.system.buf.fill(0);
            self.mic.buf.fill(0);
        }
        self.cursor = Some(base + 800);
        let mut block = self.system.read(base);
        crate::pcm::mix(&mut block, &self.mic.read(base));
        block
    }
}
/// Rounding `time` independently for each frame would shift blocks by one
/// sample now and then; follow the cursor unless the clock really jumped.
fn block_start(cursor: Option<i64>, wanted: i64) -> (i64, bool) {
    match cursor {
        Some(c) if (wanted - c).abs() < 2400 => (c, false),
        Some(_) => (wanted, true),
        None => (wanted, false),
    }
}
impl Source {
    fn new(flow: EDataFlow, id: &str) -> Self {
        Self {
            flow,
            id: id.into(),
            device: None,
            retry: 0,
            buf: Box::new([0; 32000]),
        }
    }
    fn select(&mut self, id: &str) {
        if self.id != id {
            self.id = id.into();
            self.device = None;
            self.retry = 0;
        }
    }
    /// `base` is the timeline frame of the block to return.
    fn read(&mut self, base: i64) -> [u8; 3200] {
        if self.id != OFF && self.device.is_none() && base >= self.retry {
            self.device = Device::open(self.flow, &self.id).ok();
            self.retry = base + 48000;
        }
        if let Some(d) = &mut self.device
            && d.drain(base, &mut *self.buf).is_err()
        {
            self.device = None;
            self.retry = base + 48000;
        }
        let block = self.buf[..3200].try_into().unwrap();
        self.buf.copy_within(3200.., 0);
        self.buf[28800..].fill(0);
        block
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn jittery_packets_stay_contiguous() {
        // 480-frame packets whose stamps wobble by a few frames.
        let mut next = None;
        let mut starts = vec![];
        for (k, wobble) in [0i64, 2, -1, 3, -2].into_iter().enumerate() {
            let pos = contiguous(next, k as i64 * 480 + wobble);
            starts.push(pos);
            next = Some(pos + 480);
        }
        assert_eq!(starts, [0, 480, 960, 1440, 1920]);
        // A real gap is kept.
        assert_eq!(contiguous(Some(2400), 2400 + 4800), 7200);
    }
    #[test]
    fn blocks_advance_by_exactly_800() {
        assert_eq!(block_start(None, 1234), (1234, false));
        assert_eq!(block_start(Some(2034), 2035), (2034, false));
        assert_eq!(block_start(Some(2034), 2033), (2034, false));
        assert_eq!(block_start(Some(2034), 20000), (20000, true));
    }
}
