# Changelog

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
