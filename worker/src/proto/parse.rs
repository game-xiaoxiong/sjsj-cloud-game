//! S→C 协议解析器（星魂石 160121 链路）。
//!
//! 字段布局全部对照 sjsj-client-source（真实客户端源码）各 CallbackReceiver：
//! - room/CallBackReceiver.as: onCreatRoom(28673) / onPrepareLoad(5456) / onOtherLoadCompleted(5458) / onStartAdventure(28721)
//! - pass/CallbackReceiver.as: getPassList(5377) / passResult(5387) / selfDeathInPass(5394) / receiveNextSceneFail(5587) / synAI(807)
//! - map/CallbackReceiver.as: ntfTeleport(793) / showTransport(28724)
//! - game/CallbackReceiver.as: onSyncCount(530)
//! - orbment/CallbackReceiver.as: onUpdateOrbmentBag(1055)
//! - adventure/CallBackReceiver.as: onAdventureFinish(5451)
//!
//! 战斗/场景类（805/791/775/781/784/795/1281/1292/36865/36866/5395）依赖 ByteArrayUtils 的嵌套
//! 读取器（readEnemyData/readPlayerSimpleData），布局未完全确定 → **依赖抓包金样本**，暂不在此实现。

use crate::proto::reader::Reader;

/// 28673 建房结果。
#[derive(Debug, Clone)]
pub struct RoomCreateRet {
    pub ok: bool,
    pub scene_id: i32,
    pub room_type: i32,
    pub room_name: String,
    /// 非 0 时的错误码（1 类型不存在 / 3 活力 / 4 武魂等级 …）
    pub error: i8,
}

/// 5377 副本次数条目。
#[derive(Debug, Clone, Copy)]
pub struct PassCount {
    pub pass_id: i32,
    pub finish_count: i32,
    pub finish_time: u32,
}

/// 1055 星魂碎片条目（itemId = 颜色×1000，地1000…冰7000）。
#[derive(Debug, Clone, Copy)]
pub struct OrbmentCount {
    pub item_id: i32,
    pub count: i32,
}

/// 解析 28673：i8 ok + (i32 sceneID, i32 roomType, utf 房名)。
pub fn room_create_ret(b: &[u8]) -> Result<RoomCreateRet, String> {
    let mut r = Reader::new(b);
    let ok = r.i8()?;
    let mut out = RoomCreateRet { ok: ok == 0, scene_id: 0, room_type: 0, room_name: String::new(), error: ok };
    if out.ok {
        out.scene_id = r.i32()?;
        out.room_type = r.i32()?;
        out.room_name = r.utf()?;
    }
    Ok(out)
}

/// 解析 5458：i8 result（0=全员加载成功）。
pub fn room_loading_done_ret(b: &[u8]) -> Result<i8, String> {
    Reader::new(b).i8()
}

/// 解析 28721：i8 result（0=成功；2 未到时间/3 活力/4 等级/5 ../12 次数/31 阵容/32 重复）。
pub fn room_start_adventure_ret(b: &[u8]) -> Result<i8, String> {
    Reader::new(b).i8()
}

/// 解析 5377：u32 N, N×(i32 passId, i32 finishCount, u32 finishTimeNum)。
pub fn pass_get_list_ret(b: &[u8]) -> Result<Vec<PassCount>, String> {
    let mut r = Reader::new(b);
    let n = r.u32()?;
    let mut out = Vec::with_capacity(n as usize);
    for _ in 0..n {
        out.push(PassCount { pass_id: r.i32()?, finish_count: r.i32()?, finish_time: r.u32()? });
    }
    Ok(out)
}

/// 解析 5387：i8 result（0=失败；≠0 后接 REWARD_DATA，布局需抓包确认，这里只取成功标志）。
pub fn pass_result_ret(b: &[u8]) -> Result<i8, String> {
    Reader::new(b).i8()
}

/// 解析 5394：i16 flag（1=已复活一次，不可再复）。
pub fn self_death_in_pass(b: &[u8]) -> Result<i16, String> {
    Reader::new(b).i16()
}

/// 解析 5587：i16 reason。
pub fn pass_next_scene_fail(b: &[u8]) -> Result<i16, String> {
    Reader::new(b).i16()
}

/// 解析 807：i32 monsterId + i8 aiState。
pub fn pass_sync_ai(b: &[u8]) -> Result<(i32, i8), String> {
    let mut r = Reader::new(b);
    Ok((r.i32()?, r.i8()?))
}

/// 解析 793：u32 mapId + u32 x + u32 y。
pub fn map_ntf_teleport(b: &[u8]) -> Result<(u32, u32, u32), String> {
    let mut r = Reader::new(b);
    Ok((r.u32()?, r.u32()?, r.u32()?))
}

/// 解析 28724：i32 transportId（= 目标 mapId，需抓包验证）。
pub fn map_show_transport(b: &[u8]) -> Result<i32, String> {
    Reader::new(b).i32()
}

/// 解析 530：i32 kind + i32 value + i32 max（kind=8 → nowVit/maxVit）。
pub fn game_sync_count(b: &[u8]) -> Result<(i32, i32, i32), String> {
    let mut r = Reader::new(b);
    Ok((r.i32()?, r.i32()?, r.i32()?))
}

/// 解析 1055：i32 resolveTimes + u32 N + N×(i32 itemId, i32 count)。
pub fn orbment_bag_ret(b: &[u8]) -> Result<(i32, Vec<OrbmentCount>), String> {
    let mut r = Reader::new(b);
    let resolve_times = r.i32()?;
    let n = r.u32()?;
    let mut items = Vec::with_capacity(n as usize);
    for _ in 0..n {
        items.push(OrbmentCount { item_id: r.i32()?, count: r.i32()? });
    }
    Ok((resolve_times, items))
}

/// 解析 5451：i8 result（后接评价数据，布局需抓包确认，这里只取首字节）。
pub fn adventure_finish(b: &[u8]) -> Result<i8, String> {
    Reader::new(b).i8()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32le(v: u32) -> Vec<u8> { v.to_le_bytes().to_vec() }
    fn i32le(v: i32) -> Vec<u8> { v.to_le_bytes().to_vec() }
    fn i16le(v: i16) -> Vec<u8> { v.to_le_bytes().to_vec() }
    fn utf(v: &str) -> Vec<u8> {
        let mut o = (v.len() as u16).to_le_bytes().to_vec();
        o.extend_from_slice(v.as_bytes());
        o
    }

    #[test]
    fn room_create_ret_ok() {
        let mut b = vec![0u8];
        b.extend(i32le(21710));
        b.extend(i32le(160121));
        b.extend(utf("测试的航船"));
        let r = room_create_ret(&b).unwrap();
        assert!(r.ok);
        assert_eq!(r.scene_id, 21710);
        assert_eq!(r.room_type, 160121);
        assert_eq!(r.room_name, "测试的航船");
    }

    #[test]
    fn room_create_ret_fail() {
        let r = room_create_ret(&[3u8]).unwrap();
        assert!(!r.ok);
        assert_eq!(r.error, 3);
    }

    #[test]
    fn pass_get_list_ret_ok() {
        let mut b = u32le(2);
        b.extend(i32le(160121)); b.extend(i32le(7)); b.extend(u32le(1700000000));
        b.extend(i32le(900001)); b.extend(i32le(3)); b.extend(u32le(0));
        let v = pass_get_list_ret(&b).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].pass_id, 160121);
        assert_eq!(v[0].finish_count, 7);
        assert_eq!(v[1].pass_id, 900001);
    }

    #[test]
    fn map_ntf_teleport_ok() {
        let mut b = u32le(21711);
        b.extend(u32le(500));
        b.extend(u32le(300));
        let (m, x, y) = map_ntf_teleport(&b).unwrap();
        assert_eq!((m, x, y), (21711, 500, 300));
    }

    #[test]
    fn orbment_bag_ret_ok() {
        let mut b = i32le(0);
        b.extend(u32le(2));
        b.extend(i32le(1000)); b.extend(i32le(9999));
        b.extend(i32le(2000)); b.extend(i32le(123));
        let (rt, v) = orbment_bag_ret(&b).unwrap();
        assert_eq!(rt, 0);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].item_id, 1000);
        assert_eq!(v[0].count, 9999);
        assert_eq!(v[1].count, 123);
    }

    #[test]
    fn game_sync_count_vit() {
        let mut b = i32le(8);
        b.extend(i32le(42));
        b.extend(i32le(100));
        let (k, v, mx) = game_sync_count(&b).unwrap();
        assert_eq!((k, v, mx), (8, 42, 100));
    }

    #[test]
    fn map_show_transport_ok() {
        let r = map_show_transport(&i32le(21711)).unwrap();
        assert_eq!(r, 21711);
    }

    #[test]
    fn pass_result_fail() {
        assert_eq!(pass_result_ret(&[0u8]).unwrap(), 0);
        assert_eq!(pass_result_ret(&[1u8]).unwrap(), 1);
    }

    #[test]
    fn self_death() {
        assert_eq!(self_death_in_pass(&i16le(1)).unwrap(), 1);
    }
}
