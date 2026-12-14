//! 城池自动维护（移植 kingdom_auto.py）：石料/肉采集 + 异兽孵蛋，按最大结束时间调度。
use std::collections::HashMap;

use serde_json::json;

use crate::common::TaskLogger;
use crate::proto::client::GameClient;
use crate::proto::commands;

const FARM_BUILDINGS: [i16; 2] = [2, 3]; // 2=采石场(石料) 3=产粮坊(肉块)
const PONDS: [i16; 2] = [103, 104];
const DEFAULT_GROW_SEC: i64 = 300;

fn seed_for_building(bid: i16) -> i32 {
    match bid { 2 => 104, 3 => 4, _ => 0 }
}

fn enter_msg(code: i32) -> String {
    match code { 1 => "蛋不足".into(), 0 => "孵化已开始".into(), -16 => "材料不足".into(), -13 => "孵蛋中".into(), c => c.to_string() }
}
fn retrieve_msg(code: i32) -> String {
    match code { 0 => "开蛋成功".into(), 1 => "背包满".into(), c => c.to_string() }
}

#[derive(Clone, Debug, Default)]
pub struct FarmCell { pub farm_id: i32, pub ready_ts: i32 }

#[derive(Clone, Debug, Default)]
pub struct PondState { pub egg_id: i32, pub end_ts: i32, pub prop_id: i32, pub quality: i32 }

#[derive(Clone, Debug, Default)]
pub struct KingdomSnapshot {
    pub farms: HashMap<i16, HashMap<i16, FarmCell>>,
    pub ponds: HashMap<i16, PondState>,
}

struct R<'a> { b: &'a [u8], p: usize }

impl<'a> R<'a> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], String> {
        if self.b.len() < self.p + N {
            return Err("payload too short".into());
        }
        let v: [u8; N] = self.b[self.p..self.p + N].try_into().unwrap();
        self.p += N;
        Ok(v)
    }
    fn skip(&mut self, n: usize) -> Result<(), String> {
        if self.b.len() < self.p + n { return Err("payload too short".into()); }
        self.p += n; Ok(())
    }
    fn i16(&mut self) -> Result<i16, String> { Ok(i16::from_le_bytes(self.take::<2>()?)) }
    fn i32(&mut self) -> Result<i32, String> { Ok(i32::from_le_bytes(self.take::<4>()?)) }
    fn u32(&mut self) -> Result<u32, String> { Ok(u32::from_le_bytes(self.take::<4>()?)) }
}

/// 解析 30467 城池快照。
pub fn parse_kingdom(payload: &[u8]) -> KingdomSnapshot {
    let mut snap = KingdomSnapshot::default();
    let mut r = R { b: payload, p: 0 };
    let Ok(result) = r.i32() else { return snap };
    if result != 1 {
        return snap;
    }
    if r.u32().is_err() { return snap; } // playerId
    let Ok(res_count) = r.i32() else { return snap };
    for _ in 0..res_count.max(0) {
        if r.skip(8).is_err() { return snap; }
    }
    let Ok(build_count) = r.i32() else { return snap };
    for _ in 0..build_count.max(0) {
        let Ok(bid) = r.i16() else { break };
        if r.skip(2).is_err() { break } // level
        if FARM_BUILDINGS.contains(&bid) || bid == 101 {
            let Ok(n) = r.i32() else { break };
            let mut cells = HashMap::new();
            for _ in 0..n.max(0) {
                let Ok(idx) = r.i16() else { break };
                let Ok(farm_id) = r.i32() else { break };
                let Ok(ready_ts) = r.i32() else { break };
                cells.insert(idx, FarmCell { farm_id, ready_ts });
            }
            snap.farms.insert(bid, cells);
        } else if bid == 102 {
            if r.skip(4).is_err() { break }
        } else if PONDS.contains(&bid) {
            let vals = (|| -> Result<[i32; 5], String> {
                let a = r.i32()?; let b = r.i32()?; let c = r.i32()?; let d = r.i32()?; let e = r.i32()?;
                Ok([a, b, c, d, e])
            })();
            match vals {
                Ok([egg_id, end_ts, prop_id, quality, _]) => {
                    snap.ponds.insert(bid, PondState { egg_id, end_ts, prop_id, quality });
                }
                Err(_) => break,
            }
        } else {
            break; // 未知建筑附加长度未知
        }
    }
    snap
}

/// 解析 1181 蛋背包：[(spec_id, num)]。
pub fn parse_egg_bag(payload: &[u8]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    if payload.len() < 8 {
        return out;
    }
    let mut r = R { b: payload, p: 0 };
    if r.i32().is_err() { return out; }
    let Ok(count) = r.i32() else { return out };
    for _ in 0..count.max(0) {
        if r.i32().is_err() { break } // index
        let Ok(uid_len) = r.i16() else { break };
        let Ok(uid_len) = u16::try_from(uid_len) else { break };
        if r.skip(uid_len as usize).is_err() { break }
        let Ok(spec_id) = r.u32() else { break };
        let Ok(num) = r.u32() else { break };
        if r.skip(8).is_err() { break } // quality, qualityId
        if spec_id > 0 && num > 0 {
            out.push((spec_id, num));
        }
    }
    out
}

async fn fetch_kingdom(client: &GameClient, player_id: u32) -> Option<KingdomSnapshot> {
    client.send(&commands::kingdom_all_data(player_id)).await.ok()?;
    let payload = client.wait_for(30467, 8.0).await.ok()?;
    Some(parse_kingdom(&payload))
}

async fn fetch_egg_bag(client: &GameClient) -> Vec<(u32, u32)> {
    if client.send(&commands::animal_bag_all()).await.is_err() { return vec![]; }
    match client.wait_for(1181, 8.0).await {
        Ok(p) => parse_egg_bag(&p),
        Err(_) => vec![],
    }
}

fn progress(rounds: i32, collected: i32, hatched: i32, opened: i32, next_wake: i64,
            collect: bool, hatch: bool) -> String {
    let mut parts = vec!["[城池维护]".to_string(), format!("第{rounds}轮")];
    if collect { parts.push(format!("收取{collected}")); }
    if hatch { parts.push(format!("开蛋{opened} 孵蛋{hatched}")); }
    if next_wake > 0 {
        use chrono::TimeZone;
        let t = chrono::Local.timestamp_opt(next_wake, 0)
            .single().map(|d| d.format("%H:%M:%S").to_string()).unwrap_or_default();
        parts.push(format!("下次唤醒 {t}"));
    }
    parts.join(" | ")
}

async fn sleep_with_heartbeat(seconds: f64, mut progress_cb: impl FnMut(String) + Send, note: String) {
    let mut remain = seconds.max(0.0);
    while remain > 0.0 {
        let step = remain.min(60.0);
        tokio::time::sleep(std::time::Duration::from_secs_f64(step)).await;
        remain -= step;
        if remain > 0.0 {
            progress_cb(format!("[城池维护] 等待下次唤醒（剩余 {}s）— {note}", remain as i64));
        }
    }
}

/// 按最大结束时间循环执行：收取石料/肉 + 开蛋/孵蛋。
pub async fn run_kingdom_auto(
    client: &GameClient,
    logger: &TaskLogger,
    collect: bool,
    hatch: bool,
    max_rounds: i32,
    max_duration: f64,
    min_interval: f64,
    player_id: u32,
    mut progress_cb: impl FnMut(String) + Send,
) -> serde_json::Value {
    let started = std::time::Instant::now();
    let (mut rounds, mut collected, mut hatched, mut opened) = (0i32, 0i32, 0i32, 0i32);
    let mut summary = "未执行".to_string();
    logger.log("kingdom_auto_start", "info",
               &format!("采集={collect} 孵蛋={hatch} 轮数={} 时长={}s 最小间隔={min_interval}s",
                        if max_rounds > 0 { max_rounds.to_string() } else { "∞".into() },
                        if max_duration > 0.0 { max_duration.to_string() } else { "∞".into() }));

    loop {
        if max_rounds > 0 && rounds >= max_rounds {
            summary = format!("完成 {rounds} 轮");
            break;
        }
        if max_duration > 0.0 && started.elapsed().as_secs_f64() >= max_duration {
            summary = format!("达到时长上限 {}s", max_duration as i64);
            break;
        }

        let now = crate::common::now_ts() as i32;
        let Some(snap) = fetch_kingdom(client, player_id).await else {
            summary = "拉取城池数据(30466/30467)失败".into();
            break;
        };
        rounds += 1;
        let mut next_wake = now + min_interval as i32;

        if collect {
            for bid in FARM_BUILDINGS {
                let Some(cells) = snap.farms.get(&bid) else { continue };
                let mut sorted: Vec<(&i16, &FarmCell)> = cells.iter().collect();
                sorted.sort_by_key(|(k, _)| **k);
                for (idx, cell) in sorted {
                    if cell.farm_id == 0 {
                        let seed = seed_for_building(bid);
                        let _ = client.send(&commands::kingdom_set_product(bid as i32, *idx as i32, seed)).await;
                        logger.log("kingdom_farm", "info",
                                   &format!("补种 建筑{bid} 格{idx} farmId={seed}"));
                        next_wake = next_wake.max(now + DEFAULT_GROW_SEC as i32);
                    } else if cell.ready_ts > 0 && cell.ready_ts <= now {
                        let _ = client.send(&commands::kingdom_retrive_product(bid as i32, *idx as i32)).await;
                        collected += 1;
                        logger.log("kingdom_farm", "success",
                                   &format!("收取 建筑{bid} 格{idx} farmId={}", cell.farm_id));
                    } else if cell.ready_ts > now {
                        next_wake = next_wake.max(cell.ready_ts);
                    }
                }
            }
        }

        if hatch {
            let bag = fetch_egg_bag(client).await;
            let mut eggs: std::collections::VecDeque<(u32, u32)> = bag.into();
            for pond in PONDS {
                let st = snap.ponds.get(&pond).cloned();
                let (egg_id, end_ts) = match &st { Some(s) => (s.egg_id, s.end_ts), None => (0, 0) };
                if egg_id > 0 && end_ts > now {
                    next_wake = next_wake.max(end_ts);
                    logger.log("kingdom_hatch", "info",
                               &format!("孵蛋池{pond} 孵化中，剩余 {}s", end_ts - now));
                    continue;
                }
                if end_ts > 0 && end_ts <= now {
                    let _ = client.send(&commands::animal_retrieve(pond as u32)).await;
                    let payload = client.wait_for(30603, 8.0).await.unwrap_or_default();
                    let code = if payload.len() >= 4 {
                        i32::from_le_bytes(payload[..4].try_into().unwrap())
                    } else { -1 };
                    logger.log("kingdom_hatch", if code == 0 { "success" } else { "warn" },
                               &format!("孵蛋池{pond} 开蛋 -> {}", retrieve_msg(code)));
                    if code == 0 { opened += 1; }
                }
                if let Some((spec_id, _)) = eggs.pop_front() {
                    let _ = client.send(&commands::animal_set_prod(pond as u32, spec_id)).await;
                    let payload = client.wait_for(30601, 8.0).await.unwrap_or_default();
                    let code = if payload.len() >= 4 {
                        i32::from_le_bytes(payload[..4].try_into().unwrap())
                    } else { -1 };
                    logger.log("kingdom_hatch", if code == 0 { "success" } else { "warn" },
                               &format!("孵蛋池{pond} 放蛋 spec={spec_id} -> {}", enter_msg(code)));
                    if code == 0 {
                        hatched += 1;
                        if payload.len() >= 16 {
                            let server_end = i32::from_le_bytes(payload[12..16].try_into().unwrap());
                            if server_end > now {
                                next_wake = next_wake.max(server_end);
                            }
                        }
                    }
                }
            }
        }

        let line = progress(rounds, collected, hatched, opened, next_wake as i64, collect, hatch);
        logger.log("kingdom_auto_round", "info", &line);
        progress_cb(line.clone());

        let sleep_s = (next_wake as f64 - now as f64).max(1.0);
        sleep_with_heartbeat(sleep_s, |m| progress_cb(m),
                             format!("收取{collected} 开蛋{opened} 孵蛋{hatched}")).await;
    }

    let cost = started.elapsed().as_secs() as i64;
    logger.log("kingdom_auto_done", if collected + opened + hatched > 0 { "success" } else { "warn" },
               &format!("{summary} | 收取={collected} 开蛋={opened} 孵蛋={hatched} 耗时={cost}s"));
    progress_cb(format!("[城池维护] 完成：{summary} | 收取{collected} 开蛋{opened} 孵蛋{hatched}"));
    json!({
        "rounds": rounds, "collected": collected, "hatched": hatched,
        "opened": opened, "duration": cost, "summary": summary,
    })
}
