param(
    [Parameter(Mandatory = $true)]
    [string]$Executable,

    [Parameter(Mandatory = $true)]
    [string]$OutputDirectory
)

$ErrorActionPreference = "Stop"
if ($env:GITHUB_ACTIONS -ne "true" -or $env:RUNNER_ENVIRONMENT -ne "github-hosted") {
    throw "This regression matrix installs packages and stops their processes; run it only on a GitHub-hosted disposable Windows runner."
}
New-Item -ItemType Directory -Force -Path $OutputDirectory | Out-Null
$installLogPath = Join-Path $OutputDirectory "packaged-app-install.log"
$summaryPath = Join-Path $OutputDirectory "packaged-app-regression.json"
Remove-Item $installLogPath, $summaryPath -Force -ErrorAction SilentlyContinue

$definitions = @(
    [pscustomobject]@{
        Name = "RoundedTB"
        PackageId = "9MTFTXSJ9M7F"
        Source = "msstore"
        PackagePattern = "RoundedTB"
    },
    [pscustomobject]@{
        Name = "EarTrumpet"
        PackageId = "9NBLGGH516XP"
        Source = "msstore"
        PackagePattern = "EarTrumpet"
    },
    [pscustomobject]@{
        Name = "Files"
        PackageId = "FilesCommunity.Files"
        Source = "winget"
        PackagePattern = "Files"
    },
    [pscustomobject]@{
        Name = "Notepads"
        PackageId = "JackieLiu.NotepadsApp"
        Source = "winget"
        PackagePattern = "Notepads"
    },
    [pscustomobject]@{
        Name = "Calculator"
        PackageId = "9WZDNCRFHVN5"
        Source = "msstore"
        PackagePattern = "Microsoft.WindowsCalculator"
    }
)

function Get-PackagedAppCase {
    param(
        [Parameter(Mandatory = $true)]
        $Definition,

        [string]$InstallOutput
    )

    $package = Get-AppxPackage | Where-Object { $_.Name -match $Definition.PackagePattern } |
        Sort-Object Version -Descending |
        Select-Object -First 1
    if ($null -eq $package) {
        return [ordered]@{
            Name = $Definition.Name
            PackageId = $Definition.PackageId
            Status = "package-not-registered"
            Detail = $InstallOutput
        }
    }

    $startApps = @(
        Get-StartApps | Where-Object {
            $_.AppID.StartsWith("$($package.PackageFamilyName)!", [System.StringComparison]::OrdinalIgnoreCase)
        }
    )
    if ($startApps.Count -eq 0) {
        return [ordered]@{
            Name = $Definition.Name
            PackageId = $Definition.PackageId
            PackageFullName = $package.PackageFullName
            PackageFamilyName = $package.PackageFamilyName
            Status = "no-start-app-aumid"
            Detail = $InstallOutput
        }
    }

    $startApp = $startApps | Where-Object { $_.Name -match $Definition.Name } | Select-Object -First 1
    if ($null -eq $startApp) {
        $startApp = $startApps | Select-Object -First 1
    }
    $applicationId = $startApp.AppID.Substring($startApp.AppID.LastIndexOf("!") + 1)
    $manifest = Get-AppxPackageManifest -Package $package.PackageFullName
    $application = @($manifest.Package.Applications.Application) |
        Where-Object { $_.Id -eq $applicationId } |
        Select-Object -First 1
    if ($null -eq $application -or [string]::IsNullOrWhiteSpace($application.Executable)) {
        return [ordered]@{
            Name = $Definition.Name
            PackageId = $Definition.PackageId
            PackageFullName = $package.PackageFullName
            PackageFamilyName = $package.PackageFamilyName
            Aumid = $startApp.AppID
            Query = $startApp.Name
            Status = "manifest-executable-unavailable"
            Detail = $InstallOutput
        }
    }

    $executablePath = Join-Path $package.InstallLocation $application.Executable
    $processName = [System.IO.Path]::GetFileNameWithoutExtension(
        [System.IO.Path]::GetFileName($application.Executable)
    )
    [ordered]@{
        Name = $Definition.Name
        PackageId = $Definition.PackageId
        PackageFullName = $package.PackageFullName
        PackageFamilyName = $package.PackageFamilyName
        Aumid = $startApp.AppID
        Query = $startApp.Name
        ProcessName = $processName
        Executable = $application.Executable
        BareExecutablePath = if (Test-Path -LiteralPath $executablePath) { $executablePath } else { "" }
        Status = "ready"
        Detail = $InstallOutput
    }
}

$cases = [System.Collections.Generic.List[object]]::new()
foreach ($definition in $definitions) {
    $installOutput = ""
    $existingPackage = Get-AppxPackage | Where-Object { $_.Name -match $definition.PackagePattern } |
        Select-Object -First 1
    if ($null -eq $existingPackage -and ![string]::IsNullOrWhiteSpace($definition.PackageId)) {
        Write-Host "Installing $($definition.Name) from $($definition.Source)."
        $installOutputLines = & winget install `
            --id $definition.PackageId `
            --exact `
            --source $definition.Source `
            --silent `
            --accept-source-agreements `
            --accept-package-agreements `
            --disable-interactivity 2>&1
        $installExitCode = $LASTEXITCODE
        $installOutput = ($installOutputLines | Out-String).Trim()
        Add-Content -LiteralPath $installLogPath -Value "[$($definition.Name)] exit=$installExitCode`n$installOutput`n"
        if ($installExitCode -ne 0) {
            $cases.Add([ordered]@{
                Name = $definition.Name
                PackageId = $definition.PackageId
                Status = "install-unavailable"
                Detail = $installOutput
            })
            continue
        }

        $packageDeadline = (Get-Date).AddSeconds(90)
        do {
            Start-Sleep -Milliseconds 500
            $existingPackage = Get-AppxPackage | Where-Object { $_.Name -match $definition.PackagePattern } |
                Sort-Object Version -Descending |
                Select-Object -First 1
        } while ($null -eq $existingPackage -and (Get-Date) -lt $packageDeadline)
    }

    $case = Get-PackagedAppCase -Definition $definition -InstallOutput $installOutput
    $cases.Add($case)
}

$readyCases = @($cases | Where-Object { $_.Status -eq "ready" })
Write-Host "Packaged app cases: ready=$($readyCases.Count), unavailable=$($cases.Count - $readyCases.Count)."
if ($readyCases.Count -eq 0) {
    $cases | ConvertTo-Json -Depth 6 | Set-Content -Encoding utf8 -LiteralPath $summaryPath
    throw "No requested packaged app registered an AppsFolder AUMID; see $summaryPath."
}

$bareExecutableCases = @(
    $readyCases | Where-Object { ![string]::IsNullOrWhiteSpace($_.BareExecutablePath) }
)
foreach ($case in $readyCases) {
    $caseOutputDirectory = Join-Path $OutputDirectory $case.Name
    New-Item -ItemType Directory -Force -Path $caseOutputDirectory | Out-Null
    try {
        $existingProcesses = @(Get-Process -Name $case.ProcessName -ErrorAction SilentlyContinue)
        foreach ($existingProcess in $existingProcesses) {
            Stop-Process -Id $existingProcess.Id -Force -ErrorAction SilentlyContinue
        }
        if ($existingProcesses.Count -gt 0) {
            $processExitDeadline = (Get-Date).AddSeconds(10)
            do {
                Start-Sleep -Milliseconds 200
                $existingProcesses = @(Get-Process -Name $case.ProcessName -ErrorAction SilentlyContinue)
            } while ($existingProcesses.Count -gt 0 -and (Get-Date) -lt $processExitDeadline)
            if ($existingProcesses.Count -gt 0) {
                throw "$($case.Name) process did not exit before the isolated AUMID launch probe."
            }
        }

        $captureParameters = @{
            Executable = $Executable
            OutputDirectory = $caseOutputDirectory
            PackagedAppLaunchSmoke = $true
            PackagedAppQuery = $case.Query
            PackagedAppUserModelId = $case.Aumid
            PackagedAppProcessName = $case.ProcessName
        }
        if (![string]::IsNullOrWhiteSpace($case.BareExecutablePath)) {
            $captureParameters.PackagedAppBareExecutablePath = $case.BareExecutablePath
        }
        Write-Host "Testing $($case.Name): aumid=$($case.Aumid), process=$($case.ProcessName), bare_exe_shortcut=$(![string]::IsNullOrWhiteSpace($case.BareExecutablePath))."
        & (Join-Path $PSScriptRoot "capture-mica.ps1") @captureParameters
        $case.TestStatus = "passed"
    }
    catch {
        $case.TestStatus = "failed"
        $case.TestError = $_.Exception.Message
        Write-Error -Message "$($case.Name) regression failed: $($case.TestError)" -ErrorAction Continue
    }
    finally {
        Get-Process -Name $case.ProcessName -ErrorAction SilentlyContinue |
            Stop-Process -Force -ErrorAction SilentlyContinue
    }
}

$cases | ConvertTo-Json -Depth 6 | Set-Content -Encoding utf8 -LiteralPath $summaryPath
$unavailableCount = @($cases | Where-Object { $_.Status -ne "ready" }).Count
$failedCount = @($readyCases | Where-Object { $_.TestStatus -ne "passed" }).Count
if ($failedCount -gt 0 -or $bareExecutableCases.Count -eq 0) {
    throw "Packaged app regression matrix incomplete: unavailable=$unavailableCount, failed=$failedCount, bare-executable-shortcut-cases=$($bareExecutableCases.Count); see $summaryPath."
}
Write-Host "Packaged app regression probes passed for available apps: apps=$($readyCases.Count), unavailable=$unavailableCount, bare-executable-shortcut-cases=$($bareExecutableCases.Count). See $summaryPath for per-app status."
$global:LASTEXITCODE = 0
