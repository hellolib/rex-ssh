# rex-ssh

SSH connection manager plugin for [Rex](https://superlogical.com/rex/). It provides a
terminal UI panel inside Rex to manage SSH hosts, organize them with groups/tags/favorites,
and open connections as tabs or sessions.

## Features

- Host list with All / Favorites / Recent views, group and source filters, and search
- Clean host rows that show the alias plus icon (`●` managed, `○` external, `★` favorite)
  and reveal Edit/Delete or Copy actions on the selected or hovered row
  across alias, hostname, user, tags and notes
- Managed SSH hosts stored in `hosts.json` with a generated OpenSSH config fragment
  (`~/.local/share/rex-ssh/ssh_config`) included from `~/.ssh/config`
- Imports / read-only view of existing hosts from `~/.ssh/config` (including `Include` files)
  with "copy to managed" support
- Create/edit/delete hosts with validation; optional group, tags, favorite and notes
- System keyring integration for saved passwords and key passphrases (Secret Service on Linux,
  Keychain on macOS), with `rex-ssh askpass` helper
- Test Connection uses the unsaved form values with `ssh -o ...` and never modifies `known_hosts`
- Sidecar (split) and overlay (floating) panel layouts, switchable from the panel or settings
- Mouse and keyboard operation

## Requirements

- Rex server with a local Unix endpoint (Linux/macOS)
- `ssh` (OpenSSH)
- A secret service for saving passwords (optional; hosts work without saved credentials)
- Rust toolchain only when building from source

## Install

From a checkout:

```sh
./install.sh --from-source
```

Or download a prebuilt binary from GitHub Releases:

```sh
./install.sh
```

Or pipe the script:

```sh
curl -fsSL https://github.com/hellolib/rex-ssh/releases/latest/download/install.sh | bash
```

The installer:

1. Installs the plugin Lua files into `~/.config/rex/rex-ssh/`
2. Installs `rex-ssh` and a `rex-ssh-askpass` symlink into `~/.local/bin/`
3. Runs `rex-ssh init`, which creates the data directory, managed SSH fragment,
   adds the managed `Include` to the top of `~/.ssh/config`, and adds the managed
   `require("rex-ssh").setup{}` block to `~/.config/rex/init.lua`
4. Reloads the running Rex config when available

All changes are user-level and idempotent. Backups of modified config files are kept in
`~/.local/share/rex-ssh/backups/` (up to 5 per file). The installer does not modify an
existing `ssh.lua` or its shortcuts.

### Configuration

Default shortcut is `ctrl+alt+s` (toggle panel). Optional overrides in
`~/.config/rex/init.lua`:

```lua
require("rex-ssh").setup{
  key = "ctrl+alt+s",
  panel_layout = "overlay",   -- or "sidecar"
  panel_ratio = 0.30,         -- sidecar width ratio when panel_layout = "sidecar"
  open_mode = "tab",          -- or "session"
  tab_session = "current",    -- "current", "ssh", or a session label
  auto_import_external = false, -- show unmanaged ~/.ssh/config hosts
  jump_on_open = true,        -- false: create in background, keep focus
  language = "auto",          -- "auto", "zh-CN", or "en-US"
  -- bin = "/custom/path/rex-ssh",
}
```

Settings can also be changed from the panel Settings dialog; values are stored in
`~/.local/share/rex-ssh/settings.json` and take precedence over `setup{}`.
Priority: defaults < `setup{...}` < `settings.json`.

Environment overrides: `REX_CONFIG`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`,
`REX_SSH_CODE_DIR`, `REX_SSH_DATA_DIR`, `REX_SSH_SSH_DIR`, `REX_SSH_SSH_CONFIG`,
`REX_SSH_INIT_LUA`, `REX_SSH_BIN`, `REX_SSH_ASKPASS`, `REX_SSH_BIN_SRC`,
`REX_SSH_REPO`, `REX_SSH_VERSION`, `REX_SSH_FROM_SOURCE`, `REX_SSH_NO_RELOAD`,
`REX_SSH_LANG`.

With `language = "auto"` (the default), the locale is chosen from `REX_SSH_LANG`, then
`LC_ALL`, `LC_MESSAGES`, or `LANG`. `zh_CN*` / `zh-CN*` (and other Chinese variants) use
`zh-CN`; other values fall back to `en-US`. Setting `language` to `zh-CN` or `en-US` in
Settings (or `setup{}`) pins the locale. The panel and CLI messages follow the selected
locale.

## Usage

Open the panel with `ctrl+alt+s` (or run the `rex_ssh_open` action).

### Shortcuts

| Key | Action |
| --- | --- |
| `j` / `k` / arrows | Move selection |
| `Enter` | Connect selected host (always opens a new tab/session) |
| `/` | Open search (`Enter` keeps the query filter, `Esc` clears it) |
| `i` | Scan unmanaged `~/.ssh/config` hosts once (when auto-import is off) |
| `n` | New host |
| `e` | Edit selected managed host |
| `d` | Delete selected managed host |
| `c` | Copy external host to managed |
| `g` | Cycle group filter |
| `x` | Cycle source filter |
| `v` | Cycle view (All / Favorites / Recent) |
| `s` | Settings |
| `l` | Switch panel layout (overlay / sidecar) |
| `?` | Help |
| `Esc` | Clear search/filters, or close dialog/panel when nothing is active |
| `q` / `Ctrl-C` | Close panel |
| `Ctrl-S` / `Ctrl-C` in forms | Save / cancel (Ctrl-C asks before discarding unsaved changes) |

Mouse: click a host to select it; click its row-tail actions to edit, delete, or copy;
double-click a host to connect; scroll lists. The `⌕` button opens search and `×` clears it.

### Open modes

- `open_mode = "tab"`: open a new window/tab in `tab_session` (`current` by default;
  `ssh` uses/creates a session labeled `rex-ssh`; other values are session labels)
- `open_mode = "session"`: create a new session labeled `rex-ssh:<alias>` and try to switch
  to it

Enter never reuses an existing connection. With `jump_on_open = true` (default), the
new tab/session is focused (switching sessions still needs Remote Control). With
`jump_on_open = false`, the connection is created in the background without focusing
or switching. Auto-import of unmanaged `~/.ssh/config` hosts is off by default; use the
`i` key for a one-time scan or enable `auto_import_external` in Settings.

### Remote Control note

Opening a connection in the same session uses server-side `rex.session.*` operations and
works without Remote Control. Creating/switching to another session uses the client
`session.select` action, which requires Remote Control to be enabled in Rex Rune
(Settings → Remote Hosts). If it is disabled, the connection is still created in the target
session and the panel shows a warning explaining how to switch manually or enable it.

## Files

Code directory (`~/.config/rex/rex-ssh/`):

- `init.lua` / `bridge.lua`: Lua plugin entry and detached bridge

Data directory (`~/.local/share/rex-ssh/`):

- `hosts.json`: managed host metadata and credential flags
- `ssh_config`: generated OpenSSH fragment (single source of truth is `hosts.json`)
- `recent.json`: recent connections (last 20)
- `settings.json`: UI settings overrides
- `backups/`: timestamped config backups

The plugin inserts a marked `Include` at the top of `~/.ssh/config` and copies
`hosts.json` into `ssh_config`; it never edits hosts in other config files.
If the Include is missing or inactive (moved after a `Host`/`Match` block), the panel
shows a warning and managed connections are disabled.

## Security

- Passwords/passphrases are stored only in the system keyring, never in JSON or logs
- Askpass only answers prompts matching the target host/credential; unknown prompts
  fall back to an interactive `/dev/tty` prompt when available
- Test Connection uses `StrictHostKeyChecking=yes` and an explicit `UserKnownHostsFile`
  (`~/.ssh/known_hosts`) so unknown host keys are rejected and `known_hosts` is never modified

## Development

```sh
cargo check
cargo test
cargo build --release
```

The panel unit tests use an in-process mock bridge socket defined in `src/panel.rs`.
Lua integration can be tested against an isolated Rex server:

```sh
export HOME=/tmp/rex-ssh-test-home
export XDG_CONFIG_HOME=/tmp/rex-ssh-test-home/.config
export XDG_DATA_HOME=/tmp/rex-ssh-test-home/.local/share
export REX_SSH_NO_RELOAD=1
./install.sh --from-source
rex server run --listen unix:///tmp/rex-ssh-test.sock \
  --state-dir /tmp/rex-ssh-test-state \
  --config /tmp/rex-ssh-test-home/.config/rex/init.lua
```

Project design and research notes live in the parent directory:
`DESIGN.md`, `TODO.md`, and `prototype.html`.

## Uninstall

```sh
./uninstall.sh
```

Removes the managed load block from `init.lua`, the managed `Include` from
`~/.ssh/config`, plugin code and binaries. Keeps `~/.local/share/rex-ssh/` and
keyring credentials, printing the preserved path.

To remove data and credentials as well:

```sh
./uninstall.sh --purge
```

`--purge` first removes keyring entries using the installed binary (or a
`secret-tool` fallback), then removes the data directory, backups, code and binaries.
