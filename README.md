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

- Sidecar or overlay panel (`cmd+option+s` on macOS, `ctrl+alt+s` on Linux), switchable with the Layout button or `l`
- Manage SSH hosts: create, edit, copy and delete with validation, groups, tags and notes
- Search and filter across alias, hostname, user, group, tags and notes; collapsible groups (`z`)
- Import or read-only view existing `~/.ssh/config` hosts (including `Include` files); external hosts can be hidden or imported
- Managed hosts exported to an `Include`d OpenSSH config fragment
- Connect from the panel (`Enter`) or test a connection with unsaved form values
- Saved passwords and passphrases stored in the system keyring and shown as `******`
- Mouse and keyboard support, bilingual UI (`en-US` / `zh-CN`)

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

On Windows use PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -File install.ps1
# or from a release:
irm https://github.com/hellolib/rex-ssh/releases/latest/download/install.ps1 | iex
```

`install.ps1` downloads `rex-ssh-windows-x86_64.exe` (or installs
`REX_SSH_BIN_SRC`), verifies `SHA256SUMS`, installs to
`%LOCALAPPDATA%\Programs\rex-ssh\rex-ssh.exe`, and runs `rex-ssh.exe init`. `init`
writes the embedded Lua plugin to `%APPDATA%\rex\rex-ssh`; you can also copy the
binary manually and run `rex-ssh.exe init`. Saved credentials go to Windows
Credential Manager under service `rex-ssh`.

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
  show_key_hints = true,        -- false: hide bottom-bar and dialog key hints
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
