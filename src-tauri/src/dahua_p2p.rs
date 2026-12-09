use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use chrono::Utc;
use rand::Rng;
use sha1::{Digest, Sha1};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::task::JoinHandle;

const EASY4IP_SERVER: &str = "www.easy4ipcloud.com:8800";
const EASY4IP_USER: &str = "cba1b29e32cb17aa46b8ff9e73c7f40b";
const EASY4IP_KEY: &str = "996103384cdf19179e19243e959bbf8b";
const MAX_DATA: usize = 1280;

#[derive(Debug, Clone)]
struct DhResponse {
    code: u16,
    status: String,
    headers: HashMap<String, String>,
    body: HashMap<String, String>,
}

fn wsse_header() -> String {
    let nonce: u32 = rand::thread_rng().gen_range(0..0x7fff_ffff);
    let created = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut hasher = Sha1::new();
    hasher.update(format!("{nonce}{created}DHP2P:{EASY4IP_USER}:{EASY4IP_KEY}").as_bytes());
    let digest = B64.encode(hasher.finalize());
    format!(
        "Authorization: WSSE profile=\"UsernameToken\"\r\n\
         X-WSSE: UsernameToken Username=\"{EASY4IP_USER}\", PasswordDigest=\"{digest}\", Nonce=\"{nonce}\", Created=\"{created}\"\r\n"
    )
}

fn build_dh_request(path: &str, cseq: u32, body: Option<&str>) -> Vec<u8> {
    let method = if body.is_some() { "DHPOST" } else { "DHGET" };
    let b = body.unwrap_or("");
    format!("{method} {path} HTTP/1.1\r\nCSeq: {cseq}\r\n{}\r\n{b}", wsse_header()).into_bytes()
}

fn parse_xml_flat(xml: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut stack: Vec<String> = Vec::new();
    let bytes = xml.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(end) = xml[i..].find('>') {
                let tag = xml[i + 1..i + end].trim();
                if let Some(rest) = tag.strip_prefix('/') {
                    let _ = rest;
                    stack.pop();
                } else if !tag.starts_with('?') && !tag.ends_with('/') {
                    let name = tag.split_whitespace().next().unwrap_or(tag).to_string();
                    stack.push(name);
                }
                i += end + 1;
                continue;
            }
        }
        let next = xml[i..].find('<').map(|p| i + p).unwrap_or(bytes.len());
        let text = xml[i..next].trim();
        if !text.is_empty() && !stack.is_empty() {
            out.insert(stack.join("/"), text.to_string());
        }
        i = next;
    }
    out
}

fn parse_dh_response(raw: &str) -> Option<DhResponse> {
    let (head, body_text) = match raw.find("\r\n\r\n") {
        Some(pos) => (&raw[..pos], &raw[pos + 4..]),
        None => (raw, ""),
    };
    let mut lines = head.split("\r\n");
    let status_line = lines.next()?;
    let mut parts = status_line.splitn(3, ' ');
    let _proto = parts.next()?;
    let code: u16 = parts.next()?.parse().ok()?;
    let status = parts.next().unwrap_or("").to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    Some(DhResponse {
        code,
        status,
        headers,
        body: parse_xml_flat(body_text),
    })
}

async fn resolve_v4(addr: &str) -> Result<SocketAddr, String> {
    let addrs = tokio::net::lookup_host(addr)
        .await
        .map_err(|e| format!("DNS error for {addr}: {e}"))?;
    addrs
        .into_iter()
        .find(|a| a.is_ipv4())
        .ok_or_else(|| format!("no IPv4 address for {addr}"))
}

async fn dh_call(
    sock: &UdpSocket,
    peer: SocketAddr,
    cseq: &mut u32,
    path: &str,
    body: Option<&str>,
    tries: usize,
    timeout: Duration,
) -> Result<DhResponse, String> {
    for _ in 0..tries {
        *cseq += 1;
        let my_cseq = *cseq;
        let pkt = build_dh_request(path, my_cseq, body);
        let _ = sock.send_to(&pkt, peer).await;

        let deadline = Instant::now() + timeout;
        let mut buf = [0u8; 4096];
        while Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(rem, sock.recv_from(&mut buf)).await {
                Ok(Ok((n, from))) if from == peer && n > 9 && &buf[..5] == b"HTTP/" => {
                    if let Ok(text) = std::str::from_utf8(&buf[..n]) {
                        if let Some(res) = parse_dh_response(text) {
                            let cseq_ok = res
                                .headers
                                .get("CSeq")
                                .and_then(|s| s.parse::<u32>().ok())
                                .map(|c| c == my_cseq)
                                .unwrap_or(true);
                            if cseq_ok && res.code != 100 {
                                return Ok(res);
                            }
                        }
                    }
                }
                Ok(Ok(_)) => continue,
                _ => break,
            }
        }
    }
    Err(format!("timeout calling {path} on {peer}"))
}

async fn dh_read_from(
    sock: &UdpSocket,
    peer: SocketAddr,
    expected_cseq: Option<u32>,
    timeout: Duration,
) -> Result<DhResponse, String> {
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 4096];
    while Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(rem, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, from))) if from == peer && n > 9 && &buf[..5] == b"HTTP/" => {
                if let Ok(text) = std::str::from_utf8(&buf[..n]) {
                    if let Some(res) = parse_dh_response(text) {
                        if res.code == 100 {
                            continue;
                        }
                        if let Some(want) = expected_cseq {
                            let got = res.headers.get("CSeq").and_then(|s| s.parse::<u32>().ok());
                            if got != Some(want) {
                                continue;
                            }
                        }
                        return Ok(res);
                    }
                }
            }
            Ok(Ok(_)) => continue,
            _ => break,
        }
    }
    Err(format!("timeout waiting response from {peer}"))
}

// --------------------------------------------------------------------------- PTCP

#[inline]
fn seq_after(a: u32, b: u32) -> bool {
    let d = a.wrapping_sub(b);
    d != 0 && d < 0x8000_0000
}

fn encode_ptcp(sent: u32, recv: u32, pid: u32, lmid: u32, rmid: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(24 + body.len());
    out.extend_from_slice(b"PTCP");
    out.extend_from_slice(&sent.to_be_bytes());
    out.extend_from_slice(&recv.to_be_bytes());
    out.extend_from_slice(&pid.to_be_bytes());
    out.extend_from_slice(&lmid.to_be_bytes());
    out.extend_from_slice(&rmid.to_be_bytes());
    out.extend_from_slice(body);
    out
}

fn type_header(ty: u8, len: usize, realm: u32) -> [u8; 12] {
    let mut b = [0u8; 12];
    let first = ((ty as u32) << 24) | ((len as u32) & 0x00ff_ffff);
    b[0..4].copy_from_slice(&first.to_be_bytes());
    b[4..8].copy_from_slice(&realm.to_be_bytes());
    b
}

fn body_sync() -> Vec<u8> {
    vec![0x00, 0x03, 0x01, 0x00]
}

fn body_heartbeat() -> Vec<u8> {
    type_header(0x13, 0, 0).to_vec()
}

fn body_bind(realm: u32, port: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(20);
    b.extend_from_slice(&type_header(0x11, 0, realm));
    b.extend_from_slice(&port.to_be_bytes());
    b.extend_from_slice(&0x7f00_0001u32.to_be_bytes());
    b
}

fn body_status(realm: u32, status: &[u8; 4]) -> Vec<u8> {
    let mut b = Vec::with_capacity(16);
    b.extend_from_slice(&type_header(0x12, 4, realm));
    b.extend_from_slice(status);
    b
}

fn body_data(realm: u32, data: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(12 + data.len());
    b.extend_from_slice(&type_header(0x10, data.len(), realm));
    b.extend_from_slice(data);
    b
}

struct Outstanding {
    offset: u32,
    pid: u32,
    body: Vec<u8>,
    last_sent: Instant,
    tries: u32,
}

struct PtcpState {
    snd_next: u32,
    snd_una: u32,
    count: u32,
    lmid: u32,
    rcv_next: u32,
    last_peer_lmid: u32,
    outstanding: VecDeque<Outstanding>,
    early: BTreeMap<u32, Vec<u8>>,
    last_heard: Instant,
    last_heartbeat: Instant,
    need_ack: bool,
}

impl PtcpState {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            snd_next: 0,
            snd_una: 0,
            count: 0,
            lmid: rand::thread_rng().gen_range(1..0x7fff_ffff),
            rcv_next: 0,
            last_peer_lmid: 0,
            outstanding: VecDeque::new(),
            early: BTreeMap::new(),
            last_heard: now,
            last_heartbeat: now,
            need_ack: false,
        }
    }

    fn next_pid(&mut self, is_sync: bool) -> u32 {
        if is_sync {
            0x0002_ffff
        } else {
            let p = 0xffffu32.wrapping_sub(self.count & 0xffff);
            self.count = self.count.wrapping_add(1);
            p
        }
    }

    fn queue_body(&mut self, body: Vec<u8>) -> Vec<u8> {
        let is_sync = body.len() == 4 && body[0] == 0x00;
        let pid = self.next_pid(is_sync);
        let offset = self.snd_next;
        self.snd_next = self.snd_next.wrapping_add(body.len() as u32);
        let pkt = encode_ptcp(offset, self.rcv_next, pid, self.lmid, self.last_peer_lmid, &body);
        self.lmid = self.lmid.wrapping_add(1);
        self.need_ack = false;
        self.outstanding.push_back(Outstanding {
            offset,
            pid,
            body,
            last_sent: Instant::now(),
            tries: 0,
        });
        pkt
    }

    fn make_ack(&mut self) -> Vec<u8> {
        let pid = 0xffffu32.wrapping_sub(self.count & 0xffff);
        let pkt = encode_ptcp(self.snd_next, self.rcv_next, pid, self.lmid, self.last_peer_lmid, &[]);
        self.lmid = self.lmid.wrapping_add(1);
        self.need_ack = false;
        pkt
    }

    fn on_peer_ack(&mut self, ack: u32) {
        if !seq_after(ack, self.snd_una) || seq_after(ack, self.snd_next) {
            return;
        }
        self.snd_una = ack;
        while let Some(front) = self.outstanding.front() {
            let end = front.offset.wrapping_add(front.body.len() as u32);
            if seq_after(end, ack) {
                break;
            }
            self.outstanding.pop_front();
        }
    }
}

async fn relay_handshake(serial: &str) -> Result<(Arc<UdpSocket>, SocketAddr), String> {
    let main_addr = resolve_v4(EASY4IP_SERVER).await?;
    let sock = Arc::new(UdpSocket::bind("0.0.0.0:0").await.map_err(|e| e.to_string())?);
    let local_port = sock.local_addr().map_err(|e| e.to_string())?.port();
    let mut cseq = 0u32;

    let _ = dh_call(&sock, main_addr, &mut cseq, "/probe/p2psrv", None, 3, Duration::from_secs(2)).await?;
    let online = dh_call(
        &sock,
        main_addr,
        &mut cseq,
        &format!("/online/p2psrv/{serial}"),
        None,
        3,
        Duration::from_secs(2),
    )
    .await?;
    let us = online
        .body
        .get("body/US")
        .ok_or_else(|| format!("device {serial} is offline in Easy4ip"))?
        .clone();

    let relay_res = dh_call(&sock, main_addr, &mut cseq, "/online/relay", None, 3, Duration::from_secs(2)).await?;
    let relay_str = relay_res
        .body
        .get("body/Address")
        .ok_or_else(|| "cloud returned no relay".to_string())?
        .clone();

    let p2psrv = resolve_v4(&us).await?;
    let _ = dh_call(&sock, p2psrv, &mut cseq, &format!("/probe/device/{serial}"), None, 3, Duration::from_secs(2)).await?;

    let cid: [u8; 8] = rand::thread_rng().gen();
    let identify = cid.iter().map(|b| format!("{b:x}")).collect::<Vec<_>>().join(" ");
    cseq += 1;
    let ch_cseq = cseq;
    let ch_req = build_dh_request(
        &format!("/device/{serial}/p2p-channel"),
        ch_cseq,
        Some(&format!(
            "<body><Identify>{identify}</Identify><IpEncrpt>true</IpEncrpt><LocalAddr>127.0.0.1:{local_port}</LocalAddr><version>5.0.0</version></body>"
        )),
    );
    let _ = sock.send_to(&ch_req, main_addr).await;

    let relay = resolve_v4(&relay_str).await?;
    let agent_res = dh_call(&sock, relay, &mut cseq, "/relay/agent", None, 3, Duration::from_secs(2)).await?;
    let token = agent_res
        .body
        .get("body/Token")
        .ok_or_else(|| "relay returned no token".to_string())?
        .clone();
    let agent_str = agent_res
        .body
        .get("body/Agent")
        .ok_or_else(|| "relay returned no agent".to_string())?
        .clone();
    let agent = resolve_v4(&agent_str).await?;

    let _ = dh_call(
        &sock,
        agent,
        &mut cseq,
        &format!("/relay/start/{token}"),
        Some("<body><Client>:0</Client></body>"),
        3,
        Duration::from_secs(2),
    )
    .await?;

    let ch_res = dh_read_from(&sock, main_addr, Some(ch_cseq), Duration::from_secs(8)).await?;
    if ch_res.code == 403 {
        return Err("device requires channel authentication".to_string());
    }
    if ch_res.code >= 300 {
        return Err(format!("p2p-channel failed: {} {}", ch_res.code, ch_res.status));
    }

    cseq += 1;
    let rc_req = build_dh_request(
        &format!("/device/{serial}/relay-channel"),
        cseq,
        Some(&format!("<body><agentAddr>{agent_str}</agentAddr></body>")),
    );
    let _ = sock.send_to(&rc_req, main_addr).await;

    dh_read_from(&sock, agent, None, Duration::from_secs(3))
        .await
        .map_err(|_| "device busy (did not join relay)".to_string())?;

    Ok((sock, agent))
}

pub async fn start_dahua_tunnel(serial: String, listen_port: u16) -> Result<JoinHandle<()>, String> {
    let listener = TcpListener::bind(format!("127.0.0.1:{listen_port}"))
        .await
        .map_err(|e| format!("bind 127.0.0.1:{listen_port}: {e}"))?;

    // Perform handshake with retry if device is busy (up to ~20s)
    let (sock, agent) = {
        let mut last_err = String::new();
        let mut connected = None;
        for _ in 0..5 {
            match relay_handshake(&serial).await {
                Ok(res) => {
                    connected = Some(res);
                    break;
                }
                Err(e) => {
                    let is_busy = e.contains("busy");
                    last_err = e;
                    if !is_busy {
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(4)).await;
                }
            }
        }
        connected.ok_or(last_err)?
    };

    let ptcp = Arc::new(Mutex::new(PtcpState::new()));
    let (sync_tx, mut sync_rx) = mpsc::channel::<()>(4);
    let realms: Arc<Mutex<HashMap<u32, mpsc::Sender<Vec<u8>>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let pending_binds: Arc<Mutex<HashMap<u32, oneshot::Sender<bool>>>> =
        Arc::new(Mutex::new(HashMap::new()));

    // Send PTCP SYNC
    {
        let pkt = ptcp.lock().await.queue_body(body_sync());
        let _ = sock.send_to(&pkt, agent).await;
    }

    let sock_rx = sock.clone();
    let ptcp_rx = ptcp.clone();
    let realms_rx = realms.clone();
    let binds_rx = pending_binds.clone();

    // UDP receiver + PTCP reassembly
    let rx_task = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            let Ok((n, from)) = sock_rx.recv_from(&mut buf).await else {
                break;
            };
            if from != agent || n < 24 || &buf[..4] != b"PTCP" {
                continue;
            }
            let sent = u32::from_be_bytes(buf[4..8].try_into().unwrap());
            let recv = u32::from_be_bytes(buf[8..12].try_into().unwrap());
            let lmid = u32::from_be_bytes(buf[16..20].try_into().unwrap());
            let body = &buf[24..n];

            let mut bodies_to_process: Vec<Vec<u8>> = Vec::new();
            let mut ack_pkt: Option<Vec<u8>> = None;
            {
                let mut st = ptcp_rx.lock().await;
                st.last_heard = Instant::now();
                st.last_peer_lmid = lmid;
                st.on_peer_ack(recv);
                if !body.is_empty() {
                    if sent == st.rcv_next {
                        st.rcv_next = st.rcv_next.wrapping_add(body.len() as u32);
                        bodies_to_process.push(body.to_vec());
                        loop {
                            let next_key = st.rcv_next;
                            let Some(next_b) = st.early.remove(&next_key) else {
                                break;
                            };
                            st.rcv_next = st.rcv_next.wrapping_add(next_b.len() as u32);
                            bodies_to_process.push(next_b);
                        }
                        st.need_ack = true;
                        if !st.early.is_empty() {
                            ack_pkt = Some(st.make_ack());
                        }
                    } else if seq_after(sent, st.rcv_next) {
                        if st.early.len() < 4096 {
                            st.early.entry(sent).or_insert_with(|| body.to_vec());
                        }
                        ack_pkt = Some(st.make_ack());
                    } else {
                        let end = sent.wrapping_add(body.len() as u32);
                        if seq_after(end, st.rcv_next) {
                            let overlap = st.rcv_next.wrapping_sub(sent) as usize;
                            st.rcv_next = st.rcv_next.wrapping_add((body.len() - overlap) as u32);
                        }
                        ack_pkt = Some(st.make_ack());
                    }
                }
            }
            if let Some(ack) = ack_pkt {
                let _ = sock_rx.send_to(&ack, agent).await;
            }

            for b in bodies_to_process {
                if b.is_empty() {
                    continue;
                }
                match b[0] {
                    0x00 => {
                        let _ = sync_tx.try_send(());
                    }
                    0x10 if b.len() >= 12 => {
                        let len = (u32::from_be_bytes(b[0..4].try_into().unwrap()) & 0x00ff_ffff) as usize;
                        let realm = u32::from_be_bytes(b[4..8].try_into().unwrap());
                        let end = (12 + len).min(b.len());
                        if let Some(tx) = realms_rx.lock().await.get(&realm).cloned() {
                            let _ = tx.send(b[12..end].to_vec()).await;
                        }
                    }
                    0x12 if b.len() >= 12 => {
                        let realm = u32::from_be_bytes(b[4..8].try_into().unwrap());
                        let status = &b[12..];
                        if status == b"CONN" {
                            if let Some(tx) = binds_rx.lock().await.remove(&realm) {
                                let _ = tx.send(true);
                            }
                        } else if status == b"DISC" {
                            if let Some(tx) = binds_rx.lock().await.remove(&realm) {
                                let _ = tx.send(false);
                            }
                            realms_rx.lock().await.remove(&realm);
                        }
                    }
                    _ => {}
                }
            }
        }
    });

    // Wait for PTCP SYNC reply
    if tokio::time::timeout(Duration::from_secs(8), sync_rx.recv())
        .await
        .is_err()
    {
        rx_task.abort();
        return Err("device did not answer PTCP SYNC through relay".to_string());
    }

    let sock_tick = sock.clone();
    let ptcp_tick = ptcp.clone();
    let tick_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(50));
        loop {
            interval.tick().await;
            let mut pkts = Vec::new();
            {
                let mut st = ptcp_tick.lock().await;
                let now = Instant::now();
                if now.duration_since(st.last_heard) > Duration::from_secs(60) {
                    break;
                }
                let rcv = st.rcv_next;
                let peer_lmid = st.last_peer_lmid;
                let mut lmid = st.lmid;
                for o in st.outstanding.iter_mut() {
                    let rto = Duration::from_millis(500 * (1u64 << o.tries.min(6)));
                    if now.duration_since(o.last_sent) < rto {
                        break;
                    }
                    if o.tries >= 8 {
                        return;
                    }
                    o.tries += 1;
                    o.last_sent = now;
                    pkts.push(encode_ptcp(o.offset, rcv, o.pid, lmid, peer_lmid, &o.body));
                    lmid = lmid.wrapping_add(1);
                }
                st.lmid = lmid;
                if !pkts.is_empty() {
                    st.need_ack = false;
                } else if st.need_ack {
                    pkts.push(st.make_ack());
                }
                if now.duration_since(st.last_heartbeat) >= Duration::from_secs(5) {
                    st.last_heartbeat = now;
                    pkts.push(st.queue_body(body_heartbeat()));
                }
            }
            for p in pkts {
                let _ = sock_tick.send_to(&p, agent).await;
            }
        }
    });

    // Main TCP accept loop
    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let realm_id: u32 = rand::thread_rng().gen_range(1..0x7fff_ffff);
            let (tx, mut rx) = mpsc::channel::<Vec<u8>>(256);
            let (bind_tx, bind_rx) = oneshot::channel::<bool>();

            realms.lock().await.insert(realm_id, tx);
            pending_binds.lock().await.insert(realm_id, bind_tx);

            let pkt = ptcp.lock().await.queue_body(body_bind(realm_id, 554));
            let _ = sock.send_to(&pkt, agent).await;

            let bound = matches!(
                tokio::time::timeout(Duration::from_secs(8), bind_rx).await,
                Ok(Ok(true))
            );
            if !bound {
                realms.lock().await.remove(&realm_id);
                pending_binds.lock().await.remove(&realm_id);
                continue;
            }

            let (mut tcp_r, mut tcp_w) = stream.into_split();
            let sock_w = sock.clone();
            let ptcp_w = ptcp.clone();

            let up = tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                loop {
                    match tcp_r.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            for chunk in buf[..n].chunks(MAX_DATA) {
                                let pkt = ptcp_w.lock().await.queue_body(body_data(realm_id, chunk));
                                let _ = sock_w.send_to(&pkt, agent).await;
                            }
                        }
                    }
                }
                let disc = ptcp_w.lock().await.queue_body(body_status(realm_id, b"DISC"));
                let _ = sock_w.send_to(&disc, agent).await;
            });

            let down = tokio::spawn(async move {
                while let Some(data) = rx.recv().await {
                    if tcp_w.write_all(&data).await.is_err() {
                        break;
                    }
                }
            });

            let _ = tokio::join!(up, down);
            realms.lock().await.remove(&realm_id);
        }
        rx_task.abort();
        tick_task.abort();
    });

    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[ignore = "requires explicitly configured test camera hardware"]
    #[tokio::test]
    async fn test_dahua_rust_tunnel() {
        let serial = std::env::var("LUMATA_TEST_DAHUA_SERIAL").expect("LUMATA_TEST_DAHUA_SERIAL must be set for this manual integration test");

        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let handle = start_dahua_tunnel(serial, port)
            .await
            .expect("tunnel should open");
        let mut stream = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
            .await
            .expect("tcp connect");
        stream
            .write_all(b"OPTIONS rtsp://127.0.0.1/cam/realmonitor?channel=1&subtype=1 RTSP/1.0\r\nCSeq: 1\r\n\r\n")
            .await
            .unwrap();
        let mut buf = [0u8; 1024];
        let n = tokio::time::timeout(Duration::from_secs(6), stream.read(&mut buf))
            .await
            .expect("rtsp reply timeout")
            .expect("rtsp read");
        let reply = String::from_utf8_lossy(&buf[..n]);
        println!("RTSP reply:\n{reply}");
        assert!(reply.starts_with("RTSP/1.0 "));
        handle.abort();
    }
}
