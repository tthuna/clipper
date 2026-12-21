# Contributing to Clipper

Bug reports and small fixes are welcome. Before starting a large change (a new feature, a new dependency, a rework), [open an issue](https://github.com/tthuna/clipper/issues) so we can agree on it first.

## Reporting a bug

Include your Windows version, GPU and driver version, the steps to reproduce, and what you expected to happen. Check your clips and logs for anything private before attaching them.

## Setup

You need Windows 11 x64, Rust `1.100.1` (MSVC toolchain), the Visual Studio C++ Build Tools and the Windows SDK. See the [README](README.md#getting-started).

## Checks

Run this from an x64 Developer PowerShell before opening a pull request:

```powershell
.\scripts\Verify.ps1
```

It builds the project and runs the unit tests. If you touch capture, audio or trimming, also run `.\scripts\Verify.ps1 -Record`, which records your primary display and system output for 13 seconds.

## Pull requests

- One topic per pull request.
- Say what changed, why, and how you tested it.
- Do not commit build output (`target/`).
