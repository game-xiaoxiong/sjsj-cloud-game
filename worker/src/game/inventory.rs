//! 背包读取服务（移植 inventory.py，协议 1067 → 1068）。
use std::collections::HashMap;

use serde_json::json;

use crate::common::TaskLogger;
use crate::proto::client::GameClient;
use crate::proto::commands;

const ALL_GOODS_INFO: u16 = 1068;

static PROP_ITEMS: std::sync::OnceLock<HashMap<u32, (String, u32)>> = std::sync::OnceLock::new();

/// t_subType -> (name, icon_id)
fn prop_items() -> &'static HashMap<u32, (String, u32)> {
    PROP_ITEMS.get_or_init(|| {
        let path = crate::common::data_dir().join("prop_items.json");
        let mut map = HashMap::new();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(obj) = v.as_object() {
                    for (k, val) in obj {
                        if let (Ok(id), Some(name)) = (k.parse::<u32>(), val.get("name").and_then(|n| n.as_str())) {
                            let icon = val.get("icon").and_then(|i| i.as_str()).unwrap_or("");
                            let icon_id = icon.strip_prefix("icon_")
                                .and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
                            map.insert(id, (name.to_string(), icon_id));
                        }
                    }
                }
            }
        }
        map
    })
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Item {
    pub spec_id: String,
    pub item_id: i32,
    pub name: String,
    pub res_id: u32,
    pub num: u32,
    #[serde(rename = "index_slot")]
    pub slot: u16,
    pub quality: i32,
    #[serde(rename = "type")]
    pub kind: u8,
}

struct R<'a> { b: &'a [u8], p: usize }

impl<'a> R<'a> {
    fn new(b: &'a [u8]) -> Self { Self { b, p: 0 } }
    fn need(&self, n: usize) -> Result<(), String> {
        if self.b.len() < self.p + n {
            Err(format!("payload 不足 pos={} len={}", self.p, self.b.len()))
        } else { Ok(()) }
    }
    fn u8(&mut self) -> Result<u8, String> { self.need(1)?; let v = self.b[self.p]; self.p += 1; Ok(v) }
    fn i8(&mut self) -> Result<i8, String> { Ok(self.u8()? as i8) }
    fn u16(&mut self) -> Result<u16, String> { self.need(2)?; let v = u16::from_le_bytes(self.b[self.p..self.p+2].try_into().unwrap()); self.p += 2; Ok(v) }
    fn i16(&mut self) -> Result<i16, String> { Ok(self.u16()? as i16) }
    fn u32(&mut self) -> Result<u32, String> { self.need(4)?; let v = u32::from_le_bytes(self.b[self.p..self.p+4].try_into().unwrap()); self.p += 4; Ok(v) }
    fn i32(&mut self) -> Result<i32, String> { Ok(self.u32()? as i32) }
    fn boolean(&mut self) -> Result<bool, String> { Ok(self.u8()? != 0) }
    fn utf(&mut self) -> Result<String, String> {
        let n = self.u16()? as usize;
        self.need(n)?;
        let s = String::from_utf8_lossy(&self.b[self.p..self.p + n]).into_owned();
        self.p += n;
        Ok(s)
    }
    fn skip(&mut self, n: usize) -> Result<(), String> { self.need(n)?; self.p += n; Ok(()) }
}

fn read_hashmap_ex(r: &mut R) -> Result<(), String> {
    let sz = r.i32()?.max(0);
    for _ in 0..sz { r.skip(8)?; }
    Ok(())
}

/// readGoodsInfo 全分支解析（严格对照 ByteArrayUtils.readGoodsInfo）。
fn read_goods_info(r: &mut R) -> Result<Item, String> {
    let t = r.u8()?;
    let t_sub = r.i32()?;
    let index = r.u16()?;
    let num = r.u32()?;
    r.u8()?;          // 保留
    r.i32()?;         // limitTime
    let mut it = Item { item_id: t_sub, num, slot: index, kind: t, ..Default::default() };

    match t {
        2 => {                        // 装备孔
            let hc = r.u8()?;
            for _ in 0..hc { r.i32()?; }
            r.u8()?;
        }
        3 => {                        // 八卦/五行
            r.u8()?; r.u8()?; r.u8()?;
            for _ in 0..8 { r.u8()?; }
            for _ in 0..8 { r.u8()?; }
            r.i32()?;
            for _ in 0..3 { r.i32()?; }
        }
        4 => {                        // 魂球（超长分支）
            r.i16()?; r.i8()?; r.i32()?;
            for _ in 0..6 { r.i32()?; }
            r.i32()?;
            for _ in 0..6 { r.i32()?; }
            for _ in 0..8 { r.i32()?; }
            for _ in 0..4 { r.i32()?; }
            for _ in 0..4 { r.i32()?; }
            r.i32()?;
            let icnt = r.i32()?.max(0);
            for _ in 0..icnt { r.i32()?; }
            let scnt = r.i32()?.max(0);
            for _ in 0..scnt { r.utf()?; }
            r.i32()?;
            read_hashmap_ex(r)?;
            let gflag = r.i32()?;
            if gflag == 1 {
                let gcnt = r.i32()?.max(0);
                for _ in 0..gcnt { r.i32()?; r.i32()?; r.u32()?; r.i32()?; }
            }
            let itv = r.i32()?;
            if itv > 1 {
                for _ in 0..3 { r.u32()?; r.u32()?; }
                for _ in 0..3 { r.u32()?; r.u32()?; }
            }
            let ocnt = r.i32()?.max(0);
            for _ in 0..ocnt { r.i32()?; r.i16()?; r.i32()?; }
            if ocnt > 0 { r.i32()?; }
            r.utf()?; r.u32()?; r.u32()?;
            r.i32()?;
            let ssc = r.i32()?.max(0);
            for _ in 0..ssc { r.i32()?; }
            r.i32()?;
            let apc = r.i32()?.max(0);
            for _ in 0..apc { r.i32()?; r.i32()?; }
            let bc = r.i32()?.max(0);
            for _ in 0..bc { for _ in 0..6 { r.i32()?; } }
            r.i32()?;
            r.i32()?;
            let isp = r.i16()?;
            if isp == 1 { r.i16()?; r.i16()?; r.i16()?; r.i32()?; r.i32()?; }
            r.utf()?;
            r.i32()?; r.i32()?;
            let n1 = r.i32()?.max(0);
            for _ in 0..n1 { r.i32()?; }
            let n2 = r.i32()?.max(0);
            for _ in 0..n2 { r.i32()?; }
            r.i32()?;
            for _ in 0..6 { r.i32()?; }
            for _ in 0..3 { r.i32()?; }
            r.i32()?;
            let mc = r.i32()?.max(0);
            for _ in 0..mc { r.utf()?; r.i32()?; r.i32()?; r.i32()?; r.i32()?; }
            r.i32()?; r.i32()?;
            r.boolean()?;
            r.i32()?; r.i32()?;
            r.i16()?; r.i32()?;
            let bkc = r.i32()?.max(0);
            for _ in 0..bkc { r.i32()?; r.i32()?; }
            for _ in 0..3 {
                r.i16()?; r.i16()?; r.i32()?; r.i16()?; r.i16()?;
                let n = r.i16()?.max(0);
                for _ in 0..n { r.i16()?; r.i16()?; r.i32()?; r.i16()?; }
            }
            r.i16()?; r.i16()?; r.i16()?;
        }
        5 => { r.i32()?; r.i32()?; }
        _ => {}
    }
    Ok(it)
}

pub fn goods_type_name(t: u8) -> &'static str {
    match t { 2 => "equipment", 3 => "bagua", 4 => "soulball", 5 => "treasure", _ => "backpack" }
}

/// 解析 1068 receiveAllGoodsInfo。
pub fn parse_all_goods(payload: &[u8]) -> Vec<Item> {
    let mut r = R::new(payload);
    if payload.len() < 4 {
        return vec![];
    }
    let count = match r.i32() { Ok(c) => c.max(0), Err(_) => return vec![] };
    let mut items = Vec::new();
    for _ in 0..count {
        let spec_id = match r.utf() { Ok(s) => s, Err(_) => break };
        let Ok(mut it) = read_goods_info(&mut r) else { break };
        it.spec_id = spec_id;
        if it.item_id != 0 {
            if let Some((name, icon_id)) = prop_items().get(&(it.item_id as u32)) {
                it.name = name.clone();
                it.res_id = *icon_id;
            }
            items.push(it);
        }
    }
    items
}

/// 获取全量物品 1068（优先实时请求，超时回退快照）。
pub async fn request_all(client: &GameClient, timeout: f64) -> Result<Vec<u8>, String> {
    let snap = client.pop_last_packet(ALL_GOODS_INFO);
    client.send(&commands::goods_request_all()).await.map_err(|e| e.to_string())?;
    match client.wait_for(ALL_GOODS_INFO, timeout).await {
        Ok(p) => Ok(p),
        Err(e) => {
            if let Some(s) = snap.or_else(|| client.last_packet(ALL_GOODS_INFO)) {
                return Ok(s);
            }
            Err(e)
        }
    }
}

/// 执行 inventory_refresh 任务：返回 items JSON。
pub async fn run_inventory(client: &GameClient, _logger: &TaskLogger) -> Result<serde_json::Value, String> {
    let payload = request_all(client, 6.0).await?;
    let items = parse_all_goods(&payload);
    let mut out = Vec::new();
    for it in &items {
        out.push(json!({
            "spec_id": it.spec_id, "item_id": it.item_id, "name": it.name,
            "res_id": it.res_id, "num": it.num, "index_slot": it.slot,
            "quality": it.quality, "category": goods_type_name(it.kind),
            "extra": format!("{{\"type\":{}}}", it.kind),
        }));
    }
    Ok(json!({ "items": out }))
}
