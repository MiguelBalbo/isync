//! HASH58 signature required by iPod Classic and nano 3G/4G.
//! Port of the algorithm documented by libgpod / iOpenPod (GPL-3.0).

use hmac::{Hmac, KeyInit, Mac};
use sha1::{Digest, Sha1};

const SEED: [u8; 18] = [
    0x67, 0x23, 0xfe, 0x30, 0x45, 0x33, 0xf8, 0x90, 0x99, 0x21, 0x07, 0xc1, 0xd0, 0x12, 0xb2,
    0xa1, 0x07, 0x81,
];

fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if b & 1 != 0 {
            p ^= a;
        }
        let hi = a & 0x80;
        a <<= 1;
        if hi != 0 {
            a ^= 0x1b;
        }
        b >>= 1;
    }
    p
}

fn sboxes() -> ([u8; 256], [u8; 256]) {
    let mut sbox = [0u8; 256];
    for i in 0..256usize {
        let v = i as u8;
        let mut inv = 0u8;
        if v != 0 {
            inv = 1;
            for _ in 0..254 {
                inv = gmul(inv, v);
            }
        }
        let mut r = inv ^ 0x63;
        for s in 1..5 {
            r ^= inv.rotate_left(s);
        }
        sbox[i] = r;
    }
    let mut inverse = [0u8; 256];
    for (i, &s) in sbox.iter().enumerate() {
        inverse[s as usize] = i as u8;
    }
    (sbox, inverse)
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

fn key_for(guid: &[u8; 8]) -> [u8; 20] {
    let (sbox, inv) = sboxes();
    let mut derived = Vec::with_capacity(16);
    for pair in guid.chunks(2) {
        let (l, r) = (pair[0] as u32, pair[1] as u32);
        let value = if l != 0 && r != 0 { l / gcd(l, r) * r } else { 1 };
        for part in [(value >> 8) as u8, (value & 0xff) as u8] {
            derived.push(sbox[part as usize]);
            derived.push(inv[part as usize]);
        }
    }
    let mut h = Sha1::new();
    h.update(SEED);
    h.update(&derived);
    h.finalize().into()
}

/// Sign a serialized iTunesDB in place.
pub fn sign(db: &mut [u8], guid: &[u8; 8]) {
    let mut normalized = db.to_vec();
    for (off, len) in [(0x18usize, 8usize), (0x32, 20), (0x58, 20)] {
        normalized[off..off + len].fill(0);
    }
    normalized[0x30..0x32].copy_from_slice(&1u16.to_le_bytes());
    db[0x30..0x32].copy_from_slice(&1u16.to_le_bytes());
    let mut mac = <Hmac<Sha1> as KeyInit>::new_from_slice(&key_for(guid)).expect("hmac key");
    mac.update(&normalized);
    let sig = mac.finalize().into_bytes();
    db[0x58..0x58 + 20].copy_from_slice(&sig);
}

pub fn parse_guid(text: &str) -> Option<[u8; 8]> {
    let t = text.trim().trim_start_matches("0x").trim_start_matches("0X").replace(' ', "");
    if t.len() != 16 {
        return None;
    }
    let mut out = [0u8; 8];
    for i in 0..8 {
        out[i] = u8::from_str_radix(&t[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sbox_is_aes() {
        let (s, i) = sboxes();
        assert_eq!(s[0], 0x63);
        assert_eq!(s[1], 0x7c);
        assert_eq!(s[0x53], 0xed);
        assert_eq!(i[0x63], 0);
    }
    #[test]
    fn guid_parse() {
        assert_eq!(parse_guid("0x000A27001A2B3C4D").unwrap()[1], 0x0a);
    }
}

#[cfg(test)]
mod crosscheck {
    /// `HASH58_DUMP=/path cargo test dump_for_crosscheck -- --ignored`
    #[test]
    #[ignore]
    fn dump_for_crosscheck() {
        let out = std::env::var("HASH58_DUMP").unwrap();
        let model = crate::ipod::device::model_by_key("classic").unwrap();
        let mut db = crate::ipod::itunesdb::ItunesDb::new(&model, "Teste");
        db.add_track(&crate::ipod::itunesdb::NewTrack { title: "x".into(), ext: "mp3".into(), ..Default::default() });
        let guid = super::parse_guid("000A27001A2B3C4D").unwrap();
        let signed = db.to_bytes(crate::ipod::device::Checksum::Hash58, Some(guid)).unwrap();
        std::fs::write(&out, &signed).unwrap();
        println!("SIG {}", signed[0x58..0x58 + 20].iter().map(|b| format!("{b:02x}")).collect::<String>());
    }
}
