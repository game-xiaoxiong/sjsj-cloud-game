//! 星魂石刷取（star_farm）—— 对齐运行客户端 F4 语义（TianMingFarm.as starPrepTick/tmFinishRound）。
//!
//! 当前进度：
//! - 已完成「进本 dry-run」：PREP → ENTER(28672→28673→5455→5456→5457→5458→28720→28721)
//!   → LOAD(等 5395/805/793 场景数据) → EXIT(5392) → 循环。
//! - 战斗（769/1282/36864 与 805/791/781/795/1281/1292/36865 解析）**依赖抓包金样本**，
//!   `combat_mode=auto` 会明确返回失败，不会静默空跑。
//! - 停止条件：max_rounds / max_duration / 7 色碎片全 9999 / 活力不足(吃果最多3次) /
//!   连续 2 次进本失败 / 28721 错误码 12(次数用尽)。

use std::time::Instant;

use serde_json::json;

use crate::common::TaskLogger;
use crate::proto::client::GameClient;
use crate::proto::commands;
use crate::proto::parse;

const PASS_ID: i32 = 160121;
const SCENES: [u32; 3] = [21710, 21711, 21712];
const VIT_FRUIT_ITEM: i32 = 12037;
const STONE_CAP: i32 = 9999;

const ENTER_TIMEOUT: f64 = 8.0;
const LOAD_TIMEOUT: f64 = 45.0;
const EXIT_TIMEOUT: f64 = 6.0;
const FRUIT_TRY_MAX: i32 = 3;
const FRUIT_TRY_INTERVAL: f64 = 8.0;

/// 任务参数（与 manage/web 校验一致）。
#[derive(Clone, Debug)]
pub struct StarParams {
    pub max_rounds: i32,
    pub max_duration: f64,
    pub use_fruit: bool,
    pub stop_at_stone_cap: bool,
    pub round_timeout: f64,
    pub combat_mode: String,
    /// 副本活力消耗（缺省 10，实测可覆盖；0=跳过活力校验）
    pub pass_vit: i32,
}

impl Default for StarParams {
    fn default() -> Self {
        Self {
            max_rounds: 0,
            max_duration: 0.0,
            use_fruit: true,
            stop_at_stone_cap: true,
            round_timeout: 300.0,
            combat_mode: "dry".into(),
            pass_vit: 10,
        }
    }
}

impl StarParams {
    pub fn from_json(v: &serde_json::Value) -> Self {
        Self {
            max_rounds: v.get("max_rounds").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
            max_duration: v.get("max_duration").and_then(|x| x.as_f64()).unwrap_or(0.0),
            use_fruit: v.get("use_fruit").and_then(|x| x.as_bool()).unwrap_or(true),
            stop_at_stone_cap: v.get("stop_at_stone_cap").and_then(|x| x.as_bool()).unwrap_or(true),
            round_timeout: v.get("round_timeout").and_then(|x| x.as_f64()).unwrap_or(300.0),
            combat_mode: v.get("combat_mode").and_then(|x| x.as_str()).unwrap_or("dry").to_string(),
            pass_vit: v.get("pass_vit").and_then(|x| x.as_i64()).unwrap_or(10) as i32,
        }
    }
}

async fn send_wait(
    client: &GameClient,
    cmd: u16,
    resp: u16,
    timeout: f64,
) -> Result<Vec<u8>, String> {
    let body = crate::proto::codec::build_body(cmd, &[]);
    client.send(&body).await
        .map_err(|e| format!("发送 {cmd} 失败: {e}"))?;
    client.wait_for(resp, timeout).await
        .map_err(|_| format!("等待 {resp} 超时({timeout}s)"))
}

fn last_any(client: &GameClient, cmds: &[u16]) -> Option<Vec<u8>> {
    for c in cmds {
        if let Some(p) = client.last_packet(*c) {
            return Some(p);
        }
    }
    None
}

fn in_scene_packet(client: &GameClient) -> bool {
    // 进入副本最可靠信号：5395 initPassData；退而求其次 805/791/775 场景数据，或 793 落在副本场景。
    if client.last_packet(commands::cmd::PASS_INIT).is_some() {
        return true;
    }
    if last_any(client, &[
        commands::cmd::GAME_ROLE_LIST,
        commands::cmd::GAME_MONSTER_LIST,
        commands::cmd::GAME_MONSTER_ENTER,
    ]).is_some() {
        return true;
    }
    if let Some(p) = client.last_packet(commands::cmd::MAP_NTF_TELEPORT) {
        if let Ok((map_id, _, _)) = parse::map_ntf_teleport(&p) {
            return SCENES.contains(&map_id);
        }
    }
    false
}

fn at_city(client: &GameClient) -> bool {
    if let Some(p) = client.last_packet(commands::cmd::MAP_NTF_TELEPORT) {
        if let Ok((map_id, _, _)) = parse::map_ntf_teleport(&p) {
            return !SCENES.contains(&map_id);
        }
    }
    false
}

async fn poll_until(
    client: &GameClient,
    check: impl Fn(&GameClient) -> bool,
    timeout: f64,
) -> bool {
    let deadline = Instant::now() + std::time::Duration::from_secs_f64(timeout);
    loop {
        if check(client) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    }
}

/// 查 160121 已进入次数（finishCount），失败返回 None（不阻塞 dry-run）。
async fn fetch_pass_finish(client: &GameClient) -> Option<i32> {
    match send_wait(client, commands::cmd::PASS_GET_LIST, commands::cmd::PASS_GET_LIST_RET, 8.0).await {
        Ok(p) => match parse::pass_get_list_ret(&p) {
            Ok(v) => v.into_iter().find(|c| c.pass_id == PASS_ID).map(|c| c.finish_count),
            Err(_) => None,
        },
        Err(_) => None,
    }
}

/// 读 7 色星魂碎片（索引 1..=7 对应 地水火风暗电冰），失败返回 None。
async fn fetch_stones(client: &GameClient) -> Option<Vec<i32>> {
    match send_wait(client, commands::cmd::ORBMENT_BAG, commands::cmd::ORBMENT_BAG_RET, 8.0).await {
        Ok(p) => match parse::orbment_bag_ret(&p) {
            Ok((_, items)) => {
                let mut stones = vec![0; 8];
                for it in items {
                    if (1..=7).contains(&(it.item_id / 1000)) && it.item_id % 1000 == 0 {
                        let c = (it.item_id / 1000) as usize;
                        if c < stones.len() {
                            stones[c] = it.count;
                        }
                    }
                }
                Some(stones[1..=7].to_vec())
            }
            Err(_) => None,
        },
        Err(_) => None,
    }
}

/// 当前活力（nowVit, maxVit），来自 530 推送；未收到返回 None。
fn fetch_vit(client: &GameClient) -> Option<(i32, i32)> {
    client.last_packet(commands::cmd::GAME_SYNC_COUNT).and_then(|p| {
        parse::game_sync_count(&p).ok().and_then(|(k, v, m)| if k == 8 { Some((v, m)) } else { None })
    })
}

/// 背包里找活力果（itemId=12037）的槽位。
async fn find_fruit_slot(client: &GameClient) -> Option<u16> {
    match send_wait(client, commands::cmd::GOODS_REQUEST_ALL, commands::cmd::GOODS_ALL_INFO, 8.0).await {
        Ok(p) => crate::game::inventory::parse_all_goods(&p)
            .into_iter()
            .find(|it| it.item_id == VIT_FRUIT_ITEM)
            .map(|it| it.slot),
        Err(_) => None,
    }
}

async fn use_fruit(client: &GameClient, logger: &TaskLogger) -> bool {
    match find_fruit_slot(client).await {
        Some(slot) => {
            let body = commands::goods_use_renew(slot as i16);
            match client.send(&body).await {
                Ok(_) => {
                    logger.log("star_fruit", "info", &format!("已请求吃活力果 slot={slot}"));
                    true
                }
                Err(e) => {
                    logger.log("star_fruit", "warn", &format!("吃活力果发送失败: {e}"));
                    false
                }
            }
        }
        None => {
            logger.log("star_fruit", "warn", &format!("背包未找到活力果(itemId={VIT_FRUIT_ITEM})"));
            false
        }
    }
}

/// 进本一次（dry 阶段：只验证进得去、出得来，不打怪）。
/// 返回 Ok(()) = 成功进本并退出；Err(reason) = 进本失败（含停止原因）。
async fn run_round(
    client: &GameClient,
    logger: &TaskLogger,
    params: &StarParams,
    round: i32,
) -> Result<(), String> {
    logger.log("star_round", "info", &format!("第 {round} 轮：开始进本"));

    // ---- 28672 建房 → 28673 ----
    let room_name = format!("{}的航船", "worker"); // 房名会被服务器接受；名称仅为展示
    let _ = client.send(&commands::room_create(PASS_ID, &room_name)).await
        .map_err(|e| format!("建房发送失败: {e}"))?;
    let p = client.wait_for(commands::cmd::ROOM_CREATE_RET, ENTER_TIMEOUT).await
        .map_err(|_| "等待建房结果(28673)超时".to_string())?;
    let rr = parse::room_create_ret(&p)?;
    if !rr.ok {
        let msg = match rr.error {
            1 => "房间类型不存在".to_string(),
            3 => "活力不足".to_string(),
            4 => "武魂等级不符".to_string(),
            e => format!("建房失败 error={e}"),
        };
        return Err(msg);
    }
    logger.log("star_enter", "info", &format!("建房成功 sceneID={} roomType={}", rr.scene_id, rr.room_type));

    // ---- 5455 → 5456 → 5457 → 5458 ----
    client.send(&commands::room_prepare_load()).await
        .map_err(|e| format!("prepare_load 发送失败: {e}"))?;
    client.wait_for(commands::cmd::ROOM_PREPARE_LOAD_RET, ENTER_TIMEOUT).await
        .map_err(|_| "等待 5456 超时".to_string())?;
    client.send(&commands::room_loading_done()).await
        .map_err(|e| format!("loading_done 发送失败: {e}"))?;
    let p = client.wait_for(commands::cmd::ROOM_LOADING_DONE_RET, ENTER_TIMEOUT).await
        .map_err(|_| "等待 5458 超时".to_string())?;
    let ld = parse::room_loading_done_ret(&p)?;
    if ld != 0 {
        return Err(format!("全员加载结果={ld}"));
    }
    logger.log("star_enter", "info", "加载握手完成(5458=0)");

    // ---- 28720 → 28721 ----
    client.send(&commands::room_start_adventure()).await
        .map_err(|e| format!("start_adventure 发送失败: {e}"))?;
    let p = client.wait_for(commands::cmd::ROOM_START_ADVENTURE_RET, ENTER_TIMEOUT).await
        .map_err(|_| "等待 28721 超时".to_string())?;
    let sa = parse::room_start_adventure_ret(&p)?;
    if sa != 0 {
        let msg = match sa {
            2 => "未到开启时间".to_string(),
            3 => "活力不足".to_string(),
            4 => "等级/武魂不符".to_string(),
            12 => "每天进入次数用完".to_string(),
            31 => "出战阵容不足3个".to_string(),
            32 => "出战阵容重复".to_string(),
            e => format!("开始远航失败 error={e}"),
        };
        return Err(msg);
    }
    logger.log("star_enter", "info", "开始远航成功(28721=0)，等待场景数据");

    // ---- LOAD：等 5395/805/793 确认进入场景 ----
    let in_scene = poll_until(client, in_scene_packet, LOAD_TIMEOUT).await;
    if !in_scene {
        return Err(format!("进场景超时({LOAD_TIMEOUT}s)"));
    }
    logger.log("star_load", "info", "已进入副本场景");

    // ---- 战斗：依赖抓包，未实现 ----
    if params.combat_mode == "auto" {
        return Err("战斗模式(auto)未实现：需抓包金样本后补充 769/1282/36864 与场景解析".to_string());
    }
    // dry：直接退出
    logger.log("star_fight", "info", "dry 模式：跳过战斗，直接退出");

    // ---- EXIT：5392 → 等回到城市场景 ----
    client.send(&commands::map_leave_instance(1)).await
        .map_err(|e| format!("leave_instance 发送失败: {e}"))?;
    let left = poll_until(client, at_city, EXIT_TIMEOUT).await;
    if !left {
        logger.log("star_exit", "warn", &format!("退出后 {EXIT_TIMEOUT}s 内未确认回到城市（dry 继续）"));
    } else {
        logger.log("star_exit", "info", "已退出副本回到城市");
    }
    Ok(())
}

pub async fn run_star_farm(
    client: &GameClient,
    logger: &TaskLogger,
    params: &StarParams,
    mut progress_cb: impl FnMut(String) + Send,
) -> serde_json::Value {
    let started = Instant::now();
    let mut rounds = 0i32;
    let mut consec_fail = 0i32;
    let mut stopped = String::new();
    let mut stones = Vec::<i32>::new();
    let mut finish_count: Option<i32> = None;

    logger.log("star_farm_start", "info", &format!(
        "星魂石(160121) 轮数上限={} 时长上限={}s 吃果={} 碎片满停={} 模式={}",
        if params.max_rounds > 0 { params.max_rounds.to_string() } else { "∞".into() },
        if params.max_duration > 0.0 { params.max_duration.to_string() } else { "∞".into() },
        params.use_fruit, params.stop_at_stone_cap, params.combat_mode,
    ));

    loop {
        // 停止条件：轮数 / 时长
        if params.max_rounds > 0 && rounds >= params.max_rounds {
            stopped = format!("达到轮数上限 {rounds}");
            break;
        }
        if params.max_duration > 0.0 && started.elapsed().as_secs_f64() >= params.max_duration {
            stopped = format!("达到时长上限 {}s", params.max_duration as i64);
            break;
        }

        // PREP：次数 / 碎片 / 活力
        finish_count = fetch_pass_finish(client).await;
        match finish_count {
            Some(c) => logger.log("star_prep", "info", &format!("160121 已进次数={c}")),
            None => logger.log("star_prep", "warn", "查次数(5377)失败/未含160121，跳过（以 28721 错误码为准）"),
        }

        if let Some(s) = fetch_stones(client).await {
            stones = s.clone();
            let line = format!(
                "碎片 {}",
                ["地", "水", "火", "风", "暗", "电", "冰"]
                    .iter().zip(s.iter())
                    .map(|(n, v)| format!("{n}{v}")).collect::<Vec<_>>().join(" ")
            );
            logger.log("star_prep", "info", &line);
            if params.stop_at_stone_cap && s.iter().all(|&v| v >= STONE_CAP) {
                stopped = "7 色碎片全部达到 9999 上限".to_string();
                break;
            }
        } else {
            logger.log("star_prep", "warn", "读碎片(1055)失败，跳过碎片检查");
        }

        // 活力校验（仅当有活力数据且 pass_vit>0）
        if params.pass_vit > 0 {
            if let Some((now_vit, max_vit)) = fetch_vit(client) {
                if now_vit < params.pass_vit {
                    logger.log("star_prep", "warn", &format!("活力 {now_vit}/{max_vit} < 需求 {}", params.pass_vit));
                    if !params.use_fruit {
                        stopped = format!("活力不足({now_vit}<{}) 且未勾选吃活力果", params.pass_vit);
                        break;
                    }
                    let mut fruit_ok = false;
                    for i in 0..FRUIT_TRY_MAX {
                        if use_fruit(client, logger).await {
                            fruit_ok = true;
                            logger.log("star_prep", "info", &format!("已请求吃活力果({}/{}), 等 {FRUIT_TRY_INTERVAL}s 恢复", i + 1, FRUIT_TRY_MAX));
                            tokio::time::sleep(std::time::Duration::from_secs_f64(FRUIT_TRY_INTERVAL)).await;
                            if let Some((v2, _)) = fetch_vit(client) {
                                if v2 >= params.pass_vit {
                                    fruit_ok = true;
                                    break;
                                }
                            }
                        } else {
                            break;
                        }
                    }
                    if !fruit_ok {
                        stopped = format!("活力不足且活力果吃满 {FRUIT_TRY_MAX} 次仍不足");
                        break;
                    }
                }
            } else {
                logger.log("star_prep", "warn", "未收到体力(530 type=8)推送，跳过活力校验");
            }
        }

        // ENTER → LOAD → (dry) EXIT
        match run_round(client, logger, params, rounds + 1).await {
            Ok(()) => {
                rounds += 1;
                consec_fail = 0;
                let line = format!("[星魂石] 第 {rounds} 轮完成 | {}", stone_line(&stones));
                logger.log("star_round", "success", &line);
                progress_cb(line);
            }
            Err(reason) => {
                consec_fail += 1;
                logger.log("star_round", "error", &format!("第 {} 轮失败: {reason}", rounds + 1));
                // 错误码 12 = 次数用尽 → 停止；连续 2 次失败 → 停止
                if reason.contains("次数用完") {
                    stopped = "每天进入次数用完(28721=12)".to_string();
                    break;
                }
                if reason.contains("活力不足") && !params.use_fruit {
                    stopped = reason.clone();
                    break;
                }
                if consec_fail >= 2 {
                    stopped = format!("连续 {consec_fail} 次进本失败：{reason}");
                    break;
                }
                progress_cb(format!("[星魂石] 第 {} 轮失败({reason})，重试", rounds + 1));
            }
        }
    }

    let cost = started.elapsed().as_secs() as i64;
    let line = format!("[星魂石] 停止：{stopped} | 共完成 {rounds} 轮 | 耗时 {cost}s | {}", stone_line(&stones));
    logger.log("star_farm_done", if rounds > 0 { "success" } else { "warn" }, &line);
    progress_cb(line.clone());

    json!({
        "rounds": rounds,
        "stones": stones,
        "remain_counts": finish_count,
        "last_pass_id": PASS_ID,
        "stopped_reason": stopped,
        "elapsed_sec": cost,
    })
}

fn stone_line(stones: &[i32]) -> String {
    let names = ["地", "水", "火", "风", "暗", "电", "冰"];
    if stones.len() >= 7 {
        format!("碎片 {}", names.iter().zip(stones.iter()).map(|(n, v)| format!("{n}{v}")).collect::<Vec<_>>().join(" "))
    } else {
        "碎片 <未读取>".to_string()
    }
}
