# Scope this fixture and capture to an ephemeral Windows runner and Odyssey's own window.
$ErrorActionPreference = 'Stop'
if ($env:PREVIEW_HOST -ne 'github-hosted' -or !$IsWindows) {
    throw 'Run on a GitHub-hosted Windows runner.'
}
$files = @(Get-ChildItem target/windows/*.exe)
if ($files.Count -ne 1) { throw 'Expected one tested release executable.' }
$exe = $files[0].FullName
$source = 'C:\Studio'
$settings = Join-Path $env:LOCALAPPDATA 'Odyssey/desktop-v1.txt'
if (Test-Path $settings) { throw 'Use a clean disposable profile.' }
New-Item -ItemType Directory -Path $source,'.\preview' | Out-Null
[IO.Directory]::CreateDirectory((Split-Path $settings)) | Out-Null
$styles = @()
foreach ($item in 'Archive,7,0','Audio,6,3','Brand,2,1','Clients,5,9','Editorial,4,0','Favorites,1,2','Footage,5,5','Illustrations,0,0','Inspiration,3,0','Photography,4,4','Projects,0,0','Shared,5,6','Templates,0,0','Website,6,0') {
    $name,$color,$symbol = $item.Split(',')
    $path = Join-Path $source $name
    New-Item -ItemType Directory -Path $path | Out-Null
    # Use the same path key and style fields as desktop/appearance.rs.
    $hash = [Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($path))
    $key = [Convert]::ToHexString([byte[]]$hash[15..0]).ToLowerInvariant()
    $styles += "style`t$key`t$color`t$symbol`t0"
}
Set-Content $settings $styles -Encoding utf8NoBOM
foreach ($name in 'Brief.md','Checklist.txt','Crew.csv','Field notes.txt','Schedule.csv','Sessions.md','Website.json','Storyboard.md','Timeline.csv','Travel notes.txt','Workshop.md') {
    Set-Content "$source\$name" 'Studio project notes'
}
foreach ($name in 'Interviews','Live recordings','Narration','Sound effects','Studio mixes','Voice overs') {
    New-Item -ItemType Directory -Path "$source\Audio\$name" | Out-Null
}
Set-Content "$source\Audio\Track list.csv" 'Name,Duration'
Set-Content "$source\Audio\Recording notes.txt" 'Microphone placement'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
# The fresh VM may start at 1024x768. Use a larger display when supported.
if (Get-Command Set-DisplayResolution -ErrorAction SilentlyContinue) {
    try { Set-DisplayResolution -Width 1920 -Height 1080 -Force }
    catch { Write-Warning "Keeping the runner's default display size." }
}
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class OdysseyView {
    [StructLayout(LayoutKind.Sequential)] public struct Bounds { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out Bounds rect);
    [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int width, int height, bool repaint);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
}
'@
$app = Start-Process -FilePath $exe -ArgumentList $source -PassThru
try {
    $null = $app.WaitForInputIdle(15000)
    for ($i = 0; $i -lt 60; $i++) {
        $app.Refresh()
        $window = $app.MainWindowHandle
        if ($window -ne [IntPtr]::Zero) { break }
        Start-Sleep -Milliseconds 200
    }
    function Save-OdysseyView([string]$name, [int]$width, [int]$height) {
        [uint32]$ownerId = 0
        $null = [OdysseyView]::GetWindowThreadProcessId($window,[ref]$ownerId)
        if ($ownerId -ne $app.Id) { throw 'Missing Odyssey window.' }
        if (![OdysseyView]::MoveWindow($window,0,0,$width,$height,$true)) { throw 'Resize failed.' }
        Start-Sleep -Seconds 3
        $rect = [OdysseyView+Bounds]::new()
        if (![OdysseyView]::GetWindowRect($window, [ref]$rect)) { throw 'Window bounds unavailable.' }
        $width = $rect.Right - $rect.Left
        $height = $rect.Bottom - $rect.Top
        Write-Host "$name window size $width x $height"
        $image = [Drawing.Bitmap]::new($width,$height,[Drawing.Imaging.PixelFormat]::Format24bppRgb)
        $graphics = [Drawing.Graphics]::FromImage($image)
        try {
            $dc = $graphics.GetHdc()
            try {
                if (![OdysseyView]::PrintWindow($window,$dc,2)) { throw 'Window capture failed.' }
            } finally { $graphics.ReleaseHdc($dc) }
            $image.Save((Join-Path $PWD "preview\$name.png"),[Drawing.Imaging.ImageFormat]::Png)
        } finally {
            $graphics.Dispose()
            $image.Dispose()
        }
    }
    function Send-OdysseyKeys([string]$keys) {
        $null = [OdysseyView]::SetForegroundWindow($window)
        if ([OdysseyView]::GetForegroundWindow() -ne $window) { throw 'Odyssey lost focus.' }
        [System.Windows.Forms.SendKeys]::SendWait($keys)
        Start-Sleep -Milliseconds 500
    }
    Save-OdysseyView '01-Grid' 1366 768
    Send-OdysseyKeys '^2'
    Save-OdysseyView '02-Details' 1366 768
    Send-OdysseyKeys '^1'
    Send-OdysseyKeys '{F3}'
    Send-OdysseyKeys '^l'
    Send-OdysseyKeys 'C:\Studio\Audio{ENTER}'
    Save-OdysseyView '03-Split' 1366 768
    Send-OdysseyKeys '{F3}'
    Send-OdysseyKeys '^+p'
    Save-OdysseyView '04-Commands' 1366 768
} finally {
    if (!$app.HasExited) { $null = $app.CloseMainWindow() }
}
