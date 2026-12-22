# WinGet packaging

Flux Launcher is prepared for submission to the [Windows Package Manager Community Repository](https://github.com/microsoft/winget-pkgs). The Community Repository requires a multi-file manifest set, a stable version-specific installer URL, an installer SHA256, and unattended installation support.

The checked-in `manifests/l/lvxingqi/FluxLauncherCN/0.1.0/` directory is a historical seed for the initial stable `v0.1.0`, not the current release manifest. For each stable release, generate a version-specific manifest set with the release version, stable tag, and SHA256 of the published installer. It uses the package identity `lvxingqi.FluxLauncherCN` consistently in the directory, filenames, and YAML identifiers. A WinGet submission PR should contain only the three manifest files for one package version.

To generate a manifest set for a future stable release on a Windows runner:

```powershell
$hash = (Get-FileHash .\FluxLauncherCN-Setup.exe -Algorithm SHA256).Hash
.\scripts\generate-winget-manifest.ps1 `
  -Version 0.2.0 `
  -InstallerSha256 $hash
```

Use the SHA256 of the published `v0.2.0` installer; the value must be calculated from the downloaded release asset, not copied from an earlier build.

Before opening a pull request, validate the directory with `winget validate --manifest <manifest-directory>`, then test installation with `winget install --manifest <manifest-directory>` or the repository's Windows Sandbox test. The installer URL must be a stable, version-specific publisher release URL; beta assets are not suitable for a Community Repository manifest.

## Automatic stable-release submission

The `Submit stable release to WinGet` workflow listens for GitHub `release.published` and `release.edited` events. It runs for a newly published stable release, or when an existing release is promoted from `prerelease: true` to `prerelease: false`. Beta releases remain ignored. The workflow can also be started manually with a stable release tag for recovery or the first submission.

The workflow downloads `FluxLauncherCN-Setup.exe` from the selected stable release, calculates the SHA256 instead of trusting release metadata, generates the three manifests, upgrades the Windows runner's App Installer when necessary, runs `winget validate`, pushes a versioned branch to `lvxingqi/winget-pkgs`, and opens or reuses an official pull request in `microsoft/winget-pkgs`. It exits without creating a duplicate when an official PR for the same branch already exists.

Configure a dedicated GitHub Actions secret named `WINGET_GITHUB_TOKEN`. The token must be allowed to push branches to the `lvxingqi/winget-pkgs` fork and create pull requests against the public `microsoft/winget-pkgs` repository. Prefer a dedicated fine-grained token with only the required repository access, repository metadata read access, Contents read/write for the fork, and Pull requests read/write for PR creation. If the selected GitHub token type cannot grant those permissions to a public upstream PR, use a narrowly scoped classic token with `public_repo`; never use an account password or commit a token to the repository.

The first submission may require completing Microsoft's Contributor License Agreement in the official PR. The workflow automates branch and PR creation; it does not bypass Microsoft review, CLA checks, repository validation, installer policy checks, or SmartScreen reputation requirements.

## Windows release signing

Windows release artifacts are not Authenticode-signed. Stable release and WinGet submission do not require a signing certificate or signing-related GitHub Actions secrets. Unsigned downloads may show a Windows SmartScreen reputation warning.
