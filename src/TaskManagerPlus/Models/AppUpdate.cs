namespace TaskManagerPlus.Models;

public enum UpdateCheckStatus
{
    UpdateAvailable,
    UpToDate,
    Offline,
    Failed,
}

/// <summary>One GitHub release that is newer than this build, with the download/checksum
/// locations UpdateInstallerService needs. Asset fields are null when the release doesn't
/// publish a matching TaskManagerPlus.exe so the UI can fall back to the release page.</summary>
public sealed record UpdateRelease(
    Version Version,
    string TagName,
    string HtmlUrl,
    string? AssetName,
    string? AssetUrl,
    long AssetSizeBytes,
    string? ChecksumUrl,
    string? ExpectedSha256);

public sealed record UpdateCheckResult(UpdateCheckStatus Status, UpdateRelease? Release);

/// <summary>Written to the admin-only staging folder for the helper process (UpdateApplyService)
/// so it can swap the staged exe in after the current instance exits and relaunch it.</summary>
public sealed record UpdateApplyManifest(
    int ParentPid,
    string StagedExePath,
    string TargetExePath,
    string ExpectedSha256,
    string[] RelaunchArguments);
