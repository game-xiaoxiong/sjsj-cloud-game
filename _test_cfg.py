"""实验：cfg.data _object 配置的真实结构。

假设：顶层 = `0a <U29> 01` 头 + (key,value) 对流 + 空串终止。
key 为裸 UTF8VR，value 为标准 AMF3（子 array=`0a 01`+pairs、string 等）。
在 ACT_back(0..1454) 上验证消费完整性。"""
from __future__ import annotations

import struct
import sys

sys.path.insert(0, ".")
from _amf3 import AMF3Reader  # noqa: E402


def parse_pairs(r: AMF3Reader):
    """读 (key,value) 对直到空串 key，返回 dict。"""
    d = {}
    while True:
        k = r.string()
        if k == "":
            return d
        d[k] = r.value()


def parse_top(r: AMF3Reader):
    """顶层配置：0x0a array marker + U29 + (0x01 标志?) + pairs + 空串终止。"""
    m = r.d[r.p]; r.p += 1
    assert m == 0x0A, f"顶层非 array: 0x{m:02x}"
    u = r.u29()
    assert r.d[r.p] == 0x01, f"U29 后非 0x01 标志: 0x{r.d[r.p]:02x}"
    r.p += 1                       # 吃掉标志
    d = parse_pairs(r)
    return u, d


def main():
    raw = open("/tmp/cfg_data_raw.bin", "rb").read()
    idx_len = int.from_bytes(raw[0:4], "big")
    data = raw[4 + idx_len:]

    # ACT_back: 0..1454
    r = AMF3Reader(data, 0)
    u, d = parse_top(r)
    print(f"ACT_back: U29标志={u}, keys={list(d.keys())[:10]}")
    print(f"消费到 pos={r.p} (配置区间 0..1454)")
    v = d.get("1")
    print(f"  d['1'] 类型: {type(v).__name__}")
    if isinstance(v, dict):
        print(f"  d['1'] keys: {list(v.keys())[:10]}")
        v2 = v.get("2")
        print(f"  d['1']['2'] 类型: {type(v2).__name__}")
        if isinstance(v2, dict):
            print(f"  d['1']['2'] keys: {list(v2.keys())[:10]}")
            v3 = v2.get("2")
            if isinstance(v3, dict):
                print(f"  d['1']['2']['2'] 样本: {v3}")


if __name__ == "__main__":
    main()
