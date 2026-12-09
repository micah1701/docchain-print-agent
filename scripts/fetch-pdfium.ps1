# Downloads the pdfium build the render crate is compiled against
# (pdfium-render feature pdfium_8179) into pdfium/, checking its SHA-256.
#   scripts/fetch-pdfium.ps1
# Builds by bblanchon/pdfium-binaries (pdfium is BSD-3-Clause / Apache-2.0;
# the licence ships in pdfium/LICENSE).
$ErrorActionPreference = "Stop"

$release = "chromium/8179"
$asset = "pdfium-win-x64.tgz"
$sha256 = "836a77c9053f624839c66010cddea7b675628a36b8831d2330178bb169d241b6"

$root = Join-Path $PSScriptRoot ".."
$target = Join-Path $root "pdfium"
$dll = Join-Path $target "pdfium.dll"
$stamp = Join-Path $target "RELEASE"
if ((Test-Path $dll) -and (Test-Path (Join-Path $target "licenses")) -and (Test-Path $stamp) -and ((Get-Content $stamp -Raw).Trim() -eq "$release $sha256")) {
  Write-Host "pdfium $release already in $target"
  exit 0
}

$download = Join-Path ([IO.Path]::GetTempPath()) "docchain-$asset"
$url = "https://github.com/bblanchon/pdfium-binaries/releases/download/$release/$asset"
Write-Host "Downloading $url"
Invoke-WebRequest -Uri $url -OutFile $download -UseBasicParsing
$actual = (Get-FileHash -Algorithm SHA256 $download).Hash.ToLowerInvariant()
if ($actual -ne $sha256) {
  Remove-Item $download
  throw "pdfium download has SHA-256 $actual, expected $sha256"
}

$extract = Join-Path ([IO.Path]::GetTempPath()) "docchain-pdfium-extract"
if (Test-Path $extract) { Remove-Item -Recurse -Force $extract }
New-Item -ItemType Directory $extract | Out-Null
# Windows' own tar (bsdtar): a Git Bash tar on PATH cannot read C:\ paths.
& (Join-Path $env:SystemRoot "System32\tar.exe") -xzf $download -C $extract
if ($LASTEXITCODE -ne 0) { throw "Could not extract $download" }

New-Item -ItemType Directory -Force $target | Out-Null
Copy-Item (Join-Path $extract "bin\pdfium.dll") $dll -Force
Copy-Item (Join-Path $extract "LICENSE") (Join-Path $target "LICENSE") -Force
# The licences of pdfium and the libraries built into it (shipped in the installer).
$licenses = Join-Path $target "licenses"
if (Test-Path $licenses) { Remove-Item -Recurse -Force $licenses }
Copy-Item (Join-Path $extract "licenses") $licenses -Recurse
Set-Content -Path $stamp -Value "$release $sha256" -Encoding ascii
Remove-Item -Recurse -Force $extract
Remove-Item $download
Write-Host "pdfium $release in $target"
