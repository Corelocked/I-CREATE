# Builds the Windows installer and ZIP into target\dist. Needs Rust and Inno Setup 6.
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..\..").Path
$version = [regex]::Match((Get-Content "$root\Cargo.toml" -Raw), '(?m)^version = "([^"]+)"').Groups[1].Value
$iscc = @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup 6 is missing. Get it from https://jrsoftware.org/isdl.php' }

Push-Location $root
try {
    # This would replace the flags in .cargo\config.toml.
    Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
    cargo build --release --locked -p platform-desktop
    if ($LASTEXITCODE) { throw 'The build failed' }
    & $iscc /Qp "/DVersion=$version" "$PSScriptRoot\icreate.iss"
    if ($LASTEXITCODE) { throw 'The installer could not be made' }

    $files = "$root\target\dist\windows"
    if (Test-Path $files) { Remove-Item $files -Recurse }
    New-Item "$files\font-licenses" -ItemType Directory | Out-Null
    Copy-Item target\release\icreate.exe, README.md $files
    Copy-Item crates\text-engine\fonts\*-OFL.txt "$files\font-licenses"
    Compress-Archive "$files\*" "$root\target\dist\iCreate-$version-windows-x64.zip" -Force
    Remove-Item $files -Recurse
} finally {
    Pop-Location
}
Get-ChildItem "$root\target\dist" -File | Select-Object Name, Length
