# Changelog

## Unreleased

- Failed Test Connection results keep the full multi-line ssh stderr (bounded to
  20 lines / 2000 chars, known-hosts advisory filtered) and show up to two
  wrapped detail lines under the summary, plus a "Copy error" button that copies
  the complete summary + stderr to the clipboard.
- Inline status lines (form validation errors, settings errors, ssh group input
  errors, test results) keep one blank row above and below, and every dialog
  keeps exactly one blank row between its content and the button row.
- Input boxes keep the tail of long values visible behind a leading ellipsis
  (`…`) instead of cutting the end, and a focused non-empty field shows a
  trailing `×` clear glyph that empties the field on click.
- Modal key hints share one line in the bottom-left corner of the dialog, with
  buttons always right-aligned (wrapped rows included) so the hint never has to
  wrap or push the dialog taller.
- Every dialog keeps one blank row between its content and the bottom button row.
- New `show_key_hints` setting (Behavior section, default on) toggles all key
  hints: the main bottom bar, header hover hints and dialog hints. The bottom
  `i` help icon stays visible.
- rex-ssh: the Settings dialog's bottom-left `i` help overlay is removed; the
  Test Connection button now sits between Cancel and Save.
- rex-snippets: the delete confirmation drops the "cannot be undone" line; the
  y/n/Esc hint now lives in the dialog corner.

## v0.4.0

- Windows support: native named-pipe IPC, loopback TCP fallback, Credential
  Manager, system OpenSSH client, embedded Lua plugin, `install.ps1` and
  `rex-ssh-windows-x86_64.exe` release asset
- Settings help overlay is reachable from the keyboard (Tab + Enter, space, or
  `i`), and the `i` item is part of the settings focus cycle
- Ratio labels and validation errors consistently display `0.05-0.90`; bottom
  hint now includes the `l` layout shortcut
- Detail pane wraps long values with aligned continuation lines, or switches to
  a stacked label/value layout in narrow panes instead of breaking columns
- Tags accept commas as well as semicolons (`,` / `;`, full-width forms too);
  the form hint and READMEs document both separators

## v0.3.2

- macOS: default shortcut is `cmd+option+s` (matches README), runtime dir falls
  back to `$TMPDIR/rex-ssh-<uid>` and long socket paths are hashed to fit the
  BSD 104-byte `sockaddr_un` limit
- Settings: add `confirm_delete` option and move language into the appearance
  section
- Bottom hint and row styling align with rex-snippets
- Detail pane divider moves right (40% of content width, clamped to 30-38) and
  the empty detail text is inset like the detail body

## v0.3.1

- Persist groups so empty groups survive host removal and form cancellation, and list them in the panel
- Add a choice modal for deleting non-empty groups: move hosts to the default group or delete them with the group
- Restore host tags, collapsible group sections, and group-aware search including the default group label
- Polish modal layout, button colors, group actions, and search result grouping; pin connection test results to the form bottom
- Keep saved credential placeholders, unify modal widths, and simplify overlay borders and footers

## v0.2.2

- Wrap message modal content to the modal width instead of truncating long warning lines
- Clarify the Remote Control warning and docs to show `Settings → General → Remote Control` in Rex

## v0.2.1

- Refactor platform-specific behavior behind capability interfaces (`FileSystem`, `ProcessManager`, `CredentialStore`, `LocalIpc`, `TerminalInput`, `UrlOpener`, `SignalHandler`) so Linux and macOS changes stay isolated in platform implementations
- Add the platform capability design document and direct unit tests for file-system permissions, symlinks, locking, process execution, timeouts, and local IPC
- Harden process execution: stream stdin/stdout/stderr without deadlocks, kill the process group on timeout, reap failed children, and preserve spawn/wait error classification
- Restore filesystem edge-case semantics: dangling symlinks are not treated as existing, private-directory creation no longer changes unrelated parent permissions, `known_hosts` appends in place, external config and askpass grants read without the 16 MiB cap, and unreadable directory entries are skipped
- Propagate local IPC socket chmod failures with cleanup, reap URL-opener launcher processes, and route runtime directory policy through the platform abstraction

## v0.1.3

- Add `overlay_ratio` to control floating-window size; the settings modal shows the sidecar ratio for Sidecar layout and the overlay ratio for Overlay layout
- Highlight the selected host with the accent color
- Show the Search label in the header and hide it while the search input is active
- Add layout screenshots to the README

## v0.1.2

- Close the About dialog by clicking anywhere, including the repository link
- Add a Close button at the bottom-right of the settings help overlay
- Show only the search icon in the search control instead of the Search label

## v0.1.1

- macOS support: native Keychain credential storage via keyring `apple-native`, bundled Rex CLI discovery when `rex` is not on `PATH`, and macOS Keychain cleanup in `uninstall.sh`
- Fix keyring probe to verify a write/read/delete round trip so a non-persistent fallback store is reported unavailable instead of silently dropping saved credentials
- Add release workflow building Linux and macOS binaries with `SHA256SUMS`
- Replace platform-dependent emoji icons with a semantic text-only Unicode `IconSet` and placeholder-based localized help text
- Move Help to the bottom-right as an About dialog with Software and Usage help panels, version and clickable repository link; add inline search clear button and remove the header close button
- Replace Layout, Settings and Search icons with text labels; keep `✎`, `⎘` and `×` icons before Edit, Copy and Delete labels, and use a simple `i` symbol for the bottom-right About button
- Remove the `icon_style` setting and ASCII icon fallback; use Unicode text icons only
- Sync the header and About layout icon with the active layout, remove the row host marker, and align responsive row actions with header breakpoints
- Wrap About usage help lines and add a visible vertical scrollbar plus mouse wheel, Home and End scrolling

- Fix scrollbar thumb position to track the full scrollable range and reach the bottom
- Localize the settings modal labels, option values and help text; remove the Source column
- Remove the `(?)` hint from the About button and standardize the bottom hint order

## v0.1.0

Initial release of rex-ssh: SSH connection manager panel for Rex.

- Managed hosts in `hosts.json` with generated OpenSSH fragment included from `~/.ssh/config`
- Create / edit / copy / delete hosts, validation, Test Connection, external `~/.ssh/config` import
- System keyring credentials (password / passphrase) with askpass helper fallback
- Sidecar and overlay panel layouts, search and group/source filters, mouse and keyboard operation
- Settings modal with mouse-selectable select boxes, help overlay and responsive layout hints
- Error popups, responsive row actions, CLI (`init`, `uninit`, `askpass`, `panel`, `version`)
- Installer / uninstaller scripts with idempotent configuration and backups
