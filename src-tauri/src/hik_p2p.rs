use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::Client;
use serde::Serialize;
use serde_json::Value;

const DEFAULT_BASE_URL: &str = "https://api.hik-connect.com";
const FEATURE_CODE: &str = "deadbeef";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredHikDevice {
    pub name: String,
    pub serial_number: String,
    pub total_channels: u32,
}

#[derive(Debug, Clone)]
pub struct StreamTarget {
    pub host: String,
    pub port: u16,
    pub urls: Vec<String>,
    pub public_key: Option<Vec<u8>>,
    pub key_version: u32,
}

pub struct HikConnectClient {
    http: Client,
    base_url: String,
    session_id: Option<String>,
}

impl HikConnectClient {
    pub fn new() -> Result<Self, String> {
        let mut headers = HeaderMap::new();
        headers.insert("clientType", HeaderValue::from_static("55"));
        headers.insert("lang", HeaderValue::from_static("en-US"));
        headers.insert("featureCode", HeaderValue::from_static(FEATURE_CODE));

        let http = Client::builder()
            .default_headers(headers)
            .build()
            .map_err(|e| format!("http client error: {e}"))?;

        Ok(Self {
            http,
            base_url: DEFAULT_BASE_URL.to_string(),
            session_id: None,
        })
    }

    pub async fn login(&mut self, username: &str, password: &str) -> Result<(), String> {
        let pass_md5 = format!("{:x}", md5::compute(password.as_bytes()));
        for _attempt in 0..2 {
            let resp = self
                .http
                .post(format!("{}/v3/users/login/v2", self.base_url))
                .form(&[("account", username), ("password", &pass_md5)])
                .send()
                .await
                .map_err(|e| format!("Hik-Connect request failed: {e}"))?;

            let json: Value = resp
                .json()
                .await
                .map_err(|e| format!("Hik-Connect JSON error: {e}"))?;

            let code = json["meta"]["code"].as_i64().unwrap_or(0);
            if matches!(code, 1013 | 1014 | 1226) {
                return Err("Login failed: wrong username or password".to_string());
            }
            if code == 1015 {
                return Err("CAPTCHA hit: please log in via the Hik-Connect mobile app first".to_string());
            }
            if code == 1100 {
                if let Some(domain) = json["loginArea"]["apiDomain"].as_str() {
                    self.base_url = format!("https://{domain}");
                    continue;
                }
            }

            let session_id = json["loginSession"]["sessionId"]
                .as_str()
                .ok_or_else(|| {
                    let msg = json["meta"]["message"].as_str().unwrap_or("unknown error");
                    format!("Hik-Connect login failed (code {code}): {msg}")
                })?
                .to_string();

            if self.base_url == DEFAULT_BASE_URL {
                if let Some(domain) = json["loginArea"]["apiDomain"].as_str() {
                    let regional = format!("https://{domain}");
                    if regional != self.base_url {
                        self.base_url = regional;
                    }
                }
            }

            self.session_id = Some(session_id);
            return Ok(());
        }
        Err("Hik-Connect login redirect loop".to_string())
    }

    async fn get_json(&self, path: &str) -> Result<Value, String> {
        let mut req = self.http.get(format!("{}{path}", self.base_url));
        if let Some(sid) = &self.session_id {
            req = req.header("sessionId", sid);
        }
        let resp = req.send().await.map_err(|e| format!("HTTP GET {path}: {e}"))?;
        resp.json::<Value>()
            .await
            .map_err(|e| format!("JSON parse {path}: {e}"))
    }

    pub async fn discover_devices(&self) -> Result<Vec<DiscoveredHikDevice>, String> {
        let mut out = Vec::new();
        let mut offset = 0u32;
        let limit = 50u32;

        loop {
            let path = format!(
                "/v3/userdevices/v1/devices/pagelist?groupId=-1&limit={limit}&offset={offset}&filter=TIME_PLAN,CONNECTION,SWITCH,STATUS,STATUS_EXT,WIFI,NODISTURB,P2P,KMS,HIDDNS"
            );
            let json = self.get_json(&path).await?;
            let empty = vec![];
            let list = json["deviceInfos"].as_array().unwrap_or(&empty);

            for dev in list {
                let serial = dev["deviceSerial"].as_str().unwrap_or("").to_string();
                let name = dev["name"].as_str().unwrap_or(&serial).to_string();
                let mut channels = 1u32;
                if !serial.is_empty() {
                    if let Ok(cam_json) = self
                        .get_json(&format!("/v3/userdevices/v1/cameras/info?deviceSerial={serial}"))
                        .await
                    {
                        if let Some(arr) = cam_json["cameraInfos"].as_array() {
                            if !arr.is_empty() {
                                channels = arr.len() as u32;
                            }
                        }
                    }
                }
                out.push(DiscoveredHikDevice {
                    name,
                    serial_number: serial,
                    total_channels: channels,
                });
            }

            offset += limit;
            if !json["page"]["hasNext"].as_bool().unwrap_or(false) {
                break;
            }
        }

        Ok(out)
    }

    pub async fn get_stream_target(
        &self,
        serial: &str,
        channel: u32,
        main_stream: bool,
    ) -> Result<StreamTarget, String> {
        let mut vtm: Option<Value> = None;
        let mut pub_key_obj: Value = Value::Null;
        let mut offset = 0u32;
        let limit = 50u32;

        while vtm.is_none() && pub_key_obj.is_null() {
            let json = self
                .get_json(&format!(
                    "/v3/userdevices/v1/devices/pagelist?groupId=-1&limit={limit}&offset={offset}&filter=VTM,TTS"
                ))
                .await?;
            if let Some(v) = json["VTM"].get(serial) {
                if !v.is_null() {
                    vtm = Some(v.clone());
                }
            }
            let tts = json.get("TTS").or_else(|| json.get("ttsInfos"));
            if let Some(pk) = tts.and_then(|t| t.get(serial)).and_then(|d| d.get("publicKey")) {
                if !pk.is_null() {
                    pub_key_obj = pk.clone();
                }
            }
            offset += limit;
            if !json["page"]["hasNext"].as_bool().unwrap_or(false) {
                break;
            }
        }

        if vtm.is_none() {
            let json = self
                .get_json(&format!("/v3/streaming/vtm/{serial}/{channel}"))
                .await?;
            if !json["streamServerConfig"].is_null() {
                vtm = Some(json["streamServerConfig"].clone());
            }
        }

        let vtm = vtm.ok_or_else(|| format!("Device {serial} has no cloud stream server"))?;
        let host = vtm["domain"]
            .as_str()
            .ok_or_else(|| "missing VTM domain".to_string())?
            .to_string();
        let port = vtm["port"]
            .as_u64()
            .or_else(|| vtm["port"].as_str().and_then(|s| s.parse().ok()))
            .ok_or_else(|| "missing VTM port".to_string())? as u16;

        let cam_json = self
            .get_json(&format!("/v3/userdevices/v1/cameras/info?deviceSerial={serial}"))
            .await?;
        let biz = cam_json["cameraInfos"]
            .as_array()
            .and_then(|arr| {
                arr.iter()
                    .find(|c| c["channelNo"].as_u64() == Some(channel as u64))
                    .and_then(|c| c["streamBizUrl"].as_str())
            })
            .unwrap_or("")
            .to_string();

        let sid = self.session_id.as_deref().unwrap_or("");
        let tok_resp = self
            .http
            .post(format!("{}/api/user/token/get", self.base_url))
            .header("sessionId", sid)
            .form(&[("sessionId", sid), ("featureCode", FEATURE_CODE), ("count", "2")])
            .send()
            .await
            .map_err(|e| format!("token request failed: {e}"))?;
        let tok_json: Value = tok_resp
            .json()
            .await
            .map_err(|e| format!("token JSON error: {e}"))?;
        let tokens: Vec<String> = tok_json["tokenArray"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();
        if tokens.is_empty() {
            return Err("unable to obtain Hik-Connect stream tokens".to_string());
        }

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let stream_num = if main_stream { 1 } else { 2 };
        let biz_part = if biz.is_empty() {
            String::new()
        } else {
            format!("&{biz}")
        };
        let urls = tokens
            .into_iter()
            .map(|tok| {
                format!(
                    "ysproto://{host}:{port}/live?dev={serial}&chn={channel}&stream={stream_num}&cln=55&isp=0&auth=1&ssn={tok}{biz_part}&vip=0&timestamp={ts}"
                )
            })
            .collect();

        let public_key = pub_key_obj["key"]
            .as_str()
            .and_then(|s| B64.decode(s).ok());
        let key_version = pub_key_obj["version"].as_u64().unwrap_or(1) as u32;

        Ok(StreamTarget {
            host,
            port,
            urls,
            public_key,
            key_version,
        })
    }
}

pub async fn sync_devices(username: &str, password: &str) -> Result<Vec<DiscoveredHikDevice>, String> {
    let mut client = HikConnectClient::new()?;
    client.login(username, password).await?;
    client.discover_devices().await
}
