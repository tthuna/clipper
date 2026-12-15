[CmdletBinding()]
param([Parameter(Mandatory)][ValidateSet('grid','editor')][string]$View)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
if (-not ('ClipperWindow' -as [type])) {
    Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class ClipperWindow {
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr ctx);
}
'@
}
Write-Host 'Bring Clipper to the foreground and keep the entire window visible. Capture in 5 seconds.'
Start-Sleep -Seconds 5
$hwnd = [ClipperWindow]::GetForegroundWindow()
$target = Get-Process -Name clipper | Where-Object { $_.MainWindowHandle -eq $hwnd }
if (!$target -or $hwnd -eq [IntPtr]::Zero) { throw 'Clipper must be in front.' }
$old = [ClipperWindow]::SetThreadDpiAwarenessContext([IntPtr](-4))
try {
    $r = New-Object ClipperWindow+Rect
    if (![ClipperWindow]::GetWindowRect($hwnd,[ref]$r)) { throw 'Window bounds unavailable' }
    $bmp = New-Object Drawing.Bitmap ($r.Right-$r.Left),($r.Bottom-$r.Top)
    $graphics = [Drawing.Graphics]::FromImage($bmp)
    try {
        $graphics.CopyFromScreen($r.Left,$r.Top,0,0,$bmp.Size)
        if ([ClipperWindow]::GetForegroundWindow() -ne $hwnd) { throw 'Foreground changed. Capture discarded.' }
        $path = Join-Path $PWD ("clipper-$View-" + (Get-Date -Format yyyyMMdd-HHmmss) + '.png')
        $bmp.Save($path,[Drawing.Imaging.ImageFormat]::Png)
        Write-Output $path
    } finally { $graphics.Dispose(); $bmp.Dispose() }
} finally { [void][ClipperWindow]::SetThreadDpiAwarenessContext($old) }
