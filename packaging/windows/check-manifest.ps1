<#
.SYNOPSIS
  Check that craft-anything.exe embeds assets/windows.manifest as its RT_MANIFEST resource.

.DESCRIPTION
  Reads resource type 24 (RT_MANIFEST), id 1, through the Win32 resource API with
  LOAD_LIBRARY_AS_DATAFILE (the executable is not run), and compares its bytes with
  assets/windows.manifest. A missing or different resource fails even when rc.exe and the
  linker reported success.

.PARAMETER Exe
  Built executable to inspect. Defaults to target\debug\craft-anything.exe (honoring
  CARGO_TARGET_DIR).

.PARAMETER Manifest
  Expected manifest file. Defaults to assets\windows.manifest at the repository root.
#>
param(
  [string] $Exe,
  [string] $Manifest
)
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
if (-not $Exe) {
  $TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root 'target' }
  $Exe = Join-Path $TargetDir 'debug\craft-anything.exe'
}
if (-not $Manifest) {
  $Manifest = Join-Path $Root 'assets\windows.manifest'
}
if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) {
  throw "built executable not found: $Exe"
}
$ExePath = (Resolve-Path -LiteralPath $Exe).Path
$ManifestPath = (Resolve-Path -LiteralPath $Manifest).Path

Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;

public static class WindowsManifest {
    private const uint LoadLibraryAsDataFile = 0x2;
    private const uint RtManifest = 24;
    private static readonly IntPtr ManifestId = new IntPtr(1);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern IntPtr LoadLibraryExW(string fileName, IntPtr file, uint flags);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr FindResourceW(IntPtr module, IntPtr name, IntPtr type);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern uint SizeofResource(IntPtr module, IntPtr resource);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr LoadResource(IntPtr module, IntPtr resource);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr LockResource(IntPtr resource);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool FreeLibrary(IntPtr module);

    private static string Failure(string what, string path, int code) {
        return what + " " + path + ": " + new Win32Exception(code).Message + " (Windows error " + code + ")";
    }

    public static byte[] Read(string path) {
        IntPtr module = LoadLibraryExW(path, IntPtr.Zero, LoadLibraryAsDataFile);
        if (module == IntPtr.Zero) {
            int code = Marshal.GetLastWin32Error();
            throw new IOException(Failure("cannot open the executable as a data file:", path, code));
        }
        try {
            IntPtr resource = FindResourceW(module, ManifestId, new IntPtr(RtManifest));
            if (resource == IntPtr.Zero) {
                int code = Marshal.GetLastWin32Error();
                throw new InvalidOperationException(Failure("no RT_MANIFEST resource (type 24, id 1) in", path, code));
            }
            uint size = SizeofResource(module, resource);
            IntPtr handle = LoadResource(module, resource);
            if (handle == IntPtr.Zero) {
                int code = Marshal.GetLastWin32Error();
                throw new InvalidOperationException(Failure("cannot load the RT_MANIFEST resource from", path, code));
            }
            IntPtr data = LockResource(handle);
            if (data == IntPtr.Zero && size != 0) {
                throw new InvalidOperationException("cannot read the RT_MANIFEST resource from " + path);
            }
            byte[] bytes = new byte[(int)size];
            if (size != 0) {
                Marshal.Copy(data, bytes, 0, (int)size);
            }
            return bytes;
        } finally {
            FreeLibrary(module);
        }
    }
}
'@

$embedded = [WindowsManifest]::Read($ExePath)
$expected = [IO.File]::ReadAllBytes($ManifestPath)
if ($embedded.Length -ne $expected.Length) {
  throw "embedded manifest in ${ExePath} is $($embedded.Length) bytes; $ManifestPath is $($expected.Length) bytes"
}
for ($i = 0; $i -lt $embedded.Length; $i++) {
  if ($embedded[$i] -ne $expected[$i]) {
    throw "embedded manifest in ${ExePath} differs from $ManifestPath at byte $i"
  }
}
Write-Output "ok: $ExePath embeds $ManifestPath byte for byte as RT_MANIFEST 1 ($($embedded.Length) bytes)"
