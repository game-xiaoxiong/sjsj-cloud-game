//! 协议命令构造器（1:1 移植 commands.py；字段顺序严格对照 sj-source 各 Send 类）。
//! 所有多字节小端；writeUTF = u16 长度 + UTF-8 字节。
use super::codec::build_body;

fn u8_(v: u8) -> Vec<u8> { vec![v] }
fn u16_(v: u16) -> Vec<u8> { v.to_le_bytes().to_vec() }
fn u32_(v: u32) -> Vec<u8> { v.to_le_bytes().to_vec() }
fn i32_(v: i32) -> Vec<u8> { v.to_le_bytes().to_vec() }
fn utf(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = (b.len() as u16).to_le_bytes().to_vec();
    out.extend_from_slice(b);
    out
}

// ===========================================================================
// 协议号常量（对照 config.py）
// ===========================================================================
pub mod cmd {
    pub const GODCATCH_DATA: u16 = 1128;
    pub const GODCATCH_DATA_RET: u16 = 1129;
    pub const GODCATCH_ENTER: u16 = 1130;
    pub const GODCATCH_ENTER_RET: u16 = 1131;
    pub const GODCATCH_CATCH: u16 = 1132;
    pub const GODCATCH_CATCH_RET: u16 = 1133;
    pub const GODCATCH_BUY_POWER: u16 = 1134;
    pub const GODCATCH_APPRAISAL: u16 = 1136;
    pub const GOODS_GET_INFO: u16 = 1024;
    pub const GOODS_REQUEST_ALL: u16 = 1067;
    pub const GOODS_ALL_INFO: u16 = 1068;
    pub const KINGDOM_ALL_DATA: u16 = 30466;
    pub const KINGDOM_ALL_DATA_RET: u16 = 30467;
    pub const KINGDOM_SET_PROD: u16 = 30470;
    pub const KINGDOM_RETRIVE_PRODUCT: u16 = 30472;
    pub const ANIMAL_BAG_ALL: u16 = 1180;
    pub const ANIMAL_BAG_ALL_RET: u16 = 1181;
    pub const ANIMAL_SET_PROD: u16 = 30600;
    pub const ANIMAL_SET_PROD_RET: u16 = 30601;
    pub const ANIMAL_RETRIVE: u16 = 30602;
    pub const ANIMAL_RETRIVE_RET: u16 = 30603;
    pub const LOGON_LOGIN_VERIFY: u16 = 2313;
    pub const LOGON_SELECT_SERVER: u16 = 521;
    pub const LOGON_LOGIN_GAME: u16 = 523;
    pub const LOGON_JOIN_GAME: u16 = 266;
    pub const LOGON_PING: u16 = 36874;
    pub const LOGON_PING_TIME: u16 = 36878;
    pub const BONFIRE_COOK_DRINK_REWARD: u16 = 9004;
    pub const BONFIRE_ANSWER_DATA: u16 = 9006;
    pub const BONFIRE_ANSWER_DATA_RET: u16 = 9007;
    pub const BONFIRE_ANSWER_SELECT: u16 = 9008;
    pub const BONFIRE_QUESTION_ANSWER_RET: u16 = 9009;
    pub const BONFIRE_ANSWER_RANK: u16 = 9010;

    // ===== 副本/场景/战斗（星魂石 160121 链路；字段对照 sjsj-client-source 各 Send 类）=====
    // room
    pub const ROOM_CREATE: u16 = 28672;            // C 建房: utf 密码 + i32 房间类型 + utf 房名
    pub const ROOM_CREATE_RET: u16 = 28673;        // S 建房结果: i8 ok + (i32 sceneID,i32 roomType,utf 名)
    pub const ROOM_PREPARE_LOAD: u16 = 5455;       // C 请求进本加载
    pub const ROOM_PREPARE_LOAD_RET: u16 = 5456;   // S 加载准备
    pub const ROOM_LOADING_DONE: u16 = 5457;       // C 资源加载完成
    pub const ROOM_LOADING_DONE_RET: u16 = 5458;   // S 全员加载结果: i8(0=ok)
    pub const ROOM_START_ADVENTURE: u16 = 28720;   // C 房主开始远航
    pub const ROOM_START_ADVENTURE_RET: u16 = 28721;// S 开始结果: i8(0=成功,2 未开,3 活力,4 等级,5..,12 次数,31 阵容,32 重复)
    pub const ROOM_CHANGE_READY: u16 = 28680;      // C 改变准备状态: u8
    // pass
    pub const PASS_GET_LIST: u16 = 5376;           // C 查副本次数
    pub const PASS_GET_LIST_RET: u16 = 5377;       // S: u32 N, N×(i32 passId,i32 finishCount,u32 finishTime)
    pub const PASS_SEND_REWARD: u16 = 5388;        // C 翻牌: u32 index
    pub const PASS_GET_REWARD: u16 = 5398;         // C 关闭/领奖
    pub const PASS_REVIVE: u16 = 5381;             // C 复活(用道具): i32 bagIndex
    pub const PASS_RESULT: u16 = 5387;             // S 副本结果: i8(0=失败)+REWARD_DATA
    pub const PASS_SELF_DEATH: u16 = 5394;         // S 死亡: i16(1=已复活一次)
    pub const PASS_INIT: u16 = 5395;               // S 副本初始数据
    pub const PASS_NEXT_SCENE_FAIL: u16 = 5587;    // S 过图失败: i16 reason
    pub const PASS_SYNC_AI: u16 = 807;             // S 怪物 AI 状态: i32 monsterId + i8 state
    // map
    pub const MAP_NEXT_SCENE: u16 = 5380;          // C 进入下一场景: i32 targetMapId
    pub const MAP_LEAVE_INSTANCE: u16 = 5392;      // C 退出副本: u8(1)
    pub const MAP_NTF_TELEPORT: u16 = 793;         // S 切图: u32 mapId + u32 x + u32 y
    pub const MAP_SHOW_TRANSPORT: u16 = 28724;     // S 传送门出现: i32 transportId
    // game
    pub const GAME_MOVEMENT: u16 = 769;            // C 移动: i32 x,y,i16 h,i32 speed,speedY,dir,panelDir,actID,u8 flag
    pub const GAME_SYNC_COUNT: u16 = 530;          // S 计数: i32 kind,i32 value,i32 max (kind8=活力 nowVit/maxVit)
    pub const GAME_ROLE_LIST: u16 = 805;           // S 场景角色列表
    pub const GAME_FORCE_SYNC_POS: u16 = 795;      // S 强制拉正: u32 id,i16 x,y,h,speed,speedY
    pub const GAME_MONSTER_LIST: u16 = 791;        // S 怪物列表
    pub const GAME_MONSTER_ENTER: u16 = 775;       // S 怪物进场
    pub const GAME_MONSTER_MOVE: u16 = 781;        // S 怪物移动
    pub const GAME_MONSTER_LEAVE: u16 = 784;       // S 怪物离场
    pub const GAME_ATTRIBUTE: u16 = 1281;          // S 属性同步
    pub const GAME_ATTRIBUTE2: u16 = 1292;         // S 属性同步
    pub const GAME_ATTACK_RESULT: u16 = 36865;     // S 攻击结果(伤害/finalHP)
    // fight
    pub const FIGHT_PLAY_THROW: u16 = 1282;        // C 释放技能
    pub const FIGHT_PLAYER_ATTACK: u16 = 36864;    // C 命中候选(≤20)
    pub const FIGHT_FLY_HIT: u16 = 1304;           // C 子弹命中候选
    pub const FIGHT_RELEASE_END: u16 = 1320;       // C 蓄力释放结算
    // orbment / goods
    pub const ORBMENT_BAG: u16 = 1054;             // C 读星魂碎片
    pub const ORBMENT_BAG_RET: u16 = 1055;         // S: i32 resolveTimes,u32 N,N×(i32 itemId,i32 count)
    pub const GOODS_USE_RENEW: u16 = 1031;         // C 吃活力果: i16 index[,i32 n,...]
    // adventure
    pub const ADVENTURE_FINISH: u16 = 5451;        // S 冒险评价
    pub const ADVENTURE_AI_START: u16 = 5459;      // C 剧情 AIOpen 请求
}

// ===========================================================================
// 魂器捕捉 godcatch
// ===========================================================================
pub fn godcatch_data() -> Vec<u8> { build_body(cmd::GODCATCH_DATA, &[]) }

pub fn godcatch_enter(soul_id: u32, catch_type: u32) -> Vec<u8> {
    build_body(cmd::GODCATCH_ENTER, &[u32_(soul_id), u32_(catch_type)].concat())
}

pub fn godcatch_catch(quality_type: u32) -> Vec<u8> {
    build_body(cmd::GODCATCH_CATCH, &u32_(quality_type))
}

pub fn godcatch_buy_power() -> Vec<u8> { build_body(cmd::GODCATCH_BUY_POWER, &[]) }

// ===========================================================================
// 背包 goods
// ===========================================================================
pub fn goods_get_info(category: u16) -> Vec<u8> {
    build_body(cmd::GOODS_GET_INFO, &u16_(category))
}

pub fn goods_request_all() -> Vec<u8> { build_body(cmd::GOODS_REQUEST_ALL, &[]) }

// ===========================================================================
// 煮酒答题 bonFire
// ===========================================================================
pub fn bonfire_start() -> Vec<u8> {
    build_body(cmd::BONFIRE_ANSWER_SELECT, &[i32_(1), i32_(0)].concat())
}

pub fn bonfire_answer(selected: i32) -> Vec<u8> {
    build_body(cmd::BONFIRE_ANSWER_SELECT, &[i32_(0), i32_(selected)].concat())
}

pub fn bonfire_answer_data() -> Vec<u8> { build_body(cmd::BONFIRE_ANSWER_DATA, &[]) }

// ===========================================================================
// 城池 kingdom / 异兽营 animalCamp
// ===========================================================================
pub fn kingdom_all_data(player_id: u32) -> Vec<u8> {
    build_body(cmd::KINGDOM_ALL_DATA, &u32_(player_id))
}

pub fn kingdom_retrive_product(building_id: i32, index: i32) -> Vec<u8> {
    build_body(cmd::KINGDOM_RETRIVE_PRODUCT, &[i32_(building_id), i32_(index)].concat())
}

pub fn kingdom_set_product(building_id: i32, index: i32, farm_id: i32) -> Vec<u8> {
    build_body(cmd::KINGDOM_SET_PROD, &[i32_(building_id), i32_(index), i32_(farm_id)].concat())
}

pub fn animal_bag_all() -> Vec<u8> { build_body(cmd::ANIMAL_BAG_ALL, &[]) }

/// egg_bag_index 为异兽背包槽位（AnimalCampEggUpgradePanel.m_prop.specId），不是道具ID。
pub fn animal_set_prod(pond_id: u32, egg_bag_index: u32) -> Vec<u8> {
    build_body(cmd::ANIMAL_SET_PROD, &[u32_(pond_id), u32_(egg_bag_index)].concat())
}

pub fn animal_retrieve(pond_id: u32) -> Vec<u8> {
    build_body(cmd::ANIMAL_RETRIVE, &u32_(pond_id))
}

// ===========================================================================
// 登录 logon / 选服
// ===========================================================================
pub fn logon_login_verify_platform(
    time_sec: u32, uid: i32, username: &str, sig: &str,
    fcm: i32, show: i32, time_str: &str, url: &str,
) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend(u32_(time_sec));
    p.extend(i32_(uid));
    p.extend(utf(username));
    p.extend(utf(sig));
    p.extend(i32_(fcm));
    p.extend(u32_(1));
    p.extend(i32_(show));
    p.extend(utf(time_str));
    p.extend(utf(url));
    p.extend(i32_(1));
    build_body(cmd::LOGON_LOGIN_VERIFY, &p)
}

pub fn logon_select_server(ip: &str, port: i32, line_id: i32) -> Vec<u8> {
    build_body(cmd::LOGON_SELECT_SERVER, &[utf(ip), i32_(port), i32_(line_id)].concat())
}

pub fn logon_login_game(username: &str, gameser_token: &str) -> Vec<u8> {
    build_body(cmd::LOGON_LOGIN_GAME, &[utf(username), utf(gameser_token)].concat())
}

pub fn logon_join_game() -> Vec<u8> { build_body(cmd::LOGON_JOIN_GAME, &[]) }

pub fn ping_time() -> Vec<u8> { build_body(cmd::LOGON_PING_TIME, &[]) }

pub fn ping_step(start_ping_time: i32, server_arrive: i32, ping_cnt: i32, now_ms: i64) -> Vec<u8> {
    build_body(cmd::LOGON_PING, &[
        i32_(start_ping_time),
        i32_(server_arrive),
        i32_(ping_cnt),
        i32_((now_ms % 10_000_000) as i32),
    ].concat())
}

// ===========================================================================
// 副本 / 场景 / 战斗（星魂石 160121 链路）
// 字段顺序严格对照 sjsj-client-source/main/scripts/scripts/net/protocol/{room,pass,map,game,fight,orbment,goods,adventure}/Send.as
// ===========================================================================

/// C 28672 建房：utf 密码 + i32 房间类型(=passId) + utf 房名。
pub fn room_create(room_type: i32, room_name: &str) -> Vec<u8> {
    build_body(cmd::ROOM_CREATE, &[utf(""), i32_(room_type), utf(room_name)].concat())
}

/// C 5455 请求进本加载。
pub fn room_prepare_load() -> Vec<u8> { build_body(cmd::ROOM_PREPARE_LOAD, &[]) }

/// C 5457 资源加载完成。
pub fn room_loading_done() -> Vec<u8> { build_body(cmd::ROOM_LOADING_DONE, &[]) }

/// C 28720 房主开始远航。
pub fn room_start_adventure() -> Vec<u8> { build_body(cmd::ROOM_START_ADVENTURE, &[]) }

/// C 28680 改变准备状态。
pub fn room_change_ready(state: u8) -> Vec<u8> {
    build_body(cmd::ROOM_CHANGE_READY, &u8_(state))
}

/// C 5376 查副本次数。
pub fn pass_get_list() -> Vec<u8> { build_body(cmd::PASS_GET_LIST, &[]) }

/// C 5388 翻牌（index=0 即客户端倒计时自动翻第一张免费牌）。
pub fn pass_send_reward(index: u32) -> Vec<u8> {
    build_body(cmd::PASS_SEND_REWARD, &u32_(index))
}

/// C 5398 关闭/领奖。
pub fn pass_get_reward() -> Vec<u8> { build_body(cmd::PASS_GET_REWARD, &[]) }

/// C 5381 复活（用背包道具，bag_index 为复活币下标）。
pub fn pass_revive(bag_index: i32) -> Vec<u8> {
    build_body(cmd::PASS_REVIVE, &i32_(bag_index))
}

/// C 5380 进入下一场景（参数为目标 mapId）。
pub fn map_next_scene(target_map_id: i32) -> Vec<u8> {
    build_body(cmd::MAP_NEXT_SCENE, &i32_(target_map_id))
}

/// C 5392 退出副本（kind=1）。
pub fn map_leave_instance(kind: u8) -> Vec<u8> {
    build_body(cmd::MAP_LEAVE_INSTANCE, &u8_(kind))
}

/// C 1031 吃活力果（writeShort index；坐标数组可选，这里不带）。
pub fn goods_use_renew(index: i16) -> Vec<u8> {
    build_body(cmd::GOODS_USE_RENEW, &index.to_le_bytes())
}

/// C 1054 读星魂碎片。
pub fn orbment_bag() -> Vec<u8> { build_body(cmd::ORBMENT_BAG, &[]) }

/// C 5459 剧情 AIOpen 请求（若服务器确实自动清怪则省去手动战斗）。
pub fn adventure_ai_start() -> Vec<u8> { build_body(cmd::ADVENTURE_AI_START, &[]) }

/// C 769 移动上报。
#[allow(clippy::too_many_arguments)]
pub fn game_movement(
    x: i32, y: i32, h: i16, speed: i32, speed_y: i32,
    dir: i32, panel_dir: i32, act_id: i32, flag: u8,
) -> Vec<u8> {
    build_body(cmd::GAME_MOVEMENT, &[
        i32_(x), i32_(y), h.to_le_bytes().to_vec(),
        i32_(speed), i32_(speed_y), i32_(dir), i32_(panel_dir), i32_(act_id),
        u8_(flag),
    ].concat())
}

/// C 1282 释放技能（非 type11/12/16 通用路径；pos_flag=0,a=b=c=0,double_hit=0,无子弹,WASD=false）。
#[allow(clippy::too_many_arguments)]
pub fn fight_play_throw(
    skill_id: u32, x: i32, y: i32, dir: u8, target_x: i32, target_y: i32,
    pos_flag: i32, a: i32, b: i32, c: i32, double_hit: i32,
) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend(u32_(skill_id));
    p.extend(i32_(x));
    p.extend(i32_(y));
    p.extend(u8_(dir));
    p.extend(i32_(target_x));
    p.extend(i32_(target_y));
    p.extend(i32_(pos_flag));
    p.extend(i32_(a));
    p.extend(i32_(b));
    p.extend(i32_(c));
    p.extend(i32_(double_hit));
    p.extend(i32_(0)); // 子弹数量
    for _ in 0..4 { p.push(0); } // WASD 键位布尔
    build_body(cmd::FIGHT_PLAY_THROW, &p)
}

/// 36864 命中候选条目：i32 id, i32 x, i32 y, i32 xRange, i32 yRange, i32 flag, i32 actID。
#[derive(Clone, Copy, Debug)]
pub struct AttackCandidate {
    pub id: i32,
    pub x: i32,
    pub y: i32,
    pub x_range: i32,
    pub y_range: i32,
    pub flag: i32,
    pub act_id: i32,
}

/// C 36864 命中候选上报（服务端复核）。
#[allow(clippy::too_many_arguments)]
pub fn fight_player_attack(
    target_x: i16, target_y: i16, target_h: i16, skill_id: u32,
    target_panel_dir: u8, double_hit: i32,
    candidates: &[AttackCandidate], object_ids: &[i32],
) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend(target_x.to_le_bytes());
    p.extend(target_y.to_le_bytes());
    p.extend(target_h.to_le_bytes());
    p.extend(u32_(skill_id));
    p.extend(u8_(target_panel_dir));
    p.extend(i32_(double_hit));
    let n = candidates.len().min(20) as u16;
    p.extend(n.to_le_bytes());
    for c in candidates.iter().take(n as usize) {
        p.extend(i32_(c.id));
        p.extend(i32_(c.x));
        p.extend(i32_(c.y));
        p.extend(i32_(c.x_range));
        p.extend(i32_(c.y_range));
        p.extend(i32_(c.flag));
        p.extend(i32_(c.act_id));
    }
    let m = object_ids.len().min((20 - n as usize) as usize) as u16;
    p.extend(m.to_le_bytes());
    for id in object_ids.iter().take(m as usize) {
        p.extend(i32_(*id));
    }
    build_body(cmd::FIGHT_PLAYER_ATTACK, &p)
}
