# Changelog

## v0.1.0

Initial release of rex-ssh: SSH connection manager panel for Rex.

- Managed hosts in `hosts.json` with generated OpenSSH fragment included from `~/.ssh/config`
- Create / edit / copy / delete hosts, validation, Test Connection, external `~/.ssh/config` import
- System keyring credentials (password / passphrase) with askpass helper fallback
- Sidecar and overlay panel layouts, search and group/source filters, mouse and keyboard operation
- Settings modal with mouse-selectable select boxes, help overlay and responsive layout hints
- Error popups, responsive row actions, CLI (`init`, `uninit`, `askpass`, `panel`, `version`)
- Installer / uninstaller scripts with idempotent configuration and backups
