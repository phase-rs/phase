use std::io::{Read, Write};

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::Json;
use base64::Engine;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use font8x8::{UnicodeFonts, BASIC_FONTS};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::auth::require_origin;
use crate::economy::day_string;
use crate::AppState;

pub const SHARE_PREFIX: &str = "r1.";
pub const MAX_TOKEN_LEN: usize = 4096;
pub const MAX_JSON_LEN: usize = 16_384;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShareResult {
    pub v: u8,
    pub kind: String,
    pub format: String,
    pub result: String,
    #[serde(default)]
    pub deck: Option<String>,
    #[serde(default)]
    pub opponent: Option<String>,
    #[serde(default)]
    pub event: Option<String>,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub site: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ShareInput {
    pub format: String,
    pub result: String,
    #[serde(default)]
    pub deck: Option<String>,
    #[serde(default)]
    pub opponent: Option<String>,
    #[serde(default)]
    pub event: Option<String>,
    #[serde(default)]
    pub date: String,
}

fn clean_opt(raw: Option<&str>, max: usize, field: &str) -> Result<Option<String>, String> {
    let Some(s) = raw else { return Ok(None) };
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    if s.chars().count() > max || s.chars().any(|c| c.is_control()) {
        return Err(format!("{field} is invalid or too long (max {max})"));
    }
    Ok(Some(s.to_string()))
}

impl ShareResult {
    pub fn validate(&self) -> Result<(), String> {
        if self.v != 1 {
            return Err("unsupported share version".into());
        }
        if self.kind != "result" {
            return Err("unsupported share kind".into());
        }
        if self.format.trim().is_empty()
            || self.format.chars().count() > 80
            || self.format.chars().any(|c| c.is_control())
        {
            return Err("format is required and must be at most 80 visible characters".into());
        }
        if !matches!(self.result.as_str(), "win" | "loss" | "draw" | "complete") {
            return Err("result must be win, loss, draw or complete".into());
        }
        clean_opt(self.deck.as_deref(), 100, "deck")?;
        clean_opt(self.opponent.as_deref(), 48, "opponent")?;
        clean_opt(self.event.as_deref(), 100, "event")?;
        clean_opt(Some(&self.date), 32, "date")?;
        clean_opt(Some(&self.site), 120, "site")?;
        Ok(())
    }
}

pub fn encode_share(payload: &ShareResult) -> Result<String, String> {
    payload.validate()?;
    let json = serde_json::to_vec(payload)
        .map_err(|_| "share payload could not be encoded".to_string())?;
    if json.len() > MAX_JSON_LEN {
        return Err("share payload is too large".into());
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
    enc.write_all(&json)
        .map_err(|_| "share payload could not be compressed".to_string())?;
    let compressed = enc
        .finish()
        .map_err(|_| "share payload could not be compressed".to_string())?;
    let token = format!(
        "{SHARE_PREFIX}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(compressed)
    );
    if token.len() > MAX_TOKEN_LEN {
        return Err("share token would be too large".into());
    }
    Ok(token)
}

pub fn decode_share(token: &str) -> Result<ShareResult, String> {
    if token.len() > MAX_TOKEN_LEN || token.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("share token is malformed".into());
    }
    let body = token
        .strip_prefix(SHARE_PREFIX)
        .ok_or_else(|| "unsupported share token prefix".to_string())?;
    let compressed = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(body)
        .map_err(|_| "share token is not valid base64url".to_string())?;
    if compressed.len() > MAX_TOKEN_LEN {
        return Err("share token is too large".into());
    }
    let mut decoder = ZlibDecoder::new(&compressed[..]).take(MAX_JSON_LEN as u64 + 1);
    let mut json = Vec::new();
    decoder
        .read_to_end(&mut json)
        .map_err(|_| "share token could not be decompressed".to_string())?;
    if json.len() > MAX_JSON_LEN {
        return Err("share payload is too large".into());
    }
    let payload: ShareResult =
        serde_json::from_slice(&json).map_err(|_| "share payload is invalid".to_string())?;
    payload.validate()?;
    Ok(payload)
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn share_summary(p: &ShareResult) -> String {
    let mut parts = vec![format!("{} — {}", p.format, p.result.to_uppercase())];
    if let Some(d) = &p.deck {
        parts.push(format!("Deck: {d}"));
    }
    if let Some(e) = &p.event {
        parts.push(format!("Event: {e}"));
    }
    if let Some(o) = &p.opponent {
        parts.push(format!("vs {o}"));
    }
    parts.join(" · ")
}

pub async fn create_share(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<ShareInput>,
) -> Response {
    if let Err(e) = require_origin(&state, &headers) {
        return e.into_response();
    }
    let now = state.clock.now_ms();
    let origin = state.cfg.origin.trim_end_matches('/').to_string();
    let pretty_format = state
        .catalog
        .format(input.format.trim())
        .map(|f| f.name.clone())
        .unwrap_or_else(|| input.format.trim().to_string());
    let payload = ShareResult {
        v: 1,
        kind: "result".into(),
        format: pretty_format,
        result: input.result.trim().to_ascii_lowercase(),
        deck: match clean_opt(input.deck.as_deref(), 100, "deck") {
            Ok(v) => v,
            Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
        },
        opponent: match clean_opt(input.opponent.as_deref(), 48, "opponent") {
            Ok(v) => v,
            Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
        },
        event: match clean_opt(input.event.as_deref(), 100, "event") {
            Ok(v) => v,
            Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
        },
        date: if input.date.trim().is_empty() {
            day_string(now)
        } else {
            input.date.trim().to_string()
        },
        site: origin.clone(),
    };
    match encode_share(&payload) {
        Ok(token) => Json(json!({
            "token": token,
            "url": format!("{origin}/r/{token}"),
            "image": format!("{origin}/r/{token}/card.png"),
            "summary": share_summary(&payload),
        }))
        .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

pub async fn share_page(State(state): State<AppState>, Path(token): Path<String>) -> Response {
    let payload = match decode_share(&token) {
        Ok(p) => p,
        Err(e) => return (StatusCode::NOT_FOUND, Html(format!("<!doctype html><meta charset=\"utf-8\"><title>Invalid result link</title><p>Invalid result link: {}</p>", escape_html(&e)))).into_response(),
    };
    let origin = state.cfg.origin.trim_end_matches('/');
    let image = format!("{origin}/r/{token}/card.png");
    let url = format!("{origin}/r/{token}");
    let title = format!("{} — {}", payload.format, payload.result.to_uppercase());
    let desc = share_summary(&payload);
    let e = |s: &str| escape_html(s);
    let body = r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>__TITLE__</title>
<meta name="description" content="__DESC__">
<link rel="canonical" href="__URL__">
<meta property="og:type" content="website">
<meta property="og:site_name" content="Phase Site">
<meta property="og:title" content="__TITLE__">
<meta property="og:description" content="__DESC__">
<meta property="og:url" content="__URL__">
<meta property="og:image" content="__IMAGE__">
<meta property="og:image:width" content="1200"><meta property="og:image:height" content="630">
<meta property="og:image:type" content="image/png">
<meta name="twitter:card" content="summary_large_image">
<meta name="twitter:title" content="__TITLE__"><meta name="twitter:description" content="__DESC__"><meta name="twitter:image" content="__IMAGE__">
<style>body{margin:0;background:#101418;color:#f4f4f5;font:16px/1.5 system-ui,sans-serif;display:grid;place-items:center;min-height:100vh}main{max-width:42rem;padding:2rem}img{width:100%;border-radius:12px;border:1px solid #2b323c}h1{font-size:1.8rem;margin:.8rem 0 .2rem}p{color:#a1a1aa}.tag{color:#ff7a18;font-weight:700;letter-spacing:.08em;text-transform:uppercase;font-size:.8rem}a{color:#ff9a4d}</style>
</head><body><main><div class="tag">Match result</div><img src="__IMAGE__" alt="__TITLE__" width="1200" height="630"><h1>__TITLE__</h1><p>__DESC__</p><p>__DATE__ · <a href="__ORIGIN__/">Play a queue on Phase Site</a></p></main></body></html>"#
        .replace("__TITLE__", &e(&title))
        .replace("__DESC__", &e(&desc))
        .replace("__URL__", &e(&url))
        .replace("__IMAGE__", &e(&image))
        .replace("__DATE__", &e(&payload.date))
        .replace("__ORIGIN__", &e(origin));
    ([(header::CACHE_CONTROL, "public, max-age=300")], Html(body)).into_response()
}

// ---------- 1200×630 PNG OG card (no native image deps) ----------

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 12);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    out
}

struct Canvas {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Canvas {
    fn new(w: usize, h: usize, bg: [u8; 3]) -> Self {
        let mut px = vec![0u8; w * h * 3];
        for chunk in px.chunks_exact_mut(3) {
            chunk.copy_from_slice(&bg);
        }
        Self { w, h, px }
    }

    fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: [u8; 3]) {
        let x1 = (x + w).min(self.w);
        let y1 = (y + h).min(self.h);
        for yy in y..y1 {
            for xx in x..x1 {
                let i = (yy * self.w + xx) * 3;
                self.px[i..i + 3].copy_from_slice(&color);
            }
        }
    }

    fn text(
        &mut self,
        x: usize,
        y: usize,
        scale: usize,
        text: &str,
        color: [u8; 3],
        max_chars: usize,
    ) -> usize {
        let mut cx = x;
        for ch in text.chars().take(max_chars) {
            let up = ch.to_ascii_uppercase();
            if up.is_whitespace() {
                cx += 6 * scale;
                continue;
            }
            if let Some(glyph) = BASIC_FONTS.get(up) {
                for (row, byte) in glyph.iter().enumerate() {
                    for col in 0..8 {
                        if byte & (1 << col) != 0 {
                            self.rect(cx + col * scale, y + row * scale, scale, scale, color);
                        }
                    }
                }
            }
            cx += 8 * scale;
            if cx + 8 * scale > self.w {
                break;
            }
        }
        cx
    }
}

fn render_og_png(payload: &ShareResult) -> Vec<u8> {
    let w = 1200usize;
    let h = 630usize;
    let bg = [16, 20, 24];
    let panel = [24, 30, 38];
    let muted = [161, 161, 170];
    let text = [244, 244, 245];
    let accent = match payload.result.as_str() {
        "win" => [74, 222, 128],
        "loss" => [248, 113, 113],
        "draw" => [250, 204, 21],
        _ => [255, 122, 24],
    };
    let mut c = Canvas::new(w, h, bg);
    c.rect(0, 0, w, 12, accent);
    c.rect(0, h - 12, w, 12, [255, 122, 24]);

    // Brand strip.
    c.text(60, 44, 3, "PHASE.SITE", muted, 40);
    c.rect(60, 84, 360, 2, [43, 50, 60]);

    // Format (two lines, upper-cased).
    let fmt: String = payload.format.to_uppercase();
    let max_chars = 30usize;
    let chars: Vec<char> = fmt.chars().collect();
    let line1: String = chars.iter().take(max_chars).collect();
    let mut y = 128;
    c.text(60, y, 5, &line1, text, max_chars);
    y += 64;
    if chars.len() > max_chars {
        let line2: String = chars.iter().skip(max_chars).take(max_chars).collect();
        c.text(60, y, 5, &line2, text, max_chars);
        y += 64;
    }

    // Result word.
    y += 36;
    let result_word = payload.result.to_uppercase();
    c.text(60, y, 9, &result_word, accent, 14);
    y += 120;

    // Deck / event / opponent in two lines.
    let meta = match (&payload.deck, &payload.event, &payload.opponent) {
        (Some(d), _, _) => format!("DECK: {d}"),
        (None, Some(ev), _) => format!("EVENT: {ev}"),
        _ => String::new(),
    };
    if !meta.is_empty() {
        c.text(60, y, 3, &meta, text, 38);
        y += 44;
    }
    let sub = [
        payload.opponent.as_ref().map(|o| format!("VS {o}")),
        Some(payload.date.clone()),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    if !sub.is_empty() {
        c.text(60, y, 3, &sub, muted, 38);
    }

    // Decorative card stack on the right.
    let card = panel;
    c.rect(912, 140, 200, 280, card);
    c.rect(912, 140, 200, 6, accent);
    c.rect(932, 300, 160, 4, [43, 50, 60]);
    c.rect(932, 324, 120, 4, [43, 50, 60]);
    c.rect(932, 348, 140, 4, [43, 50, 60]);
    c.rect(932, 372, 90, 4, accent);
    c.rect(990, 168, 44, 44, accent);
    c.rect(932, 168, 44, 44, [43, 50, 60]);

    // Footer origin.
    let origin = payload
        .site
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/');
    c.text(60, h - 54, 2, origin, muted, 60);

    // Encode scanlines + zlib.
    let mut raw = Vec::with_capacity((w * 3 + 1) * h);
    for yy in 0..h {
        raw.push(0);
        raw.extend_from_slice(&c.px[yy * w * 3..(yy + 1) * w * 3]);
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(&raw).expect("in-memory zlib write");
    let idat = enc.finish().expect("in-memory zlib finish");

    let mut out = Vec::with_capacity(idat.len() + 128);
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    out.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
    out.extend_from_slice(&png_chunk(b"IDAT", &idat));
    out.extend_from_slice(&png_chunk(b"IEND", &[]));
    out
}

pub async fn share_png(State(_state): State<AppState>, Path(token): Path<String>) -> Response {
    let payload = match decode_share(&token) {
        Ok(p) => p,
        Err(_) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"error": "invalid result link"})),
            )
                .into_response()
        }
    };
    let png = render_og_png(&payload);
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        png,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ShareResult {
        ShareResult {
            v: 1,
            kind: "result".into(),
            format: "Standard".into(),
            result: "win".into(),
            deck: Some("Mono-Red Prowess".into()),
            opponent: Some("jamie".into()),
            event: Some("Friday Night Queue".into()),
            date: "2026-12-25".into(),
            site: "https://phase.site".into(),
        }
    }

    #[test]
    fn share_roundtrip_and_tamper_rejection() {
        let p = sample();
        let token = encode_share(&p).unwrap();
        assert!(token.starts_with("r1."));
        assert_eq!(decode_share(&token).unwrap(), p);
        assert!(decode_share("").is_err());
        assert!(decode_share("r1.notbase64!").is_err());
        assert!(decode_share("r2.abc").is_err());
        let mut chars: Vec<char> = token.chars().collect();
        let mid = chars.len() / 2;
        chars[mid] = if chars[mid] == 'A' { 'B' } else { 'A' };
        let mutated: String = chars.into_iter().collect();
        assert!(decode_share(&mutated).map(|x| x != p).unwrap_or(true));
        assert!(decode_share(&("r1.".to_string() + &"A".repeat(5000))).is_err());
    }

    #[test]
    fn share_validation_rejects_bad_fields() {
        let mut p = sample();
        p.result = "winner".into();
        assert!(encode_share(&p).is_err());
        let mut p = sample();
        p.kind = "profile".into();
        assert!(encode_share(&p).is_err());
        let mut p = sample();
        p.format = "bad\nname".into();
        assert!(encode_share(&p).is_err());
        let mut p = sample();
        p.deck = Some("x".repeat(101));
        assert!(encode_share(&p).is_err());
        let mut p = sample();
        p.v = 2;
        assert!(encode_share(&p).is_err());
    }

    #[test]
    fn og_png_is_1200x630_png() {
        let png = render_og_png(&sample());
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&png[12..16], b"IHDR");
        let w = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(png[20..24].try_into().unwrap());
        assert_eq!((w, h), (1200, 630));
        assert!(png.len() > 5_000);
        assert!(png.windows(4).any(|w| w == b"IEND"));
    }

    #[test]
    fn share_summary_includes_key_facts() {
        let s = share_summary(&sample());
        assert!(s.contains("Standard — WIN"));
        assert!(s.contains("Mono-Red Prowess"));
        assert!(s.contains("vs jamie"));
    }
}
