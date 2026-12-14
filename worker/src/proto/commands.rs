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

pub fn animal_set_prod(pond_id: u32, egg_spec_id: u32) -> Vec<u8> {
    build_body(cmd::ANIMAL_SET_PROD, &[u32_(pond_id), u32_(egg_spec_id)].concat())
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
