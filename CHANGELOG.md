# Changelog

## Unreleased

- macOS support: native Keychain credential storage via keyring `apple-native`, bundled Rex CLI discovery when `rex` is not on `PATH`, and macOS Keychain cleanup in `uninstall.sh`
- Fix keyring probe to verify a write/read/delete round trip so a non-persistent fallback store is reported unavailable instead of silently dropping saved credentials
- Add release workflow building Linux and macOS binaries with `SHA256SUMS`
- Replace platform-dependent emoji icons with a semantic text-only `IconSet` (`icon_style = "unicode" | "ascii"`), ASCII fallback, and placeholder-based localized help text
- Move Help to the bottom-right as an About dialog with Software and Usage help panels, version and clickable repository link; add inline search clear button and remove the header close button

## v0.1.0

Initial release of rex-ssh: SSH connection manager panel for Rex.

- Managed hosts in `hosts.json` with generated OpenSSH fragment included from `~/.ssh/config`
- Create / edit / copy / delete hosts, validation, Test Connection, external `~/.ssh/config` import
- System keyring credentials (password / passphrase) with askpass helper fallback
- Sidecar and overlay panel layouts, search and group/source filters, mouse and keyboard operation
- Settings modal with mouse-selectable select boxes, help overlay and responsive layout hints
- Error popups, responsive row actions, CLI (`init`, `uninit`, `askpass`, `panel`, `version`)
- Installer / uninstaller scripts with idempotent configuration and backups
