# launcher icon: cinder.png -> cinder.ico, cropped, 16-256 px pngs inside
# run: powershell -ExecutionPolicy Bypass -File packaging\make-icon.ps1
# the desktop icon choices: -Source x.png -Into crates\cinder-core\assets\icons\x.ico -Threshold 160
# (a higher threshold so stray specks around the glow don't widen the crop)
param([string]$Source, [string]$Into, [int]$Threshold = 24)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing
$root = Split-Path -Parent $PSScriptRoot
$assets = Join-Path $root "crates\cinder-launcher\assets"
if (-not $Source) { $Source = Join-Path $assets "cinder.png" }
if (-not $Into) { $Into = Join-Path $assets "cinder.ico" }
$orig = [System.Drawing.Bitmap]::FromFile((Resolve-Path $Source).Path)
# a big source gets scaled down first, a per pixel scan of 5120x5120 takes ages
$work = [Math]::Min(1024, $orig.Width)
$src = New-Object System.Drawing.Bitmap $work, $work, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$g = [System.Drawing.Graphics]::FromImage($src)
$g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
$g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
$g.Clear([System.Drawing.Color]::Transparent)
$g.DrawImage($orig, 0, 0, $work, $work)
$g.Dispose()
$orig.Dispose()

# bounds of the non transparent pixels
$minX = $src.Width; $minY = $src.Height; $maxX = -1; $maxY = -1
$data = $src.LockBits((New-Object System.Drawing.Rectangle 0, 0, $src.Width, $src.Height),
    [System.Drawing.Imaging.ImageLockMode]::ReadOnly, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$bytes = New-Object byte[] ($data.Stride * $src.Height)
[System.Runtime.InteropServices.Marshal]::Copy($data.Scan0, $bytes, 0, $bytes.Length)
$src.UnlockBits($data)
for ($y = 0; $y -lt $src.Height; $y++) {
    $row = $y * $data.Stride
    for ($x = 0; $x -lt $src.Width; $x++) {
        if ($bytes[$row + $x * 4 + 3] -gt $Threshold) {
            if ($x -lt $minX) { $minX = $x }; if ($x -gt $maxX) { $maxX = $x }
            if ($y -lt $minY) { $minY = $y }; if ($y -gt $maxY) { $maxY = $y }
        }
    }
}
# centred square
$side = [Math]::Max($maxX - $minX + 1, $maxY - $minY + 1)
$cx = ($minX + $maxX) / 2; $cy = ($minY + $maxY) / 2
$crop = New-Object System.Drawing.RectangleF ($cx - $side / 2), ($cy - $side / 2), $side, $side
Write-Host ("artwork {0},{1}..{2},{3}; square {4} px" -f $minX, $minY, $maxX, $maxY, $side)

$sizes = @(256, 128, 64, 48, 32, 24, 16)
$pngs = @()
foreach ($s in $sizes) {
    $bmp = New-Object System.Drawing.Bitmap $s, $s, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)
    $g.DrawImage($src, (New-Object System.Drawing.RectangleF 0, 0, $s, $s), $crop, [System.Drawing.GraphicsUnit]::Pixel)
    $g.Dispose()
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    $pngs += , $ms.ToArray()
}
$src.Dispose()

# ico: header, 16 byte entry per size, then the pngs
$out = New-Object System.IO.MemoryStream
$w = New-Object System.IO.BinaryWriter $out
$w.Write([UInt16]0); $w.Write([UInt16]1); $w.Write([UInt16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {
    $s = $sizes[$i]; $d = if ($s -ge 256) { 0 } else { $s }
    $w.Write([byte]$d); $w.Write([byte]$d); $w.Write([byte]0); $w.Write([byte]0)
    $w.Write([UInt16]1); $w.Write([UInt16]32)
    $w.Write([UInt32]$pngs[$i].Length); $w.Write([UInt32]$offset)
    $offset += $pngs[$i].Length
}
foreach ($p in $pngs) { $w.Write($p) }
$w.Flush()
$ico = [System.IO.Path]::GetFullPath($Into)
[System.IO.File]::WriteAllBytes($ico, $out.ToArray())
Write-Host ("wrote {0} ({1} bytes, sizes {2})" -f $ico, $out.Length, ($sizes -join ", "))
