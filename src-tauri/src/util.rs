//! Small dependency-free helpers shared by the bridge, paths and config
//! modules: URL host checks, base64, SHA-256 (for the app-lock password
//! hash and cache file names) and local time for quiet hours.

use std::sync::OnceLock;

// ---------------------------------------------------------------------------
// URLs

/// Lowercase host (no scheme, userinfo, port or path) of an absolute URL,
/// or "" when there is none. Exact-host comparison against this is what
/// keeps `web.whatsapp.com.evil.example` and
/// `web.whatsapp.com@evil.example` from passing as WhatsApp.
pub fn host_of(url: &str) -> String {
    let Some(rest) = url.split("://").nth(1) else { return String::new() };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(end) = hostport.find(']') {
        // IPv6 literal: keep the address inside the brackets.
        &hostport[1..end]
    } else {
        hostport.split(':').next().unwrap_or("")
    };
    host.trim().to_ascii_lowercase()
}

pub fn scheme_of(url: &str) -> String {
    url.split(':').next().unwrap_or("").trim().to_ascii_lowercase()
}

/// True only for the real WhatsApp Web origin.
pub fn is_whatsapp_url(url: &str) -> bool {
    scheme_of(url) == "https" && host_of(url) == "web.whatsapp.com"
}

/// Convert a `file://` URL back to a path (percent-decoding the bytes that
/// `paths::file_url` encodes). Returns None for non-file URLs.
pub fn url_to_path(url: &str) -> Option<std::path::PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let mut bytes: Vec<u8> = Vec::with_capacity(rest.len());
    let raw = rest.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            let hex = std::str::from_utf8(&raw[i + 1..i + 3]).ok()?;
            let byte = u8::from_str_radix(hex, 16).ok()?;
            bytes.push(byte);
            i += 3;
        } else {
            bytes.push(raw[i]);
            i += 1;
        }
    }
    // file:///C:/... on Windows keeps a leading slash before the drive.
    #[cfg(windows)]
    let candidate = if bytes.len() > 2 && bytes[0] == b'/' && bytes[2] == b':' {
        bytes.remove(0);
        bytes
    } else {
        bytes
    };
    #[cfg(not(windows))]
    let candidate = bytes;
    Some(std::path::PathBuf::from(String::from_utf8_lossy(&candidate).into_owned()))
}

// ---------------------------------------------------------------------------
// Base64 (standard alphabet, with padding on encode; decode tolerates
// missing padding and whitespace so clipboard/notification payloads from
// JS never fail on cosmetics).

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let n = chunk.len();
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        out.push(B64[(b[0] >> 2) as usize] as char);
        out.push(B64[(((b[0] & 0x03) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if n > 1 { B64[(((b[1] & 0x0f) << 2) | (b[2] >> 6)) as usize] as char } else { '=' });
        out.push(if n > 2 { B64[(b[2] & 0x3f) as usize] as char } else { '=' });
    }
    out
}

fn b64_value(b: u8) -> Option<u32> {
    match b {
        b'A'..=b'Z' => Some((b - b'A') as u32),
        b'a'..=b'z' => Some((b - b'a' + 26) as u32),
        b'0'..=b'9' => Some((b - b'0' + 52) as u32),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() > 8 * 1024 * 1024 {
        return None;
    }
    let vals: Vec<u32> = s.bytes().filter(|b| !b.is_ascii_whitespace()).filter_map(b64_value).collect();
    // Every non-alphabet character other than '=' padding must have mapped
    // to a value; a stray symbol means this is not base64 at all.
    let meaningful = s.bytes().filter(|b| !b.is_ascii_whitespace() && *b != b'=').count();
    if meaningful != vals.len() {
        return None;
    }
    let mut out = Vec::with_capacity(vals.len() / 4 * 3 + 3);
    for quad in vals.chunks(4) {
        let mut acc: u32 = 0;
        for (i, v) in quad.iter().enumerate() {
            acc |= v << (18 - 6 * (i as u32));
        }
        let nbytes = match quad.len() {
            4 => 3,
            3 => 2,
            2 => 1,
            _ => return None,
        };
        out.push((acc >> 16) as u8);
        if nbytes > 1 {
            out.push((acc >> 8) as u8);
        }
        if nbytes > 2 {
            out.push(acc as u8);
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// SHA-256. The round constants are derived exactly at first use (integer
// sqrt/cbrt of the first primes) instead of embedding lookup tables, so
// there is nothing to mistype. Verified against the FIPS vectors.

fn first_primes(n: usize) -> Vec<u64> {
    let mut primes = Vec::with_capacity(n);
    let mut x = 2u64;
    while primes.len() < n {
        if primes.iter().take_while(|&&p| p * p <= x).all(|&p| x % p != 0) {
            primes.push(x);
        }
        x += 1;
    }
    primes
}

fn isqrt_u128(n: u128) -> u128 {
    let (mut lo, mut hi) = (0u128, 1u128 << 40);
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        if mid * mid <= n {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

fn icbrt_u128(n: u128) -> u128 {
    let (mut lo, mut hi) = (0u128, 1u128 << 40);
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        if mid * mid * mid <= n {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

struct Sha256Tables {
    h0: [u32; 8],
    k: [u32; 64],
}

fn tables() -> &'static Sha256Tables {
    static TABLES: OnceLock<Sha256Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let primes = first_primes(64);
        let mut h0 = [0u32; 8];
        for (i, p) in primes.iter().take(8).enumerate() {
            h0[i] = (isqrt_u128((*p as u128) << 64) & 0xffff_ffff) as u32;
        }
        let mut k = [0u32; 64];
        for (i, p) in primes.iter().enumerate() {
            k[i] = (icbrt_u128((*p as u128) << 96) & 0xffff_ffff) as u32;
        }
        Sha256Tables { h0, k }
    })
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let t = tables();
    let mut h = t.h0;
    let bitlen = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_be_bytes());

    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let big_s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(big_s1)
                .wrapping_add(ch)
                .wrapping_add(t.k[i])
                .wrapping_add(w[i]);
            let big_s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (b & c) ^ (c & a);
            let t2 = big_s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, val) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(val);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    sha256(data).iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// Local time (quiet hours). std has no local-time API; ask the OS once per
// gated notification (a handful per minute at most).

pub fn local_hhmm() -> Option<(u32, u32)> {
    let out = if cfg!(target_os = "windows") {
        std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "[DateTime]::Now.ToString('HH:mm')"])
            .output()
            .ok()?
    } else {
        std::process::Command::new("date")
            .args(["+%H:%M"])
            .output()
            .ok()?
    };
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (h, m) = text.trim().split_once(':')?;
    Some((h.trim().parse().ok()?, m.trim().parse().ok()?))
}

/// True when `now` (minutes since midnight) is inside [start, end), where
/// start > end means the window crosses midnight.
pub fn in_window(now_min: u32, start_min: u32, end_min: u32) -> bool {
    if start_min <= end_min {
        now_min >= start_min && now_min < end_min
    } else {
        now_min >= start_min || now_min < end_min
    }
}

pub fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let h: u32 = h.parse().ok()?;
    let m: u32 = m.parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(h * 60 + m)
}
