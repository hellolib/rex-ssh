use rex_ssh::askpass::run_askpass_main;
use rex_ssh::bridge_helper::run_bridge_helper;
use rex_ssh::keyring_store;
use rex_ssh::paths::Paths;
use rex_ssh::service;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

fn usage() -> &'static str {
    "rex-ssh 0.1.0 - SSH connection manager plugin for Rex\n\nUSAGE:\n  rex-ssh panel --socket <path> [--label rex-ssh]\n  rex-ssh init\n  rex-ssh uninit [--purge]\n  rex-ssh cleanup-keyring [--purge]\n  rex-ssh askpass <prompt>\n  rex-ssh bridge-helper <socket>\n  rex-ssh probe-bridge <socket>\n  rex-ssh test-connection <alias>\n  rex-ssh version\n"
}

fn probe_bridge(socket: &str) -> i32 {
    let result = (|| -> Result<(), String> {
        let mut stream = UnixStream::connect(socket).map_err(|e| format!("connect failed: {e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
        let req = serde_json::json!({"id": "probe", "method": "ping", "params": {}});
        stream
            .write_all(format!("{}\n", req).as_bytes())
            .map_err(|e| format!("write failed: {e}"))?;
        stream.flush().map_err(|e| format!("flush failed: {e}"))?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|e| format!("read failed: {e}"))?;
        let v: serde_json::Value =
            serde_json::from_str(line.trim()).map_err(|e| format!("invalid response: {e}"))?;
        if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
            Ok(())
        } else {
            Err(format!("bridge not ready: {}", line.trim()))
        }
    })();
    match result {
        Ok(()) => {
            println!("ok");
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
        if let Err(e) = keyring_store::delete_host_credentials(id) {
            failed.push(format!("{id}: {e}"));
        }
    }
    if !failed.is_empty() {
        let msg = format!("部分 keyring 条目无法删除: {}", failed.join("; "));
        if purge {
            return Err(format!(
                "{msg}；已保留数据目录 {}",
                paths.data_dir.display()
            ));
        }
        return Err(msg);
    }
    if purge {
        match std::fs::remove_dir_all(&paths.data_dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "删除数据目录 {} 失败: {e}",
                    paths.data_dir.display()
                ))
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
        eprintln!("host not found in managed hosts: {alias}");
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
    let args: Vec<String> = std::env::args().collect();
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
                    eprintln!("panel: --socket is required");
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
                eprintln!("bridge-helper: socket path is required");
                std::process::exit(2);
            };
            run_bridge_helper(sock)
        }
        "probe-bridge" => args.get(2).map(|s| probe_bridge(s)).unwrap_or(2),
        "init" => {
            let paths = Paths::from_env();
            match service::ensure_ready(&paths) {
                Ok(()) => {
                    println!("rex-ssh initialized ({})", paths.data_dir.display());
                    0
                }
                Err(e) => {
                    eprintln!("init failed: {e}");
                    1
                }
            }
        }
        "uninit" => {
            let purge = args.iter().any(|a| a == "--purge");
            let paths = Paths::from_env();
            match service::uninstall_markers(&paths, purge) {
                Ok(()) => {
                    println!("rex-ssh include removed");
                    0
                }
                Err(e) => {
                    eprintln!("uninit failed: {e}");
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
            println!("rex-ssh 0.1.0");
            0
        }
        "" => {
            println!("{}", usage());
            0
        }
        other => {
            eprintln!("unknown command: {other}\n\n{}", usage());
            2
        }
    };
    std::process::exit(code);
}
