param(
    [Parameter(Mandatory = $true)]
    [string]$ExePath,
    [Parameter(Mandatory = $true)]
    [string]$WebView2DllPath,
    [string]$SetupPath = "",
    [bool]$RequireStaticCrt = $true
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path -LiteralPath $ExePath)) {
    throw "Missing executable: $ExePath"
}
if (-not (Test-Path -LiteralPath $WebView2DllPath)) {
    throw "Missing WebView2Loader.dll: $WebView2DllPath"
}

$peHelperSource = @"
using System;
using System.Collections.Generic;
using System.IO;
using System.Reflection;
using System.Text;

public static class PeAndSetupInspector
{
    private struct SectionHeader
    {
        public uint VirtualSize;
        public uint VirtualAddress;
        public uint RawSize;
        public uint RawAddress;
    }

    public static string[] GetImportedDlls(string path)
    {
        byte[] data = File.ReadAllBytes(path);
        if (data.Length < 0x40 || data[0] != (byte)'M' || data[1] != (byte)'Z')
            throw new InvalidDataException("Not a valid MZ executable: " + path);

        int peOffset = BitConverter.ToInt32(data, 0x3C);
        if (peOffset <= 0 || peOffset + 24 >= data.Length)
            throw new InvalidDataException("Invalid PE header offset: " + path);

        if (BitConverter.ToUInt32(data, peOffset) != 0x00004550)
            throw new InvalidDataException("Missing PE signature: " + path);

        ushort numberOfSections = BitConverter.ToUInt16(data, peOffset + 6);
        ushort sizeOfOptionalHeader = BitConverter.ToUInt16(data, peOffset + 20);
        int optOffset = peOffset + 24;
        ushort magic = BitConverter.ToUInt16(data, optOffset);
        int dataDirOffset;
        if (magic == 0x10B)
            dataDirOffset = optOffset + 96;
        else if (magic == 0x20B)
            dataDirOffset = optOffset + 112;
        else
            throw new InvalidDataException("Unsupported PE optional header magic: 0x" + magic.ToString("X"));

        uint importRva = BitConverter.ToUInt32(data, dataDirOffset + 8);
        if (importRva == 0)
            return new string[0];

        int sectionsOffset = optOffset + sizeOfOptionalHeader;
        var sections = new SectionHeader[numberOfSections];
        for (int i = 0; i < numberOfSections; i++)
        {
            int s = sectionsOffset + (i * 40);
            sections[i] = new SectionHeader
            {
                VirtualSize = BitConverter.ToUInt32(data, s + 8),
                VirtualAddress = BitConverter.ToUInt32(data, s + 12),
                RawSize = BitConverter.ToUInt32(data, s + 16),
                RawAddress = BitConverter.ToUInt32(data, s + 20)
            };
        }

        int importOffset = RvaToOffset(importRva, sections);
        if (importOffset < 0)
            throw new InvalidDataException("Could not resolve import directory RVA.");

        var dlls = new List<string>();
        int idx = importOffset;
        while (idx + 20 <= data.Length)
        {
            uint origFirstThunk = BitConverter.ToUInt32(data, idx);
            uint nameRva = BitConverter.ToUInt32(data, idx + 12);
            uint firstThunk = BitConverter.ToUInt32(data, idx + 16);
            if (origFirstThunk == 0 && nameRva == 0 && firstThunk == 0)
                break;

            int nameOff = RvaToOffset(nameRva, sections);
            if (nameOff >= 0 && nameOff < data.Length)
            {
                int end = nameOff;
                while (end < data.Length && data[end] != 0) end++;
                dlls.Add(Encoding.ASCII.GetString(data, nameOff, end - nameOff));
            }
            idx += 20;
        }
        return dlls.ToArray();
    }

    private static int RvaToOffset(uint rva, SectionHeader[] sections)
    {
        foreach (var sec in sections)
        {
            uint span = Math.Max(sec.VirtualSize, sec.RawSize);
            if (rva >= sec.VirtualAddress && rva < sec.VirtualAddress + span)
            {
                uint delta = rva - sec.VirtualAddress;
                if (delta < sec.RawSize)
                    return (int)(sec.RawAddress + delta);
            }
        }
        return -1;
    }

    public static byte[] ReadEmbeddedResource(string setupPath, string resourceName)
    {
        var asm = Assembly.ReflectionOnlyLoadFrom(Path.GetFullPath(setupPath));
        using (Stream s = asm.GetManifestResourceStream(resourceName))
        {
            if (s == null) return null;
            using (var ms = new MemoryStream())
            {
                s.CopyTo(ms);
                return ms.ToArray();
            }
        }
    }
}
"@

if (-not ("PeAndSetupInspector" -as [type])) {
    Add-Type -TypeDefinition $peHelperSource -Language CSharp
}

$exeFull = (Resolve-Path -LiteralPath $ExePath).Path
$dllFull = (Resolve-Path -LiteralPath $WebView2DllPath).Path

$exeImports = [PeAndSetupInspector]::GetImportedDlls($exeFull)
$dllImports = [PeAndSetupInspector]::GetImportedDlls($dllFull)

Write-Host "PE Imports ($ExePath): $($exeImports -join ', ')"
Write-Host "PE Imports ($WebView2DllPath): $($dllImports -join ', ')"

$hasWebView2 = $exeImports | Where-Object { $_ -ieq "WebView2Loader.dll" }
if (-not $hasWebView2) {
    throw "Expected WebView2Loader.dll in PE imports of $ExePath, got: $($exeImports -join ', ')"
}

if ($RequireStaticCrt) {
    $forbiddenPattern = '^(vcruntime\d*.*|msvcp\d*.*|concrt\d*.*|vcomp\d*.*|libgcc_.*|libstdc\+\+.*|libwinpthread.*)\.dll$'
    $badExe = $exeImports | Where-Object { $_ -imatch $forbiddenPattern }
    $badDll = $dllImports | Where-Object { $_ -imatch $forbiddenPattern }
    if ($badExe) {
        throw "Dynamic runtime DLL dependency detected in $ExePath : $($badExe -join ', ')"
    }
    if ($badDll) {
        throw "Dynamic runtime DLL dependency detected in $WebView2DllPath : $($badDll -join ', ')"
    }
    Write-Host "PASS: Static CRT / zero external runtime DLL dependency check passed."
}

if (-not [string]::IsNullOrWhiteSpace($SetupPath)) {
    if (-not (Test-Path -LiteralPath $SetupPath)) {
        throw "Missing setup executable: $SetupPath"
    }
    $setupFull = (Resolve-Path -LiteralPath $SetupPath).Path
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $exeHash = [BitConverter]::ToString($sha.ComputeHash([System.IO.File]::ReadAllBytes($exeFull))).Replace("-", "")
        $dllHash = [BitConverter]::ToString($sha.ComputeHash([System.IO.File]::ReadAllBytes($dllFull))).Replace("-", "")

        $embeddedExe = [PeAndSetupInspector]::ReadEmbeddedResource($setupFull, "VNLauncher.exe")
        if ($null -eq $embeddedExe) {
            throw "Embedded resource 'VNLauncher.exe' missing from $SetupPath"
        }
        $embeddedExeHash = [BitConverter]::ToString($sha.ComputeHash($embeddedExe)).Replace("-", "")
        if ($embeddedExeHash -ne $exeHash) {
            throw "Setup payload VNLauncher.exe hash mismatch! Expected $exeHash, got $embeddedExeHash"
        }

        $embeddedDll = [PeAndSetupInspector]::ReadEmbeddedResource($setupFull, "WebView2Loader.dll")
        if ($null -eq $embeddedDll) {
            throw "Embedded resource 'WebView2Loader.dll' missing from $SetupPath"
        }
        $embeddedDllHash = [BitConverter]::ToString($sha.ComputeHash($embeddedDll)).Replace("-", "")
        if ($embeddedDllHash -ne $dllHash) {
            throw "Setup payload WebView2Loader.dll hash mismatch! Expected $dllHash, got $embeddedDllHash"
        }

        Write-Host "PASS: Setup payload parity verified (VNLauncher.exe=$exeHash, WebView2Loader.dll=$dllHash)."
    }
    finally {
        $sha.Dispose()
    }
}
