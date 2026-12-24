rust_i18n::i18n!("locales", fallback = "en-US");

use rex_ssh::askpass::run_askpass_main;
use rex_ssh::bridge_helper::run_bridge_helper;
use rex_ssh::paths::Paths;
use rex_ssh::platform::current;
use rex_ssh::service;
use rust_i18n::t;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::time::Duration;

fn usage() -> String {
    t!("cli.usage", version = env!("CARGO_PKG_VERSION")).to_string()
}

fn probe_bridge(socket: &str) -> i32 {
    let result = (|| -> Result<(), String> {
        let mut stream = current()
            .ipc()
            .connect(Path::new(socket))
            .map_err(|e| t!("cli.probe_connect_failed", error = e.to_string()).to_string())?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
        let req = serde_json::json!({"id": "probe", "method": "ping", "params": {}});
        stream
            .write_all(format!("{}\n", req).as_bytes())
            .map_err(|e| t!("cli.probe_write_failed", error = e.to_string()).to_string())?;
        stream
            .flush()
            .map_err(|e| t!("cli.probe_flush_failed", error = e.to_string()).to_string())?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|e| t!("cli.probe_read_failed", error = e.to_string()).to_string())?;
        let v: serde_json::Value = serde_json::from_str(line.trim())
            .map_err(|e| t!("cli.probe_invalid_response", error = e.to_string()).to_string())?;
        if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
            Ok(())
        } else {
            Err(t!("cli.probe_not_ready", response = line.trim()).to_string())
        }
    })();
    match result {
        Ok(()) => {
            println!("{}", t!("cli.probe_ok"));
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn cleanup_keyring(purge: bool) -> Result<(), String> {
    let paths = Paths::from_env();
    let hosts = rex_ssh::storage::load_hosts(&paths)?;
    let mut failed = Vec::new();
    for id in hosts.hosts.keys().chain(hosts.pending_cleanup.iter()) {
        if let Err(e) = current().credentials().delete_host(id) {
            failed.push(format!("{id}: {e}"));
        }
    }
    if !failed.is_empty() {
        let msg = t!("cli.keyring_partial_failed", failed = failed.join("; ")).to_string();
        if purge {
            return Err(t!(
                "cli.keyring_partial_failed_purge",
                message = msg,
                data_dir = paths.data_dir.display().to_string()
            )
            .to_string());
        }
        return Err(msg);
    }
    if purge {
        match current().fs().remove_dir_all(&paths.data_dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(t!(
                    "cli.data_dir_remove_failed",
                    path = paths.data_dir.display().to_string(),
                    error = e.to_string()
                )
                .to_string())
            }
        }
    }
    Ok(())
}

fn test_connection_cli(alias: &str) -> i32 {
    let paths = Paths::from_env();
    let hosts = match service::load_effective_settings(&paths) {
        Ok(_) => rex_ssh::storage::load_hosts(&paths),
        Err(e) => Err(e),
    };
    let hosts = match hosts {
        Ok(h) => h,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let host = hosts.hosts.values().find(|h| h.alias == alias).cloned();
    let Some(host) = host else {
        eprintln!("{}", t!("cli.host_not_found", alias = alias));
        return 1;
    };
    let result = rex_ssh::ssh::test_connection(&paths, &host, Duration::from_secs(10));
    println!(
        "{}",
        serde_json::to_string_pretty(&result).unwrap_or_default()
    );
    if result.ok {
        0
    } else {
        1
    }
}

fn main() {
    rex_ssh::i18n::init_locale();
    let args: Vec<String> = std::env::args().collect();
    let askpass_mode = std::env::var("REX_SSH_ASKPASS_MODE").ok().as_deref() == Some("1");
    if askpass_mode {
        std::process::exit(run_askpass_main(&args));
    }
    let arg0 = args.first().cloned().unwrap_or_default();
    let invoked_as_askpass = std::path::Path::new(&arg0)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.contains("askpass"));
    if invoked_as_askpass {
        std::process::exit(run_askpass_main(&args));
    }
    let cmd = args.get(1).map(String::as_str).unwrap_or("");
    let code = match cmd {
        "panel" => {
            let mut socket = None;
            let mut label = "rex-ssh".to_string();
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--socket" => {
                        i += 1;
                        socket = args.get(i).cloned();
                    }
                    "--label" => {
                        i += 1;
                        if let Some(v) = args.get(i) {
                            label = v.clone();
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            match socket {
                Some(s) => rex_ssh::panel::run_panel(&s, &label),
                None => {
                    eprintln!("{}", t!("cli.panel_socket_required"));
                    2
                }
            }
        }
        "askpass" => {
            let prompt_args = args.iter().skip(1).cloned().collect::<Vec<_>>();
            run_askpass_main(&prompt_args)
        }
        "bridge-helper" => {
            let Some(sock) = args.get(2) else {
                eprintln!("{}", t!("cli.bridge_helper_socket_required"));
                std::process::exit(2);
            };
            run_bridge_helper(sock)
        }
        "probe-bridge" => args.get(2).map(|s| probe_bridge(s)).unwrap_or(2),
        "init" => {
            let paths = Paths::from_env();
            match service::ensure_ready(&paths) {
                Ok(()) => {
                    println!(
                        "{}",
                        t!(
                            "cli.init_ok",
                            data_dir = paths.data_dir.display().to_string()
                        )
                    );
                    0
                }
                Err(e) => {
                    eprintln!("{}", t!("cli.init_failed", error = e));
                    1
                }
            }
        }
        "uninit" => {
            let purge = args.iter().any(|a| a == "--purge");
            let paths = Paths::from_env();
            match service::uninstall_markers(&paths, purge) {
                Ok(()) => {
                    println!("{}", t!("cli.uninit_ok"));
                    0
                }
                Err(e) => {
                    eprintln!("{}", t!("cli.uninit_failed", error = e));
                    1
                }
            }
        }
        "cleanup-keyring" => {
            let purge = args.iter().any(|a| a == "--purge");
            match cleanup_keyring(purge) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        "test-connection" => args.get(2).map(|a| test_connection_cli(a)).unwrap_or(2),
        "help" | "-h" | "--help" => {
            println!("{}", usage());
            0
        }
        "version" | "-V" | "--version" => {
            println!("{}", t!("app.version", version = env!("CARGO_PKG_VERSION")));
            0
        }
        "" => {
            println!("{}", usage());
            0
        }
        other => {
            eprintln!(
                "{}",
                t!("cli.unknown_command", command = other, usage = usage())
            );
            2
        }
    };
    std::process::exit(code);
}
