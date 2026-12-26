#!/usr/bin/env bash
# rex-ssh installer.
#
# Usage:
#   ./install.sh [--from-source]
#   curl -fsSL https://github.com/hellolib/rex-ssh/releases/latest/download/install.sh | bash
#
# Environment overrides:
#   REX_CONFIG / XDG_CONFIG_HOME  Rex config directory base
#   REX_SSH_CODE_DIR              plugin code directory (default <rex config>/rex-ssh)
#   REX_SSH_DATA_DIR              data directory (default $XDG_DATA_HOME/rex-ssh)
#   REX_SSH_BIN / REX_SSH_ASKPASS binary paths
#   REX_SSH_REPO                  git repository URL
#   REX_SSH_VERSION               release tag (default latest)
#   REX_SSH_BIN_SRC               install this local binary instead of downloading
#   REX_SSH_NO_RELOAD=1           do not run `rex config reload`
#   REX_SSH_FROM_SOURCE=1         build with cargo instead of downloading

set -euo pipefail

FROM_SOURCE="${REX_SSH_FROM_SOURCE:-0}"
for arg in "$@"; do
  case "$arg" in
    --from-source) FROM_SOURCE=1 ;;
    -h|--help)
      sed -n '2,24p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "install.sh: unknown argument: $arg" >&2
      exit 2
      ;;
  esac
done

info() { printf '==> %s\n' "$*"; }
warn() { printf 'warning: %s\n' "$*" >&2; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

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
    "/opt/homebrew/bin/rex" \
    "${LOCALAPPDATA:-$HOME/AppData/Local}/Superlogical/Rex/bin/rex.exe" \
    "${LOCALAPPDATA:-$HOME/AppData/Local}/Programs/Rex/rex.exe" \
    "${PROGRAMFILES:-C:/Program Files}/Rex Server/rex.exe" \
    "${PROGRAMFILES:-C:/Program Files}/Rex/rex.exe"; do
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
REPO_URL="${REX_SSH_REPO:-https://github.com/hellolib/rex-ssh.git}"
REPO_SLUG="${REX_SSH_RELEASE_REPO:-hellolib/rex-ssh}"
VERSION="${REX_SSH_VERSION:-latest}"
SSH_DIR="${REX_SSH_SSH_DIR:-$HOME_DIR/.ssh}"
SSH_CONFIG="${REX_SSH_SSH_CONFIG:-$SSH_DIR/config}"
INIT_LUA="${REX_SSH_INIT_LUA:-$REX_CONFIG_DIR/init.lua}"

mkdir -p "$(dirname "$BIN_PATH")" "$(dirname "$ASKPASS_PATH")"

SCRIPT_DIR=""
if [ -n "${BASH_SOURCE[0]:-}" ] && [ -f "${BASH_SOURCE[0]}" ]; then
  SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
fi
LOCAL_REPO=""
if [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/lua/init.lua" ] && [ -f "$SCRIPT_DIR/Cargo.toml" ]; then
  LOCAL_REPO="$SCRIPT_DIR"
fi

# ---------------------------------------------------------------------------
# 1. Code directory
# ---------------------------------------------------------------------------
info "install code to $CODE_DIR"
mkdir -p "$REX_CONFIG_DIR"
if [ -n "$LOCAL_REPO" ] && [ "$(cd "$LOCAL_REPO" && pwd)" = "$(cd "$CODE_DIR" 2>/dev/null && pwd || echo /nonexistent)" ]; then
  # Already running from the install directory.
  :
elif [ -d "$CODE_DIR/.git" ]; then
  info "update code checkout"
  if ! git -C "$CODE_DIR" pull --ff-only; then
    warn "git pull failed (local changes?); keeping existing checkout"
  fi
elif [ -n "$LOCAL_REPO" ]; then
  # Refresh the installed copy in place (idempotent; never moves user data
  # because data lives outside the code directory).
  info "copy local checkout to $CODE_DIR"
  mkdir -p "$CODE_DIR"
  (cd "$LOCAL_REPO" && tar --exclude='./target' --exclude='./.git' -cf - .) | (cd "$CODE_DIR" && tar -xf -)
else
  if [ -e "$CODE_DIR" ] && [ -n "$(ls -A "$CODE_DIR" 2>/dev/null || true)" ]; then
    BACKUP="$CODE_DIR.bak.$(date +%s)"
    warn "$CODE_DIR exists and is not a git checkout; moving it to $BACKUP"
    mv "$CODE_DIR" "$BACKUP"
  fi
  command -v git >/dev/null 2>&1 || die "git is required to fetch the plugin checkout"
  info "clone $REPO_URL"
  git clone --depth 1 "$REPO_URL" "$CODE_DIR" || die "failed to clone $REPO_URL"
fi

# Lua files directly under the code directory so require("rex-ssh") finds init.lua.
if [ -d "$CODE_DIR/lua" ]; then
  cp -f "$CODE_DIR/lua/init.lua" "$CODE_DIR/init.lua"
  cp -f "$CODE_DIR/lua/bridge.lua" "$CODE_DIR/bridge.lua"
else
  die "missing $CODE_DIR/lua/init.lua"
fi

# ---------------------------------------------------------------------------
# 2. Binary
# ---------------------------------------------------------------------------
install_binary_atomic() {
  local src="$1"
  [ -x "$src" ] || die "binary not executable: $src"
  local tmp="${BIN_PATH}.tmp.$$"
  cp "$src" "$tmp"
  chmod 0755 "$tmp"
  mv -f "$tmp" "$BIN_PATH"
}

if [ -n "${REX_SSH_BIN_SRC:-}" ]; then
  info "install local binary $REX_SSH_BIN_SRC"
  install_binary_atomic "$REX_SSH_BIN_SRC"
elif [ "$FROM_SOURCE" = "1" ]; then
  command -v cargo >/dev/null 2>&1 || die "cargo is required for --from-source"
  info "build release binary with cargo"
  (cd "$CODE_DIR" && cargo build --release)
  install_binary_atomic "$CODE_DIR/target/release/rex-ssh"
else
  OS="$(uname -s)"
  ARCH="$(uname -m)"
  case "$OS" in
    Linux) OS_NAME="linux" ;;
    Darwin) OS_NAME="macos" ;;
    MINGW*|MSYS*|CYGWIN*) OS_NAME="windows" ;;
    *) die "unsupported OS: $OS" ;;
  esac
  case "$ARCH" in
    x86_64|amd64) ARCH_NAME="x86_64" ;;
    aarch64|arm64) ARCH_NAME="aarch64" ;;
    *) die "unsupported architecture: $ARCH" ;;
  esac
  ASSET="rex-ssh-${OS_NAME}-${ARCH_NAME}"
  if [ "$IS_WINDOWS" = "1" ]; then
    ASSET="${ASSET}.exe"
  fi
  if [ "$VERSION" = "latest" ]; then
    BASE_URL="https://github.com/$REPO_SLUG/releases/latest/download"
  else
    BASE_URL="https://github.com/$REPO_SLUG/releases/download/$VERSION"
  fi
  TMP_DIR="$(mktemp -d)"
  trap 'rm -rf "$TMP_DIR"' EXIT
  info "download $ASSET"
  if ! curl -fsSL "$BASE_URL/$ASSET" -o "$TMP_DIR/$ASSET"; then
    die "failed to download $BASE_URL/$ASSET (use --from-source to build locally)"
  fi
  if ! curl -fsSL "$BASE_URL/SHA256SUMS" -o "$TMP_DIR/SHA256SUMS"; then
    die "failed to download $BASE_URL/SHA256SUMS; refusing to install an unverified binary"
  fi
  info "verify SHA256SUMS"
  EXPECTED_HASH="$(awk -v asset="$ASSET" '$2 == asset { print tolower($1); exit }' "$TMP_DIR/SHA256SUMS")"
  [ -n "$EXPECTED_HASH" ] || die "SHA256SUMS has no entry for $ASSET"
  if command -v sha256sum >/dev/null 2>&1; then
    ACTUAL_HASH="$(sha256sum "$TMP_DIR/$ASSET" | awk '{ print tolower($1) }')"
  elif command -v shasum >/dev/null 2>&1; then
    ACTUAL_HASH="$(shasum -a 256 "$TMP_DIR/$ASSET" | awk '{ print tolower($1) }')"
  else
    die "sha256sum or shasum is required to verify the release binary"
  fi
  [ "$ACTUAL_HASH" = "$EXPECTED_HASH" ] || die "checksum verification failed for $ASSET"
  chmod 0755 "$TMP_DIR/$ASSET"
  install_binary_atomic "$TMP_DIR/$ASSET"
fi

# Askpass: the binary calls itself with REX_SSH_ASKPASS_MODE=1. A symlink is
# kept on Unix for backwards compatibility with explicit `rex-ssh-askpass` use.
if [ "$IS_WINDOWS" != "1" ]; then
  ln -sf "$BIN_PATH" "$ASKPASS_PATH"
fi

# ---------------------------------------------------------------------------
# 3. Initialize data, managed ssh config, Include and Rex init.lua
# ---------------------------------------------------------------------------
info "initialize rex-ssh data and configuration"
"$BIN_PATH" init

if [ "${REX_SSH_NO_RELOAD:-0}" != "1" ]; then
  if REX_CLI="$(find_rex_cli)"; then
    if "$REX_CLI" config check >/dev/null 2>&1; then
      "$REX_CLI" config reload >/dev/null 2>&1 || warn "could not reload the running Rex server; it will load the config on next start"
    else
      warn "rex config check reported an issue; fix your config before using the plugin"
    fi
  fi
fi

info "installed rex-ssh"
printf '    binary : %s\n' "$BIN_PATH"
printf '    code   : %s\n' "$CODE_DIR"
printf '    data   : %s\n' "$DATA_DIR"
printf '    ssh    : %s (Include managed fragment %s/ssh_config)\n' "$SSH_CONFIG" "$DATA_DIR"
printf '    rex    : %s (managed require block)\n' "$INIT_LUA"
printf 'Add this to ~/.config/rex/init.lua if you want custom setup options:\n'
printf '    require("rex-ssh").setup{ key = "ctrl+alt+s" }  -- macOS: "cmd+option+s"\n'
