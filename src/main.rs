// Prevents an extra console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::Mutex as TokioMutex;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type WsStream = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

#[derive(Deserialize, Serialize, Clone)]
pub struct KvPair {
    pub key: String,
    pub value: String,
}

#[derive(Deserialize, Serialize)]
pub struct BodyPayload {
    pub mode: String, // none | form | urlencoded | raw
    pub fields: Vec<KvPair>,
    pub raw: Option<String>,
}

#[derive(Serialize)]
pub struct HttpResult {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<KvPair>,
    pub body: String,
    pub duration_ms: u64,
    pub size: usize,
    // 二进制响应：content_type 分类（image | file | text），base64 数据，建议文件名
    pub resp_kind: String,
    pub resp_mime: String,
    pub resp_base64: Option<String>,
    pub resp_filename: Option<String>,
}

#[tauri::command]
async fn send_request(
    method: String,
    url: String,
    headers: Vec<KvPair>,
    params: Vec<KvPair>,
    body: Option<BodyPayload>,
) -> Result<HttpResult, String> {
    if url.trim().is_empty() {
        return Err("URL 不能为空".into());
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;

    let m = reqwest::Method::from_bytes(method.to_uppercase().as_bytes())
        .map_err(|_| format!("不支持的请求方法: {}", method))?;
    let mut req = client.request(m, url.trim());

    for p in params.iter().filter(|p| !p.key.trim().is_empty()) {
        req = req.query(&[(p.key.trim(), p.value.as_str())]);
    }
    for h in headers.iter().filter(|h| !h.key.trim().is_empty()) {
        req = req.header(h.key.trim(), h.value.trim());
    }

    if let Some(b) = body {
        match b.mode.as_str() {
            "form" => {
                let mut form = reqwest::multipart::Form::new();
                for f in b.fields.iter().filter(|f| !f.key.trim().is_empty()) {
                    form = form.part(
                        f.key.trim().to_string(),
                        reqwest::multipart::Part::text(f.value.clone()),
                    );
                }
                req = req.multipart(form);
            }
            "urlencoded" => {
                let pairs: Vec<(&str, &str)> = b
                    .fields
                    .iter()
                    .filter(|f| !f.key.trim().is_empty())
                    .map(|f| (f.key.trim(), f.value.as_str()))
                    .collect();
                req = req.form(&pairs);
            }
            "raw" => {
                if let Some(raw) = b.raw.as_deref() {
                    if !raw.trim().is_empty() {
                        req = req.body(raw.to_string());
                    }
                }
            }
            _ => {}
        }
    }

    let start = Instant::now();
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let status_text = resp.status().canonical_reason().unwrap_or("").to_string();
    let resp_headers: Vec<KvPair> = resp
        .headers()
        .iter()
        .map(|(k, v)| KvPair {
            key: k.as_str().to_string(),
            value: v.to_str().unwrap_or("<binary>").to_string(),
        })
        .collect();
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    let duration_ms = start.elapsed().as_millis() as u64;

    let content_type = resp_headers
        .iter()
        .find(|h| h.key.eq_ignore_ascii_case("content-type"))
        .map(|h| h.value.clone())
        .unwrap_or_default();
    let mime = content_type.split(';').next().unwrap_or("").trim().to_lowercase();

    let is_text = mime.is_empty()
        || mime.starts_with("text/")
        || mime.contains("json")
        || mime.contains("xml")
        || mime.contains("javascript")
        || mime.contains("x-www-form-urlencoded");
    let is_image = mime.starts_with("image/");

    let (resp_kind, body, resp_base64, resp_filename) = if is_text {
        ("text".to_string(), String::from_utf8_lossy(&bytes).to_string(), None, None)
    } else {
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let kind = if is_image { "image" } else { "file" };
        // 从 Content-Disposition 提取文件名，否则从 URL 尾段取
        let filename = resp_headers
            .iter()
            .find(|h| h.key.eq_ignore_ascii_case("content-disposition"))
            .and_then(|h| {
                let v = &h.value;
                v.split("filename=").nth(1).map(|f| f.trim().trim_matches('"').to_string())
            })
            .filter(|f| !f.is_empty())
            .or_else(|| {
                url.trim().split('?').next()?.rsplit('/').next()
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| format!("download.{}", mime.split('/').nth(1).unwrap_or("bin")));
        (kind.to_string(), String::new(), Some(b64), Some(filename))
    };

    Ok(HttpResult {
        status,
        status_text,
        headers: resp_headers,
        body,
        duration_ms,
        size: bytes.len(),
        resp_kind,
        resp_mime: mime,
        resp_base64,
        resp_filename,
    })
}

/* ---------- websocket ---------- */

struct WsConn {
    sink: futures_util::stream::SplitSink<WsStream, Message>,
    read_task: tokio::task::JoinHandle<()>,
}

struct WsState(TokioMutex<Option<WsConn>>);

fn normalize_ws_url(url: &str) -> String {
    let u = url.trim();
    if u.starts_with("ws://") || u.starts_with("wss://") {
        u.to_string()
    } else if u.starts_with("https://") {
        u.replacen("https://", "wss://", 1)
    } else if u.starts_with("http://") {
        u.replacen("http://", "ws://", 1)
    } else {
        format!("ws://{}", u)
    }
}

/// 建立 WebSocket 连接（含 URL 归一化与自定义头），供命令与单元测试复用。
async fn connect_ws(url: &str, headers: &[KvPair]) -> Result<WsStream, String> {
    let target = normalize_ws_url(url);
    let mut request = target
        .clone()
        .into_client_request()
        .map_err(|e| format!("URL 无效: {}", e))?;
    for h in headers.iter().filter(|h| !h.key.trim().is_empty()) {
        let name = http::HeaderName::from_bytes(h.key.trim().as_bytes())
            .map_err(|e| format!("Header 名无效 {}: {}", h.key, e))?;
        let value = http::HeaderValue::from_str(h.value.trim())
            .map_err(|e| format!("Header 值无效 {}: {}", h.value, e))?;
        request.headers_mut().insert(name, value);
    }
    let (ws, _resp) = connect_async(request)
        .await
        .map_err(|e| format!("连接失败: {}", e))?;
    Ok(ws)
}

#[tauri::command]
async fn ws_connect(
    app: AppHandle,
    state: State<'_, WsState>,
    url: String,
    headers: Vec<KvPair>,
) -> Result<String, String> {
    let target = normalize_ws_url(&url);
    let _ = ws_disconnect(app.clone(), state.clone()).await;

    let ws = connect_ws(&url, &headers).await?;
    let (sink, mut read) = ws.split();

    let handle = app.clone();
    let read_task = tokio::spawn(async move {
        while let Some(msg) = read.next().await {
            match msg {
                Ok(Message::Text(t)) => {
                    let _ = handle.emit("ws-message", serde_json::json!({ "text": t, "binary": false }));
                }
                Ok(Message::Binary(b)) => {
                    let _ = handle.emit(
                        "ws-message",
                        serde_json::json!({ "text": String::from_utf8_lossy(&b), "binary": true }),
                    );
                }
                Ok(Message::Close(_)) => break,
                Ok(_) => {}
                Err(e) => {
                    let _ = handle.emit("ws-status", serde_json::json!({ "state": "error", "text": e.to_string() }));
                    return;
                }
            }
        }
        let _ = handle.emit("ws-status", serde_json::json!({ "state": "closed", "text": "连接已关闭" }));
    });

    *state.0.lock().await = Some(WsConn { sink, read_task });
    let _ = app.emit("ws-status", serde_json::json!({ "state": "open", "text": format!("已连接 {}", target) }));
    Ok(format!("已连接 {}", target))
}

#[tauri::command]
async fn ws_send(state: State<'_, WsState>, text: String) -> Result<(), String> {
    let mut guard = state.0.lock().await;
    let conn = guard.as_mut().ok_or("未连接")?;
    conn.sink.send(Message::text(text)).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn ws_disconnect(app: AppHandle, state: State<'_, WsState>) -> Result<(), String> {
    if let Some(mut conn) = state.0.lock().await.take() {
        let _ = conn.sink.send(Message::Close(None)).await;
        conn.read_task.abort();
        let _ = app.emit("ws-status", serde_json::json!({ "state": "closed", "text": "已断开" }));
    }
    Ok(())
}

#[derive(Serialize)]
pub struct RunnerResult {
    pub name: String,
    pub method: String,
    pub url: String,
    pub status: u16,
    pub status_text: String,
    pub duration_ms: u64,
    pub size: usize,
    pub ok: bool,
    pub error: Option<String>,
}

/// 批量运行：依次执行传入的请求描述列表，间隔复用同一个 client。
#[tauri::command]
async fn run_collection(
    requests: Vec<RunnerRequest>,
) -> Result<Vec<RunnerResult>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;

    let mut results = Vec::new();
    for req in requests {
        let mut out = RunnerResult {
            name: req.name.clone(),
            method: req.method.to_uppercase(),
            url: req.url.clone(),
            status: 0,
            status_text: String::new(),
            duration_ms: 0,
            size: 0,
            ok: false,
            error: None,
        };
        match exec_one(&client, &req).await {
            Ok((status, status_text, duration_ms, size)) => {
                out.status = status;
                out.status_text = status_text;
                out.duration_ms = duration_ms;
                out.size = size;
                out.ok = status < 400;
            }
            Err(e) => {
                out.error = Some(e);
            }
        }
        results.push(out);
    }
    Ok(results)
}

async fn exec_one(
    client: &reqwest::Client,
    req: &RunnerRequest,
) -> Result<(u16, String, u64, usize), String> {
    if req.url.trim().is_empty() {
        return Err("URL 为空".into());
    }
    let m = reqwest::Method::from_bytes(req.method.to_uppercase().as_bytes())
        .map_err(|_| format!("不支持的方法: {}", req.method))?;
    let mut rb = client.request(m, req.url.trim());
    for h in req.headers.iter().filter(|h| !h.key.trim().is_empty()) {
        rb = rb.header(h.key.trim(), h.value.trim());
    }
    for p in req.params.iter().filter(|p| !p.key.trim().is_empty()) {
        rb = rb.query(&[(p.key.trim(), p.value.as_str())]);
    }
    if let Some(b) = &req.body {
        match b.mode.as_str() {
            "urlencoded" => {
                let pairs: Vec<(&str, &str)> = b
                    .fields
                    .iter()
                    .filter(|f| !f.key.trim().is_empty())
                    .map(|f| (f.key.trim(), f.value.as_str()))
                    .collect();
                rb = rb.form(&pairs);
            }
            "raw" => {
                if let Some(raw) = b.raw.as_deref() {
                    if !raw.trim().is_empty() {
                        rb = rb.body(raw.to_string());
                    }
                }
            }
            "form" => {
                let mut form = reqwest::multipart::Form::new();
                for f in b.fields.iter().filter(|f| !f.key.trim().is_empty()) {
                    form = form.part(
                        f.key.trim().to_string(),
                        reqwest::multipart::Part::text(f.value.clone()),
                    );
                }
                rb = rb.multipart(form);
            }
            _ => {}
        }
    }
    let start = Instant::now();
    let resp = rb.send().await.map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let status_text = resp.status().canonical_reason().unwrap_or("").to_string();
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    let duration_ms = start.elapsed().as_millis() as u64;
    Ok((status, status_text, duration_ms, bytes.len()))
}

#[derive(Deserialize)]
pub struct RunnerRequest {
    pub name: String,
    pub method: String,
    pub url: String,
    pub headers: Vec<KvPair>,
    pub params: Vec<KvPair>,
    pub body: Option<BodyPayload>,
}

/* ---------- workspace ---------- */

fn workspace_path() -> Result<std::path::PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(exe.parent().unwrap().to_path_buf().join("workspace.json"))
}

#[tauri::command]
fn save_workspace(data: String) -> Result<(), String> {
    let path = workspace_path()?;
    std::fs::write(&path, data).map_err(|e| e.to_string())
}

#[tauri::command]
fn load_workspace() -> Result<String, String> {
    let path = workspace_path()?;
    if !path.exists() {
        return Ok("".into());
    }
    std::fs::read_to_string(path).map_err(|e| e.to_string())
}

/* ---------- project import / export ---------- */

/// 把项目 JSON 打包成 zip（内含 project.json），返回 base64 字符串交给前端触发下载。
#[tauri::command]
fn export_project(name: String, data: String) -> Result<String, String> {
    use base64::Engine as _;
    use std::io::Write;
    let buf = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(buf);
    let opts: zip::write::FileOptions<'_, ()> =
        zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("project.json", opts.clone())
        .map_err(|e| e.to_string())?;
    zip.write_all(
        serde_json::json!({ "name": name, "exportedAt": chrono_like_now(), "data": data })
            .to_string()
            .as_bytes(),
    )
    .map_err(|e| e.to_string())?;
    let cursor = zip.finish().map_err(|e| e.to_string())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(cursor.into_inner()))
}

fn chrono_like_now() -> String {
    // 无 chrono 依赖，返回进程启动以来的秒数做导出标记
    format!("{}", std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0))
}

/// 弹出保存文件对话框，返回用户选择的路径（取消返回 None）。
#[tauri::command]
async fn pick_save_path(app: AppHandle, name: String) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = std::sync::mpsc::channel();
    let file_path = app
        .dialog()
        .file()
        .set_file_name(&format!("{}.zip", name))
        .add_filter("ZIP 文件", &["zip"]);
    std::thread::spawn(move || {
        let picked = file_path.blocking_save_file();
        let _ = tx.send(picked.map(|p| match p.as_path() {
            Some(pb) => pb.to_string_lossy().to_string(),
            None => p.to_string(),
        }));
    });
    let result = rx.recv().map_err(|e| e.to_string())?;
    Ok(result)
}

/// 把 base64 的 zip 内容写入指定路径。
#[tauri::command]
fn write_export_file(path: String, zip_base64: String) -> Result<(), String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(zip_base64.trim())
        .map_err(|e| format!("解码失败: {}", e))?;
    std::fs::write(&path, bytes).map_err(|e| e.to_string())
}

/// 接收前端读入的 zip（base64），解出 project.json，返回项目 JSON 字符串。
#[tauri::command]
fn import_project(zip_base64: String) -> Result<(String, String), String> {
    use base64::Engine as _;
    use std::io::Read;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(zip_base64.trim())
        .map_err(|e| format!("zip 解码失败: {}", e))?;
    let cursor = std::io::Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(cursor).map_err(|e| format!("读取 zip 失败: {}", e))?;
    let mut file = archive
        .by_name("project.json")
        .map_err(|_| "zip 中没有 project.json，不是本工具导出的文件".to_string())?;
    let mut content = String::new();
    file.read_to_string(&mut content)
        .map_err(|e| e.to_string())?;
    let payload: serde_json::Value =
        serde_json::from_str(&content).map_err(|e| format!("project.json 格式错误: {}", e))?;
    let name = payload["name"].as_str().unwrap_or("导入的项目").to_string();
    let data = payload["data"]
        .as_str()
        .ok_or("project.json 缺少 data 字段")?
        .to_string();
    Ok((name, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_send_request_get() {
        let r = send_request(
            "GET".into(),
            "https://www.baidu.com".into(),
            vec![],
            vec![KvPair { key: "wd".into(), value: "rust".into() }],
            None,
        )
        .await
        .unwrap();
        assert_eq!(r.status, 200);
        assert!(r.duration_ms > 0);
        assert!(!r.headers.is_empty());
    }

    #[tokio::test]
    async fn test_send_request_urlencoded() {
        let r = send_request(
            "POST".into(),
            "https://httpbin.org/post".into(),
            vec![],
            vec![],
            Some(BodyPayload {
                mode: "urlencoded".into(),
                fields: vec![KvPair { key: "a".into(), value: "1".into() }],
                raw: None,
            }),
        )
        .await
        .unwrap();
        assert_eq!(r.status, 200);
        assert!(r.body.contains("\"a\": \"1\"") || r.body.contains("a=1"));
    }

    #[tokio::test]
    async fn test_send_request_error() {
        let r = send_request("GET".into(), "  ".into(), vec![], vec![], None).await;
        assert!(r.is_err());
    }

    #[test]
    fn test_normalize_ws_url() {
        assert_eq!(normalize_ws_url("ws://a.com"), "ws://a.com");
        assert_eq!(normalize_ws_url("https://a.com/x"), "wss://a.com/x");
        assert_eq!(normalize_ws_url("http://a.com"), "ws://a.com");
        assert_eq!(normalize_ws_url("a.com"), "ws://a.com");
    }

    #[test]
    fn test_workspace_roundtrip() {
        let data = r#"{"root":true}"#;
        save_workspace(data.into()).unwrap();
        assert_eq!(load_workspace().unwrap(), data);
    }

    #[test]
    fn test_export_import_roundtrip() {
        let b64 = export_project("demo".into(), r#"{"a":1}"#.into()).unwrap();
        let (name, data) = import_project(b64).unwrap();
        assert_eq!(name, "demo");
        assert_eq!(data, r#"{"a":1}"#);
    }

    #[tokio::test]
    async fn test_run_collection() {
        let reqs = vec![
            RunnerRequest {
                name: "baidu".into(),
                method: "GET".into(),
                url: "https://www.baidu.com".into(),
                headers: vec![],
                params: vec![],
                body: None,
            },
            RunnerRequest {
                name: "empty-url".into(),
                method: "GET".into(),
                url: "  ".into(),
                headers: vec![],
                params: vec![],
                body: None,
            },
        ];
        let results = run_collection(reqs).await.unwrap();
        assert_eq!(results.len(), 2);
        assert!(results[0].ok);
        assert_eq!(results[0].status, 200);
        assert!(!results[1].ok);
        assert!(results[1].error.is_some());
    }

    #[test]
    #[ignore = "需要外网，手动运行: cargo test --release test_wss_connect -- --ignored --nocapture"]
    fn test_wss_connect() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let res = rt.block_on(async {
            let ws = connect_ws("wss://www.bymro.cn/screen/websocket/1", &[]).await?;
            let (_sink, mut read) = ws.split();
            let first = tokio::time::timeout(std::time::Duration::from_secs(5), read.next()).await;
            Ok::<String, String>(match first {
                Ok(Some(Ok(msg))) => format!("ok: {:?}", msg),
                Ok(other) => format!("no-msg: {:?}", other),
                Err(_) => "ok: 5s 内无消息，但连接已建立".to_string(),
            })
        });
        println!("RESULT: {:?}", res);
        assert!(res.is_ok(), "wss 连接失败: {:?}", res.err());
    }

    #[test]
    fn test_import_rejects_bad_zip() {
        use base64::Engine as _;
        let bad = base64::engine::general_purpose::STANDARD.encode("not a zip");
        assert!(import_project(bad).is_err());
    }
}

/// 把 panic 信息写入 exe 同目录的 daliwan-crash.log，便于定位闪退（release 为 panic=abort）。
fn install_panic_logger() {
    std::panic::set_hook(Box::new(|info| {
        let mut text = format!("[{}] {}\n", chrono_like_now(), info);
        if std::env::var("RUST_BACKTRACE").is_err() {
            text.push_str(&format!("backtrace: {}\n", std::backtrace::Backtrace::force_capture()));
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(dir.join("daliwan-crash.log"))
                {
                    let _ = f.write_all(text.as_bytes());
                }
            }
        }
    }));
}

fn main() {
    install_panic_logger();
    tauri::Builder::default()
        .manage(WsState(TokioMutex::new(None)))
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            send_request,
            ws_connect,
            ws_send,
            ws_disconnect,
            save_workspace,
            load_workspace,
            export_project,
            import_project,
            pick_save_path,
            write_export_file,
            run_collection
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
