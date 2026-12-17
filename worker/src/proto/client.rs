//! 异步 TCP 游戏客户端（1:1 移植 client.py）：连接、心跳、收发、回包监听。
//!
//! 一个 GameClient 对应一个账号的一条到游戏服的 TCP 长连接。
//! 收包通过 listener 回调分发（按协议号），供 soulcatch/inventory 等模块订阅。
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::sync::Mutex as AsyncMutex;

use super::codec;
use super::commands;

/// 回包事件：协议号 + 明文 payload。
#[derive(Clone, Debug)]
pub struct Packet {
    pub cmd: u16,
    pub payload: Vec<u8>,
}

pub type Listener = mpsc::UnboundedSender<Packet>;

#[derive(Default)]
struct PacketCache {
    revision: u64,
    packets: HashMap<u16, (u64, Vec<u8>)>,
}

impl PacketCache {
    fn insert(&mut self, cmd: u16, payload: Vec<u8>) {
        self.revision += 1;
        self.packets.insert(cmd, (self.revision, payload));
    }
}

struct Inner {
    connected: AtomicU32, // 0=断开 1=连接
    sn: AtomicU32,
    /// 每个协议号最近一次回包（防监听竞态）
    last_packets: Mutex<PacketCache>,
    listeners: Mutex<HashMap<u16, Vec<Listener>>>,
}

pub struct GameClient {
    pub host: String,
    pub port: u16,
    /// 游戏服发包需混淆；登录服不混淆
    pub obfuscate: bool,
    inner: Arc<Inner>,
    writer: AsyncMutex<Option<tokio::net::tcp::OwnedWriteHalf>>,
}

impl GameClient {
    pub fn new(host: &str, port: u16, obfuscate: bool) -> Arc<Self> {
        Arc::new(Self {
            host: host.to_string(),
            port,
            obfuscate,
            inner: Arc::new(Inner {
                connected: AtomicU32::new(0),
                sn: AtomicU32::new(0),
                last_packets: Mutex::new(PacketCache::default()),
                listeners: Mutex::new(HashMap::new()),
            }),
            writer: AsyncMutex::new(None),
        })
    }

    pub fn connected(&self) -> bool {
        self.inner.connected.load(Ordering::Relaxed) == 1
    }

    pub async fn connect(self: &Arc<Self>) -> std::io::Result<()> {
        let stream = TcpStream::connect((self.host.as_str(), self.port)).await?;
        stream.set_nodelay(true).ok();
        let (mut rd, wr) = stream.into_split();
        *self.writer.lock().await = Some(wr);
        self.inner.connected.store(1, Ordering::Relaxed);
        *self.inner.last_packets.lock().unwrap() = PacketCache::default();
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
            let mut chunk = [0u8; 64 * 1024];
            loop {
                match rd.read(&mut chunk).await {
                    Ok(0) | Err(_) => {
                        inner.connected.store(0, Ordering::Relaxed);
                        break;
                    }
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        let (packets, consumed) = codec::split_packets(&buf);
                        codec::consume(&mut buf, consumed);
                        for (cmd, payload) in packets {
                            dispatch(inner.clone(), cmd, payload);
                        }
                    }
                }
            }
        });
        // 心跳：立即 pingTime，之后每 15s pingTime + pingStep
        let this = self.clone();
        tokio::spawn(async move {
            let start = Instant::now();
            let mut ping_cnt: i32 = 0;
            let mut server_arrive = start;
            if this.send(&commands::ping_time()).await.is_err() {
                return;
            }
            loop {
                tokio::time::sleep(Duration::from_secs(15)).await;
                if !this.connected() {
                    return;
                }
                let spt = (start.elapsed().as_millis()) as i32;
                let arrive = (Instant::now().duration_since(server_arrive).as_millis()) as i32;
                if this.send(&commands::ping_time()).await.is_err() {
                    return;
                }
                if this.send(&commands::ping_step(
                    spt, arrive, ping_cnt,
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0),
                )).await.is_err() {
                    return;
                }
                ping_cnt += 1;
            }
        });
        Ok(())
    }

    pub async fn close(&self) {
        self.inner.connected.store(0, Ordering::Relaxed);
        *self.writer.lock().await = None;
    }

    fn next_sn(&self) -> u32 {
        let mut sn = self.inner.sn.fetch_add(1, Ordering::Relaxed) + 1;
        if sn > 30000 {
            self.inner.sn.store(0, Ordering::Relaxed);
            sn = 1;
        }
        sn
    }

    /// 发送业务 body（游戏服混淆；登录服明文 + 长度头）。
    pub async fn send(&self, body: &[u8]) -> std::io::Result<()> {
        let mut guard = self.writer.lock().await;
        let Some(w) = guard.as_mut() else {
            return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "未连接"));
        };
        let frame = if self.obfuscate {
            codec::encode_frame(body, self.next_sn())
        } else {
            codec::encode_plain_frame(body)
        };
        w.write_all(&frame).await?;
        w.flush().await
    }

    /// 注册协议号监听（可多个）。
    pub fn on(&self, cmd: u16, tx: Listener) {
        self.inner.listeners.lock().unwrap()
            .entry(cmd).or_default().push(tx);
    }

    /// 移除一个监听。
    pub fn off(&self, cmd: u16, tx: &Listener) {
        let mut ls = self.inner.listeners.lock().unwrap();
        if let Some(v) = ls.get_mut(&cmd) {
            v.retain(|x| !x.same_channel(tx));
        }
    }

    /// 等待某个协议号的下一个回包。
    pub async fn wait_for(&self, cmd: u16, timeout: f64) -> Result<Vec<u8>, String> {
        // 先查缓存（防监听晚于回包）
        // 注：只消费「注册之后」到达的包；注册前缓存仅用于非一次性读取
        let (tx, mut rx) = mpsc::unbounded_channel::<Packet>();
        self.on(cmd, tx.clone());
        let result = tokio::time::timeout(
            Duration::from_secs_f64(timeout.max(0.1)),
            rx.recv(),
        ).await;
        self.off(cmd, &tx);
        match result {
            Ok(Some(p)) => Ok(p.payload),
            Ok(None) => Err("监听通道已关闭".into()),
            Err(_) => Err(format!("等待协议 {cmd} 回包超时")),
        }
    }

    /// 某协议号最近一次回包（不消费）。
    pub fn last_packet(&self, cmd: u16) -> Option<Vec<u8>> {
        self.last_packet_with_revision(cmd).map(|(_, payload)| payload)
    }

    /// 同内容的重复推送也有独立序号，可跨协议比较最新服务器状态。
    pub fn last_packet_with_revision(&self, cmd: u16) -> Option<(u64, Vec<u8>)> {
        self.inner.last_packets.lock().unwrap().packets.get(&cmd).cloned()
    }

    pub fn set_last_packet(&self, cmd: u16, payload: &[u8]) {
        self.inner.last_packets.lock().unwrap().insert(cmd, payload.to_vec());
    }

    /// 弹出某协议号缓存（inventory 用）。
    pub fn pop_last_packet(&self, cmd: u16) -> Option<Vec<u8>> {
        self.inner.last_packets.lock().unwrap().packets.remove(&cmd).map(|(_, payload)| payload)
    }
}

fn dispatch(inner: Arc<Inner>, cmd: u16, payload: Vec<u8>) {
    inner.last_packets.lock().unwrap().insert(cmd, payload.clone());
    let listeners = inner.listeners.lock().unwrap().get(&cmd).cloned();
    if let Some(mut ls) = listeners {
        ls.retain(|tx| tx.send(Packet { cmd, payload: payload.clone() }).is_ok());
    }
}
