<div align="center">

<h1><img src="./logo/banner-white.png" alt="Clipper" width="100%" /></h1>

**Native Windows 11 replay recorder that saves the last moments of your screen with one shortcut.**

![Version](https://img.shields.io/badge/version-0.1.0-c8f23a?style=flat-square&labelColor=0d0d10) [![Platform](https://img.shields.io/badge/platform-Windows%2011%20x64-4d71ff?style=flat-square&labelColor=0d0d10)](#prerequisites) [![Rust](https://img.shields.io/badge/rust-1.100.1-f74c00?style=flat-square&labelColor=0d0d10&logo=rust&logoColor=white)](#prerequisites) [![UI](https://img.shields.io/badge/ui-GPUI-7a4dff?style=flat-square&labelColor=0d0d10)](https://www.gpui.rs)

[Features](#features) • [Architecture](#architecture) • [Getting Started](#getting-started) • [Usage](#usage) • [Configuration](#configuration) • [Testing](#testing) • [Building](#building) • [Limitations](#known-limitations)

</div>

---

> [!NOTE]
> Clipper records the primary monitor, the system audio and the microphone from the moment it starts, and keeps recording when its window is closed. Footage stays in memory until you save a clip.

---

## Features

- **Instant replay**: press <kbd>Alt</kbd> + <kbd>C</kbd> to save the last 30 seconds, even while a game has focus.
- **Ready to paste**: each saved clip goes to the clipboard as an MP4 file.
- **Mixed audio**: system sound and microphone are recorded into one synchronized track, with a choice of device for each.
- **Clip library**: browse, copy or delete clips. Deleted clips go to the Windows Recycle Bin.
- **Clip editor**: preview a clip with sound, trim it on a timeline and export the selection without re-encoding.
- **Background recording**: Clipper lives in the system tray and can start with Windows.

---

## Architecture

Clipper is a single Rust process built on [GPUI](https://www.gpui.rs). One thread captures and encodes the screen, short-lived workers prepare and finalize segments, and saving and trimming share the same remuxer, which copies compressed samples instead of encoding them again.

```mermaid
flowchart LR
    M[Primary monitor] --> R[Recording thread]
    S[System audio] --> X[48 kHz mix]
    I[Microphone] --> X
    X --> R
    R --> E[H.264 + AAC encoder]
    E --> B[(Segments in memory)]
    B -->|Alt+C| U[Remuxer]
    U --> C[MP4 clip]
    C --> T[Clip editor]
    T -->|Export| U
```

```
clipper/
├── src/
│   ├── main.rs          # Entry point: config, app state, events, log file
│   ├── recorder.rs      # Screen capture loop and rolling segment buffer
│   ├── encoder.rs       # Media Foundation writer, 60 fps H.264 and AAC in memory
│   ├── audio.rs         # WASAPI loopback and microphone, device list
│   ├── pcm.rs           # Sample placement on the timeline and mixing
│   ├── media.rs         # MP4 reading, thumbnails and the shared remuxer
│   ├── player.rs        # Clip playback, video and sound in step
│   ├── scrub.rs         # Frame previews while dragging the timeline
│   ├── sys.rs           # Tray, global shortcut, clipboard, autostart, single instance
│   ├── ui.rs            # Library window, title bar and keyboard input
│   └── ui/              # Theme and motion, editor, settings, timeline
├── scripts/
│   ├── Verify.ps1       # Debug build, tests, optional capture check, release build
│   └── Window.ps1       # Captures the Clipper window to a PNG
├── logo/                # Banners, icon and symbol
├── build.rs             # Embeds the icon in the executable
└── Cargo.toml
```

---

## Getting Started

### Prerequisites

- **Windows 11** x64 with an up-to-date GPU driver
- **Rust** `1.100.1`, MSVC toolchain (GPUI does not compile on 1.98)
- **Visual Studio C++ Build Tools**
- **Windows SDK**, including `fxc.exe`

Run the commands below from an x64 Developer PowerShell.

### Setup

```powershell
git clone https://github.com/tthuna/clipper.git
cd clipper
rustup override set 1.100.1
cargo build --release --locked
```

### Running

```powershell
# Open the library and start recording
.\target\release\clipper.exe

# Start recording in the tray, without a window
.\target\release\clipper.exe --background
```

Click the tray icon to open the library. Closing the window does not stop the recording: choose **Quit** in the tray menu for that. Launching Clipper again opens the library of the running instance.

---

## Usage

| Shortcut | Where | Action |
|---|---|---|
| <kbd>Alt</kbd> + <kbd>C</kbd> | Anywhere | Save the last replay |
| <kbd>Space</kbd> | Editor | Play or pause the selection |
| <kbd>←</kbd> / <kbd>→</kbd> | Editor | Move the playhead |
| <kbd>Shift</kbd> + <kbd>←</kbd> / <kbd>→</kbd> | Editor | Move the start of the selection |
| <kbd>Ctrl</kbd> + <kbd>←</kbd> / <kbd>→</kbd> | Editor | Move the end of the selection |
| <kbd>Esc</kbd> | Editor, settings | Go back |

Clips are saved to `%USERPROFILE%\Videos\Clipper` at 60 fps, in the resolution of the primary monitor. An export creates a new file ending in `_trim` and leaves the original untouched. Exports start on a video keyframe, so a cut can include up to about one extra second.

---

## Configuration

Change these in **Settings**. They are stored in `%APPDATA%\Clipper\config.toml`.

| Setting | Key | Default | Values |
|---|---|---|---|
| Replay duration | `buffer_secs` | `30` | 5 to 300 seconds |
| Video bitrate | `bitrate` | `8` | 1 to 50 Mb/s |
| Shortcut | `hotkey` | `Alt+C` | A key with a modifier, or F1 to F24 |
| Audio output | `output_device` | Windows default | A device, or `off` |
| Microphone | `input_device` | Windows default | A device, or `off` |
| Accent color | `accent` | `Lime` | `Lime`, `Green`, `Cyan`, `Blue`, `Violet`, `Pink`, `Orange` or `Yellow` |
| Start with Windows | `autostart` | `false` | `true` or `false` |

Memory use grows with duration and bitrate. The video alone takes about 30 MB for 30 seconds at 8 Mb/s, and about 1.9 GB for 300 seconds at 50 Mb/s. Clipper also keeps the neighboring segments, so plan for more.

After moving the executable, launch it once from its new location to update the Windows startup entry.

Errors are logged to `%APPDATA%\Clipper\clipper.log`.

---

## Testing

```powershell
# Unit tests
cargo test --locked

# Debug build, unit tests and release build
.\scripts\Verify.ps1

# Same, plus a real capture test, then launch Clipper
.\scripts\Verify.ps1 -Record -Launch
```

> [!WARNING]
> `-Record` captures your real screen and sound for 13 seconds and leaves the MP4 files in a temporary folder. Close sensitive windows first.

With `ffmpeg` and `ffprobe` on `PATH`, `-Record` also decodes the files and checks that audio and video durations differ by 50 ms at most. This check expects a 1920 × 1080 primary monitor. Clipper itself needs neither tool.

The other ignored tests are manual diagnostics. Most read a clip from `CLIPPER_TEST_CLIP`, and `trim_file` writes to `CLIPPER_TEST_OUT`.

To capture the interface, run one of these, then bring Clipper to the front within five seconds:

```powershell
# Library
.\scripts\Window.ps1 grid

# Editor, with a clip already open
.\scripts\Window.ps1 editor
```

---

## Building

```powershell
cargo build --release --locked
```

The executable is written to `target\release\clipper.exe`.

---

## Known Limitations

- Only the primary monitor is recorded. Restart Clipper after switching monitor or resolution if the recording does not follow.
- Windows may show a border around the recorded screen, or deliver frames less often than requested.
- Hardware encoding is requested, but depends on the GPU and its driver.
- If capture fails, for example after a GPU driver reset, Clipper retries every five seconds.
- CPU, GPU and total memory use have not been measured yet.
