param(
    [string]$RepoRoot = (Split-Path -Parent $PSScriptRoot),
    [string]$OutDir = "C:\Users\Vanh\Desktop\VN-Launcher-v2.6.0-FINAL",
    [string]$CargoTargetDir = "",
    [string]$MatrixJsonPath = "",
    [switch]$StageSourceOnly,
    [switch]$CreateSourceZip = $true,
    [switch]$SkipTests,
    [switch]$CleanOldReleases
)

$ErrorActionPreference = "Stop"

$RepoFull = [System.IO.Path]::GetFullPath($RepoRoot)
$OutFull = [System.IO.Path]::GetFullPath($OutDir)

if ([string]::IsNullOrWhiteSpace($CargoTargetDir)) {
    $CargoTargetDir = Join-Path $RepoFull "target-final-release"
}
elseif (-not [System.IO.Path]::IsPathRooted($CargoTargetDir)) {
    $CargoTargetDir = Join-Path $RepoFull $CargoTargetDir
}
$ResolvedTargetDir = [System.IO.Path]::GetFullPath($CargoTargetDir)

# Guardrail: never touch active QA/baseline build directories
$ProtectedTargets = @(
    [System.IO.Path]::GetFullPath((Join-Path $RepoFull "target")),
    [System.IO.Path]::GetFullPath((Join-Path $RepoFull "target-qa-fix"))
)
foreach ($p in $ProtectedTargets) {
    if ($ResolvedTargetDir.TrimEnd('\') -ieq $p.TrimEnd('\')) {
        throw "Refusing to use protected build directory: $ResolvedTargetDir. Use a dedicated -CargoTargetDir."
    }
}

# Ensure Cargo + MinGW-w64 toolchain bin (when using GNU toolchain) are on PATH
$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
$gnuBin = Join-Path $env:USERPROFILE ".rustup\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib\x86_64-pc-windows-gnu\bin"
foreach ($dirToAdd in @($gnuBin, $cargoBin)) {
    if ((Test-Path -LiteralPath $dirToAdd) -and ($env:PATH -notlike "*$dirToAdd*")) {
        $env:PATH = "$dirToAdd;$env:PATH"
    }
}

function Get-Sha256Hex([string]$FilePath) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $stream = [System.IO.File]::OpenRead($FilePath)
        try {
            $hash = $sha.ComputeHash($stream)
            return ([BitConverter]::ToString($hash)).Replace("-", "")
        }
        finally {
            $stream.Dispose()
        }
    }
    finally {
        $sha.Dispose()
    }
}

function Assert-CleanSourceDirectory([string]$SourceDir, [string]$OriginalRoot) {
    $forbiddenFilePatterns = @(
        "*.exe", "*.dll", "*.log", "*.jar", "*.tmp", "*.pfx", "*.p12", "*.key",
        "accounts.json", "vn_launcher_config.json", "qa_instances.json", "qa_paths.json",
        ".env", ".env.*"
    )
    $forbiddenDirNames = @(
        "target", "target-qa-fix", "target-final-release", "saves", "worlds",
        "runtimes", "instances", "shared", "evidence", ".agents", "specs"
    )
    $secretRegexes = @(
        'ghp_[A-Za-z0-9]{20,}',
        'github_pat_[A-Za-z0-9_]{20,}',
        'AIza[0-9A-Za-z\-_]{30,}',
        '-----BEGIN [A-Z ]*PRIVATE KEY-----',
        'https://discord(?:app)?\.com/api/webhooks/[0-9]+/[A-Za-z0-9_\-]+'
    )

    $allEntries = Get-ChildItem -LiteralPath $SourceDir -Recurse -Force
    foreach ($entry in $allEntries) {
        if ($entry.PSIsContainer) {
            if ($forbiddenDirNames -contains $entry.Name -or $entry.Name -like ".specify*") {
                throw "Forbidden directory staged into Source: $($entry.FullName)"
            }
            continue
        }

        foreach ($pat in $forbiddenFilePatterns) {
            if ($entry.Name -like $pat) {
                throw "Forbidden file staged into Source ($pat): $($entry.FullName)"
            }
        }

        if ($entry.Name -match '(secret|credential|token)' -and $entry.Extension -in @('.json', '.txt', '.env', '.pem', '.key')) {
            throw "Suspicious credential-like filename staged into Source: $($entry.FullName)"
        }

        # Verify source byte parity against RepoRoot
        $rel = $entry.FullName.Substring($SourceDir.Length).TrimStart('\', '/')
        $origFile = Join-Path $OriginalRoot $rel
        if (-not (Test-Path -LiteralPath $origFile)) {
            throw "Staged Source file does not exist in RepoRoot: $rel"
        }
        if ((Get-Sha256Hex $entry.FullName) -ne (Get-Sha256Hex $origFile)) {
            throw "Source parity mismatch for $rel"
        }

        # Scan text files for accidental secret tokens or webhooks
        if ($entry.Extension -in @('.rs', '.toml', '.yml', '.yaml', '.cs', '.ps1', '.json', '.md', '.txt')) {
            $text = [System.IO.File]::ReadAllText($entry.FullName)
            foreach ($rx in $secretRegexes) {
                if ($text -match $rx) {
                    throw "Potential secret/webhook pattern matched in Source/$rel ($rx)"
                }
            }
        }
    }
}

# Read version from Cargo.toml
$cargoTomlPath = Join-Path $RepoFull "Cargo.toml"
$cargoToml = Get-Content -LiteralPath $cargoTomlPath -Raw
if ($cargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
    throw "Could not parse version from $cargoTomlPath"
}
$Version = $Matches[1]
Write-Host "Packaging VN Launcher v$Version -> $OutFull"

# Prepare clean destination directory
if (Test-Path -LiteralPath $OutFull) {
    Remove-Item -LiteralPath $OutFull -Recurse -Force
}
$SourceDir = Join-Path $OutFull "Source"
$SetupDir = Join-Path $OutFull "Setup"
New-Item -ItemType Directory -Force -Path $SourceDir | Out-Null
New-Item -ItemType Directory -Force -Path $SetupDir | Out-Null

# Stage whitelisted clean Source files & directories
$IncludeDirs = @("src", ".cargo", ".github", "scripts")
$IncludeFiles = @(
    "Cargo.toml", "Cargo.lock", "build.rs", "installer_wizard.cs",
    "famous_mods.json", "famous_packs.json", "famous_shaders.json",
    "news.json", "vn-launcher.ico", "README.md", "LICENSE"
)

foreach ($dirName in $IncludeDirs) {
    $srcPath = Join-Path $RepoFull $dirName
    if (Test-Path -LiteralPath $srcPath) {
        Copy-Item -LiteralPath $srcPath -Destination (Join-Path $SourceDir $dirName) -Recurse -Force
    }
}

foreach ($fileName in $IncludeFiles) {
    $srcFile = Join-Path $RepoFull $fileName
    if (-not (Test-Path -LiteralPath $srcFile)) {
        throw "Required source/release file missing from RepoRoot: $fileName"
    }
    Copy-Item -LiteralPath $srcFile -Destination (Join-Path $SourceDir $fileName) -Force
}

Assert-CleanSourceDirectory -SourceDir $SourceDir -OriginalRoot $RepoFull
Write-Host "PASS: Clean Source staging, parity, and secret scan verified."

$SourceZipPath = Join-Path $OutFull "VN-Launcher-v$Version-Source.zip"
if ($CreateSourceZip) {
    Compress-Archive -Path (Join-Path $SourceDir "*") -DestinationPath $SourceZipPath -CompressionLevel Optimal -Force
    Write-Host "Created Source archive: $SourceZipPath"
}

$SetupExePath = Join-Path $SetupDir "VN-Launcher-Win-Setup-v$Version.exe"

if ($StageSourceOnly) {
    # Still run standalone source check into ResolvedTargetDir (never inside SourceDir)
    & cargo check --manifest-path (Join-Path $SourceDir "Cargo.toml") --target-dir $ResolvedTargetDir
    if ($LASTEXITCODE -ne 0) {
        throw "Standalone cargo check failed on staged Source."
    }
    Write-Host "PASS: Standalone Source compiles cleanly (-StageSourceOnly mode)."
}
else {
    if (-not $SkipTests) {
        & cargo test --manifest-path (Join-Path $SourceDir "Cargo.toml") --target-dir $ResolvedTargetDir
        if ($LASTEXITCODE -ne 0) {
            throw "cargo test failed on staged Source."
        }
    }

    & cargo build --release --manifest-path (Join-Path $SourceDir "Cargo.toml") --target-dir $ResolvedTargetDir
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed on staged Source."
    }

    $BuiltExe = Join-Path $ResolvedTargetDir "release\vn-launcher.exe"
    $BuiltDll = Join-Path $ResolvedTargetDir "release\WebView2Loader.dll"
    if (-not (Test-Path -LiteralPath $BuiltExe)) { throw "Missing built exe: $BuiltExe" }
    if (-not (Test-Path -LiteralPath $BuiltDll)) {
        $foundDll = Get-ChildItem -Path (Join-Path $ResolvedTargetDir "release\build") -Recurse -Filter "WebView2Loader.dll" -ErrorAction SilentlyContinue |
            Where-Object { $_.DirectoryName -match '[\\/]x64$' } |
            Select-Object -First 1
        if ($null -eq $foundDll) {
            throw "Missing WebView2Loader.dll under $ResolvedTargetDir\release"
        }
        $BuiltDll = $foundDll.FullName
        Copy-Item -LiteralPath $BuiltDll -Destination (Join-Path $ResolvedTargetDir "release\WebView2Loader.dll") -Force
        $BuiltDll = Join-Path $ResolvedTargetDir "release\WebView2Loader.dll"
    }

    $csc = "C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
    if (-not (Test-Path -LiteralPath $csc)) {
        throw "Missing C# compiler at $csc"
    }

    $icoPath = Join-Path $SourceDir "vn-launcher.ico"
    $wizardCs = Join-Path $SourceDir "installer_wizard.cs"
    & $csc /nologo /platform:anycpu /target:winexe "/win32icon:$icoPath" "/resource:$BuiltExe,VNLauncher.exe" "/resource:$BuiltDll,WebView2Loader.dll" "/out:$SetupExePath" $wizardCs
    if ($LASTEXITCODE -ne 0) {
        throw "csc.exe failed compiling Setup Wizard."
    }

    # Verify PE imports & embedded payload SHA-256 parity directly against built binary + DLL
    $verifyScript = Join-Path $SourceDir "scripts\verify_windows_pe_and_setup.ps1"
    & $verifyScript -ExePath $BuiltExe -WebView2DllPath $BuiltDll -SetupPath $SetupExePath -RequireStaticCrt:$true
    if ($LASTEXITCODE -ne 0) {
        throw "PE/Setup parity verification failed."
    }

    # Verify Setup/ contains ONLY the single Windows Setup installer (no portable exe/dll/config/accounts/saves)
    $setupFiles = Get-ChildItem -LiteralPath $SetupDir -Recurse -Force
    $allowedSetupNames = @((Split-Path -Leaf $SetupExePath))
    foreach ($sf in $setupFiles) {
        if ($sf.PSIsContainer -or ($allowedSetupNames -notcontains $sf.Name)) {
            throw "Unexpected item inside Setup/: $($sf.FullName)"
        }
    }
    Write-Host "PASS: Setup payload & clean empty-config isolation verified."
}

# Build SHA256SUMS.txt
$sumLines = New-Object System.Collections.Generic.List[string]
foreach ($candidate in @($SetupExePath, $SourceZipPath)) {
    if (Test-Path -LiteralPath $candidate) {
        $relName = $candidate.Substring($OutFull.Length).TrimStart('\', '/').Replace('\', '/')
        $sumLines.Add("$(Get-Sha256Hex $candidate)  $relName")
    }
}
$ShaSumsPath = Join-Path $OutFull "SHA256SUMS.txt"
[System.IO.File]::WriteAllLines($ShaSumsPath, $sumLines)

# Build accurate RELEASE_NOTES.md
$bt = [char]96
$notesLines = New-Object System.Collections.Generic.List[string]
$notesLines.Add("# VN Launcher v$Version")
$notesLines.Add("")
if ($StageSourceOnly) {
    $notesLines.Add("> **Status**: Pre-release clean source staging ($bt-StageSourceOnly$bt). Binary and Setup artifacts were not built in this run.")
    $notesLines.Add("")
}
elseif ([string]::IsNullOrWhiteSpace($MatrixJsonPath) -or -not (Test-Path -LiteralPath $MatrixJsonPath)) {
    $notesLines.Add("> **Status**: Candidate package built without $bt-MatrixJsonPath$bt; attach verified desktop matrix report before public release.")
    $notesLines.Add("")
}
else {
    $matrix = Get-Content -LiteralPath $MatrixJsonPath -Raw | ConvertFrom-Json
    $notesLines.Add("## Desktop Verification Summary")
    $notesLines.Add("")
    $notesLines.Add("Source matrix: ${bt}$MatrixJsonPath${bt}")
    $notesLines.Add("")
    if ($null -ne $matrix.profiles) {
        foreach ($prop in $matrix.profiles.PSObject.Properties) {
            $p = $prop.Value
            $mc = $p.minecraft
            $loader = $p.loader
            $status = $p.status
            $notesLines.Add("- **$($prop.Name)** ($mc $loader): $status")
        }
        $notesLines.Add("")
    }
    elseif ($matrix -is [System.Collections.IEnumerable]) {
        foreach ($row in $matrix) {
            $mc = $row.mc_version
            $loader = $row.loader
            $status = $row.status
            $notesLines.Add("- **$mc ($loader)**: $status")
        }
        $notesLines.Add("")
    }
}

$notesLines.Add("## Packaged Artifacts & SHA-256")
$notesLines.Add("")
foreach ($line in $sumLines) {
    $parts = $line -split '\s{2}', 2
    if ($parts.Count -eq 2) {
        $notesLines.Add("- ${bt}$($parts[1])${bt}: ${bt}$($parts[0])${bt}")
    }
}
$notesLines.Add("")
$notesLines.Add("## Notes")
$notesLines.Add("- Source directory (${bt}Source/${bt}) contains only source code, Cargo manifests/lockfile, bundled catalogs, CI workflows, scripts, README, and LICENSE - no logs, accounts, saves, runtimes, build directories, or QA fixtures.")
$notesLines.Add("- Windows Setup (${bt}VN-Launcher-Win-Setup-v$Version.exe${bt}) targets only processes matching the target install directory during install/silent update and embeds matching ${bt}VNLauncher.exe${bt} + ${bt}WebView2Loader.dll${bt} resources.")
$notesLines.Add("- Auto-Optimize is enabled (${bt}verified = true${bt}) for all 12 Fabric/NeoForge combinations in ${bt}1.21.11..26.3${bt} (${bt}26.1${bt}, ${bt}26.1.1${bt}, and ${bt}26.3${bt} NeoForge ship FPS-only packs without Iris shaders; Forge ${bt}1.21.11..26.3${bt} remains unsupported upstream).")
$notesLines.Add("- Windows x64 Java 25 auto-download prioritizes Microsoft Build of OpenJDK 25 (with SHA-256 verification and Eclipse Adoptium fallback) to mitigate JDK-8394484.")
$notesLines.Add("- Release binaries and Setup payload are built from the exact staged ${bt}Source/${bt} copy and verified for zero external CRT/MinGW runtime DLL imports and byte-for-byte Setup payload SHA-256 parity.")

$ReleaseNotesPath = Join-Path $OutFull "RELEASE_NOTES.md"
[System.IO.File]::WriteAllLines($ReleaseNotesPath, $notesLines)

# Optional cleanup of old stale release files ONLY after full build + verification
if ($CleanOldReleases) {
    if ($StageSourceOnly) {
        throw "Refusing -CleanOldReleases when -StageSourceOnly is active."
    }
    $staleItems = @(
        (Join-Path $RepoFull "VN-Launcher-Setup-v2.5.2.exe"),
        (Join-Path $RepoFull "VN-Launcher-Setup-v2.6.0.exe"),
        (Join-Path $RepoFull "VN-Launcher-Windows-x64.exe"),
        "C:\Users\Vanh\Desktop\vn-launcher-v2.5.2-upload",
        "C:\Users\Vanh\Desktop\vn-launcher-v2.6.0-upload"
    )
    $staleLogs = Get-ChildItem -LiteralPath $RepoFull -Filter "*-installer.jar.log" -File -ErrorAction SilentlyContinue
    foreach ($logItem in $staleLogs) { $staleItems += $logItem.FullName }

    foreach ($item in $staleItems) {
        if (Test-Path -LiteralPath $item) {
            Remove-Item -LiteralPath $item -Recurse -Force
            Write-Host "Removed stale release item: $item"
        }
    }
}

Write-Host "Done. Output directory: $OutFull"
