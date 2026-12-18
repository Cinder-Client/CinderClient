# Builds Cinder and packs a zip that can be shared:
#   dist\Cinder-<version>\  (launcher, DLL, plugins, README, licences)
#   dist\Cinder-<version>-windows-x64.zip
#
# Run from anywhere:  powershell -ExecutionPolicy Bypass -File packaging\make-package.ps1
# Build paths on this machine (C:\Users\<you>\...) are kept out of the files.

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Select-String -Path "Cargo.toml" -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$name = "Cinder-$version"
$dist = Join-Path $root "dist"
$out = Join-Path $dist $name
$targetDir = Join-Path $root "target\share"

# Rust records source paths (for error messages, also of code generated while
# building) and the linker the path of the debug-symbols file; keep the user's
# folders out of both. The project folder becomes "cinder", anything else in
# the user's profile "~" (the last matching remap wins). Flags are passed
# encoded (separated by 0x1F), so paths with spaces work.
$sep = [char]0x1F
function Set-RustFlags([string[]] $flags) { $env:CARGO_ENCODED_RUSTFLAGS = $flags -join $sep }
$remap = @("--remap-path-prefix=$env:USERPROFILE=~", "--remap-path-prefix=$root=cinder")
Set-RustFlags ($remap + @("-C", "link-arg=/PDBALTPATH:%_PDB%"))

Write-Host "Building Cinder $version..."
cargo build --release -p cinder-launcher -p cinder-core --target-dir $targetDir
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

# Plugins: the path remaps only (the linker flag above is for Windows binaries).
Set-RustFlags $remap
$plugins = @("invisible-typing", "show-hidden-channels", "message-logger", "anonymise-file-names", "read-all-notifications")
foreach ($p in $plugins) {
    Write-Host "Building plugin $p..."
    Push-Location (Join-Path $root "plugins\$p")
    cargo build --release --target wasm32-wasip2 --target-dir (Join-Path $targetDir "plugins")
    if ($LASTEXITCODE -ne 0) { Pop-Location; throw "plugin $p failed to build" }
    Pop-Location
}
Remove-Item Env:CARGO_ENCODED_RUSTFLAGS

if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force $out | Out-Null
Copy-Item (Join-Path $targetDir "release\cinder-launcher.exe") $out
Copy-Item (Join-Path $targetDir "release\cinder_core.dll") $out
Copy-Item (Join-Path $root "packaging\README.txt") $out
Copy-Item (Join-Path $root "LICENSE-MIT") $out
Copy-Item (Join-Path $root "LICENSE-APACHE") $out
foreach ($p in $plugins) {
    $dir = Join-Path $out "plugins\$p"
    New-Item -ItemType Directory -Force $dir | Out-Null
    Copy-Item (Join-Path $root "plugins\$p\plugin.json") $dir
    $wasm = ($p -replace "-", "_") + ".wasm"
    Copy-Item (Join-Path $targetDir "plugins\wasm32-wasip2\release\$wasm") (Join-Path $dir "plugin.wasm")
}

$zip = Join-Path $dist "$name-windows-x64.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path $out -DestinationPath $zip
Write-Host "Done: $zip"
