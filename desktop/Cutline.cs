using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Threading.Tasks;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.ApplicationLifetimes;
using Avalonia.Markup.Xaml;

using J = System.Collections.Generic.Dictionary<string, object>;

namespace Cutline
{
static class Data
{
    internal static J Obj(params object[] pairs)
    {
        var d = new J();
        for (int i = 0; i < pairs.Length; i += 2)
            d[(string)pairs[i]] = pairs[i + 1];
        return d;
    }
    internal static J Map(object o)
    {
        return o as J ?? new J();
    }
    internal static object Get(J d, string k)
    {
        object v;
        return d != null && d.TryGetValue(k, out v) ? v : null;
    }
    internal static string Str(J d, string k)
    {
        var v = Get(d, k);
        return v is bool b ? (b ? "True" : "False") : Convert.ToString(v, System.Globalization.CultureInfo.InvariantCulture) ?? "";
    }
    internal static object[] Rows(J d, string k)
    {
        var rows = Get(d, k) as IList;
        return rows == null ? new object[0] : rows.Cast<object>().ToArray();
    }
    internal static double Num(J d, string k)
    {
        return Convert.ToDouble(Get(d, k), System.Globalization.CultureInfo.InvariantCulture);
    }
    /// Parses JSON into dictionaries, lists, strings, longs, doubles, booleans and nulls.
    internal static object Parse(string text)
    {
        using (var doc = JsonDocument.Parse(text, new JsonDocumentOptions { MaxDepth = 256 }))
            return FromJson(doc.RootElement);
    }
    internal static J ParseMap(string text)
    {
        return Parse(text) as J;
    }
    static object FromJson(JsonElement e)
    {
        switch (e.ValueKind)
        {
        case JsonValueKind.Object:
            var d = new J();
            foreach (var p in e.EnumerateObject())
                d[p.Name] = FromJson(p.Value);
            return d;
        case JsonValueKind.Array:
            return e.EnumerateArray().Select(FromJson).ToList();
        case JsonValueKind.String:
            return e.GetString();
        case JsonValueKind.Number:
            long n;
            return e.TryGetInt64(out n) ? (object)n : e.GetDouble();
        case JsonValueKind.True:
            return true;
        case JsonValueKind.False:
            return false;
        default:
            return null;
        }
    }
    internal static string Serialize(object value)
    {
        return JsonSerializer.Serialize<object>(value);
    }
}
static class Platform
{
    internal static readonly bool Windows = OperatingSystem.IsWindows();
    internal static readonly string Exe = Windows ? ".exe" : "";
    static void Run(string file, params string[] args)
    {
        var start = new ProcessStartInfo(file) { UseShellExecute = false };
        foreach (var a in args)
            start.ArgumentList.Add(a);
        using (Process.Start(start)) { }
    }
    /// Shows a file in the system file manager, selected where the platform allows it.
    internal static void Reveal(string path)
    {
        try
        {
            if (Windows)
                Process.Start("explorer.exe", "/select,\"" + path + "\"");
            else if (OperatingSystem.IsMacOS())
                Run("open", "-R", path);
            else
            {
                // Nautilus, Dolphin, Nemo and others implement FileManager1; otherwise open the folder.
                var start = new ProcessStartInfo("dbus-send") { UseShellExecute = false, RedirectStandardError = true };
                foreach (var a in new[] { "--session", "--print-reply", "--dest=org.freedesktop.FileManager1",
                                          "--type=method_call", "/org/freedesktop/FileManager1",
                                          "org.freedesktop.FileManager1.ShowItems",
                                          "array:string:" + new Uri(path).AbsoluteUri, "string:" })
                    start.ArgumentList.Add(a);
                bool shown = false;
                try
                {
                    using (var p = Process.Start(start))
                        shown = p.WaitForExit(4000) && p.ExitCode == 0;
                }
                catch (Exception) { }
                if (!shown)
                    Run("xdg-open", Path.GetDirectoryName(path) ?? path);
            }
        }
        catch (Exception) { /* The path is also shown in the status bar. */ }
    }
    [DllImport("user32.dll")]
    static extern bool SetForegroundWindow(IntPtr hwnd);
    /// Brings another application's window forward. Returns false where the platform does not allow it.
    internal static bool Raise(Process p)
    {
        if (Windows && p.MainWindowHandle != IntPtr.Zero)
            return SetForegroundWindow(p.MainWindowHandle);
        if (!Windows && !OperatingSystem.IsMacOS())
        {
            try
            {
                // Works for X11 and XWayland windows when xdotool is installed.
                var start = new ProcessStartInfo("xdotool") { UseShellExecute = false, RedirectStandardOutput = true,
                                                              RedirectStandardError = true };
                foreach (var a in new[] { "search", "--onlyvisible", "--pid", p.Id.ToString(), "windowactivate" })
                    start.ArgumentList.Add(a);
                using (var x = Process.Start(start))
                    return x.WaitForExit(3000) && x.ExitCode == 0;
            }
            catch (Exception) { }
        }
        return false;
    }
}
// Agent and inference processes end with the desktop, even when it exits unexpectedly on Windows.
sealed class ProcessGroup : IDisposable
{
    [StructLayout(LayoutKind.Sequential)]
    struct Basic
    {
        public long User, Job;
        public uint Flags;
        public UIntPtr Min, Max;
        public uint Active;
        public UIntPtr Mask;
        public uint Priority, Scheduling;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct Limits
    {
        public Basic Basic;
        public ulong A, B, C, D, E, F;
        public UIntPtr PM, JM, PP, PJ;
    }
    [DllImport("kernel32.dll")]
    static extern IntPtr CreateJobObject(IntPtr a, string n);
    [DllImport("kernel32.dll")]
    static extern bool SetInformationJobObject(IntPtr h, int c, ref Limits p, int s);
    [DllImport("kernel32.dll")]
    static extern bool AssignProcessToJobObject(IntPtr h, IntPtr p);
    [DllImport("kernel32.dll")]
    static extern bool CloseHandle(IntPtr h);
    static readonly HashSet<Process> running = new HashSet<Process>();
    static ProcessGroup()
    {
        AppDomain.CurrentDomain.ProcessExit += delegate { EndAll(); };
    }
    /// Elsewhere the desktop ends the engine and everything it started when it exits.
    internal static void EndAll()
    {
        lock (running)
        {
            foreach (var p in running)
            {
                try
                {
                    if (!p.HasExited)
                        p.Kill(true);
                }
                catch (Exception) { }
            }
            running.Clear();
        }
    }
    IntPtr handle;
    readonly Process process;
    internal ProcessGroup(Process p)
    {
        process = p;
        if (Platform.Windows)
        {
            handle = CreateJobObject(IntPtr.Zero, null);
            var l = new Limits();
            l.Basic.Flags = 0x2000;
            if (handle != IntPtr.Zero && SetInformationJobObject(handle, 9, ref l, Marshal.SizeOf(l)))
                AssignProcessToJobObject(handle, p.Handle);
        }
        lock (running)
            running.Add(p);
    }
    public void Dispose()
    {
        lock (running)
            running.Remove(process);
        if (handle != IntPtr.Zero)
        {
            CloseHandle(handle);
            handle = IntPtr.Zero;
        }
    }
}
static class Engine
{
    /// The engine sits beside the desktop executable; CUTLINE_ENGINE points elsewhere for development.
    internal static string Path
    {
        get {
            var custom = Environment.GetEnvironmentVariable("CUTLINE_ENGINE");
            return !String.IsNullOrEmpty(custom) ? custom
                                                 : System.IO.Path.Combine(AppContext.BaseDirectory, "cutline-engine" + Platform.Exe);
        }
    }
    internal static Task<J> Call(J args, Action<J> update)
    {
        return Task.Run(delegate {
            var enc = new UTF8Encoding(false);
            var start = new ProcessStartInfo(Path) {
                UseShellExecute = false,       CreateNoWindow = true,        RedirectStandardInput = true,
                RedirectStandardOutput = true, RedirectStandardError = true, StandardOutputEncoding = enc,
                StandardErrorEncoding = enc
            };
            Process p;
            try
            {
                p = Process.Start(start);
            }
            catch (System.ComponentModel.Win32Exception ex)
            {
                throw new Exception("Cannot start the Rillframe engine at " + Path + ". " + ex.Message);
            }
            using (p)
            {
                string command = Data.Str(args, "cmd");
                using (var group =
                           command == "run" || command == "resume" || command == "export" || command == "resolve_agent"
                               ? new ProcessGroup(p) : null)
                {
                    var errors = p.StandardError.ReadToEndAsync();
                    byte[] input = enc.GetBytes(Data.Serialize(args));
                    p.StandardInput.BaseStream.Write(input, 0, input.Length);
                    p.StandardInput.Close();
                    J final = null;
                    string line;
                    while ((line = p.StandardOutput.ReadLine()) != null)
                    {
                        if (line.Trim().Length == 0)
                            continue;
                        var msg = Data.ParseMap(line);
                        if (msg == null)
                            continue;
                        if (msg.ContainsKey("event"))
                        {
                            if (update != null)
                                update(msg);
                        }
                        else
                        {
                            final = msg;
                            break;
                        }
                    }
                    p.WaitForExit();
                    if (final == null)
                        throw new Exception("Engine exited without a response. " + errors.Result);
                    if (!System.Convert.ToBoolean(Data.Get(final, "ok")))
                        throw new Exception(Data.Str(final, "error"));
                    return Data.Map(Data.Get(final, "result"));
                }
            }
        });
    }
}
public partial class App : Application
{
    public override void Initialize()
    {
        AvaloniaXamlLoader.Load(this);
    }
    public override void OnFrameworkInitializationCompleted()
    {
        if (ApplicationLifetime is IClassicDesktopStyleApplicationLifetime desktop)
        {
            var view = new StudioWindow();
            new Desk(view);
            desktop.MainWindow = view;
            desktop.Exit += delegate { ProcessGroup.EndAll(); };
        }
        base.OnFrameworkInitializationCompleted();
    }
}
public partial class StudioWindow : Window
{
    public StudioWindow()
    {
        AvaloniaXamlLoader.Load(this);
    }
}
public partial class ModelConnectionWindow : Window
{
    public ModelConnectionWindow()
    {
        AvaloniaXamlLoader.Load(this);
    }
}
static class Program
{
    [STAThread]
    static int Main(string[] args)
    {
        return AppBuilder.Configure<App>()
            .UsePlatformDetect()
            .WithInterFont()
            .LogToTrace()
            .StartWithClassicDesktopLifetime(args);
    }
}
}
