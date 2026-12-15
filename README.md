# rex-ssh

SSH connection manager plugin for [Rex](https://github.com/superlogical/rex).

## Status

Early development. The repository currently contains the project scaffold; implementation is in progress.

## Planned Features

- Manage SSH hosts with groups, tags, favorites, notes, and search
- Launch connections in a new Rex tab or session
- Sidecar or overlay TUI panel with mouse and keyboard support
- Import external `~/.ssh/config` hosts as read-only entries
- Store passwords and key passphrases in the system keyring
- SSH askpass integration with secure fallback
- Connection testing with clear error categories

## Development

```sh
cargo build
cargo test
```

## License

TBD
