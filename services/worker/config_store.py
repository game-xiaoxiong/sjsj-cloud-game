"""执行者本地配置（manage 地址 / 已绑定平台账号）。

仅存本机 data/worker_config.json，不入库、不提交。
"""
from __future__ import annotations

import json
from typing import Any

from .game.config import DATA_DIR

_FILE = DATA_DIR / "worker_config.json"


def load() -> dict[str, Any]:
    if not _FILE.exists():
        return {}
    try:
        data = json.loads(_FILE.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else {}
    except Exception:  # noqa: BLE001
        return {}


def save(data: dict[str, Any]) -> None:
    old = load()
    old.update(data)
    _FILE.write_text(json.dumps(old, ensure_ascii=False, indent=2), encoding="utf-8")
