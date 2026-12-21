# Native Word is the independent oracle. Run on Windows with desktop Word installed.
# Source documents remain untouched. Every output lives in a new timestamped directory.
param(
  [Parameter(Mandatory=$true)][string]$FixtureDirectory,
  [string]$OutputDirectory = (Join-Path $PWD ("word-results-" + (Get-Date -Format 'yyyyMMdd-HHmmss'))),
  [switch]$RoundTrip,
  [switch]$PauseForReview
)
$ErrorActionPreference = 'Stop'
$sourceRoot = (Resolve-Path $FixtureDirectory).Path
if (Test-Path $OutputDirectory) { throw 'Choose a new output directory so earlier evidence cannot be overwritten.' }
New-Item -ItemType Directory -Path $OutputDirectory | Out-Null
$outputRoot = (Resolve-Path $OutputDirectory).Path
$word = New-Object -ComObject Word.Application
$word.Visible = $true
$word.DisplayAlerts = -1 # Keep repair and compatibility prompts visible for the operator.
$word.AutomationSecurity = 3 # Inspect retained VBA without executing document macros.
$results = [System.Collections.Generic.List[object]]::new()
$files = Get-ChildItem -LiteralPath $sourceRoot -File | Where-Object { $_.Extension -in '.docx', '.docm' } | Sort-Object Name
try {
  foreach ($file in $files) {
    $document = $null
    $row = [ordered]@{
      file = $file.Name; source_sha256 = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLower()
      word_version = $word.Version; word_build = $word.Build; os = [Environment]::OSVersion.VersionString
      opened = $false; round_trip_opened = $false; output = $null; output_sha256 = $null
      paragraphs = $null; tables = $null; comments = $null; revisions = $null
      round_trip_paragraphs = $null; round_trip_tables = $null; round_trip_comments = $null; round_trip_revisions = $null
      operator_observations = 'PENDING: record repair prompts, layout, comment threads and review behavior here.'
      error = $null
    }
    try {
      # ConfirmConversions=false, ReadOnly=true, AddToRecentFiles=false.
      $document = $word.Documents.Open($file.FullName, $false, $true, $false)
      $row.opened = $true
      $row.paragraphs = $document.Paragraphs.Count
      $row.tables = $document.Tables.Count
      $row.comments = $document.Comments.Count
      $row.revisions = $document.Revisions.Count
      if ($PauseForReview) {
        $row.operator_observations = Read-Host "Inspect $($file.Name) in Word. Record repair prompts, layout, comments and revisions; press Enter to continue"
      }
      if ($RoundTrip) {
        $destination = Join-Path $outputRoot $file.Name
        $format = if ($file.Extension -eq '.docm') { 13 } else { 12 }
        $document.SaveAs2([ref]$destination, [ref]$format)
        $document.Close(0)
        [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($document)
        $document = $null # A failed reopen must not close the released source RCW again.
        $document = $word.Documents.Open($destination, $false, $true, $false)
        $row.round_trip_opened = $true
        $row.output = $destination
        $row.output_sha256 = (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash.ToLower()
        $row.round_trip_paragraphs = $document.Paragraphs.Count
        $row.round_trip_tables = $document.Tables.Count
        $row.round_trip_comments = $document.Comments.Count
        $row.round_trip_revisions = $document.Revisions.Count
        if ($PauseForReview) {
          $observation = Read-Host "Inspect the reopened copy of $($file.Name). Record differences or 'unchanged'; press Enter to continue"
          $row.operator_observations += "; Reopened: $observation"
        }
      }
    } catch { $row.error = $_.Exception.Message }
    finally {
      if ($null -ne $document) {
        $document.Close(0)
        [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($document)
      }
    }
    if ((Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLower() -ne $row.source_sha256) {
      throw "Source bytes changed unexpectedly: $($file.Name)"
    }
    $results.Add([pscustomobject]$row)
    $results | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $outputRoot 'results.json') -Encoding UTF8
  }
} finally {
  $word.Quit(0)
  [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($word)
}
Write-Host "Evidence written to $outputRoot. Fill in operator_observations before treating native interoperability as passed."
