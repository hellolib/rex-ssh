<p align="center">
  <img src="assets/logo/rex-ssh-wordmark.png" alt="rex-ssh" width="560">
</p>

<p align="center">
  <a href="README.md">English</a> | <a href="README-zh.md">中文</a>
</p>

SSH connection manager plugin for [Rex](https://superlogical.com/rex/). It adds a
terminal UI panel for managing SSH hosts, with a generated OpenSSH config fragment,
keyring-backed credentials and one-key connect.

## Screenshots

| Overlay | Sidecar |
| --- | --- |
| ![Overlay layout](assets/screenshots/overlay.png) | ![Sidecar layout](assets/screenshots/sidecar.png) |

## Features

- Grouped host list with collapsible sections (click header or `z`), source filter and search across alias, hostname, user, group name, tags and notes; mouse and keyboard
- Groups are persisted in `hosts.json`: empty groups stay listed after deleting or moving their last host, and groups can be renamed/deleted from the hover actions on group headers (`z` collapses; group form dropdown offers `+ New group…`)
- Deleting a non-empty group asks how to handle its hosts: move them to the default group, or delete the hosts together with the group (including managed ssh_config entries and keyring credentials)
- Managed hosts stored in `hosts.json`, exported to an `Include`d ssh_config fragment
- Import / read-only view of existing `~/.ssh/config` hosts (including `Include` files); external hosts can be hidden or imported as managed hosts
- Create, edit, copy and delete hosts with validation; optional group, semicolon- or comma-separated tags and notes
- Tags are shown in host rows as `#tag`, matched by search and listed in host details
- Saved password/passphrase state is shown as `******` placeholders without exposing secrets and is preserved when saving untouched; secrets live in the system keyring (Linux Secret Service, macOS Keychain) with `rex-ssh askpass`
- Test Connection uses unsaved form values, shows the result at the bottom of the form and never modifies `known_hosts`
- Sidecar (split) or overlay (floating, default 70% ratio) layout, switchable with `l` or in Settings
- Bilingual UI (`en-US` / `zh-CN`), modal dialogs with confirm/cancel actions and responsive layout

## Requirements

- Rex server with a local endpoint (Unix socket on Linux/macOS, named pipe or
  loopback TCP on Windows)
- OpenSSH (`ssh`; on Windows, the built-in OpenSSH Client in
  `C:\Windows\System32\OpenSSH`)
- A system credential store for saved passwords: Secret Service on Linux, Keychain
  on macOS, Windows Credential Manager on Windows. Without one, credentials can
  still be typed at the terminal prompt or provided by `ssh-agent` / keys.
- Rust toolchain only when building from source

## Install

From a checkout:

```sh
./install.sh --from-source
```

From GitHub:

```sh
curl -fsSL https://github.com/hellolib/rex-ssh/releases/latest/download/install.sh | bash
```

The installer copies the Lua plugin to `~/.config/rex/rex-ssh/`, installs
`~/.local/bin/rex-ssh`, runs `rex-ssh init` to create
the data directory, managed ssh_config fragment, managed `Include` in `~/.ssh/config`
and `require("rex-ssh").setup{}` block in `~/.config/rex/init.lua`, then reloads Rex.
All steps are user-level and idempotent; modified configs are backed up under
`~/.local/share/rex-ssh/backups/` (up to 5 per file).

macOS: install the same way as above. Releases ship `rex-ssh-macos-aarch64` and
`rex-ssh-macos-x86_64` binaries and the installer checks them against `SHA256SUMS`
before use; `./install.sh --from-source` is only for building with a local Rust
toolchain. If `rex` is not on `PATH`, the installer and the plugin fall back to the
CLI bundled in `Rex Server.app`. Saved credentials go to the login Keychain under
service `rex-ssh`; macOS may prompt for Keychain access the first time `rex-ssh`
reads them.

Windows: releases ship `rex-ssh-windows-x86_64.exe` and `install.ps1`. Run
`powershell -ExecutionPolicy Bypass -File install.ps1` (downloads and verifies the
binary, installs to `%LOCALAPPDATA%\Programs\rex-ssh\rex-ssh.exe`, then runs
`rex-ssh.exe init`), or copy the binary manually and run `rex-ssh.exe init`. `init`
also writes the embedded Lua plugin next to `%APPDATA%\rex\rex-ssh`. Saved
credentials go to Windows Credential Manager under service `rex-ssh`.

## Configuration

Default shortcut is `ctrl+alt+s` on Linux and `cmd+option+s` on macOS (toggle panel). Overrides in `~/.config/rex/init.lua`:

```lua
require("rex-ssh").setup{
  key = "cmd+option+s",            -- macOS; use "ctrl+alt+s" on Linux
  panel_layout = "overlay",     -- or "sidecar"
  panel_ratio = 0.30,           -- sidecar width ratio
  overlay_ratio = 0.70,         -- overlay size ratio (width and height)
  open_mode = "tab",            -- or "session"
  auto_import_external = false, -- import unmanaged ~/.ssh/config hosts on open
  jump_on_open = true,          -- false: keep focus on background connect
  language = "auto",            -- "auto", "zh-CN", or "en-US"
}
```

Settings changed in the panel are written to `~/.local/share/rex-ssh/settings.json`
and override `setup{}` (priority: defaults < `setup{}` < `settings.json`).

Environment overrides: `REX_CONFIG`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`,
`REX_SSH_CODE_DIR`, `REX_SSH_DATA_DIR`, `REX_SSH_SSH_DIR`, `REX_SSH_SSH_CONFIG`,
`REX_SSH_INIT_LUA`, `REX_SSH_BIN`, `REX_SSH_ASKPASS`, `REX_SSH_LANG`.

Language: `auto` resolves from `REX_SSH_LANG` / `LC_ALL` / `LC_MESSAGES` / `LANG`
(`zh*` → `zh-CN`, others → `en-US`); explicit values pin the locale.

Icons: the panel uses text-only Unicode symbols and never requires a Nerd Font
or color emoji font. Header buttons show icons with labels on wide panels and
collapse to icons on narrow panels; Edit, Copy and Delete use `✎`, `⎘` and `×`
icons before their text labels, while group headers show icon-only hover actions.
Search result group headers follow the matching scope: when results contain
multiple groups all matching group names are shown (including the default
group), while results containing only the default group hide its header. Modal
buttons use the accent color without a separate danger style. Icons are not
switched by operating system, and there is no ASCII fallback mode.

## Usage

Open the panel with `ctrl+alt+s` (Linux) / `cmd+option+s` (macOS) or the `rex_ssh_open`
action. Header buttons: New (`+`), Layout, Settings, Search and the close button;
buttons show labels on wide panels and collapse to icons on narrow panels. The
About button at the bottom-right uses a simple `i` symbol and shows the version,
repository link and usage help.

| Key | Action |
| --- | --- |
| `j` / `k` / arrows | Move selection |
| `Enter` | Connect selected host |
| `/` | Search aliases, hostnames, users, group names (including default group label), tags and notes (`Enter` keeps filter, `Esc` clears) |
| `n` / `e` / `d` | New / Edit / Delete managed host |
| `i` / `c` | Scan `~/.ssh/config` hosts / import selected external host |
| `z` | Collapse / expand selected host's group |
| `x` | Cycle source filter |
| `s` / `l` / `?` | Settings / toggle layout / help |
| `Esc` | Clear search/filters, close dialog or panel |
| `q` / `Ctrl-C` | Close panel |
| `Ctrl-S` / `Ctrl-C` in forms | Save / cancel |

Mouse: click to select, double-click to connect, click row-tail actions to edit /
copy / delete, hover a group header for rename/delete icons, click buttons and
select boxes, scroll to move. Deleting a group with hosts opens a choice between
moving hosts to the default group and deleting the hosts. Form group fields open
a single-select dropdown with `+ New group…`; new groups persist even when empty.
Version and the repository link are shown in About (bottom-right `i` button);
field explanations live in Settings (`i`).

### Open modes

- `open_mode = "tab"`: open a new window/tab in the current session
- `open_mode = "session"`: create a `rex-ssh:<alias>` session and try to switch to it

`jump_on_open = true` (default) focuses the new tab/session; `false` keeps focus.
Switching sessions requires Remote Control enabled in Rex (Settings → General →
Remote Control); without it the target is still created and a warning explains how to switch.

## Files

- `~/.config/rex/rex-ssh/`: Lua plugin entry (`init.lua`, `bridge.lua`)
- `~/.local/share/rex-ssh/hosts.json`: managed host metadata, persisted groups (including empty groups) and credential flags
- `~/.local/share/rex-ssh/ssh_config`: generated OpenSSH fragment
- `~/.local/share/rex-ssh/settings.json`: UI settings overrides
- `~/.local/share/rex-ssh/backups/`: config backups

The plugin manages only its own fragment and `Include`; other config files are never
edited. If the `Include` is missing/inactive the panel warns and disables managed
connections.

## Security

- Secrets are stored only in the system keyring (Secret Service on Linux, Keychain
  on macOS), never in JSON or logs
- Askpass answers only prompts matching the target host/credential; others fall back
  to `/dev/tty`
- Test Connection uses `StrictHostKeyChecking=yes` and an explicit `UserKnownHostsFile`

## Development

```sh
cargo check
cargo test
cargo build --release
```

For an isolated Rex integration test, set `HOME`/`XDG_*` to a temp dir and run
`./install.sh --from-source`, then `rex server run --listen unix:///tmp/rex-ssh-test.sock`
with the temp config.

## Uninstall

```sh
./uninstall.sh           # keep data and keyring credentials
./uninstall.sh --purge   # also remove data, backups and keyring entries
```

## License

MIT
