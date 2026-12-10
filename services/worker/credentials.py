"""执行者本地游戏账号凭据存储。

- 总控不保存游戏密码，只在账号创建/修改/任务下发时把密码发给执行者
- 执行者把密码写入本地 data/credentials.json（仅本机可见）
- 会话建立时从本地取密码；总控下发的 credentials.password 会即时落盘
"""
from __future__ import annotations

import json
from pathlib import Path

from .game.config import DATA_DIR

_FILE = DATA_DIR / "credentials.json"


def _load() -> dict[str, str]:
    if not _FILE.exists():
        return {}
    try:
        data = json.loads(_FILE.read_text(encoding="utf-8"))
        return {str(k): str(v) for k, v in data.items()} if isinstance(data, dict) else {}
    except Exception:  # noqa: BLE001
        return {}


def save(username: str, password: str) -> None:
    if not username or not password:
        return
    data = _load()
    if data.get(username) == password:
        return
    data[username] = password
    _FILE.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
    _FILE.chmod(0o600)


def remove(username: str) -> None:
    data = _load()
    if username in data:
        data.pop(username)
        _FILE.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")


def raw() -> dict[str, str]:
    """返回所有本地凭据（仅供本机管理页展示/编辑，不对外暴露）。"""
    return _load()


def get(username: str) -> str:
    return _load().get(username, "")
