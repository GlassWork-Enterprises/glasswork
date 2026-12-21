param(
  [Parameter(Mandatory = $true)]
  [string]$InstallerPath,

  [switch]$AllowLocal
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if ($env:CI -ne 'true' -and -not $AllowLocal) {
  throw 'This script installs and uninstalls GlassWork. Run it in CI or pass -AllowLocal explicitly.'
}

$installer = (Resolve-Path -LiteralPath $InstallerPath).Path
# A private encrypted credential store for every launch below, as
# unix-package-smoke.sh exports: the app reads this name
# (storage/keychain.rs) instead of the signed-in user's Windows Credential
# Manager. Independent of GLASSWORK_SMOKE_IPC, which only enables the first
# launch's IPC chain: it stays set through handoff and crash recovery.
$smokeStateRoot = Join-Path ([System.IO.Path]::GetTempPath()) "glasswork-smoke-$([guid]::NewGuid().ToString('N'))"
$env:GLASSWORK_SMOKE_STATE_DIR = Join-Path $smokeStateRoot 'credentials'
$appProcess = $null
$secondaryProcess = $null
$installRoot = $null

function Invoke-CheckedProcess {
  param(
    [Parameter(Mandatory = $true)]
    [string]$FilePath,
    [Parameter(Mandatory = $true)]
    [string]$ArgumentList
  )

  $process = Start-Process -FilePath $FilePath -ArgumentList $ArgumentList -Wait -PassThru
  if ($process.ExitCode -ne 0) {
    throw "'$FilePath $ArgumentList' exited with code $($process.ExitCode)."
  }
}

function Find-GlassWorkInstall {
  $roots = @(
    (Join-Path $env:LOCALAPPDATA 'GlassWork'),
    (Join-Path $env:LOCALAPPDATA 'Programs\GlassWork')
  )
  foreach ($root in $roots) {
    $binary = Join-Path $root 'GlassWork.exe'
    if (Test-Path -LiteralPath $binary) {
      return @{ Root = $root; Binary = $binary }
    }
  }

  $uninstallKeys = @(
    'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*',
    'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*',
    'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*'
  )
  foreach ($key in $uninstallKeys) {
    $entry = Get-ItemProperty -Path $key -ErrorAction SilentlyContinue |
      Where-Object { $_.DisplayName -eq 'GlassWork' } |
      Select-Object -First 1
    if ($null -eq $entry) {
      continue
    }
    if ($entry.InstallLocation) {
      $binary = Join-Path $entry.InstallLocation 'GlassWork.exe'
      if (Test-Path -LiteralPath $binary) {
        return @{ Root = $entry.InstallLocation; Binary = $binary }
      }
    }
  }

  return $null
}

function Uninstall-GlassWork {
  param([string]$Root)

  if (-not $Root -or -not (Test-Path -LiteralPath $Root)) {
    return
  }
  $uninstaller = Get-ChildItem -LiteralPath $Root -Recurse -File -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -match '^uninstall.*\.exe$' } |
    Select-Object -First 1
  if ($null -eq $uninstaller) {
    throw "GlassWork installed at '$Root', but no NSIS uninstaller was found."
  }
  Invoke-CheckedProcess -FilePath $uninstaller.FullName -ArgumentList '/S'

  $deadline = (Get-Date).AddSeconds(30)
  while ((Test-Path -LiteralPath (Join-Path $Root 'GlassWork.exe')) -and (Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 250
  }
  if (Test-Path -LiteralPath (Join-Path $Root 'GlassWork.exe')) {
    throw 'The silent uninstaller completed, but GlassWork.exe is still installed.'
  }
}

function Start-GlassWorkAndWaitForWindow {
  param(
    [Parameter(Mandatory = $true)]
    [string]$Binary,
    [Parameter(Mandatory = $true)]
    [string]$Label
  )

  $process = Start-Process -FilePath $Binary -PassThru
  $deadline = (Get-Date).AddSeconds(30)
  do {
    Start-Sleep -Milliseconds 250
    $process.Refresh()
    if ($process.HasExited) {
      throw "GlassWork $Label exited during startup with code $($process.ExitCode)."
    }
  } while ($process.MainWindowHandle -eq 0 -and (Get-Date) -lt $deadline)

  if ($process.MainWindowHandle -eq 0) {
    throw "GlassWork $Label stayed alive but did not create a native WebView2 window within 30 seconds."
  }
  Write-Host "::notice::GlassWork $Label created native window $($process.MainWindowHandle)"

  Start-Sleep -Seconds 3
  $process.Refresh()
  if ($process.HasExited) {
    throw "GlassWork $Label exited immediately after creating its window (code $($process.ExitCode))."
  }
  return $process
}

function Wait-ForGlassWorkState {
  $appData = Join-Path $env:APPDATA 'com.glasswork.app'
  $database = Join-Path $appData 'glasswork.db'
  $lock = Join-Path $appData 'glasswork.lock'
  $deadline = (Get-Date).AddSeconds(15)
  while (
    (-not (Test-Path -LiteralPath $database) -or -not (Test-Path -LiteralPath $lock)) -and
    (Get-Date) -lt $deadline
  ) {
    Start-Sleep -Milliseconds 250
  }
  if (-not (Test-Path -LiteralPath $database)) {
    throw "GlassWork opened a window but did not initialize its durable database at '$database'."
  }
  if (-not (Test-Path -LiteralPath $lock)) {
    throw "GlassWork opened a window but did not create its process lock at '$lock'."
  }
  Write-Host "::notice::Durable state initialized: $database"
}

function Wait-ForSmokeIpcMarker {
  # Written by the frontend after one real command chain through the live
  # WebView2 bridge (src/lib/smokeIpc.ts): create scratch spreadsheet ->
  # set_cell through the ledger -> range fetch -> smoke_ipc_write_marker.
  $marker = Join-Path (Join-Path $env:APPDATA 'com.glasswork.app') 'smoke-ipc-marker.txt'
  $deadline = (Get-Date).AddSeconds(15)
  while (-not (Test-Path -LiteralPath $marker) -and (Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 250
  }
  if (-not (Test-Path -LiteralPath $marker)) {
    throw "GlassWork did not write the smoke-IPC marker at '$marker' within 15 seconds; the webview -> IPC -> engine -> ledger -> projection round-trip did not complete."
  }
  # -Raw returns $null for an empty file; .Trim() on $null throws under
  # StrictMode, and an empty marker should fail the assert instead.
  $raw = Get-Content -LiteralPath $marker -Raw
  $content = if ($null -eq $raw) { '' } else { $raw.Trim() }
  if (-not $content.StartsWith('SMOKE_IPC_OK_')) {
    throw "The smoke-IPC round-trip failed. Marker content: '$content'"
  }
  Write-Host "::notice::Real-IPC round-trip echoed '$content' through the live bridge."
}

function Assert-NoDefenderDetection {
  param(
    [Parameter(Mandatory = $true)]
    [string[]]$Paths
  )

  if ($null -eq (Get-Command Get-MpThreatDetection -ErrorAction SilentlyContinue)) {
    Write-Host "::notice::Windows Defender cmdlets are unavailable; detection inspection skipped."
    return
  }

  $detections = @(Get-MpThreatDetection -ErrorAction SilentlyContinue)
  foreach ($detection in $detections) {
    $resources = @($detection.Resources)
    foreach ($resource in $resources) {
      foreach ($path in $Paths) {
        if ($resource -and $resource.IndexOf($path, [System.StringComparison]::OrdinalIgnoreCase) -ge 0) {
          throw "Windows Defender reported '$resource' for the GlassWork package."
        }
      }
    }
  }
  Write-Host '::notice::No Windows Defender detection references the installer or installed app.'
}

try {
  Write-Host "::notice::Installing '$installer' silently"
  Invoke-CheckedProcess -FilePath $installer -ArgumentList '/S'

  $installed = Find-GlassWorkInstall
  if ($null -eq $installed) {
    throw 'The NSIS installer succeeded, but the installed GlassWork.exe could not be located.'
  }
  $installRoot = $installed.Root
  $binary = $installed.Binary
  Write-Host "::notice::Installed binary: $binary"

  $pdfium = Get-ChildItem -LiteralPath $installRoot -Recurse -File -Filter 'pdfium.dll' |
    Select-Object -First 1
  if ($null -eq $pdfium) {
    throw 'The packaged application is missing its Windows PDFium sidecar.'
  }
  Write-Host "::notice::Packaged PDFium: $($pdfium.FullName)"

  # scripts/vendor-pdfium.sh puts the archive's license texts beside the
  # library; this proves the installer carried them.
  $pdfiumLicense = @(
    'LICENSE', 'licenses' |
      ForEach-Object { Join-Path $pdfium.DirectoryName $_ } |
      Where-Object { Test-Path -LiteralPath $_ } |
      ForEach-Object { Get-ChildItem -LiteralPath $_ -Recurse -File } |
      Select-String -SimpleMatch -List -Pattern 'The PDFium Authors'
  )
  if ($pdfiumLicense.Count -eq 0) {
    throw "The packaged PDFium ships without its license: no 'The PDFium Authors' in LICENSE or licenses\ beside $($pdfium.FullName)."
  }
  Write-Host "::notice::Packaged PDFium license: $($pdfiumLicense[0].Path)"

  # Settings opens this bundled resource (tauri.conf.json bundle.resources).
  $licenseList = Get-ChildItem -LiteralPath $installRoot -Recurse -File -Filter 'THIRD_PARTY_LICENSES.md' |
    Select-Object -First 1
  if ($null -eq $licenseList) {
    throw 'The packaged application is missing THIRD_PARTY_LICENSES.md.'
  }
  Write-Host "::notice::Packaged third-party license list: $($licenseList.FullName)"

  $signature = Get-AuthenticodeSignature -LiteralPath $binary
  Write-Host "::notice::Installed binary Authenticode status: $($signature.Status)"

  # Child processes inherit $env:, so the flag rides into the first launch
  # only; it is removed below before the secondary and crash-recovery
  # launches so they do not rerun the chain.
  $env:GLASSWORK_SMOKE_IPC = '1'
  $appProcess = Start-GlassWorkAndWaitForWindow -Binary $binary -Label 'first launch'
  Wait-ForGlassWorkState
  Wait-ForSmokeIpcMarker
  Remove-Item Env:GLASSWORK_SMOKE_IPC

  # The second process must hand off to the first instance rather than opening
  # another database connection or a second native window.
  $secondaryProcess = Start-Process -FilePath $binary -PassThru
  if (-not $secondaryProcess.WaitForExit(10000)) {
    throw 'A second GlassWork process remained alive instead of handing off to the primary instance.'
  }
  $appProcess.Refresh()
  if ($appProcess.HasExited) {
    throw 'The primary GlassWork process exited during the single-instance handoff.'
  }
  Write-Host '::notice::Single-instance handoff passed.'

  # Simulate an unclean quit. The restart must reclaim the stale PID lock,
  # reopen WAL-backed state, and create a stable WebView2 window.
  Stop-Process -Id $appProcess.Id -Force
  $appProcess.WaitForExit(5000)
  $appProcess = Start-GlassWorkAndWaitForWindow -Binary $binary -Label 'crash recovery'
  Wait-ForGlassWorkState
  Write-Host '::notice::Crash/restart recovery passed.'

  Assert-NoDefenderDetection -Paths @($installer, $installRoot)
} finally {
  if ($null -ne $secondaryProcess -and -not $secondaryProcess.HasExited) {
    Stop-Process -Id $secondaryProcess.Id -Force -ErrorAction SilentlyContinue
    $secondaryProcess.WaitForExit(5000)
  }
  if ($null -ne $appProcess -and -not $appProcess.HasExited) {
    $null = $appProcess.CloseMainWindow()
    if (-not $appProcess.WaitForExit(10000)) {
      Stop-Process -Id $appProcess.Id -Force -ErrorAction SilentlyContinue
      $appProcess.WaitForExit(5000)
    }
  }
  # Before the uninstall, which throws when it cannot finish.
  Remove-Item Env:GLASSWORK_SMOKE_STATE_DIR -ErrorAction SilentlyContinue
  Remove-Item -LiteralPath $smokeStateRoot -Recurse -Force -ErrorAction SilentlyContinue
  if ($installRoot) {
    Uninstall-GlassWork -Root $installRoot
  }
}

Write-Host 'Windows packaged-app smoke passed: silent install, sidecar, WebView2, durable state, real-IPC round-trip, single-instance handoff, crash recovery, Defender inspection, and silent uninstall.'
