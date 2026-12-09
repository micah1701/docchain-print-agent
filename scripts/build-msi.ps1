# Builds the installer: dist\DocChainPrintAgent-<version>-x64.msi, and beside it
# the .msi.sha256 that people compare before installing and the unsigned
# .update.json statement that the release workflow signs.
#   powershell -ExecutionPolicy Bypass -File scripts/build-msi.ps1 [-SkipBuild]
# Needs Rust, pnpm and (fetched here, checked by SHA-256) WiX 3.14.1 and pdfium.
# -SkipBuild packages the release executables already in target\release.
param([switch]$SkipBuild)
$ErrorActionPreference = "Stop"

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$version = (Select-String -Path (Join-Path $root "Cargo.toml") -Pattern '^version = "([^"]+)"' |
  Select-Object -First 1).Matches[0].Groups[1].Value
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "Cargo.toml's version '$version' is not MAJOR.MINOR.PATCH" }

# WiX 3.14.1 (MS-RL). Its binaries are not signed, so the download is pinned.
$wixUrl = "https://github.com/wixtoolset/wix3/releases/download/wix3141rtm/wix314-binaries.zip"
$wixSha256 = "6ac824e1642d6f7277d0ed7ea09411a508f6116ba6fae0aa5f2c7daa2ff43d31"
$wix = Join-Path $root "tools\wix314"
if (-not (Test-Path (Join-Path $wix "light.exe"))) {
  $zip = Join-Path ([IO.Path]::GetTempPath()) "docchain-wix314.zip"
  Write-Host "Downloading $wixUrl"
  Invoke-WebRequest -Uri $wixUrl -OutFile $zip -UseBasicParsing
  $actual = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLowerInvariant()
  if ($actual -ne $wixSha256) { Remove-Item $zip; throw "WiX download has SHA-256 $actual, expected $wixSha256" }
  Expand-Archive $zip $wix -Force
  Remove-Item $zip
}

& (Join-Path $PSScriptRoot "fetch-pdfium.ps1")
$pdfium = Join-Path $root "pdfium"
$bin = Join-Path $root "target\release"

if (-not $SkipBuild) {
  Push-Location $root
  try {
    cargo build --release -p docchain-print-agent
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    Push-Location (Join-Path $root "apps\tray")
    try {
      pnpm install --frozen-lockfile
      if ($LASTEXITCODE -ne 0) { throw "pnpm install failed" }
      pnpm tauri build
      if ($LASTEXITCODE -ne 0) { throw "tauri build failed" }
    } finally { Pop-Location }
  } finally { Pop-Location }
}
foreach ($exe in "docchain-print-agent.exe", "docchain-print-tray.exe") {
  if (-not (Test-Path (Join-Path $bin $exe))) { throw "$exe is not in $bin (build without -SkipBuild)" }
}

# Third-party notices: pdfium's build and the libraries compiled into it.
$stage = Join-Path $root "target\msi"
New-Item -ItemType Directory -Force $stage | Out-Null
$notices = New-Object System.Text.StringBuilder
[void]$notices.AppendLine("Doc Chain print agent ${version}: third-party notices")
[void]$notices.AppendLine("")
[void]$notices.AppendLine("pdfium.dll is PDFium (pdfium.googlesource.com), built by bblanchon/pdfium-binaries ($((Get-Content (Join-Path $pdfium 'RELEASE')).Split(' ')[0])).")
$sections = @(@{ Name = "pdfium-binaries build scripts"; Path = Join-Path $pdfium "LICENSE" })
foreach ($file in Get-ChildItem (Join-Path $pdfium "licenses") | Sort-Object Name) {
  $sections += @{ Name = $file.BaseName; Path = $file.FullName }
}
foreach ($section in $sections) {
  [void]$notices.AppendLine("")
  [void]$notices.AppendLine(("=" * 78))
  [void]$notices.AppendLine($section.Name)
  [void]$notices.AppendLine(("=" * 78))
  [void]$notices.AppendLine((Get-Content -Raw -Encoding UTF8 $section.Path).Trim())
}
[IO.File]::WriteAllText((Join-Path $stage "THIRD-PARTY-NOTICES.txt"), $notices.ToString(), (New-Object System.Text.UTF8Encoding $true))

$installer = Join-Path $root "installer"
$obj = Join-Path $stage "Product.wixobj"
$dist = Join-Path $root "dist"
New-Item -ItemType Directory -Force $dist | Out-Null
$msi = Join-Path $dist "DocChainPrintAgent-$version-x64.msi"
$ext = @("-ext", "WixUIExtension", "-ext", "WixUtilExtension")

& (Join-Path $wix "candle.exe") -nologo -arch x64 @ext `
  "-dVersion=$version" "-dBin=$bin" "-dPdfium=$pdfium" "-dStage=$stage" `
  "-dIcon=$(Join-Path $root 'apps\tray\src-tauri\icons\icon.ico')" "-dSourceDir=$installer" `
  -out $obj (Join-Path $installer "Product.wxs")
if ($LASTEXITCODE -ne 0) { throw "candle failed" }
Remove-Item "$msi*" -ErrorAction SilentlyContinue
# ICE43 and ICE57 expect a per-user install's Start menu shortcut; this
# install is per-machine (ALLUSERS=1), where they are false alarms.
& (Join-Path $wix "light.exe") -nologo @ext -cultures:en-us -spdb -sice:ICE43 -sice:ICE57 -out $msi $obj
if ($LASTEXITCODE -ne 0) { Remove-Item "$msi*" -ErrorAction SilentlyContinue; throw "light failed" }

# sha256sum's format, so `sha256sum -c` works as well as Get-FileHash.
$hash = (Get-FileHash -Algorithm SHA256 $msi).Hash.ToLowerInvariant()
$name = Split-Path $msi -Leaf
[IO.File]::WriteAllText("$msi.sha256", "$hash  $name`n", (New-Object System.Text.UTF8Encoding $false))

# The update statement agents check before installing; the release workflow
# signs it (docchain-release sign), which a local build cannot.
$statement = $msi -replace '\.msi$', '.update.json'
Push-Location $root
try {
  cargo run -q -p docchain-release -- statement $msi --out $statement
  if ($LASTEXITCODE -ne 0) { throw "writing the update statement failed" }
} finally { Pop-Location }
Write-Host ""
Write-Host "Built $msi"
Write-Host "SHA-256 $hash"
