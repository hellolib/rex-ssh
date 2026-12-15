use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};

static NEXT_BRIDGE_ID: AtomicU64 = AtomicU64::new(1);

type ClientWriter = mpsc::Sender<String>;

struct PendingRequest {
    writer: ClientWriter,
    original_id: Value,
    client_id: u64,
}

pub fn run_bridge_helper(socket_path: &str) -> i32 {
    match helper_loop(socket_path) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("rex-ssh bridge-helper: {e}");
            1
        }
    }
}

fn cleanup(socket: &str, pid_path: &PathBuf) {
    let _ = std::fs::remove_file(socket);
    let _ = std::fs::remove_file(pid_path);
}

fn helper_loop(socket_path: &str) -> Result<(), String> {
    let path = PathBuf::from(socket_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {} failed: {e}", parent.display()))?;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    let listener = UnixListener::bind(&path).map_err(|e| format!("bind {} failed: {e}", path.display()))?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let pid_path = PathBuf::from(format!("{socket_path}.pid"));
    let _ = std::fs::write(&pid_path, format!("{}\n", std::process::id()));
    let _ = std::fs::set_permissions(&pid_path, std::fs::Permissions::from_mode(0o600));

    let pending: Arc<Mutex<HashMap<String, PendingRequest>>> = Arc::new(Mutex::new(HashMap::new()));
    let stdout = Arc::new(Mutex::new(std::io::stdout()));

    // Reader thread for responses from Lua (stdin).
    let pending_clone = pending.clone();
    let reader_handle = std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(mut value) = serde_json::from_str::<Value>(trimmed) {
                        let bridge_id = value
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if let Some(req) = pending_clone.lock().unwrap().remove(&bridge_id) {
                            if let Some(obj) = value.as_object_mut() {
                                obj.insert("id".into(), req.original_id);
                            }
                            let line = value.to_string();
                            let _ = req.writer.send(line);
                        }
                    }
                }
                Err(_) => break,
            }
        }
        // stdin EOF: Lua bridge exited. Exit process by dropping listener etc.
    });

    // Accept loop in main thread? Accept blocks; reader thread will terminate on EOF
    // but process must exit when reader finishes. Use nonblocking accept poll.
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("set_nonblocking failed: {e}"))?;

    let mut next_client: u64 = 1;
    loop {
        if reader_handle.is_finished() {
            break;
        }
        match listener.accept() {
            Ok((stream, _addr)) => {
                let client_id = next_client;
                next_client += 1;
                let pending = pending.clone();
                let stdout = stdout.clone();
                std::thread::spawn(move || handle_client(stream, client_id, pending, stdout));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(e) => {
                cleanup(socket_path, &pid_path);
                return Err(format!("accept failed: {e}"));
            }
        }
    }
    cleanup(socket_path, &pid_path);
    Ok(())
}

fn handle_client(
    stream: UnixStream,
    client_id: u64,
    pending: Arc<Mutex<HashMap<String, PendingRequest>>>,
    stdout: Arc<Mutex<std::io::Stdout>>,
) {
    let reader_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let (tx, rx) = mpsc::channel::<String>();
    // Writer thread for responses back to this client.
    let mut write_stream = stream;
    let writer_thread = std::thread::spawn(move || {
        for line in rx {
            if write_stream.write_all(line.as_bytes()).is_err() {
                break;
            }
            if write_stream.write_all(b"\n").is_err() {
                break;
            }
            let _ = write_stream.flush();
        }
    });

    let mut reader = BufReader::new(reader_stream);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let mut req: Value = match serde_json::from_str(trimmed) {
                    Ok(v) => v,
                    Err(_) => {
                        let _ = tx.send(
                            json!({"id": null, "ok": false, "error": "invalid JSON request"}).to_string(),
                        );
                        continue;
                    }
                };
                let original_id = req.get("id").cloned().unwrap_or(Value::Null);
                let bridge_id = format!(
                    "b{}-{}",
                    std::process::id(),
                    NEXT_BRIDGE_ID.fetch_add(1, Ordering::SeqCst)
                );
                if let Some(obj) = req.as_object_mut() {
                    obj.insert("id".into(), Value::String(bridge_id.clone()));
                }
                pending.lock().unwrap().insert(
                    bridge_id,
                    PendingRequest {
                        writer: tx.clone(),
                        original_id,
                        client_id,
                    },
                );
                let out = req.to_string();
                let mut guard = stdout.lock().unwrap();
                if guard.write_all(out.as_bytes()).is_err() || guard.write_all(b"\n").is_err() {
                    break;
                }
                let _ = guard.flush();
            }
            Err(_) => break,
        }
    }
    // Drop pending requests owned by this client; this releases the sender
    // clones held by the pending map and lets the writer thread finish.
    pending
        .lock()
        .unwrap()
        .retain(|_, req| req.client_id != client_id);
    drop(writer_thread);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_id_rewriting_roundtrip_shape() {
        let mut req = json!({"id": "client-1", "method": "ping", "params": {}});
        if let Some(obj) = req.as_object_mut() {
            obj.insert("id".into(), json!("b123"));
        }
        assert_eq!(req["id"], "b123");
    }
}
