<#
.SYNOPSIS
  Check that a built Windows executable embeds assets/windows.manifest as its RT_MANIFEST
  resource.

.DESCRIPTION
  Reads resource type 24 (RT_MANIFEST), id 1, through the Win32 resource API with
  LOAD_LIBRARY_AS_DATAFILE (the executable is not run), and compares its bytes with
  assets/windows.manifest. A missing or different resource fails even when rc.exe and the
  linker reported success.

.PARAMETER Exe
  Built executable to inspect. Defaults to target\debug\craft-anything.exe (honoring
  CARGO_TARGET_DIR). With -UiTest, defaults to the ui-egui library test executable that Cargo
  reports.

.PARAMETER Manifest
  Expected manifest file. Defaults to assets\windows.manifest at the repository root.

.PARAMETER UiTest
  Check the ui-egui library unit-test executable instead of the app. Cargo reports where it put
  that executable, so this works across Cargo versions and target folders.
#>
param(
  [string] $Exe,
  [string] $Manifest,
  [switch] $UiTest
)
$ErrorActionPreference = 'Stop'
if ($Exe -and $UiTest) {
  throw '-Exe and -UiTest cannot be used together; give the test executable as -Exe, or use -UiTest alone'
}
$Root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
if (-not $Exe) {
  if ($UiTest) {
    # Ask Cargo for the test executable path instead of guessing its folder: Cargo has moved
    # test binaries between target\debug\deps and target\debug\build\...\out.
    Push-Location -LiteralPath $Root
    try {
      $messages = & cargo test --locked -p craft-anything-ui-egui --lib --no-run --message-format=json-render-diagnostics
      $CargoCode = $LASTEXITCODE
    } finally {
      Pop-Location
    }
    if ($CargoCode -ne 0) {
      throw "cargo test --no-run -p craft-anything-ui-egui --lib failed with exit code $CargoCode"
    }
    $artifact = $null
    foreach ($line in $messages) {
      try { $message = $line | ConvertFrom-Json } catch { continue }
      if ($message.reason -ne 'compiler-artifact' -or -not $message.executable -or -not $message.profile.test) { continue }
      if (-not ($message.target.kind -contains 'lib')) { continue }
      if ($message.target.name -notin @('craft_anything_ui_egui', 'craft-anything-ui-egui')) { continue }
      $artifact = $message
    }
    if (-not $artifact) {
      throw 'cargo reported no ui-egui library test executable'
    }
    $Exe = $artifact.executable
  } else {
    $TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root 'target' }
    $Exe = Join-Path $TargetDir 'debug\craft-anything.exe'
  }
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
