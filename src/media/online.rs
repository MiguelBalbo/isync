//! MusicBrainz + Cover Art Archive lookups (no account, no personal data sent).

use serde_json::Value;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const UA: &str = concat!("iSync/", env!("CARGO_PKG_VERSION"), " ( iPod sync tool )");

fn agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .build()
            .new_agent()
    })
}

/// MusicBrainz asks for at most one request per second.
fn throttle() {
    static LAST: OnceLock<Mutex<Instant>> = OnceLock::new();
    let m = LAST.get_or_init(|| Mutex::new(Instant::now() - Duration::from_secs(2)));
    let mut last = m.lock().unwrap();
    let elapsed = last.elapsed();
    if elapsed < Duration::from_millis(1100) {
        std::thread::sleep(Duration::from_millis(1100) - elapsed);
    }
    *last = Instant::now();
}

pub fn get_json(url: &str) -> Option<Value> {
    throttle();
    let mut res = agent().get(url).header("User-Agent", UA).header("Accept", "application/json").call().ok()?;
    if res.status() != 200 {
        return None;
    }
    res.body_mut().read_json::<Value>().ok()
}

fn get_bytes(url: &str) -> Option<Vec<u8>> {
    let mut res = agent().get(url).header("User-Agent", UA).call().ok()?;
    if res.status() != 200 {
        return None;
    }
    res.body_mut().with_config().limit(20 * 1024 * 1024).read_to_vec().ok()
}

pub fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn lucene(s: &str) -> String {
    s.chars()
        .map(|c| if "+-&|!(){}[]^\"~*?:\\/".contains(c) { ' ' } else { c })
        .collect()
}

pub fn cover_for_release(mbid: &str) -> Option<Vec<u8>> {
    get_bytes(&format!("https://coverartarchive.org/release/{mbid}/front-500"))
        .filter(|b| image::load_from_memory(b).is_ok())
}

fn cover_for_release_group(mbid: &str) -> Option<Vec<u8>> {
    get_bytes(&format!("https://coverartarchive.org/release-group/{mbid}/front-500"))
        .filter(|b| image::load_from_memory(b).is_ok())
}

/// Find a front cover for "artist – album".
pub fn find_cover(artist: &str, album: &str) -> Option<Vec<u8>> {
    if album.is_empty() {
        return None;
    }
    let mut q = format!("release:\"{}\"", lucene(album));
    if !artist.is_empty() {
        q.push_str(&format!(" AND artist:\"{}\"", lucene(artist)));
    }
    let v = get_json(&format!("https://musicbrainz.org/ws/2/release/?query={}&fmt=json&limit=5", encode(&q)))?;
    let releases = v["releases"].as_array()?;
    for r in releases.iter().filter(|r| r["score"].as_u64().unwrap_or(0) >= 80) {
        if let Some(id) = r["id"].as_str() {
            if let Some(c) = cover_for_release(id) {
                return Some(c);
            }
        }
        if let Some(rg) = r["release-group"]["id"].as_str() {
            if let Some(c) = cover_for_release_group(rg) {
                return Some(c);
            }
        }
    }
    None
}

pub fn artist_credit(v: &Value) -> String {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|c| format!("{}{}", c["name"].as_str().unwrap_or(""), c["joinphrase"].as_str().unwrap_or("")))
                .collect::<String>()
        })
        .unwrap_or_default()
}

/// Generated cover used when no artwork exists anywhere, so every track has one.
pub fn placeholder_cover(album: &str, artist: &str) -> Vec<u8> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (album, artist).hash(&mut h);
    let seed = h.finish();
    let hue = (seed % 360) as f32;
    let (r1, g1, b1) = hsl(hue, 0.55, 0.45);
    let (r2, g2, b2) = hsl((hue + 40.0) % 360.0, 0.6, 0.22);
    let size = 500u32;
    let img = image::RgbImage::from_fn(size, size, |x, y| {
        let t = (x + y) as f32 / (2 * size) as f32;
        let mut c = [
            (r1 as f32 * (1.0 - t) + r2 as f32 * t) as u8,
            (g1 as f32 * (1.0 - t) + g2 as f32 * t) as u8,
            (b1 as f32 * (1.0 - t) + b2 as f32 * t) as u8,
        ];
        // a simple vinyl record in the middle
        let (dx, dy) = (x as f32 - 250.0, y as f32 - 250.0);
        let d = (dx * dx + dy * dy).sqrt();
        if d < 170.0 {
            let groove = if (d as u32 / 6) % 2 == 0 { 18 } else { 28 };
            c = if d < 55.0 { [255, 255, 255] } else if d < 60.0 { [20, 20, 20] } else { [groove, groove, groove] };
            if d < 55.0 && d > 8.0 {
                c = [
                    (r1 as u16 + 255).div_ceil(2) as u8,
                    (g1 as u16 + 255).div_ceil(2) as u8,
                    (b1 as u16 + 255).div_ceil(2) as u8,
                ];
            } else if d <= 8.0 {
                c = [10, 10, 10];
            }
        }
        image::Rgb(c)
    });
    let mut out = std::io::Cursor::new(Vec::new());
    let _ = image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Jpeg);
    out.into_inner()
}

fn hsl(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match h as u32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (((r + m) * 255.0) as u8, ((g + m) * 255.0) as u8, ((b + m) * 255.0) as u8)
}
