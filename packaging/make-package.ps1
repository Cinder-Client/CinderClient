# builds cinder and packs dist\Cinder-<version>\ + the windows-x64 zip
# run: powershell -ExecutionPolicy Bypass -File packaging\make-package.ps1
# local build paths get stripped from the binaries

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Select-String -Path "Cargo.toml" -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$name = "Cinder-$version"
$dist = Join-Path $root "dist"
$out = Join-Path $dist $name
$targetDir = Join-Path $root "target\share"

# remap source + pdb paths so no user folders end up in the files
# project -> cinder, rest of the profile -> ~ (last match wins). 0x1F separated so spaces work
$sep = [char]0x1F
function Set-RustFlags([string[]] $flags) { $env:CARGO_ENCODED_RUSTFLAGS = $flags -join $sep }
$remap = @("--remap-path-prefix=$env:USERPROFILE=~", "--remap-path-prefix=$root=cinder")
Set-RustFlags ($remap + @("-C", "link-arg=/PDBALTPATH:%_PDB%"))

Write-Host "Building Cinder $version..."
cargo build --release -p cinder-launcher -p cinder-core --target-dir $targetDir
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

# plugins only get the remaps, the linker flag is for the exes
Set-RustFlags $remap
$plugins = @("invisible-typing", "show-hidden-channels", "message-logger", "anonymise-file-names", "read-all-notifications", "relations-manager", "custom-sounds", "spotify-controls", "call-timer", "friend-alerts", "custom-notifications", "voice-narrator", "auto-status", "link-cleaner", "voice-log", "friend-activity", "game-night", "away-when-locked", "welcome-back", "server-pulse")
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
Copy-Item (Join-Path $root "LICENSE") $out
foreach ($p in $plugins) {
    $dir = Join-Path $out "plugins\$p"
    New-Item -ItemType Directory -Force $dir | Out-Null
    Copy-Item (Join-Path $root "plugins\$p\plugin.json") $dir
    $wasm = ($p -replace "-", "_") + ".wasm"
    Copy-Item (Join-Path $targetDir "plugins\wasm32-wasip2\release\$wasm") (Join-Path $dir "plugin.wasm")
    # next to the source too, so a plugin's folder from the repo works as it is
    Copy-Item (Join-Path $dir "plugin.wasm") (Join-Path $root "plugins\$p\plugin.wasm")
}

$zip = Join-Path $dist "$name-windows-x64.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path $out -DestinationPath $zip

# what gets uploaded to the installer api, under the names it serves
$upload = Join-Path $dist "upload-$version"
if (Test-Path $upload) { Remove-Item -Recurse -Force $upload }
New-Item -ItemType Directory -Force $upload | Out-Null
Copy-Item (Join-Path $targetDir "release\cinder-launcher.exe") (Join-Path $upload "cinder-injector.exe")
Copy-Item (Join-Path $targetDir "release\cinder_core.dll") (Join-Path $upload "cinder.dll")
$sums = Get-ChildItem $upload -File | ForEach-Object {
    "$((Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower())  $($_.Name)"
}
$sums | Set-Content -Encoding ascii (Join-Path $upload "SHA256SUMS.txt")

# the starter folder for people making plugins
$template = Join-Path $dist "plugin-template.zip"
$copy = Join-Path $targetDir "plugin-template"
if (Test-Path $copy) { Remove-Item -Recurse -Force $copy }
New-Item -ItemType Directory -Force (Join-Path $copy "src"), (Join-Path $copy "wit") | Out-Null
foreach ($f in @(".gitignore", "Cargo.toml", "plugin.json", "build.bat", "HOW-TO.txt", "src\lib.rs", "wit\plugin.wit")) {
    Copy-Item (Join-Path $root "plugin-template\$f") (Join-Path $copy $f)
}
Compress-Archive -Force -Path $copy -DestinationPath $template

Write-Host "Done: $zip"
Write-Host "Plugin template: $template"
Write-Host "Upload: $upload"
$sums | ForEach-Object { Write-Host "  $_" }
