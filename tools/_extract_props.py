"""提取 cfg.data 全部 _object 配置 → 生成 t_subType→{name,res_id,quality} 映射表。

结构（实证破解）：
  顶层 _object 配置 = `0a <U29=对数<<1|1> 01` + (key,value)*N + 空串终止
  key 为裸 UTF8VR，value 为标准 AMF3（string/array/object...）
  非 _object 配置 = AMF3 XML 字符串（0x07/0x0B marker），跳过。"""
from __future__ import annotations

import json
import sys

sys.path.insert(0, ".")
from _amf3 import AMF3Reader  # noqa: E402


def parse_pairs(r: AMF3Reader) -> dict:
    d = {}
    while True:
        k = r.string()
        if k == "":
            return d
        d[k] = r.value()


def parse_object_config(r: AMF3Reader) -> dict:
    """顶层 _object：0x0a + U29 + 0x01 标志 + pairs + 空串终止。"""
    m = r.d[r.p]; r.p += 1
    assert m == 0x0A, f"非 array 0x{m:02x}"
    r.u29()                       # 对数提示，忽略
    assert r.d[r.p] == 0x01, "缺 0x01 标志"
    r.p += 1
    return parse_pairs(r)


def strip_dense(v):
    """去掉解析器附加的 __dense__/__class__ 键。"""
    if isinstance(v, dict):
        return {k: strip_dense(x) for k, x in v.items() if k not in ("__dense__", "__class__")}
    if isinstance(v, list):
        return [strip_dense(x) for x in v]
    return v


def main():
    raw = open("/tmp/cfg_data_raw.bin", "rb").read()
    idx_len = int.from_bytes(raw[0:4], "big")
    data = raw[4 + idx_len:]
    idx = raw[4:4 + idx_len]
    p = 0
    index = {}
    while p < len(idx):
        ln = int.from_bytes(idx[p:p + 2], "big"); p += 2
        nm = idx[p:p + ln].decode("utf-8", "replace"); p += ln
        off = int.from_bytes(idx[p:p + 4], "big"); p += 4
        index[nm] = off

    # _object 配置按 off 排序
    obj_names = sorted([n for n in index if n.endswith("_object")],
                       key=lambda n: index[n])
    print(f"_object 配置 {len(obj_names)} 个")

    # 解析 propitem_object（区间到下一配置 off）
    names_sorted = sorted(index.items(), key=lambda kv: kv[1])
    target = "propItem_object"
    t_off = index[target]
    nxt = min(off for _, off in names_sorted if off > t_off)
    r = AMF3Reader(data, t_off)
    props = parse_object_config(r)
    print(f"propitem_object: keys={len(props)}, 消费 {r.p - t_off} / 区间 {nxt - t_off}")
    props = strip_dense(props)
    json.dump(props, open("/tmp/propItem.json", "w"), ensure_ascii=False)
    k0 = list(props.keys())[:5]
    print("前几个 key:", k0)
    if k0:
        print("样本:", json.dumps(props[k0[0]], ensure_ascii=False)[:500])


if __name__ == "__main__":
    main()
