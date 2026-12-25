using System.IO;
using System.Net.Http;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text;
using System.Text.Json;
using TaskManagerPlus.Models;

namespace TaskManagerPlus.Services;

public sealed record UpdateStageResult(UpdateApplyManifest? Manifest, string? Error);

/// <summary>
/// Downloads and verifies a release's TaskManagerPlus.exe into an admin-only staging folder
/// (AdminDataPaths, because this app runs elevated and a user-writable stage could be swapped
/// between verification and install), then starts a copy of this app as the update helper.
/// Only absolute HTTPS GitHub URLs are accepted, redirect targets included, and the SHA-256
/// digest must match before anything is staged as ready.
/// </summary>
public static class UpdateInstallerService
{
    private const long MaxDownloadBytes = 512L * 1024 * 1024;
    private const int MaxChecksumBytes = 4096;
    private const string TargetExeName = "TaskManagerPlus.exe";
    private static readonly HttpClient Http = BuildClient();

    /// <summary>Single-file bundles report an empty assembly Location; framework-dependent local
    /// builds don't, and copying only their apphost as the helper would fail to start (its .dll and
    /// runtimeconfig sit beside it), so install is limited to the published single-file build.</summary>
#pragma warning disable IL3000 // Assembly.Location is deliberately the single-file detector.
    public static bool CanSelfApply => string.IsNullOrEmpty(typeof(UpdateInstallerService).Assembly.Location);
#pragma warning restore IL3000

    private static HttpClient BuildClient()
    {
        var handler = new HttpClientHandler { AllowAutoRedirect = true, MaxAutomaticRedirections = 5 };
        var client = new HttpClient(handler) { Timeout = TimeSpan.FromMinutes(10) };
        client.DefaultRequestHeaders.UserAgent.ParseAdd(
            $"TaskManagerPlus/{UpdateCheckService.FormatVersion(UpdateCheckService.CurrentVersion)}");
        return client;
    }

    public static async Task<UpdateStageResult> DownloadAndStageAsync(
        UpdateRelease release, IProgress<double>? progress, CancellationToken ct = default)
    {
        if (UiPreferencesService.Load().OfflineMode)
            return new UpdateStageResult(null, "Offline mode is on - update downloads are disabled.");

        if (!IsAllowedReleaseUrl(release.AssetUrl))
            return new UpdateStageResult(null, "This release doesn't have a downloadable TaskManagerPlus.exe asset.");

        if (!CanSelfApply)
            return new UpdateStageResult(null, "Auto-update installation requires the single-file TaskManagerPlus.exe from the GitHub release. Use View release to download it.");

        string? processPath = Environment.ProcessPath;
        if (string.IsNullOrWhiteSpace(processPath)
            || !Path.GetFileName(processPath).Equals(TargetExeName, StringComparison.OrdinalIgnoreCase))
            return new UpdateStageResult(null, "Auto-update can only replace a running TaskManagerPlus.exe.");
        string targetExePath = Path.GetFullPath(processPath);

        if (release.AssetSizeBytes > MaxDownloadBytes)
            return new UpdateStageResult(null, "The update download is larger than the 512 MB limit.");
        if (string.IsNullOrWhiteSpace(release.ExpectedSha256) && string.IsNullOrWhiteSpace(release.ChecksumUrl))
            return new UpdateStageResult(null, "This release doesn't publish a SHA-256 checksum for its TaskManagerPlus.exe asset.");

        DirectoryInfo? stageDir = AdminDataPaths.CreatePrivateTempDirectory("update", out string? dirError);
        if (stageDir is null)
            return new UpdateStageResult(null, $"Couldn't create an admin-only update staging folder: {dirError ?? "unknown error"}");

        try
        {
            string expectedSha256;
            if (UpdateCheckService.TryNormalizeSha256(release.ExpectedSha256, out string normalized))
            {
                expectedSha256 = normalized;
            }
            else if (!IsAllowedReleaseUrl(release.ChecksumUrl))
            {
                return Fail(stageDir, "The release's checksum URL is missing or not a GitHub HTTPS URL.");
            }
            else
            {
                var (checksumText, checksumError) = await FetchChecksumAsync(release.ChecksumUrl!, ct);
                if (checksumError is not null) return Fail(stageDir, checksumError);
                if (!UpdateCheckService.TryNormalizeSha256(checksumText, out normalized))
                    return Fail(stageDir, "The release's checksum file didn't contain a valid SHA-256 digest.");
                expectedSha256 = normalized;
            }

            string stagedPath = Path.Combine(stageDir.FullName, TargetExeName);
            var (downloadError, downloadedSha256) = await DownloadToFileAsync(release, stagedPath, progress, ct);
            if (downloadError is not null) return Fail(stageDir, downloadError);
            if (!FixedTimeEqualsHex(downloadedSha256, expectedSha256))
                return Fail(stageDir, "The downloaded update failed SHA-256 verification.");

            string[] relaunchArguments = Environment.GetCommandLineArgs().Skip(1).ToArray();
            var manifest = new UpdateApplyManifest(
                Environment.ProcessId,
                stagedPath,
                targetExePath,
                expectedSha256,
                relaunchArguments);
            return new UpdateStageResult(manifest, null);
        }
        catch (Exception ex)
        {
            AdminDataPaths.TryDelete(stageDir);
            return new UpdateStageResult(null,
                ex is OperationCanceledException ? "The update download was canceled." : ex.Message);
        }
    }

    /// <summary>Copies the running exe into the staging folder as TaskManagerPlusUpdater.exe, writes
    /// the manifest beside it, and starts it with --apply-update. The updater validates the
    /// manifest again and does the swap after this instance exits. False with a reason on failure.</summary>
    public static bool LaunchApply(UpdateApplyManifest manifest, out string? error)
    {
        error = null;
        try
        {
            if (!CanSelfApply)
            {
                error = "Auto-update installation requires the packaged single-file TaskManagerPlus.exe build.";
                return false;
            }
            string? currentExe = Environment.ProcessPath;
            if (string.IsNullOrWhiteSpace(currentExe)
                || !Path.GetFileName(currentExe).Equals(TargetExeName, StringComparison.OrdinalIgnoreCase))
            {
                error = "Auto-update can only be applied from a running TaskManagerPlus.exe.";
                return false;
            }
            if (string.IsNullOrWhiteSpace(manifest.TargetExePath)
                || !Path.IsPathFullyQualified(manifest.TargetExePath)
                || !Path.GetFileName(manifest.TargetExePath).Equals(TargetExeName, StringComparison.OrdinalIgnoreCase))
            {
                error = "The update target isn't a TaskManagerPlus.exe path.";
                return false;
            }
            if (string.IsNullOrWhiteSpace(manifest.StagedExePath)
                || !Path.IsPathFullyQualified(manifest.StagedExePath)
                || !Path.GetFileName(manifest.StagedExePath).Equals(TargetExeName, StringComparison.OrdinalIgnoreCase)
                || !AdminDataPaths.IsUnderRoot(manifest.StagedExePath))
            {
                error = "The staged update isn't in the admin-only data folder.";
                return false;
            }
            if (!File.Exists(manifest.StagedExePath))
            {
                error = "The staged update file is missing.";
                return false;
            }
            if (!UpdateCheckService.TryNormalizeSha256(manifest.ExpectedSha256, out _))
            {
                error = "The update manifest's checksum isn't a valid SHA-256 digest.";
                return false;
            }

            string stagingDir = Path.GetDirectoryName(Path.GetFullPath(manifest.StagedExePath))!;
            string updaterExe = Path.Combine(stagingDir, "TaskManagerPlusUpdater.exe");
            string manifestPath = Path.Combine(stagingDir, "update-manifest.json");

            File.Copy(Path.GetFullPath(currentExe), updaterExe, overwrite: true);
            // Files created under the admin-only folder can still be owned by the user account on
            // some policies, which makes StartTrustedExecutable refuse them - own it by Administrators.
            EnsureAdminOwned(updaterExe);
            string json = JsonSerializer.Serialize(manifest, new JsonSerializerOptions { WriteIndented = true });
            File.WriteAllText(manifestPath, json);

            string? launchError = SafeLaunchService.StartTrustedExecutable(
                updaterExe, $"--apply-update \"{manifestPath}\"");
            if (launchError is not null)
            {
                error = launchError;
                return false;
            }
            return true;
        }
        catch (Exception ex)
        {
            error = ex.Message;
            return false;
        }
    }

    private static void EnsureAdminOwned(string path)
    {
        var info = new FileInfo(path);
        var security = info.GetAccessControl(AccessControlSections.Access | AccessControlSections.Owner);
        security.SetOwner(new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null));
        info.SetAccessControl(security);
    }

    private static UpdateStageResult Fail(DirectoryInfo stageDir, string error)
    {
        AdminDataPaths.TryDelete(stageDir);
        return new UpdateStageResult(null, error);
    }

    private static bool IsAllowedReleaseUrl(string? url)
    {
        if (string.IsNullOrWhiteSpace(url)) return false;
        if (!Uri.TryCreate(url, UriKind.Absolute, out var uri)) return false;
        if (uri.Scheme != Uri.UriSchemeHttps) return false;
        if (!string.IsNullOrEmpty(uri.UserInfo)) return false;
        string host = uri.Host;
        return host.Equals("github.com", StringComparison.OrdinalIgnoreCase)
            || host.EndsWith(".githubusercontent.com", StringComparison.OrdinalIgnoreCase);
    }

    private static string? ValidateFinalResponseUri(HttpResponseMessage response)
    {
        Uri? finalUri = response.RequestMessage?.RequestUri;
        if (finalUri is null || !IsAllowedReleaseUrl(finalUri.AbsoluteUri))
            return $"The download redirected to an untrusted host ({finalUri?.Host ?? "unknown"}).";
        return null;
    }

    private static async Task<(string? Text, string? Error)> FetchChecksumAsync(string url, CancellationToken ct)
    {
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(ct);
        timeout.CancelAfter(TimeSpan.FromSeconds(15));
        using var response = await Http.GetAsync(url, HttpCompletionOption.ResponseHeadersRead, timeout.Token);
        if (!response.IsSuccessStatusCode)
            return (null, $"The checksum download failed (HTTP {(int)response.StatusCode}).");
        if (ValidateFinalResponseUri(response) is { } uriError)
            return (null, uriError);
        if (response.Content.Headers.ContentLength is > MaxChecksumBytes)
            return (null, "The checksum file is larger than 4 KB.");

        await using var stream = await response.Content.ReadAsStreamAsync(timeout.Token);
        byte[] buffer = new byte[MaxChecksumBytes + 1];
        int totalRead = 0;
        while (totalRead < buffer.Length)
        {
            int read = await stream.ReadAsync(buffer.AsMemory(totalRead, buffer.Length - totalRead), timeout.Token);
            if (read == 0) break;
            totalRead += read;
        }
        if (totalRead > MaxChecksumBytes)
            return (null, "The checksum file is larger than 4 KB.");
        return (Encoding.UTF8.GetString(buffer, 0, totalRead), null);
    }

    private static async Task<(string? Error, string Sha256)> DownloadToFileAsync(
        UpdateRelease release, string destinationPath, IProgress<double>? progress, CancellationToken ct)
    {
        using var response = await Http.GetAsync(release.AssetUrl, HttpCompletionOption.ResponseHeadersRead, ct);
        if (!response.IsSuccessStatusCode)
            return ($"The update download failed (HTTP {(int)response.StatusCode}).", string.Empty);
        if (ValidateFinalResponseUri(response) is { } uriError)
            return (uriError, string.Empty);

        long? contentLength = response.Content.Headers.ContentLength;
        if (contentLength is > MaxDownloadBytes)
            return ("The update download is larger than the 512 MB limit.", string.Empty);
        long total = release.AssetSizeBytes > 0 ? release.AssetSizeBytes : contentLength ?? 0;

        await using var source = await response.Content.ReadAsStreamAsync(ct);
        using var hash = IncrementalHash.CreateHash(HashAlgorithmName.SHA256);
        await using (var destination = new FileStream(
            destinationPath, FileMode.CreateNew, FileAccess.Write, FileShare.None, 81920, useAsync: true))
        {
            byte[] buffer = new byte[81920];
            long written = 0;
            int read;
            while ((read = await source.ReadAsync(buffer, ct)) > 0)
            {
                written += read;
                if (written > MaxDownloadBytes)
                    return ("The update download exceeded the 512 MB limit.", string.Empty);
                await destination.WriteAsync(buffer.AsMemory(0, read), ct);
                hash.AppendData(buffer, 0, read);
                if (total > 0) progress?.Report(Math.Min(1d, written / (double)total));
            }
        }

        progress?.Report(1d);
        return (null, Convert.ToHexString(hash.GetHashAndReset()).ToLowerInvariant());
    }

    internal static string ComputeFileSha256(string path)
    {
        using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read);
        return Convert.ToHexString(SHA256.HashData(stream)).ToLowerInvariant();
    }

    internal static bool FixedTimeEqualsHex(string actualHex, string expectedHex)
    {
        try
        {
            byte[] actual = Convert.FromHexString(actualHex);
            byte[] expected = Convert.FromHexString(expectedHex);
            return actual.Length == expected.Length && CryptographicOperations.FixedTimeEquals(actual, expected);
        }
        catch (FormatException)
        {
            return false;
        }
    }
}
