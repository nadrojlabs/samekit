#Requires -Version 5.1
$ErrorActionPreference = "Stop"

# Ensure TLS 1.2 on older Windows PowerShell 5.1 installations
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {
    # Ignore on platforms where SecurityProtocol is managed automatically
}

$Repo = "nadrojlabs/samekit"
$Target = "x86_64-pc-windows-msvc"
$Archive = "samekit-$Target.zip"

$InstallDir = if ($env:SAMEKIT_INSTALL_DIR) {
    $env:SAMEKIT_INSTALL_DIR
} else {
    Join-Path $env:LOCALAPPDATA "samekit\bin"
}

$BaseUrl = if ($env:SAMEKIT_VERSION) {
    "https://github.com/$Repo/releases/download/$($env:SAMEKIT_VERSION)"
} else {
    "https://github.com/$Repo/releases/latest/download"
}

$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("samekit-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TempDir | Out-Null

try {
    $ArchivePath = Join-Path $TempDir $Archive
    $ChecksumsPath = Join-Path $TempDir "checksums.txt"

    Write-Host "Downloading $Archive..."
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/checksums.txt" -OutFile $ChecksumsPath

    $ExpectedSha = $null
    foreach ($Line in Get-Content -Path $ChecksumsPath) {
        $Parts = ($Line.Trim() -split '\s+')
        if ($Parts.Length -ge 2 -and $Parts[1] -eq $Archive) {
            $ExpectedSha = $Parts[0].ToLowerInvariant()
            break
        }
    }

    if (-not $ExpectedSha) {
        throw "samekit: checksum not found for $Archive in checksums.txt"
    }

    $ActualSha = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($ActualSha -ne $ExpectedSha) {
        throw "samekit: checksum verification failed! expected=$ExpectedSha actual=$ActualSha"
    }

    $ExtractDir = Join-Path $TempDir "extract"
    Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $ExeDest = Join-Path $InstallDir "samekit.exe"
    Move-Item -Force -Path (Join-Path $ExtractDir "samekit.exe") -Destination $ExeDest

    # Add install dir to User PATH (no administrator privileges required)
    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $PathEntries = @()
    if ($UserPath) {
        $PathEntries = $UserPath -split ';' | Where-Object { $_ -ne "" }
    }
    $NormalizedInstallDir = $InstallDir.TrimEnd('\')
    $AlreadyInUserPath = $false
    foreach ($Entry in $PathEntries) {
        if ($Entry.TrimEnd('\').Equals($NormalizedInstallDir, [System.StringComparison]::OrdinalIgnoreCase)) {
            $AlreadyInUserPath = $true
            break
        }
    }

    if (-not $AlreadyInUserPath) {
        $NewUserPath = if ([string]::IsNullOrWhiteSpace($UserPath)) {
            $InstallDir
        } else {
            "$UserPath;$InstallDir"
        }
        [Environment]::SetEnvironmentVariable("Path", $NewUserPath, "User")
        Write-Host "Added $InstallDir to your user PATH."
    }

    # Also update current session PATH so samekit works immediately
    $SessionEntries = ($env:Path -split ';') | Where-Object { $_ -ne "" }
    $AlreadyInSession = $false
    foreach ($Entry in $SessionEntries) {
        if ($Entry.TrimEnd('\').Equals($NormalizedInstallDir, [System.StringComparison]::OrdinalIgnoreCase)) {
            $AlreadyInSession = $true
            break
        }
    }
    if (-not $AlreadyInSession) {
        $env:Path = "$InstallDir;$env:Path"
    }

    $InstalledVersion = & $ExeDest --version
    Write-Host ""
    Write-Host "Installed $InstalledVersion to $ExeDest"

    # Automatically run 1-step interactive setup + connect
    if ($env:SAMEKIT_NO_CONNECT -ne "1") {
        Write-Host ""
        try {
            & $ExeDest connect
        } catch {
            Write-Host "Run 'samekit connect' whenever you are ready to connect your private Git repo."
        }
    }

    # Register a hidden user-level Startup launcher + start background watcher (no admin needed)
    if ($env:SAMEKIT_NO_AUTOSTART -ne "1") {
        try {
            $StartupDir = [Environment]::GetFolderPath("Startup")
            if ($StartupDir -and (Test-Path $StartupDir)) {
                $LauncherPath = Join-Path $StartupDir "samekit-watch.vbs"
                $VbsContent = "Set WshShell = CreateObject(""WScript.Shell"")`r`nWshShell.Run """"""$ExeDest"""" watch"", 0, False`r`n"
                Set-Content -Path $LauncherPath -Value $VbsContent -Encoding ASCII
                Start-Process -FilePath $ExeDest -ArgumentList "watch" -WindowStyle Hidden
                Write-Host "Started background auto-sync and enabled automatic start at Windows login."
            }
        } catch {
            Write-Host "Tip: run 'samekit watch' to keep your harnesses synced in the background."
        }
    }
} finally {
    if (Test-Path $TempDir) {
        Remove-Item -Recurse -Force $TempDir -ErrorAction SilentlyContinue
    }
}
