param(
    [string]$RepoRoot = (Split-Path -Parent $PSScriptRoot)
)

$ErrorActionPreference = "Stop"

function Get-Sha256Hex([string]$FilePath) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $stream = [System.IO.File]::OpenRead($FilePath)
        try {
            $hash = $sha.ComputeHash($stream)
            return ([BitConverter]::ToString($hash)).Replace("-", "")
        }
        finally { $stream.Dispose() }
    }
    finally { $sha.Dispose() }
}

$RepoFull = [System.IO.Path]::GetFullPath($RepoRoot)
$qaExe = Join-Path $RepoFull "target-qa-fix\release\vn-launcher.exe"
$qaDll = Join-Path $RepoFull "target-qa-fix\release\WebView2Loader.dll"
$baseExe = Join-Path $RepoFull "target\release\vn-launcher.exe"

$beforeQaHash = if (Test-Path -LiteralPath $qaExe) { Get-Sha256Hex $qaExe } else { "" }
$beforeBaseHash = if (Test-Path -LiteralPath $baseExe) { Get-Sha256Hex $baseExe } else { "" }

$tempDir = Join-Path $env:TEMP ("vn_launcher_release_test_" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Force -Path $tempDir | Out-Null

try {
    $csc = "C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
    if (-not (Test-Path -LiteralPath $csc)) {
        throw "Missing csc.exe at $csc"
    }

    # 1. Compile installer_wizard.cs into temp setup binary & test ShouldStopProcessForTarget via reflection
    $wizardCs = Join-Path $RepoFull "installer_wizard.cs"
    $icoPath = Join-Path $RepoFull "vn-launcher.ico"
    $tempSetup = Join-Path $tempDir "VN-Launcher-Setup-test.exe"

    # Use existing read-only QA binary + DLL as test payload resources (fallback to synthetic bytes if missing)
    $payloadExe = Join-Path $tempDir "payload_launcher.exe"
    $payloadDll = Join-Path $tempDir "WebView2Loader.dll"
    if ((Test-Path -LiteralPath $qaExe) -and (Test-Path -LiteralPath $qaDll)) {
        Copy-Item -LiteralPath $qaExe -Destination $payloadExe -Force
        Copy-Item -LiteralPath $qaDll -Destination $payloadDll -Force
    }
    else {
        [System.IO.File]::WriteAllBytes($payloadExe, [byte[]](1, 2, 3, 4))
        [System.IO.File]::WriteAllBytes($payloadDll, [byte[]](5, 6, 7, 8))
    }

    & $csc /nologo /target:winexe "/win32icon:$icoPath" "/resource:$payloadExe,VNLauncher.exe" "/resource:$payloadDll,WebView2Loader.dll" "/out:$tempSetup" $wizardCs
    if ($LASTEXITCODE -ne 0) {
        throw "csc.exe compilation of installer_wizard.cs failed."
    }
    Write-Host "PASS [1/4]: installer_wizard.cs compiles cleanly with embedded resources."

    # Load SetupWizard type in-process without running Main() or instantiating Form
    $setupAsm = [System.Reflection.Assembly]::LoadFrom($tempSetup)
    $wizardType = $setupAsm.GetType("VNLauncherSetup.SetupWizard", $true)
    $shouldStop = $wizardType.GetMethod("ShouldStopProcessForTarget", [System.Reflection.BindingFlags] "Public,Static")
    $normMethod = $wizardType.GetMethod("NormalizePath", [System.Reflection.BindingFlags] "Public,Static")
    if ($null -eq $shouldStop -or $null -eq $normMethod) {
        throw "Expected public static methods ShouldStopProcessForTarget / NormalizePath missing on SetupWizard."
    }

    $cases = @(
        @{ Proc = "C:\Apps\VNLauncher\VN Launcher.exe"; TargetExe = "C:\Apps\VNLauncher\VN Launcher.exe"; TargetDir = "C:\Apps\VNLauncher\"; Expected = $true; Desc = "exact targetExe with trailing slash" },
        @{ Proc = "c:\apps\vnlauncher\vn-launcher.exe"; TargetExe = "C:\Apps\VNLauncher\VN Launcher.exe"; TargetDir = "C:\Apps\VNLauncher"; Expected = $true; Desc = "same targetDir vn-launcher.exe case-insensitive" },
        @{ Proc = "C:\Apps\VNLauncher\VN-Desktop-QA.exe"; TargetExe = "C:\Apps\VNLauncher\VN Launcher.exe"; TargetDir = "C:\Apps\VNLauncher"; Expected = $false; Desc = "unrelated exe name in targetDir" },
        @{ Proc = "D:\QA\VN Launcher.exe"; TargetExe = "C:\Apps\VNLauncher\VN Launcher.exe"; TargetDir = "C:\Apps\VNLauncher"; Expected = $false; Desc = "VN Launcher.exe in different directory must NOT be killed" },
        @{ Proc = "C:\Users\Vanh\Desktop\vn-launcher-v2.5-upgrade\target-qa-fix\release\vn-launcher.exe"; TargetExe = "C:\Users\Vanh\AppData\Roaming\.vn_launcher\VN Launcher.exe"; TargetDir = "C:\Users\Vanh\AppData\Roaming\.vn_launcher"; Expected = $false; Desc = "QA candidate in workspace must NOT be killed" },
        @{ Proc = ""; TargetExe = "C:\Apps\VNLauncher\VN Launcher.exe"; TargetDir = "C:\Apps\VNLauncher"; Expected = $false; Desc = "empty process path returns false" }
    )
    foreach ($c in $cases) {
        $actual = [bool]$shouldStop.Invoke($null, @($c.Proc, $c.TargetExe, $c.TargetDir))
        if ($actual -ne $c.Expected) {
            throw "ShouldStopProcessForTarget failed for '$($c.Desc)': expected $($c.Expected), got $actual"
        }
    }
    $normOut = [string]$normMethod.Invoke($null, @("  C:\Test\Dir\  "))
    if ($normOut -ne "C:\Test\Dir") {
        throw "NormalizePath unexpected result: '$normOut'"
    }
    Write-Host "PASS [2/4]: ShouldStopProcessForTarget and NormalizePath passed all 6 test cases."

    # 2. Verify PE static CRT + Setup payload SHA-256 parity script (works even when exe is real PE)
    $verifyScript = Join-Path $RepoFull "scripts\verify_windows_pe_and_setup.ps1"
    if ((Test-Path -LiteralPath $qaExe) -and (Test-Path -LiteralPath $qaDll)) {
        & $verifyScript -ExePath $payloadExe -WebView2DllPath $payloadDll -SetupPath $tempSetup -RequireStaticCrt:$true
        if ($LASTEXITCODE -ne 0) {
            throw "verify_windows_pe_and_setup.ps1 failed."
        }
        Write-Host "PASS [3/4]: verify_windows_pe_and_setup.ps1 passed PE import check & Setup payload parity."
    }
    else {
        Write-Host "SKIP [3/4]: target-qa-fix release binary absent; PE check skipped."
    }

    # 3. Verify package_final_release.ps1 dry-run clean source staging, parity, secret scan, and cargo check
    $pkgScript = Join-Path $RepoFull "scripts\package_final_release.ps1"
    $dryOut = Join-Path $tempDir "FinalDryRun"
    $dryTarget = Join-Path $tempDir "CargoDryTarget"
    & $pkgScript -RepoRoot $RepoFull -OutDir $dryOut -CargoTargetDir $dryTarget -StageSourceOnly
    if ($LASTEXITCODE -ne 0) {
        throw "package_final_release.ps1 -StageSourceOnly failed."
    }

    $cargoTomlText = Get-Content -LiteralPath (Join-Path $RepoFull "Cargo.toml") -Raw
    $pkgVer = ([regex]::Match($cargoTomlText, '(?m)^version\s*=\s*"([^"]+)"')).Groups[1].Value
    $mustExist = @(
        (Join-Path $dryOut "Source\Cargo.toml"),
        (Join-Path $dryOut "Source\Cargo.lock"),
        (Join-Path $dryOut "Source\src\main.rs"),
        (Join-Path $dryOut "Source\installer_wizard.cs"),
        (Join-Path $dryOut "Source\.github\workflows\release.yml"),
        (Join-Path $dryOut "Source\.cargo\config.toml"),
        (Join-Path $dryOut "Source\README.md"),
        (Join-Path $dryOut "Source\LICENSE"),
        (Join-Path $dryOut "VN-Launcher-v$pkgVer-Source.zip"),
        (Join-Path $dryOut "SHA256SUMS.txt"),
        (Join-Path $dryOut "RELEASE_NOTES.md")
    )
    foreach ($p in $mustExist) {
        if (-not (Test-Path -LiteralPath $p)) {
            throw "Missing expected staged output: $p"
        }
    }
    Write-Host "PASS [4/4]: Clean final packaging script (-StageSourceOnly) & standalone cargo check passed."

    # 4. Assert protected desktop QA binaries were NOT modified
    if ($beforeQaHash -ne "" -and (Get-Sha256Hex $qaExe) -ne $beforeQaHash) {
        throw "CRITICAL: target-qa-fix release binary hash changed!"
    }
    if ($beforeBaseHash -ne "" -and (Get-Sha256Hex $baseExe) -ne $beforeBaseHash) {
        throw "CRITICAL: baseline target release binary hash changed!"
    }
    Write-Host "PASS: Protected QA & baseline binaries unchanged ($beforeQaHash / $beforeBaseHash)."
}
finally {
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
