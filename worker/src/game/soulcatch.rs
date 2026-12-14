//! 魂器捕捉服务（移植 soulcatch.py，协议 1128/1130/1132/1134）。
use std::collections::HashMap;

use serde_json::json;

use crate::common::TaskLogger;
use crate::proto::client::GameClient;
use crate::proto::commands;

const ENTER_RET: u16 = 1131;
const CATCH_RET: u16 = 1133;
const DATA_RET: u16 = 1129;
const ROUND_CAP: i32 = 27;

const ENTER_MSG: &[(u32, &str)] = &[
    (0, "进入成功"), (1, "武魂没开天命神器"), (2, "灵力不足"),
    (3, "没捕获配置"), (4, "银两不足"),
];
const CATCH_MSG: &[(u32, &str)] = &[
    (0, "捕捉成功"), (1, "时间到"), (2, "捕捉太快"),
    (3, "没有该品质器灵"), (4, "该品质达数量上限"),
];

fn msg_of(table: &[(u32, &str)], code: u32) -> String {
    table.iter().find(|(c, _)| *c == code).map(|(_, m)| m.to_string())
        .unwrap_or_else(|| format!("未知结果 {code}"))
}

#[derive(Clone, Debug)]
pub struct CatchResult {
    pub ok: bool,
    pub code: u32,
    pub message: String,
    pub spirit_pri: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct GodData {
    pub power: u32,
    pub power_time: u32,
    pub souls: HashMap<u32, Vec<(u32, u32)>>,
}

fn parse_enter_result(payload: &[u8]) -> (u32, u32) {
    if payload.len() < 4 {
        return (u32::MAX, 0);
    }
    (u32::from_le_bytes(payload[..4].try_into().unwrap()), 0)
}

fn parse_catch_result(payload: &[u8]) -> (u32, Option<u32>) {
    if payload.len() < 4 {
        return (u32::MAX, None);
    }
    let result = u32::from_le_bytes(payload[..4].try_into().unwrap());
    let spirit = if result == 0 && payload.len() >= 8 {
        Some(u32::from_le_bytes(payload[4..8].try_into().unwrap()))
    } else {
        None
    };
    (result, spirit)
}

pub fn parse_god_data(payload: &[u8]) -> GodData {
    let mut data = GodData::default();
    if payload.len() < 12 {
        return data;
    }
    data.power = u32::from_le_bytes(payload[0..4].try_into().unwrap());
    data.power_time = u32::from_le_bytes(payload[4..8].try_into().unwrap());
    let count = u32::from_le_bytes(payload[8..12].try_into().unwrap()) as usize;
    let mut pos = 12usize;
    for _ in 0..count {
        if payload.len() < pos + 8 {
            break;
        }
        let soul_id = u32::from_le_bytes(payload[pos..pos + 4].try_into().unwrap());
        let n = u32::from_le_bytes(payload[pos + 4..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        let mut items = Vec::new();
        for _ in 0..n {
            if payload.len() < pos + 8 {
                break;
            }
            let q = u32::from_le_bytes(payload[pos..pos + 4].try_into().unwrap());
            let num = u32::from_le_bytes(payload[pos + 4..pos + 8].try_into().unwrap());
            pos += 8;
            items.push((q, num));
        }
        data.souls.insert(soul_id, items);
    }
    data
}

async fn fetch_god_data(client: &GameClient, timeout: f64) -> Option<GodData> {
    client.send(&commands::godcatch_data()).await.ok()?;
    let payload = client.wait_for(DATA_RET, timeout).await.ok()?;
    Some(parse_god_data(&payload))
}

async fn enter_catch(client: &GameClient, logger: &TaskLogger, soul_id: u32, catch_type: u32) -> CatchResult {
    client.send(&commands::godcatch_enter(soul_id, catch_type)).await.ok();
    let payload = client.wait_for(ENTER_RET, 5.0).await
        .unwrap_or_default();
    let (code, _) = parse_enter_result(&payload);
    let msg = msg_of(ENTER_MSG, code);
    logger.log("soulcatch_enter", if code == 0 { "success" } else { "warn" },
               &format!("soulId={soul_id} catchType={catch_type} -> {msg}"));
    CatchResult { ok: code == 0, code, message: msg, spirit_pri: None }
}

async fn catch_one(client: &GameClient, logger: &TaskLogger, quality_type: u32) -> CatchResult {
    client.send(&commands::godcatch_catch(quality_type)).await.ok();
    let payload = client.wait_for(CATCH_RET, 5.0).await.unwrap_or_default();
    let (code, spirit) = parse_catch_result(&payload);
    let msg = msg_of(CATCH_MSG, code);
    logger.log("soulcatch", if code == 0 { "success" } else { "warn" },
               &format!("qualityType={quality_type} -> {msg}{}",
                        spirit.map(|s| format!(" spirit_pri={s}")).unwrap_or_default()));
    CatchResult { ok: code == 0, code, message: msg, spirit_pri: spirit }
}

fn progress_line(rounds: i32, round_caught: i32, total: i32, power: u32, count: i32) -> String {
    let (head, rnd) = if count > 0 {
        let goal = count * ROUND_CAP;
        let remain = (goal - total).max(0);
        (format!("共{goal}次 剩余{remain}次"), format!("{rounds}/{count}"))
    } else {
        ("共∞次 剩余∞".into(), format!("{rounds}/∞"))
    };
    format!("[魂器捕捉] 第{rnd}轮 | {head} | 本轮{round_caught}次 | 累计{total}次 | 灵力{power}")
}

/// 按源 hook（mythkF5.as）语义捕捉：进图后在时间窗口内连续抓满，多轮重进。
pub async fn run_soulcatch(
    client: &GameClient,
    logger: &TaskLogger,
    soul_id: u32,
    count: i32,
    interval: f64,
    catch_type: u32,
    mut progress_cb: impl FnMut(String) + Send,
) -> (Vec<CatchResult>, String) {
    let mut results: Vec<CatchResult> = Vec::new();
    let max_rounds = if count > 0 { count } else { i32::MAX / 2 };
    let (mut total, mut rounds) = (0i32, 0i32);
    let mut by_quality: HashMap<u32, i32> = HashMap::new();
    let started = std::time::Instant::now();
    let mut summary = "未执行捕捉".to_string();
    logger.log("soulcatch_start", "info",
               &format!("soulId={soul_id} 轮数={} 间隔={interval}s catchType={catch_type}",
                        if count > 0 { count.to_string() } else { "至灵力耗尽".into() }));

    while rounds < max_rounds {
        let Some(data) = fetch_god_data(client, 5.0).await else {
            summary = "拉取器灵数据(1128/1129)失败".into();
            break;
        };
        if data.power == 0 {
            summary = format!("灵力用尽 power=0（共 {rounds} 轮，成功 {total} 次）");
            break;
        }
        let enter = enter_catch(client, logger, soul_id, catch_type).await;
        let enter_ok = enter.ok;
        let enter_msg = enter.message.clone();
        results.push(enter);
        if !enter_ok {
            summary = format!("第 {} 轮进入失败：{enter_msg}（成功 {total} 次）", rounds + 1);
            break;
        }
        rounds += 1;
        let (mut round_caught, mut time_over, mut round_attempts) = (0i32, false, 0i32);
        logger.log("soulcatch_round", "info",
                   &format!("第{rounds}/{} 轮开始：power={} 累计成功={total}",
                            if count > 0 { count.to_string() } else { "∞".into() }, data.power));
        progress_cb(progress_line(rounds, 0, total, data.power, count));

        for q in (2..=5).rev() {
            while round_attempts < 100 {
                round_attempts += 1;
                let mut r = catch_one(client, logger, q).await;
                if r.code == 2 {
                    logger.log("soulcatch_retry", "warn",
                               &format!("品质{q} 捕捉太快，等待 {interval}s 重试"));
                    tokio::time::sleep(std::time::Duration::from_secs_f64(interval)).await;
                    r = catch_one(client, logger, q).await;
                }
                if r.ok {
                    round_caught += 1;
                    total += 1;
                    *by_quality.entry(q).or_insert(0) += 1;
                }
                if r.code == 1 {
                    logger.log("soulcatch_timeover", "info",
                               &format!("第{rounds} 轮时间到：本轮成功={round_caught} 累计={total}"));
                    time_over = true;
                    break;
                }
                if r.code == 3 || r.code == 4 {
                    logger.log("soulcatch_downgrade", "info",
                               &format!("品质{q} -> {}，切换到下一档品质", r.message));
                    break;
                }
                progress_cb(progress_line(rounds, round_caught, total, data.power, count));
                tokio::time::sleep(std::time::Duration::from_secs_f64(interval)).await;
            }
            if time_over {
                break;
            }
        }
        if round_caught == 0 && !time_over {
            summary = format!("该武魂当前已无可捕器灵（共 {rounds} 轮，成功 {total} 次）");
            break;
        }
    }
    if rounds >= max_rounds {
        summary = format!("完成 {rounds}/{max_rounds} 轮（灵力仍足）");
    }
    let cost = started.elapsed().as_secs_f64();
    let mut qsorted: Vec<(u32, i32)> = by_quality.into_iter().collect();
    qsorted.sort();
    logger.log("soulcatch_done", if total > 0 { "success" } else { "warn" },
               &format!("{summary} | 轮数={rounds} 成功={total} 各品质={qsorted:?} 耗时={cost:.1}s"));
    let _ = json!({});
    (results, summary)
}
