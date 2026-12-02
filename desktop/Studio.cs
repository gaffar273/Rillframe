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
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Media.Imaging;
using Avalonia.Platform.Storage;
using Avalonia.Threading;
using J = System.Collections.Generic.Dictionary<string, object>;
using Path = System.IO.Path;

namespace Cutline
{
partial class Desk
{
    readonly Window w;
    readonly string home =
        Environment.GetEnvironmentVariable("CUTLINE_HOME") ??
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData,
                                               Environment.SpecialFolderOption.Create), "Cutline");
    readonly string assets = Path.Combine(AppContext.BaseDirectory, "Sample");
    string session = "", mode = "Assistant", lastCheckout = "", notice = "", draft = "";
    J state = new J(), timeline = new J(), config = new J(), found = new J(), library = new J();
    readonly List<string> activity = new List<string>();
    readonly Dictionary<string, Bitmap> thumbs = new Dictionary<string, Bitmap>();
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
    readonly Image playerView;
    readonly Playback player;
    readonly ScrollViewer scroll;
    static readonly IBrush Accent = BrushOf("#A2E6C8"), Muted = BrushOf("#94A3A7"), Panel = BrushOf("#252B30"),
                          Ink = BrushOf("#E7EDEE");
    static readonly FontFamily Mono = new FontFamily("Consolas, DejaVu Sans Mono, Liberation Mono, monospace");
    static IBrush BrushOf(string color)
    {
        return new SolidColorBrush(Color.Parse(color)).ToImmutable();
    }
    T Ui<T>(string name)
        where T : Control
    {
        return w.FindControl<T>(name);
    }
    static void Tip(Control c, object tip)
    {
        ToolTip.SetTip(c, tip);
    }
    static TextBlock Label(string title, double size = 12, IBrush color = null)
    {
        return new TextBlock { Text = title, FontSize = size, Foreground = color ?? Ink,
                               VerticalAlignment = VerticalAlignment.Center,
                               TextTrimming = TextTrimming.CharacterEllipsis };
    }
    Button ButtonOf(string name, Action go, bool accent = false)
    {
        var b = new Button { Content = name, HorizontalContentAlignment = HorizontalAlignment.Left,
                             HorizontalAlignment = HorizontalAlignment.Stretch };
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
    static string Text(TextBox b)
    {
        return b.Text ?? "";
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
    static string Invariant(double v, string format)
    {
        return v.ToString(format, CultureInfo.InvariantCulture);
    }
    public Desk(Window window)
    {
        w = window;
        lanes = Ui<Canvas>("Tracks");
        bin = Ui<ListBox>("Bin");
        inspector = Ui<StackPanel>("Inspector");
        frame = Ui<Image>("Frame");
        playerView = Ui<Image>("Player");
        player = new Playback(playerView);
        scroll = Ui<ScrollViewer>("TimelineScroll");
        w.Icon = AppIcon();
        var screen = w.Screens.Primary;
        if (screen != null)
        {
            w.Width = Math.Min(1440, screen.WorkingArea.Width / screen.Scaling);
            w.Height = Math.Min(900, screen.WorkingArea.Height / screen.Scaling);
        }
        foreach (string m in new[] { "Assistant", "Edit", "Color", "Effects", "Audio" })
        {
            string key = m;
            var b = ButtonOf(m == "Assistant" ? "Agent" : m, delegate { Switch(key); });
            b.Padding = new Thickness(3, 6, 3, 6);
            b.HorizontalContentAlignment = HorizontalAlignment.Center;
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
        Click("Native", () => { if (IsResolve) ConnectResolve(); else Checkout(); });
        Click("Resolve", () => TransferDialog(IsResolve ? "filmcraft" : "resolve"));
        Click("SampleButton", delegate { Create(true, null); });
        Click("Split", delegate {
            if (IsResolve)
                ResolveOps("Split at " + Timecode(pos), Data.Obj("op", "split", "at", pos));
            else
                Edit(Data.Obj("op", "split", "at", pos), "Split at " + Timecode(pos));
        });
        Click("Marker", async delegate {
            var s = await Ask("Add marker", "Marker name", "Marker");
            if (String.IsNullOrWhiteSpace(s))
                return;
            if (IsResolve)
                ResolveOps("Marker · " + s, Data.Obj("op", "marker", "at", pos, "text", s));
            else
                Edit(Data.Obj("op", "marker", "at", pos, "text", s), "Marker · " + s);
        });
        Click("Undo", delegate {
            if (IsResolve)
            {
                Say("Resolve keeps its own undo history: press Ctrl+Z in Resolve.");
                return;
            }
            int i = (int)Data.Num(state, "head");
            if (i > 0)
                Restore(i - 1);
        });
        Click("Fit", delegate {
            zoom = 1;
            scroll.Offset = new Vector(0, scroll.Offset.Y);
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
        bin.DoubleTapped += delegate
        {
            Append();
        };
        scroll.SizeChanged += delegate
        {
            Draw();
        };
        scroll.ScrollChanged += delegate(object o, ScrollChangedEventArgs e)
        {
            if (e.OffsetDelta.X != 0 || e.ViewportDelta.X != 0 || e.ViewportDelta.Y != 0)
                Draw();
        };
        lanes.PointerPressed += TimelineDown;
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
                pos = Math.Min(Dur, chunkStart + player.Seconds);
                PositionText();
            }
        };
        player.Ended += delegate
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
        player.Failed += delegate(string message)
        {
            StopPlayback();
            Say("Playback unavailable: " + message);
        };
        w.AddHandler(InputElement.KeyDownEvent, delegate(object o, KeyEventArgs e)
        {
            if (!Ui<Grid>("Workspace").IsVisible)
                return;
            var focused = w.FocusManager == null ? null : w.FocusManager.GetFocusedElement();
            if (e.Key == Key.S && e.KeyModifiers == KeyModifiers.Control)
            {
                e.Handled = true;
                SaveProject();
            }
            else if (e.Key == Key.Enter && e.KeyModifiers == KeyModifiers.Control)
            {
                e.Handled = true;
                RunAgent();
            }
            else if (e.Key == Key.Space && !(focused is TextBox))
            {
                e.Handled = true;
                Play();
            }
        }, RoutingStrategies.Tunnel);
        w.Closing += delegate(object o, WindowClosingEventArgs e)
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
        w.Closed += delegate
        {
            player.Dispose();
        };
        w.Opened += async delegate
        {
            await Boot();
        };
        StartLink();
        Snapshots();
    }
    // Development aid for checking the interface without a screenshot tool: with
    // RILLFRAME_SNAPSHOT=<folder>, creating <folder>/request saves each open window as a PNG.
    void Snapshots()
    {
        var folder = Environment.GetEnvironmentVariable("RILLFRAME_SNAPSHOT");
        if (String.IsNullOrEmpty(folder))
            return;
        var timer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(300) };
        timer.Tick += delegate
        {
            var life = Application.Current.ApplicationLifetime as
                Avalonia.Controls.ApplicationLifetimes.IClassicDesktopStyleApplicationLifetime;
            // <folder>/do holds lines such as "click Import" or "text MediaFilter dunes", naming a
            // control or a button's caption, for driving the interface without a pointer.
            var commands = Path.Combine(folder, "do");
            if (File.Exists(commands))
            {
                var lines = File.ReadAllLines(commands);
                File.Delete(commands);
                foreach (var line in lines.Where(l => l.Trim().Length > 0))
                try
                {
                    var parts = line.Trim().Split(' ', 3);
                    var controls = (life == null ? new List<Window> { w } : life.Windows.ToList())
                                       .SelectMany(x => Avalonia.VisualTree.VisualExtensions.GetVisualDescendants(x))
                                       .OfType<Control>().ToList();
                    if (parts[0] == "click" && parts.Length > 1)
                    {
                        var name = line.Trim().Substring(6);
                        var b = controls.OfType<Button>().FirstOrDefault(x => x.Name == name || Convert.ToString(x.Content) == name);
                        if (b != null)
                            b.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
                    }
                    else if (parts[0] == "text" && parts.Length > 1)
                    {
                        var box = controls.OfType<TextBox>().FirstOrDefault(x => x.Name == parts[1]);
                        if (box != null)
                            box.Text = parts.Length > 2 ? parts[2] : "";
                    }
                    else if (parts[0] == "pick" && parts.Length > 1)
                        scriptedPicks.Enqueue(line.Trim().Substring(5)); // answers the next file or folder picker
                    else if (parts[0] == "check" && parts.Length > 2)
                    {
                        var toggle = controls.OfType<ToggleButton>().FirstOrDefault(x => x.Name == parts[1]);
                        if (toggle != null)
                            toggle.IsChecked = parts[2] == "true";
                    }
                    else if (parts[0] == "select" && parts.Length > 2)
                    {
                        var combo = controls.OfType<ComboBox>().FirstOrDefault(x => x.Name == parts[1]);
                        var item = combo == null ? null : combo.Items.Cast<object>().FirstOrDefault(x => Convert.ToString(x).StartsWith(parts[2]));
                        if (item != null)
                            combo.SelectedItem = item;
                    }
                    else if (parts[0] == "clip" && parts.Length > 1)
                    {
                        selected = long.Parse(parts[1], CultureInfo.InvariantCulture);
                        selectedRid = Selected == null ? "" : Data.Str(Selected, "rid");
                        BuildInspector();
                        Draw();
                    }
                    else if (parts[0] == "config" && parts.Length > 2)
                    {
                        // A model connection without the dialog: "config base http://…", "config vision true".
                        bool flag;
                        config[parts[1]] = Boolean.TryParse(parts[2], out flag) ? (object)flag : parts[2];
                        Enable();
                    }
                    else if (parts[0] == "seek" && parts.Length > 1)
                        Seek(double.Parse(parts[1], CultureInfo.InvariantCulture));
                    else if (parts[0] == "bin" && parts.Length > 1)
                        bin.SelectedItem = bin.Items.Cast<ListBoxItem>().FirstOrDefault(x => Data.Str((J)x.Tag, "name") == line.Trim().Substring(4));
                    else if (parts[0] == "edit" && parts.Length > 1)
                        Edit(Data.ParseMap(line.Trim().Substring(5)), "Scripted edit"); // a timeline action as JSON
                }
                catch (Exception ex)
                {
                    // A bad scripted line must not stop the automation timer.
                    Say("Automation line failed: " + ex.Message);
                }
            }
            var request = Path.Combine(folder, "request");
            if (!File.Exists(request))
                return;
            File.Delete(request);
            int n = 0;
            foreach (var win in life == null ? new List<Window> { w } : life.Windows.ToList())
            {
                var size = new PixelSize(Math.Max(1, (int)win.Bounds.Width), Math.Max(1, (int)win.Bounds.Height));
                using (var shot = new RenderTargetBitmap(size, new Vector(96, 96)))
                {
                    shot.Render(win);
                    shot.Save(Path.Combine(folder, "window" + (n++) + ".png"));
                }
            }
            File.WriteAllText(Path.Combine(folder, "done"), n.ToString());
        };
        timer.Start();
    }
    /// The Rillframe mark, drawn once for the window and taskbar icon.
    static WindowIcon AppIcon()
    {
        var mark = new RenderTargetBitmap(new PixelSize(64, 64), new Vector(96, 96));
        using (var ctx = mark.CreateDrawingContext())
        {
            ctx.DrawGeometry(BrushOf("#A2E6C8"), null,
                             Geometry.Parse("M14,0 H50 A14,14 0 0 1 64,14 V50 A14,14 0 0 1 50,64 H14 A14,14 0 0 1 0,50 V14 A14,14 0 0 1 14,0 Z"));
            ctx.DrawGeometry(BrushOf("#142C24"), null, Geometry.Parse("M20,16 H32 L24,48 H12 Z M40,16 H52 L44,48 H32 Z"));
        }
        return new WindowIcon(mark);
    }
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
                var old = Data.ParseMap(File.ReadAllText(PrefFile)) ?? new J();
                session = Data.Str(old, "session");
                recentPaths.AddRange(Data.Rows(old, "recent").Select(Convert.ToString));
                foreach (var kv in Data.Map(Data.Get(old, "config")))
                    config[kv.Key] = kv.Value;
            }
            ShowProjects();
            // Projects open and list without either editor; each editor is needed only for its own projects.
            bool filmcraft = Flag(EditorInfo("filmcraft"), "installed"), resolve = Flag(EditorInfo("resolve"), "installed");
            if (filmcraft)
                library = await Engine.Call(Data.Obj("cmd", "catalog"), null);
            Say(filmcraft || resolve ? ""
                : "Neither FilmCraft nor DaVinci Resolve was found. Your projects are listed below; install an editor to work on them.");
        });
    }
    void Save()
    {
        Directory.CreateDirectory(home);
        var safe = new J(config);
        safe.Remove("key");
        var tmp = PrefFile + "." + Guid.NewGuid().ToString("N");
        File.WriteAllText(tmp, Data.Serialize(Data.Obj("session", session, "config", safe, "recent", recentPaths.ToArray())));
        File.Move(tmp, PrefFile, true);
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
        Tip(Ui<TextBlock>("Status"), String.IsNullOrEmpty(s) ? null : s);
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
                await Alert(message);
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
        bool rs = IsResolve, on = Connected;
        Ui<Button>("Native").Content = rs ? (on ? "●  Resolve connected" : "Connect Resolve ↗") : live == null ? "FilmCraft ↗" : "●  FilmCraft live";
        Tip(Ui<Button>("Native"), rs ? (on ? "Bring DaVinci Resolve forward" : "Start or connect to DaVinci Resolve")
                                  : live == null ? "Open a visible FilmCraft window for live editing"
                                                 : "Bring the linked FilmCraft window forward");
        Ui<Button>("Resolve").Content = rs ? "Transfer to FilmCraft…" : "Transfer to Resolve…";
        Tip(Ui<Button>("Resolve"), "Copy this timeline to the other editor. Nothing is transferred unless you ask.");
        foreach (var key in new[] { "ProjectMenu", "Settings", "Native", "SaveProjectButton" })
            Ui<Button>(key).IsEnabled = !busy;
        foreach (var key in new[] { "Import", "Append", "Split", "Marker", "Undo", "Resolve", "SampleButton" })
            Ui<Button>(key).IsEnabled = !busy && on;
        // A disconnected Resolve project can still be exported by hand, with Rillframe's steps.
        Ui<Button>("Deliver").IsEnabled = !busy && (on || rs);
        Ui<Button>("SampleButton").IsVisible = !rs;
        Ui<Grid>("Launcher").IsEnabled = !busy;
        Ui<Button>("Play").IsEnabled = !busy && Dur > 0 && on;
        Ui<TextBlock>("Connection").Text = (rs ? (on ? "●  " + ResolveLabel() : "○  Resolve not connected") : on ? "●  FilmCraft" : "○  FilmCraft not found")
                                           + "      " + (Data.Str(config, "mode") == "api" ? "●  API model" : "●  Local model");
    }
    void Apply(J data)
    {
        state = data;
        timeline = Data.Map(Data.Get(data, "timeline"));
        sample = Rows(data, "history").Any(r => Data.Str(r, "label") == "Assembled sample sequence");
        Ui<Button>("ProjectMenu").Content = Data.Str(data, "name") + "  ▾";
        w.Title = Data.Str(data, "name") + " | Rillframe";
        if (IsResolve)
        {
            // Resolve renumbers nothing but Rillframe's row numbers shift, so follow the clip itself.
            var same = Rows(timeline, "clips").FirstOrDefault(x => Data.Str(x, "rid") == selectedRid);
            selected = same == null ? -1 : (long)Data.Num(same, "id");
        }
        if (Selected == null)
        {
            var c = Rows(timeline, "clips").FirstOrDefault(x => Data.Str(x, "track").StartsWith("V"));
            if (c != null)
                selected = (long)Data.Num(c, "id");
        }
        selectedRid = Selected == null ? "" : Data.Str(Selected, "rid");
        pos = Math.Max(0, Math.Min(pos, Math.Max(0, Dur - 1 / Fps)));
        Ui<StackPanel>("Empty").IsVisible = Dur <= 0;
        if (Dur <= 0)
            frame.Source = null;
        var settings = Data.Map(Data.Get(timeline, "settings"));
        Ui<TextBlock>("Format").Text = Data.Num(settings, "width") <= 0 ? (IsResolve ? "No timeline yet" : "")
            : String.Format(CultureInfo.InvariantCulture, "{0} × {1}    /    {2:0.###} fps",
                            Data.Str(settings, "width"), Data.Str(settings, "height"), Fps);
        Ui<TextBlock>("EmptyHint").Text = !Connected ? "Connect the project's editor to see its timeline."
            : IsResolve ? "Import footage, then append a clip to start a timeline in Resolve."
                        : "Import footage or open the sample edit.";
        Ui<TextBlock>("Duration").Text = Timecode(Dur);
        PositionText();
        FillBin();
        Switch(mode);
        Draw();
        Enable();
    }
    async Task NewSession(bool demo, string name, string existing, J choice = null)
    {
        string dir = Path.Combine(
            home, "Sessions",
            (demo ? "Sintel"
                  : new string(name.Where(ch => !Path.GetInvalidFileNameChars().Contains(ch) && ch != '\\' && ch != ':')
                                   .Take(48).ToArray())) +
                " - " + Guid.NewGuid().ToString("N").Substring(0, 8));
        var q = Data.Obj("cmd", demo ? "sample" : "create", "session", dir, "name", name ?? "Sintel");
        if (existing != null)
            q["existing"] = existing;
        if (choice != null)
        {
            q["editor"] = Data.Str(choice, "editor");
            q["adopt"] = Data.Get(choice, "adopt");
        }
        var data = await Engine.Call(q, null);
        EnterProject(dir, data);
        if (demo)
            Seek(.5);
    }
    async void Create(bool demo, string existing)
    {
        J choice = demo || existing != null ? null : await AskProject();
        string name = demo ? "Sintel" : existing == null ? Data.Str(choice, "name") : Path.GetFileNameWithoutExtension(existing);
        if (String.IsNullOrWhiteSpace(name))
            return;
        await Work("Creating project", async delegate {
            await NewSession(demo, name, existing, choice);
            Say(!IsResolve ? "Project ready" : Connected ? "Project ready in " + ResolveLabel() : Data.Str(Connection, "guidance"));
        });
    }
    static List<FilePickerFileType> Types(params string[] spec)
    {
        // spec alternates a label and its ;-separated patterns. Linux pickers match case-sensitively.
        var types = new List<FilePickerFileType>();
        for (int i = 0; i + 1 < spec.Length; i += 2)
        {
            var patterns = spec[i + 1].Split(';').Where(p => p.Length > 0).ToList();
            patterns.AddRange(patterns.Select(p => p.ToUpperInvariant()).Where(p => !patterns.Contains(p)).ToList());
            types.Add(new FilePickerFileType(spec[i]) { Patterns = patterns });
        }
        return types;
    }
    async Task<string[]> PickFiles(TopLevel owner, string title, bool many, string start, params string[] types)
    {
        if (scriptedPicks.Count > 0)
            return scriptedPicks.Dequeue().Split('|');
        var options = new FilePickerOpenOptions { Title = title, AllowMultiple = many, FileTypeFilter = Types(types) };
        if (!String.IsNullOrEmpty(start) && Directory.Exists(start))
            options.SuggestedStartLocation = await owner.StorageProvider.TryGetFolderFromPathAsync(start);
        var files = await owner.StorageProvider.OpenFilePickerAsync(options);
        return files.Select(f => f.TryGetLocalPath()).Where(p => p != null).ToArray();
    }
    async Task<string> OpenFile(string label, string patterns, string initial = null, TopLevel owner = null)
    {
        string start = String.IsNullOrEmpty(initial) ? null : Path.GetDirectoryName(initial);
        var files = await PickFiles(owner ?? w, label, false, start, label, patterns, "All files", "*");
        return files.FirstOrDefault();
    }
    void Sessions()
    {
        var menu = new MenuFlyout();
        Item(menu, "Project home", ProjectHome);
        Item(menu, "New project…", () => Create(false, null));
        Item(menu, "Open project…", BrowseProject);
        Item(menu, "Save project   Ctrl+S", SaveProject);
        Item(menu, "Save project as…", SaveProjectAs);
        menu.Items.Add(new Separator());
        if (IsResolve)
        {
            Item(menu, Connected ? "Refresh from Resolve" : "Connect to Resolve", () => { if (Connected) RefreshResolve(); else ConnectResolve(); });
            Item(menu, "Transfer this timeline to FilmCraft…", () => TransferDialog("filmcraft"));
            OpenMenu(menu, "ProjectMenu");
            return;
        }
        Item(menu, "Transfer this timeline to DaVinci Resolve…", () => TransferDialog("resolve"));
        Item(menu, "Read manual FilmCraft edits…", async delegate {
            string p = await OpenFile("FilmCraft project", "*.fcproj", lastCheckout);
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
    static void Item(MenuFlyout m, string label, Action act)
    {
        var i = new MenuItem { Header = label };
        i.Click += delegate
        {
            act();
        };
        m.Items.Add(i);
    }
    void OpenMenu(MenuFlyout m, string anchor)
    {
        m.Placement = PlacementMode.BottomEdgeAlignedLeft;
        m.ShowAt(Ui<Button>(anchor));
    }
    async void Import()
    {
        var files = await PickFiles(w, "Import media", true, null, "Video, audio and images",
                                    "*.mp4;*.mov;*.mkv;*.avi;*.mxf;*.m4v;*.webm;*.wav;*.mp3;*.aac;*.flac;*.png;*.jpg;*.jpeg",
                                    "All files", "*");
        if (files.Length == 0)
            return;
        await Work("Importing media", async delegate {
            var data = await Call("add", "paths", files);
            Apply(data);
            await LoadThumbnails(Rows(timeline, "media")
                .Where(m => files.Any(p => Path.GetFileName(p) == Data.Str(m, "name"))));
            int skipped = (int)Data.Num(Data.Map(Data.Get(data, "imported")), "skipped");
            Say(skipped > 0 ? "Media imported. Resolve could not read " + skipped + " of the files." : "Media imported");
        });
    }
    async Task LoadThumbnails(IEnumerable<J> sources)
    {
        // Thumbnails are FilmCraft renders; a Resolve project never asks FilmCraft for anything.
        foreach (var source in IsResolve || !Connected ? Enumerable.Empty<J>() : sources)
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
    async void Checkout()
    {
        if (live != null)
        {
            try
            {
                var process = Process.GetProcessById((int)Data.Num(live, "pid"));
                if (!process.HasExited)
                {
                    if (!Platform.Raise(process))
                        Say("FilmCraft live is open. Switch to its window to see edits.");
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
        if (!File.Exists(cli)) cli = await OpenFile("whisper.cpp runtime", Platform.Windows ? "*.exe" : "*", cli);
        if (String.IsNullOrEmpty(cli)) return;
        if (!File.Exists(model)) model = await OpenFile("whisper.cpp speech model", "*.bin", model);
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
        string phrase = await Ask("Find spoken phrase", "Search source transcripts and adjacent subtitle files", "");
        if (String.IsNullOrWhiteSpace(phrase)) return;
        await Work("Searching source dialogue", async delegate {
            var r = await Call("find_dialogue","phrase",phrase,"subtitles",true);
            var panel = Stack();
            var dlg = Dialog("Source dialogue matches",600,440,panel);
            J pick = null;
            foreach (var match in Rows(r,"matches")) {
                var source = Rows(timeline,"media").First(m => Data.Num(m,"id")==Data.Num(match,"item"));
                Hint(panel,Data.Str(match,"dialogue"));
                var choice = ButtonOf("Append " + Data.Str(source,"name") + " (" + Data.Num(match,"start").ToString("0.###") + " s to " + Data.Num(match,"end").ToString("0.###") + " s)",delegate { pick=match; dlg.Close(true); });
                choice.IsEnabled=Data.Get(state,"task")==null;
                panel.Children.Add(choice);
            }
            if (!Rows(r,"matches").Any()) Hint(panel,"No matching cue. Use a FilmCraft source transcript or a UTF-8 .vtt or .srt beside the video with the same filename stem.");
            if (await dlg.ShowDialog<bool>(w) && pick!=null) {
                double start=Data.Num(pick,"start");
                Apply(await Call("edit","action",Data.Obj("op","place","item",Data.Num(pick,"item"),"at",Dur,"source",start,"duration",Data.Num(pick,"end")-start),"label","Append dialogue excerpt"));
            }
        });
    }
    async void LayerAudio()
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
        panel.Children.Add(ButtonOf("Place audio",()=>dlg.Close(true)));
        if (!await dlg.ShowDialog<bool>(w)) return;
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
        if (IsResolve)
        {
            var place = Data.Obj("op", "place", "media", Data.Str(m, "rid"), "at", Dur);
            if (Data.Str(timeline, "name").Length == 0)
                ResolveOps("Append " + Data.Str(m, "name"), Data.Obj("op", "new_timeline", "name", Data.Str(state, "name")), place);
            else
                ResolveOps("Append " + Data.Str(m, "name"), place);
            return;
        }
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
    static Bitmap Bitmap(string path)
    {
        // Decodes fully, so the file can be deleted straight after.
        using (var stream = File.OpenRead(path))
            return new Bitmap(stream);
    }
    Bitmap Thumb(J m)
    {
        string id = Data.Str(m, "id");
        Bitmap image;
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
        var query = Text(Ui<TextBox>("MediaFilter"));
        var prev = bin.SelectedItem as ListBoxItem;
        long keep = prev == null ? -1 : (long)Data.Num((J)prev.Tag, "id");
        bin.Items.Clear();
        var all = Rows(timeline, "media").ToList();
        Ui<TextBlock>("MediaCount").Text = all.Count + " source" + (all.Count == 1 ? "" : "s");
        foreach (var m in all.Where(m => Data.Str(m, "name").IndexOf(query, StringComparison.OrdinalIgnoreCase) >= 0))
        {
            var row = new Grid();
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(65) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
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
        if (bin.SelectedItem == null && bin.ItemCount > 0)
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
        if (!busy && !playing && Dur > 0 && !closing && Ui<Grid>("Workspace").IsVisible)
            delayed.Start();
    }
    async void Preview()
    {
        if (busy || playing || Dur <= 0 || closing || !Connected)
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
        catch (UnauthorizedAccessException)
        {
        }
    }
    void StopPlayback()
    {
        playToken++;
        playing = false;
        ticker.Stop();
        player.Close();
        playerView.IsVisible = false;
        playerView.Source = null;
        frame.IsVisible = true;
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
        if (IsResolve)
        {
            // Rillframe shows review stills from Resolve; moving pictures play in Resolve's viewer.
            Say("Playback runs in Resolve's viewer: press Space there.");
            ResolvePage("edit");
            return;
        }
        if (playing)
        {
            StopPlayback();
            SchedulePreview();
            return;
        }
        if (!player.Available)
        {
            Say(player.Problem);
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
            player.Open(file);
            playerView.IsVisible = true;
            frame.IsVisible = false;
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
}
