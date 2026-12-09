use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit, KeyIvInit, StreamCipher};
use aes::Aes128;
use aes::Aes256;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use chacha20::ChaCha20;
use hmac::{Hmac, Mac};
use p256::pkcs8::{DecodePublicKey, EncodePublicKey};
use p256::{PublicKey, SecretKey};
use rand::RngCore;
use sha2::Sha256;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use crate::hik_p2p::{HikConnectClient, StreamTarget};

type HmacSha256 = Hmac<Sha256>;

const CLIENT_VERSION: &str = "v3.10.1.20260710";
const MSG_KEEPALIVE_REQ: u16 = 0x132;
const MSG_STREAM_INFO_REQ: u16 = 0x13B;
const RESULT_REDIRECT: u64 = 5302;

const CHANNEL_MSG: u8 = 0x00;
const CHANNEL_MEDIA: u8 = 0x01;
const CHANNEL_ECDH_MSG: u8 = 0x0A;
const CHANNEL_ECDH_MEDIA: u8 = 0x0B;
const CHANNEL_ECDH_RTP: u8 = 0x0C;

const START_CODE: &[u8] = &[0x00, 0x00, 0x00, 0x01];

// --------------------------------------------------------------------------- Protobuf helpers

fn varint(mut n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let b = (n & 0x7F) as u8;
        n >>= 7;
        out.push(if n > 0 { b | 0x80 } else { b });
        if n == 0 {
            return out;
        }
    }
}

fn pb_str(field: u64, val: &[u8]) -> Vec<u8> {
    let mut out = varint((field << 3) | 2);
    out.extend_from_slice(&varint(val.len() as u64));
    out.extend_from_slice(val);
    out
}

fn pb_int(field: u64, val: u64) -> Vec<u8> {
    let mut out = varint(field << 3);
    out.extend_from_slice(&varint(val));
    out
}

#[derive(Clone)]
enum PbVal {
    Int(u64),
    Bytes(Vec<u8>),
}

fn read_varint(data: &[u8], i: &mut usize) -> Result<u64, String> {
    let mut val = 0u64;
    let mut shift = 0u32;
    loop {
        if *i >= data.len() {
            return Err("truncated varint".to_string());
        }
        let b = data[*i];
        *i += 1;
        val |= ((b & 0x7F) as u64) << shift;
        shift += 7;
        if b & 0x80 == 0 {
            return Ok(val);
        }
    }
}

fn pb_decode(data: &[u8]) -> Result<HashMap<u64, Vec<PbVal>>, String> {
    let mut i = 0usize;
    let mut map: HashMap<u64, Vec<PbVal>> = HashMap::new();
    while i < data.len() {
        let key = read_varint(data, &mut i)?;
        let field = key >> 3;
        let wire = key & 7;
        let val = match wire {
            0 => PbVal::Int(read_varint(data, &mut i)?),
            2 => {
                let len = read_varint(data, &mut i)? as usize;
                if i + len > data.len() {
                    return Err("truncated pb bytes".to_string());
                }
                let s = data[i..i + len].to_vec();
                i += len;
                PbVal::Bytes(s)
            }
            _ => return Err(format!("unsupported pb wire {wire}")),
        };
        map.entry(field).or_default().push(val);
    }
    Ok(map)
}

fn pb_get_bytes(map: &HashMap<u64, Vec<PbVal>>, field: u64) -> Vec<u8> {
    match map.get(&field).and_then(|v| v.first()) {
        Some(PbVal::Bytes(b)) => b.clone(),
        _ => Vec::new(),
    }
}

fn pb_get_int(map: &HashMap<u64, Vec<PbVal>>, field: u64) -> u64 {
    match map.get(&field).and_then(|v| v.first()) {
        Some(PbVal::Int(n)) => *n,
        _ => 0,
    }
}

fn stream_info_req(url: &str, vtm_stream_key: &[u8]) -> Vec<u8> {
    let mut body = pb_str(1, url.as_bytes());
    if !vtm_stream_key.is_empty() {
        body.extend_from_slice(&pb_str(2, vtm_stream_key));
    }
    body.extend_from_slice(&pb_str(3, CLIENT_VERSION.as_bytes()));
    body.extend_from_slice(&pb_int(4, 0));
    body.extend_from_slice(&pb_str(6, CLIENT_VERSION.as_bytes()));
    body
}

// --------------------------------------------------------------------------- ECDH Envelope

fn chacha_xor(key: &[u8; 32], seq: u32, data: &[u8]) -> Vec<u8> {
    let mut nonce = [0u8; 12];
    nonce[4..8].copy_from_slice(&seq.to_le_bytes());
    let mut out = data.to_vec();
    let mut cipher = ChaCha20::new(key.into(), (&nonce).into());
    cipher.apply_keystream(&mut out);
    out
}

fn compute_mac(key: &[u8; 32], head: &[u8], ciphertext: &[u8]) -> [u8; 32] {
    let c1 = crc32fast::hash(head);
    let c2 = crc32fast::hash(ciphertext);
    let s = format!("{c1}{c2}");
    let mut msg = [0u8; 8];
    let take = s.len().min(8);
    msg[..take].copy_from_slice(&s.as_bytes()[..take]);
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).expect("hmac");
    mac.update(&msg);
    mac.finalize().into_bytes().into()
}

fn aes256_ecb_encrypt(key: &[u8; 32], data: &[u8; 32]) -> [u8; 32] {
    let cipher = Aes256::new(key.into());
    let mut out = *data;
    for chunk in out.chunks_exact_mut(16) {
        cipher.encrypt_block(chunk.into());
    }
    out
}

fn aes256_ecb_decrypt(key: &[u8; 32], data: &[u8; 32]) -> [u8; 32] {
    let cipher = Aes256::new(key.into());
    let mut out = *data;
    for chunk in out.chunks_exact_mut(16) {
        cipher.decrypt_block(chunk.into());
    }
    out
}

#[derive(Clone)]
struct Envelope {
    secret: SecretKey,
    pub_der: Vec<u8>,
    master: Option<[u8; 32]>,
    key_version: u32,
    session: [u8; 32],
    seq: u32,
    handshaked: bool,
}

impl Envelope {
    fn new(secret: SecretKey, peer_pub_der: Option<&[u8]>, key_version: u32) -> Result<Self, String> {
        let pub_der = secret
            .public_key()
            .to_public_key_der()
            .map_err(|e| format!("pub der: {e}"))?
            .to_vec();
        let master = match peer_pub_der {
            Some(der) => Some(Self::exchange(&secret, der)?),
            None => None,
        };
        let mut session = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut session);
        Ok(Self {
            secret,
            pub_der,
            master,
            key_version,
            session,
            seq: 1,
            handshaked: false,
        })
    }

    fn exchange(secret: &SecretKey, peer_der: &[u8]) -> Result<[u8; 32], String> {
        let peer_pk = PublicKey::from_public_key_der(peer_der)
            .map_err(|e| format!("invalid peer ECDH key: {e}"))?;
        let shared = p256::ecdh::diffie_hellman(secret.to_nonzero_scalar(), peer_pk.as_affine());
        let mut out = [0u8; 32];
        out.copy_from_slice(shared.raw_secret_bytes().as_slice());
        Ok(out)
    }

    fn enc(&mut self, data: &[u8]) -> Result<Vec<u8>, String> {
        if !self.handshaked {
            let master = self.master.ok_or_else(|| "missing ECDH master key".to_string())?;
            let mut head = Vec::with_capacity(11 + 32 + self.pub_der.len());
            head.extend_from_slice(&[0x24, 0x01, 0x00]);
            head.extend_from_slice(&(data.len() as u16).to_be_bytes());
            head.push(1);
            head.push(self.key_version as u8);
            head.extend_from_slice(&1u32.to_be_bytes());
            head.extend_from_slice(&aes256_ecb_encrypt(&master, &self.session));
            head.extend_from_slice(&self.pub_der);

            let ct = chacha_xor(&self.session, 1, data);
            let mac = compute_mac(&master, &head, &ct);
            let mut out = head;
            out.extend_from_slice(&ct);
            out.extend_from_slice(&mac);
            return Ok(out);
        }
        self.seq += 1;
        let mut head = Vec::with_capacity(11);
        head.extend_from_slice(&[0x24, 0x02, 0x00]);
        head.extend_from_slice(&(data.len() as u16).to_be_bytes());
        head.extend_from_slice(&0u16.to_be_bytes());
        head.extend_from_slice(&self.seq.to_be_bytes());
        let ct = chacha_xor(&self.session, self.seq, data);
        let mac = compute_mac(&self.session, &head, &ct);
        let mut out = head;
        out.extend_from_slice(&ct);
        out.extend_from_slice(&mac);
        Ok(out)
    }

    fn dec(&mut self, pkg: &[u8]) -> Result<Vec<u8>, String> {
        if pkg.len() < 11 {
            return Err("truncated ECDH package".to_string());
        }
        let kind = pkg[1];
        let ext = pkg[2] as usize;
        if ext + 11 > pkg.len() {
            return Err("truncated ECDH header".to_string());
        }
        let length = u16::from_be_bytes([pkg[ext + 3], pkg[ext + 4]]) as usize;
        let seq = u32::from_be_bytes(pkg[ext + 7..ext + 11].try_into().unwrap());

        let (head, mac_key, session) = match kind {
            1 => {
                let head = ext + 134;
                if pkg.len() < head + length + 32 {
                    return Err("truncated ECDH type-1".to_string());
                }
                let mk = Self::exchange(&self.secret, &pkg[ext + 43..head])?;
                let enc_sess: [u8; 32] = pkg[ext + 11..ext + 43].try_into().unwrap();
                let sess = aes256_ecb_decrypt(&mk, &enc_sess);
                (head, mk, sess)
            }
            2 => {
                let head = ext + 11;
                if pkg.len() < head + length + 32 {
                    return Err("truncated ECDH type-2".to_string());
                }
                (head, self.session, self.session)
            }
            _ => return Err(format!("unknown ECDH kind {kind}")),
        };

        let ct = &pkg[head..head + length];
        let mac = &pkg[head + length..head + length + 32];
        if compute_mac(&mac_key, &pkg[..head], ct) != mac {
            return Err("ECDH MAC mismatch".to_string());
        }
        self.session = session;
        self.handshaked = true;
        Ok(chacha_xor(&session, seq, ct))
    }
}

// --------------------------------------------------------------------------- ysproto framing

fn frame_packet(body: &[u8], channel: u8, code: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len());
    out.push(0x24);
    out.push(channel);
    out.extend_from_slice(&(body.len() as u16).to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&code.to_be_bytes());
    out.extend_from_slice(body);
    out
}

async fn recv_frame(stream: &mut TcpStream) -> Result<(u8, u16, Vec<u8>), String> {
    let mut head = [0u8; 8];
    stream
        .read_exact(&mut head)
        .await
        .map_err(|e| format!("ysproto read header: {e}"))?;
    if head[0] != 0x24 {
        return Err(format!("unexpected ysproto magic {:02x}", head[0]));
    }
    let ch = head[1];
    let len = u16::from_be_bytes([head[2], head[3]]) as usize;
    let code = u16::from_be_bytes([head[6], head[7]]);
    let mut body = vec![0u8; len];
    stream
        .read_exact(&mut body)
        .await
        .map_err(|e| format!("ysproto read body: {e}"))?;
    Ok((ch, code, body))
}

fn parse_ysproto_host(url: &str) -> Result<String, String> {
    let rest = url.strip_prefix("ysproto://").unwrap_or(url);
    let host_port = rest.split('/').next().unwrap_or("");
    if host_port.is_empty() {
        return Err(format!("bad ysproto url: {url}"));
    }
    Ok(host_port.to_string())
}

// --------------------------------------------------------------------------- Video Decryption

fn encrypt_type_from_desc(desc: &[u8]) -> u8 {
    if desc.len() < 8 || desc[1] < 6 {
        return 0;
    }
    let alg = desc[4] & 0x0F;
    let key_len = desc[5] & 0x0F;
    let mut mode = desc[5] >> 4;
    if alg == 1 && key_len == 3 && (mode == 2 || mode == 3) {
        mode = 3;
    } else if mode != 1 && mode != 2 {
        return 0;
    }
    mode + if (desc[4] >> 4) == 3 { 0x10 } else { 0 }
}

fn decrypt_blocks(buf: &mut [u8], pos: usize, len: usize, enc_type: u8, key: &[u8; 32]) {
    let avail = buf.len().saturating_sub(pos);
    let count = (len.min(4096).min(avail) / 16) * 16;
    if count == 0 {
        return;
    }
    if (enc_type & 0x0F) == 3 {
        let cipher = Aes256::new(key.into());
        for blk in buf[pos..pos + count].chunks_exact_mut(16) {
            cipher.decrypt_block(blk.into());
        }
    } else {
        let k16: &[u8; 16] = key[..16].try_into().unwrap();
        let cipher = Aes128::new(k16.into());
        for blk in buf[pos..pos + count].chunks_exact_mut(16) {
            cipher.decrypt_block(blk.into());
        }
    }
}

fn nal_spans(data: &[u8]) -> Vec<(usize, usize)> {
    let mut starts = Vec::new();
    let mut i = 0usize;
    while i + 3 <= data.len() {
        if data[i..i + 3] == [0x00, 0x00, 0x01] {
            starts.push(i);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut spans = Vec::with_capacity(starts.len());
    for idx in 0..starts.len() {
        let start = starts[idx] + 3;
        let mut end = if idx + 1 < starts.len() {
            starts[idx + 1]
        } else {
            data.len()
        };
        if end > start && data[end - 1] == 0 {
            end -= 1;
        }
        spans.push((start, end));
    }
    spans
}

fn decrypt_au(au: &[u8], hevc: bool, enc_type: u8, key: &[u8; 32]) -> Vec<u8> {
    if enc_type == 0 {
        return au.to_vec();
    }
    if enc_type == 2 && !hevc {
        // Hikvision H.264 0x2 RTP-extension wrapper:
        // [copied_nal_header (1B)] + AES([original_nal_header + payload]) + [clear_tail]
        let mut out = Vec::with_capacity(au.len());
        let mut pos = 0usize;
        for (start, end) in nal_spans(au) {
            out.extend_from_slice(&au[pos..start]);
            let mut nal = au[start..end].to_vec();
            if nal.len() >= 17 {
                let orig_hdr = nal[0];
                let dec_len = nal.len() - 1;
                decrypt_blocks(&mut nal, 1, dec_len, enc_type, key);
                if nal[1] == orig_hdr {
                    out.extend_from_slice(&nal[1..]);
                } else {
                    out.extend_from_slice(&nal);
                }
            } else {
                out.extend_from_slice(&nal);
            }
            pos = end;
        }
        out.extend_from_slice(&au[pos..]);
        return out;
    }

    let mut buf = au.to_vec();
    for (mut start, end) in nal_spans(au) {
        if hevc {
            start += 2;
        }
        if start + 16 <= end {
            let len = if enc_type == 1 { 16 } else { end - start };
            decrypt_blocks(&mut buf, start, len, enc_type, key);
        }
    }
    buf
}

fn is_keyframe(au: &[u8], codec: &str) -> bool {
    for (start, end) in nal_spans(au) {
        if start < end {
            let h = au[start];
            if codec == "h265" {
                let nt = (h >> 1) & 0x3F;
                if (16..=23).contains(&nt) {
                    return true;
                }
            } else if (h & 0x1F) == 5 {
                return true;
            }
        }
    }
    false
}

// --------------------------------------------------------------------------- Minimal PS / RTP Demux

struct Demuxer {
    key: Option<[u8; 32]>,
    codec: Option<&'static str>,
    is_ps: Option<bool>,
    ssrc: Option<[u8; 4]>,
    enc_type: u8,
    rtp_ts: u32,
    au: Vec<u8>,
    ps_buf: Vec<u8>,
    ps_es: Vec<u8>,
    ps_codec: Option<&'static str>,
    ps_enc: u8,
    joiner_buf: Vec<u8>,
}

impl Demuxer {
    fn new(media_head_b64: &[u8], key: Option<[u8; 32]>) -> Self {
        let mut codec = None;
        if let Ok(head) = B64.decode(media_head_b64) {
            if head.len() >= 12 && &head[..4] == b"IMKH" {
                let vf = u16::from_le_bytes([head[10], head[11]]);
                if vf == 0x100 {
                    codec = Some("h264");
                } else if vf == 0x101 {
                    codec = Some("h265");
                }
            }
        }
        Self {
            key,
            codec,
            is_ps: None,
            ssrc: None,
            enc_type: 0,
            rtp_ts: 0,
            au: Vec::new(),
            ps_buf: Vec::new(),
            ps_es: Vec::new(),
            ps_codec: None,
            ps_enc: 0,
            joiner_buf: Vec::new(),
        }
    }

    fn feed_packet(&mut self, pkt: &[u8], chunked: bool) -> Vec<(&'static str, Vec<u8>)> {
        if self.is_ps.is_none() {
            if pkt.starts_with(b"\x00\x00\x01\xba") {
                self.is_ps = Some(true);
            } else if pkt.len() >= 12 && (pkt[0] >> 6) == 2 {
                self.is_ps = Some(false);
            } else if chunked && pkt.len() >= 4 && pkt[2] == 0x80 && (pkt[3] & 0x7F) == 96 {
                self.is_ps = Some(false);
            } else {
                return Vec::new();
            }
        }

        if self.is_ps == Some(true) {
            return self.feed_ps(pkt);
        }

        if chunked {
            self.joiner_buf.extend_from_slice(pkt);
            let mut out = Vec::new();
            while self.joiner_buf.len() >= 2 {
                let len = u16::from_be_bytes([self.joiner_buf[0], self.joiner_buf[1]]) as usize;
                if self.joiner_buf.len() < 2 + len {
                    break;
                }
                let rtp = self.joiner_buf[2..2 + len].to_vec();
                self.joiner_buf.drain(..2 + len);
                if rtp.len() >= 12 && (rtp[0] >> 6) == 2 {
                    out.extend(self.feed_rtp(&rtp));
                }
            }
            return out;
        }

        if pkt.len() >= 12 && (pkt[0] >> 6) == 2 {
            self.feed_rtp(pkt)
        } else {
            Vec::new()
        }
    }

    fn feed_rtp(&mut self, pkt: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
        let mut start = 12 + 4 * ((pkt[0] & 0x0F) as usize);
        let mut enc_type = 0u8;
        if (pkt[0] & 0x10) != 0 && pkt.len() >= start + 4 {
            let ext_words = u16::from_be_bytes([pkt[start + 2], pkt[start + 3]]) as usize;
            let ext_end = start + 4 + 4 * ext_words;
            if ext_end <= pkt.len() && pkt[start..start + 2] == [0x40, 0x00] {
                enc_type = encrypt_type_from_desc(&pkt[start + 4..ext_end]);
            }
            start = ext_end;
        }
        let pad = if (pkt[0] & 0x20) != 0 {
            *pkt.last().unwrap_or(&0) as usize
        } else {
            0
        };
        let end = pkt.len().saturating_sub(pad);
        if end <= start || (pkt[1] & 0x7F) != 96 {
            return Vec::new();
        }
        let ssrc: [u8; 4] = pkt[8..12].try_into().unwrap();
        if self.ssrc.is_none() {
            self.ssrc = Some(ssrc);
        }
        if self.ssrc != Some(ssrc) {
            return Vec::new();
        }

        let payload = &pkt[start..end];
        if payload.starts_with(b"\x00\x00\x01\xba") {
            return self.feed_ps(payload);
        }

        if self.codec.is_none() {
            if payload.len() >= 2 && (payload[0] & 0x1F) == 7 {
                self.codec = Some("h264");
            } else if payload.len() >= 2 && ((payload[0] >> 1) & 0x3F) == 32 {
                self.codec = Some("h265");
            } else {
                self.codec = Some("h264");
            }
        }
        let codec = self.codec.unwrap_or("h264");
        let ts = u32::from_be_bytes(pkt[4..8].try_into().unwrap());
        let mut out = Vec::new();
        if ts != self.rtp_ts && !self.au.is_empty() {
            let raw = std::mem::take(&mut self.au);
            let dec = match self.key {
                Some(ref k) if self.enc_type != 0 => decrypt_au(&raw, codec == "h265", self.enc_type, k),
                _ => raw,
            };
            out.push((codec, dec));
        }
        self.rtp_ts = ts;
        self.enc_type = enc_type;
        self.depay(payload, codec == "h265");
        out
    }

    fn depay(&mut self, payload: &[u8], hevc: bool) {
        let hs = if hevc { 2 } else { 1 };
        if payload.len() <= hs {
            return;
        }
        let nt = if hevc { (payload[0] >> 1) & 0x3F } else { payload[0] & 0x1F };
        if nt == if hevc { 48 } else { 24 } {
            let mut pos = hs;
            while pos + 2 <= payload.len() {
                let sz = u16::from_be_bytes([payload[pos], payload[pos + 1]]) as usize;
                if pos + 2 + sz > payload.len() {
                    break;
                }
                self.au.extend_from_slice(START_CODE);
                self.au.extend_from_slice(&payload[pos + 2..pos + 2 + sz]);
                pos += 2 + sz;
            }
        } else if nt == if hevc { 49 } else { 28 } {
            let fu = payload[hs];
            if (fu & 0x80) != 0 {
                self.au.extend_from_slice(START_CODE);
                if hevc {
                    self.au.push((payload[0] & 0x81) | ((fu & 0x3F) << 1));
                    self.au.push(payload[1]);
                } else {
                    self.au.push((payload[0] & 0xE0) | (fu & 0x1F));
                }
            }
            self.au.extend_from_slice(&payload[hs + 1..]);
        } else {
            self.au.extend_from_slice(START_CODE);
            self.au.extend_from_slice(payload);
        }
    }

    fn feed_ps(&mut self, data: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
        self.ps_buf.extend_from_slice(data);
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos + 6 <= self.ps_buf.len() {
            let Some(rel) = self.ps_buf[pos..].windows(3).position(|w| w == [0, 0, 1]) else {
                pos = self.ps_buf.len().saturating_sub(2);
                break;
            };
            let i = pos + rel;
            if i + 6 > self.ps_buf.len() {
                pos = i;
                break;
            }
            let sid = self.ps_buf[i + 3];
            if sid < 0xBA {
                pos = i + 3;
                continue;
            }
            let end = if sid == 0xBA {
                if i + 14 > self.ps_buf.len() {
                    pos = i;
                    break;
                }
                i + 14 + (self.ps_buf[i + 13] & 7) as usize
            } else {
                i + 6 + u16::from_be_bytes([self.ps_buf[i + 4], self.ps_buf[i + 5]]) as usize
            };
            if end > self.ps_buf.len() {
                pos = i;
                break;
            }
            let body = &self.ps_buf[i + 6..end];
            if sid == 0xBA {
                if !self.ps_es.is_empty() {
                    let codec = self.ps_codec.unwrap_or("h264");
                    let raw = std::mem::take(&mut self.ps_es);
                    let dec = match self.key {
                        Some(ref k) if self.ps_enc != 0 => {
                            decrypt_au(&raw, codec == "h265", self.ps_enc, k)
                        }
                        _ => raw,
                    };
                    out.push((codec, dec));
                }
            } else if sid == 0xBC {
                if let Some(dpos) = body.windows(4).position(|w| w == [0x80, 0x06, 0x00, 0x01]) {
                    self.ps_enc = encrypt_type_from_desc(&body[dpos..]);
                }
                if body.len() >= 4 {
                    let mut p = 6 + u16::from_be_bytes([body[2], body[3]]) as usize;
                    while p + 4 <= body.len().saturating_sub(4) {
                        if body[p] == 0x1B {
                            self.ps_codec = Some("h264");
                            break;
                        } else if body[p] == 0x24 {
                            self.ps_codec = Some("h265");
                            break;
                        }
                        p += 4 + u16::from_be_bytes([body[p + 2], body[p + 3]]) as usize;
                    }
                }
            } else if (0xE0..=0xEF).contains(&sid) && body.len() > 3 {
                let hdr_len = 3 + body[2] as usize;
                if hdr_len <= body.len() {
                    self.ps_es.extend_from_slice(&body[hdr_len..]);
                }
            }
            pos = end;
        }
        self.ps_buf.drain(..pos);
        out
    }
}

// --------------------------------------------------------------------------- VTM / VTDU Session

async fn negotiate_stream(
    target: &StreamTarget,
    secret: &SecretKey,
) -> Result<(TcpStream, HashMap<u64, Vec<PbVal>>, Option<Envelope>), String> {
    let mut attempts: Vec<(&str, Option<(&[u8], u32)>)> = Vec::new();
    if let (Some(pk), Some(url)) = (&target.public_key, target.urls.first()) {
        attempts.push((url.as_str(), Some((pk.as_slice(), target.key_version))));
    }
    if let Some(url) = target.urls.last() {
        attempts.push((url.as_str(), None));
    }

    let mut last_err = "no stream url".to_string();
    for (base_url, peer_key) in attempts {
        let full_url = if peer_key.is_some() {
            format!("{base_url}&ecdh=1")
        } else {
            base_url.to_string()
        };

        let mut vtm = match TcpStream::connect((target.host.as_str(), target.port)).await {
            Ok(s) => s,
            Err(e) => {
                last_err = format!("VTM connect error: {e}");
                continue;
            }
        };

        let mut env = match peer_key {
            Some((pk, kv)) => Some(Envelope::new(secret.clone(), Some(pk), kv)?),
            None => None,
        };

        let req_body = stream_info_req(&full_url, &[]);
        let frame = match env.as_mut() {
            Some(e) => frame_packet(&e.enc(&req_body)?, CHANNEL_ECDH_MSG, MSG_STREAM_INFO_REQ),
            None => frame_packet(&req_body, CHANNEL_MSG, MSG_STREAM_INFO_REQ),
        };
        if vtm.write_all(&frame).await.is_err() {
            last_err = "VTM write failed".to_string();
            continue;
        }
        let Ok((ch, _, body)) = recv_frame(&mut vtm).await else {
            last_err = "VTM recv failed".to_string();
            continue;
        };
        let dec_body = if ch == CHANNEL_ECDH_MSG {
            match env.as_mut() {
                Some(e) => e.dec(&body)?,
                None => body,
            }
        } else {
            body
        };
        let rsp = pb_decode(&dec_body)?;
        let res_code = pb_get_int(&rsp, 1);
        if res_code != 0 && res_code != RESULT_REDIRECT {
            last_err = format!("VTM refused stream: {res_code}");
            continue;
        }
        let vtdu_url_bytes = pb_get_bytes(&rsp, 7);
        let vtdu_url = String::from_utf8_lossy(&vtdu_url_bytes);
        let vtdu_addr = parse_ysproto_host(&vtdu_url)?;
        let vtm_key = pb_get_bytes(&rsp, 5);

        let mut vtdu = match TcpStream::connect(&vtdu_addr).await {
            Ok(s) => s,
            Err(e) => {
                last_err = format!("VTDU connect error: {e}");
                continue;
            }
        };
        let mut env2 = match peer_key {
            Some((pk, kv)) => Some(Envelope::new(secret.clone(), Some(pk), kv)?),
            None => None,
        };
        let req2 = stream_info_req(&full_url, &vtm_key);
        let frame2 = match env2.as_mut() {
            Some(e) => frame_packet(&e.enc(&req2)?, CHANNEL_ECDH_MSG, MSG_STREAM_INFO_REQ),
            None => frame_packet(&req2, CHANNEL_MSG, MSG_STREAM_INFO_REQ),
        };
        vtdu.write_all(&frame2).await.map_err(|e| e.to_string())?;
        let (ch2, _, body2) = recv_frame(&mut vtdu).await?;
        let dec2 = if ch2 == CHANNEL_ECDH_MSG {
            match env2.as_mut() {
                Some(e) => e.dec(&body2)?,
                None => body2,
            }
        } else {
            body2
        };
        let rsp2 = pb_decode(&dec2)?;
        if pb_get_int(&rsp2, 1) != 0 {
            last_err = format!("VTDU refused stream: {}", pb_get_int(&rsp2, 1));
            continue;
        }
        return Ok((vtdu, rsp2, env2));
    }

    Err(last_err)
}

pub async fn start_hik_stream_with_client(
    client: Arc<HikConnectClient>,
    serial: String,
    channel: u32,
    main_stream: bool,
    verification_code: String,
    port: u16,
) -> Result<JoinHandle<()>, String> {
    let listener = TcpListener::bind(format!("127.0.0.1:{port}"))
        .await
        .map_err(|e| format!("bind 127.0.0.1:{port}: {e}"))?;

    let target = client.get_stream_target(&serial, channel, main_stream).await?;

    let secret = SecretKey::random(&mut rand::thread_rng());

    let (mut vtdu, rsp, conn_env) = negotiate_stream(&target, &secret).await?;
    let ssn_req = pb_str(1, &pb_get_bytes(&rsp, 4));
    let media_head = pb_get_bytes(&rsp, 3);

    let key_32: Option<[u8; 32]> = if verification_code.is_empty() {
        None
    } else {
        let mut k = [0u8; 32];
        let b = verification_code.as_bytes();
        let take = b.len().min(16);
        k[..take].copy_from_slice(&b[..take]);
        Some(k)
    };

    let (tx, _) = broadcast::channel::<Vec<u8>>(64);
    let tx_srv = tx.clone();

    // HTTP MPEG-TS server for go2rtc
    let http_task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut rx = tx_srv.subscribe();
            tokio::spawn(async move {
                let mut req_buf = [0u8; 1024];
                let _ = sock.read(&mut req_buf).await;
                let hdr = b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nConnection: close\r\n\r\n";
                if sock.write_all(hdr).await.is_err() {
                    return;
                }
                while let Ok(chunk) = rx.recv().await {
                    if sock.write_all(&chunk).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    let handle = tokio::spawn(async move {
        let mut media_env = if conn_env.is_some() {
            Envelope::new(secret, None, 1).ok()
        } else {
            None
        };
        let mut conn_env = conn_env;
        let mut demux = Demuxer::new(&media_head, key_32);
        let mut ff_stdin: Option<tokio::process::ChildStdin> = None;
        let mut ff_child: Option<tokio::process::Child> = None;
        let mut last_ka = tokio::time::Instant::now();

        loop {
            if last_ka.elapsed() >= Duration::from_secs(3) {
                last_ka = tokio::time::Instant::now();
                let frame = match conn_env.as_mut() {
                    Some(e) => e.enc(&ssn_req).ok().map(|b| frame_packet(&b, CHANNEL_ECDH_MSG, MSG_KEEPALIVE_REQ)),
                    None => Some(frame_packet(&ssn_req, CHANNEL_MSG, MSG_KEEPALIVE_REQ)),
                };
                if let Some(f) = frame {
                    if vtdu.write_all(&f).await.is_err() {
                        break;
                    }
                }
            }

            let Ok(Ok((ch, _code, body))) =
                tokio::time::timeout(Duration::from_secs(5), recv_frame(&mut vtdu)).await
            else {
                break;
            };

            let (media_pkt, chunked) = match ch {
                CHANNEL_MEDIA => (Some(body), false),
                CHANNEL_ECDH_MEDIA => {
                    if let Some(e) = media_env.as_mut() {
                        match e.dec(&body) {
                            Ok(d) if d.len() > 1 => (Some(d), true),
                            _ => (None, false),
                        }
                    } else {
                        (None, false)
                    }
                }
                CHANNEL_ECDH_RTP => {
                    if body.len() > 12 {
                        if let Some(e) = media_env.as_mut() {
                            match e.dec(&body[12..]) {
                                Ok(d) if d.len() > 1 => {
                                    let mut full = Vec::with_capacity(12 + d.len());
                                    full.push(body[0] & 0xDF);
                                    full.extend_from_slice(&body[1..12]);
                                    full.extend_from_slice(&d);
                                    (Some(full), false)
                                }
                                _ => (None, false),
                            }
                        } else {
                            (None, false)
                        }
                    } else {
                        (None, false)
                    }
                }
                _ => (None, false),
            };

            if let Some(pkt) = media_pkt {
                for (codec, au) in demux.feed_packet(&pkt, chunked) {
                    if ff_stdin.is_none() {
                        if !is_keyframe(&au, codec) {
                            continue;
                        }
                        let in_fmt = if codec == "h265" { "hevc" } else { "h264" };
                        let Ok(mut child) = Command::new("ffmpeg")
                            .args([
                                "-loglevel", "error",
                                "-fflags", "+nobuffer",
                                "-flags", "low_delay",
                                "-probesize", "32768",
                                "-analyzeduration", "500000",
                                "-f", in_fmt,
                                "-i", "pipe:0",
                                "-c:v", "copy",
                                "-flush_packets", "1",
                                "-f", "mpegts",
                                "pipe:1",
                            ])
                            .stdin(Stdio::piped())
                            .stdout(Stdio::piped())
                            .spawn()
                        else {
                            break;
                        };
                        let stdin = child.stdin.take();
                        let mut stdout = child.stdout.take().unwrap();
                        let tx_ff = tx.clone();
                        tokio::spawn(async move {
                            let mut buf = [0u8; 16384];
                            while let Ok(n) = stdout.read(&mut buf).await {
                                if n == 0 {
                                    break;
                                }
                                let _ = tx_ff.send(buf[..n].to_vec());
                            }
                        });
                        ff_stdin = stdin;
                        ff_child = Some(child);
                    }
                    if let Some(stdin) = ff_stdin.as_mut() {
                        if stdin.write_all(&au).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }

        http_task.abort();
        if let Some(mut c) = ff_child {
            let _ = c.kill().await;
        }
    });

    Ok(handle)
}

/// Compatibility wrapper that creates a dedicated Hik-Connect session.
pub async fn start_hik_stream(
    username: String,
    password: String,
    serial: String,
    channel: u32,
    main_stream: bool,
    verification_code: String,
    port: u16,
) -> Result<JoinHandle<()>, String> {
    let mut client = HikConnectClient::new()?;
    client.login(&username, &password).await?;
    start_hik_stream_with_client(
        Arc::new(client),
        serial,
        channel,
        main_stream,
        verification_code,
        port,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[ignore = "requires explicitly configured test camera hardware"]
    #[tokio::test]
    async fn test_hik_rust_stream() {
        let serial = std::env::var("LUMATA_TEST_HIK_SERIAL").expect("LUMATA_TEST_HIK_SERIAL must be set for this manual integration test");
        let username = std::env::var("LUMATA_TEST_HIK_USERNAME").expect("LUMATA_TEST_HIK_USERNAME must be set for this manual integration test");
        let password = std::env::var("LUMATA_TEST_HIK_PASSWORD").expect("LUMATA_TEST_HIK_PASSWORD must be set for this manual integration test");
        let verification_code = std::env::var("LUMATA_TEST_HIK_VERIFICATION_CODE").expect("LUMATA_TEST_HIK_VERIFICATION_CODE must be set for this manual integration test");

        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let handle = start_hik_stream(serial, username, password, 1, false, verification_code, port,
        )
        .await
        .expect("hik stream should start");

        let mut sock = TcpStream::connect(format!("127.0.0.1:{port}"))
            .await
            .expect("connect to local http");
        sock.write_all(b"GET /live.ts HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .await
            .unwrap();

        let mut buf = vec![0u8; 4096];
        let mut total = 0usize;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while tokio::time::Instant::now() < deadline && total < 512 {
            if let Ok(Ok(n)) =
                tokio::time::timeout(Duration::from_secs(5), sock.read(&mut buf[total..])).await
            {
                if n == 0 {
                    break;
                }
                total += n;
            }
        }
        let body_start = buf[..total]
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|p| p + 4)
            .unwrap_or(0);
        println!("Received {} bytes (body start at {})", total, body_start);
        assert!(total > body_start + 188, "expected MPEG-TS bytes");
        assert_eq!(buf[body_start], 0x47, "expected MPEG-TS sync byte 0x47");
        handle.abort();
    }
}
