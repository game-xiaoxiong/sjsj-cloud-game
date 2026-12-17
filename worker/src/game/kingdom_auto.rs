//! 城池维护：最高已解锁档采集、低档蛋优先、120次保底保护、到期自动检查。
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use serde_json::json;
use tokio::sync::mpsc;
use crate::common::TaskLogger;
use crate::proto::client::{GameClient, Listener, Packet};
use crate::proto::{commands, reader::Reader};
use super::kingdom_data::{self as data, Config, KingdomSnapshot, Pity};

const PONDS: [i16; 2] = [103, 104];

// 发送前订阅；返回、超时、取消时全部解除监听。
struct Reply<'a> {
    client: &'a GameClient, cmd: u16, tx: Listener,
    rx: mpsc::UnboundedReceiver<Packet>,
}
impl<'a> Reply<'a> {
    fn new(client: &'a GameClient, cmd: u16) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        client.on(cmd, tx.clone());
        Self { client, cmd, tx, rx }
    }
}
impl Drop for Reply<'_> {
    fn drop(&mut self) { self.client.off(self.cmd, &self.tx); }
}
async fn request(client: &GameClient, body: Vec<u8>, response: u16) -> Result<Vec<u8>, String> {
    let mut reply = Reply::new(client, response);
    client.send(&body).await.map_err(|e| format!("发送失败：{e}"))?;
    tokio::time::timeout(Duration::from_secs(8), reply.rx.recv()).await
        .map_err(|_| format!("等待 {response} 超时；结果未确认，停止重复发送"))?
        .map(|p| p.payload).ok_or_else(|| "回包通道关闭".into())
}
fn time(ts: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(ts, 0).single()
        .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_else(|| ts.to_string())
}
fn report(logger: &TaskLogger, cb: &mut (impl FnMut(String) + Send), level: &str, text: impl AsRef<str>) {
    let line = format!("[{}] [城池维护] {}", time(crate::common::now_ts()), text.as_ref());
    logger.log("kingdom_auto", level, &line);
    cb(line);
}
fn error_msg(code: i32) -> String {
    match code {
        -5 => "尚未创建城池", -9 => "生产建筑不符", -10 => "建筑不存在",
        -11 => "无法采集", -12 => "建筑等级不足", -13 => "正在生产或孵化",
        -14 => "尚未完成或项目不存在", -15 => "资源已满", -16 => "资源不足",
        -17 => "仓库容量不足", _ => return format!("返回码 {code}"),
    }.into()
}
async fn snapshot(client: &GameClient, player_id: u32) -> Result<KingdomSnapshot, String> {
    let p = request(client, commands::kingdom_all_data(player_id), 30467).await?;
    let snap = data::parse_kingdom(&p)?;
    if player_id != 0 && player_id != snap.player_id { return Err("城池回包角色不匹配".into()); }
    Ok(snap)
}
#[derive(Default)]
struct PityTracker { value: Option<Pity>, revision: u64 }
impl PityTracker {
    fn refresh(&mut self, client: &GameClient) -> Result<(), String> {
        let mut packets: Vec<_> = [30603, 30606].into_iter()
            .filter_map(|cmd| client.last_packet_with_revision(cmd).map(|(seq, p)| (seq, cmd, p)))
            .filter(|(seq, _, _)| *seq > self.revision).collect();
        packets.sort_by_key(|(seq, _, _)| *seq);
        for (seq, cmd, p) in packets {
            let value = if cmd == 30606 { Some(data::parse_pity(&p)?) }
                else if Reader::new(&p).i32()? == 0 { Some(data::parse_hatch_result(&p)?.pity) }
                else { None };
            if let Some(value) = value { self.value = Some(value); }
            self.revision = seq;
        }
        Ok(())
    }
}
#[derive(Default)]
struct Totals { rounds: i32, collected: i32, planted: i32, hatched: i32, opened: i32 }

#[allow(clippy::too_many_arguments)]
async fn cycle(
    client: &GameClient, logger: &TaskLogger, cfg: &Config, player_id: u32,
    collect: bool, hatch: bool, interval: i64, pity: &mut PityTracker,
    totals: &mut Totals, cancel: &AtomicBool, cb: &mut (impl FnMut(String) + Send),
) -> Result<i64, String> {
    let mut snap = snapshot(client, player_id).await?;
    let pid = snap.player_id;
    if pid == 0 { return Err("城池未返回有效角色ID".into()); }
    totals.rounds += 1;
    if collect {
        for bid in [2, 3] {
            let level = snap.levels.get(&bid).copied().unwrap_or(0);
            let Some(option) = cfg.highest_farm(bid, level) else {
                report(logger, cb, "warn", format!("建筑{bid}尚无可用采集档位（等级{level}）"));
                continue;
            };
            // 空位可能不出现在服务器稀疏列表中；按建筑等级配置展开全部已解锁格。
            for index in 1..=cfg.slots(bid, level) {
                if cancel.load(Ordering::Relaxed) { return Ok(crate::common::now_ts()); }
                let cell = snap.farms.get(&bid).and_then(|c| c.get(&index)).cloned().unwrap_or_default();
                if cell.farm_id != 0 && cell.ready_ts > crate::common::now_ts() { continue; }
                if cell.farm_id != 0 {
                    report(logger, cb, "info", format!("收取建筑{bid}第{index}格，计划完成时间 {}", time(cell.ready_ts)));
                    let p = request(client, commands::kingdom_retrive_product(bid as i32, index as i32), 30473).await?;
                    let code = Reader::new(&p).i32()?;
                    if code != 1 {
                        report(logger, cb, "warn", format!("第{index}格收取失败：{}，保留当前生产", error_msg(code)));
                        continue;
                    }
                    totals.collected += 1;
                    report(logger, cb, "success", format!("建筑{bid}第{index}格收取成功"));
                    snap = snapshot(client, pid).await?;
                }
                if cancel.load(Ordering::Relaxed) { return Ok(crate::common::now_ts()); }
                if snap.farms.get(&bid).and_then(|c| c.get(&index)).is_some_and(|c| c.farm_id != 0) { continue; }
                report(logger, cb, "info", format!("第{index}格放置最高已解锁档「{}」（要求{}级，生产{}秒）", option.name, option.level, option.duration));
                let p = request(client, commands::kingdom_set_product(bid as i32, index as i32, option.id), 30471).await?;
                let code = Reader::new(&p).i32()?;
                if code != 1 {
                    report(logger, cb, "warn", format!("放置「{}」失败：{}", option.name, error_msg(code)));
                    continue;
                }
                totals.planted += 1;
                snap = snapshot(client, pid).await?;
                let finish = snap.farms.get(&bid).and_then(|c| c.get(&index)).map(|c| c.ready_ts).unwrap_or(0);
                if finish > 0 {
                    report(logger, cb, "success", format!("已放置「{}」，服务器完成时间 {}", option.name, time(finish)));
                } else {
                    report(logger, cb, "warn", "放置成功，完成时间尚未同步，下次检查重新读取");
                }
            }
        }
    }
    if hatch {
        pity.refresh(client)?;
        // 先逐个收完到期项目，读取每次收取返回的最新保底计数。
        for pond in PONDS {
            if cancel.load(Ordering::Relaxed) { return Ok(crate::common::now_ts()); }
            let Some(state) = snap.ponds.get(&pond).cloned() else { continue };
            if state.egg_id == 0 { continue; }
            if state.end_ts > crate::common::now_ts() {
                report(logger, cb, "info", format!("池{pond}孵化中，完成时间 {}", time(state.end_ts)));
                continue;
            }
            report(logger, cb, "info", format!("池{pond}已到期，收取蛋{}", state.egg_id));
            let p = request(client, commands::animal_retrieve(pond as u32), 30603).await?;
            let code = Reader::new(&p).i32()?;
            if code != 0 {
                report(logger, cb, "warn", format!("池{pond}收取失败：{}，不放新蛋", if code == 1 { "异兽背包已满".into() } else { error_msg(code) }));
                continue;
            }
            let result = data::parse_hatch_result(&p)?;
            pity.refresh(client)?;
            totals.opened += 1;
            report(logger, cb, "success", format!("池{pond}收取成功：蛋{} → 异兽{}，资质{}；橙色{}/40、完美{}/120",
                result.egg_id, result.beast_id, result.quality, result.pity.orange, result.pity.perfect));
            snap = snapshot(client, pid).await?;
        }
        for pond in PONDS {
            if cancel.load(Ordering::Relaxed) { return Ok(crate::common::now_ts()); }
            if snap.levels.get(&pond).copied().unwrap_or(0) <= 0 { continue; }
            if !matches!(snap.ponds.get(&pond), Some(p) if p.egg_id == 0) { continue; }
            let p = request(client, commands::animal_bag_all(), 1181).await?;
            let bag = data::parse_egg_bag(&p)?;
            if cancel.load(Ordering::Relaxed) { return Ok(crate::common::now_ts()); }
            pity.refresh(client)?;
            let Some(current) = pity.value else {
                report(logger, cb, "warn", "未收到有效120次保底计数，暂停放蛋，继续采集和到期检查");
                break;
            };
            let pending = snap.ponds.values().filter(|p| p.egg_id > 0).count();
            if data::wait_for_pending(current, pending) {
                report(logger, cb, "info", format!("完美{}/120，另有{pending}枚在池中；临近保底，等收取并更新计数后再放", current.perfect));
                break;
            }
            let Some(egg) = data::choose_egg(&bag, cfg, current) else {
                report(logger, cb, "info", "背包暂无可孵化异兽蛋，等待下次检查");
                break;
            };
            let info = cfg.egg(egg.item_id).unwrap();
            let reason = if current.perfect >= 119 { "120次保底保护：选背包最高档" } else { "日常孵化：从低档到高档" };
            report(logger, cb, "info", format!("{reason}；完美{}/120，池{pond}放「{}」（品质{}，槽位{}，库存{}）",
                current.perfect, info.name, info.quality, egg.index, egg.num));
            let p = request(client, commands::animal_set_prod(pond as u32, egg.index), 30601).await?;
            let code = Reader::new(&p).i32()?;
            if code != 0 {
                report(logger, cb, "warn", format!("池{pond}放蛋失败：{}；保底位不降级使用低档蛋", if code == 1 { "蛋不足".into() } else { error_msg(code) }));
                break;
            }
            // 30601后3个int是蛋ID、产物ID、品质，完成时间必须读城池快照。
            totals.hatched += 1;
            snap = snapshot(client, pid).await?;
            pity.refresh(client)?;
            let state = snap.ponds.get(&pond).ok_or("放蛋后缺少池状态")?;
            if state.egg_id == 0 { return Err("放蛋成功但池状态未同步，停止继续放置，请刷新检查".into()); }
            report(logger, cb, "success", format!("池{pond}已孵化「{}」，服务器完成时间 {}，届时自动收取补放", info.name, time(state.end_ts)));
        }
    }
    Ok(data::next_check(&snap, crate::common::now_ts(), collect, hatch, interval))
}

async fn wait_until(next: i64, deadline: Option<Instant>, cancel: &AtomicBool,
                    logger: &TaskLogger, cb: &mut (impl FnMut(String) + Send)) {
    let mut heartbeat = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) || deadline.is_some_and(|d| Instant::now() >= d)
            || crate::common::now_ts() >= next { break; }
        tokio::time::sleep(Duration::from_secs(1)).await;
        if heartbeat.elapsed() >= Duration::from_secs(30) {
            report(logger, cb, "info", format!("检查任务运行中，下次检查 {}", time(next)));
            heartbeat = Instant::now();
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn run_kingdom_auto(
    client: &GameClient, logger: &TaskLogger, collect: bool, hatch: bool,
    max_rounds: i32, max_duration: f64, min_interval: f64, player_id: u32,
    cancel: &AtomicBool, mut progress_cb: impl FnMut(String) + Send,
) -> serde_json::Value {
    let started = Instant::now();
    let mut totals = Totals::default();
    let mut pity = PityTracker::default();
    let mut failed = false;
    if !min_interval.is_finite() || !(1.0..=60.0).contains(&min_interval)
        || !max_duration.is_finite() || !(0.0..=31_536_000.0).contains(&max_duration)
        || !(0..=10000).contains(&max_rounds) || (!collect && !hatch) {
        return json!({"failed": true, "summary": "维护参数不合法"});
    }
    let deadline = (max_duration > 0.0).then(|| started + Duration::from_secs_f64(max_duration));
    let cfg = match Config::load() {
        Ok(cfg) => cfg, Err(e) => return json!({"failed": true, "summary": e}),
    };
    report(logger, &mut progress_cb, "info", "检查任务开启：肉/石最高已解锁档；低档蛋优先，120次保底使用最高档；每次操作确认后记录");
    let summary = loop {
        if cancel.load(Ordering::Relaxed) { break "用户停止维护".to_string(); }
        if max_rounds > 0 && totals.rounds >= max_rounds { break format!("完成{}轮检查", totals.rounds); }
        if deadline.is_some_and(|d| Instant::now() >= d) { break "达到维护时长上限".to_string(); }
        if !client.connected() { failed = true; break "游戏连接断开，停止检查；重连后可再次开启".to_string(); }
        match cycle(client, logger, &cfg, player_id, collect, hatch, min_interval.ceil() as i64,
                    &mut pity, &mut totals, cancel, &mut progress_cb).await {
            Ok(next) => {
                if max_rounds > 0 && totals.rounds >= max_rounds { continue; }
                report(logger, &mut progress_cb, "info", format!("第{}轮检查完成：收取{}、补放{}、开蛋{}、孵蛋{}；下次检查 {}",
                    totals.rounds, totals.collected, totals.planted, totals.opened, totals.hatched, time(next)));
                wait_until(next, deadline, cancel, logger, &mut progress_cb).await;
            }
            Err(e) => { failed = true; break e; }
        }
    };
    report(logger, &mut progress_cb, if failed { "error" } else { "info" }, format!("检查任务停止：{summary}"));
    json!({"failed": failed, "rounds": totals.rounds, "collected": totals.collected,
        "planted": totals.planted, "hatched": totals.hatched, "opened": totals.opened,
        "perfect_count": pity.value.map(|p| p.perfect),
        "duration": started.elapsed().as_secs(), "summary": summary})
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn immediate_reply_is_received() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            let (mut socket, _) = server.accept().await.unwrap();
            loop {
                let n = socket.read_u32_le().await.unwrap() as usize;
                let mut b = vec![0; n - 4];
                socket.read_exact(&mut b).await.unwrap();
                if u16::from_le_bytes([b[0], b[1]]) == 30470 {
                    let body = crate::proto::codec::build_body(30471, &1i32.to_le_bytes());
                    socket.write_all(&crate::proto::codec::encode_plain_frame(&body)).await.unwrap();
                    break;
                }
            }
        });
        let client = GameClient::new("127.0.0.1", port, false);
        client.connect().await.unwrap();
        let p = request(&client, commands::kingdom_set_product(2, 1, 103), 30471).await.unwrap();
        assert_eq!(p, 1i32.to_le_bytes());
        client.close().await;
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_wait_returns_immediately() {
        let cancel = AtomicBool::new(true);
        let logger = TaskLogger::new(1, "test");
        wait_until(crate::common::now_ts() + 18000, None, &cancel, &logger, &mut |_| {}).await;
    }

    #[test]
    fn pity_uses_packet_order_including_identical_pushes_and_prior_collections() {
        let client = GameClient::new("127.0.0.1", 1, false);
        let mut tracker = PityTracker::default();
        client.set_last_packet(30606, &ints(&[0, 119, 0, 0]));
        tracker.refresh(&client).unwrap();
        assert_eq!(tracker.value.unwrap().perfect, 119);
        client.set_last_packet(30603, &ints(&[0, 610007, 620011, 20000, 0, 0]));
        tracker.refresh(&client).unwrap();
        assert_eq!(tracker.value.unwrap().perfect, 0);
        let mut restarted = PityTracker::default();
        restarted.refresh(&client).unwrap();
        assert_eq!(restarted.value.unwrap().perfect, 0);
        // 最新推送即使与更早的30606完全相同，也必须覆盖收取回包。
        client.set_last_packet(30606, &ints(&[0, 119, 0, 0]));
        tracker.refresh(&client).unwrap();
        assert_eq!(tracker.value.unwrap().perfect, 119);
    }

    fn ints(v: &[i32]) -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() }
    fn town(stone: i32, meat: i32, pond1: i32, pond2: i32) -> Vec<u8> {
        let now = crate::common::now_ts() as i32;
        let mut p = ints(&[1, 42, 0, 5]);
        p.extend(1i16.to_le_bytes()); p.extend(20i16.to_le_bytes());
        for (bid, product) in [(2i16, stone), (3i16, meat)] {
            p.extend(bid.to_le_bytes()); p.extend(13i16.to_le_bytes());
            if product == 0 { p.extend(ints(&[0])); } // 空格不在列表中。
            else {
                p.extend(ints(&[1])); p.extend(1i16.to_le_bytes());
                p.extend(ints(&[product, if [103, 3].contains(&product) { now + 3600 } else { now - 1 }]));
            }
        }
        for (bid, egg) in [(103i16, pond1), (104i16, pond2)] {
            p.extend(bid.to_le_bytes()); p.extend(5i16.to_le_bytes());
            p.extend(ints(&[egg.abs(), if egg == 0 { 0 } else if egg < 0 { now - 1 } else { now + 18000 }, 0, 0, 0]));
        }
        p
    }
    fn bag(low_count: i32, high_count: i32) -> Vec<u8> {
        let mut p = ints(&[300, 2]);
        for (index, id, num) in [(5, 610001, low_count), (9, 610007, high_count)] {
            p.extend(ints(&[index])); p.extend(0u16.to_le_bytes());
            p.extend(ints(&[id, num, 0, 1]));
        }
        p
    }
    type Step = (Vec<u8>, u16, Vec<u8>);

    async fn scripted_cycle(steps: Vec<Step>, perfect: Option<i32>, collect: bool, hatch: bool) -> (Totals, Vec<String>) {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            let (mut socket, _) = server.accept().await.unwrap();
            for (expected, response, payload) in steps {
                loop {
                    let n = socket.read_u32_le().await.unwrap() as usize;
                    assert!((6..=4096).contains(&n));
                    let mut b = vec![0; n - 4];
                    socket.read_exact(&mut b).await.unwrap();
                    let cmd = u16::from_le_bytes([b[0], b[1]]);
                    if [36874, 36878].contains(&cmd) { continue; }
                    assert_eq!(b, expected, "请求与预期不符，协议{cmd}");
                    let body = crate::proto::codec::build_body(response, &payload);
                    socket.write_all(&crate::proto::codec::encode_plain_frame(&body)).await.unwrap();
                    break;
                }
            }
        });
        let client = GameClient::new("127.0.0.1", port, false);
        client.connect().await.unwrap();
        if let Some(count) = perfect { client.set_last_packet(30606, &ints(&[0, count, 0, 0])); }
        let logger = TaskLogger::new(42, "offline-test");
        let mut cfg = Config::load().unwrap();
        // 缩减到每个建筑1格，生产/孵蛋元数据仍使用真实导出配置。
        for s in &mut cfg.farm_slots { s.count = 1; }
        let mut totals = Totals::default();
        let mut lines = Vec::new();
        cycle(&client, &logger, &cfg, 0, collect, hatch, 3, &mut PityTracker::default(),
            &mut totals, &AtomicBool::new(false), &mut |m| lines.push(m)).await.unwrap();
        client.close().await;
        handle.await.unwrap();
        (totals, lines)
    }

    #[tokio::test]
    async fn harvest_then_immediately_refill_highest_unlocked_stone_and_meat() {
        let steps = vec![
            (commands::kingdom_all_data(0), 30467, town(102, 2, 0, 0)),
            (commands::kingdom_retrive_product(2, 1), 30473, ints(&[1])),
            (commands::kingdom_all_data(42), 30467, town(0, 2, 0, 0)),
            (commands::kingdom_set_product(2, 1, 103), 30471, ints(&[1, 42])),
            (commands::kingdom_all_data(42), 30467, town(103, 2, 0, 0)),
            (commands::kingdom_retrive_product(3, 1), 30473, ints(&[1])),
            (commands::kingdom_all_data(42), 30467, town(103, 0, 0, 0)),
            (commands::kingdom_set_product(3, 1, 3), 30471, ints(&[1, 42])),
            (commands::kingdom_all_data(42), 30467, town(103, 3, 0, 0)),
        ];
        let (t, logs) = scripted_cycle(steps, None, true, false).await;
        assert_eq!((t.collected, t.planted), (2, 2));
        assert!(logs.iter().any(|l| l.contains("大理石")));
        assert!(logs.iter().any(|l| l.contains("小肥羊")));
    }

    #[tokio::test]
    async fn failed_harvest_never_refills_or_counts_success() {
        let (t, logs) = scripted_cycle(vec![
            (commands::kingdom_all_data(0), 30467, town(102, 3, 0, 0)),
            (commands::kingdom_retrive_product(2, 1), 30473, ints(&[-15])),
        ], None, true, false).await;
        assert_eq!((t.collected, t.planted), (0, 0));
        assert!(logs.iter().any(|l| l.contains("资源已满")));
    }

    #[tokio::test]
    async fn same_low_grade_stack_can_fill_both_ponds() {
        let (t, _) = scripted_cycle(vec![
            (commands::kingdom_all_data(0), 30467, town(103, 3, 0, 0)),
            (commands::animal_bag_all(), 1181, bag(2, 1)),
            (commands::animal_set_prod(103, 5), 30601, ints(&[0, 610001, 620011, 1000])),
            (commands::kingdom_all_data(42), 30467, town(103, 3, 610001, 0)),
            (commands::animal_bag_all(), 1181, bag(1, 1)),
            (commands::animal_set_prod(104, 5), 30601, ints(&[0, 610001, 620011, 1000])),
            (commands::kingdom_all_data(42), 30467, town(103, 3, 610001, 610001)),
        ], Some(0), false, true).await;
        assert_eq!(t.hatched, 2);
    }

    #[tokio::test]
    async fn guarantee_uses_highest_bag_index_and_blocks_second_pond() {
        let (t, logs) = scripted_cycle(vec![
            (commands::kingdom_all_data(0), 30467, town(103, 3, 0, 0)),
            (commands::animal_bag_all(), 1181, bag(2, 1)),
            (commands::animal_set_prod(103, 9), 30601, ints(&[0, 610007, 620011, 20000])),
            (commands::kingdom_all_data(42), 30467, town(103, 3, 610007, 0)),
            (commands::animal_bag_all(), 1181, bag(2, 0)),
        ], Some(119), false, true).await;
        assert_eq!(t.hatched, 1);
        assert!(logs.iter().any(|l| l.contains("120次保底保护")));
    }

    #[tokio::test]
    async fn missing_pity_never_places_an_egg() {
        let (t, logs) = scripted_cycle(vec![
            (commands::kingdom_all_data(0), 30467, town(103, 3, 0, 0)),
            (commands::animal_bag_all(), 1181, bag(2, 1)),
        ], None, false, true).await;
        assert_eq!(t.hatched, 0);
        assert!(logs.iter().any(|l| l.contains("暂停放蛋")));
    }

    #[tokio::test]
    async fn successful_collection_refreshes_pity_and_resumes_low_grade_order() {
        let (t, logs) = scripted_cycle(vec![
            (commands::kingdom_all_data(0), 30467, town(103, 3, -610007, 0)),
            (commands::animal_retrieve(103), 30603, ints(&[0, 610007, 620011, 20000, 0, 0])),
            (commands::kingdom_all_data(42), 30467, town(103, 3, 0, 0)),
            (commands::animal_bag_all(), 1181, bag(2, 1)),
            (commands::animal_set_prod(103, 5), 30601, ints(&[0, 610001, 620011, 1000])),
            (commands::kingdom_all_data(42), 30467, town(103, 3, 610001, 0)),
            (commands::animal_bag_all(), 1181, bag(1, 1)),
            (commands::animal_set_prod(104, 5), 30601, ints(&[0, 610001, 620011, 1000])),
            (commands::kingdom_all_data(42), 30467, town(103, 3, 610001, 610001)),
        ], Some(119), false, true).await;
        assert_eq!((t.opened, t.hatched), (1, 2));
        assert!(logs.iter().any(|l| l.contains("完美0/120")));
    }
}
