 <div align="center">

<h1><img src="logo/banner-blanc.png" alt="Clipper"></h1>

**Lightweight Windows 11 replay recorder with real-time audio mixing and instant clip editing.**

A native desktop recorder that continuously captures your screen, cursor, microphone and system audio, allowing you to save, preview, trim and export the last moments of your gameplay.

</div>

---

## Overview

Clipper is a Windows 11 desktop replay recorder built with Rust and GPUI.

It continuously records the primary monitor and mixes system audio (WASAPI loopback) with microphone input into a single audio track. Its rolling buffer lets you save recent footage without having to record manually.

The application runs in the system tray, keeping recording active even when its main window is closed.

### Key features

- **Instant replay** — Save the last 30 seconds with a configurable keyboard shortcut.
- **Continuous capture** — Rolling video buffer with configurable duration and bitrate.
- **Audio mixing** — Capture system audio and microphone input into one synchronized track.
- **Clip editor** — Preview, trim and export recordings directly from the library.
- **Hardware encoding** — Requests hardware video encoding through Media Foundation.
- **Background recording** — Minimize the interface without interrupting capture.
- **Windows startup** — Optionally launch Clipper automatically with Windows.

## Preview

TODO: Add screenshots of the library, audio settings and clip editor.

---

## Getting Started

### Requirements

Clipper requires:

- Windows 11 x64.
- Media Foundation.
- An up-to-date GPU driver.
- Rust toolchain `1.100.1`.
- Visual Studio C++ Build Tools.
- Windows SDK including `fxc.exe`.
- An x64 Developer PowerShell environment.

### Build from source

Clone the repository and build the release executable:

```powershell
cargo build --release --locked
```

Launch Clipper:

```powershell
.\target\release\clipper.exe
```

To start recording without opening the initial window:

```powershell
.\target\release\clipper.exe --background
```

### First launch

Clipper runs in the system tray.

- The red tray icon opens the recording library.
- Closing the main window releases its UI resources without stopping recording.
- Use **Quit** from the tray menu to stop recording and exit the application.

---

## Capture & Recording

### Instant replay

<kbd>Alt</kbd> + <kbd>C</kbd> saves the most recent recording segment.

| Setting | Default | Range |
|---|---:|---:|
| Replay duration | 30 seconds | 5–300 seconds |
| Video bitrate | 8 Mb/s | 1–50 Mb/s |
| Video frame rate | TODO | 1–50 Mb/s* |

*The supplied configuration description does not specify a default frame-rate value. The documented bitrate range is 1–50 Mb/s.*

Clips are saved to:

```text
%USERPROFILE%\Videos\Clipper
```

After saving, Clipper copies the MP4 to the clipboard so it can be pasted using <kbd>Ctrl</kbd> + <kbd>V</kbd>.

If the clipboard is busy, the MP4 remains available on disk.

### Keyboard shortcuts

| Shortcut | Action |
|---|---|
| `Alt + C` | Save the last replay |
| `Space` | Play or pause the current selection |
| `Escape` | Cancel shortcut configuration |

The replay shortcut is configurable from the settings bar. Select the desired keys and press a modified shortcut or an F-key to assign it.

### Audio configuration

Clipper combines system audio and microphone input into a single recording track.

Open **Options audio** from the library to configure both devices.

Each input supports:

- Windows default device.
- A specific audio device.
- Disabled.

Changes apply immediately and are persisted in the application configuration.

---

## Clip Library & Editor

Click a recording card to open its editor.

### Trimming

The timeline provides three interactive controls:

- **White handles** — Define the beginning and end of the selection.
- **Green playhead** — Select the preview position.
- **Timeline** — Navigate through the recording.

Releasing a handle or the playhead triggers still-frame decoding.

Grabbing the timeline pauses playback.

### Playback

Select **Lire** or press <kbd>Space</kbd> to play the selected section from the current playhead.

Playback characteristics:

- Resolution: `1280 × 720`.
- Audio: Enabled.
- Output: Selected audio output device.
- Late frames: Dropped to preserve playback timing.

### Export

Export creates a new file by copying compressed samples through the shared remuxing pipeline.

The export begins at a video keyframe. Consequently, the actual cut can include approximately one additional second of footage.

### Deletion

Deleting a recording sends the file to the Windows Recycle Bin rather than immediately removing it permanently.

---

## Configuration

Clipper stores its configuration in:

```text
%APPDATA%\Clipper\config.toml
```

The settings bar provides access to:

- Replay buffer duration.
- Video bitrate.
- Keyboard shortcut.
- Windows startup behavior.

### Start with Windows

Enabling **Démarrer avec Windows** creates an entry in:

```text
HKCU\Software\Microsoft\Windows\CurrentVersion\Run
```

The entry contains the quoted path to the current executable and the `--background` argument.

**Important:** Disable this option before moving the executable. Otherwise, Windows may continue referencing its previous location.

---

## Building & Verification

### Verification script

Clipper includes a PowerShell verification script:

```powershell
.\scripts\Verify.ps1
```

This performs:

- Debug build.
- Release build.
- Unit tests.

For additional recording and UI verification:

```powershell
.\scripts\Verify.ps1 -Record -Launch
```

This also runs:

```powershell
cargo test --locked -- --ignored --nocapture
```

The recording test:

1. Records a real 13-second sample.
2. Checks consecutive 10-second saves.
3. Performs a 2–5 second trim.
4. Decodes a thumbnail.
5. Launches the release application.

Generated MP4 files remain in the temporary directory printed by the script.

> [!WARNING]
> Recording verification captures real desktop and audio content. Close sensitive windows and audio sources before running it.

If `ffmpeg` and `ffprobe` are available on `PATH`, the script additionally checks decoding and compares audio and video durations with a 50 ms tolerance.

Neither FFmpeg nor FFprobe is required by the application itself.

### UI verification

To inspect the library layout:

```powershell
.\scripts\Window.ps1 grid
```

Bring Clipper to the foreground within five seconds.

To inspect the editor:

```powershell
.\scripts\Window.ps1 editor
```

Open a clip before running this command.

These scripts send no clicks. Keep the application fully visible because `CopyFromScreen` also captures overlays.

---

## Performance & Resource Usage

Clipper uses a rolling recording buffer. Memory requirements increase with the configured buffer duration and video bitrate.

### Video buffer estimates

| Configuration | Approximate video storage |
|---|---:|
| 30 seconds at 8 Mb/s | 30 MB |
| 300 seconds at 50 Mb/s | 1.88 GB |

These estimates cover compressed video only. Audio and additional memory allocations are not included.

Rotation also retains adjoining segments.

### Measuring performance

To measure the release process:

1. Start Clipper in release mode.
2. Close the application window while keeping recording active.
3. Wait for two segment rotations.
4. Open Windows Task Manager.
5. Inspect CPU, working set and GPU Video Encode utilization.

The following targets are currently unverified:

| Metric | Target |
|---|---:|
| CPU usage | Below 1% |
| GPU Video Encode | Approximately 13% |
| Working set | Below 200 MB |

Actual resource consumption depends on hardware, drivers and recording settings.

---

## Implementation

### Recording pipeline

The recording thread owns the primary capture resources:

- Frame pool.
- Texture ring.
- Active writer.

Separate MTA workers handle writer preparation and finalization.

### Audio synchronization

Audio is placed on a 48 kHz timeline using WASAPI timestamps.

- Audio gaps are filled with silence.
- Each video frame corresponds to 800 stereo samples.
- System audio and microphone input are mixed into a single track.

### Editing pipeline

The trimming and replay-save paths share the same remuxer.

The editor requests ten timeline strip frames from a single decoder, while library grid images are stored in a window-owned memory cache.

Rendering is event-driven.

### Architecture overview

```mermaid
flowchart TD
    A[Primary monitor] --> B[Recording thread]
    C[System audio] --> D[Audio synchronization]
    E[Microphone] --> D

    B --> F[Frame pool / Texture ring]
    D --> G[48 kHz audio timeline]

    F --> H[Active writer]
    G --> H

    H --> I[Rolling recording segments]
    I --> J[Replay save]
    I --> K[Clip editor]

    K --> L[Shared remuxer]
    L --> M[Exported MP4]

    N[Library UI] --> O[Window-owned image cache]
    K --> P[Timeline decoder]
```

*Conceptual overview of the documented implementation; not a verified call graph.*

---

## Known Limitations

- Capture may leave a Windows recording border visible.
- Windows may decline the requested frame interval.
- Hardware encoding depends on the selected GPU adapter and driver support.
- Changing the primary monitor or display resolution requires reopening Clipper.
- Export cuts can include approximately one additional second because they begin at a video keyframe.
- Performance targets have not yet been verified on native Windows hardware.

---

## Verification Status

Clipper is a standalone implementation.

The source has passed Windows MSVC target type checking from Linux. However, the following still require native Windows verification:

- Windows release binary execution.
- GPU driver and hardware encoder behavior.
- Real-time capture and audio synchronization.
- Recording and editing integration tests.
- CPU, memory and GPU performance measurements.

Passing target type checking does not establish that the Windows application builds or runs successfully.

---

## License

TODO: Add the repository's verified license information and link to `LICENSE`.
