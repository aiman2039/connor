# Install a prebuilt connor from GitHub Releases on Windows.
#
#   irm https://raw.githubusercontent.com/aiman2039/connor/master/scripts/install.ps1 | iex
#   $env:CONNOR_VERSION = 'v0.1.0-alpha.1'; irm .../scripts/install.ps1 | iex
#
# Environment:
#   CONNOR_VERSION           release tag (default: the newest release, pre-releases included)
#   CONNOR_INSTALL_DIR       where to put the `connor` command (default: %LOCALAPPDATA%\connor\bin)
#   CONNOR_HOME_DIR          where releases are unpacked, one folder per version
#                            (default: %LOCALAPPDATA%\connor)
#   CONNOR_RELEASE_BASE_URL  download base; <base>/<tag>/connor-<version>-<target>.zip
#                            (default https://github.com/aiman2039/connor/releases/download)
#
# Needs: PowerShell 5 or PowerShell 7.

$ErrorActionPreference = 'Stop'
$Repo = 'aiman2039/connor'
$BaseUrl = if ($env:CONNOR_RELEASE_BASE_URL) { $env:CONNOR_RELEASE_BASE_URL.TrimEnd('/') }
           else { "https://github.com/$Repo/releases/download" }
$LocalAppData = if ($env:LOCALAPPDATA) { $env:LOCALAPPDATA } else { Join-Path $HOME 'AppData\Local' }
$InstallDir = if ($env:CONNOR_INSTALL_DIR) { $env:CONNOR_INSTALL_DIR }
              else { Join-Path $LocalAppData 'connor\bin' }
$HomeDir = if ($env:CONNOR_HOME_DIR) { $env:CONNOR_HOME_DIR }
           else { Join-Path $LocalAppData 'connor' }

function Get-ReleaseFile([string]$Url, [string]$OutFile) {
    if ($Url.StartsWith('file://')) {
        $uri = New-Object System.Uri($Url)
        Copy-Item -LiteralPath $uri.LocalPath -Destination $OutFile -Force
    } else {
        Invoke-WebRequest -Uri $Url -OutFile $OutFile -UseBasicParsing
    }
}

$Version = $env:CONNOR_VERSION
if (-not $Version) {
    $headers = @{ 'User-Agent' = 'connor-install' }
    $releases = @(Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases?per_page=1" -Headers $headers)
    if ($releases.Count -lt 1) {
        throw "no releases found for $Repo (set CONNOR_VERSION=vX.Y.Z)"
    }
    $Version = $releases[0].tag_name
}
if (-not $Version.StartsWith('v')) { $Version = "v$Version" }
$VersionNumber = $Version.Substring(1)
if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64' -and $env:PROCESSOR_ARCHITECTURE -ne 'x86_64') {
    throw "no prebuilt Windows binary for $env:PROCESSOR_ARCHITECTURE; build from source: https://github.com/$Repo#install"
}
$target = 'x86_64-pc-windows-msvc'
$name = "connor-$VersionNumber-$target"
$url = "$BaseUrl/$Version/$name.zip"

Write-Host "==> connor $VersionNumber ($target)"
Write-Host "    $url"

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("connor-install-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
try {
    $zip = Join-Path $tmp "$name.zip"
    Get-ReleaseFile $url $zip
    $sum = Join-Path $tmp "$name.zip.sha256"
    try {
        Get-ReleaseFile "$url.sha256" $sum
    } catch {
        throw "download failed: $url.sha256"
    }
    $expected = ((Get-Content -LiteralPath $sum -Raw).Trim() -split '\s+')[0].ToLowerInvariant()
    $actual = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
    if (-not $expected -or $expected -ne $actual) {
        throw "checksum mismatch for $name.zip (expected $expected, got $actual)"
    }
    Write-Host "    sha256 ok"

    Expand-Archive -LiteralPath $zip -DestinationPath $tmp -Force
    $unpacked = Join-Path $tmp $name
    if (-not (Test-Path -LiteralPath (Join-Path $unpacked 'connor.exe'))) {
        throw "archive has no $name/connor.exe"
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    New-Item -ItemType Directory -Force -Path $HomeDir | Out-Null
    $dest = Join-Path $HomeDir $VersionNumber
    $staging = Join-Path $HomeDir ".$VersionNumber.new"
    Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue
    Move-Item -LiteralPath $unpacked -Destination $staging
    Remove-Item -LiteralPath $dest -Recurse -Force -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $dest) {
        throw "cannot replace $dest (close running connor processes and retry)"
    }
    Move-Item -LiteralPath $staging -Destination $dest

    $exe = Join-Path $dest 'connor.exe'
    $shim = Join-Path $InstallDir 'connor.cmd'
    Set-Content -LiteralPath $shim -Encoding Ascii -Value @(
        '@echo off',
        "`"$exe`" %*"
    )

    Get-ChildItem -LiteralPath $HomeDir -Directory -ErrorAction SilentlyContinue | ForEach-Object {
        if ($_.Name -ne $VersionNumber -and $_.Name -match '^\d' -and
            (Test-Path -LiteralPath (Join-Path $_.FullName 'connor.exe'))) {
            Remove-Item -LiteralPath $_.FullName -Recurse -Force -ErrorAction SilentlyContinue
        }
    }

    Write-Host "==> installed $dest"
    Write-Host "    $shim -> $exe"
    $toolsDir = Join-Path $dest 'tools'
    if (Test-Path -LiteralPath $toolsDir) {
        $names = (Get-ChildItem -LiteralPath $toolsDir -Directory | ForEach-Object { $_.Name }) -join ' '
        Write-Host "    indexers: $names"
    }

    $want = $InstallDir.TrimEnd('\')
    $pathDirs = ($env:Path -split ';') | ForEach-Object { $_.TrimEnd('\') }
    if ($pathDirs -notcontains $want) {
        Write-Host ""
        Write-Host "$InstallDir is not on your PATH. Add it for this session:"
        Write-Host "  `$env:Path = `"$InstallDir;`$env:Path`""
        Write-Host "Or permanently for new terminals:"
        Write-Host "  setx PATH `"$InstallDir;%PATH%`""
    }

    Write-Host ""
    Write-Host "Next, in any git repo:"
    Write-Host "  connor init              # component metadata, specs and AGENTS.md"
    Write-Host "  connor check             # check the repo against its component rules"
    Write-Host "  connor tui               # full-screen agent UI (works in Terminator panes)"
    Write-Host "  connor context <folder>  # print the component scope context pack"
    Write-Host "Set ANTHROPIC_API_KEY (or another provider, see the README) for the agent."
} finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
