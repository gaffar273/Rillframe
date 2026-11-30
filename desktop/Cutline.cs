using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;

using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading.Tasks;
using System.Web.Script.Serialization;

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
        return d.TryGetValue(k, out v) ? v : null;
    }
    internal static string Str(J d, string k)
    {
        return Convert.ToString(Get(d, k)) ?? "";
    }
    internal static object[] Rows(J d, string k)
    {
        var rows = Get(d, k) as IList;
        return rows == null ? new object[0] : rows.Cast<object>().ToArray();
    }
    internal static double Num(J d, string k)
    {
        return Convert.ToDouble(Get(d, k));
    }
    internal static JavaScriptSerializer Json()
    {
        return new JavaScriptSerializer { MaxJsonLength = Int32.MaxValue, RecursionLimit = 200 };
    }
}
// The OS releases agent and inference processes when the desktop exits unexpectedly.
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
    IntPtr handle;
    internal ProcessGroup(Process p)
    {
        handle = CreateJobObject(IntPtr.Zero, null);
        var l = new Limits();
        l.Basic.Flags = 0x2000;
        if (handle != IntPtr.Zero && SetInformationJobObject(handle, 9, ref l, Marshal.SizeOf(l)))
            AssignProcessToJobObject(handle, p.Handle);
    }
    public void Dispose()
    {
        if (handle != IntPtr.Zero)
        {
            CloseHandle(handle);
            handle = IntPtr.Zero;
        }
    }
}
static class Engine
{
    internal static Task<J> Call(J args, Action<J> update)
    {
        return Task.Run(delegate {
            var enc = new UTF8Encoding(false);
            var start =
                new ProcessStartInfo(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "cutline-engine.exe")) {
                    UseShellExecute = false,       CreateNoWindow = true,        RedirectStandardInput = true,
                    RedirectStandardOutput = true, RedirectStandardError = true, StandardOutputEncoding = enc,
                    StandardErrorEncoding = enc
                };
            using (var p = Process.Start(start))
            {
                string command = Data.Str(args, "cmd");
                using (var group =
                           command == "run" || command == "resume" || command == "export" ? new ProcessGroup(p) : null)
                {
                    var errors = p.StandardError.ReadToEndAsync();
                    byte[] input = enc.GetBytes(Data.Json().Serialize(args));
                    p.StandardInput.BaseStream.Write(input, 0, input.Length);
                    p.StandardInput.Close();
                    J final = null;
                    string line;
                    while ((line = p.StandardOutput.ReadLine()) != null)
                    {
                        var msg = Data.Json().Deserialize<J>(line);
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
                    if (!Convert.ToBoolean(Data.Get(final, "ok")))
                        throw new Exception(Data.Str(final, "error"));
                    return Data.Map(Data.Get(final, "result"));
                }
            }
        });
    }
}
}
