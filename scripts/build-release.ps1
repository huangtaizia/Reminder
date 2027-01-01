# Builds the release files of the Rust app into release/ at the root of
# the repository:
#
#   reminder-<version>.exe          Windows (portable executable)
#   reminder_<version>-1_amd64.deb  Linux (Debian/Ubuntu package)
#   SHA256SUMS.txt                  checksums of both
#
# Needs on Windows: Rust (cargo). For the .deb: WSL with Ubuntu, and in it
# cargo, dpkg-deb, fakeroot, binutils, python3; cargo-zigbuild and zig in
# ~/.cache/reminder-zig for a package that also installs on older
# distributions (built without them otherwise).
param(
    [switch]$SkipWindows,
    [switch]$SkipLinux
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$out = Join-Path $root 'release'
$line = Select-String -Path (Join-Path $root 'rust\Cargo.toml') -Pattern '^version = "(.+)"' | Select-Object -First 1
$version = $line.Matches[0].Groups[1].Value
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
New-Item -ItemType Directory -Force $out | Out-Null

if (-not $SkipWindows) {
    Push-Location (Join-Path $root 'rust')
    try {
        cargo build --release
        if ($LASTEXITCODE -ne 0) { throw 'cargo build --release failed' }
        Copy-Item 'target\release\reminder.exe' (Join-Path $out "reminder-$version.exe") -Force
    } finally {
        Pop-Location
    }
}
if (-not $SkipLinux) {
    # The same path as WSL sees it (D:\a\b -> /mnt/d/a/b).
    $script = Join-Path $PSScriptRoot 'build-deb-wsl.sh'
    $wslScript = '/mnt/' + $script.Substring(0, 1).ToLower() + ($script.Substring(2) -replace '\\', '/')
    wsl -d Ubuntu -- bash $wslScript
    if ($LASTEXITCODE -ne 0) { throw 'the Linux package was not built' }
}

$sums = Join-Path $out 'SHA256SUMS.txt'
Get-ChildItem $out -File | Where-Object { $_.Name -ne 'SHA256SUMS.txt' } | Sort-Object Name | ForEach-Object {
    '{0}  {1}' -f (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower(), $_.Name
} | Set-Content -Path $sums -Encoding ascii
Get-ChildItem $out -File | Select-Object Name, Length
