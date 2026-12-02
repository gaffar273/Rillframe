using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Shapes;
using Avalonia.Input;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Media.Imaging;
using Avalonia.Platform;
using Avalonia.VisualTree;
using J = System.Collections.Generic.Dictionary<string, object>;
using Path = System.IO.Path;

namespace Cutline
{
partial class Desk
{
    const int Gutter = 82, Ruler = 29, RowHeight = 50;
    double pixelsPerSecond = 1;
    Line cursor;
    Polygon cap;
    Dictionary<string, Bitmap> waves = new Dictionary<string, Bitmap>();
    void Zoom(double ratio)
    {
        double old = zoom;
        zoom = Math.Max(1, Math.Min(Math.Max(128, Dur * Fps / 4), zoom * ratio));
        if (old == zoom)
            return;
        Draw();
        scroll.Offset = new Vector(Math.Max(0, Gutter + pos * pixelsPerSecond - scroll.Viewport.Width * .4), scroll.Offset.Y);
    }
    void Put(Control e, double x, double y)
    {
        Canvas.SetLeft(e, x);
        Canvas.SetTop(e, y);
        lanes.Children.Add(e);
    }
    void Draw()
    {
        if (scroll == null || lanes == null)
            return;
        lanes.Children.Clear();
        cursor = null;
        cap = null;
        var clips = Rows(timeline, "clips").ToList();
        var captions = Rows(timeline, "captions").ToList();
        double duration =
            Math.Max(1, Math.Max(Dur, Rows(timeline, "markers").Select(c => Data.Num(c, "at")).DefaultIfEmpty().Max()));
        double viewport = Math.Max(320, scroll.Viewport.Width > 0 ? scroll.Viewport.Width : scroll.Bounds.Width);
        double width = Math.Min(2000000, Math.Max(320, (viewport - Gutter - 6) * zoom));
        pixelsPerSecond = width / duration;
        lanes.Width = Gutter + width + 4;
        var tracks = clips.Select(c => Data.Str(c, "track")).Distinct().ToList();
        if (!tracks.Any(t => t.StartsWith("V")))
            tracks.Add("V1");
        if (!tracks.Any(t => t.StartsWith("A")))
            tracks.Add("A1");
        if (captions.Count > 0)
            tracks.Add("C1");
        tracks = tracks.OrderBy(t => t.StartsWith("V")   ? 0
                                     : t.StartsWith("A") ? 1
                                                         : 2)
                     .ThenBy(t => int.Parse(t.Substring(1)))
                     .ToList();
        lanes.Height = Math.Max(scroll.Bounds.Height - 17, Ruler + tracks.Count * RowHeight + 12);
        double low = Math.Max(0, scroll.Offset.X - Gutter - viewport * .8),
               high = scroll.Offset.X + viewport * 1.8;
        double desired = 90 / pixelsPerSecond;
        double step = Math.Pow(10, Math.Floor(Math.Log10(desired)));
        foreach (double mult in new[] { 1.0, 2, 5, 10 })
            if (step * mult >= desired)
            {
                step *= mult;
                break;
            }
        for (double t = Math.Floor(low / pixelsPerSecond / step) * step;
             t <= duration + .00001 && t * pixelsPerSecond <= high; t += step)
        {
            double x = Gutter + t * pixelsPerSecond;
            Put(new Line { StartPoint = new Point(0, 0), EndPoint = new Point(0, lanes.Height - 19),
                           Stroke = BrushOf("#303638"), StrokeThickness = 1, IsHitTestVisible = false }, x, 20);
            var label = Label(duration >= 90 ? Clock(t) : Invariant(t, "0.##") + "s", 10, Muted);
            label.FontFamily = Mono;
            label.IsHitTestVisible = false;
            Put(label, x + 3, 4);
        }
        for (int i = 0; i < tracks.Count; i++)
        {
            string lane = tracks[i];
            double y = Ruler + i * RowHeight;
            Put(new Border { Width = lanes.Width, Height = 1, Background = BrushOf("#30383A"), IsHitTestVisible = false }, 0, y);
            var trackName = Label(lane + "   " +
                                      (lane.StartsWith("V")   ? "Video"
                                       : lane.StartsWith("A") ? "Audio"
                                                              : "Text"),
                                  11, Muted);
            Put(trackName, 9, y + 11);
        }
        var pool = Rows(timeline, "media").ToDictionary(m => Data.Str(m, "id"));
        foreach (var c in clips)
        {
            string track = Data.Str(c, "track");
            double start = Data.Num(c, "start"), end = Data.Num(c, "end");
            if (end * pixelsPerSecond < low || start * pixelsPerSecond > high)
                continue;
            double x = Gutter + start * pixelsPerSecond, y = Ruler + 2 + tracks.IndexOf(track) * RowHeight,
                   cw = Math.Max(2, (end - start) * pixelsPerSecond - 1);
            bool video = track.StartsWith("V"), sel = Data.Num(c, "id") == selected;
            var b = new Border { Width = cw,
                                 Height = RowHeight - 5,
                                 CornerRadius = new CornerRadius(3),
                                 ClipToBounds = true,
                                 BorderThickness = new Thickness(sel ? 1.5 : 0),
                                 BorderBrush = Accent,
                                 Background = BrushOf(video ? (sel ? "#426B62" : "#33564F") : "#384453"),
                                 Tag = c };
            Tip(b, Data.Str(c, "name") + "  ·  " + Timecode(start) + " – " + Timecode(end));
            var content = new Grid { ClipToBounds = true };
            b.Child = content;
            string name = Data.Str(c, "name");
            J m;
            Bitmap image = null;
            if (video && pool.TryGetValue(Data.Str(c, "item"), out m))
                image = Thumb(m);
            if (!video && sample)
            {
                string path = Path.Combine(assets, Path.GetFileNameWithoutExtension(name) + ".wave.png");
                if (File.Exists(path))
                {
                    if (!waves.TryGetValue(path, out image))
                    {
                        image = Bitmap(path);
                        waves[path] = image;
                    }
                    content.Children.Add(new Image { Source = image, Stretch = Stretch.Fill, Opacity = .69,
                                                     Margin = new Thickness(1, 10, 1, 0), IsHitTestVisible = false });
                }
            }
            bool strip = false;
            if (video && sample)
            {
                string path = Path.Combine(assets, Path.GetFileNameWithoutExtension(name) + ".strip.jpg");
                if (File.Exists(path))
                {
                    Bitmap stripImage;
                    if (!waves.TryGetValue(path, out stripImage))
                    {
                        stripImage = Bitmap(path);
                        waves[path] = stripImage;
                    }
                    content.Children.Add(new Image { Source = stripImage, Stretch = Stretch.Fill,
                                                     Margin = new Thickness(0, 0, 0, 15), Opacity = .85 });
                    strip = true;
                }
            }
            if (video && image != null && !strip)
            {
                var im = new Image { Source = image, Stretch = Stretch.UniformToFill, Width = Math.Min(cw, 58),
                                     HorizontalAlignment = HorizontalAlignment.Left };
                content.Children.Add(im);
            }
            var text = Label(name, 11, Ink);
            text.Margin = new Thickness(video && image != null && !strip ? 62 : 6, video ? 0 : 1, 4, 0);
            text.VerticalAlignment = strip   ? VerticalAlignment.Bottom
                                     : video ? VerticalAlignment.Center
                                             : VerticalAlignment.Top;
            content.Children.Add(text);
            Put(b, x, y);
        }
        foreach (var c in captions)
        {
            double start = Data.Num(c, "start") / 254016000000.0, end = Data.Num(c, "end") / 254016000000.0;
            if (end * pixelsPerSecond < low || start * pixelsPerSecond > high)
                continue;
            var b = new Border { Width = Math.Max(2, (end - start) * pixelsPerSecond - 1),
                                 Height = RowHeight - 5,
                                 Background = BrushOf("#6B566C"),
                                 CornerRadius = new CornerRadius(3),
                                 Padding = new Thickness(5, 0, 3, 0),
                                 Child = Label(Data.Str(c, "text"), 11) };
            Put(b, Gutter + start * pixelsPerSecond, Ruler + tracks.IndexOf("C1") * RowHeight + 2);
        }
        foreach (var m in Rows(timeline, "markers"))
        {
            var x = Gutter + Data.Num(m, "at") * pixelsPerSecond;
            var tag = Label("◆", 12, BrushOf("#E1BB72"));
            Tip(tag, Data.Str(m, "text"));
            Put(tag, x - 5, 13);
        }
        cursor = new Line { StartPoint = new Point(0, 0), EndPoint = new Point(0, lanes.Height - 15), Stroke = Accent,
                            StrokeThickness = 1.3, IsHitTestVisible = false };
        cap = new Polygon { Points = new List<Point> { new Point(0, 0), new Point(10, 0), new Point(10, 6),
                                                       new Point(5, 12), new Point(0, 6) },
                            Fill = Accent, IsHitTestVisible = false };
        Put(cursor, 0, 12);
        Put(cap, 0, 1);
        MoveCursor();
    }
    void MoveCursor()
    {
        if (cursor == null)
            return;
        double x = Gutter + pos * pixelsPerSecond;
        Canvas.SetLeft(cursor, x);
        Canvas.SetLeft(cap, x - 5);
    }
    void TimelineDown(object sender, PointerPressedEventArgs ev)
    {
        if (busy || !ev.GetCurrentPoint(lanes).Properties.IsLeftButtonPressed)
            return;
        var p = ev.GetPosition(lanes);
        if (p.X < Gutter)
            return;
        var node = ev.Source as Visual;
        while (node != null && node != lanes)
        {
            var b = node as Border;
            if (b != null && b.Tag is J)
            {
                var c = (J)b.Tag;
                selected = (long)Data.Num(c, "id");
                selectedRid = Data.Str(c, "rid");
                BuildInspector();
                break;
            }
            node = node.GetVisualParent();
        }
        Seek((p.X - Gutter) / pixelsPerSecond);
        Draw();
    }
    Canvas scope;
    void Histogram()
    {
        if (scope == null)
            return;
        scope.Children.Clear();
        var src = frame.Source as Bitmap;
        if (src == null || src.PixelSize.Width <= 0 || src.PixelSize.Height <= 0)
            return;
        byte[] buf;
        bool rgba;
        var size = new PixelSize(Math.Max(1, Math.Min(src.PixelSize.Width, 180)),
                                 Math.Max(1, Math.Min(src.PixelSize.Height, 110)));
        using (var tiny = src.CreateScaledBitmap(size, BitmapInterpolationMode.LowQuality))
        {
            int stride = size.Width * 4;
            buf = new byte[stride * size.Height];
            var pin = GCHandle.Alloc(buf, GCHandleType.Pinned);
            try
            {
                tiny.CopyPixels(new PixelRect(size), pin.AddrOfPinnedObject(), buf.Length, stride);
            }
            finally
            {
                pin.Free();
            }
            rgba = tiny.Format == PixelFormat.Rgba8888;
        }
        var counts = new int[3, 64];
        for (int i = 0; i < buf.Length; i += 4)
            for (int k = 0; k < 3; k++)
                counts[k, buf[i + (rgba ? 2 - k : k)] / 4]++;
        var colors = new[] { "#789EF8", "#75D8A7", "#EC927D" };
        double width = Math.Max(160, scope.Bounds.Width);
        int commonMax = 1;
        foreach (int count in counts)
            commonMax = Math.Max(commonMax, count);
        for (int k = 0; k < 3; k++)
        {
            var points = new List<Point>();
            int maximum = commonMax;
            for (int b = 0; b < 64; b++)
                points.Add(new Point(width * b / 63, 43 - 39 * Math.Sqrt((double)counts[k, b] / maximum)));
            scope.Children.Add(new Polyline { Stroke = BrushOf(colors[k]), StrokeThickness = 1.4, Points = points });
        }
    }
}
}
