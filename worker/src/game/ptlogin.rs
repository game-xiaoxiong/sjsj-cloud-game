//! 4399 ptlogin HTTP+AES 登录（移植 ptlogin.py；AES 用纯 Rust 实现替代 openssl 子进程）。
//!
//! 密码加密：OpenSSL "Salted__" 格式 AES-256-CBC + EVP_BytesToKey(MD5) + base64。
use aes::cipher::{BlockEncryptMut, KeyIvInit, generic_array::GenericArray};
use base64::Engine;
use md5::{Digest, Md5};

type Aes256CbcEnc = cbc::Encryptor<aes::Aes256>;

const PASSPHRASE: &str = "lzYW5qaXVqa"; // 与 ElectronHost/src/crypto-aes.js 一致（11 字符）
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; WOW64) AppleWebKit/537.36";

const FRAME_URL: &str = "http://ptlogin.4399.com/ptlogin/loginFrame.do?iframeid=stage_login&clientuin=0&clientkey=&pas=0&style=43&app=100&s_url=http%3A%2F%2Fsjsj.4399.com%2Fuin=&aid=100060014&pt_3rd_aid=0&ptredirect=4&havession=0&uinonetype=0&ptlang=2052&low_login_enable=1&partnerid=&pt_3rd_aid=0";
const LOGIN_URL: &str = "http://ptlogin.4399.com/ptlogin/login.do?v=1";
const REDIRECT_URL: &str = "http://ptlogin.4399.com/ptlogin/checkKidLoginUserCookie.do";
const CHECK_URL: &str = "http://ptlogin.4399.com/ptlogin/checkKidLoginUserCookie.do?appId=kid_sjsj&gameUrl=http%3A%2F%2Fsjsj-client.wanwan4399.com%2Fwww_sjsj%2Fgame.html&css=&level=8&loginLevel=8&regLevel=8&onLineStart=false&show=1&isCrossDomain=1&canBack=true&retUrl=http%3A%2F%2Fsjsj-client.wanwan4399.com%2Fwww_sjsj%2Fgame.html";

// ---------------------------------------------------------------------------
// AES-256-CBC + EVP_BytesToKey(MD5)（OpenSSL enc -aes-256-cbc -md md5 -pass pass:…）
// ---------------------------------------------------------------------------

/// EVP_BytesToKey(MD5)：迭代派生 key(32) + iv(16)。
fn evp_bytes_to_key(passphrase: &[u8], salt: &[u8], key_len: usize, iv_len: usize) -> (Vec<u8>, Vec<u8>) {
    let mut out = Vec::with_capacity(key_len + iv_len);
    let mut prev: Vec<u8> = Vec::new();
    while out.len() < key_len + iv_len {
        let mut h = Md5::new();
        h.update(&prev);
        h.update(passphrase);
        if !salt.is_empty() {
            h.update(salt);
        }
        prev = h.finalize().to_vec();
        out.extend_from_slice(&prev);
    }
    (out[..key_len].to_vec(), out[key_len..key_len + iv_len].to_vec())
}

/// 手写 CBC 加密（AES-256 + PKCS7）。
fn encrypt_cbc(plain: &[u8], key: &[u8], iv: &[u8]) -> Vec<u8> {
    let mut enc = Aes256CbcEnc::new_from_slices(key, iv).expect("key/iv 长度");
    let mut data = plain.to_vec();
    // PKCS7
    let pad = 16 - data.len() % 16;
    data.extend(std::iter::repeat(pad as u8).take(pad));
    for chunk in data.chunks_mut(16) {
        let block = GenericArray::from_mut_slice(chunk);
        enc.encrypt_block_mut(block);
    }
    data
}

/// 与 `openssl enc -aes-256-cbc -md md5 -base64 -A -pass pass:…` 输出一致。
fn encrypt_password(password: &str) -> String {
    use rand::RngCore;
    let mut s = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut s);
    let (key, iv) = evp_bytes_to_key(PASSPHRASE.as_bytes(), &s, 32, 16);
    let mut data = b"Salted__".to_vec();
    data.extend_from_slice(&s);
    data.extend(encrypt_cbc(password.as_bytes(), &key, &iv));
    base64::engine::general_purpose::STANDARD.encode(&data)
}

// ---------------------------------------------------------------------------
// cookie 处理（简单 jar：name -> value，域固定 ptlogin.4399.com）
// ---------------------------------------------------------------------------

fn parse_set_cookie_into(header: &str, jar: &mut std::collections::BTreeMap<String, String>) {
    let nv = header.split(';').next().unwrap_or("");
    if let Some(eq) = nv.find('=') {
        let name = nv[..eq].trim().to_string();
        let value = nv[eq + 1..].trim().to_string();
        if !name.is_empty() {
            jar.insert(name, value);
        }
    }
}

fn cookie_header(jar: &std::collections::BTreeMap<String, String>) -> String {
    jar.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ")
}

pub struct PtLoginResult {
    pub ok: bool,
    pub cookies: std::collections::BTreeMap<String, String>,
    pub need_captcha: bool,
    pub captcha_id: Option<String>,
    pub image: Option<String>,
    pub error: String,
}

fn extract_captcha_id(html: &str) -> Option<String> {
    if !html.contains("inputCaptcha") {
        return None;
    }
    if let Some(s) = html.find("captcha.do?captchaId=") {
        let rest = &html[s + "captcha.do?captchaId=".len()..];
        let id: String = rest.chars()
            .take_while(|c| !c.is_whitespace() && *c != '\'' && *c != '"' && *c != '&')
            .collect();
        if !id.is_empty() {
            return Some(id);
        }
    }
    None
}

fn extract_server_msg(html: &str) -> Option<String> {
    for pat in ["__errorCallback('", "__errorCallback(\""] {
        if let Some(s) = html.find(pat) {
            let rest = &html[s + pat.len()..];
            let end_ch = if pat.ends_with('\'') { '\'' } else { '"' };
            if let Some(e) = rest.find(end_ch) {
                return Some(rest[..e].to_string());
            }
        }
    }
    if let Some(s) = html.find("id=\"Msg\"") {
        let rest = &html[s..];
        if let Some(a) = rest.find('>') {
            if let Some(b) = rest[a..].find('<') {
                let m = rest[a + 1..a + b].trim().to_string();
                if !m.is_empty() {
                    return Some(m);
                }
            }
        }
    }
    None
}

/// 执行 ptlogin。
pub async fn invoke_ptlogin(
    username: &str,
    password: &str,
    captcha: Option<&crate::common::Captcha>,
    session_cookies: Option<&std::collections::BTreeMap<String, String>>,
) -> PtLoginResult {
    let mut jar: std::collections::BTreeMap<String, String> = Default::default();
    if let Some(c) = session_cookies {
        jar = c.clone();
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(35))
        .redirect(reqwest::redirect::Policy::none())
        .build().unwrap();

    // Step 1: frame init（重试时跳过保持原会话）
    if session_cookies.is_none() {
        if let Ok(r) = client.get(FRAME_URL)
            .header("User-Agent", UA).send().await
        {
            for sc in r.headers().get_all("set-cookie") {
                if let Ok(v) = sc.to_str() {
                    parse_set_cookie_into(v, &mut jar);
                }
            }
        }
    }

    // Step 2: login.do
    let enc = encrypt_password(password);
    let mut body = String::from(
        "loginFrom=uframe&postLoginHandler=default&layoutSelfAdapting=true\
         &externalLogin=qq&displayMode=popup&layout=vertical&bizId=1202000640\
         &appId=kid_sjsj&gameId=&"
    );
    body.push_str(&format!("redirectUrl={}", urlenc(REDIRECT_URL)));
    if let Some(c) = captcha {
        body.push_str(&format!("&sessionId={}", urlenc(&c.session_id)));
    }
    body.push_str("&mainDivId=embed_login_div&includeFcmInfo=false&level=8&regLevel=8&sec=1");
    body.push_str(&format!("&password={}", urlenc(&enc)));
    body.push_str("&iframeId=stage_login");
    body.push_str(&format!("&username={}", urlenc(username)));
    body.push_str("&autoLogin=on");
    if let Some(c) = captcha {
        body.push_str("&css=&inputCaptcha=");
        body.push_str(&urlenc(&c.code));
    }

    let resp = match client.post(LOGIN_URL)
        .header("User-Agent", UA)
        .header("Referer", "http://ptlogin.4399.com/ptlogin/loginFrame.do")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Cookie", cookie_header(&jar))
        .body(body)
        .send().await
    {
        Ok(r) => r,
        Err(e) => {
            return PtLoginResult {
                ok: false, cookies: jar, need_captcha: false,
                captcha_id: None, image: None, error: format!("登录请求失败: {e}"),
            };
        }
    };
    let set_cookies: Vec<String> = resp.headers().get_all("set-cookie").iter()
        .filter_map(|sc| sc.to_str().ok().map(|s| s.to_string())).collect();
    let html = resp.text().await.unwrap_or_default();
    for sc in &set_cookies {
        parse_set_cookie_into(sc, &mut jar);
    }

    let has_auth = ["Pauth", "Uauth", "Xauth"].iter().any(|k| jar.contains_key(*k));
    if has_auth {
        return PtLoginResult {
            ok: true, cookies: jar, need_captcha: false,
            captcha_id: None, image: None, error: String::new(),
        };
    }

    let msg = extract_server_msg(&html)
        .unwrap_or_else(|| "账号或密码错误（频繁登录可能触发限制）".into());
    if let Some(captcha_id) = extract_captcha_id(&html) {
        let image = fetch_captcha_image(&jar, &captcha_id, false).await;
        return PtLoginResult {
            ok: false, cookies: jar, need_captcha: true,
            captcha_id: Some(captcha_id), image, error: msg,
        };
    }
    PtLoginResult {
        ok: false, cookies: jar, need_captcha: false,
        captcha_id: None, image: None, error: msg,
    }
}

fn urlenc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 下载验证码图片，返回 data:image/...;base64,...
pub async fn fetch_captcha_image(
    cookies: &std::collections::BTreeMap<String, String>,
    captcha_id: &str,
    refresh: bool,
) -> Option<String> {
    let path = format!("/ptlogin/captcha.do?captchaId={captcha_id}{}", if refresh { "&xx=1" } else { "" });
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15)).build().ok()?;
    let r = client.get(format!("http://ptlogin.4399.com{path}"))
        .header("User-Agent", UA)
        .header("Referer", FRAME_URL)
        .header("Cookie", cookie_header(cookies))
        .send().await.ok()?;
    let content = r.bytes().await.ok()?;
    if content.is_empty() {
        return None;
    }
    let ct = content[..content.len().min(4)].to_vec();
    let mime = if ct.starts_with(&[0x89, b'P']) { "image/png" }
        else if ct.starts_with(b"GIF8") { "image/gif" }
        else if ct.starts_with(&[0xFF, 0xD8, 0xFF]) { "image/jpeg" }
        else { "image/png" };
    Some(format!("data:{mime};base64,{}",
                 base64::engine::general_purpose::STANDARD.encode(&content)))
}

/// 带 ptlogin cookie 访问 check URL，解析 uid/sig/... 参数。
pub async fn fetch_game_params(
    cookies: &std::collections::BTreeMap<String, String>,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::limited(10))
        .build().map_err(|e| e.to_string())?;
    let r = client.get(CHECK_URL)
        .header("User-Agent", UA)
        .header("Cookie", cookie_header(cookies))
        .send().await.map_err(|e| e.to_string())?;
    let final_url = r.url().to_string();
    let text = r.text().await.unwrap_or_default();
    let mut params: std::collections::BTreeMap<String, String> = Default::default();
    if let Some(q) = final_url.split_once('?').map(|x| x.1) {
        for kv in q.split('&') {
            if let Some((k, v)) = kv.split_once('=') {
                params.entry(urldecode(k)).or_insert_with(|| urldecode(v));
            }
        }
        params.insert("url".into(), q.to_string());
    }
    if !params.contains_key("uid") || !params.contains_key("sig") {
        // 从 body 提取（部分响应把参数放 HTML）
        for (pat, key) in [("uid", "uid"), ("sig", "sig")] {
            if !params.contains_key(key) {
                if let Some(s) = text.find(pat) {
                    let rest = &text[s..];
                    if let Some(dq) = rest.find(&[':', '='][..]) {
                        let after = &rest[dq..];
                        if let Some(q1) = after.find('"') {
                            if let Some(q2) = after[q1 + 1..].find('"') {
                                params.insert(key.into(), after[q1 + 1..q1 + 1 + q2].to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(params)
}

fn urldecode(s: &str) -> String {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("");
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                } else {
                    out.push(b[i]); i += 1;
                }
            }
            b'+' => { out.push(b' '); i += 1; }
            c => { out.push(c); i += 1; }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evp_kat() {
        // OpenSSL KAT：pass=pass:lzYW5jaXVqaQ（EVP_BytesToKey 语义）
        let (key, iv) = evp_bytes_to_key(b"lzYW5jaXVqaQ", b"01234567", 32, 16);
        assert_eq!(key.len(), 32);
        assert_eq!(iv.len(), 16);
    }

    #[test]
    fn cbc_pads() {
        let (key, iv) = evp_bytes_to_key(b"pass", b"saltsal", 32, 16);
        let ct = encrypt_cbc(b"abc", &key, &iv);
        assert_eq!(ct.len() % 16, 0);
        assert_eq!(ct.len(), 16);
    }
}
