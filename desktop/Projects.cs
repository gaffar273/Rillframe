using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using Microsoft.Win32;
using J = System.Collections.Generic.Dictionary<string, object>;

namespace Cutline
{
partial class Desk
{
    readonly List<string> recentPaths = new List<string>();

    void EnterProject(string path, J data)
    {
        session = path;
        recentPaths.RemoveAll(p => String.Equals(p, path, StringComparison.OrdinalIgnoreCase));
        recentPaths.Insert(0, path);
        if (recentPaths.Count > 24)
            recentPaths.RemoveRange(24, recentPaths.Count - 24);
        live = null;
        selected = -1;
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
        Ui<Grid>("Launcher").Visibility = Visibility.Collapsed;
        Ui<Grid>("Workspace").Visibility = Visibility.Visible;
        Apply(data);
        Save();
        Say(Data.Get(data, "task") == null ? "Project ready" : "Saved editing run ready to resume");
    }

    void ShowProjects()
    {
        Ui<Grid>("Workspace").Visibility = Visibility.Collapsed;
        Ui<Grid>("Launcher").Visibility = Visibility.Visible;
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
            .Distinct(StringComparer.OrdinalIgnoreCase).Take(8);
        foreach (string path in paths)
        {
            var manifest = Path.Combine(path, "session.json");
            J document;
            try { document = Data.Json().Deserialize<J>(File.ReadAllText(manifest)); }
            catch (Exception) { continue; }
            if (document == null || Data.Str(document, "name").Length == 0)
                continue;
            string target = path;
            string title = Data.Str(document, "name");
            int revisions = Data.Rows(document, "history").Length;
            var open = ButtonOf(title, () => OpenSession(target));
            open.Style = (Style)recent.FindResource("RecentProjectButton");
            open.ContentTemplate = (DataTemplate)recent.FindResource("RecentProjectContent");
            open.Content = new {
                Title = title,
                Detail = Data.Get(document, "task") == null
                    ? revisions + (revisions == 1 ? " saved revision" : " saved revisions") : "Editing run in progress",
                Modified = File.GetLastWriteTime(manifest).ToString("dd MMM yyyy")
            };
            open.ToolTip = title + Environment.NewLine + target;
            System.Windows.Automation.AutomationProperties.SetName(open, title);
            recent.Children.Add(open);
        }
        int count = recent.Children.Count;
        Ui<TextBlock>("RecentCount").Text = count.ToString();
        if (count == 0)
            recent.Children.Add(new TextBlock { Text = "Your saved projects will appear here.", Foreground = Muted,
                                                Margin = new Thickness(16, 14, 16, 14) });
        Ui<Button>("LaunchContinue").IsEnabled = !String.IsNullOrEmpty(session) && File.Exists(Path.Combine(session, "session.json"));
    }

    async void ProjectHome()
    {
        await Work("Saving project", async delegate {
            await Call("save", "draft", draft);
            ShowProjects();
            Say("");
        });
    }

    void BrowseProject()
    {
        var picker = new OpenFileDialog { Title = "Open a Rillframe or FilmCraft project",
            InitialDirectory = Path.Combine(home, "Sessions"),
            Filter = "Project files|session.json;*.fcproj|Rillframe project|session.json|FilmCraft project|*.fcproj" };
        if (picker.ShowDialog(w) != true)
            return;
        if (String.Equals(Path.GetExtension(picker.FileName), ".fcproj", StringComparison.OrdinalIgnoreCase))
            Create(false, picker.FileName);
        else
            OpenSession(Path.GetDirectoryName(picker.FileName));
    }

    async void OpenSession(string path)
    {
        await Work("Opening project", async delegate {
            var data = await Engine.Call(Data.Obj("cmd", "status", "session", path), null);
            EnterProject(path, data);
            await LoadThumbnails(Rows(timeline, "media").Take(32));
        });
    }

    async void SaveProject()
    {
        await Work("Saving project", async delegate {
            await Call("save", "draft", draft);
            Say("Project saved to " + session);
        });
    }

    async void SaveProjectAs()
    {
        var picker = new SaveFileDialog { Title = "Save project as a new folder", AddExtension = false,
            Filter = "Rillframe project folder|*.*", FileName = Path.GetFileName(session) + " copy",
            InitialDirectory = Path.GetDirectoryName(session) };
        if (picker.ShowDialog(w) != true)
            return;
        await Work("Copying project revisions", async delegate {
            var data = await Call("save_as", "destination", picker.FileName, "draft", draft);
            EnterProject(picker.FileName, data);
            Say("Working in the saved project copy");
        });
    }
}
}
