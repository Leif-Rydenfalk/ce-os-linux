# ce-net.com/win — 1-Command Native Windows 10/11 Mesh Joiner & ce-os App Installer
# Usage (Windows PowerShell, zero Admin required, never wipes Windows):
#   irm https://ce-net.com/win | iex
#
# What this does:
#   1. Refuses symlinks / reparse points on every target path.
#   2. Uses local CEPAYLOAD USB-C binaries if plugged in, otherwise downloads verified
#      ce-net-setup.exe + ce-os-windows.exe + SHA256SUMS over TLS 1.2+ HTTPS.
#   3. Verifies SHA-256 hashes (fail-closed — refuses tampered or mismatched binaries).
#   4. Runs ce-net-setup.exe --auto (pure-Rust RFC 8410 Ed25519 identity, zero OpenSSL/Python,
#      ce://devices registration, HKCU ce:// protocol handler, Start Menu shortcut, launches ce-os-windows.exe).
$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$UserSid   = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value

function Assert-NotReparsePoint([string]$PathToCheck) {
  if (Test-Path -LiteralPath $PathToCheck) {
    $Item = Get-Item -LiteralPath $PathToCheck -Force
    if (($Item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
      throw "ce-net: refusing to write through symlink/reparse point: $PathToCheck"
    }
  }
}

function Assert-AncestorsSafe([string]$PathToCheck) {
  $CheckDir = $PathToCheck
  while ($CheckDir) {
    Assert-NotReparsePoint $CheckDir
    $Next = Split-Path -Parent $CheckDir
    if (-not $Next -or $Next -eq $CheckDir) { break }
    $CheckDir = $Next
  }
}

function Write-Utf8Atomic([string]$DestPath, [string]$Content) {
  Assert-NotReparsePoint $DestPath
  $Parent = Split-Path -Parent $DestPath
  Assert-AncestorsSafe $Parent
  New-Item -ItemType Directory -Force -Path $Parent | Out-Null
  $TmpPath = Join-Path $Parent (".tmp-" + [System.Guid]::NewGuid().ToString("N"))
  [System.IO.File]::WriteAllText($TmpPath, $Content, $Utf8NoBom)
  Move-Item -Force -LiteralPath $TmpPath -Destination $DestPath
}

function Parse-Sha256Sums([string]$Text) {
  $Map = @{}
  foreach ($Line in ($Text -split "`r?`n")) {
    $Trim = $Line.Trim()
    if (-not $Trim -or $Trim.StartsWith("#")) { continue }
    if ($Trim -match '^([0-9a-fA-F]{64})\s+\*?\.?/?([^\s/\\]+)$') {
      $Map[$Matches[2].ToLowerInvariant()] = $Matches[1].ToLowerInvariant()
    }
  }
  return $Map
}

function Assert-FileSha256([string]$FilePath, [string]$ExpectedHex) {
  if (-not $ExpectedHex) {
    throw "ce-net: missing SHA-256 entry in SHA256SUMS for $(Split-Path -Leaf $FilePath)"
  }
  $Actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $FilePath).Hash.ToLowerInvariant()
  if ($Actual -ne $ExpectedHex.ToLowerInvariant()) {
    Remove-Item -Force -LiteralPath $FilePath -ErrorAction SilentlyContinue
    throw "ce-net: SHA-256 verification FAILED for $(Split-Path -Leaf $FilePath) (expected $ExpectedHex, got $Actual)"
  }
}

if ([Environment]::Is64BitOperatingSystem -ne $true) {
  throw "ce-net: 64-bit Windows 10/11 (x86_64) is required for native ce-os-windows.exe."
}

$CeHome     = if ($env:CE_NET_HOME) { $env:CE_NET_HOME } else { Join-Path $HOME ".ce-net" }
$InstallDir = if ($env:CE_OS_WIN_INSTALL_DIR) { $env:CE_OS_WIN_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "ce-os\bin" }
$StageDir   = Join-Path $env:LOCALAPPDATA ("ce-os\stage-" + [System.Guid]::NewGuid().ToString("N"))
$BaseUrl    = if ($env:CE_NET_WIN_BASE_URL) { $env:CE_NET_WIN_BASE_URL.TrimEnd("/") } else { "https://ce-net.com/win" }
$FallbackUrl = "https://github.com/Leif-Rydenfalk/ce-os-linux/releases/download/win-latest"

if (-not $BaseUrl.StartsWith("https://")) {
  throw "ce-net: refusing non-HTTPS download origin: $BaseUrl"
}

foreach ($Dir in @($CeHome, (Join-Path $CeHome "identity"), (Join-Path $CeHome "devices"), $InstallDir, $StageDir)) {
  Assert-AncestorsSafe $Dir
  New-Item -ItemType Directory -Force -Path $Dir | Out-Null
}

# Lock private identity dir strictly to the current Windows user SID
& icacls (Join-Path $CeHome "identity") /inheritance:r /grant:r "*${UserSid}:(OI)(CI)F" | Out-Null
if ($LASTEXITCODE -ne 0) { throw "ce-net: icacls failed on identity directory (exit $LASTEXITCODE)" }

# 1. Check for plugged-in CEPAYLOAD USB-C stick first (offline/instant village onboarding)
$PayloadSource = $null
foreach ($Drive in [System.IO.DriveInfo]::GetDrives()) {
  if ($Drive.IsReady) {
    $Cand1 = Join-Path $Drive.RootDirectory.FullName "windows"
    $Cand2 = $Drive.RootDirectory.FullName
    if ((Test-Path -LiteralPath (Join-Path $Cand1 "ce-os-windows.exe")) -and (Test-Path -LiteralPath (Join-Path $Cand1 "SHA256SUMS"))) {
      $PayloadSource = $Cand1
      break
    } elseif ((Test-Path -LiteralPath (Join-Path $Cand2 "ce-os-windows.exe")) -and (Test-Path -LiteralPath (Join-Path $Cand2 "SHA256SUMS"))) {
      $PayloadSource = $Cand2
      break
    }
  }
}

try {
  if ($PayloadSource) {
    Write-Host "ce-net: detected CEPAYLOAD USB stick at $PayloadSource (verifying SHA-256...)"
    Copy-Item -LiteralPath (Join-Path $PayloadSource "SHA256SUMS") -Destination (Join-Path $StageDir "SHA256SUMS") -Force
    $SetupSrc = Join-Path $PayloadSource "ce-net-setup.exe"
    if (-not (Test-Path -LiteralPath $SetupSrc)) { $SetupSrc = Join-Path $PayloadSource "CE-Net-Setup.exe" }
    Copy-Item -LiteralPath $SetupSrc -Destination (Join-Path $StageDir "ce-net-setup.exe") -Force
    Copy-Item -LiteralPath (Join-Path $PayloadSource "ce-os-windows.exe") -Destination (Join-Path $StageDir "ce-os-windows.exe") -Force
    foreach ($OptCfg in @("ce-wifi.conf", "ce-mesh.conf")) {
      $OptPath = Join-Path $PayloadSource $OptCfg
      if (Test-Path -LiteralPath $OptPath) {
        Copy-Item -LiteralPath $OptPath -Destination (Join-Path $StageDir $OptCfg) -Force
      }
    }
  } else {
    Write-Host "ce-net: downloading verified native Windows app from $BaseUrl ..."
    $Sources = @($BaseUrl, $FallbackUrl)
    $Downloaded = $false
    foreach ($Origin in $Sources) {
      try {
        Invoke-WebRequest -UseBasicParsing -Uri "$Origin/SHA256SUMS" -OutFile (Join-Path $StageDir "SHA256SUMS")
        Invoke-WebRequest -UseBasicParsing -Uri "$Origin/ce-net-setup.exe" -OutFile (Join-Path $StageDir "ce-net-setup.exe")
        Invoke-WebRequest -UseBasicParsing -Uri "$Origin/ce-os-windows.exe" -OutFile (Join-Path $StageDir "ce-os-windows.exe")
        $Downloaded = $true
        break
      } catch {
        Write-Host "ce-net: source $Origin unavailable ($($_.Exception.Message)), trying next mirror..."
      }
    }
    if (-not $Downloaded) {
      throw "ce-net: unable to download verified Windows binaries from $BaseUrl or $FallbackUrl"
    }
  }

  # 2. Fail-closed SHA-256 verification before executing any binary
  $SumsText = Get-Content -Raw -LiteralPath (Join-Path $StageDir "SHA256SUMS")
  $Sums = Parse-Sha256Sums $SumsText
  Assert-FileSha256 (Join-Path $StageDir "ce-net-setup.exe") $Sums["ce-net-setup.exe"]
  Assert-FileSha256 (Join-Path $StageDir "ce-os-windows.exe") $Sums["ce-os-windows.exe"]
  Write-Host "ce-net: SHA-256 verified for ce-net-setup.exe and ce-os-windows.exe"

  # 3. Install ce-net-setup.exe alongside ce-os-windows.exe and add user install dir to User PATH
  $InstalledSetup = Join-Path $InstallDir "ce-net-setup.exe"
  Assert-NotReparsePoint $InstalledSetup
  Assert-AncestorsSafe $InstallDir
  Copy-Item -LiteralPath (Join-Path $StageDir "ce-net-setup.exe") -Destination $InstalledSetup -Force
  $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
  if (-not $UserPath) { $UserPath = "" }
  if (-not ($UserPath.Split(";") -contains $InstallDir)) {
    $NewPath = if ($UserPath) { "$UserPath;$InstallDir" } else { $InstallDir }
    [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
  }

  # 4. Write AI skill instructions for Claude / Codex / Gemini / OpenClaw
  $SkillDoc = @'
---
name: ce-net
description: Native Windows ce-os app, Ed25519 mesh identity, ce://devices, OpenClaw AI + M-Pesa QR (pay.mpesa), Kindly Comms, and winget open-source apps.
---

# ce-net on Windows 10/11

- Native desktop app: `%LOCALAPPDATA%\ce-os\bin\ce-os-windows.exe` (Win11 Fluent Light-Theme + Bottom-Right Corner Island)
- Re-run onboarding / sync: `%LOCALAPPDATA%\ce-os\bin\ce-net-setup.exe --auto`
- Ed25519 identity: `~/.ce-net/identity/{node.key,node.pub,node-id}`
- Device registration: `~/.ce-net/devices/self.json` (`ce://devices`)
- Safe compute sandbox: Win32 Job Object hard CPU/RAM caps + Docker Desktop `--network=none` + WSL2 caps
- Canonical URIs: `ce://devices`, `ce://llm/auto`, `ce://comms/send`, `ce://market/win/*`
'@
  foreach ($SkillTarget in @(
    (Join-Path $CeHome "AI-INSTRUCTIONS.md"),
    (Join-Path $HOME ".claude\skills\ce-net\SKILL.md"),
    (Join-Path $HOME ".codex\skills\ce-net\SKILL.md"),
    (Join-Path $HOME ".gemini\skills\ce-net\SKILL.md")
  )) {
    Write-Utf8Atomic $SkillTarget $SkillDoc
  }

  # 5. Execute native pure-Rust setup binary (creates Ed25519 key, registers ce://devices, launches ce-os-windows.exe)
  $SetupArgs = @("--auto", "--payload-dir", $StageDir, "--install-dir", $InstallDir)
  if ($env:CE_NET_WIN_NO_LAUNCH -eq "1") { $SetupArgs += "--no-launch" }
  if ($env:CE_NET_WIN_OFFLINE -eq "1")   { $SetupArgs += "--offline" }
  & (Join-Path $StageDir "ce-net-setup.exe") @SetupArgs
  if ($LASTEXITCODE -ne 0) {
    throw "ce-net: ce-net-setup.exe exited with code $LASTEXITCODE"
  }
} finally {
  Remove-Item -Recurse -Force -LiteralPath $StageDir -ErrorAction SilentlyContinue
}
