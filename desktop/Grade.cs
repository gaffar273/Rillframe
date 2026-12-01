using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Runtime.InteropServices;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Shapes;
using Avalonia.Input;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Media.Imaging;
using Avalonia.Platform;
using J = System.Collections.Generic.Dictionary<string, object>;
namespace Cutline
{
partial class Desk
{
    static WriteableBitmap wheelImage;
    static Bitmap WheelImage()
    {
        if (wheelImage != null)
            return wheelImage;
        const int size = 100;
        var pixels = new byte[size * size * 4];
        for (int y = 0; y < size; y++)
            for (int x = 0; x < size; x++)
            {
                double dx = (x - 49.5) / 48, dy = (49.5 - y) / 48, r = Math.Sqrt(dx * dx + dy * dy);
                if (r > 1)
                    continue;
                double h = (Math.Atan2(dy, dx) / (2 * Math.PI) + 1) % 1;
                double sat = Math.Min(.8, r * .85), v = .37 + .44 * r;
                Func<double, double> channel = n =>
                    v - v * sat * Math.Max(0, Math.Min(1, Math.Min((n + h * 6) % 6, 4 - (n + h * 6) % 6)));
                int i = (y * size + x) * 4;
                pixels[i] = (byte)(255 * channel(1));
                pixels[i + 1] = (byte)(255 * channel(3));
                pixels[i + 2] = (byte)(255 * channel(5));
                pixels[i + 3] = 255;
            }
        wheelImage = new WriteableBitmap(new PixelSize(size, size), new Vector(96, 96), PixelFormat.Bgra8888,
                                         AlphaFormat.Premul);
        using (var target = wheelImage.Lock())
            for (int y = 0; y < size; y++)
                Marshal.Copy(pixels, y * size * 4, target.Address + y * target.RowBytes, size * 4);
        return wheelImage;
    }
    void Wheels(J c, J lum)
    {
        Section(inspector, "Color balance");
        var grid = new Grid();
        inspector.Children.Add(grid);
        for (int j = 0; j < 3; j++)
            grid.ColumnDefinitions.Add(new ColumnDefinition());
        int column = 0;
        foreach (var pair in new[] { new[] { "Shadows", "wheel_shadows" }, new[] { "Midtones", "wheel_midtones" },
                                     new[] { "Highlights", "wheel_highlights" } })
        {
            string label = pair[0], key = pair[1];
            long id = (long)Data.Num(c, "id");
            var group = new StackPanel();
            Grid.SetColumn(group, column++);
            grid.Children.Add(group);
            var disk =
                new Canvas { Width = 64,
                             Height = 64,
                             HorizontalAlignment = HorizontalAlignment.Center,
                             Cursor = new Cursor(StandardCursorType.Cross),
                             Background = new ImageBrush(WheelImage()) { Stretch = Stretch.Fill } };
            Tip(disk, "Drag to adjust " + label.ToLowerInvariant() + ". Double-click to reset.");
            group.Children.Add(disk);
            var title = Label(label, 10, Muted);
            title.HorizontalAlignment = HorizontalAlignment.Center;
            group.Children.Add(title);
            var numbers = Regex.Matches(Param(lum, key), @"[xy]:\s*([-+.0-9Ee]+)")
                              .Cast<Match>()
                              .Select(m => double.Parse(m.Groups[1].Value, CultureInfo.InvariantCulture))
                              .ToArray();
            double dx = numbers.Length == 2 ? numbers[0] : 0, dy = numbers.Length == 2 ? numbers[1] : 0;
            var dot = new Ellipse { Width = 8,
                                    Height = 8,
                                    Stroke = Brushes.White,
                                    StrokeThickness = 1.6,
                                    Fill = BrushOf("#3C4144"),
                                    IsHitTestVisible = false };
            disk.Children.Add(dot);
            Action move = () =>
            {
                Canvas.SetLeft(dot, 28 + dx * 28);
                Canvas.SetTop(dot, 28 - dy * 28);
            };
            move();
            Action<Point> drag = p =>
            {
                dx = (p.X - 32) / 28;
                dy = (32 - p.Y) / 28;
                var len = Math.Sqrt(dx * dx + dy * dy);
                if (len > 1)
                {
                    dx /= len;
                    dy /= len;
                }
                move();
            };
            Func<J> action = () => Data.Obj("op", "effect", "clip", id, "effect", "lumetri", "parameter", key, "value",
                                            new[] { Math.Round(dx, 4), Math.Round(dy, 4) });
            bool dragging = false;
            disk.PointerPressed += delegate(object s, PointerPressedEventArgs e)
            {
                if (busy || !e.GetCurrentPoint(disk).Properties.IsLeftButtonPressed)
                    return;
                if (e.ClickCount == 2)
                {
                    dx = dy = 0;
                    move();
                    Edit(action(), "Reset " + label);
                    return;
                }
                dragging = true;
                e.Pointer.Capture(disk);
                drag(e.GetPosition(disk));
            };
            disk.PointerMoved += delegate(object s, PointerEventArgs e)
            {
                if (dragging)
                {
                    drag(e.GetPosition(disk));
                    Audition(action());
                }
            };
            disk.PointerReleased += delegate(object s, PointerReleasedEventArgs e)
            {
                if (dragging)
                {
                    dragging = false;
                    e.Pointer.Capture(null);
                    Edit(action(), label + " balance");
                }
            };
        }
    }
    string colorTab = "Primary";
    void Curves(J c, J lum)
    {
        Section(inspector, "Tone curve");
        var channels = new[] { "Luma", "Red", "Green", "Blue" };
        var choose = Choice(channels);
        inspector.Children.Add(choose);
        var plot =
            new Canvas { Height = 132, Background = BrushOf("#101518"), ClipToBounds = true,
                         Cursor = new Cursor(StandardCursorType.Cross) };
        inspector.Children.Add(plot);
        var pts = new List<Point>();
        int picked = -1;
        bool dragging = false;
        string key = "curve_luma";
        double width = 200, height = 132;
        Action paint = delegate
        {
            width = Math.Max(100, plot.Bounds.Width);
            plot.Children.Clear();
            for (int j = 1; j < 4; j++)
            {
                plot.Children.Add(new Line { StartPoint = new Point(width * j / 4, 0), EndPoint = new Point(width * j / 4, height),
                                             Stroke = Panel, StrokeThickness = 1 });
                plot.Children.Add(new Line { StartPoint = new Point(0, height * j / 4), EndPoint = new Point(width, height * j / 4),
                                             Stroke = Panel, StrokeThickness = 1 });
            }
            var curve = new Polyline { Stroke = key == "curve_red"    ? BrushOf("#F49A83")
                                                : key == "curve_blue" ? BrushOf("#91AAEF")
                                                                      : Accent,
                                       StrokeThickness = 2 };
            var drawn = pts.Select(p => new Point(p.X * (width - 8) + 4, 4 + (1 - p.Y) * (height - 8))).ToList();
            curve.Points = drawn;
            plot.Children.Add(curve);
            foreach (var p in drawn)
            {
                var dot = new Ellipse { Width = 8, Height = 8, Fill = Ink, Stroke = Panel, IsHitTestVisible = false };
                Canvas.SetLeft(dot, p.X - 4);
                Canvas.SetTop(dot, p.Y - 4);
                plot.Children.Add(dot);
            }
        };
        Action load = delegate
        {
            key = "curve_" + ChoiceText(choose).ToLowerInvariant();
            pts.Clear();
            var matches = Regex.Matches(Param(lum, key), @"\[\s*([-+.0-9Ee]+),\s*([-+.0-9Ee]+)\s*\]");
            foreach (Match m in matches)
                pts.Add(new Point(double.Parse(m.Groups[1].Value, CultureInfo.InvariantCulture),
                                  double.Parse(m.Groups[2].Value, CultureInfo.InvariantCulture)));
            if (pts.Count < 2)
            {
                pts.Clear();
                pts.Add(new Point(0, 0));
                pts.Add(new Point(1, 1));
            }
            paint();
        };
        Func<Point, Point> norm = p => new Point(Math.Max(0, Math.Min(1, (p.X - 4) / (width - 8))),
                                                 Math.Max(0, Math.Min(1, 1 - (p.Y - 4) / (height - 8))));
        Func<J> action = () => Data.Obj("op", "effect", "clip", (long)Data.Num(c, "id"), "effect", "lumetri",
                                        "parameter", key, "value", pts.Select(p => new[] { p.X, p.Y }).ToArray());
        choose.SelectionChanged += delegate
        {
            load();
        };
        plot.SizeChanged += delegate
        {
            paint();
        };
        load();
        plot.PointerPressed += delegate(object s, PointerPressedEventArgs e)
        {
            var props = e.GetCurrentPoint(plot).Properties;
            if (props.IsRightButtonPressed)
            {
                var r = norm(e.GetPosition(plot));
                int i = pts.FindIndex(p => Math.Abs(p.X - r.X) < .05);
                if (i > 0 && i < pts.Count - 1)
                {
                    pts.RemoveAt(i);
                    Edit(action(), "Remove curve point");
                }
                return;
            }
            if (!props.IsLeftButtonPressed)
                return;
            var t = norm(e.GetPosition(plot));
            picked = pts.FindIndex(p => Math.Abs(p.X - t.X) < .045);
            if (picked < 0)
            {
                pts.Add(t);
                pts.Sort((a, b) => a.X.CompareTo(b.X));
                picked = pts.IndexOf(t);
            }
            dragging = true;
            e.Pointer.Capture(plot);
            paint();
        };
        plot.PointerMoved += delegate(object s, PointerEventArgs e)
        {
            if (!dragging || picked < 0)
                return;
            var t = norm(e.GetPosition(plot));
            double x = picked == 0 ? 0
                       : picked == pts.Count - 1
                           ? 1
                           : Math.Max(pts[picked - 1].X + .001, Math.Min(pts[picked + 1].X - .001, t.X));
            pts[picked] = new Point(x, t.Y);
            paint();
            Audition(action());
        };
        plot.PointerReleased += delegate(object s, PointerReleasedEventArgs e)
        {
            if (dragging)
            {
                dragging = false;
                e.Pointer.Capture(null);
                picked = -1;
                Edit(action(), "Adjust " + ChoiceText(choose) + " curve");
            }
        };
        Hint(inspector, "Click to add a point. Drag to shape the curve. Right-click an interior point to remove it.");
    }
    int auditionGeneration;
    bool renderingAudition;
    async void Audition(J action)
    {
        int change = ++auditionGeneration, token = ++seekToken;
        delayed.Stop();
        await Task.Delay(170);
        while (renderingAudition && change == auditionGeneration && token == seekToken)
            await Task.Delay(40);
        if (change != auditionGeneration || token != seekToken || playing || busy || closing)
            return;
        renderingAudition = true;
        try
        {
            var r = await Call("audition", "seconds", pos, "action", action);
            string file = Data.Str(r, "path");
            try
            {
                if (change == auditionGeneration && token == seekToken && !closing)
                {
                    frame.Source = Bitmap(file);
                    Histogram();
                    Say("Grading preview · Apply correction to save slider changes");
                }
            }
            finally
            {
                Delete(file);
            }
        }
        catch (Exception ex)
        {
            if (token == seekToken)
                Say(ex.Message);
        }
        finally
        {
            renderingAudition = false;
        }
    }
}
}
