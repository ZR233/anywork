param(
  [Parameter(Mandatory)][string]$Compiler,
  [Parameter(Mandatory)][string]$EvidenceDirectory
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$workspace = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$root = [IO.Path]::GetFullPath($EvidenceDirectory)
if (Test-Path -LiteralPath $root) { throw "Evidence directory already exists: $root" }
New-Item -ItemType Directory -Path $root | Out-Null
$installed = Join-Path $root 'installed'
$oldVersion = '1.2.2'
$newVersion = '1.2.3'

# Exercise the production installer code with two versions of a tiny executable
# that holds its image open until released and reports its version. Isolate only
# OS registration and shortcuts; keep the update/wait/run code unchanged.
$script = Get-Content (Join-Path $workspace 'code/anywork/windows/installer/anywork.iss') -Raw
$script = [regex]::Replace($script, '(?ms)^\[(Icons|Dirs|Registry)\]\r?\n.*?(?=^\[|\z)', '')
$testId = [Guid]::NewGuid().ToString()
$registryRoot = "Software\anywork\InstallerTests\$testId"
$environmentKey = "$registryRoot\Environment"
$ownershipKey = "$registryRoot\Installer"
# Keep the production PATH algorithms and uninstall callbacks, but put every
# registry write under this test's own key. Do not modify the runner's real PATH.
$script = $script.Replace("HKCU, 'Environment'", "HKCU, '$environmentKey'")
$script = $script.Replace("HKCU, 'Software\anywork\Installer'", "HKCU, '$ownershipKey'")
$script = [regex]::Replace($script, '(?m)^AppId=.*$', ('AppId={{' + $testId + '}'))
$script = $script.Replace('SetupIconFile=..\runner\resources\app_icon.ico',
  ('SetupIconFile=' + (Join-Path $workspace 'code/anywork/windows/runner/resources/app_icon.ico')))
$script = $script.Replace('MessagesFile: "Languages\ChineseSimplified.isl"',
  ('MessagesFile: "' + (Join-Path $workspace 'code/anywork/windows/installer/Languages/ChineseSimplified.isl') + '"'))
$scriptPath = Join-Path $root 'installer.iss'
Set-Content -LiteralPath $scriptPath -Value $script -Encoding utf8
$fixtureSourceTemplate = @'
using System;
using System.IO;
using System.Reflection;
using System.Threading;
[assembly: AssemblyVersion("__VERSION__.0")]
[assembly: AssemblyFileVersion("__VERSION__.0")]
class Fixture {
  static int Main(string[] args) {
    string root = AppDomain.CurrentDomain.BaseDirectory;
    string version = typeof(Fixture).Assembly.GetName().Version.ToString();
    if (args.Length == 0) {
      File.WriteAllText(Path.Combine(root, "restarted"), version);
      return 0;
    }
    File.WriteAllText(Path.Combine(root, "ready"), version);
    // Bound failures while allowing the current client to outlive its 30s
    // shutdown watchdog. The controller explicitly releases normal cases.
    var deadline = DateTime.UtcNow.AddSeconds(75);
    while (!File.Exists(Path.Combine(root, "release"))) {
      if (DateTime.UtcNow >= deadline) return 2;
      Thread.Sleep(20);
    }
    return 0;
  }
}
'@
$csc = Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
$fixtures = @{}
foreach ($version in @($oldVersion, $newVersion)) {
  $payload = New-Item -ItemType Directory -Path (Join-Path $root "payload-$version")
  $fixtureSource = Join-Path $root "fixture-$version.cs"
  $fixtureSourceTemplate.Replace('__VERSION__', $version) |
    Set-Content -LiteralPath $fixtureSource -Encoding utf8
  & $csc /nologo /target:winexe "/out:$($payload.FullName)/anywork.exe" $fixtureSource
  if ($LASTEXITCODE -ne 0) { throw "Could not compile executable fixture $version" }
  New-Item -ItemType Directory -Path (Join-Path $payload.FullName 'bin') | Out-Null
  Copy-Item (Join-Path $payload.FullName 'anywork.exe') (Join-Path $payload.FullName 'bin/anywk.exe')
  Set-Content (Join-Path $payload.FullName 'LICENSE') 'Synthetic updater test payload'
  Set-Content (Join-Path $payload.FullName 'version.txt') $version
  & $Compiler /Q "/DMyAppVersion=$version" "/DSourceDir=$payload" "/DOutputDir=$root" "/DOutputBase=setup-$version" $scriptPath
  if ($LASTEXITCODE -ne 0) { throw "Could not compile production installer for $version" }
  $fixtures[$version] = @{
    Setup = Join-Path $root "setup-$version.exe"
    Hash = (Get-FileHash -Algorithm SHA256 (Join-Path $payload.FullName 'anywork.exe')).Hash
  }
}
$setup = $fixtures[$newVersion].Setup
$common = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/NORESTARTAPPLICATIONS',
  '/NOCLOSEAPPLICATIONS', "/DIR=`"$installed`"")
function Start-Setup([string[]]$Extra, [string]$Installer = $setup) {
  Start-Process -FilePath $Installer -ArgumentList ($common + $Extra) -WindowStyle Hidden -PassThru
}
function Wait-Setup($Process) {
  if (-not $Process.WaitForExit(75000)) {
    & "$env:SystemRoot/System32/taskkill.exe" /PID $Process.Id /T /F | Out-Host
    $null = $Process.WaitForExit(5000)
    throw 'Installer exceeded its process-wait budget'
  }
  $Process.Refresh()
}
function Wait-File([string]$Path, $Process, [string]$ExpectedVersion) {
  $deadline = [DateTime]::UtcNow.AddSeconds(10)
  while (-not ((Test-Path -LiteralPath $Path) -and
    ((Get-Content -LiteralPath $Path -Raw) -ceq $ExpectedVersion))) {
    if ($Process.HasExited -or [DateTime]::UtcNow -ge $deadline) {
      throw "Process did not write version $ExpectedVersion to $Path"
    }
    Start-Sleep -Milliseconds 20
  }
}

function Assert-InstalledVersion([string]$Version) {
  if ((Get-Content (Join-Path $installed 'version.txt')).Trim() -cne $Version) {
    throw "Installed payload marker does not match $Version"
  }
  foreach ($name in @('anywork.exe', 'bin/anywk.exe')) {
    $path = Join-Path $installed $name
    if ((Get-Item -LiteralPath $path).VersionInfo.FileVersion -cne "$Version.0" -or
      (Get-FileHash -Algorithm SHA256 $path).Hash -cne $fixtures[$Version].Hash) {
      throw "Installed $name does not match compiled fixture $Version"
    }
  }
}

function Read-TestPath {
  $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($environmentKey)
  try {
    $key.GetValue('Path', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
  } finally { $key.Dispose() }
}
function Write-TestPath([string]$Value) {
  $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($environmentKey)
  try { $key.SetValue('Path', $Value, [Microsoft.Win32.RegistryValueKind]::ExpandString) }
  finally { $key.Dispose() }
}
function Assert-TestPath([string]$Expected) {
  if ((Read-TestPath) -cne $Expected) { throw 'Installer changed unrelated PATH entries or duplicated its CLI directory' }
}
function Uninstall-Fixture {
  $uninstaller = Join-Path $installed 'unins000.exe'
  # Inno's temporary clone deletes the original executable after its exit.
  # PowerShell's -Wait joins the entire tree before the next installation.
  $process = Start-Process $uninstaller -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -WindowStyle Hidden -PassThru -Wait
  if ($process.ExitCode -ne 0) { throw "Uninstall failed: $($process.ExitCode)" }
}
$basePath = 'C:\existing tools;%USERPROFILE%\original;;'
$cliPath = Join-Path $installed 'bin'
$expectedPath = "$basePath;$cliPath"
try {
  Write-TestPath $basePath
  foreach ($mode in @('exit', '1')) {
    $process = Start-Setup -Extra @() -Installer ($fixtures[$oldVersion].Setup)
    Wait-Setup $process
    if ($process.ExitCode -ne 0) { throw "Old-version install failed: $($process.ExitCode)" }
    Assert-InstalledVersion $oldVersion
    Assert-TestPath $expectedPath
    $process = Start-Setup @("/ANYWORKUPDATE=$mode", '/ANYWORKWAITPID=invalid', "/LOG=`"$root/invalid-$mode.log`"")
    Wait-Setup $process
    if ($process.ExitCode -eq 0) {
      throw "Update mode $mode ignored an invalid old-process identity"
    }
    Assert-InstalledVersion $oldVersion

    foreach ($marker in @('ready', 'release', 'restarted')) {
      $path = Join-Path $installed $marker
      if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path }
    }
    $process = $null
    $held = $null
    $oldProcess = Start-Process (Join-Path $installed 'anywork.exe') -ArgumentList 'hold' -WindowStyle Hidden -PassThru
    try {
      Wait-File (Join-Path $installed 'ready') $oldProcess "$oldVersion.0"
      $log = Join-Path $root "wait-$mode.log"
      $process = Start-Setup @("/ANYWORKUPDATE=$mode", "/ANYWORKWAITPID=$($oldProcess.Id)", "/LOG=`"$log`"")
      # Keep the old image loaded until Setup has observed it. The installer must
      # neither replace files nor finish while that process is alive.
      $deadline = [DateTime]::UtcNow.AddSeconds(10)
      while (-not ((Test-Path -LiteralPath $log) -and
        (Select-String -LiteralPath $log -SimpleMatch 'Waiting for application process' -Quiet))) {
        if ($process.HasExited -or [DateTime]::UtcNow -ge $deadline) {
          throw "Update mode $mode did not wait for the old application"
        }
        Start-Sleep -Milliseconds 20
      }
      # Only the current restart mode crosses the old 30s installer limit.
      # Start from Setup's wait acknowledgement so scheduling/startup time
      # cannot shorten the interval. A 35s hold leaves 25s below the new limit.
      $held = [Diagnostics.Stopwatch]::StartNew()
      if ($mode -eq '1') {
        while ($held.Elapsed.TotalSeconds -lt 35) {
          if ($process.HasExited -or $oldProcess.HasExited) {
            throw 'Installer or old application exited before the watchdog-boundary release'
          }
          if ((Get-Content (Join-Path $installed 'version.txt')).Trim() -cne $oldVersion -or
            (Test-Path (Join-Path $installed 'restarted'))) {
            throw 'Installer replaced or restarted the application before the old process exited'
          }
          Start-Sleep -Milliseconds 100
        }
      }
      Assert-InstalledVersion $oldVersion
    } finally {
      if ($null -ne $held) { $held.Stop() }
      Set-Content (Join-Path $installed 'release') 'yes'
      if (-not $oldProcess.WaitForExit(5000)) {
        Stop-Process -Id $oldProcess.Id -Force
        $null = $oldProcess.WaitForExit(5000)
        throw 'Old application fixture did not exit'
      }
      if ($null -ne $process -and -not $process.HasExited) { Wait-Setup $process }
    }
    if ($oldProcess.ExitCode -ne 0) { throw 'Old application fixture exceeded its release deadline' }
    if ($process.ExitCode -ne 0) {
      throw "Update mode $mode failed to upgrade after the old application exited"
    }
    Assert-InstalledVersion $newVersion
    $restarted = Join-Path $installed 'restarted'
    if ($mode -eq '1') {
      Wait-File $restarted ([Diagnostics.Process]::GetCurrentProcess()) "$newVersion.0"
    } elseif ((Test-Path -LiteralPath $restarted) -or
      (Select-String -LiteralPath $log -SimpleMatch '-- Run entry --' -Quiet)) {
      throw 'The published exit-only client unexpectedly restarted'
    }
    Assert-TestPath $expectedPath
    Write-Output "PASS: mode=$mode rejects invalid PID, waits for real exit (held $($held.Elapsed.TotalSeconds.ToString('F1'))s), upgrades $oldVersion to $newVersion, restart=$($mode -eq '1')"
    Uninstall-Fixture
    Assert-TestPath $basePath
  }

  # An equivalent pre-existing entry belongs to the user, even when its case,
  # quotes and trailing slash differ from the installation directory.
  $preExisting = $basePath + ';"' + $cliPath.ToUpperInvariant() + '\"'
  Write-TestPath $preExisting
  $process = Start-Setup @('/TASKS="addtopath"')
  Wait-Setup $process
  if ($process.ExitCode -ne 0) { throw 'Install with pre-existing PATH failed' }
  Assert-TestPath $preExisting
  Uninstall-Fixture
  Assert-TestPath $preExisting

  Write-TestPath $basePath
  $process = Start-Setup @('/MERGETASKS="!addtopath"')
  Wait-Setup $process
  if ($process.ExitCode -ne 0) { throw 'Install with PATH task disabled failed' }
  Assert-TestPath $basePath
  Uninstall-Fixture
  Assert-TestPath $basePath
  Write-Output 'PASS: user PATH default addition, upgrade deduplication, uninstall restoration, pre-existing entry and opt-out'
  @{ defaultAddition = $true; upgradeDeduplication = $true; uninstallRestoration = $true;
     preExistingPreserved = $true; optOut = $true } | ConvertTo-Json |
    Set-Content (Join-Path $root 'path-report.json') -Encoding utf8
} finally {
  [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree($registryRoot, $false)
}
