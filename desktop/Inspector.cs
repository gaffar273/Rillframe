using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Threading.Tasks;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Threading;
using J = System.Collections.Generic.Dictionary<string, object>;
using Path = System.IO.Path;
namespace Cutline
{
partial class Desk
{
    TextBlock logView, focusTime;
    string effectSearch = "", activeEffect = "", activeParam = "";
    static StackPanel Stack()
    {
        return new StackPanel();
    }
    static void Section(Panel panel, string text)
    {
        var l = Label(text, 12, Ink);
        l.FontWeight = FontWeight.SemiBold;
        l.Margin = new Thickness(0, 11, 0, 6);
        panel.Children.Add(l);
    }
    static void Hint(Panel panel, string text)
    {
        var l = Label(text, 11, Muted);
        l.TextWrapping = TextWrapping.Wrap;
        l.Margin = new Thickness(0, 5, 0, 5);
        panel.Children.Add(l);
    }
    static ComboBox Choice(IEnumerable<string> names, string selected = null)
    {
        var b = new ComboBox { MinHeight = 29, Margin = new Thickness(0, 3, 0, 4),
                               HorizontalAlignment = HorizontalAlignment.Stretch,
                               HorizontalContentAlignment = HorizontalAlignment.Stretch };
        foreach (var n in names)
            b.Items.Add(n);
        if (selected != null)
            b.SelectedItem = selected;
        if (b.SelectedIndex < 0 && b.Items.Count > 0)
            b.SelectedIndex = 0;
        return b;
    }
    static string ChoiceText(ComboBox b)
    {
        return Convert.ToString(b.SelectedItem);
    }
    static TextBox Field(Panel p, string title, string initial, string name = null)
    {
        Section(p, title);
        // A control can only be named before it joins a window.
        var box = new TextBox { Text = initial ?? "", Name = name };
        p.Children.Add(box);
        return box;
    }
    static double Numeric(TextBox b)
    {
        double v;
        if (!double.TryParse(Text(b), NumberStyles.Float, CultureInfo.InvariantCulture, out v) || Double.IsInfinity(v) ||
            Double.IsNaN(v))
            throw new FormatException("Enter a numeric value using a decimal point.");
        return v;
    }
    static J Applied(J c, string id)
    {
        return Rows(c, "effects").FirstOrDefault(e => Data.Str(e, "effect") == id);
    }
    static string Param(J e, string id)
    {
        return e == null ? "" : Data.Str(Data.Map(Data.Get(Data.Map(Data.Get(e, "params")), id)), "value");
    }
    static double Val(J e, string key, double fallback)
    {
        string t = Param(e, key);
        int a = t.IndexOf('(');
        double n;
        return a >= 0 && double.TryParse(t.Substring(a + 1).TrimEnd(')'), NumberStyles.Float,
                                         CultureInfo.InvariantCulture, out n)
                   ? n
                   : fallback;
    }
    static Slider Fader(Panel p, string name, double lo, double hi, double val, string unit = "")
    {
        var row = new DockPanel { Margin = new Thickness(0, 4, 0, 0) };
        var read = Label("", 11, Accent);
        read.FontFamily = Mono;
        DockPanel.SetDock(read, Dock.Right);
        row.Children.Add(read);
        row.Children.Add(Label(name, 12));
        p.Children.Add(row);
        var slider = new Slider { Minimum = lo, Maximum = hi, Value = Math.Max(lo, Math.Min(hi, val)),
                                  Margin = new Thickness(0, 1, 0, 3), SmallChange = (hi - lo) / 100.0 };
        Action tick = () => read.Text = slider.Value.ToString("0.##", CultureInfo.InvariantCulture) + unit;
        slider.PropertyChanged += (o, e) => {
            if (e.Property == RangeBase.ValueProperty)
                tick();
        };
        tick();
        p.Children.Add(slider);
        return slider;
    }
    void BuildInspector()
    {
        if (inspector == null)
            return;
        scope = null;
        logView = null;
        focusTime = null;
        inspector.Children.Clear();
        if (IsResolve)
        {
            ResolveInspector();
            return;
        }
        if (!Connected)
        {
            Ui<TextBlock>("InspectorTitle").Text = "FilmCraft is missing";
            Ui<TextBlock>("Selection").Text = Data.Str(state, "name");
            Hint(inspector, Data.Str(Connection, "guidance"));
            return;
        }
        Ui<TextBlock>("InspectorTitle").Text = mode == "Edit"      ? "Clip inspector"
                                               : mode == "Color"   ? "Color grading"
                                               : mode == "Effects" ? "Effects rack"
                                               : mode == "Audio"   ? "Audio mixer"
                                                                   : "Editing agent";
        var c = Selected;
        Ui<TextBlock>("Selection").Text =
            mode == "Assistant"
                ? (Data.Str(config, "mode") == "api" ? Data.Str(config, "model")
                                                     : Path.GetFileNameWithoutExtension(Data.Str(config, "gguf")))
            : c == null ? "No clip selected"
                        : Data.Str(c, "track") + "   /   " + Data.Str(c, "name");
        if (mode == "Assistant")
        {
            Assistant();
            return;
        }
        if (c == null)
        {
            Hint(inspector, "Select a timeline clip to edit its properties.");
            return;
        }
        if (mode == "Color")
        {
            ColorPanel(c);
            return;
        }
        if (mode == "Effects")
        {
            Effects(c);
            return;
        }
        if (mode == "Audio")
        {
            AudioPanel(c);
            return;
        }
        EditPanel(c);
    }
    void EditPanel(J c)
    {
        Section(inspector, "Clip timing");
        Hint(inspector, "Timeline   " + Timecode(Data.Num(c, "start")) + " to " + Timecode(Data.Num(c, "end")));
        Hint(inspector, "Source in   " + Timecode(Data.Num(c, "sourceIn")));
        var speed = Fader(inspector, "Playback rate", 5, 400, Data.Num(c, "speed") * 100, "%");
        inspector.Children.Add(ButtonOf("Apply speed", () => Edit(Data.Obj("op", "speed", "clip", selected, "percent",
                                                                           Math.Round(speed.Value, 1), "ripple", true),
                                                                  "Change playback rate")));
        Section(inspector, "Trim edge");
        var edges = Choice(new[] { "Out", "In" });
        inspector.Children.Add(edges);
        var delta = Field(inspector, "Frame delta", "-1");
        inspector.Children.Add(ButtonOf("Ripple trim", delegate {
            int n;
            if (!Int32.TryParse(Text(delta), out n) || n == 0)
            {
                Say("Enter a nonzero frame delta.");
                return;
            }
            Edit(Data.Obj("op", "trim", "clip", selected, "edge", ChoiceText(edges).ToLowerInvariant(), "frames", n,
                          "ripple", true),
                 "Ripple trim");
        }));
        Section(inspector, "Transitions");
        var kind = Data.Str(c, "track").StartsWith("V") ? "VideoTransition" : "AudioTransition";
        var defs = Rows(library, "effects").Where(e => Data.Str(e, "kind") == kind).ToList();
        var pick = Choice(defs.Select(d => Data.Str(d, "name")),
                          kind == "VideoTransition" ? "Cross Dissolve" : "Constant Power");
        inspector.Children.Add(pick);
        var frames = Field(inspector, "Transition length (frames)", "12");
        inspector.Children.Add(ButtonOf("Apply to clip edge", delegate {
            uint n;
            if (!UInt32.TryParse(Text(frames), out n) || n == 0)
            {
                Say("Enter a positive transition length.");
                return;
            }
            Edit(Data.Obj("op", "transition", "clip", selected, "edge", ChoiceText(edges).ToLowerInvariant(), "frames",
                          n, "effect", ChoiceText(pick)),
                 "Apply " + ChoiceText(pick));
        }));
        inspector.Children.Add(
            ButtonOf("Ripple delete clip",
                     () => Edit(Data.Obj("op", "remove", "clip", selected, "ripple", true), "Ripple delete clip")));
    }
    void ColorPanel(J c)
    {
        if (!Data.Str(c, "track").StartsWith("V"))
        {
            Hint(inspector, "Select a video clip to grade it.");
            return;
        }
        var lum = Applied(c, "lumetri");
        Wheels(c, lum);
        var tabs = new UniformGrid { Rows = 1, Margin = new Thickness(0, 9, 0, 2) };
        foreach (string tab in new[] { "Primary", "Curves", "Looks" })
        {
            string key = tab;
            var b = ButtonOf(tab, delegate {
                colorTab = key;
                BuildInspector();
            });
            b.Padding = new Thickness(4);
            b.Foreground = colorTab == key ? Accent : Muted;
            tabs.Children.Add(b);
        }
        inspector.Children.Add(tabs);
        if (colorTab == "Curves")
        {
            Curves(c, lum);
            return;
        }
        if (colorTab == "Primary")
        {
            Section(inspector, "RGB histogram");
            scope = new Canvas { Height = 46, Background = BrushOf("#131719"), ClipToBounds = true };
            inspector.Children.Add(scope);
            scope.SizeChanged += delegate
            {
                Histogram();
            };
            Histogram();
            var references = Rows(timeline,"clips").Where(r => Data.Str(r,"track").StartsWith("V") && Data.Num(r,"id") != Data.Num(c,"id")).ToList();
            if (references.Count > 0) {
                Section(inspector,"Match shot color");
                var chooser = Choice(references.Select(r => Timecode(Data.Num(r,"start")) + "   " + Data.Str(r,"name")));
                inspector.Children.Add(chooser);
                inspector.Children.Add(ButtonOf("Match to reference midpoint", delegate {
                    var reference = references[chooser.SelectedIndex];
                    double at = pos >= Data.Num(c,"start") && pos < Data.Num(c,"end") ? pos : (Data.Num(c,"start")+Data.Num(c,"end"))/2;
                    Edit(Data.Obj("op","match_color","clip",selected,"at",at,"reference",(Data.Num(reference,"start")+Data.Num(reference,"end"))/2),"Match shot color");
                }));
            }
            Section(inspector, "Primary correction");
            var faders = new Dictionary<string, Slider>();
            foreach (string spec in new[] { "Exposure|exposure|-5|5|0", "Contrast|contrast|-100|100|0",
                                            "Temperature|temperature|-100|100|0", "Tint|tint|-100|100|0",
                                            "Saturation|saturation|0|200|100", "Highlights|highlights|-100|100|0",
                                            "Shadows|shadows|-100|100|0", "Whites|whites|-100|100|0",
                                            "Blacks|blacks|-100|100|0" })
            {
                var a = spec.Split('|');
                faders[a[1]] =
                    Fader(inspector, a[0], double.Parse(a[2]), double.Parse(a[3]), Val(lum, a[1], double.Parse(a[4])));
            }
            inspector.Children.Add(ButtonOf("Apply correction", delegate {
                var values = new J();
                foreach (var kv in faders)
                    values[kv.Key] = Math.Round(kv.Value.Value, 2);
                Edit(Data.Obj("op", "grade", "clip", selected, "controls", values), "Primary color correction");
            }, true));
            foreach (var fader in faders.Values)
            {
                fader.PropertyChanged += (o, e) =>
                {
                    if (e.Property != RangeBase.ValueProperty)
                        return;
                    var values = new J();
                    foreach (var kv in faders)
                        values[kv.Key] = Math.Round(kv.Value.Value, 2);
                    Audition(Data.Obj("op", "grade", "clip", selected, "controls", values));
                };
            }
            return;
        }
        Section(inspector, "Creative look");
        var looks = Choice(Rows(library, "looks").Select(l => Data.Str(l, "name")));
        inspector.Children.Add(looks);
        inspector.Children.Add(
            ButtonOf("Apply look", () => Edit(Data.Obj("op", "look", "clip", selected, "preset", ChoiceText(looks)),
                                              ChoiceText(looks))));
        inspector.Children.Add(ButtonOf("Import .cube LUT…", async delegate {
            string p = await OpenFile("3D lookup table", "*.cube");
            if (p != null)
                await Work("Applying LUT", async delegate {
                    Apply(await Call("lut", "clip", selected, "path", p));
                    Say("Applied " + Path.GetFileName(p));
                });
        }));
    }
    void AudioPanel(J c)
    {
        var a = Data.Str(c, "track").StartsWith("A")
                    ? c
                    : Rows(timeline, "clips")
                          .FirstOrDefault(r => Data.Str(r, "track").StartsWith("A") && Data.Get(c, "link") != null &&
                                               Data.Str(r, "link") == Data.Str(c, "link"));
        Section(inspector,"Track mixer");
        inspector.Children.Add(ButtonOf("Measure mix at playhead",async delegate {
            await Work("Measuring rendered mix",async delegate {
                var meter=await Call("measure_mix","at",pos,"duration",3);
                string peak=Data.Get(meter,"peakDbfs")==null ? "silence" : Data.Num(meter,"peakDbfs").ToString("0.0")+" dBFS";
                string rms=Data.Get(meter,"rmsDbfs")==null ? "silence" : Data.Num(meter,"rmsDbfs").ToString("0.0")+" dBFS";
                Say(Timecode(Data.Num(meter,"start"))+" – "+Timecode(Data.Num(meter,"end"))+"   Peak "+peak+"   RMS "+rms+"   Full-scale samples "+Data.Str(meter,"fullScaleSamples"));
            });
        }));
        foreach (var strip in Rows(timeline,"audioMixer").Where(r => Data.Str(r,"track").StartsWith("A") || Data.Str(r,"track")=="Mix")) {
            string track = Data.Str(strip,"track");
            var level = Fader(inspector,track,-96,12,Data.Num(strip,"db")," dB");
            var apply = ButtonOf("Set " + track + " level",() => Edit(Data.Obj("op","track_level","track",track,"db",Math.Round(level.Value,2)),"Set " + track + " level"));
            apply.IsEnabled = !Convert.ToBoolean(Data.Get(strip,"automated"));
            inspector.Children.Add(apply);
        }
        if (a == null)
        {
            Hint(inspector, "Select an audio clip on the timeline.");
            return;
        }
        long id = (long)Data.Num(a, "id");
        Section(inspector, Data.Str(a, "track") + "  ·  Clip gain");
        var gain = Fader(inspector, "Level", -60, 24, Data.Num(a, "gainDb"), " dB");
        inspector.Children.Add(ButtonOf(
            "Apply gain",
            () => Edit(Data.Obj("op", "gain", "clip", id, "db", Math.Round(gain.Value, 2)), "Adjust audio gain"),
            true));
        Effects(a);
    }
    void Effects(J c)
    {
        string track = Data.Str(c, "track");
        long clip = (long)Data.Num(c, "id");
        bool video = track.StartsWith("V");
        Section(inspector, "Effect stack");
        var applied = Rows(c, "effects").ToArray();
        var defs = Rows(library, "effects").Where(x => Data.Str(x, "kind") == (video ? "Video" : "Audio")).ToArray();
        for (int i = 0; i < applied.Length; i++)
        {
            int index = i;
            string id = Data.Str(applied[i], "effect");
            var def = defs.FirstOrDefault(d => Data.Str(d, "id") == id);
            var row = new DockPanel();
            if (index >= (video ? 3 : 3))
            {
                var rm = ButtonOf(
                    "×", () => Edit(Data.Obj("op", "remove_effect", "clip", clip, "index", index), "Remove " + id));
                DockPanel.SetDock(rm, Dock.Right);
                row.Children.Add(rm);
            }
            var entry = ButtonOf(def == null ? id : Data.Str(def, "name"), delegate {
                activeEffect = id;
                effectSearch = "";
                BuildInspector();
            });
            entry.Background = BrushOf("#262E31");
            row.Children.Add(entry);
            inspector.Children.Add(row);
        }
        Section(inspector, "Effect library");
        var search =
            new TextBox { Text = effectSearch, Watermark = "Search effects", Margin = new Thickness(0, 0, 0, 3) };
        inspector.Children.Add(search);
        var choices = Choice(new string[0]);
        inspector.Children.Add(choices);
        var editor = new StackPanel();
        inspector.Children.Add(editor);
        Action populate = delegate
        {
            var available =
                defs.Where(d => Data.Str(d, "name").IndexOf(Text(search), StringComparison.OrdinalIgnoreCase) >= 0)
                    .ToArray();
            choices.Items.Clear();
            foreach (var e in available)
                choices.Items.Add(Data.Str(e, "name"));
            var cur = available.FirstOrDefault(d => Data.Str(d, "id") == activeEffect);
            choices.SelectedItem = cur == null ? null : Data.Str(cur, "name");
            if (choices.SelectedIndex < 0 && choices.Items.Count > 0)
                choices.SelectedIndex = 0;
        };
        choices.SelectionChanged += delegate
        {
            editor.Children.Clear();
            var def = defs.FirstOrDefault(d => Data.Str(d, "name") == ChoiceText(choices));
            if (def == null)
                return;
            string id = Data.Str(def, "id");
            activeEffect = id;
            if (Applied(c, id) == null)
                editor.Children.Add(
                    ButtonOf("Add effect", () => Edit(Data.Obj("op", "effect", "clip", clip, "effect", id),
                                                      "Add " + Data.Str(def, "name"))));
            var parameters =
                Rows(def, "paramInfo")
                    .Where(
                        p => new[] { "float", "int", "angle", "integer", "bool", "choice", "color", "point" }.Contains(
                            Data.Str(p, "type")))
                    .ToArray();
            if (parameters.Length == 0)
                return;
            Section(editor, "Parameter");
            var param = Choice(parameters.Select(p => Data.Str(p, "label")));
            editor.Children.Add(param);
            var area = Stack();
            editor.Children.Add(area);
            Action show = delegate
            {
                area.Children.Clear();
                var p = parameters[Math.Max(0, param.SelectedIndex)];
                string key = Data.Str(p, "id");
                activeParam = key;
                var defaults = Data.Map(Data.Get(p, "default"));
                object initial = defaults.Values.FirstOrDefault();
                var existing = Applied(c, id);
                string type = Data.Str(p, "type");
                Func<object> get;
                if (type == "bool")
                {
                    var check = new CheckBox { Content = Data.Str(p, "label"), Foreground = Ink,
                                               IsChecked = String.Equals(Param(existing, key), "Bool(true)") ||
                                                           (Param(existing, key) == "" && Convert.ToBoolean(initial)) };
                    area.Children.Add(check);
                    get = () => check.IsChecked == true;
                }
                else if (type == "choice")
                {
                    var list = Choice(Data.Rows(p, "options").Select(Convert.ToString));
                    int n = (int)Val(existing, key, Convert.ToDouble(initial));
                    if (n >= 0 && n < list.ItemCount)
                        list.SelectedIndex = n;
                    area.Children.Add(list);
                    get = () => ChoiceText(list);
                }
                else
                {
                    var box = Field(area, "Value",
                                    type == "color"   ? "#FFFFFF"
                                    : type == "point" ? "0,0"
                                                      : Val(existing, key, Convert.ToDouble(initial ?? 0))
                                                            .ToString("0.###", CultureInfo.InvariantCulture));
                    get = delegate
                    {
                        if (type == "color")
                            return Text(box).Trim();
                        if (type == "point")
                            return Text(box).Split(',')
                                .Select(s => double.Parse(s, CultureInfo.InvariantCulture))
                                .ToArray();
                        return Numeric(box);
                    };
                }
                var kf = new CheckBox { Content = "Keyframe at playhead", Foreground = Muted,
                                        IsEnabled = Convert.ToBoolean(Data.Get(p, "animatable")),
                                        Margin = new Thickness(0, 8, 0, 6) };
                area.Children.Add(kf);
                area.Children.Add(ButtonOf("Apply parameter", delegate {
                    try
                    {
                        var action =
                            Data.Obj("op", "effect", "clip", clip, "effect", id, "parameter", key, "value", get());
                        if (kf.IsChecked == true)
                            action["at"] = pos;
                        Edit(action, "Set " + Data.Str(def, "name") + " · " + Data.Str(p, "label"));
                    }
                    catch (Exception ex)
                    {
                        Say(ex.Message);
                    }
                }, true));
            };
            param.SelectionChanged += delegate
            {
                show();
            };
            int active = Array.FindIndex(parameters, p => Data.Str(p, "id") == activeParam);
            if (active >= 0)
                param.SelectedIndex = active;
            show();
        };
        search.TextChanged += delegate
        {
            effectSearch = Text(search);
            populate();
        };
        populate();
        if (video)
        {
            Section(inspector, "Opacity mask");
            var shapes = Choice(new[] { "Ellipse", "Rectangle" });
            inspector.Children.Add(shapes);
            inspector.Children.Add(ButtonOf("Add centered mask", delegate {
                var f = Data.Map(Data.Get(timeline, "settings"));
                double x = Data.Num(f, "width") / 2, y = Data.Num(f, "height") / 2;
                Edit(Data.Obj("op", "mask", "clip", clip, "shape", ChoiceText(shapes).ToLowerInvariant(), "center",
                              new[] { x, y }, "size", new[] { x, y }),
                     "Add opacity mask");
            }));
        }
    }
    string phase = "";
    void Assistant()
    {
        var task = Data.Map(Data.Get(state, "task"));
        bool active = task.Count > 0;
        var last = Rows(state, "archive").FirstOrDefault();
        var shown = active ? task : last == null ? new J() : Data.Map(Data.Get(last, "task"));
        var plan = Data.Rows(shown, "plan");
        int done = (int)Data.Num(shown, "stage");
        bool reviewing = Convert.ToBoolean(Data.Get(task, "reviewing"));
        string current = agent ? phase : !active ? "" : reviewing ? "Review" : plan.Length > done ? "Edit" : "Plan";
        var pipeline = new UniformGrid { Rows = 1, Margin = new Thickness(0, 2, 0, 12) };
        foreach (string step in new[] { "Plan", "Edit", "Verify", "Review" })
        {
            bool highlight = current == step || (step == "Edit" && current == "Refine");
            var caption = Label(step, 12, highlight ? Accent : Muted);
            caption.HorizontalAlignment = HorizontalAlignment.Center;
            pipeline.Children.Add(new Border { Background = BrushOf(highlight ? "#2D483F" : "#252D31"),
                BorderBrush = highlight ? Accent : BrushOf("#384348"), BorderThickness = new Thickness(0,0,0,2),
                Padding = new Thickness(2,6,2,6), Margin = new Thickness(1,0,1,0), Child = caption });
        }
        inspector.Children.Add(pipeline);
        if (active)
        {
            Section(inspector, "Current brief");
            Hint(inspector, Data.Str(task, "brief"));
            var asked = Data.Map(Data.Get(task, "question"));
            if (!agent && Data.Str(asked, "text").Length > 0)
                Question(asked);
            else if (!agent && Data.Str(task, "feedback").Length > 0)
                Hint(inspector, Data.Str(task, "feedback"));
            foreach (var problem in Rows(state, "bindingProblems"))
                Hint(inspector, "Saved shot choice " + (1 + (int)Data.Num(problem, "step")) + " no longer holds: " + Data.Str(problem, "problem"));
        }
        if (!agent)
        {
            Section(inspector, active ? "Additional direction" : "Editing brief");
            focusTime = Label("Playhead " + Timecode(pos), 12, Muted);
            inspector.Children.Add(focusTime);
            var target = Selected;
            if (target != null)
                Hint(inspector, "Selected " + Data.Str(target,"track") + " · " + Data.Str(target,"name") + " at " + Timecode(Data.Num(target,"start")));
            var input = new TextBox { Name = "BriefInput", Text = draft, MinHeight = active ? 50 : 90, MaxHeight = 150,
                AcceptsReturn = true, TextWrapping = TextWrapping.Wrap,
                VerticalContentAlignment = VerticalAlignment.Top,
                Watermark = active ? "Optional changes to the remaining work…" : "Describe the cut, timing and changes you want…" };
            ScrollViewer.SetVerticalScrollBarVisibility(input, ScrollBarVisibility.Auto);
            Tip(input, "Describe source clips, timing and the cut you want.");
            input.TextChanged += delegate { draft = Text(input); };
            inspector.Children.Add(input);
            var actions = new UniformGrid { Rows = 1, Margin = new Thickness(0,5,0,0), IsEnabled = !busy };
            if (active)
            {
                actions.Children.Add(ButtonOf("Resume run", RunAgent, true));
                actions.Children.Add(ButtonOf("End run", async delegate {
                    await Work("Ending run", async delegate {
                        Apply(await Call("end"));
                        draft = "";
                        Say("Run ended. Verified edits are saved.");
                    });
                }));
            }
            else
            {
                actions.Children.Add(ButtonOf("Build plan", () => StartAgent(true), true));
                actions.Children.Add(ButtonOf("Run full edit", RunAgent));
            }
            inspector.Children.Add(actions);
            if (active && plan.Length > done) {
                var preview = ButtonOf("Preview remaining edits", PreviewPlan);
                preview.IsEnabled = !busy && String.IsNullOrWhiteSpace(input.Text);
                input.TextChanged += delegate { preview.IsEnabled = !busy && String.IsNullOrWhiteSpace(input.Text); };
                inspector.Children.Add(preview);
            }
            if (active) {
                var revise = ButtonOf("Update plan with direction", () => StartAgent(true));
                revise.IsEnabled = !busy && !String.IsNullOrWhiteSpace(input.Text);
                input.TextChanged += delegate { revise.IsEnabled = !busy && !String.IsNullOrWhiteSpace(input.Text); };
                inspector.Children.Add(revise);
            }
            if (!active && draft.Length == 0)
            {
                Section(inspector, "Start from the timeline");
                var source = Rows(timeline, "media").FirstOrDefault();
                if (source != null && Data.Num(source, "duration") > 0)
                    inspector.Children.Add(ButtonOf("Append a source excerpt", delegate {
                        var seconds = Math.Min(3, Data.Num(source, "duration")).ToString("0.###", CultureInfo.InvariantCulture);
                        input.Text = "Append the first " + seconds + " seconds of " + Data.Str(source, "name")
                            + " at the end of the timeline.";
                        input.Focus();
                    }));
                inspector.Children.Add(ButtonOf("Mark the playhead", delegate {
                    input.Text = "Add a timeline marker named Review at " + pos.ToString("0.###", CultureInfo.InvariantCulture) + " seconds.";
                    input.Focus();
                }));
            }
        }
        else
            inspector.Children.Add(ButtonOf("Pause at checkpoint", Pause));

        if (shown.Count > 0)
        {
            Section(inspector, active ? "Edit plan" : "Last run · " + Data.Str(last, "result"));
            if (!active)
                Hint(inspector, Data.Str(shown, "brief"));
            if (plan.Length > 0)
            {
                Hint(inspector, done + " of " + plan.Length + " steps verified");
                var shots = Data.Rows(shown,"shots");
                for (int i = 0; i < plan.Length; i++)
                {
                    var row = new DockPanel { Margin = new Thickness(0,3,0,3) };
                    var number = Label(i < done ? "✓" : (i+1).ToString("00"), 12, i < done ? Accent : Muted);
                    number.Width = 25;
                    number.VerticalAlignment = VerticalAlignment.Top;
                    row.Children.Add(number);
                    string description = Convert.ToString(plan[i]);
                    if (description == "overlay_picture_keep_audio") description = "Add a picture-only cutaway";
                    if (description == "replace_picture_keep_timing_and_audio") description = "Replace the selected picture";
                    var instruction = Label(description, 12);
                    instruction.TextWrapping = TextWrapping.Wrap;
                    row.Children.Add(instruction);
                    inspector.Children.Add(row);
                    var bindings = Data.Rows(shown, "bindings");
                    var bound = i < bindings.Length ? Data.Map(bindings[i]) : new J();
                    if (bound.Count > 0)
                        Hint(inspector, Proof(bound));
                    var shot = i < shots.Length ? Data.Map(shots[i]) : new J();
                    if (shot.Count > 0) {
                        var source = Rows(timeline,"media").FirstOrDefault(m => Data.Num(m,"id") == Data.Num(shot,"item"));
                        string name = source == null ? "Item " + Data.Str(shot,"item") : Data.Str(source,"name");
                        string start = Data.Num(shot,"source").ToString("0.###", CultureInfo.InvariantCulture) + " s";
                        Hint(inspector, Data.Str(shot,"op") == "cutaway"
                            ? name + " from " + start + " for " + Timecode(Data.Num(shot,"duration")) + " over picture at " + Timecode(Data.Num(shot,"at"))
                            : Data.Str(shot,"op")=="place" ? name+" from "+start+" for "+Timecode(Data.Num(shot,"duration"))+" at "+Timecode(Data.Num(shot,"at"))
                            : name + " from " + start + " replaces picture in clip " + Data.Str(shot,"clip"));
                    }
                }
            }
            var reviews = Rows(shown, "reviews").ToList();
            if (reviews.Count > 0)
            {
                Section(inspector, "Review findings");
                foreach (var review in reviews)
                    Hint(inspector, "Revision " + (1 + (int)Data.Num(review, "revision")) + " · " + Data.Str(review, "finding"));
            }
        }
        if (activity.Count > 0 || agent)
        {
            Section(inspector, "Run activity");
            logView = Label("", 11, Muted);
            logView.TextWrapping = TextWrapping.Wrap;
            inspector.Children.Add(logView);
            ActivityText();
        }
    }
    /// The engine's own evidence for a picture step: which file, which interval, what was read.
    static string Proof(J bound)
    {
        var media = Data.Map(Data.Get(bound, "media"));
        var seen = Data.Map(Data.Get(bound, "observation"));
        var span = Data.Rows(bound, "interval");
        string range = span.Length == 2 ? Convert.ToDouble(span[0], CultureInfo.InvariantCulture).ToString("0.00", CultureInfo.InvariantCulture) + "–" +
                                          Convert.ToDouble(span[1], CultureInfo.InvariantCulture).ToString("0.00", CultureInfo.InvariantCulture) + " s" : "";
        int rejected = Data.Rows(bound, "rejected").Length;
        string expected = Data.Str(seen, "expected");
        return (expected.Length > 0 ? "Checked: " + Data.Str(media, "name") + " shows “" + expected + "” from " + range + " (read by " + Data.Str(seen, "reader") + ")"
                                    : "Source " + Data.Str(media, "name") + " from " + range + "; the brief names no on-screen text to check")
               + (rejected > 0 ? ". " + rejected + " other source" + (rejected == 1 ? "" : "s") + " rejected." : ".");
    }
    /// A decision the engine needs, with the frames that make it concrete.
    void Question(J asked)
    {
        Section(inspector, "Rillframe needs a decision");
        var text = Label(Data.Str(asked, "text"), 12, Ink);
        text.TextWrapping = TextWrapping.Wrap;
        text.TextTrimming = TextTrimming.None;
        inspector.Children.Add(text);
        foreach (var frame in Rows(asked, "frames"))
        {
            string path = Data.Str(frame, "path");
            if (!File.Exists(path))
                continue;
            inspector.Children.Add(new Image { Source = Bitmap(path), Height = 96, Stretch = Stretch.Uniform, Margin = new Thickness(0, 6, 0, 2),
                                               HorizontalAlignment = HorizontalAlignment.Left });
            Hint(inspector, Data.Str(frame, "name") + " at " + Data.Num(frame, "seconds").ToString("0.00", CultureInfo.InvariantCulture) + " s reads “" + Data.Str(frame, "text") + "”");
        }
        Hint(inspector, "Answer in Additional direction below, then choose Update plan with direction.");
    }
    void ActivityText()
    {
        if (logView != null)
            logView.Text = String.Join("\n", activity.Skip(Math.Max(0, activity.Count - 14)).Reverse());
    }
    async void PreviewPlan()
    {
        await Work("Rendering proposed edits", async delegate {
            var q = Data.Obj("cmd", "preview_plan", "session", session, "config", config);
            var result = await Engine.Call(q, msg => Dispatcher.UIThread.Invoke(() => Record(Data.Str(msg, "event"))));
            var panel = Stack();
            var dialog = Dialog("Review proposed edits", 640, 550, panel);
            var mediaView = new Image { Height = 255, Stretch = Stretch.Uniform };
            panel.Children.Add(mediaView);
            using var media = new Playback(mediaView);
            var playbackStatus = Label("", 11, Muted);
            playbackStatus.TextWrapping = TextWrapping.Wrap;
            panel.Children.Add(playbackStatus);
            string previewPath = Data.Str(result, "path");
            void PlayPreview()
            {
                if (media.Available)
                {
                    media.Open(previewPath);
                    playbackStatus.Text = "";
                }
                else
                {
                    playbackStatus.Text = media.Problem;
                }
            }
            media.Failed += message => playbackStatus.Text = message;
            dialog.Opened += delegate { PlayPreview(); };
            panel.Children.Add(ButtonOf("Replay preview", PlayPreview));
            panel.Children.Add(ButtonOf("Show preview file", () => Platform.Reveal(previewPath)));
            Hint(panel, "Select a change to play it in context.");
            bool loading = false;
            dialog.Closing += (sender,e) => { if (loading) e.Cancel = true; };
            foreach (var step in Rows(result,"steps"))
            {
                double changeTime = Data.Num(step,"at");
                var jump = ButtonOf(Timecode(changeTime) + "   " + Data.Str(step,"summary"), async delegate {
                    loading = true;
                    panel.IsEnabled = false;
                    try {
                        var range = await Call("preview_range", "preview", Data.Str(result,"preview"), "at", changeTime);
                        previewPath = Data.Str(range, "path");
                        PlayPreview();
                    } catch (Exception e) { playbackStatus.Text = e.Message; }
                    finally { loading = false; panel.IsEnabled = true; }
                });
                panel.Children.Add(jump);
                var color = Data.Map(Data.Get(step,"color"));
                if (color.Count>0)
                    Hint(panel,"RGB histogram distance to reference (closer to zero is more alike): " + Data.Num(color,"before").ToString("0.000") + " → " + Data.Num(color,"after").ToString("0.000"));
                foreach (string field in new[]{"mixBefore","mixAfter"}) {
                    var meter=Data.Map(Data.Get(step,field));
                    if (meter.Count>0) Hint(panel,(field=="mixBefore"?"Before":"After")+" at "+Timecode(Data.Num(meter,"start"))+"   RMS "+(Data.Get(meter,"rmsDbfs")==null?"silence":Data.Num(meter,"rmsDbfs").ToString("0.0")+" dBFS")+"   Full-scale samples "+Data.Str(meter,"fullScaleSamples"));
                }
                foreach (var excerpt in Rows(step,"sourceEvidence"))
                {
                    string detail = (Data.Str(excerpt,"picture") + " " + Data.Str(excerpt,"dialogue")).Trim();
                    Hint(panel, "Source " + Data.Str(excerpt,"item") + " · " + Data.Num(excerpt,"start").ToString("0.###", CultureInfo.InvariantCulture)
                        + " – " + Data.Num(excerpt,"end").ToString("0.###", CultureInfo.InvariantCulture) + " s" + "  " + detail);
                }
            }
            panel.Children.Add(ButtonOf("Apply reviewed edits", () => dialog.Close(true), true));
            panel.Children.Add(ButtonOf("Return to plan", () => dialog.Close(false)));
            bool accept = await dialog.ShowDialog<bool>(w);
            media.Close();
            Apply(await Call(accept ? "accept_plan" : "discard_preview", "preview", Data.Str(result,"preview")));
            Record(accept ? "Reviewed edits saved as one revision" : "Preview discarded");
        }, true);
    }

    void RunAgent()
    {
        StartAgent(false);
    }
    async void StartAgent(bool planOnly)
    {
        if (busy)
            return;
        if (IsResolve && !Connected)
        {
            Say(Data.Str(Connection, "guidance"));
            return;
        }
        bool resume = Data.Get(state, "task") != null;
        string text = draft.Trim();
        if (!resume && text.Length == 0)
        {
            Switch("Assistant");
            Say("Enter an editing brief.");
            return;
        }
        var focus = Data.Obj("revision", (int)Data.Num(state, "head"), "at", Math.Round(pos * Fps) / Fps, "clip", Selected == null ? null : (object)selected);
        phase = "Plan";
        Switch("Assistant");
        await Work("Connecting to model", async delegate {
            BuildInspector();
            var q = Data.Obj("cmd", resume ? "resume" : "run", "session", session, "config", config,
                             resume ? "note" : "brief", text, "plan_only", planOnly, "focus", focus);
            if (live != null)
                q["live"] = live;
            var r = await Engine.Call(q, msg => Dispatcher.UIThread.Invoke(delegate {
                if (msg.ContainsKey("task"))
                {
                    state["task"] = Data.Get(msg, "task");
                    phase = Data.Str(msg, "phase");
                    if (mode == "Assistant")
                        BuildInspector();
                }
                Record(Data.Str(msg, "event"));
            }));
            draft = "";
            Apply(r);
            var ran = Data.Map(Data.Get(r, "run"));
            bool asking = Data.Str(Data.Map(Data.Get(Data.Map(Data.Get(r, "task")), "question")), "text").Length > 0;
            Record(ran.Count > 0 ? Data.Str(ran, "result") + " · " + Data.Str(ran, "finding") :
                   asking ? "Needs your decision · see the agent panel" :
                   Data.Get(r, "task") == null ? "Review passed · run complete" :
                   planOnly ? "Plan saved · ready to review" : "Run paused · checkpoint saved");
        }, true);
    }
    async void Pause()
    {
        try
        {
            await Call("pause");
            Say("Pause requested");
        }
        catch (Exception ex)
        {
            Say(ex.Message);
        }
    }
    Window Dialog(string title, double width, double height, Panel panel)
    {
        var win = new Window { Title = title,
                               Width = width,
                               Height = height,
                               MinWidth = Math.Min(350, width),
                               WindowStartupLocation = WindowStartupLocation.CenterOwner,
                               ShowInTaskbar = false,
                               Background = BrushOf("#1B2023"),
                               Foreground = Ink,
                               Icon = w.Icon };
        // The inner margin keeps fields clear of the scroll bar.
        panel.Margin = new Thickness(0, 0, 14, 0);
        win.Content = new ScrollViewer { Content = panel, Margin = new Thickness(22, 14, 8, 16),
                                         VerticalScrollBarVisibility = ScrollBarVisibility.Auto };
        return win;
    }
    async Task Alert(string message)
    {
        if (closing || !w.IsVisible)
            return;
        var p = Stack();
        var win = Dialog("Rillframe", 460, 230, p);
        var text = Label(message, 13, Ink);
        text.TextWrapping = TextWrapping.Wrap;
        text.TextTrimming = TextTrimming.None;
        text.Margin = new Thickness(0, 8, 0, 14);
        p.Children.Add(text);
        var ok = ButtonOf("OK", () => win.Close(), true);
        ok.IsDefault = true;
        ok.HorizontalAlignment = HorizontalAlignment.Right;
        ok.HorizontalContentAlignment = HorizontalAlignment.Center;
        ok.MinWidth = 90;
        p.Children.Add(ok);
        await win.ShowDialog(w);
    }
    async Task<string> Ask(string title, string label, string initial)
    {
        var p = Stack();
        var win = Dialog(title, 390, 198, p);
        var box = Field(p, label, initial);
        string result = null;
        var ok = ButtonOf("Save", delegate {
            result = Text(box).Trim();
            win.Close();
        }, true);
        ok.IsDefault = true;
        p.Children.Add(ok);
        win.Opened += delegate
        {
            box.Focus();
            box.SelectAll();
        };
        await win.ShowDialog(w);
        return result;
    }
    async void RevisionDialog()
    {
        var p = Stack();
        var win = Dialog("Revision history", 460, 490, p);
        var rows = Rows(state, "history").ToArray();
        for (int i = rows.Length - 1; i >= 0; i--)
        {
            int index = i;
            p.Children.Add(
                ButtonOf((i == (int)Data.Num(state, "head") ? "●  " : "") + Data.Str(rows[i], "label"), delegate {
                    win.Close();
                    Restore(index);
                }));
        }
        await win.ShowDialog(w);
    }
    static string FileLabel(string path)
    {
        return path.Substring(Math.Max(path.LastIndexOf('/'), path.LastIndexOf('\\')) + 1);
    }

    static ComboBoxItem AddModelFile(ComboBox models, string path)
    {
        var item = models.Items.Cast<ComboBoxItem>().FirstOrDefault(existing =>
            String.Equals((string)existing.Tag, path, Platform.Windows ? StringComparison.OrdinalIgnoreCase
                                                                     : StringComparison.Ordinal));
        if (item == null)
        {
            item = new ComboBoxItem { Content = FileLabel(path), Tag = path };
            Tip(item, path);
            models.Items.Add(item);
        }
        return item;
    }

    async void Settings()
    {
        var win = new ModelConnectionWindow { Icon = w.Icon };
        var screen = w.Screens.Primary;
        if (screen != null)
            win.MaxHeight = screen.WorkingArea.Height / screen.Scaling;

        var local = win.FindControl<RadioButton>("LocalMode");
        var api = win.FindControl<RadioButton>("ApiMode");
        var localFields = win.FindControl<StackPanel>("LocalFields");
        var apiFields = win.FindControl<StackPanel>("ApiFields");
        Action changeMode = delegate {
            bool useApi = api.IsChecked == true;
            localFields.IsVisible = !useApi;
            apiFields.IsVisible = useApi;
        };
        local.IsCheckedChanged += delegate { changeMode(); };
        api.IsCheckedChanged += delegate { changeMode(); };
        (Data.Str(config, "mode") == "api" ? api : local).IsChecked = true;
        changeMode();

        var server = win.FindControl<TextBox>("Server");
        server.Text = Data.Str(config, "server");
        Tip(server, Platform.Windows ? "llama-server.exe from llama.cpp" : "llama-server from llama.cpp");
        win.FindControl<Button>("BrowseRuntime").Click += async delegate {
            var path = Platform.Windows ? await OpenFile("llama-server executable", "*.exe", Text(server), win)
                                        : await OpenFile("llama-server executable", "llama-server*", Text(server), win);
            if (path != null)
                server.Text = path;
        };

        var models = win.FindControl<ComboBox>("Models");
        foreach (string file in Data.Rows(found, "ggufs").Select(Convert.ToString).Where(p => !String.IsNullOrWhiteSpace(p)))
            AddModelFile(models, file);
        string savedModel = Data.Str(config, "gguf");
        if (!String.IsNullOrWhiteSpace(savedModel))
            models.SelectedItem = AddModelFile(models, savedModel);
        else if (models.ItemCount > 0)
            models.SelectedIndex = 0;
        win.FindControl<Button>("BrowseModel").Click += async delegate {
            var path = await OpenFile("GGUF language model", "*.gguf", savedModel, win);
            if (path != null)
                models.SelectedItem = AddModelFile(models, path);
        };

        var url = win.FindControl<TextBox>("Endpoint");
        var model = win.FindControl<TextBox>("Model");
        var key = win.FindControl<TextBox>("Key");
        var subtitles = win.FindControl<CheckBox>("ReadSubtitles");
        subtitles.IsChecked = Convert.ToBoolean(Data.Get(config, "subtitles"));
        var readFootage = win.FindControl<CheckBox>("ReadFootage");
        readFootage.IsChecked = Convert.ToBoolean(Data.Get(config, "analyzeFootage"));
        api.IsCheckedChanged += delegate {
            if (api.IsChecked == true)
            {
                subtitles.IsChecked = false;
                readFootage.IsChecked = false;
            }
        };
        url.Text = Data.Str(config, "base");
        model.Text = Data.Str(config, "model");
        key.Text = Data.Str(config, "key");
        bool saved = false;
        win.FindControl<Button>("Commit").Click += delegate {
            saved = true;
            win.Close();
        };
        win.FindControl<Button>("Cancel").Click += delegate { win.Close(); };
        await win.ShowDialog(w);
        if (saved)
        {
            var chosen = models.SelectedItem as ComboBoxItem;
            config["mode"] = api.IsChecked == true ? "api" : "local";
            config["server"] = Text(server).Trim();
            config["gguf"] = chosen == null ? "" : Convert.ToString(chosen.Tag);
            config["base"] = Text(url).Trim();
            config["model"] = Text(model).Trim();
            config["key"] = Text(key);
            config["analyzeFootage"] = readFootage.IsChecked == true;
            config["subtitles"] = subtitles.IsChecked == true;
            Save();
            Enable();
            BuildInspector();
        }
    }
}
}
