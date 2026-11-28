param(
    [Parameter(Mandatory)]
    [string]$Installer,
    [Parameter(Mandatory)]
    [string]$Version
)

$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or
    $env:WILLOW_QA_RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows') {
    throw 'This test requires a disposable GitHub-hosted Windows runner.'
}

$temporaryRoot = (Resolve-Path -LiteralPath $env:RUNNER_TEMP).Path
$sample = Join-Path $temporaryRoot ('willow-smoke-' + [guid]::NewGuid().ToString('N'))
$destination = Join-Path $sample 'Willow Install'
$profile = Join-Path $sample 'WebView2'
$database = Join-Path ([Environment]::GetFolderPath('ApplicationData')) 'io.github.puchenhui.willow\tokbar.db'
if (Test-Path -LiteralPath $database) {
    throw 'Expected a fresh account with no Willow database.'
}
New-Item -ItemType Directory -Path $sample | Out-Null

$install = [Diagnostics.ProcessStartInfo]::new()
$install.FileName = (Resolve-Path -LiteralPath $Installer).Path
$install.Arguments = "/S /NS /D=$destination"
$install.UseShellExecute = $false
$install.WindowStyle = 'Hidden'
$installation = [Diagnostics.Process]::Start($install)
try {
    if (!$installation.WaitForExit(180000)) {
        throw 'NSIS install timed out.'
    }
    if ($installation.ExitCode -ne 0) {
        throw "NSIS exited with $($installation.ExitCode)."
    }
} finally {
    if (!$installation.HasExited) {
        $installation.Kill()
    }
    $installation.Dispose()
}

$executable = Get-Item -LiteralPath (Join-Path $destination 'Willow.exe')
if ($executable.VersionInfo.ProductVersion -ne $Version) {
    throw "Unexpected product version $($executable.VersionInfo.ProductVersion)."
}
$launch = [Diagnostics.ProcessStartInfo]::new()
$launch.FileName = $executable.FullName
$launch.WorkingDirectory = $destination
$launch.UseShellExecute = $false
$launch.WindowStyle = 'Hidden'
$launch.EnvironmentVariables['WEBVIEW2_USER_DATA_FOLDER'] = $profile
$application = [Diagnostics.Process]::Start($launch)
try {
    $deadline = [DateTime]::UtcNow.AddSeconds(60)
    do {
        if ($application.HasExited) {
            throw "Willow exited during launch with $($application.ExitCode)."
        }
        $children = @(Get-CimInstance Win32_Process -Filter (
            "ParentProcessId=$($application.Id) AND Name='msedgewebview2.exe'"
        ))
        if ($children.Count -gt 0 -and
            (Test-Path -LiteralPath $database) -and
            (Test-Path -LiteralPath $profile)) {
            if ($application.WaitForExit(5000)) {
                throw "Willow exited after initialization with $($application.ExitCode)."
            }
            Write-Output "NSIS installed version $Version, created a database and started WebView2."
            return
        }
        Start-Sleep -Milliseconds 500
    } while ([DateTime]::UtcNow -lt $deadline)
    throw 'Willow did not finish native initialization within 60 seconds.'
} finally {
    if (!$application.HasExited) {
        $application.Kill()
        $null = $application.WaitForExit(10000)
    }
    $application.Dispose()
}
