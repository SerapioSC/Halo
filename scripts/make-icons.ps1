# Draws Aureola's icon (a thin ring of light on a dark tile) and writes
#   apps\aureola\icons\icon.png             (512x512, rounded tile: the window, the tray, the phone app)
#   apps\aureola\icons\icon.ico             (16 to 256; PNG-compressed entries)
#   apps\aureola\icons\icon-maskable.png    (512x512, full tile, ring inside the safe zone: phone launchers)
#   apps\android\app\src\main\res\mipmap-*\ic_launcher_{foreground,background}.png  (Android adaptive icon)
# Run it again only if the design changes; the results are committed.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\make-icons.ps1

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$out = Join-Path $root 'apps\aureola\icons'
New-Item -ItemType Directory -Force -Path $out | Out-Null

Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;

public static class AureolaIcon {
    static double Clamp(double x) { return x < 0 ? 0 : (x > 1 ? 1 : x); }
    static double Mix(double a, double b, double t) { return a + (b - a) * t; }

    // Signed distance to a rounded square of half-size h and corner radius c.
    static double Box(double u, double v, double h, double c) {
        double qx = Math.Abs(u) - (h - c), qy = Math.Abs(v) - (h - c);
        double outside = Math.Sqrt(Math.Max(qx, 0) * Math.Max(qx, 0) + Math.Max(qy, 0) * Math.Max(qy, 0));
        return outside + Math.Min(Math.Max(qx, qy), 0) - c;
    }

    // One point; u, v in [-1, 1]. tile: 0 none (ring only), 1 rounded, 2 full bleed.
    // ring: 0 none (tile only). scale: the ring's size.
    static void Shade(double u, double v, int tile, bool ring, double scale,
                      out double r, out double g, out double b, out double a) {
        r = g = b = a = 0;
        double d = Math.Sqrt(u * u + v * v);
        if (tile > 0) {
            a = tile == 2 ? 1 : Clamp(-Box(u, v, 0.94, 0.40) / 0.012);
            // Deep night blue, a little lighter at the top, with a faint cyan breath in the middle.
            double t = (v + 1) / 2;
            r = Mix(22, 7, t); g = Mix(30, 10, t); b = Mix(48, 20, t);
            double breath = Math.Exp(-(d * d) / (0.55 * 0.55 * scale * scale)) * 0.10;
            r = Mix(r, 40, breath); g = Mix(g, 200, breath); b = Mix(b, 255, breath);
        }
        if (!ring) return;
        double R = 0.52 * scale, w = 0.050 * scale;
        double off = Math.Abs(d - R);
        double line = Clamp((w / 2 - off) / 0.010 + 0.5);              // the crisp ring
        double glow = Math.Exp(-(off * off) / (0.11 * 0.11 * scale * scale)) * 0.55; // its light
        // Light falls from the top: the upper arc is whiter, the lower one deeper cyan.
        double top = d > 0 ? Clamp(-v / d) : 0;
        double lr = Mix(56, 210, top * 0.8), lg = Mix(205, 248, top * 0.8), lb = 255;
        double light = Math.Max(line, glow);
        double ra = Clamp(light);
        if (tile == 0) {
            // Ring only, on nothing.
            r = lr; g = lg; b = lb; a = ra;
        } else {
            r = Mix(r, lr, ra); g = Mix(g, lg, ra); b = Mix(b, lb, ra);
            if (tile == 1) a = Math.Min(a, 1);
        }
    }

    public static byte[] Png(int size, int tile, bool ring, double scale) {
        const int ss = 4;
        var bmp = new Bitmap(size, size, PixelFormat.Format32bppArgb);
        var data = bmp.LockBits(new Rectangle(0, 0, size, size), ImageLockMode.WriteOnly, PixelFormat.Format32bppArgb);
        var px = new byte[size * size * 4];
        for (int y = 0; y < size; y++) for (int x = 0; x < size; x++) {
            double R = 0, G = 0, B = 0, A = 0;
            for (int sy = 0; sy < ss; sy++) for (int sx = 0; sx < ss; sx++) {
                double u = ((x + (sx + 0.5) / ss) / size) * 2 - 1;
                double v = ((y + (sy + 0.5) / ss) / size) * 2 - 1;
                double r, g, b, a; Shade(u, v, tile, ring, scale, out r, out g, out b, out a);
                R += r * a; G += g * a; B += b * a; A += a;
            }
            int i = (y * size + x) * 4;
            px[i + 0] = (byte)Math.Round(A > 0 ? B / A : 0);
            px[i + 1] = (byte)Math.Round(A > 0 ? G / A : 0);
            px[i + 2] = (byte)Math.Round(A > 0 ? R / A : 0);
            px[i + 3] = (byte)Math.Round(A / (ss * ss) * 255);
        }
        Marshal.Copy(px, 0, data.Scan0, px.Length);
        bmp.UnlockBits(data);
        using (var ms = new MemoryStream()) { bmp.Save(ms, ImageFormat.Png); bmp.Dispose(); return ms.ToArray(); }
    }

    public static byte[] Ico(int[] sizes) {
        var images = new byte[sizes.Length][];
        // Small sizes get a slightly bigger ring so it still reads at 16 px.
        for (int i = 0; i < sizes.Length; i++) images[i] = Png(sizes[i], 1, true, sizes[i] <= 32 ? 1.12 : 1.0);
        using (var ms = new MemoryStream())
        using (var w = new BinaryWriter(ms)) {
            w.Write((short)0); w.Write((short)1); w.Write((short)sizes.Length);
            int offset = 6 + 16 * sizes.Length;
            for (int i = 0; i < sizes.Length; i++) {
                w.Write((byte)(sizes[i] >= 256 ? 0 : sizes[i]));
                w.Write((byte)(sizes[i] >= 256 ? 0 : sizes[i]));
                w.Write((byte)0); w.Write((byte)0);
                w.Write((short)1); w.Write((short)32);
                w.Write(images[i].Length); w.Write(offset);
                offset += images[i].Length;
            }
            foreach (var img in images) w.Write(img);
            w.Flush();
            return ms.ToArray();
        }
    }
}
'@

[IO.File]::WriteAllBytes((Join-Path $out 'icon.png'), [AureolaIcon]::Png(512, 1, $true, 1.0))
[IO.File]::WriteAllBytes((Join-Path $out 'icon.ico'), [AureolaIcon]::Ico(@(16, 24, 32, 48, 64, 128, 256)))
# Launchers cut the tile to their own shape; the ring stays inside the middle 80 %.
[IO.File]::WriteAllBytes((Join-Path $out 'icon-maskable.png'), [AureolaIcon]::Png(512, 2, $true, 0.8))

# Android adaptive icon: 108 dp layers, the ring inside the 66 dp safe circle.
$res = Join-Path $root 'apps\android\app\src\main\res'
$densities = @{ 'mdpi' = 108; 'hdpi' = 162; 'xhdpi' = 216; 'xxhdpi' = 324; 'xxxhdpi' = 432 }
foreach ($name in $densities.Keys) {
    $dir = Join-Path $res "mipmap-$name"
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $size = $densities[$name]
    [IO.File]::WriteAllBytes((Join-Path $dir 'ic_launcher_foreground.png'), [AureolaIcon]::Png($size, 0, $true, 0.62))
    [IO.File]::WriteAllBytes((Join-Path $dir 'ic_launcher_background.png'), [AureolaIcon]::Png($size, 2, $false, 0.62))
}
# The splash: the ring alone, on the app's night color.
$splash = Join-Path $res 'drawable-nodpi'
New-Item -ItemType Directory -Force -Path $splash | Out-Null
[IO.File]::WriteAllBytes((Join-Path $splash 'splash.png'), [AureolaIcon]::Png(432, 0, $true, 0.9))
Get-ChildItem $out -Filter 'icon*' | Select-Object Name, Length
