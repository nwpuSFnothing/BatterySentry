# Regenerate the shared Windows icon and its 128px preview. Run on Windows.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

function New-RoundedPath([float]$X, [float]$Y, [float]$Width, [float]$Height, [float]$Radius) {
    $path = [System.Drawing.Drawing2D.GraphicsPath]::new()
    $d = 2 * $Radius
    $path.AddArc($X, $Y, $d, $d, 180, 90)
    $path.AddArc($X + $Width - $d, $Y, $d, $d, 270, 90)
    $path.AddArc($X + $Width - $d, $Y + $Height - $d, $d, $d, 0, 90)
    $path.AddArc($X, $Y + $Height - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    return $path
}

function Get-Color([string]$Hex) { [System.Drawing.ColorTranslator]::FromHtml($Hex) }

function Render-Icon([int]$Size) {
    $supersample = 4
    $side = $Size * $supersample
    $format = [System.Drawing.Imaging.PixelFormat]::Format32bppArgb
    $art = [System.Drawing.Bitmap]::new($side, $side, $format)
    $bitmap = [System.Drawing.Bitmap]::new($Size, $Size, $format)
    $g = [System.Drawing.Graphics]::FromImage($art)
    $out = [System.Drawing.Graphics]::FromImage($bitmap)
    $png = [System.IO.MemoryStream]::new()

    # A Fluent blue tile with a high-contrast battery silhouette. Keep the
    # glyph generous and the corners simple enough for the 16px tray size.
    $tile = New-RoundedPath 4 4 56 56 14
    $terminal = New-RoundedPath 45 26 7 12 2.5
    $battery = New-RoundedPath 14 20 33 24 6
    $charge = New-RoundedPath 20 26 16 12 2.5
    $blue = [System.Drawing.Drawing2D.LinearGradientBrush]::new(
        [System.Drawing.RectangleF]::new(4, 4, 56, 56),
        (Get-Color '#1677D2'), (Get-Color '#004578'), 66.0
    )
    $white = [System.Drawing.SolidBrush]::new([System.Drawing.Color]::White)
    $cyan = [System.Drawing.SolidBrush]::new((Get-Color '#98E2FF'))
    $outline = [System.Drawing.Pen]::new([System.Drawing.Color]::White, 5.0)
    try {
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
        $g.ScaleTransform(($side / 64.0), ($side / 64.0))
        $g.FillPath($blue, $tile)
        $g.FillPath($white, $terminal)
        $g.DrawPath($outline, $battery)
        $g.FillPath($cyan, $charge)
        $out.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $out.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $out.DrawImage($art, [System.Drawing.Rectangle]::new(0, 0, $Size, $Size))
        $bitmap.Save($png, [System.Drawing.Imaging.ImageFormat]::Png)
        return ,$png.ToArray()
    } finally {
        foreach ($item in @($outline, $cyan, $white, $blue, $charge, $battery, $terminal, $tile, $png, $out, $g, $bitmap, $art)) {
            $item.Dispose()
        }
    }
}

$sizes = @(16, 20, 24, 32, 40, 48, 64, 96, 128, 256)
$images = @{}
foreach ($size in $sizes) { $images[$size] = Render-Icon $size }

$assets = Join-Path $PSScriptRoot '../assets'
$ico = [System.IO.MemoryStream]::new()
$writer = [System.IO.BinaryWriter]::new($ico)
try {
    $writer.Write([uint16]0)
    $writer.Write([uint16]1) # ICO, not a cursor
    $writer.Write([uint16]$sizes.Count)
    $offset = 6 + 16 * $sizes.Count
    foreach ($size in $sizes) {
        $dimension = [byte]($size % 256) # 0 encodes 256px
        $writer.Write($dimension)
        $writer.Write($dimension)
        $writer.Write([uint16]0) # no palette, reserved byte
        $writer.Write([uint16]1)
        $writer.Write([uint16]32)
        $writer.Write([uint32]$images[$size].Length)
        $writer.Write([uint32]$offset)
        $offset += $images[$size].Length
    }
    foreach ($size in $sizes) { $writer.Write([byte[]]$images[$size]) }
    [System.IO.File]::WriteAllBytes((Join-Path $assets 'BatterySentry.ico'), $ico.ToArray())
    [System.IO.File]::WriteAllBytes((Join-Path $assets 'BatterySentry.png'), $images[128])
} finally {
    $writer.Dispose()
    $ico.Dispose()
}
