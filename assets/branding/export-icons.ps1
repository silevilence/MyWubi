param([string]$Source = "$PSScriptRoot/mywubi.png", [switch]$TaskbarOnly)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$sourceImage = [Drawing.Image]::FromFile($Source)
function Export-Png([int]$Size, [string]$Path) {
    [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($Path)) | Out-Null
    $bitmap = [Drawing.Bitmap]::new($Size, $Size)
    $graphics = [Drawing.Graphics]::FromImage($bitmap)
    try {
        $graphics.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $graphics.DrawImage($sourceImage, 0, 0, $Size, $Size)
        $bitmap.Save($Path, [Drawing.Imaging.ImageFormat]::Png)
    } finally { $graphics.Dispose(); $bitmap.Dispose() }
}
try {
    if (-not $TaskbarOnly) {
    Export-Png 256 "$PSScriptRoot/mywubi-256.png"
    foreach ($entry in @(@('mdpi',48), @('hdpi',72), @('xhdpi',96), @('xxhdpi',144), @('xxxhdpi',192))) {
        Export-Png $entry[1] "$repo/android/app/src/main/res/mipmap-$($entry[0])/ic_launcher.png"
    }
    Export-Png 432 "$repo/android/app/src/main/res/drawable-nodpi/mywubi_brand.png"
    }
    # PNG-compressed ICO frames supported by Windows Vista and later.
    $sizes = @(16, 24, 32, 48, 64, 128, 256)
    $frames = foreach ($size in $sizes) {
        $bitmap = [Drawing.Bitmap]::new($size, $size)
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        $stream = [IO.MemoryStream]::new()
        try {
            $graphics.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
            if ($TaskbarOnly) {
                # Render the brand mark at taskbar scale, with clear corners around the tile.
                $path = [Drawing.Drawing2D.GraphicsPath]::new()
                $inset = [single]($size / 16.0)
                $diameter = [single]($size * 0.40)
                $far = [single]($size - $inset - $diameter)
                try {
                    $path.AddArc($inset, $inset, $diameter, $diameter, 180, 90)
                    $path.AddArc($far, $inset, $diameter, $diameter, 270, 90)
                    $path.AddArc($far, $far, $diameter, $diameter, 0, 90)
                    $path.AddArc($inset, $far, $diameter, $diameter, 90, 90)
                    $path.CloseFigure()
                    $graphics.SetClip($path)
                    $margin = [int]($sourceImage.Width * 0.13)
                    $crop = [Drawing.Rectangle]::new($margin,$margin,$sourceImage.Width-2*$margin,$sourceImage.Height-2*$margin)
                    $graphics.DrawImage($sourceImage,[Drawing.Rectangle]::new(0,0,$size,$size),$crop,[Drawing.GraphicsUnit]::Pixel)
                } finally { $path.Dispose() }
            } else {
                $graphics.DrawImage($sourceImage, 0, 0, $size, $size)
            }
            $bitmap.Save($stream, [Drawing.Imaging.ImageFormat]::Png)
            ,$stream.ToArray()
        } finally { $stream.Dispose(); $graphics.Dispose(); $bitmap.Dispose() }
    }
    $file = if ($TaskbarOnly) { "mywubi-taskbar.ico" } else { "mywubi.ico" }
    $writer = [IO.BinaryWriter]::new([IO.File]::Create((Join-Path $PSScriptRoot $file)))
    try {
        $writer.Write([uint16]0); $writer.Write([uint16]1); $writer.Write([uint16]$sizes.Count)
        $offset = 6 + 16 * $sizes.Count
        for ($i = 0; $i -lt $sizes.Count; $i++) {
            $dimension = if ($sizes[$i] -eq 256) { 0 } else { $sizes[$i] }
            $writer.Write([byte]$dimension); $writer.Write([byte]$dimension)
            $writer.Write([byte]0); $writer.Write([byte]0)
            $writer.Write([uint16]1); $writer.Write([uint16]32)
            $writer.Write([uint32]$frames[$i].Length); $writer.Write([uint32]$offset)
            $offset += $frames[$i].Length
        }
        foreach ($frame in $frames) { $writer.Write([byte[]]$frame) }
    } finally { $writer.Dispose() }
} finally { $sourceImage.Dispose() }
