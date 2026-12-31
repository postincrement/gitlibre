use crate::dto::{AppErrorDto, CmdResult};
use flate2::read::GzDecoder;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tar::Archive;
use tokio::io::{AsyncBufReadExt, BufReader as AsyncBufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio::time::timeout;

const BRIDGE_VERSION: &str = "1.7.0";
const READY_PREFIX: &str = "cursor-sdk-bridge ready ";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct BridgeClient {
    inner: Arc<Mutex<Option<BridgeProcess>>>,
    http: reqwest::Client,
}

struct BridgeProcess {
    child: Child,
    url: String,
    token: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadyLine {
    schema_version: u32,
    protocol: String,
    url: Option<String>,
    host: Option<String>,
    port: Option<u16>,
    auth_token_file: String,
    auth_token: Option<String>,
}

impl BridgeClient {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(None)),
            http: reqwest::Client::new(),
        }
    }

    pub async fn ensure_started(
        &self,
        api_key: &str,
        workspace: &Path,
        install_dir: &Path,
    ) -> CmdResult<()> {
        let mut guard = self.inner.lock().await;
        if let Some(existing) = guard.as_mut() {
            if existing.child.try_wait().ok().flatten().is_none() {
                return Ok(());
            }
        }
        let binary = resolve_bridge_binary(install_dir).await?;
        let process = spawn_bridge(&binary, api_key, workspace).await?;
        *guard = Some(process);
        Ok(())
    }

    pub async fn unary(&self, method: &str, body: Value) -> CmdResult<Value> {
        let (url, token) = self.endpoint().await?;
        let response = self
            .http
            .post(format!("{url}/sdk.v1.{method}"))
            .header("Authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(network_error)?;
        let status = response.status();
        let value: Value = response.json().await.map_err(network_error)?;
        if !status.is_success() {
            return Err(connect_error(&value));
        }
        Ok(value)
    }

    pub async fn send_and_collect_text(
        &self,
        agent_id: &str,
        prompt: &str,
        cancel: &std::sync::atomic::AtomicBool,
        on_run_id: impl Fn(String),
    ) -> CmdResult<String> {
        let (url, token) = self.endpoint().await?;
        let payload = json!({
            "agentId": agent_id,
            "message": { "text": prompt },
        });
        let frame = encode_connect_frame(payload.to_string().as_bytes());
        let response = self
            .http
            .post(format!("{url}/sdk.v1.SdkAgentService/Send"))
            .header("Authorization", format!("Bearer {token}"))
            .header("content-type", "application/connect+json")
            .body(frame)
            .send()
            .await
            .map_err(network_error)?;
        if !response.status().is_success() {
            let value: Value = response.json().await.unwrap_or(Value::Null);
            return Err(connect_error(&value));
        }

        let mut stream = response.bytes_stream();
        let mut buf = Vec::new();
        let mut assistant = String::new();
        let mut result_text = String::new();
        let mut run_error: Option<String> = None;
        let mut cancelled = false;

        use futures_util::StreamExt;
        while let Some(chunk) = stream.next().await {
            if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                cancelled = true;
                break;
            }
            let chunk = chunk.map_err(network_error)?;
            buf.extend_from_slice(&chunk);
            while let Some((flags, payload)) = take_frame(&mut buf) {
                if flags & 0x02 != 0 {
                    if let Ok(value) = serde_json::from_slice::<Value>(&payload) {
                        if value.get("error").is_some() {
                            return Err(connect_error(&value));
                        }
                    }
                    continue;
                }
                let value: Value = serde_json::from_slice(&payload).map_err(|e| AppErrorDto {
                    code: "internal".into(),
                    message: format!("Could not parse Cursor agent stream: {e}"),
                })?;
                if let Some(run_id) = extract_run_id(&value) {
                    on_run_id(run_id);
                }
                if let Some(text) = assistant_text(&value) {
                    if !text.is_empty() {
                        assistant = text;
                    }
                }
                if let Some(status) = value.pointer("/sdkMessage/message/status").and_then(Value::as_str)
                {
                    if status.eq_ignore_ascii_case("error") {
                        run_error = value
                            .pointer("/sdkMessage/message/message")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                    }
                }
                if let Some(result) = value.get("result") {
                    if let Some(text) = result
                        .pointer("/result/result")
                        .and_then(Value::as_str)
                        .or_else(|| result.get("result").and_then(Value::as_str))
                    {
                        result_text = text.to_string();
                    }
                    let status = result
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if status.contains("ERROR") {
                        run_error = result
                            .pointer("/result/errorMessage")
                            .and_then(Value::as_str)
                            .or(run_error.as_deref())
                            .map(str::to_string)
                            .or_else(|| Some("The Cursor agent failed.".into()));
                    }
                    if status.contains("CANCELLED") {
                        cancelled = true;
                    }
                }
            }
        }

        if cancelled {
            return Err(AppErrorDto {
                code: "cancelled".into(),
                message: "Commit message generation was cancelled.".into(),
            });
        }
        if let Some(message) = run_error {
            return Err(AppErrorDto {
                code: "process_failed".into(),
                message,
            });
        }
        let text = if !result_text.trim().is_empty() {
            result_text
        } else {
            assistant
        };
        if text.trim().is_empty() {
            return Err(AppErrorDto {
                code: "process_failed".into(),
                message: "The Cursor agent returned an empty commit message.".into(),
            });
        }
        Ok(text)
    }

    pub async fn cancel_run(&self, agent_id: &str, run_id: &str) -> CmdResult<()> {
        let _ = self
            .unary(
                "SdkAgentService/CancelRun",
                json!({ "runId": run_id, "agentId": agent_id }),
            )
            .await;
        Ok(())
    }

    pub async fn close_agent(&self, agent_id: &str) {
        let _ = self
            .unary("SdkAgentService/CloseAgent", json!({ "agentId": agent_id }))
            .await;
    }

    async fn endpoint(&self) -> CmdResult<(String, String)> {
        let guard = self.inner.lock().await;
        let process = guard.as_ref().ok_or_else(|| AppErrorDto {
            code: "process_failed".into(),
            message: "Cursor SDK bridge is not running.".into(),
        })?;
        Ok((process.url.clone(), process.token.clone()))
    }
}

impl Drop for BridgeProcess {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

async fn spawn_bridge(binary: &Path, api_key: &str, workspace: &Path) -> CmdResult<BridgeProcess> {
    let mut child = Command::new(binary)
        .arg("--workspace")
        .arg(workspace)
        .env("CURSOR_API_KEY", api_key)
        .env("CURSOR_SDK_CLIENT_LANGUAGE", "rust")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| AppErrorDto {
            code: "process_failed".into(),
            message: format!("Could not start Cursor SDK bridge: {e}"),
        })?;

    let stderr = child.stderr.take().ok_or_else(|| AppErrorDto {
        code: "process_failed".into(),
        message: "Cursor SDK bridge did not provide stderr.".into(),
    })?;
    let mut reader = AsyncBufReader::new(stderr).lines();
    let ready = timeout(STARTUP_TIMEOUT, async {
        let mut diagnostics = Vec::new();
        while let Some(line) = reader.next_line().await.map_err(|e| AppErrorDto {
            code: "process_failed".into(),
            message: format!("Could not read Cursor SDK bridge output: {e}"),
        })? {
            if let Some(json) = line.strip_prefix(READY_PREFIX) {
                return Ok::<_, AppErrorDto>((json.to_string(), diagnostics));
            }
            diagnostics.push(line);
        }
        Err(AppErrorDto {
            code: "process_failed".into(),
            message: format!(
                "Cursor SDK bridge exited before it was ready. {}",
                diagnostics.join(" ")
            ),
        })
    })
    .await
    .map_err(|_| AppErrorDto {
        code: "process_failed".into(),
        message: "Timed out waiting for the Cursor SDK bridge to start.".into(),
    })??;

    let ready: ReadyLine = serde_json::from_str(&ready.0).map_err(|e| AppErrorDto {
        code: "process_failed".into(),
        message: format!("Could not parse Cursor SDK bridge ready line: {e}"),
    })?;
    if ready.schema_version != 1 || ready.protocol != "connect" {
        return Err(AppErrorDto {
            code: "process_failed".into(),
            message: "Cursor SDK bridge reported an unsupported protocol.".into(),
        });
    }
    let url = ready.url.unwrap_or_else(|| {
        format!(
            "http://{}:{}",
            ready.host.unwrap_or_else(|| "127.0.0.1".into()),
            ready.port.unwrap_or(0)
        )
    });
    let token = if let Some(token) = ready.auth_token.filter(|t| !t.trim().is_empty()) {
        token
    } else {
        fs::read_to_string(&ready.auth_token_file)
            .map_err(|e| AppErrorDto {
                code: "process_failed".into(),
                message: format!("Could not read Cursor SDK bridge auth token: {e}"),
            })?
            .trim()
            .to_string()
    };

    // Keep draining stderr so the child cannot fill the pipe.
    tokio::spawn(async move {
        while reader.next_line().await.ok().flatten().is_some() {}
    });

    Ok(BridgeProcess { child, url, token })
}

async fn resolve_bridge_binary(install_dir: &Path) -> CmdResult<PathBuf> {
    if let Ok(explicit) = std::env::var("CURSOR_SDK_BRIDGE") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Ok(path);
        }
    }

    let binary_name = if cfg!(windows) {
        "cursor-sdk-bridge.exe"
    } else {
        "cursor-sdk-bridge"
    };

    let mut candidates = Vec::new();
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("binaries")
            .join(binary_name),
    );
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(binary_name));
        }
    }
    candidates.push(install_dir.join(binary_name));
    if let Some(path) = find_on_path(binary_name) {
        candidates.push(path);
    }

    if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
        return Ok(found);
    }

    download_bridge(install_dir, binary_name).await
}

fn find_on_path(binary_name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(binary_name))
        .find(|path| path.is_file())
}

async fn download_bridge(install_dir: &Path, binary_name: &str) -> CmdResult<PathBuf> {
    fs::create_dir_all(install_dir).map_err(io_error)?;
    let (asset, expected) = platform_asset()?;
    let url = format!(
        "https://github.com/cursor/sdk-bridge/releases/download/v{BRIDGE_VERSION}/{asset}"
    );
    let bytes = reqwest::get(&url)
        .await
        .map_err(network_error)?
        .error_for_status()
        .map_err(network_error)?
        .bytes()
        .await
        .map_err(network_error)?;
    let digest = hex::encode(Sha256::digest(&bytes));
    if digest != expected {
        return Err(AppErrorDto {
            code: "process_failed".into(),
            message: "Downloaded Cursor SDK bridge failed checksum verification.".into(),
        });
    }

    let archive_path = install_dir.join(asset);
    fs::write(&archive_path, &bytes).map_err(io_error)?;
    let tar_gz = File::open(&archive_path).map_err(io_error)?;
    let mut archive = Archive::new(GzDecoder::new(BufReader::new(tar_gz)));
    archive.unpack(install_dir).map_err(io_error)?;
    let extracted = install_dir.join("bin").join(binary_name);
    let dest = install_dir.join(binary_name);
    if extracted.is_file() {
        fs::copy(&extracted, &dest).map_err(io_error)?;
    }
    let _ = fs::remove_file(&archive_path);
    if !dest.is_file() {
        return Err(AppErrorDto {
            code: "process_failed".into(),
            message: "Could not install the Cursor SDK bridge binary.".into(),
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&dest).map_err(io_error)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&dest, perms).map_err(io_error)?;
    }
    Ok(dest)
}

fn platform_asset() -> CmdResult<(&'static str, &'static str)> {
    let asset = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => (
            "cursor-sdk-bridge-standalone-darwin-arm64.tar.gz",
            "c43dd0776b674f6c6641680706a136c301994361608b458f86dba5d62b6af969",
        ),
        ("macos", "x86_64") => (
            "cursor-sdk-bridge-standalone-darwin-x64.tar.gz",
            "9b19b178aedd9b9478d05ec35ed547e9eb632192500549d6b2ab6100dbfc1eab",
        ),
        ("linux", "aarch64") => (
            "cursor-sdk-bridge-standalone-linux-arm64.tar.gz",
            "ad5c3d9d2e7e9f1a1494ebdd813698d9029331b097c3c2463694407dbf64cb07",
        ),
        ("linux", "x86_64") => (
            "cursor-sdk-bridge-standalone-linux-x64.tar.gz",
            "744806cb49393a9bf1c8ac6a5fc3bad40690e4a460ecf2883da936776e4f3f6a",
        ),
        ("windows", "x86_64") => (
            "cursor-sdk-bridge-standalone-win32-x64.tar.gz",
            "be858b9e2ef82b57423a177bb703ef79ba90ba2056d592a2e62e1d384d0d2da3",
        ),
        (os, arch) => {
            return Err(AppErrorDto {
                code: "process_failed".into(),
                message: format!("No Cursor SDK bridge build for {os}/{arch}."),
            });
        }
    };
    Ok(asset)
}

fn encode_connect_frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(0);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn take_frame(buf: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    if buf.len() < 5 {
        return None;
    }
    let flags = buf[0];
    let len = u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
    if buf.len() < 5 + len {
        return None;
    }
    let payload = buf[5..5 + len].to_vec();
    buf.drain(..5 + len);
    Some((flags, payload))
}

fn extract_run_id(value: &Value) -> Option<String> {
    value
        .pointer("/sdkMessage/message/runId")
        .or_else(|| value.pointer("/sdkMessage/message/run_id"))
        .or_else(|| value.pointer("/result/runId"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn assistant_text(value: &Value) -> Option<String> {
    let message = value.pointer("/sdkMessage")?;
    if message.get("type").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let content = message.pointer("/message/content")?.as_array()?;
    let mut text = String::new();
    for block in content {
        if block.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(part) = block.get("text").and_then(Value::as_str) {
                text.push_str(part);
            }
        }
    }
    Some(text)
}

fn connect_error(value: &Value) -> AppErrorDto {
    let message = value
        .pointer("/error/message")
        .or_else(|| value.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("Cursor SDK bridge request failed.");
    AppErrorDto {
        code: "process_failed".into(),
        message: message.to_string(),
    }
}

fn network_error(err: reqwest::Error) -> AppErrorDto {
    AppErrorDto {
        code: "network_unavailable".into(),
        message: format!("Could not reach the Cursor SDK bridge: {err}"),
    }
}

fn io_error(err: std::io::Error) -> AppErrorDto {
    AppErrorDto {
        code: "process_failed".into(),
        message: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_frame_round_trip() {
        let payload = br#"{"ok":true}"#;
        let mut buf = encode_connect_frame(payload);
        let (flags, decoded) = take_frame(&mut buf).unwrap();
        assert_eq!(flags, 0);
        assert_eq!(decoded, payload);
        assert!(buf.is_empty());
    }
}
