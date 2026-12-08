"""从 cfg.data 数据区 off=0 顺序流式解析全部 AMF3 配置（引用表共享，必须顺序读），
提取 propitem_object（道具模板表）。"""
from __future__ import annotations

import json
import struct
import sys

sys.path.insert(0, ".")
from _amf3 import AMF3Reader  # noqa: E402


def main():
    raw = open("/tmp/cfg_data_raw.bin", "rb").read()
    idx_len = int.from_bytes(raw[0:4], "big")
    data = raw[4 + idx_len:]
    # 解析索引：name -> off
    idx = raw[4:4 + idx_len]
    p = 0
    index = {}
    while p < len(idx):
        ln = int.from_bytes(idx[p:p + 2], "big"); p += 2
        nm = idx[p:p + ln].decode("utf-8", "replace"); p += ln
        off = int.from_bytes(idx[p:p + 4], "big"); p += 4
        index[nm] = off

    # 从 off=0 顺序读整个流
    r = AMF3Reader(data, 0)
    configs = {}          # name -> value（按解析起点匹配）
    count = 0
    guard = 0
    while r.p < len(data) and guard < 2000:
        guard += 1
        start = r.p
        try:
            v = r.value()
        except Exception as e:  # noqa: BLE001
            print(f"解析中止 @ {start}: {e}（已解析 {count} 个）")
            break
        # 找哪个配置名以 start 为 off（就近容差）
        matched = [nm for nm, off in index.items() if abs(off - start) <= 4]
        for nm in matched:
            configs[nm] = v
        count += 1
    print(f"共解析 {count} 个顶层对象，命名匹配 {len(configs)} 个")
    # 保存全部名字
    json.dump(sorted(configs.keys()), open("/tmp/cfg_names.json", "w"), ensure_ascii=False, indent=0)
    # 提取 propitem_object
    pv = configs.get("propitem_object")
    if pv is None:
        print("!! propitem_object 未解析到；含 prop 的名字:")
        for k in configs:
            if "propitem" in k.lower():
                print("  ", k)
        return
    json.dump(pv, open("/tmp/propItem.json", "w"), ensure_ascii=False, indent=1)
    print("propitem_object 类型:", type(pv).__name__, "已写出 /tmp/propItem.json")
    if isinstance(pv, list) and pv:
        print("元素数:", len(pv))
        print("首元素字段:", json.dumps(pv[0], ensure_ascii=False)[:400])
    elif isinstance(pv, dict):
        print("键数:", len(pv))
        k0 = next(iter(pv))
        print("样本:", json.dumps(pv[k0], ensure_ascii=False)[:400])


if __name__ == "__main__":
    main()
