using System.Diagnostics;
using System.IO;
using System.Text.Json;
using TaskManagerPlus.Models;

namespace TaskManagerPlus.Services;

/// <summary>
/// Helper mode for a staged update. Runs from the copy the main app started in the admin-only
/// staging folder: validates the manifest again, waits for the old instance to exit, verifies
/// and swaps TaskManagerPlus.exe into place (leaving the replaced file as .old), and relaunches
/// it with its original arguments. Any failure before the relaunch leaves the installed exe as
/// it was; a failed relaunch restores the .old copy.
/// </summary>
public static class UpdateApplyService
{
    private const string ApplyFlag = "--apply-update";
    private const string TargetExeName = "TaskManagerPlus.exe";
    private const int ParentExitTimeoutMs = 60_000;

    /// <summary>Null when this process wasn't started as the update helper; otherwise the exit
    /// code and an error to show before exiting (null on success).</summary>
    public static (int ExitCode, string? Error)? TryRunFromArgs(string[] args)
    {
        int index = Array.IndexOf(args, ApplyFlag);
        if (index < 0) return null;
        if (index + 1 >= args.Length)
            return (2, "The update helper was started without an update manifest path.");
        return Apply(args[index + 1]);
    }

    private static (int ExitCode, string? Error) Apply(string manifestPath)
    {
        try
        {
            if (string.IsNullOrWhiteSpace(manifestPath) || !Path.IsPathFullyQualified(manifestPath))
                return (2, "The update manifest path isn't absolute.");
            manifestPath = Path.GetFullPath(manifestPath);
            if (!AdminDataPaths.IsUnderRoot(manifestPath) || !File.Exists(manifestPath))
                return (2, "The update manifest isn't in the admin-only data folder.");
            if (IsReparsePoint(manifestPath))
                return (2, "The update manifest is a link, not a file.");

            UpdateApplyManifest? manifest;
            try
            {
                manifest = JsonSerializer.Deserialize<UpdateApplyManifest>(File.ReadAllText(manifestPath));
            }
            catch (Exception ex)
            {
                return (2, $"Couldn't read the update manifest ({ex.Message}).");
            }
            if (manifest is null) return (2, "The update manifest was empty.");

            if (string.IsNullOrWhiteSpace(manifest.StagedExePath) || !Path.IsPathFullyQualified(manifest.StagedExePath))
                return (2, "The update manifest's staged path isn't absolute.");
            string stagedPath = Path.GetFullPath(manifest.StagedExePath);
            if (!AdminDataPaths.IsUnderRoot(stagedPath) || !File.Exists(stagedPath))
                return (2, "The staged update isn't in the admin-only data folder.");
            if (IsReparsePoint(stagedPath))
                return (2, "The staged update is a link, not a file.");

            if (string.IsNullOrWhiteSpace(manifest.TargetExePath) || !Path.IsPathFullyQualified(manifest.TargetExePath))
                return (2, "The update manifest's target path isn't absolute.");
            string targetPath = Path.GetFullPath(manifest.TargetExePath);
            if (!Path.GetFileName(targetPath).Equals(TargetExeName, StringComparison.OrdinalIgnoreCase))
                return (2, $"Auto-update can only replace {TargetExeName}.");

            if (!UpdateCheckService.TryNormalizeSha256(manifest.ExpectedSha256, out string expectedSha))
                return (2, "The update manifest's checksum isn't a valid SHA-256 digest.");

            string stagedSha;
            try { stagedSha = UpdateInstallerService.ComputeFileSha256(stagedPath); }
            catch (Exception ex) { return (3, $"Couldn't verify the staged update ({ex.Message})."); }
            if (!UpdateInstallerService.FixedTimeEqualsHex(stagedSha, expectedSha))
                return (3, "The staged update failed SHA-256 verification - nothing was replaced.");

            if (!WaitForParentExit(manifest.ParentPid))
                return (4, "The previous Task Manager Plus instance didn't exit in time, so the update wasn't applied.");

            string newPath = targetPath + ".update-new";
            string oldPath = targetPath + ".old";
            try
            {
                TryDeleteFile(newPath);
                File.Copy(stagedPath, newPath, overwrite: true);
                string newSha = UpdateInstallerService.ComputeFileSha256(newPath);
                if (!UpdateInstallerService.FixedTimeEqualsHex(newSha, expectedSha))
                {
                    TryDeleteFile(newPath);
                    return (3, "The copied update failed SHA-256 verification - nothing was replaced.");
                }
            }
            catch (Exception ex)
            {
                TryDeleteFile(newPath);
                return (5, $"Couldn't prepare the update file ({ex.Message}).");
            }

            try
            {
                SwapIn(newPath, targetPath, oldPath);
            }
            catch (Exception ex)
            {
                TryDeleteFile(newPath);
                return (5, $"Couldn't replace {TargetExeName} ({ex.Message}).");
            }

            try
            {
                var startInfo = new ProcessStartInfo(targetPath) { UseShellExecute = false };
                string[] relaunchArgs = manifest.RelaunchArguments ?? Array.Empty<string>();
                foreach (string arg in relaunchArgs) startInfo.ArgumentList.Add(arg);
                using var started = Process.Start(startInfo);
                if (started is null) throw new InvalidOperationException("Process.Start returned null.");
            }
            catch (Exception ex)
            {
                RestoreOld(oldPath, targetPath);
                return (5, $"The update was installed but the app couldn't restart ({ex.Message}). The previous version was restored.");
            }

            return (0, null);
        }
        catch (Exception ex)
        {
            return (1, ex.Message);
        }
    }

    private static bool WaitForParentExit(int parentPid)
    {
        if (parentPid <= 0 || parentPid == Environment.ProcessId) return true;
        try
        {
            using var parent = Process.GetProcessById(parentPid);
            if (parent.WaitForExit(ParentExitTimeoutMs)) return true;
            return parent.HasExited;
        }
        catch (ArgumentException)
        {
            return true; // already exited
        }
        catch (InvalidOperationException)
        {
            return true; // already exited
        }
        catch
        {
            return false;
        }
    }

    private static void SwapIn(string newPath, string targetPath, string oldPath)
    {
        TryDeleteFile(oldPath);
        try
        {
            if (File.Exists(targetPath))
            {
                File.Replace(newPath, targetPath, oldPath, ignoreMetadataErrors: true);
                return;
            }
            File.Move(newPath, targetPath);
        }
        catch
        {
            // Fallback when File.Replace isn't supported: back up the old file, move the new one
            // in, and put the old one back if the move fails.
            bool movedOriginal = false;
            try
            {
                if (File.Exists(targetPath))
                {
                    TryDeleteFile(oldPath);
                    File.Move(targetPath, oldPath);
                    movedOriginal = true;
                }
                File.Move(newPath, targetPath);
            }
            catch
            {
                if (movedOriginal && !File.Exists(targetPath) && File.Exists(oldPath))
                {
                    try { File.Move(oldPath, targetPath); } catch { /* best-effort restore */ }
                }
                throw;
            }
        }
    }

    private static void RestoreOld(string oldPath, string targetPath)
    {
        try
        {
            if (!File.Exists(oldPath)) return;
            if (File.Exists(targetPath)) File.Delete(targetPath);
            File.Move(oldPath, targetPath);
        }
        catch
        {
            // Best-effort - report the relaunch error, which is what the user needs to see.
        }
    }

    /// <summary>Best-effort removal of the swap leftovers on a normal startup.</summary>
    public static void CleanupOldInstallFiles()
    {
        try
        {
            string? exe = Environment.ProcessPath;
            if (string.IsNullOrWhiteSpace(exe)) return;
            string full = Path.GetFullPath(exe);
            if (!Path.GetFileName(full).Equals(TargetExeName, StringComparison.OrdinalIgnoreCase)) return;
            TryDeleteFile(full + ".old");
            TryDeleteFile(full + ".update-new");
        }
        catch
        {
            // best-effort
        }
    }

    private static bool IsReparsePoint(string path) =>
        (File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0;

    private static void TryDeleteFile(string path)
    {
        try
        {
            if (File.Exists(path)) File.Delete(path);
        }
        catch
        {
            // best-effort
        }
    }
}
