#!/usr/bin/env python3
"""Export only kingdom production/egg metadata from the public client cfg bundle.

Usage: python3 tools/export_kingdom_config.py [--url URL] [--output PATH]
Source format: SecLoadingControl._9527 + ResManager.parseConfigXML (AMF3).
No account or game connection is used.
"""
import argparse
import hashlib
import json
import re
import struct
import urllib.request
import zlib
from pathlib import Path


class AMF3:
    def __init__(self, data):
        self.data, self.pos = data, 0
        self.strings, self.objects, self.traits = [], [], []

    def take(self, n):
        value = self.data[self.pos:self.pos + n]
        if len(value) != n:
            raise ValueError("truncated AMF3")
        self.pos += n
        return value

    def u29(self):
        value = 0
        for _ in range(3):
            b = self.take(1)[0]
            value = (value << 7) | (b & 127)
            if b < 128:
                return value
        return (value << 8) | self.take(1)[0]

    def string(self):
        h = self.u29()
        if not h & 1:
            return self.strings[h >> 1]
        s = self.take(h >> 1).decode("utf8")
        if s:
            self.strings.append(s)
        return s

    def read(self):
        tag = self.take(1)[0]
        if tag in (0, 1):
            return None
        if tag in (2, 3):
            return tag == 3
        if tag == 4:
            n = self.u29()
            return n - (1 << 29) if n & (1 << 28) else n
        if tag == 5:
            return struct.unpack(">d", self.take(8))[0]
        if tag == 6:
            return self.string()
        if tag not in (9, 10):
            raise ValueError(f"unsupported AMF3 tag {tag} at {self.pos - 1}")
        h = self.u29()
        if not h & 1:
            return self.objects[h >> 1]
        obj = {}
        self.objects.append(obj)
        if tag == 9:
            while True:
                key = self.string()
                if not key:
                    break
                obj[key] = self.read()
            for i in range(h >> 1):
                obj[str(i)] = self.read()
            return obj
        if not h & 2:
            dynamic, keys = self.traits[h >> 2]
        else:
            if h & 4:
                raise ValueError("externalizable AMF3 is unsupported")
            self.string()  # class name
            dynamic = bool(h & 8)
            keys = [self.string() for _ in range(h >> 4)]
            self.traits.append((dynamic, keys))
        for key in keys:
            obj[key] = self.read()
        if dynamic:
            while True:
                key = self.string()
                if not key:
                    break
                obj[key] = self.read()
        return obj


def export(url):
    raw = urllib.request.urlopen(url, timeout=30).read()
    key = b"ilovedg@4399"
    data = zlib.decompress(bytes((b - key[i % len(key)]) & 255 for i, b in enumerate(raw)))
    index_size = struct.unpack(">I", data[:4])[0]
    pos, index = 4, {}
    while pos < 4 + index_size:
        size = struct.unpack(">H", data[pos:pos + 2])[0]
        pos += 2
        name = data[pos:pos + size].decode()
        pos += size
        index[name] = struct.unpack(">I", data[pos:pos + 4])[0]
        pos += 4

    def table(name):
        offset = 4 + index_size + index[name + "_object"]
        return AMF3(data[offset:]).read()

    def rows(name):
        return [(key, row) for key, row in table(name).items() if isinstance(row, dict)]

    farms = []
    for key, row in rows("propUnifyFarm"):
        bid, fid = int(row["BuildingID"]), int(key)
        if bid in (2, 3) and fid // 1000 != 2:
            farms.append(dict(id=fid, building_id=bid, level=int(row["Level"]),
                              name=row["CardName"], duration=int(row["Time"])))
    egg_ids = set(table("propBeastEgg"))
    eggs = []
    for key, row in rows("propItem"):
        if key in egg_ids and int(row.get("ItemKind2", "0")) == 187:
            eggs.append(dict(id=int(key), name=row["Name"],
                             level=int(row.get("ItemLevel", "0")),
                             quality=int(row.get("Color", "0"))))
    if not farms or not eggs:
        raise ValueError("empty farm/egg export; inspect upstream field names")
    slots = [dict(building_id=int(row["Building"]), level=int(row["StartLevel"]),
                  count=int(row["Param1"]))
             for _, row in rows("propUnifyBuilding")
             if int(row["Building"]) in (2, 3)]
    return dict(source=url, sha256=hashlib.sha256(raw).hexdigest(), farm_slots=slots,
                farms=sorted(farms, key=lambda x: (x["building_id"], x["level"], x["id"])),
                eggs=sorted(eggs, key=lambda x: (x["level"], x["quality"], x["id"])))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--url")
    parser.add_argument("--output", default="data/kingdom_config.json")
    args = parser.parse_args()
    url = args.url
    if not url:
        base = "http://sjsj-client.wanwan4399.com/www_sjsj"
        html = urllib.request.urlopen(base + "/game.html", timeout=30).read().decode()
        rv = re.search(r"resVersion\s*=\s*'([^']+)'", html).group(1)
        version = re.search(r'flashvars.version\s*=\s*"([^"]+)"', html).group(1)
        url = f"{base}/{rv}/resource/cfg/cfg_{version.replace('.', '_')}.data"
    result = export(url)
    Path(args.output).write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n")
    print(f"Exported {len(result['farms'])} production options and {len(result['eggs'])} eggs to {args.output}")
