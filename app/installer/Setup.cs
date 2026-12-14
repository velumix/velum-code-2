// Velum Code (GPUI) — per-user installer / uninstaller.
//
// One self-contained setup executable: the app payload is embedded as a
// resource ("payload.exe"), with the logo ("logo.png") for the form. It
// installs side-by-side with the WebView app: the app folder gets a
// side-by-side.txt marker so the shell runs with its own identity and data
// under %LOCALAPPDATA%\Velum Code GPUI\config.
//
// Modes:
//   (no args)         interactive install form
//   /quiet            install silently (also used for upgrades)
//   /relaunch         relaunch the app after /quiet install
//   /waitpid <pid>    wait briefly for the calling app process to exit first
//   /uninstall        remove the app (this exe is copied in as uninstall.exe)
//
// Build: see build-installer.ps1 (Framework csc, no SDK needed).
using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Threading;
using System.Windows.Forms;
using Microsoft.Win32;

internal static class Program
{
    private const string AppName = "Velum Code (GPUI)";
    private const string ExeName = "VelumCodeGPUI.exe";
    private const string DefaultVersion = "2.0.0";
    private const string Publisher = "Velumix";
    private const string UninstallKey = @"Software\Microsoft\Windows\CurrentVersion\Uninstall\VelumCodeGPUI";

    internal static string Version
    {
        get
        {
            var attrs = Assembly.GetExecutingAssembly()
                .GetCustomAttributes(typeof(AssemblyInformationalVersionAttribute), false);
            if (attrs.Length > 0)
            {
                var info = ((AssemblyInformationalVersionAttribute)attrs[0]).InformationalVersion;
                if (!string.IsNullOrWhiteSpace(info)) return info.Trim();
            }
            return DefaultVersion;
        }
    }

    private static string InstallDir
    {
        get { return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), @"Programs\Velum Code GPUI"); }
    }

    private static string DataDir
    {
        get { return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), @"Velum Code GPUI"); }
    }

    [STAThread]
    private static int Main(string[] args)
    {
        bool quiet = HasArg(args, "/quiet") || HasArg(args, "-quiet");
        bool relaunch = HasArg(args, "/relaunch") || HasArg(args, "-relaunch");
        bool uninstall = HasArg(args, "/uninstall") || HasArg(args, "-uninstall");
        int waitPid = ParseIntArg(args, "/waitpid", "-waitpid");
        try
        {
            if (waitPid > 0)
            {
                WaitForProcessExit(waitPid, 6000);
            }
            if (uninstall)
            {
                if (!quiet && MessageBox.Show("Uninstall " + AppName + "?\n\nYour GPUI chats and settings in\n" + DataDir + "\nwill be kept.",
                        AppName + " Setup", MessageBoxButtons.YesNo, MessageBoxIcon.Question) != DialogResult.Yes)
                    return 1;
                Uninstall();
                if (!quiet)
                    MessageBox.Show(AppName + " was uninstalled.", AppName + " Setup", MessageBoxButtons.OK, MessageBoxIcon.Information);
                return 0;
            }
            if (quiet)
            {
                Install(null);
                if (relaunch) Launch();
                return 0;
            }
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            Application.Run(new SetupForm());
            return 0;
        }
        catch (Exception ex)
        {
            if (!quiet)
                MessageBox.Show("Setup failed:\n\n" + ex.Message, AppName + " Setup", MessageBoxButtons.OK, MessageBoxIcon.Error);
            return 2;
        }
    }

    private static bool HasArg(string[] args, string want)
    {
        foreach (string a in args)
            if (string.Equals(a, want, StringComparison.OrdinalIgnoreCase)) return true;
        return false;
    }

    private static int ParseIntArg(string[] args, string flagA, string flagB)
    {
        for (int i = 0; i < args.Length - 1; i++)
        {
            if (string.Equals(args[i], flagA, StringComparison.OrdinalIgnoreCase) ||
                string.Equals(args[i], flagB, StringComparison.OrdinalIgnoreCase))
            {
                int val;
                if (int.TryParse(args[i + 1], out val)) return val;
            }
        }
        return 0;
    }

    private static void WaitForProcessExit(int pid, int timeoutMs)
    {
        try
        {
            Process p = Process.GetProcessById(pid);
            if (p != null && !p.HasExited)
                p.WaitForExit(timeoutMs);
        }
        catch { /* already exited */ }
    }

    // ----- install -------------------------------------------------------

    internal static void Install(Action<string> report)
    {
        string dir = InstallDir;
        Directory.CreateDirectory(dir);
        string exePath = Path.Combine(dir, ExeName);

        Report(report, "Stopping a running copy, if any…");
        StopRunningFrom(exePath);

        Report(report, "Copying " + AppName + "…");
        Exception lastCopyErr = null;
        for (int attempt = 0; attempt < 6; attempt++)
        {
            try
            {
                using (Stream src = Assembly.GetExecutingAssembly().GetManifestResourceStream("payload.exe"))
                {
                    if (src == null) throw new InvalidOperationException("Embedded payload is missing from this setup file.");
                    using (var dst = new FileStream(exePath, FileMode.Create, FileAccess.Write))
                        src.CopyTo(dst);
                }
                lastCopyErr = null;
                break;
            }
            catch (IOException ex)
            {
                lastCopyErr = ex;
                Thread.Sleep(300);
            }
            catch (UnauthorizedAccessException ex)
            {
                lastCopyErr = ex;
                Thread.Sleep(300);
            }
        }
        if (lastCopyErr != null) throw lastCopyErr;
        File.WriteAllText(Path.Combine(dir, "side-by-side.txt"),
            "# Velum Code (GPUI) side-by-side install.\n" +
            "# The shell reads this marker and runs with its own identity and\n" +
            "# config under %LOCALAPPDATA%\\Velum Code GPUI\\config, next to the\n" +
            "# WebView app instead of handing off to it. Delete this file to make\n" +
            "# the shell share the WebView app's identity and data instead.\n");

        Report(report, "Installing Velum Forge…");
        ExtractBundledForge(dir);

        using (Stream vbdStream = Assembly.GetExecutingAssembly().GetManifestResourceStream("vbd.exe"))
        {
            if (vbdStream != null)
            {
                Report(report, "Installing Velum Beads CLI (vbd.exe)…");
                using (var dst = new FileStream(Path.Combine(dir, "vbd.exe"), FileMode.Create, FileAccess.Write))
                    vbdStream.CopyTo(dst);
            }
        }

        Report(report, "Adding the uninstaller…");
        string uninstaller = Path.Combine(dir, "uninstall.exe");
        using (Stream slim = Assembly.GetExecutingAssembly().GetManifestResourceStream("uninstall.exe"))
        {
            if (slim != null)
            {
                // Preferred: the slim uninstaller build (this same program
                // compiled without the payload resource).
                using (var dst = new FileStream(uninstaller, FileMode.Create, FileAccess.Write))
                    slim.CopyTo(dst);
            }
            else
            {
                string self = Assembly.GetExecutingAssembly().Location;
                if (!string.Equals(Path.GetFullPath(self), Path.GetFullPath(uninstaller), StringComparison.OrdinalIgnoreCase))
                    File.Copy(self, uninstaller, true);
            }
        }

        Report(report, "Creating shortcuts…");
        CreateShortcut(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory), AppName + ".lnk"), exePath, dir);
        string startMenu = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Programs), AppName + ".lnk");
        CreateShortcut(startMenu, exePath, dir);

        Report(report, "Registering with Windows…");
        using (RegistryKey key = Registry.CurrentUser.CreateSubKey(UninstallKey))
        {
            key.SetValue("DisplayName", AppName);
            key.SetValue("DisplayVersion", Version);
            key.SetValue("Publisher", Publisher);
            key.SetValue("InstallLocation", dir);
            key.SetValue("DisplayIcon", exePath + ",0");
            key.SetValue("UninstallString", "\"" + uninstaller + "\" /uninstall");
            key.SetValue("QuietUninstallString", "\"" + uninstaller + "\" /uninstall /quiet");
            key.SetValue("NoModify", 1, RegistryValueKind.DWord);
            key.SetValue("NoRepair", 1, RegistryValueKind.DWord);
            long kb = new FileInfo(exePath).Length / 1024;
            key.SetValue("EstimatedSize", (int)Math.Min(kb, int.MaxValue), RegistryValueKind.DWord);
        }
        Report(report, "Done.");
    }

    private static void ExtractBundledForge(string installDir)
    {
        using (Stream zipStream = Assembly.GetExecutingAssembly().GetManifestResourceStream("velum-forge.zip"))
        {
            if (zipStream == null) return;
            string forgeDir = Path.Combine(installDir, "velum-forge");
            Directory.CreateDirectory(forgeDir);
            string fullRoot = Path.GetFullPath(forgeDir);
            if (!fullRoot.EndsWith(Path.DirectorySeparatorChar.ToString()))
                fullRoot += Path.DirectorySeparatorChar;
            using (var archive = new ZipArchive(zipStream, ZipArchiveMode.Read))
            {
                foreach (ZipArchiveEntry entry in archive.Entries)
                {
                    if (string.IsNullOrEmpty(entry.FullName) || entry.FullName.EndsWith("/") || entry.FullName.EndsWith("\\"))
                        continue;
                    string rel = entry.FullName.Replace('/', Path.DirectorySeparatorChar);
                    // Preserve user projects and existing Python venv across upgrades.
                    if (rel.StartsWith("projects" + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase) ||
                        rel.StartsWith(".venv" + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase))
                        continue;
                    string dest = Path.GetFullPath(Path.Combine(forgeDir, rel));
                    if (!dest.StartsWith(fullRoot, StringComparison.OrdinalIgnoreCase))
                        continue;
                    string parent = Path.GetDirectoryName(dest);
                    if (!string.IsNullOrEmpty(parent))
                        Directory.CreateDirectory(parent);
                    using (Stream src = entry.Open())
                    using (var dst = new FileStream(dest, FileMode.Create, FileAccess.Write))
                        src.CopyTo(dst);
                }
            }
        }
    }

    private static void StopRunningFrom(string exePath)
    {
        foreach (Process p in Process.GetProcessesByName(Path.GetFileNameWithoutExtension(ExeName)))
        {
            try
            {
                if (p.Id != Process.GetCurrentProcess().Id &&
                    string.Equals(p.MainModule.FileName, exePath, StringComparison.OrdinalIgnoreCase))
                {
                    p.Kill();
                    p.WaitForExit(5000);
                }
            }
            catch { /* best effort; the copy below reports real locks */ }
        }
    }

    private static void CreateShortcut(string lnkPath, string target, string workDir)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(lnkPath));
        Type shellType = Type.GetTypeFromProgID("WScript.Shell");
        dynamic shell = Activator.CreateInstance(shellType);
        dynamic lnk = shell.CreateShortcut(lnkPath);
        lnk.TargetPath = target;
        lnk.WorkingDirectory = workDir;
        lnk.Description = AppName + " — native GPUI shell";
        lnk.IconLocation = target + ",0";
        lnk.Save();
    }

    // ----- uninstall -----------------------------------------------------

    private static void Uninstall()
    {
        string dir = InstallDir;
        StopRunningFrom(Path.Combine(dir, ExeName));

        TryDelete(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory), AppName + ".lnk"));
        TryDelete(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Programs), AppName + ".lnk"));
        try { Registry.CurrentUser.DeleteSubKeyTree(UninstallKey, false); } catch { }

        // The uninstaller itself lives in the install folder, so hand the
        // final directory removal to a detached cmd that waits for us to exit.
        var psi = new ProcessStartInfo("cmd.exe",
            "/c ping -n 3 127.0.0.1 >nul & rmdir /s /q \"" + dir + "\"")
        { WindowStyle = ProcessWindowStyle.Hidden, CreateNoWindow = true };
        Process.Start(psi);
    }

    private static void TryDelete(string path)
    {
        try { if (File.Exists(path)) File.Delete(path); } catch { }
    }

    private static void Report(Action<string> report, string text)
    {
        if (report != null) report(text);
    }

    internal static Image LoadLogo()
    {
        using (Stream s = Assembly.GetExecutingAssembly().GetManifestResourceStream("logo.png"))
            return s == null ? null : Image.FromStream(s);
    }

    internal static void Launch()
    {
        string exePath = Path.Combine(InstallDir, ExeName);
        if (File.Exists(exePath))
            Process.Start(new ProcessStartInfo(exePath) { WorkingDirectory = InstallDir });
    }
}

/// One-page install form in the shell's One Dark colors.
internal sealed class SetupForm : Form
{
    private readonly Label status;
    private readonly ProgressBar bar;
    private readonly Button action;
    private readonly CheckBox launch;
    private bool installed;

    public SetupForm()
    {
        Text = "Velum Code (GPUI) Setup";
        ClientSize = new Size(560, 330);
        FormBorderStyle = FormBorderStyle.FixedDialog;
        MaximizeBox = false;
        MinimizeBox = false;
        StartPosition = FormStartPosition.CenterScreen;
        BackColor = Color.FromArgb(33, 37, 43);
        ForeColor = Color.FromArgb(171, 178, 191);
        Font = new Font("Segoe UI", 9.5f);
        try { Icon = Icon.ExtractAssociatedIcon(Assembly.GetExecutingAssembly().Location); } catch { }

        var logo = new PictureBox
        {
            Image = Program.LoadLogo(),
            SizeMode = PictureBoxSizeMode.Zoom,
            Location = new Point(28, 36),
            Size = new Size(150, 150),
            BackColor = Color.Transparent,
        };
        Controls.Add(logo);

        var title = new Label
        {
            Text = "Velum Code (GPUI) v" + Program.Version,
            Font = new Font("Segoe UI", 16f, FontStyle.Bold),
            ForeColor = Color.FromArgb(220, 223, 228),
            Location = new Point(205, 44),
            Size = new Size(340, 34),
        };
        Controls.Add(title);

        var blurb = new Label
        {
            Text = "The native GPUI shell for Velum Code. It installs side-by-side " +
                   "with the WebView app, with its own chats, bots and memory — " +
                   "no administrator rights needed.",
            Location = new Point(208, 86),
            Size = new Size(325, 62),
        };
        Controls.Add(blurb);

        launch = new CheckBox
        {
            Text = "Launch Velum Code (GPUI) when finished",
            Checked = true,
            Location = new Point(208, 156),
            Size = new Size(325, 24),
            FlatStyle = FlatStyle.Flat,
        };
        Controls.Add(launch);

        bar = new ProgressBar
        {
            Style = ProgressBarStyle.Marquee,
            MarqueeAnimationSpeed = 28,
            Location = new Point(30, 230),
            Size = new Size(500, 10),
            Visible = false,
        };
        Controls.Add(bar);

        status = new Label { Text = "", Location = new Point(30, 250), Size = new Size(500, 22) };
        Controls.Add(status);

        action = new Button
        {
            Text = "Install",
            Location = new Point(410, 282),
            Size = new Size(120, 34),
            FlatStyle = FlatStyle.Flat,
            BackColor = Color.FromArgb(41, 128, 185),
            ForeColor = Color.White,
        };
        action.FlatAppearance.BorderSize = 0;
        action.Click += OnAction;
        Controls.Add(action);

        var cancel = new Button
        {
            Text = "Close",
            Location = new Point(300, 282),
            Size = new Size(100, 34),
            FlatStyle = FlatStyle.Flat,
            BackColor = Color.FromArgb(44, 49, 58),
            ForeColor = ForeColor,
            DialogResult = DialogResult.Cancel,
        };
        cancel.Click += (s, e) => Close();
        Controls.Add(cancel);
        AcceptButton = action;
        CancelButton = cancel;
    }

    private void OnAction(object sender, EventArgs e)
    {
        if (installed)
        {
            if (launch.Checked) Program.Launch();
            Close();
            return;
        }
        action.Enabled = false;
        bar.Visible = true;
        var worker = new Thread(() =>
        {
            try
            {
                Program.Install(text => BeginInvoke((Action)(() => status.Text = text)));
                BeginInvoke((Action)(() =>
                {
                    installed = true;
                    bar.Visible = false;
                    status.Text = "Installed. You'll find it in the Start menu and on the desktop.";
                    action.Text = "Finish";
                    action.Enabled = true;
                }));
            }
            catch (Exception ex)
            {
                BeginInvoke((Action)(() =>
                {
                    bar.Visible = false;
                    status.Text = "Setup failed: " + ex.Message;
                    action.Text = "Retry";
                    action.Enabled = true;
                }));
            }
        });
        worker.IsBackground = true;
        worker.Start();
    }
}
