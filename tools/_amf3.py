"""AMF3 反序列化器（Flash ByteArray.writeObject 兼容）+ cfg.data 配置提取。

用法：python amf3.py <cfg_data_raw.bin> <offset> <out.json>
"""
from __future__ import annotations

import json
import struct
import sys


class AMF3Reader:
    def __init__(self, data: bytes, pos: int = 0):
        self.d = data
        self.p = pos
        self.str_refs: list[str] = []
        self.obj_refs: list = []
        self.trait_refs: list = []

    # -- U29 变长整数 ------------------------------------------------------
    def u29(self) -> int:
        v = 0
        for i in range(4):
            b = self.d[self.p]; self.p += 1
            if i == 3:
                v = (v << 8) | b
            else:
                v = (v << 7) | (b & 0x7F)
                if not (b & 0x80):
                    break
        return v

    # -- 字符串（带引用表）--------------------------------------------------
    def string(self) -> str:
        u = self.u29()
        if not (u & 1):
            return self.str_refs[u >> 1]      # 引用
        n = u >> 1
        if n == 0:
            return ""
        s = self.d[self.p:self.p + n].decode("utf-8", "replace")
        self.p += n
        self.str_refs.append(s)
        return s

    # -- 任意值 -------------------------------------------------------------
    def value(self):  # noqa: PLR0911,PLR0912
        marker = self.d[self.p]; self.p += 1
        if marker == 0x01:                    # null
            return None
        if marker == 0x02:                    # false
            return False
        if marker == 0x03:                    # true
            return True
        if marker == 0x04:                    # integer
            v = self.u29()
            return v - 0x40000000 if v >= 0x20000000 else v
        if marker == 0x05:                    # double (big endian)
            v = struct.unpack_from(">d", self.d, self.p)[0]
            self.p += 8
            return v
        if marker == 0x06:                    # string
            return self.string()
        if marker == 0x09:                    # object
            return self._object()
        if marker == 0x0A:                    # array
            return self._array()
        if marker == 0x0B:                    # date
            u = self.u29()
            if not (u & 1):
                return self.obj_refs[u >> 1]
            ms = struct.unpack_from(">d", self.d, self.p)[0]
            self.p += 8
            v = ms
            self.obj_refs.append(v)
            return v
        if marker == 0x0C:                    # bytearray
            u = self.u29()
            n = u >> 1
            v = self.d[self.p:self.p + n]
            self.p += n
            return v
        if marker == 0x11:                    # dictionary
            u = self.u29()
            if not (u & 1):
                return self.obj_refs[u >> 1]
            has_id = u & 2
            result = {}
            while True:
                k = self.value()
                if k is None and self.d[self.p - 1] == 0x01:
                    break
                v = self.value()
                if has_id:
                    k = str(k)
                result[k] = v
            self.obj_refs.append(result)
            return result
        raise ValueError(f"未支持 AMF3 marker 0x{marker:02x} @ {self.p - 1}")

    def _array(self):
        u = self.u29()
        if not (u & 1):
            return self.obj_refs[u >> 1]      # 引用
        count = u >> 1
        # 关联部分：string key + value 直到空串
        result = {}
        assoc = {}
        while True:
            key = self.string()
            if key == "":
                break
            assoc[key] = self.value()
        dense = [self.value() for _ in range(count)]
        obj = {"__dense__": dense} if assoc else dense
        self.obj_refs.append(dense if not assoc else obj)
        if assoc:
            obj2 = dict(assoc)
            obj2["__dense__"] = dense
            return obj2
        return dense

    def _object(self):
        u = self.u29()
        if not (u & 1):
            return self.obj_refs[u >> 1]      # 对象引用
        if u & 2:
            # traits 引用
            traits = self.trait_refs[u >> 2]
        else:
            # 新 traits：U29>>4 成员数；bit2 externalizable；bit3 dynamic
            t = u >> 2
            if t & 1:
                raise ValueError("externalizable 不支持")
            dynamic = bool(t & 2)
            class_name = self.string()
            member_count = u >> 4
            members = [self.string() for _ in range(member_count)]
            traits = (class_name, members, dynamic)
            self.trait_refs.append(traits)
        class_name, members, dynamic = traits
        obj = {}
        if class_name:
            obj["__class__"] = class_name
        for m in members:
            obj[m] = self.value()
        if dynamic:
            while True:
                key = self.string()
                if key == "":
                    break
                obj[key] = self.value()
        self.obj_refs.append(obj)
        return obj


def main():
    raw_path, off, out = sys.argv[1], int(sys.argv[2]), sys.argv[3]
    raw = open(raw_path, "rb").read()
    i = int.from_bytes(raw[0:4], "big")
    data = raw[4 + i:]                        # 数据区
    r = AMF3Reader(data, off)
    v = r.value()
    with open(out, "w", encoding="utf-8") as f:
        json.dump(v, f, ensure_ascii=False, indent=1)
    print("已写出", out, "类型:", type(v).__name__)


if __name__ == "__main__":
    main()
