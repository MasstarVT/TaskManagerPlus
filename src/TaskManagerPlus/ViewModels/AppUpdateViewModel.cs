using System.Windows;
using TaskManagerPlus.Common;
using TaskManagerPlus.Models;
using TaskManagerPlus.Services;

namespace TaskManagerPlus.ViewModels;

/// <summary>
/// State for the GitHub Releases update check, download and restart flow. Owns its state machine
/// (Idle/Checking/UpToDate/Available/Downloading/ReadyToRestart/Failed) so the banner and the
/// Settings drawer both render from the same fields. Takes the shared UiPreferences instance and a
/// save callback from MainViewModel so toggling the startup check never writes a stale copy of the
/// preferences file over MainViewModel's.
/// </summary>
public sealed class AppUpdateViewModel : ObservableObject
{
    private enum UpdateState { Idle, Checking, UpToDate, Available, Downloading, ReadyToRestart, Failed }

    private readonly UiPreferences _preferences;
    private readonly Action _savePreferences;

    private UpdateState _state = UpdateState.Idle;
    private UpdateRelease? _release;
    private UpdateApplyManifest? _manifest;
    private string _statusText = string.Empty;
    private string? _bannerText;
    private bool _restartRequested;

    public AppUpdateViewModel(UiPreferences preferences, Action savePreferences)
    {
        _preferences = preferences;
        _savePreferences = savePreferences;

        CheckForUpdatesCommand = new AsyncRelayCommand(() => CheckAsync(manual: true), () => CanCheck);
        InstallUpdateCommand = new AsyncRelayCommand(InstallAsync, () => CanInstall);
        RestartToApplyCommand = new RelayCommand(RestartToApply, () => CanRestart);
        OpenReleaseUrlCommand = new RelayCommand(OpenReleaseUrl);
    }

    public AsyncRelayCommand CheckForUpdatesCommand { get; }
    public AsyncRelayCommand InstallUpdateCommand { get; }
    public RelayCommand RestartToApplyCommand { get; }
    public RelayCommand OpenReleaseUrlCommand { get; }

    public bool AutoUpdateCheckEnabled
    {
        get => _preferences.AutoUpdateCheck;
        set
        {
            if (_preferences.AutoUpdateCheck == value) return;
            _preferences.AutoUpdateCheck = value;
            _savePreferences();
            OnPropertyChanged();
        }
    }

    public string VersionText =>
        $"Installed version: {UpdateCheckService.FormatVersion(UpdateCheckService.CurrentVersion)}";

    public string StatusText
    {
        get => _statusText;
        private set => SetProperty(ref _statusText, value);
    }

    public string? BannerText
    {
        get => _bannerText;
        private set => SetProperty(ref _bannerText, value);
    }

    public bool CanInstall =>
        UpdateInstallerService.CanSelfApply
        && _state is UpdateState.Available or UpdateState.Failed
        && _release is { } release
        && HasInstallableAsset(release);

    public bool CanRestart =>
        _state == UpdateState.ReadyToRestart && _manifest is not null && !_restartRequested;

    public bool CanCheck => _state is not UpdateState.Checking and not UpdateState.Downloading and not UpdateState.ReadyToRestart;

    public bool IsBusy => _state is UpdateState.Checking or UpdateState.Downloading;

    /// <summary>Fire-and-forget startup check; quiet unless a newer release exists.</summary>
    public void StartAutomaticCheckIfEnabled()
    {
        if (!_preferences.AutoUpdateCheck) return;
        _ = CheckAsync(manual: false);
    }

    private async Task CheckAsync(bool manual)
    {
        if (_state is UpdateState.Checking or UpdateState.Downloading or UpdateState.ReadyToRestart) return;

        _release = null;
        _manifest = null;
        SetState(UpdateState.Checking);
        if (manual)
        {
            BannerText = null;
            StatusText = "Checking for updates...";
        }

        UpdateCheckResult result;
        try
        {
            result = await UpdateCheckService.CheckLatestReleaseAsync();
        }
        catch (Exception)
        {
            result = new UpdateCheckResult(UpdateCheckStatus.Failed, null);
        }

        switch (result.Status)
        {
            case UpdateCheckStatus.UpdateAvailable when result.Release is { } release:
                _release = release;
                SetState(UpdateState.Available);
                string available = $"A newer version is available: {release.TagName}";
                BannerText = available;
                StatusText = available;
                break;
            case UpdateCheckStatus.UpToDate:
                SetState(UpdateState.UpToDate);
                BannerText = null;
                if (manual) StatusText = "You're up to date.";
                break;
            case UpdateCheckStatus.Offline:
                SetState(UpdateState.Idle);
                BannerText = null;
                if (manual) StatusText = "Offline mode is on - update checks and downloads are disabled.";
                break;
            default:
                SetState(UpdateState.Failed);
                BannerText = null;
                if (manual) StatusText = "Couldn't check for updates. Check your connection and try again.";
                break;
        }
    }

    private async Task InstallAsync()
    {
        if (!CanInstall || _release is not { } release) return;

        _manifest = null;
        SetState(UpdateState.Downloading);
        StatusText = "Downloading update... 0%";
        BannerText = StatusText;

        var progress = new Progress<double>(p =>
        {
            if (_state != UpdateState.Downloading) return;
            string text = $"Downloading update... {(int)Math.Round(p * 100)}%";
            StatusText = text;
            BannerText = text;
        });

        UpdateStageResult result;
        try
        {
            result = await UpdateInstallerService.DownloadAndStageAsync(release, progress);
        }
        catch (Exception ex)
        {
            result = new UpdateStageResult(null, ex.Message);
        }

        if (result.Manifest is null)
        {
            SetState(UpdateState.Failed);
            string message = $"Update download failed: {result.Error ?? "unknown error"}";
            StatusText = message;
            BannerText = message;
            return;
        }

        _manifest = result.Manifest;
        SetState(UpdateState.ReadyToRestart);
        string ready = $"Update {release.TagName} is ready. Restart to finish installing.";
        StatusText = ready;
        BannerText = ready;
    }

    private void RestartToApply()
    {
        if (!CanRestart || _manifest is not { } manifest) return;
        if (!UpdateInstallerService.LaunchApply(manifest, out string? error))
        {
            string message = $"Couldn't start the updater: {error ?? "unknown error"}";
            StatusText = message;
            BannerText = message;
            return;
        }

        _restartRequested = true;
        OnPropertyChanged(nameof(CanRestart));
        RestartToApplyCommand.RaiseCanExecuteChanged();
        Application.Current.Shutdown();
    }

    private void OpenReleaseUrl()
    {
        string url = _release is { } release && !string.IsNullOrWhiteSpace(release.HtmlUrl)
            ? release.HtmlUrl
            : UpdateCheckService.ReleasesPageUrl;
        // Couldn't open the browser: the link is copied instead and the banner says so.
        if (ExternalLinkService.OpenUrlOrCopy(url) is { } fallback)
        {
            StatusText = fallback;
            BannerText = fallback;
        }
    }

    private static bool HasInstallableAsset(UpdateRelease release) =>
        !string.IsNullOrWhiteSpace(release.AssetUrl)
        && (!string.IsNullOrWhiteSpace(release.ExpectedSha256) || !string.IsNullOrWhiteSpace(release.ChecksumUrl));

    private void SetState(UpdateState state)
    {
        _state = state;
        OnPropertyChanged(nameof(CanInstall));
        OnPropertyChanged(nameof(CanRestart));
        OnPropertyChanged(nameof(CanCheck));
        OnPropertyChanged(nameof(IsBusy));
        CheckForUpdatesCommand.RaiseCanExecuteChanged();
        InstallUpdateCommand.RaiseCanExecuteChanged();
        RestartToApplyCommand.RaiseCanExecuteChanged();
    }
}
