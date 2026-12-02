using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Controls.Shapes;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Platform.Storage;
using J = System.Collections.Generic.Dictionary<string, object>;
using Path = System.IO.Path;
using Shape = Avalonia.Controls.Shapes.Path;

namespace Cutline
{
partial class Desk
{
    readonly List<string> recentPaths = new List<string>();

    void EnterProject(string path, J data)
    {
        session = path;
        recentPaths.RemoveAll(p => String.Equals(p, path, PathCase));
        recentPaths.Insert(0, path);
        if (recentPaths.Count > 24)
            recentPaths.RemoveRange(24, recentPaths.Count - 24);
        live = null;
        selected = -1;
        selectedRid = "";
        pos = 0;
        zoom = 1;
        phase = "";
        draft = Data.Str(data, "draft");
        lastCheckout = "";
        activity.Clear();
        thumbs.Clear();
        waves.Clear();
        frame.Source = null;
        mode = "Assistant";
        Ui<Grid>("Launcher").IsVisible = false;
        Ui<Grid>("Workspace").IsVisible = true;
        Apply(data);
        Save();
        Say(!Connected ? Data.Str(Connection, "guidance")
            : Data.Get(data, "task") == null ? "Project ready" : "Saved editing run ready to resume");
    }

    void ShowProjects()
    {
        Ui<Grid>("Workspace").IsVisible = false;
        Ui<Grid>("Launcher").IsVisible = true;
        w.Title = "Projects | Rillframe";
        var cover = Path.Combine(assets, "Sintel-cover.jpg");
        if (File.Exists(cover))
            Ui<Border>("Cover").Background = new ImageBrush(Bitmap(cover)) { Stretch = Stretch.UniformToFill };
        var recent = Ui<StackPanel>("RecentList");
        recent.Children.Clear();
        var saved = Directory.EnumerateDirectories(Path.Combine(home, "Sessions"))
            .OrderByDescending(p => File.GetLastWriteTimeUtc(Path.Combine(p, "session.json")));
        var paths = new[] { session }.Concat(recentPaths).Concat(saved)
            .Where(p => !String.IsNullOrWhiteSpace(p) && File.Exists(Path.Combine(p, "session.json")))
            .Distinct(Platform.Windows ? StringComparer.OrdinalIgnoreCase : StringComparer.Ordinal).Take(8);
        foreach (string path in paths)
        {
            var manifest = Path.Combine(path, "session.json");
            J document;
            try { document = Data.ParseMap(File.ReadAllText(manifest)); }
            catch (Exception) { continue; }
            if (document == null || Data.Str(document, "name").Length == 0)
                continue;
            string target = path;
            string title = Data.Str(document, "name");
            int revisions = Data.Rows(document, "history").Length;
            var open = ButtonOf(title, () => OpenSession(target));
            open.Classes.Add("recent");
            bool inResolve = Data.Str(document, "editor") == "resolve";
            open.Content = RecentRow(title,
                inResolve ? "DaVinci Resolve   ·   " + Data.Str(Data.Map(Data.Get(document, "resolve")), "project")
                : "FilmCraft   ·   " + (Data.Get(document, "task") == null
                    ? revisions + (revisions == 1 ? " saved revision" : " saved revisions") : "Editing run in progress"),
                File.GetLastWriteTime(manifest).ToString("dd MMM yyyy", CultureInfo.InvariantCulture));
            Tip(open, title + Environment.NewLine + target);
            AutomationProperties.SetName(open, title);
            recent.Children.Add(open);
        }
        int count = recent.Children.Count;
        Ui<TextBlock>("RecentCount").Text = count.ToString();
        if (count == 0)
            recent.Children.Add(new TextBlock { Text = "Your saved projects will appear here.", Foreground = Muted,
                                                Margin = new Thickness(16, 14, 16, 14) });
        Ui<Button>("LaunchContinue").IsEnabled = !String.IsNullOrEmpty(session) && File.Exists(Path.Combine(session, "session.json"));
    }

    static StringComparison PathCase
    {
        get { return Platform.Windows ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal; }
    }
    static Control RecentRow(string title, string detail, string modified)
    {
        var grid = new Grid { ColumnDefinitions = new ColumnDefinitions("Auto,*,Auto") };
        grid.Children.Add(new Border {
            Width = 34, Height = 34, CornerRadius = new CornerRadius(6), VerticalAlignment = VerticalAlignment.Center,
            Background = BrushOf("#243331"),
            Child = new Shape { Width = 18, Height = 15, Stretch = Stretch.Uniform, Stroke = BrushOf("#ABD3C2"),
                               StrokeThickness = 1.3, HorizontalAlignment = HorizontalAlignment.Center,
                               VerticalAlignment = VerticalAlignment.Center,
                               Data = Geometry.Parse("M2,2 H19 V15 H2 Z M2,6 H19 M6,2 L9,6 M11,2 L14,6") } });
        var words = new StackPanel { Margin = new Thickness(12, 0, 20, 0), VerticalAlignment = VerticalAlignment.Center };
        var name = Label(title, 14, Ink);
        name.FontWeight = FontWeight.SemiBold;
        words.Children.Add(name);
        var info = Label(detail, 12, Muted);
        info.Margin = new Thickness(0, 2, 0, 0);
        words.Children.Add(info);
        Grid.SetColumn(words, 1);
        grid.Children.Add(words);
        var date = Label(modified, 12, Muted);
        date.TextAlignment = TextAlignment.Right;
        Grid.SetColumn(date, 2);
        grid.Children.Add(date);
        return grid;
    }

    async void ProjectHome()
    {
        await Work("Saving project", async delegate {
            await Call("save", "draft", draft);
            ShowProjects();
            Say("");
        });
    }

    async void BrowseProject()
    {
        var picked = await PickFiles(w, "Open a Rillframe or FilmCraft project", false, Path.Combine(home, "Sessions"),
                                     "Project files", "session.json;*.fcproj", "Rillframe project", "session.json",
                                     "FilmCraft project", "*.fcproj");
        var file = picked.FirstOrDefault();
        if (file == null)
            return;
        if (String.Equals(Path.GetExtension(file), ".fcproj", StringComparison.OrdinalIgnoreCase))
            Create(false, file);
        else
            OpenSession(Path.GetDirectoryName(file));
    }

    async void OpenSession(string path)
    {
        await Work("Opening project", async delegate {
            // Reopening restores the project's own editor: the saved FilmCraft revision, or the
            // Resolve project and timeline this project was last working in.
            var data = await Engine.Call(Data.Obj("cmd", "status", "session", path, "reopen", true), null);
            EnterProject(path, data);
            await LoadThumbnails(Rows(timeline, "media").Take(32));
        });
    }

    async void SaveProject()
    {
        await Work("Saving project", async delegate {
            var saved = await Call("save", "draft", draft);
            Say(!IsResolve ? "Project saved to " + session
                : Flag(saved, "resolveSaved") ? "Saved in Rillframe and in the Resolve project"
                : "Brief saved. Resolve is not connected, so save the Resolve project in Resolve.");
        });
    }

    async void SaveProjectAs()
    {
        if (IsResolve)
        {
            Say("This timeline lives in Resolve. Duplicate the project in Resolve's Project Manager, then create a Rillframe project that uses it.");
            return;
        }
        var options = new FilePickerSaveOptions { Title = "Save project as a new folder",
            SuggestedFileName = Path.GetFileName(session) + " copy", ShowOverwritePrompt = false };
        var parent = Path.GetDirectoryName(session);
        if (Directory.Exists(parent))
            options.SuggestedStartLocation = await w.StorageProvider.TryGetFolderFromPathAsync(parent);
        var target = await w.StorageProvider.SaveFilePickerAsync(options);
        var destination = target == null ? null : target.TryGetLocalPath();
        if (destination == null)
            return;
        await Work("Copying project revisions", async delegate {
            var data = await Call("save_as", "destination", destination, "draft", draft);
            EnterProject(destination, data);
            Say("Working in the saved project copy");
        });
    }
}
}
