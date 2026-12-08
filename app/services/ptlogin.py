"""4399 ptlogin HTTP+AES 登录（Python 复刻 sjsj-xiaoxiong/login-service.js）。

两步流程：
  1. GET loginFrame.do 初始化 cookie jar
  2. POST login.do（AES 加密密码 + 表单字段）→ 拿 Pauth/Uauth/Xauth cookie

密码加密：OpenSSL "Salted__" 格式 AES-256-CBC + EVP_BytesToKey(MD5)，
直接用系统 openssl 命令实现（无需额外 Python 包），见 _encrypt_password。
"""
from __future__ import annotations

import base64
import logging
import os
import re
import subprocess
import time
from typing import Any
from urllib.parse import urlencode, urlparse

import httpx

log = logging.getLogger("sjsj.ptlogin")

FRAME_URL = (
    "http://ptlogin.4399.com/ptlogin/loginFrame.do?iframeid=stage_login"
    "&clientuin=0&clientkey=&pas=0&style=43&app=100"
    "&s_url=http%3A%2F%2Fsjsj.4399.com%2Fuin=&aid=100060014&pt_3rd_aid=0"
    "&ptredirect=4&havession=0&uinonetype=0&ptlang=2052&low_login_enable=1"
    "&partnerid=&pt_3rd_aid=0"
)
LOGIN_URL = "http://ptlogin.4399.com/ptlogin/login.do?v=1"
REDIRECT_URL = "http://ptlogin.4399.com/ptlogin/checkKidLoginUserCookie.do"
UA = "Mozilla/5.0 (Windows NT 10.0; WOW64) AppleWebKit/537.36"

PASSPHRASE = "lzYW5qaXVqa"


def _encrypt_password(password: str) -> str:
    """AES-256-CBC + EVP_BytesToKey(MD5) + 'Salted__' 前缀 + base64。

    调用系统 openssl：enc -aes-256-cbc -md md5 -base64 -pass pass:...
    输出即为 'Salted__'+salt+ciphertext 的 base64（与 JS 实现一致）。
    """
    p = subprocess.run(
        ["/usr/bin/openssl", "enc", "-aes-256-cbc", "-md", "md5",
         "-base64", "-A", "-pass", f"pass:{PASSPHRASE}"],
        input=password.encode("utf-8"),
        capture_output=True,
        timeout=10,
    )
    if p.returncode != 0:
        raise RuntimeError(f"openssl 加密失败: {p.stderr.decode('utf-8', 'replace')[:200]}")
    return p.stdout.decode("ascii").strip()


def _parse_set_cookie(header: str, default_host: str) -> dict[str, str] | None:
    parts = header.split(";")
    nv = parts[0]
    if "=" not in nv:
        return None
    name, value = nv.split("=", 1)
    domain = default_host
    for p in parts[1:]:
        p = p.strip()
        if p.lower().startswith("domain="):
            domain = p[7:].lstrip(".")
    return {"name": name.strip(), "value": value.strip(), "domain": domain}


def _build_login_pairs(username: str, encrypted_pw: str,
                       captcha: dict | None = None) -> str:
    pairs = [
        ("loginFrom", "uframe"),
        ("postLoginHandler", "default"),
        ("layoutSelfAdapting", "true"),
        ("externalLogin", "qq"),
        ("displayMode", "popup"),
        ("layout", "vertical"),
        ("bizId", "1202000640"),
        ("appId", "kid_sjsj"),
        ("gameId", ""),
        ("redirectUrl", REDIRECT_URL),
        ("sessionId", captcha.get("sessionId", "") if captcha else ""),
        ("mainDivId", "embed_login_div"),
        ("includeFcmInfo", "false"),
        ("level", "8"),
        ("regLevel", "8"),
        ("sec", "1"),
        ("password", encrypted_pw),
        ("iframeId", "stage_login"),
        ("username", username),
        ("autoLogin", "on"),
    ]
    if captcha:
        pairs.append(("css", ""))
        pairs.append(("inputCaptcha", captcha.get("code", "")))
    return urlencode(pairs)


def _extract_captcha_id(html: str) -> str | None:
    if "inputCaptcha" not in html:
        return None
    m = re.search(r"captcha\.do\?captchaId=([^'\"\s&]+)", html)
    if m:
        return m.group(1)
    for pat in (r'id="sessionId"[^>]*value="([^"]+)"', r'name="sessionId"[^>]*value="([^"]+)"'):
        m = re.search(pat, html)
        if m:
            return m.group(1)
    return None


def _extract_server_msg(html: str) -> str | None:
    for pat in (r"__errorCallback\('([^']*)'\)", r'__errorCallback\("([^"]*)"\)'):
        m = re.search(pat, html)
        if m:
            return m.group(1)
    m = re.search(r'id="Msg"[^>]*>([^<]+)<', html)
    return m.group(1).strip() if m and m.group(1).strip() else None


async def invoke_ptlogin(username: str, password: str,
                         captcha: dict | None = None,
                         session_cookies: dict[str, str] | None = None) -> dict[str, Any]:
    """执行 ptlogin，返回 {ok, cookies, needCaptcha?, captchaId?, error?}。

    session_cookies: 验证码重试时的原会话 cookie（保持 captchaId 有效）。
    """
    jar: dict[str, dict[str, str]] = {}
    if session_cookies:
        jar = {k: {"name": k, "value": v, "domain": "ptlogin.4399.com"}
               for k, v in session_cookies.items()}

    # Step 1: frame init（重试时跳过，保持原会话；失败也继续，与 JS 一致）
    if not session_cookies:
        try:
            async with httpx.AsyncClient(timeout=15.0, follow_redirects=False) as hc:
                r = await hc.get(FRAME_URL, headers={"User-Agent": UA})
                for sc in r.headers.get_list("set-cookie"):
                    c = _parse_set_cookie(sc, "ptlogin.4399.com")
                    if c:
                        jar[c["name"]] = c
        except Exception as e:  # noqa: BLE001
            log.debug("frameInit 失败（忽略）: %s", e)

    # Step 2: login.do
    enc = _encrypt_password(password)
    body = _build_login_pairs(username, enc, captcha)
    cookie_header = "; ".join(f"{k}={v['value']}" for k, v in jar.items())
    try:
        async with httpx.AsyncClient(timeout=35.0, follow_redirects=False) as hc:
            r = await hc.post(LOGIN_URL, content=body, headers={
                "User-Agent": UA,
                "Referer": "http://ptlogin.4399.com/ptlogin/loginFrame.do",
                "Content-Type": "application/x-www-form-urlencoded",
                "Cookie": cookie_header,
            })
            html = r.text
            for sc in r.headers.get_list("set-cookie"):
                c = _parse_set_cookie(sc, "ptlogin.4399.com")
                if c:
                    jar[c["name"]] = c
    except Exception as e:  # noqa: BLE001
        return {"ok": False, "error": f"登录请求失败: {e}", "cookies": {}}

    cookies = {k: v["value"] for k, v in jar.items()}
    has_auth = any(k in cookies for k in ("Pauth", "Uauth", "Xauth"))
    if has_auth:
        log.info("ptlogin 成功 user=%s auth=%s", username,
                 ",".join(sorted(k for k in ("Pauth", "Uauth", "Xauth") if k in cookies)))
        return {"ok": True, "cookies": cookies}

    msg = _extract_server_msg(html) or "账号或密码错误（频繁登录可能触发限制）"
    captcha_id = _extract_captcha_id(html)
    if captcha_id:
        image = await fetch_captcha_image(cookies, captcha_id)
        return {"ok": False, "needCaptcha": True, "captchaId": captcha_id,
                "image": image, "error": msg, "cookies": cookies}
    return {"ok": False, "error": msg, "cookies": cookies}


async def fetch_captcha_image(cookies: dict[str, str], captcha_id: str,
                              refresh: bool = False) -> str | None:
    """下载验证码图片，返回 data:image/...;base64,... 供前端显示。"""
    path = "/ptlogin/captcha.do?captchaId=" + captcha_id + ("&xx=1" if refresh else "")
    try:
        async with httpx.AsyncClient(timeout=15.0) as hc:
            r = await hc.get("http://ptlogin.4399.com" + path, headers={
                "User-Agent": UA,
                "Referer": FRAME_URL,
                "Cookie": "; ".join(f"{k}={v}" for k, v in cookies.items()),
            })
            if r.status_code != 200 or not r.content:
                return None
            ct = r.headers.get("content-type", "").split(";")[0].strip()
            if not ct.startswith("image/"):
                b = r.content
                ct = ("image/png" if b[:2] == b"\x89P" else
                      "image/gif" if b[:4] == b"GIF8" else
                      "image/jpeg" if b[:3] == b"\xff\xd8\xff" else "image/png")
            return f"data:{ct};base64," + base64.b64encode(r.content).decode("ascii")
    except Exception as e:  # noqa: BLE001
        log.debug("验证码图片获取失败: %s", e)
        return None


# --- check URL → game.html 参数（uid/sig/...） --------------------------------
CHECK_URL = (
    "http://ptlogin.4399.com/ptlogin/checkKidLoginUserCookie.do"
    "?appId=kid_sjsj"
    "&gameUrl=http%3A%2F%2Fsjsj-client.wanwan4399.com%2Fwww_sjsj%2Fgame.html"
    "&css=&level=8&loginLevel=8&regLevel=8"
    "&onLineStart=false&show=1&isCrossDomain=1&canBack=true"
    "&retUrl=http%3A%2F%2Fsjsj-client.wanwan4399.com%2Fwww_sjsj%2Fgame.html"
)


async def fetch_game_params(cookies: dict[str, str]) -> dict[str, str]:
    """带 ptlogin cookie 访问 check URL，从最终跳转 URL 解析 uid/sig/... 参数。

    check URL 会验证 cookie 并 302 到 game.html?uid=...&username=...&sig=...
    """
    async with httpx.AsyncClient(timeout=15.0, follow_redirects=True, headers={
        "User-Agent": UA,
        "Cookie": "; ".join(f"{k}={v}" for k, v in cookies.items()),
    }) as hc:
        r = await hc.get(CHECK_URL)
        final_url = str(r.url)
        log.debug("check URL 最终地址: %s", final_url[:300])
        from urllib.parse import parse_qs, unquote
        parsed = urlparse(final_url)
        qs = parse_qs(parsed.query)
        params = {k: v[0] for k, v in qs.items()}
        # PlatformAuthData.url = window.location.search.substring(1) = 完整查询串
        params["url"] = parsed.query
        # 有些响应把参数放在 HTML 里而非 URL，尝试从 body 提取
        if "uid" not in params or "sig" not in params:
            for pat in (r'uid["\']?\s*[:=]\s*["\'](\d+)', r'sig["\']?\s*[:=]\s*["\']([^"\']+)'):
                m = re.search(pat, r.text)
                if m:
                    params["uid" if "uid" in pat else "sig"] = m.group(1)
        return params
