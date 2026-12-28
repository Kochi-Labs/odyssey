# Build and exercise the native Windows application before copying it to dist.
[CmdletBinding()]
param([string]$OutputDirectory = "$PSScriptRoot/../target/windows")

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$manifest = Join-Path $PSScriptRoot '../crates/odyssey-windows/Cargo.toml'
$target = 'x86_64-pc-windows-msvc'

function Invoke-CargoChecked {
    & cargo @args
    if ($LASTEXITCODE -ne 0) { throw "cargo $args failed ($LASTEXITCODE)" }
}

if (-not (Get-Command rc.exe -ErrorAction SilentlyContinue)) {
    $sdk = Get-ItemPropertyValue 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -Name KitsRoot10
    $compiler = Get-ChildItem "$sdk\bin\10.*\x64\rc.exe" |
        Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
    if (-not $compiler) { throw 'Install the Windows SDK resource compiler.' }
    $env:PATH = "$($compiler.DirectoryName);$env:PATH"
}

$metadata = Invoke-CargoChecked metadata --format-version 1 --no-deps --locked --manifest-path $manifest | ConvertFrom-Json
$linux = Invoke-CargoChecked metadata --format-version 1 --no-deps --locked --manifest-path "$PSScriptRoot/../Cargo.toml" | ConvertFrom-Json
$version = $metadata.packages[0].version
if ($version -ne ($linux.packages | Where-Object name -eq odyssey).version) {
    throw 'Windows and Linux package versions differ.'
}

$destination = Join-Path $OutputDirectory "odyssey-$version-windows-x86_64.exe"
if (Test-Path -LiteralPath $destination) { throw "File already exists at $destination" }
Invoke-CargoChecked test --locked --target $target --manifest-path $manifest
# Link the MSVC runtime into this executable so a clean machine can start it
# without installing the Visual C++ redistributable.
$previousFlags = $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS
try {
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = "$previousFlags -C target-feature=+crt-static".Trim()
    Invoke-CargoChecked build --release --locked --target $target --manifest-path $manifest
} finally {
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = $previousFlags
}
$exe = Join-Path $metadata.target_directory "$target/release/odyssey.exe"
if ((Get-Item -LiteralPath $exe).VersionInfo.ProductVersion -ne $version) {
    throw 'Missing or outdated Windows version resource.'
}

# Open a real, non-empty folder. Avoid ambiguous quoting of spaces and Unicode.
$fixture = Join-Path ([IO.Path]::GetTempPath()) ("Odyssey " + [char]0x03a9 + ' ' + [guid]::NewGuid())
[IO.Directory]::CreateDirectory($fixture) | Out-Null
try {
    [IO.File]::WriteAllText((Join-Path $fixture 'sample.txt'), 'Odyssey')
    $diagnostics = "$fixture.stderr"
    $process = Start-Process -FilePath $exe -ArgumentList @('--smoke-test', ('"' + $fixture + '"')) -PassThru -RedirectStandardError $diagnostics
    if (-not $process.WaitForExit(45000)) {
        $process.Kill()
        throw 'Windows folder check timed out.'
    }
    Get-Content -LiteralPath $diagnostics | Write-Host
    if ($process.ExitCode -ne 0) { throw "Windows folder check failed ($($process.ExitCode))" }
} finally {
    Remove-Item -LiteralPath "$fixture.stderr" -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $fixture -Recurse -Force
}
[IO.Directory]::CreateDirectory($OutputDirectory) | Out-Null
[IO.File]::Copy($exe, $destination, $false)
Get-FileHash -LiteralPath $destination -Algorithm SHA256
