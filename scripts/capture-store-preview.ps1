# Scope this fixture and capture to an ephemeral Windows runner and Odyssey's own window.
$ErrorActionPreference = 'Stop'
if ($env:PREVIEW_HOST -ne 'github-hosted' -or !$IsWindows) {
    throw 'Run on a GitHub-hosted Windows runner.'
}
$exe = Join-Path $env:RUNNER_TEMP 'odyssey.exe'
$asset = 'https://github.com/Kochi-Labs/odyssey/releases/download/v1.0.0-rc.3/odyssey-1.0.0-rc.3-windows-x86_64.exe'
Invoke-WebRequest -Uri $asset -OutFile $exe
if ((Get-FileHash $exe -Algorithm SHA256).Hash -ne '6b9234870f1dfc1f0a0161b130c275b939550b5a44d753e0b5b6a7d198ba1150') {
    throw 'Unexpected RC3 executable.'
}
$source = 'C:\Projects'
$destination = 'C:\Archive'
New-Item -ItemType Directory -Path $source,$destination,'.\preview' | Out-Null
foreach ($folder in 'Architecture','Artwork','Brand guidelines','City guide','Concepts','Design review','Field notes','Illustrations','Inspiration','Maps','Meetings','Photography','Posters','Research','Sound design','Storyboards','Typography','Videos') {
    New-Item -ItemType Directory -Path (Join-Path $source $folder) | Out-Null
}
foreach ($folder in 'Annual reports','Brand assets','Brochures','Catalogues','Exhibitions','Field recordings','Interviews','Letters','Newsletters','Photo albums','Print editions','Publications','Reference library','Reports','Sketchbooks','Travel journals','Workshop notes') {
    New-Item -ItemType Directory -Path (Join-Path $destination $folder) | Out-Null
}
Set-Content "$source\Reading list.txt" 'Design and architecture'
Set-Content "$source\Spring schedule.csv" 'Project,Due'
Set-Content "$destination\Index.txt" 'Archived collections'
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
    [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr h, int id);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr SendMessage(IntPtr h, int msg, IntPtr w, string text);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
}
'@
$app = Start-Process -FilePath $exe -ArgumentList $source -PassThru
try {
    $null = $app.WaitForInputIdle(15000)
    for ($i = 0; $i -lt 60; $i++) {
        $app.Refresh()
        $window = $app.MainWindowHandle
        if ($window -ne [IntPtr]::Zero -and [OdysseyView]::GetDlgItem($window,8) -ne [IntPtr]::Zero) { break }
        Start-Sleep -Milliseconds 200
    }
    function Save-OdysseyView([string]$name, [int]$width, [int]$height) {
        [uint32]$ownerId = 0
        $null = [OdysseyView]::GetWindowThreadProcessId($window,[ref]$ownerId)
        if ($ownerId -ne $app.Id -or [OdysseyView]::GetDlgItem($window,8) -eq [IntPtr]::Zero) { throw 'Missing Odyssey window.' }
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
    Save-OdysseyView 'Folders' 1366 768
    # Use the same Split view and Go buttons as a user.
    $null = [OdysseyView]::SendMessage([OdysseyView]::GetDlgItem($window,8),0xF5,0,$null)
    Start-Sleep -Seconds 2
    $pathField = [OdysseyView]::GetDlgItem($window,106)
    if ($pathField -eq [IntPtr]::Zero) { throw 'Second folder pane did not open.' }
    $null = [OdysseyView]::SendMessage($pathField,0x0C,0,$destination)
    $null = [OdysseyView]::SendMessage([OdysseyView]::GetDlgItem($window,107),0xF5,0,$null)
    Save-OdysseyView 'Split' 1664 936
    Save-OdysseyView 'Stacked' 864 1080
} finally {
    if (!$app.HasExited) { $null = $app.CloseMainWindow() }
}
