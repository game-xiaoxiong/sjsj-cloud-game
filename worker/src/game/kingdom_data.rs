//! 城池/异兽营协议与策略；字段对照 OtherKingdomData、AnimalCampCallBack。
use std::collections::BTreeMap;
use serde::Deserialize;
use crate::proto::reader::Reader;

#[derive(Clone, Debug, Deserialize)]
pub struct FarmOption {
    pub id: i32,
    pub building_id: i16,
    pub level: i16,
    pub name: String,
    pub duration: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct EggInfo {
    pub id: u32,
    pub name: String,
    pub level: u32,
    pub quality: u32,
}

#[derive(Debug, Deserialize)]
pub struct Config {
    pub farms: Vec<FarmOption>,
    pub eggs: Vec<EggInfo>,
    pub farm_slots: Vec<FarmSlots>,
}

#[derive(Debug, Deserialize)]
pub struct FarmSlots { pub building_id: i16, pub level: i16, pub count: i16 }

impl Config {
    pub fn load() -> Result<Self, String> {
        // 随二进制发布，不依赖运行目录；导出脚本保留来源及校验和。
        serde_json::from_str(include_str!("../../../data/kingdom_config.json"))
            .map_err(|e| format!("城池配置错误：{e}"))
    }

    pub fn highest_farm(&self, bid: i16, level: i16) -> Option<&FarmOption> {
        self.farms.iter().filter(|f| f.building_id == bid && f.level <= level)
            .max_by_key(|f| (f.level, f.id))
    }

    pub fn egg(&self, id: u32) -> Option<&EggInfo> {
        self.eggs.iter().find(|e| e.id == id)
    }

    pub fn slots(&self, bid: i16, level: i16) -> i16 {
        self.farm_slots.iter().filter(|s| s.building_id == bid && s.level <= level)
            .max_by_key(|s| s.level).map(|s| s.count).unwrap_or(0)
    }
}

#[derive(Clone, Debug, Default)]
pub struct FarmCell { pub farm_id: i32, pub ready_ts: i64 }

#[derive(Clone, Debug, Default)]
pub struct PondState { pub egg_id: i32, pub end_ts: i64 }

#[derive(Clone, Debug, Default)]
pub struct KingdomSnapshot {
    pub player_id: u32,
    pub levels: BTreeMap<i16, i16>,
    pub farms: BTreeMap<i16, BTreeMap<i16, FarmCell>>,
    pub ponds: BTreeMap<i16, PondState>,
}

fn count(r: &mut Reader<'_>, width: usize) -> Result<usize, String> {
    let n = r.i32()?;
    if n < 0 || n as usize > r.remain() / width {
        return Err(format!("非法列表长度 {n}"));
    }
    Ok(n as usize)
}

pub fn parse_kingdom(payload: &[u8]) -> Result<KingdomSnapshot, String> {
    let mut r = Reader::new(payload);
    let code = r.i32()?;
    if code != 1 { return Err(format!("城池读取失败，返回码 {code}")); }
    let mut snap = KingdomSnapshot { player_id: r.u32()?, ..Default::default() };
    let resources = count(&mut r, 8)?;
    r.skip(resources * 8)?;
    let buildings = count(&mut r, 4)?;
    for _ in 0..buildings {
        let bid = r.i16()?;
        snap.levels.insert(bid, r.i16()?);
        match bid {
            2 | 3 | 101 => {
                let n = count(&mut r, 10)?;
                let mut cells = BTreeMap::new();
                for _ in 0..n {
                    let index = r.i16()?;
                    cells.insert(index, FarmCell { farm_id: r.i32()?, ready_ts: r.i32()? as i64 });
                }
                snap.farms.insert(bid, cells);
            }
            102 => { r.i32()?; }
            103 | 104 => {
                let egg_id = r.i32()?;
                let end_ts = r.i32()? as i64;
                r.skip(12)?; // 产物ID、品质、资质，不是计数/完成时间。
                snap.ponds.insert(bid, PondState { egg_id, end_ts });
            }
            // 客户端 switch 对其它建筑不读附加字段，不能在遇到主城1时提前终止。
            _ => {}
        }
    }
    Ok(snap)
}

#[derive(Clone, Debug)]
pub struct BagItem { pub index: u32, pub item_id: u32, pub num: u32 }

pub fn parse_egg_bag(payload: &[u8]) -> Result<Vec<BagItem>, String> {
    let mut r = Reader::new(payload);
    r.i32()?; // 背包容量，不是成功码。
    let n = count(&mut r, 22)?;
    let mut items = Vec::new();
    for _ in 0..n {
        let index = r.u32()?;
        r.utf()?; // uid
        let item_id = r.u32()?;
        let num = r.u32()?;
        r.skip(8)?; // 资质、颜色；是否为蛋通过静态ItemKind2=187白名单判定。
        if index > 0 && num > 0 { items.push(BagItem { index, item_id, num }); }
    }
    Ok(items)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pity { pub orange: i32, pub perfect: i32 }

impl Pity {
    fn read(r: &mut Reader<'_>) -> Result<Self, String> {
        let value = Self { orange: r.i32()?, perfect: r.i32()? };
        if !(0..=40).contains(&value.orange) || !(0..=120).contains(&value.perfect) {
            return Err("保底计数超出客户端显示范围，暂停孵蛋".into());
        }
        Ok(value)
    }
}

pub fn parse_pity(payload: &[u8]) -> Result<Pity, String> {
    let mut r = Reader::new(payload);
    let value = Pity::read(&mut r)?;
    r.i32()?; // showTag
    let n = count(&mut r, 4)?;
    r.skip(n * 4)?;
    Ok(value)
}

pub struct HatchResult {
    pub egg_id: i32,
    pub beast_id: i32,
    pub quality: i32,
    pub pity: Pity,
}

pub fn parse_hatch_result(payload: &[u8]) -> Result<HatchResult, String> {
    let mut r = Reader::new(payload);
    let code = r.i32()?;
    if code != 0 { return Err(format!("收取未成功：返回码{code}")); }
    Ok(HatchResult {
        egg_id: r.i32()?, beast_id: r.i32()?, quality: r.i32()?,
        pity: Pity::read(&mut r)?,
    })
}

/// 在孵占位也计算在内；临近保底一次只保留一个孵化，消除两池收取顺序歧义。
pub fn wait_for_pending(pity: Pity, pending: usize) -> bool {
    pending > 0 && pity.perfect + pending as i32 >= 118
}

/// 品质优先、物品等级次之，同档按ID/槽位稳定排序。背包非蛋物品不参加选择。
pub fn choose_egg<'a>(bag: &'a [BagItem], cfg: &Config, pity: Pity) -> Option<&'a BagItem> {
    let mut eggs: Vec<_> = bag.iter().filter(|b| b.num > 0 && cfg.egg(b.item_id).is_some()).collect();
    eggs.sort_by_key(|b| {
        let meta = cfg.egg(b.item_id).unwrap();
        (meta.quality, meta.level, meta.id, b.index)
    });
    if pity.perfect >= 119 { eggs.last().copied() } else { eggs.first().copied() }
}

pub fn next_check(snap: &KingdomSnapshot, now: i64, collect: bool, hatch: bool, interval: i64) -> i64 {
    let farms = snap.farms.iter().filter(|(bid, _)| collect && [2, 3].contains(bid))
        .flat_map(|(_, cells)| cells.values()).filter(|c| c.farm_id > 0).map(|c| c.ready_ts);
    let ponds = snap.ponds.values().filter(|p| hatch && p.egg_id > 0).map(|p| p.end_ts);
    let earliest = farms.chain(ponds).filter(|&ts| ts > now).min().unwrap_or(now + 60);
    // 每60秒核对外部变更；到期项目至少等最小间隔，避免满仓/失败时忙循环。
    (earliest + 1).min(now + 60).max(now + interval)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ints(values: &[i32]) -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() }

    #[test]
    fn highest_unlocked_and_full_tier() {
        let c = Config::load().unwrap();
        assert_eq!(c.highest_farm(2, 13).unwrap().name, "大理石");
        assert_eq!(c.highest_farm(3, 13).unwrap().name, "小肥羊");
        assert_eq!(c.highest_farm(2, 7).unwrap().id, 102);
        assert!(c.highest_farm(3, 0).is_none());
        assert!(c.slots(2, 13) > 0);
        assert_eq!(c.slots(2, 0), 0);
    }

    #[test]
    fn low_first_and_perfect_guarantee_highest() {
        let cfg = Config::load().unwrap();
        let b = vec![BagItem { index: 9, item_id: 610007, num: 2 },
            BagItem { index: 5, item_id: 610001, num: 3 },
            BagItem { index: 2, item_id: 620001, num: 1 }, // 成兽不应被放置。
            BagItem { index: 6, item_id: 610014, num: 1 }];
        for n in [0, 40, 117, 118] {
            assert_eq!(choose_egg(&b, &cfg, Pity { orange: 0, perfect: n }).unwrap().index, 5);
        }
        for n in [119, 120] {
            assert_eq!(choose_egg(&b, &cfg, Pity { orange: 0, perfect: n }).unwrap().index, 6);
        }
        assert!(wait_for_pending(Pity { orange: 0, perfect: 117 }, 1));
        assert!(wait_for_pending(Pity { orange: 0, perfect: 118 }, 1));
        assert!(wait_for_pending(Pity { orange: 0, perfect: 119 }, 1));
        assert!(!wait_for_pending(Pity { orange: 0, perfect: 119 }, 0));
    }

    #[test]
    fn parses_bag_index_and_stack_not_item_id() {
        let mut b = ints(&[300, 1, 7]);
        b.extend(0u16.to_le_bytes());
        b.extend(ints(&[610001, 99, 0, 1]));
        let items = parse_egg_bag(&b).unwrap();
        assert_eq!((items[0].index, items[0].item_id, items[0].num), (7, 610001, 99));
        assert!(parse_egg_bag(&b[..b.len() - 1]).is_err());
        assert!(parse_egg_bag(&ints(&[300, i32::MAX])).is_err());
    }

    #[test]
    fn strict_kingdom_parser_skips_plain_buildings_and_keeps_levels() {
        let mut b = ints(&[1, 42, 0, 3]);
        b.extend(1i16.to_le_bytes()); b.extend(20i16.to_le_bytes());
        b.extend(2i16.to_le_bytes()); b.extend(13i16.to_le_bytes());
        b.extend(ints(&[1])); b.extend(1i16.to_le_bytes()); b.extend(ints(&[103, 1000]));
        b.extend(103i16.to_le_bytes()); b.extend(5i16.to_le_bytes());
        b.extend(ints(&[610001, 2000, 620001, 5, 20000]));
        let s = parse_kingdom(&b).unwrap();
        assert_eq!(s.levels[&2], 13);
        assert_eq!(s.farms[&2][&1].farm_id, 103);
        assert_eq!(s.ponds[&103].end_ts, 2000);
        assert!(parse_kingdom(&b[..b.len() - 1]).is_err());
        assert!(parse_kingdom(&ints(&[-5, 42])).is_err());
        assert_eq!(next_check(&s, 990, true, true, 3), 1001);
    }

    #[test]
    fn counters_are_authoritative_and_validated() {
        assert_eq!(parse_pity(&ints(&[39, 119, 0, 0])).unwrap().perfect, 119);
        assert!(parse_pity(&ints(&[39, 121, 0, 0])).is_err());
        let result = parse_hatch_result(&ints(&[0, 610014, 620034, 20000, 0, 0])).unwrap();
        assert_eq!(result.pity.perfect, 0);
        assert!(parse_hatch_result(&ints(&[0, 610014, 620034])).is_err());
    }
}
