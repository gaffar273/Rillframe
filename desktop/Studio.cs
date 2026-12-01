using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;
using System.Windows.Threading;
using Microsoft.Win32;
using J = System.Collections.Generic.Dictionary<string, object>;
using Path = System.IO.Path;

namespace Cutline
{
partial class Desk
{
    readonly Window w;
    readonly string home =
        Environment.GetEnvironmentVariable("CUTLINE_HOME") ??
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Cutline");
    readonly string assets = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "Sample");
    string session = "", mode = "Assistant", lastCheckout = "", notice = "", draft = "";
    J state = new J(), timeline = new J(), config = new J(), found = new J(), library = new J();
    readonly List<string> activity = new List<string>();
    readonly Dictionary<string, BitmapSource> thumbs = new Dictionary<string, BitmapSource>();
    readonly Dictionary<string, Button> nav = new Dictionary<string, Button>();
    bool busy = false, agent = false, playing = false, closing = false, sample = false;
    J live;
    long selected = -1;
    double pos = 0, zoom = 1;
    int seekToken = 0, playToken = 0;
    readonly DispatcherTimer delayed = new DispatcherTimer(), ticker = new DispatcherTimer();
    readonly Canvas lanes;
    readonly ListBox bin;
    readonly StackPanel inspector;
    readonly Image frame;
    readonly MediaElement player;
    readonly ScrollViewer scroll;
    static readonly Brush Accent = BrushOf("#A2E6C8"), Muted = BrushOf("#94A3A7"), Panel = BrushOf("#252B30"),
                          Ink = BrushOf("#E7EDEE");
    static Brush BrushOf(string color)
    {
        var b = (SolidColorBrush) new BrushConverter().ConvertFromString(color);
        b.Freeze();
        return b;
    }
    T Ui<T>(string name)
        where T : FrameworkElement
    {
        return (T)w.FindName(name);
    }
    static TextBlock Label(string title, double size = 12, Brush color = null)
    {
        return new TextBlock { Text = title, FontSize = size, Foreground = color ?? Ink,
                               VerticalAlignment = VerticalAlignment.Center,
                               TextTrimming = TextTrimming.CharacterEllipsis };
    }
    Button ButtonOf(string name, Action go, bool accent = false)
    {
        var b = new Button { Content = name, HorizontalContentAlignment = HorizontalAlignment.Left };
        if (accent)
        {
            b.Background = Accent;
            b.Foreground = BrushOf("#182820");
        }
        b.Click += delegate
        {
            go();
        };
        return b;
    }
    void Click(string name, Action go)
    {
        Ui<Button>(name).Click += delegate
        {
            go();
        };
    }
    static IEnumerable<J> Rows(J d, string k)
    {
        return Data.Rows(d, k).Select(Data.Map);
    }
    string PrefFile
    {
        get {
            return Path.Combine(home, "settings.json");
        }
    }
    double Dur
    {
        get {
            return Data.Num(timeline, "duration");
        }
    }
    double Fps
    {
        get {
            var r = Data.Map(Data.Get(Data.Map(Data.Get(timeline, "settings")), "frame_rate"));
            return Math.Max(1, Data.Num(r, "num") / Math.Max(1, Data.Num(r, "den")));
        }
    }
    J Selected
    {
        get {
            return Rows(timeline, "clips").FirstOrDefault(c => Data.Num(c, "id") == selected);
        }
    }
    string Timecode(double t)
    {
        var rate = (int)Math.Round(Fps);
        var f = (long)Math.Round(Math.Max(0, t) * Fps);
        return String.Format("{0:00}:{1:00}:{2:00}:{3:00}", f / (rate * 3600), (f / rate / 60) % 60, (f / rate) % 60,
                             f % rate);
    }
    static string Clock(double t)
    {
        return TimeSpan.FromSeconds(Math.Max(0, t)).ToString(t >= 3600 ? @"hh\:mm\:ss" : @"mm\:ss");
    }
    public Desk(Window window)
    {
        w = window;
        lanes = Ui<Canvas>("Tracks");
        bin = Ui<ListBox>("Bin");
        inspector = Ui<StackPanel>("Inspector");
        frame = Ui<Image>("Frame");
        player = Ui<MediaElement>("Player");
        scroll = Ui<ScrollViewer>("TimelineScroll");
        w.Width = Math.Min(1440, SystemParameters.WorkArea.Width);
        w.Height = Math.Min(900, SystemParameters.WorkArea.Height);
        DarkTitleBar(w);
        foreach (string m in new[] { "Assistant", "Edit", "Color", "Effects", "Audio" })
        {
            string key = m;
            var b = ButtonOf(m == "Assistant" ? "Agent" : m, delegate { Switch(key); });
            b.Padding = new Thickness(3, 6, 3, 6);
            Ui<UniformGrid>("Modes").Children.Add(b);
            nav[m] = b;
        }
        Click("LaunchNew", () => Create(false, null));
        Click("LaunchOpen", BrowseProject);
        Click("LaunchContinue", () => OpenSession(session));
        Click("LaunchSample", () => Create(true, null));
        Click("SaveProjectButton", SaveProject);
        Click("Import", Import);
        Click("Append", Append);
        Click("ProjectMenu", Sessions);
        Click("Deliver", Delivery);
        Click("Settings", Settings);
        Click("Native", Checkout);
        Click("Resolve", () => Export("resolve", null));
        Click("SampleButton", delegate { Create(true, null); });
        Click("Split", delegate { Edit(Data.Obj("op", "split", "at", pos), "Split at " + Timecode(pos)); });
        Click("Marker", delegate {
            var s = Ask("Add marker", "Marker name", "Marker");
            if (!String.IsNullOrWhiteSpace(s))
                Edit(Data.Obj("op", "marker", "at", pos, "text", s), "Marker · " + s);
        });
        Click("Undo", delegate {
            int i = (int)Data.Num(state, "head");
            if (i > 0)
                Restore(i - 1);
        });
        Click("Fit", delegate {
            zoom = 1;
            scroll.ScrollToLeftEnd();
            Draw();
        });
        Click("ZoomIn", delegate { Zoom(2); });
        Click("ZoomOut", delegate { Zoom(.5); });
        Click("Play", Play);
        Click("Back", delegate { Seek(pos - 1 / Fps); });
        Click("Forward", delegate { Seek(pos + 1 / Fps); });
        Ui<TextBox>("MediaFilter").TextChanged += delegate
        {
            FillBin();
        };
        bin.MouseDoubleClick += delegate
        {
            Append();
        };
        scroll.SizeChanged += delegate
        {
            Draw();
        };
        scroll.ScrollChanged += delegate(object o, ScrollChangedEventArgs e)
        {
            if (e.HorizontalChange != 0 || e.ViewportWidthChange != 0 || e.ViewportHeightChange != 0)
                Draw();
        };
        lanes.MouseLeftButtonDown += TimelineDown;
        delayed.Interval = TimeSpan.FromMilliseconds(160);
        delayed.Tick += delegate
        {
            delayed.Stop();
            Preview();
        };
        ticker.Interval = TimeSpan.FromMilliseconds(120);
        ticker.Tick += delegate
        {
            if (playing)
            {
                pos = Math.Min(Dur, chunkStart + player.Position.TotalSeconds);
                PositionText();
            }
        };
        player.MediaEnded += delegate
        {
            if (playing)
            {
                pos = chunkEnd;
                if (pos < Dur - 0.5 / Fps)
                    NextChunk(playToken);
                else
                    StopPlayback();
            }
        };
        player.MediaFailed += delegate(object o, ExceptionRoutedEventArgs e)
        {
            StopPlayback();
            Say("Playback unavailable: " + e.ErrorException.Message);
        };
        w.PreviewKeyDown += delegate(object o, KeyEventArgs e)
        {
            if (Ui<Grid>("Workspace").Visibility != Visibility.Visible)
                return;
            if (e.Key == Key.S && Keyboard.Modifiers == ModifierKeys.Control)
            {
                e.Handled = true;
                SaveProject();
            }
            else if (e.Key == Key.Enter && Keyboard.Modifiers == ModifierKeys.Control)
            {
                e.Handled = true;
                RunAgent();
            }
            else if (e.Key == Key.Space && !(Keyboard.FocusedElement is TextBox) &&
                     !(Keyboard.FocusedElement is PasswordBox))
            {
                e.Handled = true;
                Play();
            }
        };
        w.Closing += delegate(object o, System.ComponentModel.CancelEventArgs e)
        {
            if (busy)
            {
                e.Cancel = true;
                if (agent)
                    Pause();
                Say("Finish or pause the active operation before closing.");
                return;
            }
            closing = true;
            StopPlayback();
        };
        w.Loaded += async delegate
        {
            await Boot();
        };
    }
    static void DarkTitleBar(Window window)
    {
        window.SourceInitialized += delegate
        {
            int dark = 1;
            DwmSetWindowAttribute(new System.Windows.Interop.WindowInteropHelper(window).Handle, 20, ref dark, 4);
        };
    }
    [DllImport("dwmapi.dll")]
    static extern int DwmSetWindowAttribute(IntPtr h, int attr, ref int value, int size);
    async Task Boot()
    {
        await Work("Opening Rillframe", async delegate {
            Directory.CreateDirectory(Path.Combine(home, "Sessions"));
            found = await Engine.Call(Data.Obj("cmd", "discover"), null);

            config = Data.Obj("mode", "local", "server", Data.Str(found, "server"), "gguf",
                              Convert.ToString(Data.Rows(found, "ggufs").FirstOrDefault()), "base",
                              "http://127.0.0.1:1234/v1", "model", "", "key", "");
            if (File.Exists(PrefFile))
            {
                var old = Data.Json().Deserialize<J>(File.ReadAllText(PrefFile));
                session = Data.Str(old, "session");
                recentPaths.AddRange(Data.Rows(old, "recent").Select(Convert.ToString));
                foreach (var kv in Data.Map(Data.Get(old, "config")))
                    config[kv.Key] = kv.Value;
            }
            ShowProjects();
            library = await Engine.Call(Data.Obj("cmd", "catalog"), null);
            Say("");
        });
    }
    void Save()
    {
        Directory.CreateDirectory(home);
        var safe = new J(config);
        safe.Remove("key");
        var tmp = PrefFile + "." + Guid.NewGuid().ToString("N");
        File.WriteAllText(tmp, Data.Json().Serialize(Data.Obj("session", session, "config", safe, "recent", recentPaths.ToArray())));
        if (File.Exists(PrefFile))
            File.Replace(tmp, PrefFile, null);
        else
            File.Move(tmp, PrefFile);
    }
    Task<J> Call(string cmd, params object[] fields)
    {
        var q = Data.Obj(fields);
        q["cmd"] = cmd;
        q["session"] = session;
        if (live != null)
            q["live"] = live;
        return Engine.Call(q, null);
    }
    void Say(string s)
    {
        notice = s;
        Ui<TextBlock>("LauncherStatus").Text = s;
        Ui<TextBlock>("Status").Text = s;
        Ui<TextBlock>("Status").ToolTip = s;
    }
    void Record(string s)
    {
        activity.Add(DateTime.Now.ToString("HH:mm") + "   " + s);
        Say(s);
        if (mode == "Assistant")
            ActivityText();
    }
    async Task Work(string label, Func<Task> job, bool isAgent = false)
    {
        if (busy || closing)
            return;
        StopPlayback();
        seekToken++;
        delayed.Stop();
        busy = true;
        agent = isAgent;
        Say(label);
        Enable();
        Exception failure = null;
        try
        {
            await job();
        }
        catch (Exception ex)
        {
            failure = ex;
        }
        try
        {
            if (failure != null)
            {
                var message = failure.Message;
                if (isAgent && File.Exists(Path.Combine(session, "session.json")))
                {
                    try
                    {
                        var saved = await Call("status");
                        if (Data.Get(saved, "task") != null)
                            draft = Data.Str(saved, "draft");
                        Apply(saved);
                    }
                    catch (Exception refreshError)
                    {
                        message += Environment.NewLine + refreshError.Message;
                    }
                }
                Record(message);
                MessageBox.Show(w, message, "Rillframe", MessageBoxButton.OK, MessageBoxImage.Information);
            }
        }
        finally
        {
            busy = false;
            agent = false;
            Enable();
            BuildInspector();
            SchedulePreview();
        }
    }
    void Enable()
    {
        Ui<Button>("Native").Content = live == null ? "FilmCraft ↗" : "●  FilmCraft live";
        Ui<Button>("Native").ToolTip = live == null ? "Open a visible FilmCraft window for live editing"
                                                    : "Bring the linked FilmCraft window forward";
        foreach (var key in new[] { "ProjectMenu", "Deliver", "Settings", "Import", "Append", "Split", "Marker", "Undo",
                                    "Native", "Resolve", "SampleButton", "SaveProjectButton" })
            Ui<Button>(key).IsEnabled = !busy;
        Ui<Grid>("Launcher").IsEnabled = !busy;
        Ui<Button>("Play").IsEnabled = !busy && Dur > 0;
        Ui<TextBlock>("Connection").Text = Data.Str(config, "mode") == "api" ? "●  API model" : "●  Local model";
    }
    void Apply(J data)
    {
        state = data;
        timeline = Data.Map(Data.Get(data, "timeline"));
        sample = Rows(data, "history").Any(r => Data.Str(r, "label") == "Assembled sample sequence");
        Ui<Button>("ProjectMenu").Content = Data.Str(data, "name") + "  ▾";
        w.Title = Data.Str(data, "name") + " | Rillframe";
        if (Selected == null)
        {
            var c = Rows(timeline, "clips").FirstOrDefault(x => Data.Str(x, "track").StartsWith("V"));
            if (c != null)
                selected = (long)Data.Num(c, "id");
        }
        pos = Math.Max(0, Math.Min(pos, Math.Max(0, Dur - 1 / Fps)));
        Ui<StackPanel>("Empty").Visibility = Dur <= 0 ? Visibility.Visible : Visibility.Collapsed;
        if (Dur <= 0)
            frame.Source = null;
        var settings = Data.Map(Data.Get(timeline, "settings"));
        Ui<TextBlock>("Format").Text = String.Format("{0} × {1}    /    {2:0.###} fps", Data.Str(settings, "width"),
                                                     Data.Str(settings, "height"), Fps);
        Ui<TextBlock>("Duration").Text = Timecode(Dur);
        PositionText();
        FillBin();
        Switch(mode);
        Draw();
        Enable();
    }
    async Task NewSession(bool demo, string name, string existing)
    {
        string dir = Path.Combine(
            home, "Sessions",
            (demo ? "Sintel"
                  : new string(name.Where(ch => !Path.GetInvalidFileNameChars().Contains(ch)).Take(48).ToArray())) +
                " - " + Guid.NewGuid().ToString("N").Substring(0, 8));
        var q = Data.Obj("cmd", demo ? "sample" : "create", "session", dir, "name", name ?? "Sintel");
        if (existing != null)
            q["existing"] = existing;
        var data = await Engine.Call(q, null);
        EnterProject(dir, data);
        if (demo)
            Seek(.5);
    }
    async void Create(bool demo, string existing)
    {
        string name = demo               ? "Sintel"
                      : existing == null ? Ask("New sequence", "Sequence name", "Untitled sequence")
                                         : Path.GetFileNameWithoutExtension(existing);
        if (String.IsNullOrWhiteSpace(name))
            return;
        await Work("Creating sequence", async delegate {
            await NewSession(demo, name, existing);
            Say("Sequence ready");
        });
    }
    string OpenFile(string filter, string initial = null, Window owner = null)
    {
        var d = new OpenFileDialog { Filter = filter, FileName = initial ?? "" };
        return d.ShowDialog(owner ?? w) == true ? d.FileName : null;
    }
    void Sessions()
    {
        var menu = new ContextMenu();
        Item(menu, "Project home", ProjectHome);
        Item(menu, "New project…", () => Create(false, null));
        Item(menu, "Open project…", BrowseProject);
        Item(menu, "Save project   Ctrl+S", SaveProject);
        Item(menu, "Save project as…", SaveProjectAs);
        menu.Items.Add(new Separator());
        Item(menu, "Read manual FilmCraft edits…", async delegate {
            string p = OpenFile("FilmCraft project|*.fcproj", lastCheckout);
            if (p != null)
                await Work("Reading project", async delegate {
                    Apply(await Call("adopt", "path", p));
                    live = null;
                    Say("Saved FilmCraft revision");
                });
        });
        if (live != null)
        {
            Item(menu, "Capture live FilmCraft edits", async delegate {
                await Work("Capturing live edits", async delegate {
                    Apply(await Call("live_capture"));
                    Say("Captured the visible FilmCraft project");
                });
            });
            Item(menu, "Disconnect live window", delegate {
                live = null;
                Enable();
                Say("Disconnected. The FilmCraft window stays open.");
            });
        }
        Item(menu, "Transcribe selected source…", TranscribeSource);
        Item(menu, "Find spoken phrase…", FindPhrase);
        Item(menu, "Layer source audio…", LayerAudio);
        Item(menu, "Revision history…", RevisionDialog);
        OpenMenu(menu, "ProjectMenu");
    }
    static void Item(ContextMenu m, string label, Action act)
    {
        var i = new MenuItem { Header = label };
        i.Click += delegate
        {
            act();
        };
        m.Items.Add(i);
    }
    void OpenMenu(ContextMenu m, string anchor)
    {
        m.PlacementTarget = Ui<Button>(anchor);
        m.Placement = PlacementMode.Bottom;
        m.IsOpen = true;
    }
    void Delivery()
    {
        var m = new ContextMenu();
        foreach (var pair in new[] { new[] { "H.264 · MP4", "h264" }, new[] { "HEVC · MP4", "hevc" },
                                     new[] { "ProRes · MOV", "prores" }, new[] { "DNxHR · MOV", "dnxhr" },
                                     new[] { "Audio mix · WAV", "wav" } })
        {
            var p = pair;
            Item(m, p[0], () => Export("export", p[1]));
        }
        m.Items.Add(new Separator());
        Item(m, "Timeline XML for Premiere / Resolve", () => Export("xml", null));
        Item(m, "Send to DaVinci Resolve", () => Export("resolve", null));
        OpenMenu(m, "Deliver");
    }
    async void Export(string command, string format)
    {
        await Work(format == null ? "Preparing editable timeline" : "Rendering " + format, async delegate {
            var result = await Call(command, "format", format);
            var path = Data.Str(result, "path");
            Say("Saved " + path);
            if (command == "export")
            {
                Process.Start("explorer.exe", "/select,\"" + path + "\"");
                return;
            }
            var panel = Stack();
            var dialog = Dialog(command == "resolve" ? "DaVinci Resolve" : "Timeline XML", 530, 420, panel);
            bool imported = Convert.ToBoolean(Data.Get(result, "imported"));
            Section(panel, imported ? "Timeline open in Resolve" : "Editable timeline ready");
            if (command == "resolve" && !imported)
            {
                Hint(panel, "In your Resolve project, choose Workspace → Scripts → Rillframe Import Timeline. Resolve " +
                                "loads newly installed menu scripts on startup.");
                Hint(panel, "You can also press Ctrl+Shift+I in Resolve and select the XML below.");
            }
            var location = Field(panel, "Timeline XML", path);
            location.IsReadOnly = true;
            foreach (var entry in Data.Rows(result, "report"))
                Hint(panel, Convert.ToString(entry));
            panel.Children.Add(ButtonOf("Copy XML path", delegate { Clipboard.SetText(path); }));
            panel.Children.Add(ButtonOf("Show file in Explorer",
                                        delegate { Process.Start("explorer.exe", "/select,\"" + path + "\""); }));
            var editor = Data.Str(result, "editor");
            if (command == "resolve" && File.Exists(editor))
            {
                panel.Children.Add(ButtonOf("Open DaVinci Resolve", delegate {
                    dialog.Close();
                    var active = Process.GetProcessesByName("Resolve").FirstOrDefault(
                        process => process.MainWindowHandle != IntPtr.Zero);
                    if (active != null)
                        SetForegroundWindow(active.MainWindowHandle);
                    else
                        Process.Start(editor);
                }, true));
            }
            dialog.ShowDialog();
        });
    }
    async void Import()
    {
        var d = new OpenFileDialog { Multiselect = true,
                                     Filter = "Video, audio and " +
                                              "images|*.mp4;*.mov;*.mkv;*.avi;*.mxf;*.m4v;*.webm;*.wav;*.mp3;*.aac;*." +
                                              "flac;*.png;*.jpg;*.jpeg|All files|*.*" };
        if (d.ShowDialog(w) != true)
            return;
        await Work("Importing media", async delegate {
            Apply(await Call("add", "paths", d.FileNames));
            await LoadThumbnails(Rows(timeline, "media")
                .Where(m => d.FileNames.Any(p => Path.GetFileName(p) == Data.Str(m, "name"))));
            Say("Media imported");
        });
    }
    async Task LoadThumbnails(IEnumerable<J> sources)
    {
        foreach (var source in sources)
        {
            if (Data.Str(source, "type") == "Audio" || Thumb(source) != null)
                continue;
            try
            {
                var result = await Call("thumbnail", "item", Data.Num(source, "id"));
                string path = Data.Str(result, "path");
                try { thumbs[Data.Str(source, "id")] = Bitmap(path); }
                finally { File.Delete(path); }
            }
            catch (Exception) { /* Offline media can still be inspected on the timeline. */ }
        }
        FillBin();
        Draw();
    }
    [DllImport("user32.dll")]
    static extern bool SetForegroundWindow(IntPtr hwnd);
    async void Checkout()
    {
        if (live != null)
        {
            try
            {
                var process = Process.GetProcessById((int)Data.Num(live, "pid"));
                if (!process.HasExited)
                {
                    SetForegroundWindow(process.MainWindowHandle);
                    return;
                }
            }
            catch (ArgumentException)
            {
            }
            live = null;
        }
        await Work("Opening live FilmCraft window", async delegate {
            live = await Call("live_start");
            lastCheckout = Data.Str(live, "path");
            Say("FilmCraft live · Edits are visible in the linked window.");
        });
    }
    async void TranscribeSource()
    {
        var selectedSource = bin.SelectedItem as ListBoxItem;
        if (selectedSource == null) { Say("Select a media-bin source first."); return; }
        var source = (J)selectedSource.Tag;
        string cli = Data.Str(config, "speechCli");
        string model = Data.Str(config, "speechModel");
        if (!File.Exists(cli)) cli = OpenFile("whisper.cpp runtime (whisper-cli.exe)|whisper-cli.exe", cli);
        if (String.IsNullOrEmpty(cli)) return;
        if (!File.Exists(model)) model = OpenFile("whisper.cpp speech model (*.bin)|*.bin", model);
        if (String.IsNullOrEmpty(model)) return;
        config["speechCli"] = cli;
        config["speechModel"] = model;
        Save();
        await Work("Transcribing " + Data.Str(source, "name"), async delegate {
            Apply(await Call("transcribe_source", "item", Data.Num(source,"id"), "speechCli",cli, "speechModel",model));
            Say("Source transcript saved. Use Find spoken phrase to locate a passage.");
        });
    }

    async void FindPhrase()
    {
        string phrase = Ask("Find spoken phrase", "Search source transcripts and adjacent subtitle files", "");
        if (String.IsNullOrWhiteSpace(phrase)) return;
        await Work("Searching source dialogue", async delegate {
            var r = await Call("find_dialogue","phrase",phrase,"subtitles",true);
            var panel = Stack();
            var dlg = Dialog("Source dialogue matches",600,440,panel);
            J pick = null;
            foreach (var match in Rows(r,"matches")) {
                var source = Rows(timeline,"media").First(m => Data.Num(m,"id")==Data.Num(match,"item"));
                Hint(panel,Data.Str(match,"dialogue"));
                var choice = ButtonOf("Append " + Data.Str(source,"name") + " (" + Data.Num(match,"start").ToString("0.###") + " s to " + Data.Num(match,"end").ToString("0.###") + " s)",delegate { pick=match; dlg.DialogResult=true; });
                choice.IsEnabled=Data.Get(state,"task")==null;
                panel.Children.Add(choice);
            }
            if (!Rows(r,"matches").Any()) Hint(panel,"No matching cue. Use a FilmCraft source transcript or a UTF-8 .vtt or .srt beside the video with the same filename stem.");
            if (dlg.ShowDialog()==true && pick!=null) {
                double start=Data.Num(pick,"start");
                Apply(await Call("edit","action",Data.Obj("op","place","item",Data.Num(pick,"item"),"at",Dur,"source",start,"duration",Data.Num(pick,"end")-start),"label","Append dialogue excerpt"));
            }
        });
    }
    void LayerAudio()
    {
        var li = bin.SelectedItem as ListBoxItem;
        if (li==null) {Say("Select a media-bin source first.");return;}
        var source=(J)li.Tag;
        var panel=Stack();
        var dlg=Dialog("Layer source audio",440,410,panel);
        Hint(panel,Data.Str(source,"name") + " at timeline " + Timecode(pos));
        var tracks=Rows(timeline,"audioMixer").Select(r=>Data.Str(r,"track")).Where(t=>t.StartsWith("A")).ToList();
        string next="A"+(tracks.Count+1);
        tracks.Add(next);
        var target=Choice(tracks,next); panel.Children.Add(target);
        var start=Field(panel,"Source in (seconds)","0");
        var length=Field(panel,"Duration (seconds)",Data.Num(source,"duration").ToString("R",CultureInfo.InvariantCulture));
        panel.Children.Add(ButtonOf("Place audio",()=>dlg.DialogResult=true));
        if (dlg.ShowDialog()!=true) return;
        try {Edit(Data.Obj("op","place_audio","item",Data.Num(source,"id"),"source",Numeric(start),"at",pos,"duration",Numeric(length),"track",ChoiceText(target)),"Layer source audio");}
        catch (Exception e) {Say(e.Message);}
    }
    void Append()
    {
        var li = bin.SelectedItem as ListBoxItem;
        if (li == null)
        {
            Say("Select source media to append.");
            return;
        }
        var m = (J)li.Tag;
        Edit(Data.Obj("op", "place", "item", Data.Num(m, "id"), "at", Dur, "source", 0, "duration",
                      Data.Num(m, "duration")),
             "Append " + Data.Str(m, "name"));
    }
    async void Edit(J action, string label)
    {
        await Work(label, async delegate {
            Apply(await Call("edit", "action", action, "label", label));
            Record(label);
        });
    }
    async void Restore(int i)
    {
        await Work("Restoring revision", async delegate {
            Apply(await Call("restore", "index", i));
            live = null;
            Say("Revision restored. Open FilmCraft to link this revision.");
        });
    }
    void Switch(string name)
    {
        mode = name;
        foreach (var kv in nav)
        {
            kv.Value.Background = kv.Key == name ? BrushOf("#304039") : Brushes.Transparent;
            kv.Value.Foreground = kv.Key == name ? Accent : Muted;
        }
        BuildInspector();
    }
    static BitmapSource Bitmap(string path)
    {
        var b = new BitmapImage();
        b.BeginInit();
        b.CacheOption = BitmapCacheOption.OnLoad;
        b.UriSource = new Uri(Path.GetFullPath(path));
        b.EndInit();
        b.Freeze();
        return b;
    }
    BitmapSource Thumb(J m)
    {
        string id = Data.Str(m, "id");
        BitmapSource image;
        if (thumbs.TryGetValue(id, out image))
            return image;
        string file = Path.Combine(assets, Path.GetFileNameWithoutExtension(Data.Str(m, "name")) + ".jpg");
        if (sample && File.Exists(file))
        {
            thumbs[id] = Bitmap(file);
            return thumbs[id];
        }
        return null;
    }
    void FillBin()
    {
        var query = Ui<TextBox>("MediaFilter").Text;
        Ui<TextBlock>("FilterHint").Visibility = query.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
        var prev = bin.SelectedItem as ListBoxItem;
        long keep = prev == null ? -1 : (long)Data.Num((J)prev.Tag, "id");
        bin.Items.Clear();
        var all = Rows(timeline, "media").ToList();
        Ui<TextBlock>("MediaCount").Text = all.Count + " source" + (all.Count == 1 ? "" : "s");
        foreach (var m in all.Where(m => Data.Str(m, "name").IndexOf(query, StringComparison.OrdinalIgnoreCase) >= 0))
        {
            var row = new Grid();
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(65) });
            row.ColumnDefinitions.Add(new ColumnDefinition());
            var pic = new Border { Height = 42, CornerRadius = new CornerRadius(4), ClipToBounds = true,
                                   Background = BrushOf("#293138") };
            var img = Thumb(m);
            if (img != null)
                pic.Child = new Image { Source = img, Stretch = Stretch.UniformToFill };
            else
                pic.Child = Label(Data.Str(m, "type") == "Audio" ? "  ♫" : "  ▷", 18, Muted);
            row.Children.Add(pic);
            var st =
                new StackPanel { Margin = new Thickness(8, 1, 0, 0), VerticalAlignment = VerticalAlignment.Center };
            st.Children.Add(Label(Data.Str(m, "name"), 12));
            st.Children.Add(Label(Clock(Data.Num(m, "duration")) + "   ·   " + Data.Str(m, "type"), 10, Muted));
            Grid.SetColumn(st, 1);
            row.Children.Add(st);
            var li = new ListBoxItem { Content = row, Tag = m };
            bin.Items.Add(li);
            if (Data.Num(m, "id") == keep)
                bin.SelectedItem = li;
        }
        if (bin.SelectedItem == null && bin.Items.Count > 0)
            bin.SelectedIndex = 0;
    }
    void PositionText()
    {
        Ui<TextBlock>("Time").Text = Timecode(pos);
        if (focusTime != null) focusTime.Text = "Playhead " + Timecode(pos);
        MoveCursor();
    }
    void SchedulePreview()
    {
        seekToken++;
        delayed.Stop();
        if (!busy && !playing && Dur > 0 && !closing && Ui<Grid>("Workspace").Visibility == Visibility.Visible)
            delayed.Start();
    }
    async void Preview()
    {
        if (busy || playing || Dur <= 0 || closing)
            return;
        int token = seekToken;
        try
        {
            var r = await Call("preview", "seconds", pos);
            string path = Data.Str(r, "path");
            try
            {
                if (token == seekToken && !playing && !closing)
                {
                    frame.Source = Bitmap(path);
                    Histogram();
                }
            }
            finally
            {
                File.Delete(path);
            }
        }
        catch (Exception ex)
        {
            if (token == seekToken && !busy)
                Say(ex.Message);
        }
    }
    void Seek(double t)
    {
        StopPlayback();
        pos = Math.Max(0, Math.Min(t, Math.Max(0, Dur - 1 / Fps)));
        PositionText();
        SchedulePreview();
    }
    double chunkStart, chunkEnd;
    string chunkFile;
    Task<J> nextProxy;
    void Clean(Task<J> task)
    {
        if (task == null)
            return;
        task.ContinueWith(t =>
                          {
                              if (t.Status == TaskStatus.RanToCompletion)
                                  Delete(Data.Str(t.Result, "path"));
                              else if (t.IsFaulted)
                              {
                                  var ignored = t.Exception;
                              }
                          });
    }
    static void Delete(string p)
    {
        try
        {
            if (!String.IsNullOrEmpty(p))
                File.Delete(p);
        }
        catch (IOException)
        {
        }
    }
    void StopPlayback()
    {
        playToken++;
        playing = false;
        ticker.Stop();
        player.Stop();
        player.Close();
        player.Visibility = Visibility.Collapsed;
        Ui<Button>("Play").Content = "▶";
        Clean(nextProxy);
        nextProxy = null;
        Delete(chunkFile);
        chunkFile = null;
    }
    void Play()
    {
        if (busy || Dur <= 0)
            return;
        if (playing)
        {
            StopPlayback();
            SchedulePreview();
            return;
        }
        if (pos >= Dur - 1 / Fps)
            pos = 0;
        playing = true;
        delayed.Stop();
        seekToken++;
        Ui<Button>("Play").Content = "Ⅱ";
        NextChunk(++playToken);
    }
    async void NextChunk(int token)
    {
        try
        {
            var task = nextProxy ?? Call("playback", "seconds", pos);
            nextProxy = null;
            Say("Preparing playback");
            var r = await task;
            string file = Data.Str(r, "path");
            if (token != playToken)
            {
                Delete(file);
                return;
            }
            player.Close();
            Delete(chunkFile);
            chunkFile = file;
            chunkStart = Data.Num(r, "start");
            chunkEnd = Data.Num(r, "end");
            player.Source = new Uri(file);
            player.Visibility = Visibility.Visible;
            player.Play();
            ticker.Start();
            Say("Playing sequence");
            if (chunkEnd < Dur - .5 / Fps)
                nextProxy = Call("playback", "seconds", chunkEnd);
        }
        catch (Exception ex)
        {
            if (token == playToken)
            {
                StopPlayback();
                Say(ex.Message);
            }
        }
    }
}
static class Program
{
    [STAThread]
    static void Main()
    {
        var app = new Application();
        var asm = Assembly.GetExecutingAssembly();
        using (var stream = asm.GetManifestResourceStream("Studio.xaml"))
        {
            var view = (Window)XamlReader.Load(stream);
            new Desk(view);
            app.Run(view);
        }
    }
}
}
