#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

const MAX_FILE: u64 = 5 * 1024 * 1024;

// ---------------------------------------------------------------- files ----

#[derive(Serialize)]
struct Entry {
    name: String,
    dir: bool,
}

#[tauri::command]
async fn list_dir(path: String) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    for e in fs::read_dir(&path).map_err(|e| e.to_string())? {
        let e = e.map_err(|e| e.to_string())?;
        out.push(Entry {
            name: e.file_name().to_string_lossy().into_owned(),
            dir: e.path().is_dir(),
        });
    }
    Ok(out)
}

#[tauri::command]
async fn read_file(path: String) -> Result<String, String> {
    let meta = fs::metadata(&path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("Not a file".into());
    }
    if meta.len() > MAX_FILE {
        return Err("File is larger than 5 MB".into());
    }
    let bytes = fs::read(&path).map_err(|e| e.to_string())?;
    let s = String::from_utf8(bytes).map_err(|_| "Not a UTF-8 text file".to_string())?;
    Ok(s.trim_start_matches('\u{feff}').replace("\r\n", "\n"))
}

#[tauri::command]
async fn write_file(path: String, content: String) -> Result<(), String> {
    let p = Path::new(&path);
    // keep CRLF files CRLF
    let crlf = fs::metadata(p).map(|m| m.len() <= MAX_FILE).unwrap_or(false)
        && fs::read(p)
            .map(|b| b.windows(2).any(|w| w == b"\r\n"))
            .unwrap_or(false);
    let data = if crlf {
        content.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        content
    };
    let mut tmp = p.as_os_str().to_owned();
    tmp.push(".dusktmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, data).map_err(|e| e.to_string())?;
    fs::rename(&tmp, p).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

#[tauri::command]
async fn create_entry(path: String, dir: bool) -> Result<(), String> {
    let p = Path::new(&path);
    if p.exists() {
        return Err("Already exists".into());
    }
    if dir {
        fs::create_dir_all(p).map_err(|e| e.to_string())
    } else {
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(p)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

#[tauri::command]
async fn rename_entry(from: String, to: String) -> Result<(), String> {
    let dst = Path::new(&to);
    if dst.exists() {
        return Err("Target already exists".into());
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::rename(&from, dst).map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_entry(path: String) -> Result<(), String> {
    trash::delete(&path).map_err(|e| e.to_string())
}

// -------------------------------------------------------- discord (raw IPC) --
// Tiny implementation of Discord's local IPC protocol: frames are
// [u32 opcode LE][u32 length LE][JSON]. Text templating and the 15s
// throttle live in the frontend; this only talks to Discord.

trait Rw: Read + Write + Send {}
impl<T: Read + Write + Send> Rw for T {}

static IPC: Mutex<Option<(String, Box<dyn Rw>)>> = Mutex::new(None);
static NONCE: AtomicU64 = AtomicU64::new(1);

fn open_ipc() -> Result<Box<dyn Rw>, String> {
    for i in 0..10 {
        #[cfg(windows)]
        {
            if let Ok(f) = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(format!(r"\\.\pipe\discord-ipc-{}", i))
            {
                return Ok(Box::new(f));
            }
        }
        #[cfg(unix)]
        {
            let mut bases: Vec<String> = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
                .iter()
                .filter_map(|k| std::env::var(k).ok())
                .collect();
            bases.push("/tmp".into());
            if let Ok(x) = std::env::var("XDG_RUNTIME_DIR") {
                bases.push(format!("{x}/app/com.discordapp.Discord")); // flatpak
                bases.push(format!("{x}/snap.discord")); // snap
            }
            for b in bases {
                if let Ok(s) = std::os::unix::net::UnixStream::connect(format!("{b}/discord-ipc-{i}")) {
                    let t = Some(std::time::Duration::from_secs(5));
                    let _ = s.set_read_timeout(t);
                    let _ = s.set_write_timeout(t);
                    return Ok(Box::new(s));
                }
            }
        }
    }
    Err("Discord not running".into())
}

fn write_frame(s: &mut dyn Rw, op: u32, v: &Value) -> io::Result<()> {
    let b = serde_json::to_vec(v).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    let mut m = Vec::with_capacity(8 + b.len());
    m.extend_from_slice(&op.to_le_bytes());
    m.extend_from_slice(&(b.len() as u32).to_le_bytes());
    m.extend_from_slice(&b);
    s.write_all(&m)?;
    s.flush()
}

fn read_frame(s: &mut dyn Rw) -> io::Result<(u32, Value)> {
    let mut h = [0u8; 8];
    s.read_exact(&mut h)?;
    let op = u32::from_le_bytes([h[0], h[1], h[2], h[3]]);
    let n = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as usize;
    if n > (1 << 20) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut b = vec![0u8; n];
    s.read_exact(&mut b)?;
    Ok((op, serde_json::from_slice(&b).unwrap_or(Value::Null)))
}

fn connect(id: &str) -> Result<Box<dyn Rw>, String> {
    let mut c = open_ipc()?;
    write_frame(&mut *c, 0, &json!({ "v": 1, "client_id": id })).map_err(|e| e.to_string())?;
    let (op, v) = read_frame(&mut *c).map_err(|e| e.to_string())?;
    if op != 1 || v["evt"] != "READY" {
        return Err(v["message"].as_str().unwrap_or("Discord rejected the client ID").to_string());
    }
    Ok(c)
}

fn send_activity(s: &mut dyn Rw, act: Option<Value>) -> io::Result<()> {
    let mut args = json!({ "pid": std::process::id() });
    if let Some(a) = act {
        args["activity"] = a;
    }
    let nonce = NONCE.fetch_add(1, Ordering::Relaxed).to_string();
    write_frame(s, 1, &json!({ "cmd": "SET_ACTIVITY", "args": args, "nonce": nonce }))?;
    let (_, v) = read_frame(s)?;
    if v["evt"] == "ERROR" {
        let m = v["data"]["message"].as_str().unwrap_or("Discord error").to_string();
        return Err(io::Error::new(io::ErrorKind::Other, m));
    }
    Ok(())
}

fn with_conn(id: &str, mut f: impl FnMut(&mut dyn Rw) -> io::Result<()>) -> Result<(), String> {
    let mut g = IPC.lock().unwrap_or_else(|e| e.into_inner());
    for attempt in 0..2 {
        if g.as_ref().map_or(true, |c| c.0 != id) {
            *g = None;
            *g = Some((id.to_string(), connect(id)?));
        }
        let c = &mut g.as_mut().unwrap().1;
        match f(&mut **c) {
            Ok(()) => return Ok(()),
            Err(e) => {
                *g = None; // drop the dead connection, retry once with a fresh one
                if attempt == 1 {
                    return Err(e.to_string());
                }
            }
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Presence {
    client_id: String,
    details: Option<String>,
    state: Option<String>,
    large_image: Option<String>,
    large_text: Option<String>,
    small_image: Option<String>,
    small_text: Option<String>,
    button_label: Option<String>,
    button_url: Option<String>,
    start: Option<u64>,
}

#[tauri::command]
async fn rpc_update(p: Presence) -> Result<(), String> {
    let mut a = Map::new();
    if let Some(v) = &p.details {
        a.insert("details".into(), json!(v));
    }
    if let Some(v) = &p.state {
        a.insert("state".into(), json!(v));
    }
    let mut assets = Map::new();
    for (k, v) in [
        ("large_image", &p.large_image),
        ("large_text", &p.large_text),
        ("small_image", &p.small_image),
        ("small_text", &p.small_text),
    ] {
        if let Some(x) = v {
            assets.insert(k.into(), json!(x));
        }
    }
    if !assets.is_empty() {
        a.insert("assets".into(), Value::Object(assets));
    }
    if let Some(s) = p.start {
        a.insert("timestamps".into(), json!({ "start": s }));
    }
    if let (Some(l), Some(u)) = (&p.button_label, &p.button_url) {
        a.insert("buttons".into(), json!([{ "label": l, "url": u }]));
    }
    let act = Value::Object(a);
    with_conn(&p.client_id, |s| send_activity(s, Some(act.clone())))
}

#[tauri::command]
async fn rpc_clear() -> Result<(), String> {
    let mut g = IPC.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, c)) = g.as_mut() {
        let _ = send_activity(&mut **c, None);
    }
    *g = None;
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            list_dir, read_file, write_file, create_entry, rename_entry, delete_entry, rpc_update, rpc_clear
        ])
        .run(tauri::generate_context!())
        .expect("error while running Dusk Editor");
}
