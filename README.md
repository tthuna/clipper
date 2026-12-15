# Clipper

Windows 11 desktop replay recorder with a French GPUI interface. Clipper records the primary monitor, cursor, an output device (loopback) and a microphone, mixed into one track, while it runs. **Options audio** in the library picks both devices (Windows default, a specific device, or disabled); the choice applies immediately and is stored in the config. The red tray icon opens the library. Closing the window releases its images and leaves recording active. Use **Quit** in the tray menu to stop.

## Build

Use x64 Windows 11 with Media Foundation, an up-to-date GPU driver, rustup, Visual Studio C++ Build Tools and a Windows SDK including fxc.exe. Run from an x64 Developer PowerShell. Rust is pinned to 1.100.1.

```powershell
cargo build --release --locked
.\target\release\clipper.exe
```

Run with `--background` to omit the initial window. Enabling **Démarrer avec Windows** stores the quoted current executable path and that flag in HKCU's Run key. Disable it before moving the executable. Settings live in `%APPDATA%\Clipper\config.toml`.

## Capture and edit

- **Alt+C** saves the last 30 seconds by default to `%USERPROFILE%\Videos\Clipper`. Paste the file with Ctrl+V. If the clipboard is busy, the MP4 stays on disk.
- The settings bar controls buffer length (5–300 s), video rate (1–50 Mb/s), hotkey and startup. Select the keys and press a modified shortcut or F-key. Escape cancels.
- Click a card to trim. Drag the white handles or the green playhead and release to decode a still. **Lire** (or Space) plays the selection from the playhead at 1280×720 with sound on the chosen output; late frames are dropped to keep the clock. Grabbing the timeline pauses. Export copies compressed samples to a new file, beginning at a video keyframe, so a cut can include about one extra second. Delete sends the file to the recycle bin.
- Windows can retain a capture border or decline the frame interval request. The encoder requests hardware transforms. Driver support and the selected adapter determine which encoder runs. Reopen Clipper after changing the primary monitor or resolution.

## Verification

```powershell
.\scripts\Verify.ps1
.\scripts\Verify.ps1 -Record -Launch
```

The first command builds debug and release and runs unit tests. The second also runs `cargo test --locked -- --ignored --nocapture`, which records a real 13-second sample, checks consecutive 10-second saves, a 2–5 s trim and a decoded thumbnail, then launches the release app. The test keeps the MP4s in the printed temporary directory. Close sensitive windows and audio first. If ffmpeg and ffprobe are on PATH, the script checks decoding and compares audio and video durations with a 50 ms tolerance. Neither tool is used by the app.

With some clips in the library, run `.\scripts\Window.ps1 grid` and bring Clipper to the foreground within five seconds. Repeat with `.\scripts\Window.ps1 editor` after opening a clip. The script sends no clicks. Keep the window fully visible because CopyFromScreen also captures overlays.

Measure the release process with the window closed after two segment rotations. In Task Manager, check CPU, working set and the GPU Video Encode graph. The requested targets of under 1% CPU, roughly 13% video encode and under 200 MB working set at default settings are unverified. RAM scales with settings. A 300 s buffer at 50 Mb/s needs about 1.88 GB just for the compressed video, and rotation retains adjoining segments. The default 30 s at 8 Mb/s uses about 30 MB of video per full segment.

## Implementation

The recording thread owns the frame pool, texture ring and active writer. Separate MTA workers prepare and finalize writers. Audio is placed on a 48 kHz timeline using WASAPI timestamps, with silence for gaps. Each video frame corresponds to 800 stereo samples. The trim and save paths share the remuxer. Grid images live in a window-owned memory cache. The editor requests ten strip frames from a single decoder. Rendering is event driven.

This is a standalone implementation. The original repository was unavailable. The source passed Windows MSVC target type checking from Linux. The Windows binary, driver behavior, live test and performance need native verification.
