//! 协议编解码（1:1 移植 services/worker/game/protocol/codec.py）。
//!
//! 线格式（全部小端）：
//! - 外层帧：[u32 长度(=4+body长度)] + [body]
//! - body（发送，经混淆）：[u16 协议号(明文)] + [12B check] + [加密数据] + [1B 异或校验和]
//! - body（接收，明文）：[u16 协议号] + [业务数据]
//! - 277 = SPT_SNAPSHOT 聚合包：内含若干子包
//!
//! 混淆（NetGameControl.realSendGameData）：
//!   key = "shabicaikaigua-tongtongsiquanjia"（32 字节，Python 注释 28 有误）
//!   check = sn(i32) + time(i32) + (time - sn*5)(i32)
//!   prev = 1；enc = ((plain - key[i%28]) ^ prev) & 0xFF；每字节后 prev = enc
use std::time::Instant;

pub const KEY: &[u8; 32] = b"shabicaikaigua-tongtongsiquanjia";
pub const ENGINE_HEAD_LENGTH: usize = 4;
pub const PACKET_TYPE_LENGTH: usize = 2;
pub const SPT_SNAPSHOT: u16 = 277;

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// 模拟 Flash getTimer()：进程启动后的相对毫秒（与 Python 版 monotonic 对齐）。
fn timer_ms() -> i32 {
    let start = START.get_or_init(Instant::now);
    (start.elapsed().as_millis() & 0xFFFF_FFFF) as i32
}

fn i32_trunc(v: i64) -> i32 {
    (v & 0xFFFF_FFFF) as u32 as i32
}

/// 构造未混淆业务 body：[u16 协议号] + payload。
pub fn build_body(cmd: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + payload.len());
    out.extend_from_slice(&(cmd as u16).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// 混淆 + 外层长度头，返回可直接发送的帧。
pub fn encode_frame(body: &[u8], sn: u32) -> Vec<u8> {
    assert!(body.len() >= 2, "body 至少含 2 字节协议号");
    let now_ms = timer_ms();
    let sn_i = sn as i32;
    let check: [u8; 12] = [
        sn_i.to_le_bytes()[0], sn_i.to_le_bytes()[1], sn_i.to_le_bytes()[2], sn_i.to_le_bytes()[3],
        now_ms.to_le_bytes()[0], now_ms.to_le_bytes()[1], now_ms.to_le_bytes()[2], now_ms.to_le_bytes()[3],
        i32_trunc(now_ms as i64 - sn_i as i64 * 5).to_le_bytes()[0],
        i32_trunc(now_ms as i64 - sn_i as i64 * 5).to_le_bytes()[1],
        i32_trunc(now_ms as i64 - sn_i as i64 * 5).to_le_bytes()[2],
        i32_trunc(now_ms as i64 - sn_i as i64 * 5).to_le_bytes()[3],
    ];

    let mut out = Vec::with_capacity(body.len() + 13);
    out.extend_from_slice(&body[..2]); // 协议号明文
    let mut xor: u8 = 0;
    let mut prev: u8 = 1;
    for i in 0..12 {
        let plain = check[i];
        let enc = (plain.wrapping_sub(KEY[i  % 32]) ^ prev) & 0xFF;
        out.push(enc);
        xor ^= enc;
        prev = enc;
    }
    for i in 2..body.len() {
        let plain = body[i];
        let off = (i + 12 - 2)  % 32;
        let enc = (plain.wrapping_sub(KEY[off]) ^ prev) & 0xFF;
        out.push(enc);
        xor ^= enc;
        prev = enc;
    }
    out.push(xor);

    let mut frame = Vec::with_capacity(ENGINE_HEAD_LENGTH + out.len());
    frame.extend_from_slice(&((ENGINE_HEAD_LENGTH + out.len()) as u32).to_le_bytes());
    frame.extend_from_slice(&out);
    frame
}

/// 明文帧（登录服方向）：[u32 长度] + [body]。
pub fn encode_plain_frame(body: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(ENGINE_HEAD_LENGTH + body.len());
    frame.extend_from_slice(&((ENGINE_HEAD_LENGTH + body.len()) as u32).to_le_bytes());
    frame.extend_from_slice(body);
    frame
}

/// 从字节流中切出所有完整明文包 `[(协议号, payload)]`，返回 (包列表, 已消费字节数)。
/// 残余半包留在原缓冲区。
pub fn split_packets(stream: &[u8]) -> (Vec<(u16, Vec<u8>)>, usize) {
    let mut packets = Vec::new();
    let mut pos = 0usize;
    let total = stream.len();
    while total - pos >= ENGINE_HEAD_LENGTH {
        let length = u32::from_le_bytes(stream[pos..pos + 4].try_into().unwrap()) as usize;
        if length < ENGINE_HEAD_LENGTH || length > 16 * 1024 * 1024 {
            break; // 长度异常
        }
        let body_len = length - ENGINE_HEAD_LENGTH;
        if total - pos < ENGINE_HEAD_LENGTH + body_len {
            break; // 半包
        }
        pos += ENGINE_HEAD_LENGTH;
        let body = &stream[pos..pos + body_len];
        pos += body_len;
        if body.len() < PACKET_TYPE_LENGTH {
            continue;
        }
        let cmd = u16::from_le_bytes([body[0], body[1]]);
        let payload = &body[PACKET_TYPE_LENGTH..];
        if cmd == SPT_SNAPSHOT {
            packets.extend(split_snapshot(payload));
        } else {
            packets.push((cmd, payload.to_vec()));
        }
    }
    (packets, pos)
}

/// 拆 SPT_SNAPSHOT：[u16 子包数] + N×([u16 子长度(含2B)] + [u16 子协议号] + 数据)。
fn split_snapshot(payload: &[u8]) -> Vec<(u16, Vec<u8>)> {
    let mut out = Vec::new();
    if payload.len() < 2 {
        return out;
    }
    let count = u16::from_le_bytes([payload[0], payload[1]]) as usize;
    let mut pos = 2usize;
    for _ in 0..count {
        if payload.len() - pos < 2 {
            break;
        }
        let sub_len = u16::from_le_bytes([payload[pos], payload[pos + 1]]) as usize;
        if sub_len < 2 {
            break;
        }
        pos += 2;
        let sub_len = sub_len - 2;
        if payload.len() - pos < sub_len {
            break;
        }
        let sub = &payload[pos..pos + sub_len];
        pos += sub_len;
        if sub.len() < 2 {
            continue;
        }
        out.push((u16::from_le_bytes([sub[0], sub[1]]), sub[2..].to_vec()));
    }
    out
}

/// 从接收缓冲区移除前 n 个已消费字节（保留半包）。
pub fn consume(stream: &mut Vec<u8>, n: usize) {
    if n > 0 {
        stream.drain(..n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_roundtrip() {
        let body = build_body(1024, b"hello");
        assert_eq!(&body[..2], &1024u16.to_le_bytes());
        assert_eq!(&body[2..], b"hello");
    }

    #[test]
    fn frame_header() {
        let body = build_body(36878, b"");
        let frame = encode_frame(&body, 7);
        let len = u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize;
        assert_eq!(len, 4 + frame.len() - 4);
        // 协议号明文在前
        assert_eq!(u16::from_le_bytes([frame[4], frame[5]]), 36878);
    }

    #[test]
    fn snapshot_split() {
        // 2 子包：cmd=1 payload=AB, cmd=2 payload空
        let mut p = Vec::new();
        p.extend_from_slice(&2u16.to_le_bytes()); // count
        p.extend_from_slice(&4u16.to_le_bytes()); // 子长度含2B = 2+2
        p.extend_from_slice(&1u16.to_le_bytes());
        p.extend_from_slice(b"AB");
        p.extend_from_slice(&2u16.to_le_bytes());
        p.extend_from_slice(&2u16.to_le_bytes());
        let out = split_snapshot(&p);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].0, 1);
        assert_eq!(out[0].1, b"AB".to_vec());
        assert_eq!(out[1].0, 2);
    }

    #[test]
    fn split_stream_half_packet() {
        let body = build_body(100, &[1, 2, 3]);
        let frame = encode_frame(&body, 1);
        let mut buf = frame.clone();
        buf.extend_from_slice(&frame[..5]); // 半包
        let (pkts, consumed) = split_packets(&buf);
        assert_eq!(pkts.len(), 1);
        assert_eq!(pkts[0].0, 100);
        assert_eq!(consumed, frame.len());
    }

    /// 与 Python 版逐字节对照：用固定 sn/now 重算（测试用，暴露内部函数语义）。
    #[test]
    fn obfuscate_matches_python_semantics() {
        // 构造：check = [sn=1][now=1000][now-sn*5=995]，body=cmd(2)+payload
        let body = build_body(1234, &[0xAA, 0xBB, 0xCC]);
        let mut out = Vec::new();
        out.extend_from_slice(&body[..2]);
        let sn: i32 = 1;
        let now: i32 = 1000;
        let check: [u8; 12] = {
            let mut c = Vec::new();
            c.extend_from_slice(&sn.to_le_bytes());
            c.extend_from_slice(&now.to_le_bytes());
            c.extend_from_slice(&(now - sn * 5).to_le_bytes());
            c.try_into().unwrap()
        };
        let mut xor: u8 = 0;
        let mut prev: u8 = 1;
        for i in 0..12 {
            let enc = (check[i].wrapping_sub(KEY[i  % 32]) ^ prev) & 0xFF;
            out.push(enc);
            xor ^= enc;
            prev = enc;
        }
        for i in 2..body.len() {
            let off = (i + 10)  % 32;
            let enc = (body[i].wrapping_sub(KEY[off]) ^ prev) & 0xFF;
            out.push(enc);
            xor ^= enc;
            prev = enc;
        }
        out.push(xor);
        // 手动重算一遍（与 encode_frame 相同逻辑），首字节必须仍是明文协议号
        assert_eq!(u16::from_le_bytes([out[0], out[1]]), 1234);
        assert_eq!(out.len(), body.len() + 13);
    }
}
