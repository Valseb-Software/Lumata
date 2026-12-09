use std::collections::HashMap;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::Client;
use tokio::task::JoinHandle;

use crate::dahua_p2p;
use crate::hik_p2p::HikConnectClient;
use crate::hik_stream;
use crate::models::{Device, Vendor};

pub struct ProcessSupervisor {
    pub go2rtc_base: String,
    go2rtc_proc: Mutex<Option<Child>>,
    tunnels: Mutex<HashMap<String, Child>>,
    async_tunnels: Mutex<HashMap<String, JoinHandle<()>>>,
    http: Client,
    root_dir: PathBuf,
    hik_sessions: tokio::sync::Mutex<HashMap<String, Arc<HikConnectClient>>>,
    hik_login_gate: tokio::sync::Mutex<()>,
    hik_activation_gate: tokio::sync::Semaphore,
    go2rtc_gate: tokio::sync::Mutex<()>,
}

const HIK_MAX_CONCURRENT_ACTIVATIONS: usize = 2;

impl ProcessSupervisor {
    pub fn new(root_dir: PathBuf) -> Self {
        Self {
            go2rtc_base: "http://127.0.0.1:1984".to_string(),
            go2rtc_proc: Mutex::new(None),
            tunnels: Mutex::new(HashMap::new()),
            async_tunnels: Mutex::new(HashMap::new()),
            http: Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .expect("http client"),
            root_dir,
            hik_sessions: tokio::sync::Mutex::new(HashMap::new()),
            hik_login_gate: tokio::sync::Mutex::new(()),
            hik_activation_gate: tokio::sync::Semaphore::new(HIK_MAX_CONCURRENT_ACTIVATIONS),
            go2rtc_gate: tokio::sync::Mutex::new(()),
        }
    }

    async fn hik_session(
        &self,
        username: &str,
        password: &str,
    ) -> Result<Arc<HikConnectClient>, String> {
        let key = username.to_lowercase();
        if let Some(client) = self.hik_sessions.lock().await.get(&key).cloned() {
            return Ok(client);
        }

        let _gate = self.hik_login_gate.lock().await;
        if let Some(client) = self.hik_sessions.lock().await.get(&key).cloned() {
            return Ok(client);
        }

        let mut client = HikConnectClient::new()?;
        client.login(username, password).await?;
        let client = Arc::new(client);
        self.hik_sessions
            .lock()
            .await
            .insert(key, client.clone());
        Ok(client)
    }

    async fn invalidate_hik_session(&self, username: &str) {
        self.hik_sessions
            .lock()
            .await
            .remove(&username.to_lowercase());
    }

    pub async fn ensure_go2rtc(&self) -> Result<(), String> {
        let _gate = self.go2rtc_gate.lock().await;
        // Check if already running (e.g. external dev instance)
        if self.http.get(format!("{}/api", self.go2rtc_base)).send().await.is_ok() {
            return Ok(());
        }

        let bin_name = if cfg!(windows) { "go2rtc.exe" } else { "go2rtc" };
        let candidates = [
            self.root_dir.join("bin").join(bin_name),
            self.root_dir.join("src-tauri").join("binaries").join(if cfg!(windows) {
                "go2rtc-x86_64-pc-windows-msvc.exe"
            } else if cfg!(target_arch = "aarch64") {
                "go2rtc-aarch64-apple-darwin"
            } else {
                "go2rtc-x86_64-apple-darwin"
            }),
            PathBuf::from(bin_name),
        ];

        let bin_path = candidates
            .into_iter()
            .find(|p| p.exists())
            .ok_or_else(|| "go2rtc binary not found".to_string())?;

        let cfg_path = self.root_dir.join("bin").join("go2rtc.yaml");
        let mut cmd = Command::new(&bin_path);
        if cfg_path.exists() {
            cmd.arg("-c").arg(&cfg_path);
        }
        cmd.stdout(Stdio::null()).stderr(Stdio::null());

        let child = cmd.spawn().map_err(|e| format!("failed to start go2rtc: {e}"))?;
        *self.go2rtc_proc.lock().unwrap() = Some(child);

        for _ in 0..30 {
            if self.http.get(format!("{}/api", self.go2rtc_base)).send().await.is_ok() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Err("go2rtc did not become ready on 127.0.0.1:1984".to_string())
    }

    pub async fn activate_stream(
        &self,
        dev: &Device,
        channel: u32,
        quality: &str,
        stream_name: &str,
    ) -> Result<String, String> {
        self.ensure_go2rtc().await?;
        let port = free_local_port()?;

        if !dev.is_demo && dev.vendor == Vendor::Dahua {
            let tunnel_key = format!("dahua-{}", dev.id);
            {
                let mut guard = self.async_tunnels.lock().unwrap();
                if let Some(old) = guard.remove(&tunnel_key) {
                    old.abort();
                }
            }
            let handle = dahua_p2p::start_dahua_tunnel(dev.serial_number.clone(), port).await?;
            self.async_tunnels.lock().unwrap().insert(tunnel_key, handle);

            let rtsp = format!(
                "rtsp://{}:{}@127.0.0.1:{}/cam/realmonitor?channel={}&subtype={}",
                dev.username,
                dev.password,
                port,
                channel,
                if quality == "main" { 0 } else { 1 }
            );
            let resp = self
                .http
                .put(format!("{}/api/streams", self.go2rtc_base))
                .query(&[("name", stream_name), ("src", &rtsp)])
                .send()
                .await
                .map_err(|e| format!("go2rtc register error: {e}"))?;
            if !resp.status().is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err(format!("go2rtc rejected stream: {body}"));
            }
            return Ok("dahua-p2p-rust".to_string());
        }

        if !dev.is_demo && dev.vendor == Vendor::Hikvision {
            let tunnel_key = format!("hik-{}-{}", dev.id, channel);
            {
                let mut guard = self.async_tunnels.lock().unwrap();
                if let Some(old) = guard.remove(&tunnel_key) {
                    old.abort();
                }
            }
            let _permit = self
                .hik_activation_gate
                .acquire()
                .await
                .map_err(|e| format!("hik activation queue closed: {e}"))?;
            let mut attempt = 0;
            let handle = loop {
                let client = self.hik_session(&dev.username, &dev.password).await?;
                match hik_stream::start_hik_stream_with_client(
                    client,
                    dev.serial_number.clone(),
                    channel,
                    quality == "main",
                    dev.verification_code.clone(),
                    port,
                )
                .await
                {
                    Ok(handle) => break handle,
                    Err(_error) if attempt == 0 => {
                        attempt += 1;
                        self.invalidate_hik_session(&dev.username).await;
                    }
                    Err(error) => return Err(error),
                }
            };
            drop(_permit);
            self.async_tunnels.lock().unwrap().insert(tunnel_key, handle);

            let target_url = format!("http://127.0.0.1:{port}/live.ts");
            let resp = self
                .http
                .put(format!("{}/api/streams", self.go2rtc_base))
                .query(&[("name", stream_name), ("src", &target_url)])
                .send()
                .await
                .map_err(|e| format!("go2rtc register error: {e}"))?;
            if !resp.status().is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err(format!("go2rtc rejected stream: {body}"));
            }
            return Ok("hikvision-p2p-rust".to_string());
        }

        let (source_url, source_type, tunnel_key, child) = if dev.is_demo {
            let size = if quality == "main" { "1280x720" } else { "640x360" };
            let src = if dev.vendor == Vendor::Dahua { "smptebars" } else { "testsrc2" };
            let target = format!("http://127.0.0.1:{port}/live.ts");
            let mut cmd = Command::new("ffmpeg");
            cmd.args([
                "-re", "-f", "lavfi", "-i", &format!("{src}=size={size}:rate=25"),
                "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency",
                "-pix_fmt", "yuv420p", "-g", "25", "-f", "mpegts", "-listen", "1", &target,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
            let c = cmd.spawn().map_err(|e| format!("ffmpeg demo failed: {e}"))?;
            (target, "demo-ffmpeg".to_string(), stream_name.to_string(), c)
        } else {
            match dev.vendor {
                Vendor::Dahua => {
                    let ts_entry = self.root_dir.join("connectors/dahua-p2p-ts/dist/cli.js");
                    if !ts_entry.exists() {
                        return Err("Dahua P2P connector (dahua-p2p-ts) not found".to_string());
                    }
                    let mut cmd = Command::new("node");
                    cmd.arg(&ts_entry)
                        .args(["tunnel", &dev.serial_number, "-l", &port.to_string()])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    let c = cmd.spawn().map_err(|e| format!("failed to start dahua-p2p: {e}"))?;
                    let rtsp = format!(
                        "rtsp://{}:{}@127.0.0.1:{}/cam/realmonitor?channel={}&subtype={}",
                        dev.username,
                        dev.password,
                        port,
                        channel,
                        if quality == "main" { 0 } else { 1 }
                    );
                    (rtsp, "dahua-p2p".to_string(), format!("dahua-{}", dev.id), c)
                }
                Vendor::Hikvision => {
                    let py_bin = if cfg!(windows) {
                        self.root_dir.join("connectors/hik-connect/venv/Scripts/python.exe")
                    } else {
                        self.root_dir.join("connectors/hik-connect/venv/bin/python")
                    };
                    let py_script = self.root_dir.join("connectors/hik-connect/hik_stream.py");
                    if !py_bin.exists() {
                        return Err("Hik-Connect Python connector not found".to_string());
                    }
                    let mut cmd = Command::new(&py_bin);
                    cmd.arg(&py_script)
                        .args([
                            "--username", &dev.username,
                            "--password", &dev.password,
                            "--serial", &dev.serial_number,
                            "--channel", &channel.to_string(),
                            "--quality", quality,
                            "--code", &dev.verification_code,
                            "--port", &port.to_string(),
                        ])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    let c = cmd.spawn().map_err(|e| format!("failed to start hik_stream: {e}"))?;
                    (
                        format!("http://127.0.0.1:{port}/live.ts"),
                        "hikvision-p2p".to_string(),
                        format!("hik-{}-{}", dev.id, channel),
                        c,
                    )
                }
            }
        };

        {
            let mut guard = self.tunnels.lock().unwrap();
            if let Some(mut old) = guard.remove(&tunnel_key) {
                let _ = old.kill();
                let _ = old.wait();
            }
            guard.insert(tunnel_key, child);
        }

        if !dev.is_demo {
            let timeout = if dev.vendor == Vendor::Hikvision {
                Duration::from_secs(15)
            } else {
                Duration::from_secs(10)
            };
            wait_for_tcp(&format!("127.0.0.1:{port}"), timeout).await?;
        }

        let resp = self
            .http
            .put(format!("{}/api/streams", self.go2rtc_base))
            .query(&[("name", stream_name), ("src", &source_url)])
            .send()
            .await
            .map_err(|e| format!("go2rtc register error: {e}"))?;

        if !resp.status().is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(format!("go2rtc rejected stream: {body}"));
        }

        Ok(source_type)
    }

    pub async fn deactivate_stream(&self, stream_name: &str) {
        let _ = self
            .http
            .delete(format!("{}/api/streams", self.go2rtc_base))
            .query(&[("name", stream_name)])
            .send()
            .await;

        let mut guard = self.tunnels.lock().unwrap();
        if let Some(mut c) = guard.remove(stream_name) {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    pub fn stop_all(&self) {
        if let Ok(mut guard) = self.async_tunnels.lock() {
            for (_, h) in guard.drain() {
                h.abort();
            }
        }
        if let Ok(mut guard) = self.tunnels.lock() {
            for (_, mut c) in guard.drain() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
        if let Ok(mut g) = self.go2rtc_proc.lock() {
            if let Some(mut c) = g.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

fn free_local_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    Ok(listener.local_addr().map_err(|e| e.to_string())?.port())
}

async fn wait_for_tcp(addr: &str, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    Err(format!("timeout waiting for tunnel on {addr}"))
}
