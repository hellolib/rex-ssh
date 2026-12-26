use crate::platform::current;
use crate::platform::traits::IpcStream;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

static NEXT_BRIDGE_ID: AtomicU64 = AtomicU64::new(1);

type ClientWriter = mpsc::Sender<String>;

struct PendingRequest {
    writer: ClientWriter,
    original_id: Value,
    client_id: u64,
    created_at: Instant,
}

struct SocketCleanup {
    socket: PathBuf,
    pid_path: PathBuf,
}

impl Drop for SocketCleanup {
    fn drop(&mut self) {
        let fs = current().fs();
        #[cfg(not(target_os = "windows"))]
        let _ = fs.remove_file(&self.socket);
        let _ = fs.remove_file(&self.pid_path);
    }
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

fn prune_pending(pending: &Arc<Mutex<HashMap<String, PendingRequest>>>) {
    let now = Instant::now();
    let mut map = pending.lock().unwrap();
    let expired: Vec<String> = map
        .iter()
        .filter(|(_, req)| now.duration_since(req.created_at) >= Duration::from_secs(30))
        .map(|(id, _)| id.clone())
        .collect();
    for id in expired {
        if let Some(req) = map.remove(&id) {
            let response = json!({
                "id": req.original_id,
                "ok": false,
                "error": "bridge request timed out"
            })
            .to_string();
            let _ = req.writer.send(response);
        }
    }
}

fn pid_path_for(socket_path: &str) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(name) = socket_path.strip_prefix(r"\\.\pipe\") {
            let sanitized: String = name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            return std::env::temp_dir().join(format!("rex-ssh-{sanitized}.pid"));
        }
    }
    PathBuf::from(format!("{socket_path}.pid"))
}

fn helper_loop(socket_path: &str) -> Result<(), String> {
    let path = PathBuf::from(socket_path);
    let ipc = current().ipc();
    if let Some(parent) = path.parent() {
        ipc.prepare_runtime_dir(parent)?;
    }
    let listener = ipc.bind_listener(&path).map_err(|e| e.to_string())?;
    let pid_path = pid_path_for(socket_path);
    let fs = current().fs();
    let _ = fs.remove_file(&pid_path);
    let _ = fs.write_atomic(
        &pid_path,
        format!("{}\n", std::process::id()).as_bytes(),
        0o600,
    );
    let _cleanup = SocketCleanup {
        socket: path,
        pid_path,
    };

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
                    let trimmed = line.trim().trim_start_matches('\u{feff}');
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
        .set_nonblocking_listener(true)
        .map_err(|e| format!("set_nonblocking failed: {e}"))?;

    let mut next_client: u64 = 1;
    loop {
        if reader_handle.is_finished() {
            break;
        }
        prune_pending(&pending);
        match listener.accept_stream() {
            Ok(stream) => {
                // macOS/BSD accepted sockets inherit the listener's O_NONBLOCK
                // flag; force client connections back to blocking mode so
                // handle_client can wait for requests and responses.
                if let Err(e) = stream.set_nonblocking_mode(false) {
                    eprintln!("rex-ssh bridge-helper: set client blocking failed: {e}");
                    continue;
                }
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
                return Err(format!("accept failed: {e}"));
            }
        }
    }
    Ok(())
}

fn handle_client(
    stream: Box<dyn IpcStream>,
    client_id: u64,
    pending: Arc<Mutex<HashMap<String, PendingRequest>>>,
    stdout: Arc<Mutex<std::io::Stdout>>,
) {
    let reader_stream = match stream.clone_stream() {
        Ok(s) => s,
        Err(_) => return,
    };
    let (tx, rx) = mpsc::channel::<String>();
    // Writer thread for responses back to this client.
    let mut write_stream = stream;
    let writer_thread = std::thread::spawn(move || {
        for line in rx {
            if let Err(e) = write_stream.write_all(line.as_bytes()) {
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
                            json!({"id": null, "ok": false, "error": "invalid JSON request"})
                                .to_string(),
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
                        created_at: Instant::now(),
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
