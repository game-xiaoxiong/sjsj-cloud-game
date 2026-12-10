"""提取煮酒答题题库 propBonfireAskAward → data/bonfire_questions.json。

数据源：官方 resource/cfg/cfg_{gameVersion}.data（AMF3 解密 + zlib 解压）。
题库结构：每题为 {question, choices:[4], question_id}，正确答案由服务端判题回包
（协议 9007 answerIndex）实时下发，题库本身不含答案。

用法：
  /opt/path/python/labubu/bin/python tools/_extract_bonfire.py [--out data/bonfire_questions.json]
"""
from __future__ import annotations

import argparse
import json
import struct
import sys
import zlib
from pathlib import Path

import urllib.request

RES_VERSION = "2026112622"
GAME_VERSION = "2_379_0_143824"
CFG_URL = (f"http://sjsj-client.wanwan4399.com/www_sjsj/{RES_VERSION}"
           f"/resource/cfg/cfg_{GAME_VERSION}.data")
OBFUSCATE_KEY = b"ilovedg@4399"
TARGET = "propBonfireAskAward_object"

BASE = Path(__file__).resolve().parent.parent


# ---------------------------------------------------------------------------
# 自定义 AMF3/配置表解析（对照 sj-source .cfg_probe/dec.py，仅解析本表所需）
# ---------------------------------------------------------------------------
class Dec:
    def __init__(self, data: bytes, start: int, stop: int):
        self.u = data
        self.p = start
        self.stop = stop
        self.strrefs: list[str] = [""]   # AMF3 注册 "" 为 strref 0

    def u29(self) -> int:
        r = 0
        for i in range(4):
            c = self.u[self.p]; self.p += 1
            if i < 3:
                if c & 0x80:
                    r = (r | (c & 0x7F)) << 7
                else:
                    return r | (c & 0x7F)
            else:
                return (r | c) & 0xFFFFFFFF
        return r

    def rawstr_ref(self) -> str:
        """原始 U29 UTF，参与 AMF3 字符串引用表（成员名/字符串值）。"""
        h = self.u29()
        if h & 1 == 0:
            idx = h >> 1
            return self.strrefs[idx] if idx < len(self.strrefs) else ""
        n = h >> 1
        t = self.u[self.p:self.p + n].decode("utf-8", "replace")
        self.p += n
        self.strrefs.append(t)
        return t

    def rawstr(self) -> str:
        return self.rawstr_ref()

    def dictkey(self) -> str:
        """外置 Dictionary 键：不参与 AMF3 字符串引用表。"""
        h = self.u29()
        if h & 1 == 0:
            idx = h >> 1
            return self.strrefs[idx] if idx < len(self.strrefs) else ""
        n = h >> 1
        t = self.u[self.p:self.p + n].decode("utf-8", "replace")
        self.p += n
        return t

    def value(self, depth: int = 0):
        mk = self.u[self.p]; self.p += 1
        if mk == 0x00:
            return None
        if mk == 0x01:
            return True
        if mk == 0x02:
            return False
        if mk == 0x03:
            v = struct.unpack(">d", self.u[self.p:self.p + 8])[0]
            self.p += 8
            return v
        if mk == 0x04:
            return self.u29()
        if mk == 0x06:
            return self.rawstr_ref()
        if mk == 0x09:
            return self.array()
        if mk == 0x0A:
            return self.object(depth)
        if mk == 0x0C:
            h = self.u29()
            n = h >> 1
            b = bytes(self.u[self.p:self.p + n])
            self.p += n
            return b
        raise ValueError(f"未支持 marker 0x{mk:02x} @ {self.p - 1}")

    def object(self, depth: int = 0) -> dict:
        h = self.u29()
        if h & 8:
            obj = {}
            while self.p < self.stop:
                save = self.p
                k = self.rawstr()
                if k == "":
                    self.p = save
                    break
                obj[k] = self.value(depth + 1)
            return obj
        obj = {}
        while self.p < self.stop:
            nm = self.rawstr()
            if nm == "":
                break
            obj[nm] = self.value(depth + 1)
        return obj

    def array(self):
        h = self.u29()
        n = h >> 1
        assoc = {}
        key = self.rawstr()
        while key != "":
            assoc[key] = self.value()
            key = self.rawstr()
        dense = [self.value() for _ in range(n)]
        if assoc:
            assoc["__dense"] = dense
            return assoc
        return dense


def load_cfg(path: Path) -> tuple[bytes, dict[str, int], int]:
    """下载/读取 cfg.data → 解压 → (数据区, 索引表, data_start)。"""
    if path.exists():
        raw = path.read_bytes()
    else:
        print(f"下载配置 {CFG_URL} ...")
        with urllib.request.urlopen(CFG_URL, timeout=120) as r:
            raw = r.read()
        path.write_bytes(raw)
        print(f"已下载 {len(raw)} 字节")
    dec = bytes((raw[i] - OBFUSCATE_KEY[i % len(OBFUSCATE_KEY)]) & 0xFF
                for i in range(len(raw)))
    u = zlib.decompress(dec)
    idxlen = struct.unpack(">i", u[:4])[0]
    idx = u[4:4 + idxlen]
    data_start = 4 + idxlen
    p = 0
    names: dict[str, int] = {}
    while p + 2 <= idxlen:
        ln = struct.unpack(">H", idx[p:p + 2])[0]; p += 2
        nm = idx[p:p + ln].decode("utf-8", "replace"); p += ln
        if p + 4 > idxlen:
            break
        off = struct.unpack(">i", idx[p:p + 4])[0]; p += 4
        names[nm] = off
    return u, names, data_start


def parse_bonfire(data: bytes, names: dict[str, int], data_start: int) -> dict:
    if TARGET not in names:
        raise KeyError(f"配置表 {TARGET} 未找到")
    off = names[TARGET] + data_start
    # 排序找区间终点
    sorted_offs = sorted(set(names.values()))
    i = sorted_offs.index(names[TARGET])
    end = (sorted_offs[i + 1] + data_start) if i + 1 < len(sorted_offs) else len(data)
    # 表头 0A 0B 01 后为 dict 项
    d = Dec(data, off + 3, end)
    obj: dict[str, dict] = {}
    while d.p < d.stop:
        k = d.dictkey()
        if k == "":
            break
        obj[str(k)] = d.value(0)
    return obj


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default=str(BASE / "data" / "bonfire_questions.json"))
    ap.add_argument("--cache", default="/tmp/cfg_data_raw.bin")
    args = ap.parse_args()
    u, names, ds = load_cfg(Path(args.cache))
    raw = parse_bonfire(u, names, ds)
    out: dict[str, dict] = {}
    skipped = 0
    for qid, q in raw.items():
        if not isinstance(q, dict):
            continue
        question = str(q.get("Question", "") or "").strip()
        choices = [str(q.get(f"Choose{i}", "") or "").strip() for i in range(1, 5)]
        if not question:
            skipped += 1
            continue
        out[qid] = {"question_id": int(qid), "question": question, "choices": choices}
    Path(args.out).write_text(
        json.dumps(out, ensure_ascii=False, indent=1), "utf-8")
    print(f"题库已写出: {args.out}  题数={len(out)}  跳过={skipped}")
    sample = list(out.items())[:2]
    for qid, v in sample:
        print(f"  #{qid} {v['question'][:40]} ... -> {len(v['choices'])} 选项")


if __name__ == "__main__":
    sys.exit(main())
