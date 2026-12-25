using System.Net.Http;
using System.Reflection;
using System.Text.Json;
using System.Text.RegularExpressions;
using TaskManagerPlus.Models;

namespace TaskManagerPlus.Services;

/// <summary>
/// Read-only check against GitHub's Releases API for a newer release of this app. One GET to
/// api.github.com/repos/MasstarVT/TaskManagerPlus/releases/latest, compared against this build's
/// own assembly version, and it returns the release metadata UpdateInstallerService needs to
/// download and verify the TaskManagerPlus.exe asset. GitHub rejects requests with no User-Agent,
/// so this app's name + version doubles as that string.
///
/// Best-effort: offline mode returns Offline without touching the network; connectivity, rate
/// limits (60 unauthenticated requests/hour per IP) and malformed responses return Failed so a
/// manual check can say so, while the automatic startup check stays quiet.
/// </summary>
public static class UpdateCheckService
{
    public const string ApiUrl = "https://api.github.com/repos/MasstarVT/TaskManagerPlus/releases/latest";
    public const string ReleasesPageUrl = "https://github.com/MasstarVT/TaskManagerPlus/releases/latest";
    private const string ExeAssetName = "TaskManagerPlus.exe";
    private const string ChecksumAssetName = "TaskManagerPlus.exe.sha256";
    private static readonly HttpClient Http = BuildClient();

    public static Version CurrentVersion =>
        Assembly.GetExecutingAssembly().GetName().Version ?? new Version(0, 0, 0, 0);

    public static string FormatVersion(Version version) =>
        version.Revision > 0 ? version.ToString(4) : version.ToString(3);

    private static HttpClient BuildClient()
    {
        var client = new HttpClient { Timeout = TimeSpan.FromSeconds(10) };
        client.DefaultRequestHeaders.UserAgent.ParseAdd($"TaskManagerPlus/{FormatVersion(CurrentVersion)}");
        client.DefaultRequestHeaders.Accept.ParseAdd("application/vnd.github+json");
        return client;
    }

    public static async Task<UpdateCheckResult> CheckLatestReleaseAsync()
    {
        // #999: Offline mode hard-disables this call, including the automatic once-at-startup
        // check AppUpdateViewModel fires - see NetworkActivityCatalogService's remarks.
        if (UiPreferencesService.Load().OfflineMode)
            return new UpdateCheckResult(UpdateCheckStatus.Offline, null);
        try
        {
            using var response = await Http.GetAsync(ApiUrl);
            if (!response.IsSuccessStatusCode)
                return new UpdateCheckResult(UpdateCheckStatus.Failed, null);

            await using var stream = await response.Content.ReadAsStreamAsync();
            using var doc = await JsonDocument.ParseAsync(stream);
            var root = doc.RootElement;

            string? tag = root.TryGetProperty("tag_name", out var tagEl) ? tagEl.GetString() : null;
            var latest = ParseVersion(tag);
            var current = CurrentVersion;
            if (latest is null) return new UpdateCheckResult(UpdateCheckStatus.Failed, null);
            if (latest <= current) return new UpdateCheckResult(UpdateCheckStatus.UpToDate, null);

            string? htmlUrl = root.TryGetProperty("html_url", out var urlEl) ? urlEl.GetString() : null;
            if (string.IsNullOrWhiteSpace(htmlUrl)) htmlUrl = ReleasesPageUrl;

            string? assetName = null, assetUrl = null, checksumUrl = null, expectedSha256 = null;
            long assetSizeBytes = 0;
            if (root.TryGetProperty("assets", out var assetsEl) && assetsEl.ValueKind == JsonValueKind.Array)
            {
                foreach (var asset in assetsEl.EnumerateArray())
                {
                    if (asset.ValueKind != JsonValueKind.Object) continue;
                    string? name = asset.TryGetProperty("name", out var nameEl) ? nameEl.GetString() : null;
                    if (string.IsNullOrWhiteSpace(name)) continue;

                    if (assetName is null && name.Equals(ExeAssetName, StringComparison.OrdinalIgnoreCase))
                    {
                        assetName = name;
                        assetUrl = asset.TryGetProperty("browser_download_url", out var exeUrlEl) ? exeUrlEl.GetString() : null;
                        assetSizeBytes = asset.TryGetProperty("size", out var sizeEl) && sizeEl.TryGetInt64(out long size) && size > 0
                            ? size
                            : 0;
                        if (asset.TryGetProperty("digest", out var digestEl)
                            && digestEl.GetString() is { } digest
                            && TryNormalizeSha256(digest, out string normalized))
                            expectedSha256 = normalized;
                    }
                    else if (checksumUrl is null && name.Equals(ChecksumAssetName, StringComparison.OrdinalIgnoreCase))
                    {
                        checksumUrl = asset.TryGetProperty("browser_download_url", out var sumUrlEl) ? sumUrlEl.GetString() : null;
                    }
                }
            }

            if (assetName is null)
            {
                assetUrl = null;
                checksumUrl = null;
                expectedSha256 = null;
                assetSizeBytes = 0;
            }

            var release = new UpdateRelease(latest, tag!, htmlUrl!, assetName, assetUrl, assetSizeBytes, checksumUrl, expectedSha256);
            return new UpdateCheckResult(UpdateCheckStatus.UpdateAvailable, release);
        }
        catch
        {
            return new UpdateCheckResult(UpdateCheckStatus.Failed, null);
        }
    }

    /// <summary>Release tags must be a dotted version ("1.4.0", "v1.4.0", "1.4.0.1"); anything else
    /// is rejected rather than guessed at. Missing 4th component becomes 0 to match AssemblyVersion.</summary>
    private static Version? ParseVersion(string? tag)
    {
        if (string.IsNullOrWhiteSpace(tag)) return null;
        var match = Regex.Match(tag.Trim(), @"^[vV]?(\d+)\.(\d+)\.(\d+)(?:\.(\d+))?$");
        if (!match.Success) return null;

        if (!int.TryParse(match.Groups[1].Value, out int major)
            || !int.TryParse(match.Groups[2].Value, out int minor)
            || !int.TryParse(match.Groups[3].Value, out int build))
            return null;
        int revision = 0;
        if (match.Groups[4].Success && !int.TryParse(match.Groups[4].Value, out revision))
            return null;
        return new Version(major, minor, build, revision);
    }

    /// <summary>Accepts a bare 64-hex SHA-256 digest or one prefixed with "sha256:" (GitHub asset
    /// digests and the release workflow's checksum file both use these shapes) and returns the
    /// lowercase hex string.</summary>
    internal static bool TryNormalizeSha256(string? text, out string normalized)
    {
        normalized = string.Empty;
        if (string.IsNullOrWhiteSpace(text)) return false;
        string s = text.Trim().TrimStart('\uFEFF').TrimStart();
        if (s.StartsWith("sha256:", StringComparison.OrdinalIgnoreCase))
            s = s["sha256:".Length..].TrimStart();
        if (s.Length < 64) return false;

        string candidate = s[..64];
        foreach (char c in candidate)
        {
            if (!Uri.IsHexDigit(c)) return false;
        }
        normalized = candidate.ToLowerInvariant();
        return true;
    }
}
