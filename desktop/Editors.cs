using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Threading.Tasks;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Platform.Storage;
using Avalonia.Threading;
using J = System.Collections.Generic.Dictionary<string, object>;
using Path = System.IO.Path;

namespace Cutline
{
// The editor each project belongs to: choosing it, connecting to it, exporting with it and,
// only when asked, transferring a timeline to the other one.
partial class Desk
{
    readonly Queue<string> scriptedPicks = new Queue<string>();
    readonly DispatcherTimer link = new DispatcherTimer();
    bool linking;
    string selectedRid = "";

    bool IsResolve
    {
        get { return Data.Str(state, "editor") == "resolve"; }
    }
    J Connection
    {
        get { return Data.Map(Data.Get(state, "connection")); }
    }
    /// False while the project's editor is missing or not connected; the project stays open.
    bool Connected
    {
        get { return state.Count == 0 || !Connection.ContainsKey("alive") || Flag(Connection, "alive"); }
    }
    static bool Flag(J d, string key)
    {
        return Data.Get(d, key) is bool b && b;
    }
    J EditorInfo(string editor)
    {
        return Data.Map(Data.Get(Data.Map(Data.Get(found, "editors")), editor));
    }
    static string EditorName(string editor)
    {
        return editor == "resolve" ? "DaVinci Resolve" : "FilmCraft";
    }
    string ResolveLabel()
    {
        var c = Connection;
        string product = Data.Str(c, "product");
        return (product.Length > 0 ? product : "DaVinci Resolve") + (Data.Str(c, "version").Length > 0 ? " " + Data.Str(c, "version") : "");
    }

    void StartLink()
    {
        // A Resolve project connects by itself as soon as the bridge inside Resolve is running.
        link.Interval = TimeSpan.FromSeconds(2.5);
        link.Tick += async delegate
        {
            if (linking || busy || closing || !IsResolve || !Ui<Grid>("Workspace").IsVisible)
                return;
            linking = true;
            try
            {
                var beat = await Engine.Call(Data.Obj("cmd", "resolve_alive"), null);
                if (Flag(beat, "alive") != Flag(Connection, "bridge") && !busy)
                    await Work(Flag(beat, "alive") ? "Connecting to Resolve" : "Resolve disconnected", async delegate {
                        Apply(await Call("status", "reopen", true));
                        Say(Connected ? "Connected to " + ResolveLabel() : Data.Str(Connection, "guidance"));
                    });
            }
            catch (Exception) { /* The next tick tries again. */ }
            finally { linking = false; }
        };
        link.Start();
        w.Activated += delegate
        {
            // Edits made in Resolve itself show up when the user comes back.
            if (IsResolve && Connected && !busy && !closing && Ui<Grid>("Workspace").IsVisible)
                RefreshResolve();
        };
    }
    async void RefreshResolve()
    {
        if (linking)
            return;
        linking = true;
        try
        {
            var data = await Call("status");
            if (!busy && IsResolve)
                Apply(data);
        }
        catch (Exception) { }
        finally { linking = false; }
    }

    async Task<J> AskProject()
    {
        try { found["editors"] = await Engine.Call(Data.Obj("cmd", "editors"), null); }
        catch (Exception) { }
        var fc = EditorInfo("filmcraft");
        var rs = EditorInfo("resolve");
        var p = Stack();
        var win = Dialog("New project", 520, 560, p);
        var name = Field(p, "Project name", "Untitled project", "ProjectName");
        Section(p, "Editor");
        Hint(p, "The editor you choose owns this project's timeline and renders its final export. Each works without the other.");
        bool hasFc = Flag(fc, "installed");
        var useFc = new RadioButton { Name = "EditorFilmCraft", GroupName = "editor", IsEnabled = hasFc,
            Content = "FilmCraft" + (hasFc ? "  ·  " + Data.Str(fc, "version") : "  ·  not installed") };
        var useRs = new RadioButton { Name = "EditorResolve", GroupName = "editor",
            Content = "DaVinci Resolve" + (Flag(rs, "connected") ? "  ·  " + Data.Str(rs, "product") + " " + Data.Str(rs, "version") + ", connected"
                                           : Flag(rs, "installed") ? "  ·  installed, not connected" : "  ·  not found on this computer") };
        p.Children.Add(useFc);
        var fcNotes = Stack();
        foreach (var limit in Data.Rows(fc, "limits"))
            Hint(fcNotes, Convert.ToString(limit));
        p.Children.Add(fcNotes);
        p.Children.Add(useRs);
        var rsNotes = Stack();
        var adopt = new CheckBox { Name = "AdoptOpen", Content = "Use the project that is open in Resolve", IsEnabled = Flag(rs, "connected"),
                                   Margin = new Thickness(22, 2, 0, 2) };
        rsNotes.Children.Add(adopt);
        if (!Flag(rs, "connected"))
            Hint(rsNotes, "The Resolve project is created when Resolve connects. You can create the Rillframe project now.");
        foreach (var limit in Data.Rows(rs, "limits"))
            Hint(rsNotes, Convert.ToString(limit));
        p.Children.Add(rsNotes);
        bool preferResolve = Data.Str(config, "editor") == "resolve" || !hasFc;
        (preferResolve ? useRs : useFc).IsChecked = true;
        Action show = delegate { fcNotes.IsVisible = useFc.IsChecked == true; rsNotes.IsVisible = useRs.IsChecked == true; };
        useFc.IsCheckedChanged += delegate { show(); };
        useRs.IsCheckedChanged += delegate { show(); };
        show();
        J result = null;
        var ok = ButtonOf("Create project", delegate {
            if (Text(name).Trim().Length == 0)
                return;
            result = Data.Obj("name", Text(name).Trim(), "editor", useRs.IsChecked == true ? "resolve" : "filmcraft",
                              "adopt", useRs.IsChecked == true && adopt.IsChecked == true);
            win.Close();
        }, true);
        ok.Name = "CreateProject";
        ok.IsDefault = true;
        ok.Margin = new Thickness(0, 12, 0, 0);
        p.Children.Add(ok);
        win.Opened += delegate { name.Focus(); name.SelectAll(); };
        await win.ShowDialog(w);
        if (result != null)
        {
            config["editor"] = Data.Str(result, "editor");
            Save();
        }
        return result;
    }

    // ---- Resolve projects ------------------------------------------------------------------
    async void ConnectResolve()
    {
        await Work("Connecting to Resolve", async delegate {
            bool running = Process.GetProcessesByName("resolve").Concat(Process.GetProcessesByName("Resolve")).Any();
            var data = await Call("connect", "launch", !running);
            Apply(data);
            if (Connected)
            {
                Say("Connected to " + ResolveLabel());
                var app = Process.GetProcessesByName("resolve").Concat(Process.GetProcessesByName("Resolve")).FirstOrDefault();
                if (app != null)
                    Platform.Raise(app);
            }
            else
                await Alert((Flag(data, "launched") ? "DaVinci Resolve is starting. " : "") + Data.Str(Connection, "guidance"));
        });
    }
    async void ResolveOps(string label, params J[] ops)
    {
        await Work(label, async delegate {
            Apply(await Call("edit", "ops", ops));
            Record(label);
        });
    }
    async void ResolvePage(string page)
    {
        try
        {
            await Call("page", "name", page);
            Say("Resolve is on its " + page + " page.");
            var app = Process.GetProcessesByName("resolve").Concat(Process.GetProcessesByName("Resolve")).FirstOrDefault();
            if (app != null)
                Platform.Raise(app);
        }
        catch (Exception ex) { Say(ex.Message); }
    }
    void ResolveInspector()
    {
        var c = Selected;
        Ui<TextBlock>("InspectorTitle").Text = mode == "Assistant" ? "Editing agent" : mode == "Edit" ? "Clip inspector" : mode + " in Resolve";
        Ui<TextBlock>("Selection").Text = Connected ? ResolveLabel() + "   /   " + Data.Str(Connection, "project")
                                                    : "DaVinci Resolve   /   not connected";
        if (!Connected)
        {
            Section(inspector, "Resolve is not connected");
            Hint(inspector, Data.Str(Connection, "guidance"));
            var connect = ButtonOf("Connect to Resolve", ConnectResolve, true);
            connect.IsEnabled = !busy;
            inspector.Children.Add(connect);
            Hint(inspector, "The timeline below is the last one read from Resolve. Export history and the brief are kept in this project.");
            return;
        }
        if (mode == "Assistant")
        {
            Section(inspector, "Editing brief");
            Hint(inspector, "The agent plans the brief and carries it out in the open Resolve project: timelines, placing excerpts, cuts, trims, moves, markers, transforms, primary colour and Text+ titles.");
            var input = new TextBox { Name = "Brief", Text = draft, MinHeight = 90, MaxHeight = 150, AcceptsReturn = true, TextWrapping = TextWrapping.Wrap,
                                      Watermark = "Describe the cut, timing and changes you want…" };
            input.TextChanged += delegate { draft = Text(input); };
            inspector.Children.Add(input);
            if (agent)
                inspector.Children.Add(ButtonOf("Pause at checkpoint", Pause));
            else
            {
                var go = ButtonOf("Run in Resolve", RunAgent, true);
                go.IsEnabled = !busy;
                inspector.Children.Add(go);
            }
            var last = Rows(state, "archive").FirstOrDefault();
            if (last != null)
            {
                Section(inspector, "Last run");
                Hint(inspector, Data.Str(Data.Map(Data.Get(last, "task")), "brief"));
                Hint(inspector, Data.Str(last, "result"));
            }
            Hint(inspector, "Resolve keeps no revisions for Rillframe. Undo with Ctrl+Z in Resolve. Transitions, speed changes, audio levels and keyframes are done in Resolve itself.");
            if (activity.Count > 0 || agent)
            {
                Section(inspector, "Run activity");
                logView = Label("", 11, Muted);
                logView.TextWrapping = TextWrapping.Wrap;
                inspector.Children.Add(logView);
                ActivityText();
            }
            return;
        }
        if (mode == "Edit")
        {
            if (c == null)
            {
                Hint(inspector, "Select a timeline clip to see it here.");
                return;
            }
            Section(inspector, "Clip timing");
            Hint(inspector, Data.Str(c, "track") + "   " + Timecode(Data.Num(c, "start")) + " to " + Timecode(Data.Num(c, "end")));
            if (Flag(c, "generated"))
                Hint(inspector, "Generated in Resolve" + (Data.Str(c, "text").Length > 0 ? ": “" + Data.Str(c, "text") + "”" : "") + ". Edit it in Resolve's Inspector.");
            else
                Hint(inspector, "Source in   " + Timecode(Data.Num(c, "sourceIn")));
            string rid = Data.Str(c, "rid");
            inspector.Children.Add(ButtonOf("Remove clip", () => ResolveOps("Remove clip", Data.Obj("op", "remove", "clip", rid))));
            inspector.Children.Add(ButtonOf("Remove and close the gap", () => ResolveOps("Ripple remove", Data.Obj("op", "remove", "clip", rid, "ripple", true))));
            Hint(inspector, "Trims, slips and transitions are quickest in Resolve's Edit page.");
            inspector.Children.Add(ButtonOf("Open the Edit page in Resolve", () => ResolvePage("edit")));
            return;
        }
        var page = mode == "Color" ? "color" : mode == "Audio" ? "fairlight" : "fusion";
        Section(inspector, mode == "Color" ? "Colour is graded in Resolve" : mode == "Audio" ? "Audio is mixed in Resolve" : "Effects are built in Resolve");
        Hint(inspector, mode == "Color" ? "Resolve's scripting only sets a primary correction, which the agent can do from a brief. Wheels, curves, qualifiers and LUTs are on the Color page."
                        : mode == "Audio" ? "Resolve's scripting cannot set clip or track levels. Mix on the Fairlight page."
                                          : "Resolve's scripting cannot add or adjust effects. Use the Edit page's Effects panel or the Fusion page.");
        inspector.Children.Add(ButtonOf("Open the " + (mode == "Color" ? "Color" : mode == "Audio" ? "Fairlight" : "Fusion") + " page in Resolve",
                                        () => ResolvePage(page), true));
    }

    // ---- Export ------------------------------------------------------------------------------
    async void Delivery()
    {
        await Work("Reading export options", async delegate {
            var options = await Call("export_options");
            Say("");
            await ExportDialog(options);
            Apply(await Call("status"));
        });
    }
    static string Mbps(object kbps)
    {
        return kbps == null ? "" : (Convert.ToDouble(kbps, CultureInfo.InvariantCulture) / 1000).ToString("0.###", CultureInfo.InvariantCulture);
    }
    static string Plain(object v)
    {
        return v == null ? "" : Convert.ToString(v, CultureInfo.InvariantCulture);
    }
    static double? Optional(TextBox b, string what)
    {
        string t = Text(b).Trim();
        if (t.Length == 0)
            return null;
        double v;
        if (!double.TryParse(t, NumberStyles.Float, CultureInfo.InvariantCulture, out v) || v < 0)
            throw new FormatException(what + " needs a number.");
        return v;
    }
    static string When(J export)
    {
        return DateTimeOffset.FromUnixTimeSeconds((long)Data.Num(export, "at")).LocalDateTime.ToString("dd MMM HH:mm", CultureInfo.InvariantCulture);
    }
    async Task ExportDialog(J options)
    {
        bool resolve = Data.Str(options, "editor") == "resolve";
        var tl = Data.Map(Data.Get(options, "timeline"));
        var controls = Data.Map(Data.Get(options, "controls"));
        var proxy = Data.Map(Data.Get(controls, "proxy"));
        var presets = Rows(options, "presets").ToList();
        var codecs = Rows(options, "codecs").ToList();
        var p = Stack();
        var win = Dialog("Export with " + EditorName(Data.Str(options, "editor")), 600, 760, p);
        var form = Stack();
        p.Children.Add(form);
        Hint(form, String.Format(CultureInfo.InvariantCulture, "Timeline “{0}”   ·   {1} × {2}   ·   {3:0.###} fps   ·   {4}", Data.Str(tl, "name"),
                                 Data.Str(tl, "width"), Data.Str(tl, "height"), Data.Num(tl, "fps"), Clock(Data.Num(tl, "duration"))));
        if (Data.Str(options, "guidance").Length > 0)
            Hint(form, Data.Str(options, "guidance"));

        Section(form, "Preset");
        var preset = Choice(presets.Select(x => Data.Str(x, "label") + (Flag(x, "available") ? "" : "   (unavailable)")).Concat(new[] { "Custom" }));
        preset.Name = "ExportPreset";
        form.Children.Add(preset);
        var presetNote = Label("", 11, Muted);
        presetNote.TextWrapping = TextWrapping.Wrap;
        form.Children.Add(presetNote);

        var dir = Field(form, "Destination folder", "", "ExportDir");
        form.Children.Add(ButtonOf("Browse…", async delegate {
            var picked = await PickFolder(win, "Export destination", Text(dir));
            if (picked != null)
                dir.Text = picked;
        }));
        var name = Field(form, "File name", "", "ExportName");

        Section(form, "Range");
        var range = Choice(new[] { "Entire timeline", "Custom range" });
        range.Name = "ExportRange";
        form.Children.Add(range);
        var span = new UniformGrid { Rows = 1 };
        var from = new TextBox { Name = "ExportFrom", Watermark = "Start (seconds)", Margin = new Thickness(0, 0, 4, 0) };
        var to = new TextBox { Name = "ExportTo", Watermark = "End (seconds)" };
        span.Children.Add(from);
        span.Children.Add(to);
        form.Children.Add(span);
        range.SelectionChanged += delegate { span.IsVisible = range.SelectedIndex == 1; };
        span.IsVisible = false;

        Section(form, "Video");
        var codec = Choice(codecs.Where(x => Flag(x, "available")).Select(x => Data.Str(x, "label")));
        codec.Name = "ExportCodec";
        form.Children.Add(codec);
        foreach (var missing in codecs.Where(x => !Flag(x, "available")))
            Hint(form, Data.Str(missing, "label") + ": " + Data.Str(missing, "reason"));
        var profile = Choice(new string[0]);
        profile.Name = "ExportProfile";
        form.Children.Add(profile);
        var size = new UniformGrid { Rows = 1 };
        var width = new TextBox { Name = "ExportWidth", Watermark = "Width (timeline)", Margin = new Thickness(0, 0, 4, 0) };
        var height = new TextBox { Name = "ExportHeight", Watermark = "Height (timeline)", Margin = new Thickness(0, 0, 4, 0) };
        var fps = new TextBox { Name = "ExportFps", Watermark = "Frame rate (timeline)", IsEnabled = Flag(controls, "fps") };
        size.Children.Add(width);
        size.Children.Add(height);
        size.Children.Add(fps);
        form.Children.Add(size);
        if (!Flag(controls, "fps"))
            Hint(form, "Resolve renders at the timeline's frame rate; change it in the timeline settings.");
        var rate = Field(form, "Video bitrate (Mb/s)", "", "ExportBitrate");
        rate.Watermark = resolve ? "Automatic: about 15 Mb/s for 1080p, 60 Mb/s for 4K" : "Empty: constant high quality";
        var hardware = new CheckBox { Name = "ExportHardware", Content = "Use hardware encoding when the editor supports it", IsEnabled = Flag(controls, "hardware"),
                                      Margin = new Thickness(0, 6, 0, 0) };
        form.Children.Add(hardware);
        if (!Flag(controls, "hardware"))
            Hint(form, "This " + EditorName(Data.Str(options, "editor")) + " lists no separate hardware encoder.");

        Section(form, "Audio");
        var audio = new CheckBox { Name = "ExportAudio", Content = "Include audio", IsChecked = true };
        form.Children.Add(audio);
        var audioRow = new UniformGrid { Rows = 1 };
        var audioCodec = Choice(Data.Rows(controls, "audioCodecs").Select(x => Convert.ToString(x) == "aac" ? "AAC" : "PCM (uncompressed)"));
        audioCodec.Name = "ExportAudioCodec";
        var audioRate = new TextBox { Name = "ExportAudioKbps", Watermark = "AAC kb/s (320)", Margin = new Thickness(4, 3, 0, 4) };
        audioRow.Children.Add(audioCodec);
        audioRow.Children.Add(audioRate);
        form.Children.Add(audioRow);

        Section(form, "Source media");
        var source = Choice(Flag(proxy, "available") ? new[] { "Full-resolution source media", "Proxy or optimized media" }
                                                     : new[] { "Full-resolution source media" });
        source.Name = "ExportSource";
        form.Children.Add(source);
        Hint(form, Data.Str(proxy, "reason"));
        foreach (var note in Data.Rows(options, "notes"))
            Hint(form, Convert.ToString(note));

        Func<string> codecId = () => Data.Str(codecs.FirstOrDefault(x => Data.Str(x, "label") == ChoiceText(codec)), "id");
        Action codecChanged = delegate {
            var row = codecs.FirstOrDefault(x => Data.Str(x, "label") == ChoiceText(codec));
            var names = Data.Rows(row, "profiles").Select(Convert.ToString).ToList();
            string keep = ChoiceText(profile);
            profile.Items.Clear();
            foreach (var n in names)
                profile.Items.Add(n);
            profile.IsVisible = names.Count > 0;
            profile.SelectedItem = names.Contains(keep) ? keep : names.FirstOrDefault();
            bool lossy = codecId() == "h264" || codecId() == "hevc";
            rate.IsEnabled = lossy;
        };
        codec.SelectionChanged += delegate { codecChanged(); };
        Action<J> fill = delegate(J s) {
            // A preset sets the encode; where the file goes and what it is called stay as typed.
            if (Text(dir).Length == 0)
                dir.Text = Data.Str(s, "dir");
            if (Text(name).Length == 0)
                name.Text = Data.Str(s, "name");
            var row = codecs.FirstOrDefault(x => Data.Str(x, "id") == Data.Str(s, "codec"));
            if (row != null && Flag(row, "available"))
                codec.SelectedItem = Data.Str(row, "label");
            codecChanged();
            string wanted = Data.Str(s, "profile").ToLowerInvariant().Replace("422", "");
            foreach (var item in profile.Items.Cast<string>())
                if (item.ToLowerInvariant() == wanted)
                    profile.SelectedItem = item;
            width.Text = Plain(Data.Get(s, "width"));
            height.Text = Plain(Data.Get(s, "height"));
            fps.Text = Flag(controls, "fps") ? Plain(Data.Get(s, "fps")) : "";
            rate.Text = Mbps(Data.Get(s, "bitrateKbps"));
            audio.IsChecked = !s.ContainsKey("audio") || Flag(s, "audio");
            audioCodec.SelectedItem = Data.Str(s, "audioCodec") == "aac" ? "AAC" : "PCM (uncompressed)";
            if (audioCodec.SelectedIndex < 0)
                audioCodec.SelectedIndex = 0;
            audioRate.Text = Plain(Data.Get(s, "audioKbps"));
            hardware.IsChecked = Flag(controls, "hardware") && Data.Str(s, "hardware") == "auto";
            source.SelectedIndex = Data.Str(s, "source") == "proxy" && Flag(proxy, "available") ? 1 : 0;
            bool custom = Data.Get(s, "start") != null || Data.Get(s, "end") != null;
            range.SelectedIndex = custom ? 1 : 0;
            from.Text = Plain(Data.Get(s, "start"));
            to.Text = Plain(Data.Get(s, "end"));
        };
        Action presetChanged = delegate {
            int i = preset.SelectedIndex;
            if (i < 0 || i >= presets.Count)
            {
                presetNote.Text = "Every setting below is yours to choose.";
                return;
            }
            presetNote.Text = Flag(presets[i], "available") ? "" : Data.Str(presets[i], "reason");
            if (Flag(presets[i], "available"))
                fill(Data.Map(Data.Get(presets[i], "settings")));
        };
        preset.SelectionChanged += delegate { presetChanged(); };
        // Start from the timeline's own size; the 4K preset is offered first only for a 4K timeline.
        bool large = Data.Num(tl, "width") >= 3840 || Data.Num(tl, "height") >= 2160;
        int first = presets.FindIndex(x => Flag(x, "available") && Data.Str(x, "id") == (large ? "web4k" : "match"));
        if (first < 0)
            first = presets.FindIndex(x => Flag(x, "available"));
        if (presets.Count > 0)
            fill(Data.Map(Data.Get(presets[Math.Max(0, first)], "settings")));
        preset.SelectedIndex = first < 0 ? presets.Count : first;
        presetChanged();

        var bar = new ProgressBar { Name = "ExportProgress", Minimum = 0, Maximum = 1, Height = 8, Margin = new Thickness(0, 14, 0, 4), IsVisible = false };
        p.Children.Add(bar);
        var status = Label("", 12, Ink);
        status.Name = "ExportStatus";
        status.TextWrapping = TextWrapping.Wrap;
        status.TextTrimming = TextTrimming.None;
        p.Children.Add(status);
        var outcome = Stack();
        p.Children.Add(outcome);
        var start = ButtonOf("Export", delegate { }, true);
        start.Name = "ExportStart";
        var cancel = ButtonOf("Cancel render", async delegate {
            status.Text = "Cancelling…";
            try { await Call("export_cancel"); }
            catch (Exception ex) { status.Text = ex.Message; }
        });
        cancel.Name = "ExportCancel";
        cancel.IsVisible = false;
        var close = ButtonOf("Close", () => win.Close());
        close.Name = "ExportClose";
        var buttons = new UniformGrid { Rows = 1, Margin = new Thickness(0, 10, 0, 0) };
        buttons.Children.Add(start);
        buttons.Children.Add(cancel);
        buttons.Children.Add(close);
        p.Children.Add(buttons);
        var history = Stack();
        p.Children.Add(history);

        bool rendering = false;
        win.Closing += (sender, e) => {
            if (rendering)
            {
                e.Cancel = true;
                status.Text = "A render is running. Cancel it before closing.";
            }
        };
        Func<object, Task> render = null;
        Action<IEnumerable<J>> listHistory = null;
        Action<J> showOutcome = delegate(J e) {
            outcome.Children.Clear();
            string state = Data.Str(e, "status");
            if (state == "done")
            {
                Section(outcome, "Export finished");
                var where = Field(outcome, "File", Data.Str(e, "path"), "ExportPath");
                where.IsReadOnly = true;
                Hint(outcome, "Encoder   " + Data.Str(e, "encoder") + "   ·   ." + Data.Str(e, "container") + " / " + Data.Str(e, "codec")
                              + (Data.Get(e, "bytes") == null ? "" : "   ·   " + (Data.Num(e, "bytes") / 1048576).ToString("0.#", CultureInfo.InvariantCulture) + " MB"));
                if (Data.Get(e, "measuredKbps") != null)
                    Hint(outcome, "Measured bitrate   " + Mbps(Data.Get(e, "measuredKbps")) + " Mb/s for the whole file");
                Hint(outcome, "Source   " + Data.Str(e, "source"));
                foreach (var note in Data.Rows(e, "fallback"))
                    Hint(outcome, "Fallback   " + Convert.ToString(note));
                outcome.Children.Add(ButtonOf(Platform.Windows ? "Show file in Explorer" : "Show file in folder", () => Platform.Reveal(Data.Str(e, "path"))));
            }
            else if (state == "guided")
            {
                Section(outcome, "Finish this export in Resolve");
                int n = 0;
                foreach (var step in Data.Rows(e, "steps"))
                    Hint(outcome, (n++ == 0 ? "" : n - 1 + ".  ") + Convert.ToString(step));
            }
            else
            {
                Section(outcome, state == "cancelled" ? "Export cancelled" : "Export failed");
                var why = Label(Data.Str(e, "error"), 12, Ink);
                why.Name = "ExportError";
                why.TextWrapping = TextWrapping.Wrap;
                why.TextTrimming = TextTrimming.None;
                outcome.Children.Add(why);
                Hint(outcome, "Nothing was written. The settings are kept in the project, so you can retry now or after reopening it.");
                var retry = ButtonOf("Retry this export", () => render(Data.Str(e, "id")), true);
                retry.Name = "ExportRetry";
                outcome.Children.Add(retry);
            }
        };
        listHistory = delegate(IEnumerable<J> rows) {
            history.Children.Clear();
            var list = rows.ToList();
            if (list.Count == 0)
                return;
            Section(history, "Exports from this project");
            foreach (var e in list)
            {
                var item = e;
                string state = Data.Str(item, "status");
                string label = When(item) + "   " + Data.Str(Data.Map(Data.Get(item, "settings")), "name") + "   ·   " +
                               (state == "done" ? "finished" : state == "guided" ? "set up in Resolve" : state);
                if (state == "failed" || state == "cancelled" || state == "interrupted")
                {
                    var again = ButtonOf(label + "   ·   Retry", () => render(Data.Str(item, "id")));
                    again.Name = "HistoryRetry" + list.IndexOf(item);
                    Tip(again, Data.Str(item, "error"));
                    history.Children.Add(again);
                }
                else if (state == "done")
                    history.Children.Add(ButtonOf(label, () => Platform.Reveal(Data.Str(item, "path"))));
                else
                    Hint(history, label);
            }
        };
        render = async delegate(object what) {
            if (rendering)
                return;
            var q = Data.Obj("cmd", "export", "session", session);
            try
            {
                if (what is string)
                    q["retry"] = what;
                else
                {
                    if (Text(dir).Trim().Length == 0 || Text(name).Trim().Length == 0)
                        throw new FormatException("Choose a destination folder and a file name.");
                    var s = Data.Obj("preset", preset.SelectedIndex >= 0 && preset.SelectedIndex < presets.Count ? Data.Str(presets[preset.SelectedIndex], "id") : "custom",
                                     "dir", Text(dir).Trim(), "name", Text(name).Trim(), "codec", codecId(), "audio", audio.IsChecked == true,
                                     "source", source.SelectedIndex == 1 ? "proxy" : "full", "hardware", hardware.IsChecked == true ? "auto" : "off",
                                     "audioCodec", ChoiceText(audioCodec) == "AAC" ? "aac" : "pcm");
                    if (profile.IsVisible && profile.SelectedItem != null)
                        s["profile"] = ChoiceText(profile);
                    var wide = Optional(width, "Width");
                    var high = Optional(height, "Height");
                    if ((wide == null) != (high == null))
                        throw new FormatException("Give both a width and a height, or leave both empty for the timeline's size.");
                    if (wide != null)
                    {
                        s["width"] = (int)wide.Value;
                        s["height"] = (int)high.Value;
                    }
                    var perSecond = Optional(fps, "Frame rate");
                    if (perSecond != null)
                        s["fps"] = perSecond.Value;
                    var mbps = rate.IsEnabled ? Optional(rate, "Bitrate") : null;
                    if (mbps != null)
                        s["bitrateKbps"] = (int)Math.Round(mbps.Value * 1000);
                    var kbps = Optional(audioRate, "Audio bitrate");
                    if (kbps != null && ChoiceText(audioCodec) == "AAC")
                        s["audioKbps"] = (int)kbps.Value;
                    else if (ChoiceText(audioCodec) != "AAC")
                        s["audioBits"] = 24;
                    if (range.SelectedIndex == 1)
                    {
                        var a = Optional(from, "Range start");
                        var b = Optional(to, "Range end");
                        if (a != null)
                            s["start"] = a.Value;
                        if (b != null)
                            s["end"] = b.Value;
                    }
                    q["settings"] = s;
                }
            }
            catch (FormatException ex)
            {
                status.Text = ex.Message;
                return;
            }
            rendering = true;
            form.IsEnabled = false;
            start.IsVisible = false;
            close.IsEnabled = false;
            cancel.IsVisible = true;
            bar.IsVisible = true;
            bar.Value = 0;
            outcome.Children.Clear();
            status.Text = "Starting the render in " + EditorName(Data.Str(options, "editor"));
            try
            {
                var r = await Engine.Call(q, msg => Dispatcher.UIThread.Post(delegate {
                    status.Text = Data.Str(msg, "event");
                    if (msg.ContainsKey("progress"))
                        bar.Value = Data.Num(msg, "progress");
                }));
                var e = Data.Map(Data.Get(r, "export"));
                string state = Data.Str(e, "status");
                status.Text = state == "done" ? "Saved " + Data.Str(e, "path") : state == "guided" ? "Resolve needs you for this one." : "";
                bar.Value = state == "done" ? 1 : bar.Value;
                showOutcome(e);
                listHistory(Rows(r, "exports"));
                // Once the result has been laid out, bring it into view below the settings.
                Dispatcher.UIThread.Post(() => (win.Content as ScrollViewer)?.ScrollToEnd(), DispatcherPriority.Background);
                Record(state == "done" ? "Exported " + Data.Str(e, "path") : "Export " + state);
            }
            catch (Exception ex)
            {
                status.Text = ex.Message;
            }
            finally
            {
                rendering = false;
                form.IsEnabled = true;
                start.IsVisible = true;
                close.IsEnabled = true;
                cancel.IsVisible = false;
            }
        };
        start.Click += delegate { render(null); };
        listHistory(Rows(options, "exports"));
        await win.ShowDialog(w);
    }
    async Task<string> PickFolder(TopLevel owner, string title, string start)
    {
        if (scriptedPicks.Count > 0)
            return scriptedPicks.Dequeue();
        var options = new FolderPickerOpenOptions { Title = title, AllowMultiple = false };
        if (!String.IsNullOrEmpty(start) && Directory.Exists(start))
            options.SuggestedStartLocation = await owner.StorageProvider.TryGetFolderFromPathAsync(start);
        var picked = await owner.StorageProvider.OpenFolderPickerAsync(options);
        return picked.Select(f => f.TryGetLocalPath()).FirstOrDefault(x => x != null);
    }

    // ---- Transfer to the other editor, only on request ---------------------------------------
    async void TransferDialog(string target)
    {
        var p = Stack();
        string to = target == "xml" ? "another editor" : target == "filmcraft" ? "FilmCraft" : "DaVinci Resolve";
        var ask = Dialog("Transfer to " + to, 520, 430, p);
        Section(p, "Send this timeline to " + to);
        Hint(p, target == "xml" ? "Writes Final Cut Pro 7 XML that Premiere, Resolve and FilmCraft import."
                 : "This is a one-way copy made now. Afterwards the copy belongs to " + to + ", which also renders its export. This project keeps working in " +
                   EditorName(Data.Str(state, "editor")) + ".");
        Hint(p, "Cuts, source clips, audio clips and markers transfer as editable items. Titles have no editable equivalent, so each one is rendered and placed as a clip that looks the same. The report lists everything rendered or needing review.");
        var bake = new CheckBox { Name = "TransferBake", IsChecked = true, IsVisible = !IsResolve,
                                  Content = "Also render graded and effected shots so they look the same" };
        p.Children.Add(bake);
        if (!IsResolve)
            Hint(p, "Unticked, those shots keep their editable cut and source but arrive without the grade or effect.");
        bool go = false;
        var ok = ButtonOf("Transfer", delegate { go = true; ask.Close(); }, true);
        ok.Name = "TransferStart";
        p.Children.Add(ok);
        p.Children.Add(ButtonOf("Cancel", () => ask.Close()));
        await ask.ShowDialog(w);
        if (!go)
            return;
        await Work("Transferring the timeline to " + to, async delegate {
            string bound = Path.Combine(home, "Sessions", new string(Data.Str(state, "name").Where(ch => !Path.GetInvalidFileNameChars().Contains(ch)).Take(40).ToArray())
                                                          + (target == "filmcraft" ? " FilmCraft - " : " Resolve - ") + Guid.NewGuid().ToString("N").Substring(0, 8));
            var q = Data.Obj("cmd", "transfer", "session", session, "to", target, "bakeEffects", bake.IsChecked == true);
            if (target != "xml")
                q["bindSession"] = bound;
            var r = await Engine.Call(q, msg => Dispatcher.UIThread.Post(() => Record(Data.Str(msg, "event"))));
            var panel = Stack();
            var report = Dialog("Transfer report", 600, 560, panel);
            Section(panel, Flag(r, "imported") ? "Timeline transferred to " + to : "Timeline file ready");
            if (Data.Str(r, "message").Length > 0)
                Hint(panel, Data.Str(r, "message"));
            var file = Field(panel, "Timeline XML", Data.Str(r, "path"), "TransferPath");
            file.IsReadOnly = true;
            var flat = Rows(r, "flattened").ToList();
            Section(panel, flat.Count == 0 ? "Nothing needed rendering" : "Rendered to keep their look (" + flat.Count + ")");
            foreach (var f in flat)
                Hint(panel, "“" + Data.Str(f, "name") + "” at " + Timecode(Data.Num(f, "at")) + " on " + Data.Str(f, "track") + ". " + Data.Str(f, "why"));
            var review = Data.Rows(r, "review");
            if (review.Length > 0)
                Section(panel, "Needs review in " + to);
            foreach (var line in review)
                Hint(panel, Convert.ToString(line));
            panel.Children.Add(ButtonOf(Platform.Windows ? "Show file in Explorer" : "Show file in folder", () => Platform.Reveal(Data.Str(r, "path"))));
            string made = Data.Str(r, "session");
            bool open = false;
            if (made.Length > 0)
            {
                var enter = ButtonOf("Open the " + to + " project in Rillframe", delegate { open = true; report.Close(); }, true);
                enter.Name = "TransferOpen";
                panel.Children.Add(enter);
            }
            panel.Children.Add(ButtonOf("Stay in this project", () => report.Close()));
            Record("Transferred the timeline to " + to);
            await report.ShowDialog(w);
            if (open)
            {
                await Call("save", "draft", draft);
                var data = await Engine.Call(Data.Obj("cmd", "status", "session", made, "reopen", true), null);
                EnterProject(made, data);
            }
        });
    }
}
}
