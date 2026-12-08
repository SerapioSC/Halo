# Draws Halo's app icon (a cyan ring and core on a dark disc) and writes
#   apps\hud\icons\icon.png  (512x512)
#   apps\hud\icons\icon.ico  (16, 24, 32, 48, 64, 128, 256; PNG-compressed entries)
# Run it again only if the design changes; the results are committed.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\make-hud-icons.ps1

$ErrorActionPreference = 'Stop'
$out = Join-Path (Split-Path -Parent $PSScriptRoot) 'apps\hud\icons'
New-Item -ItemType Directory -Force -Path $out | Out-Null

Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;

public static class HaloIcon {
    static double Clamp(double x) { return x < 0 ? 0 : (x > 1 ? 1 : x); }

    // Premultiplied-free RGBA for one point; u, v in [-1, 1].
    static void Shade(double u, double v, out double r, out double g, out double b, out double a) {
        double d = Math.Sqrt(u * u + v * v);
        double disc = Clamp((0.95 - d) / 0.02);
        double ring = Clamp(1 - Math.Abs(d - 0.6) / 0.075);
        double glow = Clamp(1 - Math.Abs(d - 0.6) / 0.26) * 0.5;
        double core = Math.Pow(Clamp(1 - d / 0.2), 1.5);
        double light = Math.Max(Math.Max(ring, glow), core);
        double white = Math.Max(Math.Pow(ring, 3), core * core) * 0.65;
        // Dark navy disc, cyan light on top, white-hot centers.
        r = 10 + (59 - 10) * light; g = 15 + (232 - 15) * light; b = 26 + (255 - 26) * light;
        r += (255 - r) * white; g += (255 - g) * white; b += (255 - b) * white;
        a = disc;
    }

    public static byte[] Png(int size) {
        const int ss = 4;
        var bmp = new Bitmap(size, size, PixelFormat.Format32bppArgb);
        var data = bmp.LockBits(new Rectangle(0, 0, size, size), ImageLockMode.WriteOnly, PixelFormat.Format32bppArgb);
        var px = new byte[size * size * 4];
        for (int y = 0; y < size; y++) for (int x = 0; x < size; x++) {
            double R = 0, G = 0, B = 0, A = 0;
            for (int sy = 0; sy < ss; sy++) for (int sx = 0; sx < ss; sx++) {
                double u = ((x + (sx + 0.5) / ss) / size) * 2 - 1;
                double v = ((y + (sy + 0.5) / ss) / size) * 2 - 1;
                double r, g, b, a; Shade(u, v, out r, out g, out b, out a);
                R += r * a; G += g * a; B += b * a; A += a;
            }
            int i = (y * size + x) * 4;
            double n = ss * ss;
            double alpha = A / n;
            px[i + 0] = (byte)Math.Round(A > 0 ? B / A : 0);
            px[i + 1] = (byte)Math.Round(A > 0 ? G / A : 0);
            px[i + 2] = (byte)Math.Round(A > 0 ? R / A : 0);
            px[i + 3] = (byte)Math.Round(alpha * 255);
        }
        Marshal.Copy(px, 0, data.Scan0, px.Length);
        bmp.UnlockBits(data);
        using (var ms = new MemoryStream()) { bmp.Save(ms, ImageFormat.Png); bmp.Dispose(); return ms.ToArray(); }
    }

    public static byte[] Ico(int[] sizes) {
        var images = new byte[sizes.Length][];
        for (int i = 0; i < sizes.Length; i++) images[i] = Png(sizes[i]);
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

[IO.File]::WriteAllBytes((Join-Path $out 'icon.png'), [HaloIcon]::Png(512))
[IO.File]::WriteAllBytes((Join-Path $out 'icon.ico'), [HaloIcon]::Ico(@(16, 24, 32, 48, 64, 128, 256)))
Get-ChildItem $out -Filter 'icon.*' | Select-Object Name, Length
