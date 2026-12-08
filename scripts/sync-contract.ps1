# Copies the print protocol's schema and fixtures from a Doc Chain checkout
# into contract/, and records the commit they came from.
#   scripts/sync-contract.ps1 [-DocChain ..\docchain]
param([string]$DocChain = (Join-Path $PSScriptRoot "..\..\docchain"))
$ErrorActionPreference = "Stop"

$source = Join-Path $DocChain "packages\print-protocol"
if (-not (Test-Path (Join-Path $source "schema"))) { throw "No print-protocol schema under $source" }
$contract = Join-Path $PSScriptRoot "..\contract"

foreach ($dir in "schema", "fixtures") {
  $target = Join-Path $contract $dir
  if (Test-Path $target) { Remove-Item -Recurse -Force $target }
  Copy-Item -Recurse (Join-Path $source $dir) $target
}

$commit = (git -C $DocChain rev-parse HEAD).Trim()
$dirty = git -C $DocChain status --porcelain -- packages/print-protocol
if ($dirty) { $commit = "$commit (with uncommitted changes)" }
$version = (Get-Content (Join-Path $contract "schema\v1.json") -Raw | ConvertFrom-Json)."x-docchain".protocolVersion

$sourceMd = Join-Path $contract "SOURCE.md"
$text = Get-Content $sourceMd -Raw
$text = $text -replace '(?m)^- Doc Chain commit: .*$', "- Doc Chain commit: ``$commit``"
$text = $text -replace '(?m)^- Protocol version: .*$', "- Protocol version: $version"
Set-Content -Path $sourceMd -Value $text.TrimEnd() -Encoding utf8
Write-Host "Contract synced from $commit"
