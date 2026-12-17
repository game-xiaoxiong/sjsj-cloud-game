#!/usr/bin/env python3
"""Export the client bonfire question/choice table to the worker JSON format.

Usage: python3 tools/export_bonfire_questions.py [--url CONFIG_URL]
The official configuration contains question text and choices, but not answers.
"""
import argparse
import json
import re
import struct
import urllib.request
import zlib
from pathlib import Path

from export_kingdom_config import AMF3


def config_url():
    base = "http://sjsj-client.wanwan4399.com/www_sjsj"
    html = urllib.request.urlopen(base + "/game.html", timeout=30).read().decode()
    resource_version = re.search(r"resVersion\s*=\s*'([^']+)'", html).group(1)
    version = re.search(r'flashvars.version\s*=\s*"([^\"]+)"', html).group(1)
    return f"{base}/{resource_version}/resource/cfg/cfg_{version.replace('.', '_')}.data"


def export(url):
    raw = urllib.request.urlopen(url, timeout=30).read()
    key = b"ilovedg@4399"
    data = zlib.decompress(bytes((byte - key[i % len(key)]) & 255 for i, byte in enumerate(raw)))
    index_size = struct.unpack(">I", data[:4])[0]
    pos, index = 4, {}
    while pos < 4 + index_size:
        size = struct.unpack(">H", data[pos:pos + 2])[0]
        pos += 2
        name = data[pos:pos + size].decode()
        pos += size
        index[name] = struct.unpack(">I", data[pos:pos + 4])[0]
        pos += 4

    table_name = "propBonfireAskAward"
    if table_name + "_object" not in index:
        raise ValueError(f"配置包缺少 {table_name} 表")
    offset = 4 + index_size + index[table_name + "_object"]
    source = AMF3(data[offset:]).read()
    result = {}
    for key, row in source.items():
        if not isinstance(row, dict):
            continue
        question_id = int(row.get("Id", key))
        question = str(row.get("Question", "")).strip()
        choices = [str(row.get(f"Choose{i}", "")).strip() for i in range(1, 5)]
        if question_id <= 0 or not question or not all(choices):
            continue
        result[str(question_id)] = {
            "question_id": question_id,
            "question": question,
            "choices": choices,
        }
    if not result:
        raise ValueError("题库导出结果为空，未覆盖目标文件")
    return dict(sorted(result.items(), key=lambda item: int(item[0])))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--url", help="官方 cfg 配置包 URL；默认从 game.html 自动发现")
    parser.add_argument("--output", default="data/bonfire_questions.json")
    args = parser.parse_args()
    url = args.url or config_url()
    questions = export(url)
    Path(args.output).write_text(json.dumps(questions, ensure_ascii=False, indent=2) + "\n")
    print(f"Exported {len(questions)} bonfire questions to {args.output}")
