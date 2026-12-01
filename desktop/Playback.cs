using System;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Media.Imaging;
using Avalonia.Platform;
using Avalonia.Threading;
using LibVLCSharp.Shared;

namespace Cutline
{
/// Plays the engine's preview proxies inside the program monitor through libvlc. Frames are
/// decoded into memory and drawn into an Avalonia bitmap, so the monitor behaves like any
/// other control on every platform. Audio goes to the system output.
sealed class Playback : IDisposable
{
    readonly Image view;
    LibVLC vlc;
    MediaPlayer player;
    Media media;
    // Decoding writes into back; the UI thread copies it into front and redraws.
    IntPtr back;
    int width, height, pitch;
    WriteableBitmap front;
    readonly object gate = new object();
    bool framePending;
    // Keep the delegates alive while libvlc holds them.
    readonly MediaPlayer.LibVLCVideoFormatCb formatCb;
    readonly MediaPlayer.LibVLCVideoCleanupCb cleanupCb;
    readonly MediaPlayer.LibVLCVideoLockCb lockCb;
    readonly MediaPlayer.LibVLCVideoUnlockCb unlockCb;
    readonly MediaPlayer.LibVLCVideoDisplayCb displayCb;
    internal event Action Ended;
    internal event Action<string> Failed;
    internal string Problem { get; private set; }
    internal bool Available { get { return player != null; } }

    internal Playback(Image target)
    {
        view = target;
        formatCb = Format;
        cleanupCb = Cleanup;
        lockCb = Lock;
        unlockCb = Unlock;
        displayCb = Display;
        try
        {
            if (!Platform.Windows && !OperatingSystem.IsMacOS())
                PreferVersionedLibrary();
            // Windows builds carry libvlc beside the app; elsewhere the system copy is used.
            var bundled = System.IO.Path.Combine(AppContext.BaseDirectory, "libvlc",
                                                 Environment.Is64BitProcess ? "win-x64" : "win-x86");
            if (Platform.Windows && System.IO.Directory.Exists(bundled))
                Core.Initialize(bundled);
            else
                Core.Initialize();
            vlc = new LibVLC("--quiet", "--no-video-title-show", "--no-osd");
            player = new MediaPlayer(vlc);
            player.SetVideoFormatCallbacks(formatCb, cleanupCb);
            player.SetVideoCallbacks(lockCb, unlockCb, displayCb);
            player.EndReached += delegate { Dispatcher.UIThread.Post(() => { if (Ended != null) Ended(); }); };
            player.EncounteredError += delegate {
                Dispatcher.UIThread.Post(() => { if (Failed != null) Failed("The preview file could not be played."); });
            };
        }
        catch (Exception ex)
        {
            player = null;
            Problem = Platform.Windows
                ? "Video playback is unavailable: " + ex.Message
                : "Video playback needs VLC. Install it with: sudo apt install vlc";
        }
    }
    // Ubuntu's runtime package ships libvlc.so.5; the unversioned name comes only with libvlc-dev.
    static void PreferVersionedLibrary()
    {
        try
        {
            NativeLibrary.SetDllImportResolver(typeof(LibVLC).Assembly, (name, assembly, path) => {
                IntPtr h;
                if (name == "libvlc" && (NativeLibrary.TryLoad("libvlc.so.5", out h) || NativeLibrary.TryLoad("libvlc.so", out h)))
                    return h;
                if (name == "libvlccore" && NativeLibrary.TryLoad("libvlccore.so.9", out h))
                    return h;
                return IntPtr.Zero;
            });
        }
        catch (InvalidOperationException) { /* LibVLCSharp installed its own resolver. */ }
    }
    internal double Seconds
    {
        get { return player == null ? 0 : Math.Max(0, player.Time) / 1000.0; }
    }
    internal void Open(string file)
    {
        if (player == null)
            throw new InvalidOperationException(Problem);
        Close();
        media = new Media(vlc, file, FromType.FromPath);
        player.Play(media);
    }
    internal void Close()
    {
        if (player == null)
            return;
        player.Stop();
        if (media != null)
        {
            media.Dispose();
            media = null;
        }
    }
    uint Format(ref IntPtr opaque, IntPtr chroma, ref uint w, ref uint h, ref uint pitches, ref uint lines)
    {
        // RV32 is 32-bit BGRX on little-endian machines.
        Marshal.Copy(Encoding.ASCII.GetBytes("RV32"), 0, chroma, 4);
        lock (gate)
        {
            if (back != IntPtr.Zero)
                Marshal.FreeHGlobal(back);
            width = (int)w;
            height = (int)h;
            pitch = width * 4;
            back = Marshal.AllocHGlobal(pitch * height);
        }
        pitches = (uint)pitch;
        lines = (uint)height;
        return 1;
    }
    void Cleanup(ref IntPtr opaque)
    {
        lock (gate)
        {
            if (back != IntPtr.Zero)
                Marshal.FreeHGlobal(back);
            back = IntPtr.Zero;
        }
    }
    IntPtr Lock(IntPtr opaque, IntPtr planes)
    {
        Monitor.Enter(gate);
        Marshal.WriteIntPtr(planes, back);
        return IntPtr.Zero;
    }
    void Unlock(IntPtr opaque, IntPtr picture, IntPtr planes)
    {
        Monitor.Exit(gate);
    }
    void Display(IntPtr opaque, IntPtr picture)
    {
        if (framePending)
            return;
        framePending = true;
        Dispatcher.UIThread.Post(Present, DispatcherPriority.Render);
    }
    void Present()
    {
        framePending = false;
        lock (gate)
        {
            if (back == IntPtr.Zero || width <= 0 || height <= 0)
                return;
            if (front == null || front.PixelSize.Width != width || front.PixelSize.Height != height)
            {
                front = new WriteableBitmap(new PixelSize(width, height), new Vector(96, 96), PixelFormat.Bgra8888,
                                            AlphaFormat.Opaque);
            }
            using (var target = front.Lock())
            {
                var row = new byte[pitch];
                for (int y = 0; y < height; y++)
                {
                    Marshal.Copy(back + y * pitch, row, 0, pitch);
                    Marshal.Copy(row, 0, target.Address + y * target.RowBytes, Math.Min(pitch, target.RowBytes));
                }
            }
        }
        // A new bitmap reference makes the Image redraw.
        if (view.Source != front)
            view.Source = front;
        else
            view.InvalidateVisual();
    }
    public void Dispose()
    {
        if (player == null)
            return;
        Close();
        player.Dispose();
        vlc.Dispose();
        player = null;
    }
}
}
