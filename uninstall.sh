#!/usr/bin/env bash
# rex-ssh uninstaller.
#
# Usage:
#   ./uninstall.sh           remove plugin code/binaries and config markers;
#                            keep data directory and keyring credentials
#   ./uninstall.sh --purge   also remove keyring entries, data directory and backups

set -euo pipefail

PURGE=0
for arg in "$@"; do
  case "$arg" in
    --purge) PURGE=1 ;;
    -h|--help)
      sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "uninstall.sh: unknown argument: $arg" >&2
      exit 2
      ;;
  esac
done

info() { printf '==> %s\n' "$*"; }
warn() { printf 'warning: %s\n' "$*" >&2; }

find_rex_cli() {
  if command -v rex >/dev/null 2>&1; then
    command -v rex
    return 0
  fi
  local candidate
  for candidate in \
    "$HOME/Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS/rex" \
    "$HOME/.local/bin/rex" \
    "/usr/local/bin/rex" \
    "/opt/homebrew/bin/rex"; do
    if [ -x "$candidate" ]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  return 1
}

HOME_DIR="${HOME:?HOME is not set}"
case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*)
    IS_WINDOWS=1
    CONFIG_HOME="${XDG_CONFIG_HOME:-${APPDATA:-$HOME_DIR/AppData/Roaming}}"
    DATA_HOME="${XDG_DATA_HOME:-${LOCALAPPDATA:-$HOME_DIR/AppData/Local}}"
    ;;
  *)
    IS_WINDOWS=0
    CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME_DIR/.config}"
    DATA_HOME="${XDG_DATA_HOME:-$HOME_DIR/.local/share}"
    ;;
esac
if [ -n "${REX_CONFIG:-}" ]; then
  case "$REX_CONFIG" in
    *.lua) REX_CONFIG_DIR="$(dirname "$REX_CONFIG")" ;;
    *) REX_CONFIG_DIR="$REX_CONFIG" ;;
  esac
else
  REX_CONFIG_DIR="$CONFIG_HOME/rex"
fi
CODE_DIR="${REX_SSH_CODE_DIR:-$REX_CONFIG_DIR/rex-ssh}"
DATA_DIR="${REX_SSH_DATA_DIR:-$DATA_HOME/rex-ssh}"
if [ "$IS_WINDOWS" = "1" ]; then
  BIN_PATH="${REX_SSH_BIN:-$DATA_HOME/Programs/rex-ssh/rex-ssh.exe}"
  ASKPASS_PATH="${REX_SSH_ASKPASS:-$(dirname "$BIN_PATH")/rex-ssh-askpass.exe}"
else
  BIN_PATH="${REX_SSH_BIN:-$HOME_DIR/.local/bin/rex-ssh}"
  ASKPASS_PATH="${REX_SSH_ASKPASS:-$(dirname "$BIN_PATH")/rex-ssh-askpass}"
fi
SSH_DIR="${REX_SSH_SSH_DIR:-$HOME_DIR/.ssh}"
SSH_CONFIG="${REX_SSH_SSH_CONFIG:-$SSH_DIR/config}"
INIT_LUA="${REX_SSH_INIT_LUA:-$REX_CONFIG_DIR/init.lua}"

remove_markers_fallback() {
  command -v python3 >/dev/null 2>&1 || { warn "python3 not found; clean up $SSH_CONFIG and $INIT_LUA manually"; return 1; }
  SSH_CONFIG="$SSH_CONFIG" INIT_LUA="$INIT_LUA" python3 - <<'PY'
import os
from pathlib import Path

def strip_markers(path_str, start, end, resave=True):
    path = Path(os.path.expanduser(path_str))
    if not path.exists():
        return
    target = path.resolve()
    try:
        text = target.read_text()
    except OSError as e:
        print(f"cannot read {target}: {e}", file=os.sys.stderr)
        raise SystemExit(1)
    lines = text.splitlines(keepends=True)
    out = []
    skipping = False
    found = False
    for line in lines:
        s = line.strip()
        if s == start:
            if skipping:
                print(f"nested rex-ssh marker in {target}", file=os.sys.stderr)
                raise SystemExit(1)
            skipping = True
            found = True
            continue
        if s == end:
            if not skipping:
                print(f"unmatched rex-ssh end marker in {target}", file=os.sys.stderr)
                raise SystemExit(1)
            skipping = False
            continue
        if not skipping:
            out.append(line)
    if skipping:
        print(f"unclosed rex-ssh marker in {target}", file=os.sys.stderr)
        raise SystemExit(1)
    if not found:
        return
    new = "".join(out)
    if resave:
        while "\n\n\n" in new:
            new = new.replace("\n\n\n", "\n\n")
    mode = target.stat().st_mode & 0o777
    tmp = target.with_name(f".{target.name}.rex-ssh-tmp")
    tmp.write_text(new)
    os.chmod(tmp, mode)
    os.replace(tmp, target)

strip_markers(SSH_CONFIG, "# >>> rex-ssh managed include >>>", "# <<< rex-ssh managed include <<<", resave=False)
strip_markers(INIT_LUA, "-- >>> rex-ssh managed load >>>", "-- <<< rex-ssh managed load <<<", resave=True)
PY
}

purge_keyring_fallback() {
  local hosts_file="$DATA_DIR/hosts.json"
  [ -f "$hosts_file" ] || return 0
  case "$(uname -s)" in
    Darwin)
      command -v security >/dev/null 2>&1 || { warn "security not found; remove keyring entries manually (service rex-ssh)"; return 1; }
      ;;
    MINGW*|MSYS*|CYGWIN*)
      command -v powershell.exe >/dev/null 2>&1 || { warn "powershell.exe not found; remove Credential Manager entries manually (service rex-ssh)"; return 1; }
      MSYS_NO_PATHCONV=1 HOSTS_FILE="$hosts_file" powershell.exe -NoProfile -Command '
        $ErrorActionPreference = "Stop"
        $h = Get-Content -LiteralPath $env:HOSTS_FILE -Raw | ConvertFrom-Json
        $ids = @()
        if ($h.hosts) { $ids += $h.hosts.PSObject.Properties.Name }
        if ($h.pending_cleanup) { $ids += $h.pending_cleanup }
        $ids = $ids | Select-Object -Unique
        foreach ($id in $ids) {
          foreach ($kind in @("password","passphrase")) {
            $target = "host:" + $id + ":" + $kind + ".rex-ssh"
            & cmdkey.exe /delete:$target | Out-Null
          }
        }
        exit 0
      ' 2>/dev/null || { warn "failed to remove Credential Manager entries (service rex-ssh); remove them manually"; return 1; }
      return 0
      ;;
    *)
      if ! command -v secret-tool >/dev/null 2>&1; then
        warn "secret-tool not found; remove keyring entries manually (service rex-ssh)"
        return 1
      fi
      ;;
  esac
  command -v python3 >/dev/null 2>&1 || { warn "python3 not found; remove keyring entries manually (service rex-ssh)"; return 1; }
  local ids
  ids="$(python3 - "$hosts_file" <<'PY'
import json, sys
try:
    data = json.load(open(sys.argv[1]))
except Exception:
    data = {}
ids = []
hosts = data.get("hosts") or {}
if isinstance(hosts, dict):
    ids.extend(hosts.keys())
ids.extend(data.get("pending_cleanup") or [])
for i in sorted(set(ids)):
    print(i)
PY
)"
  local id kind failed=0 out
  while IFS= read -r id; do
    [ -n "$id" ] || continue
    for kind in password passphrase; do
      if [ "$(uname -s)" = "Darwin" ]; then
        if ! out="$(security delete-generic-password -s rex-ssh -a "host:${id}:${kind}" 2>&1)"; then
          case "$out" in
            *"could not be found"*) ;;
            *) warn "failed to remove keyring entry for host:${id}:${kind}"; failed=1 ;;
          esac
        fi
      else
        if ! secret-tool clear service rex-ssh username "host:${id}:${kind}" 2>/dev/null; then
          warn "failed to remove keyring entry for host:${id}:${kind}"
          failed=1
        fi
      fi
    done
  done <<< "$ids"
  return "$failed"
}

if [ -x "$BIN_PATH" ] || [ -f "$BIN_PATH" ]; then
  if [ "$IS_WINDOWS" = "1" ]; then
    # Running rex-ssh helpers may keep the data directory busy (legacy layout
    # placed the binary inside %LOCALAPPDATA%\rex-ssh\bin).
    MSYS_NO_PATHCONV=1 taskkill.exe /IM rex-ssh.exe /F >/dev/null 2>&1 || true
  fi
  info "remove config markers with $BIN_PATH uninit"
  if [ "$PURGE" = "1" ]; then
    if ! "$BIN_PATH" uninit --purge; then
      warn "uninit --purge failed; keeping plugin code and data for safety"
      exit 1
    fi
  else
    if ! "$BIN_PATH" uninit; then
      warn "uninit failed; keeping plugin code and binaries for safety"
      exit 1
    fi
  fi
else
  info "remove config markers (binary not found; fallback)"
  if ! remove_markers_fallback; then
    warn "failed to remove config markers; keeping plugin code for safety"
    exit 1
  fi
  if [ "$PURGE" = "1" ]; then
    if ! purge_keyring_fallback; then
      warn "failed to purge keyring entries; keeping data directory $DATA_DIR"
      exit 1
    fi
    rm -rf "$DATA_DIR"
  fi
fi

if [ "$PURGE" = "1" ] && [ -e "$DATA_DIR" ]; then
  warn "data directory still exists after purge: $DATA_DIR"
  exit 1
fi

info "remove plugin code and binaries"
rm -rf "$CODE_DIR"
rm -f "$BIN_PATH" "$ASKPASS_PATH"
rm -f "${BIN_PATH}.tmp."*

if [ "${REX_SSH_NO_RELOAD:-0}" != "1" ]; then
  if REX_CLI="$(find_rex_cli)"; then
    if "$REX_CLI" config check >/dev/null 2>&1; then
      "$REX_CLI" config reload >/dev/null 2>&1 || true
    fi
  fi
fi

if [ "$PURGE" = "1" ]; then
  info "rex-ssh removed (data directory and keyring entries purged)"
else
  info "rex-ssh removed"
  printf 'Preserved data directory: %s\n' "$DATA_DIR"
  printf 'Preserved keyring credentials (service rex-ssh).\n'
  printf 'Run uninstall.sh --purge to remove them.\n'
fi
