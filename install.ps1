# rex-ssh installer for Windows (PowerShell 5.1+).
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File install.ps1
#   or: irm https://github.com/hellolib/rex-ssh/releases/latest/download/install.ps1 | iex
#
# Environment overrides:
#   REX_SSH_RELEASE_REPO  GitHub repo (default hellolib/rex-ssh)
#   REX_SSH_VERSION       release tag (default latest)
#   REX_SSH_BIN_SRC       install this local binary instead of downloading
#   REX_SSH_NO_RELOAD=1   do not run `rex config reload`
#   REX_SSH_BIN / REX_SSH_DATA_DIR / REX_SSH_CODE_DIR  install paths

$ErrorActionPreference = 'Stop'

function Say([string]$msg) { Write-Host "==> $msg" }
function Warn([string]$msg) { Write-Warning $msg }
function Die([string]$msg) { Write-Error $msg; exit 1 }

$Repo = if ($env:REX_SSH_RELEASE_REPO) { $env:REX_SSH_RELEASE_REPO } else { 'hellolib/rex-ssh' }
$Version = if ($env:REX_SSH_VERSION) { $env:REX_SSH_VERSION } else { 'latest' }
$LocalApp = if ($env:LOCALAPPDATA) { $env:LOCALAPPDATA } else { Join-Path $env:USERPROFILE 'AppData\Local' }
$Roaming = if ($env:APPDATA) { $env:APPDATA } else { Join-Path $env:USERPROFILE 'AppData\Roaming' }
$DataDir = if ($env:REX_SSH_DATA_DIR) { $env:REX_SSH_DATA_DIR } else { Join-Path $LocalApp 'rex-ssh' }
$CodeDir = if ($env:REX_SSH_CODE_DIR) { $env:REX_SSH_CODE_DIR } else { Join-Path $Roaming 'rex\rex-ssh' }
$BinPath = if ($env:REX_SSH_BIN) { $env:REX_SSH_BIN } else { Join-Path $LocalApp 'Programs\rex-ssh\rex-ssh.exe' }
$RexCli = Join-Path $env:ProgramFiles 'Rex Server\rex.exe'
if (-not (Test-Path -LiteralPath $RexCli)) {
  $rex1 = Join-Path $LocalApp 'Superlogical\Rex\bin\rex.exe'
  if (Test-Path -LiteralPath $rex1) {
    $RexCli = $rex1
  } else {
    $cmd = Get-Command rex.exe -ErrorAction SilentlyContinue
    if ($cmd) { $RexCli = $cmd.Source } else { $RexCli = $null }
  }
}

New-Item -ItemType Directory -Force -Path (Split-Path -Parent $BinPath) | Out-Null

$tmpDir = Join-Path $env:TEMP ('rex-ssh-install-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
try {
  $asset = 'rex-ssh-windows-x86_64.exe'
  $tmpBin = Join-Path $tmpDir $asset
  if ($env:REX_SSH_BIN_SRC) {
    Say "use local binary $($env:REX_SSH_BIN_SRC)"
    Copy-Item -LiteralPath $env:REX_SSH_BIN_SRC -Destination $tmpBin -Force
  } else {
    if ($Version -eq 'latest') {
      $base = "https://github.com/$Repo/releases/latest/download"
    } else {
      $base = "https://github.com/$Repo/releases/download/$Version"
    }
    Say "download $asset"
    try {
      Invoke-WebRequest -UseBasicParsing -Uri "$base/$asset" -OutFile $tmpBin
      Invoke-WebRequest -UseBasicParsing -Uri "$base/SHA256SUMS" -OutFile (Join-Path $tmpDir 'SHA256SUMS')
    } catch {
      Die "failed to download $base/$asset : $($_.Exception.Message)"
    }
    $sums = Get-Content -LiteralPath (Join-Path $tmpDir 'SHA256SUMS') -Raw
    $line = ($sums -split "`r?`n") | Where-Object { $_ -match "\s$([regex]::Escape($asset))\s*$" } | Select-Object -First 1
    if (-not $line) { Die "SHA256SUMS has no entry for $asset" }
    $expected = ($line -split '\s+')[0].ToLowerInvariant()
    $actual = (Get-FileHash -LiteralPath $tmpBin -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected) { Die "checksum verification failed for $asset" }
    Say 'verify SHA256SUMS'
  }
  Say "install binary $BinPath"
  $stage = Join-Path (Split-Path -Parent $BinPath) ('.rex-ssh-' + [guid]::NewGuid().ToString('N') + '.tmp')
  Copy-Item -LiteralPath $tmpBin -Destination $stage -Force
  Move-Item -LiteralPath $stage -Destination $BinPath -Force
} finally {
  Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
}

Say 'initialize rex-ssh data and configuration'
& $BinPath init
if ($LASTEXITCODE -ne 0) { Die "rex-ssh init failed (exit $LASTEXITCODE)" }

if ($env:REX_SSH_NO_RELOAD -ne '1' -and $RexCli) {
  $out = & $RexCli config check 2>&1
  if ($LASTEXITCODE -eq 0) {
    & $RexCli config reload 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { Warn 'could not reload the running Rex server; it will load the config on next start' }
  } else {
    Warn 'rex config check reported an issue; fix your config before using the plugin'
  }
}

Say 'installed rex-ssh'
Write-Host "    binary : $BinPath"
Write-Host "    code   : $CodeDir"
Write-Host "    data   : $DataDir"
Write-Host 'Add this to %APPDATA%\rex\init.lua for custom options:'
Write-Host '    require("rex-ssh").setup{ key = "ctrl+alt+s" }'
