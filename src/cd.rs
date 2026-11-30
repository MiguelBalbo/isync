//! Audio CD support on macOS. The system mounts audio CDs with `cddafs`, which
//! exposes every track as an AIFF file plus a `.TOC.plist`; we read those
//! directly and identify the disc on MusicBrainz for full metadata + cover.

use crate::media::metadata::{Meta, UNKNOWN_ARTIST};
use crate::media::online;
use base64::Engine;
use sha1::{Digest, Sha1};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioCd {
    pub mount: PathBuf,
    pub name: String,
}

fn fs_type(path: &Path) -> Option<String> {
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    unsafe {
        let mut s: libc::statfs = std::mem::zeroed();
        if libc::statfs(c.as_ptr(), &mut s) != 0 {
            return None;
        }
        Some(CStr::from_ptr(s.f_fstypename.as_ptr()).to_string_lossy().to_string())
    }
}

pub fn find_audio_cds() -> Vec<AudioCd> {
    let Ok(entries) = std::fs::read_dir("/Volumes") else { return vec![] };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| fs_type(p).as_deref() == Some("cddafs"))
        .map(|p| AudioCd { name: p.file_name().unwrap_or_default().to_string_lossy().to_string(), mount: p })
        .collect()
}

/// Track files in disc order.
pub fn track_files(cd: &AudioCd) -> Vec<(u32, PathBuf)> {
    let mut v: Vec<(u32, PathBuf)> = std::fs::read_dir(&cd.mount)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("aiff")))
        .map(|p| {
            let n = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse()
                .unwrap_or(0);
            (n, p)
        })
        .collect();
    v.sort();
    v
}

#[derive(Debug, Default)]
pub struct Toc {
    pub first: u32,
    pub last: u32,
    /// leadout followed by each track offset, in 1/75 s frames incl. the 150 pregap
    pub leadout: u32,
    pub offsets: Vec<u32>,
}

/// All plausible TOCs for the disc, most reliable first.
pub fn read_tocs(cd: &AudioCd) -> Vec<Toc> {
    let Ok(v) = plist::from_file::<_, plist::Value>(cd.mount.join(".TOC.plist")) else {
        log::warn!("CD sem .TOC.plist legível");
        return vec![];
    };
    let Some(dict) = v.as_dictionary() else { return vec![] };
    let mut out = Vec::new();
    // 1) Raw READ TOC format 0x02 data: absolute MSF addresses (what libdiscid uses).
    for (k, val) in dict.iter() {
        if k.contains("TOC Data") {
            if let Some(t) = val.as_data().and_then(parse_raw_toc) {
                out.push(t);
            }
        }
    }
    // 2) The decoded "Sessions" array (block numbers are LBA → +150), and 3) as-is.
    if let Some(t) = sessions_toc(dict, 150) {
        out.push(t);
    }
    if let Some(t) = sessions_toc(dict, 0) {
        out.push(t);
    }
    out.dedup_by(|a, b| a.leadout == b.leadout && a.offsets == b.offsets);
    out
}

fn parse_raw_toc(data: &[u8]) -> Option<Toc> {
    if data.len() < 4 + 11 {
        return None;
    }
    let mut tracks: Vec<(u32, u32, bool)> = Vec::new();
    let mut leadouts: Vec<(u8, u32)> = Vec::new();
    for d in data[4..].chunks_exact(11) {
        let (session, control, point) = (d[0], d[1] & 0x0F, d[3]);
        let frames = (d[8] as u32 * 60 + d[9] as u32) * 75 + d[10] as u32;
        match point {
            1..=99 => tracks.push((point as u32, frames, control & 0x04 != 0)),
            0xA2 => leadouts.push((session, frames)),
            _ => {}
        }
    }
    tracks.sort();
    tracks.dedup_by_key(|t| t.0);
    let audio: Vec<&(u32, u32, bool)> = tracks.iter().filter(|t| !t.2).collect();
    let first = audio.first()?.0;
    let last = audio.last()?.0;
    leadouts.sort();
    // Enhanced CD (audio + data session): audio ends 11400 frames before the data track.
    let leadout = match tracks.iter().find(|t| t.2 && t.0 > last) {
        Some(data_track) => data_track.1.checked_sub(11400)?,
        None => leadouts.first()?.1,
    };
    Some(Toc { first, last, leadout, offsets: audio.iter().map(|t| t.1).collect() })
}

fn sessions_toc(dict: &plist::Dictionary, add: u32) -> Option<Toc> {
    let sessions = dict.get("Sessions")?.as_array()?;
    let s0 = sessions.first()?.as_dictionary()?;
    let n = |d: &plist::Dictionary, k: &str| {
        d.get(k)
            .and_then(|x| x.as_unsigned_integer().or_else(|| x.as_signed_integer().map(|v| v as u64)))
            .map(|x| x as u32)
    };
    let mut toc = Toc { first: n(s0, "First Track").unwrap_or(1), ..Default::default() };
    let mut leadout = n(s0, "Leadout Block")?;
    for t in s0.get("Track Array")?.as_array()? {
        let Some(d) = t.as_dictionary() else { continue };
        if d.get("Data").and_then(|x| x.as_boolean()) == Some(true) {
            continue;
        }
        if n(d, "Point").is_some_and(|p| p == 0 || p > 99) {
            continue;
        }
        toc.offsets.push(n(d, "Start Block")? + add);
    }
    if let Some(s1) = sessions.get(1).and_then(|s| s.as_dictionary()) {
        if let Some(first) = s1
            .get("Track Array")
            .and_then(|a| a.as_array())
            .and_then(|a| a.first())
            .and_then(|t| t.as_dictionary())
            .and_then(|d| n(d, "Start Block"))
        {
            leadout = first.saturating_sub(11400);
        }
    }
    if toc.offsets.is_empty() {
        return None;
    }
    toc.leadout = leadout + add;
    toc.last = toc.first + toc.offsets.len() as u32 - 1;
    Some(toc)
}

pub fn disc_id(toc: &Toc) -> String {
    let mut s = format!("{:02X}{:02X}{:08X}", toc.first, toc.last, toc.leadout);
    for i in 0..99 {
        s.push_str(&format!("{:08X}", toc.offsets.get(i).copied().unwrap_or(0)));
    }
    let digest = Sha1::digest(s.as_bytes());
    base64::engine::general_purpose::STANDARD
        .encode(digest)
        .replace('+', ".")
        .replace('/', "_")
        .replace('=', "-")
}

/// Metadata for every track (index 0 = track 1). Always returns something.
pub fn lookup(cd: &AudioCd, track_count: usize, online_enabled: bool) -> Vec<Meta> {
    let mut base = Meta {
        album: if cd.name.is_empty() || cd.name == "Audio CD" { "CD de áudio".into() } else { cd.name.clone() },
        artist: UNKNOWN_ARTIST.into(),
        track_total: track_count as u32,
        disc_number: 1,
        disc_total: 1,
        ..Default::default()
    };
    let mut titles: Vec<(String, String)> = Vec::new();
    if online_enabled {
        match identify(cd, track_count) {
            Some((meta, t)) => {
                base = meta;
                titles = t;
            }
            None => log::warn!("CD não encontrado no MusicBrainz"),
        }
    }
    if base.cover.is_none() {
        base.cover = Some(online::placeholder_cover(&base.album, &base.artist));
    }
    (0..track_count)
        .map(|i| {
            let mut m = base.clone();
            m.track_number = i as u32 + 1;
            m.track_total = m.track_total.max(track_count as u32);
            match titles.get(i) {
                Some((title, artist)) => {
                    m.title = title.clone();
                    if !artist.is_empty() {
                        m.artist = artist.clone();
                    }
                }
                None => m.title = format!("Faixa {}", i + 1),
            }
            m
        })
        .collect()
}

/// Try every TOC candidate: exact disc ID first, then MusicBrainz's fuzzy TOC search.
pub fn identify(cd: &AudioCd, track_count: usize) -> Option<(Meta, Vec<(String, String)>)> {
    let tocs = read_tocs(cd);
    for toc in &tocs {
        log::info!("CD disc id {} ({} faixas)", disc_id(toc), toc.offsets.len());
        if let Some(r) = musicbrainz(toc, &disc_id(toc), false, track_count) {
            return Some(r);
        }
    }
    tocs.first().and_then(|toc| musicbrainz(toc, "-", true, track_count))
}

fn musicbrainz(toc: &Toc, id: &str, fuzzy: bool, track_count: usize) -> Option<(Meta, Vec<(String, String)>)> {
    let toc_param = std::iter::once(toc.first)
        .chain(std::iter::once(toc.last))
        .chain(std::iter::once(toc.leadout))
        .chain(toc.offsets.iter().copied())
        .map(|x| x.to_string())
        .collect::<Vec<_>>()
        .join("+");
    let extra = if fuzzy { format!("toc={toc_param}&") } else { String::new() };
    let url = format!("https://musicbrainz.org/ws/2/discid/{id}?{extra}inc=recordings+artist-credits+genres&fmt=json");
    let v = online::get_json(&url)?;
    let releases = v["releases"].as_array()?;
    // Prefer a release that has a medium with exactly our number of tracks.
    let fits = |r: &&serde_json::Value| {
        r["media"].as_array().is_some_and(|m| m.iter().any(|m| m["track-count"].as_u64() == Some(track_count as u64)))
    };
    let release = releases.iter().find(fits).or_else(|| releases.first())?;
    let media = release["media"].as_array()?;
    let medium = media
        .iter()
        .find(|m| m["discs"].as_array().is_some_and(|d| d.iter().any(|d| d["id"].as_str() == Some(id))))
        .or_else(|| media.iter().find(|m| m["track-count"].as_u64() == Some(track_count as u64)))
        .or_else(|| media.first())?;
    let album_artist = online::artist_credit(&release["artist-credit"]);
    let genre = release["genres"]
        .as_array()
        .and_then(|g| g.iter().max_by_key(|x| x["count"].as_u64().unwrap_or(0)))
        .and_then(|g| g["name"].as_str())
        .map(capitalize)
        .unwrap_or_default();
    let meta = Meta {
        album: release["title"].as_str().unwrap_or("").to_string(),
        artist: album_artist.clone(),
        album_artist: album_artist.clone(),
        genre,
        year: release["date"].as_str().and_then(|d| d.get(0..4)).and_then(|y| y.parse().ok()).unwrap_or(0),
        track_total: medium["track-count"].as_u64().unwrap_or(0) as u32,
        disc_number: medium["position"].as_u64().unwrap_or(1) as u32,
        disc_total: media.len() as u32,
        compilation: album_artist.eq_ignore_ascii_case("various artists"),
        cover: release["id"].as_str().and_then(online::cover_for_release),
        ..Default::default()
    };
    let tracks = medium["tracks"]
        .as_array()?
        .iter()
        .map(|t| {
            let artist = online::artist_credit(&t["artist-credit"]);
            (t["title"].as_str().unwrap_or("").to_string(), artist)
        })
        .collect();
    Some((meta, tracks))
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

pub fn eject(cd: &AudioCd) -> bool {
    let ok = std::process::Command::new("/usr/sbin/diskutil")
        .arg("eject")
        .arg(&cd.mount)
        .status()
        .is_ok_and(|s| s.success());
    ok || std::process::Command::new("/usr/bin/drutil").arg("eject").status().is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_toc_format2() {
        // 2 audio tracks: track 1 at 00:02:00 (150), track 2 at 03:00:00, leadout 05:00:00.
        let mut d = vec![0, 0, 1, 1];
        let desc = |point: u8, m: u8, s: u8, f: u8| vec![1, 0x10, 0, point, 0, 0, 0, 0, m, s, f];
        d.extend(desc(0xA0, 1, 0, 0));
        d.extend(desc(0xA1, 2, 0, 0));
        d.extend(desc(0xA2, 5, 0, 0));
        d.extend(desc(1, 0, 2, 0));
        d.extend(desc(2, 3, 0, 0));
        let t = parse_raw_toc(&d).unwrap();
        assert_eq!((t.first, t.last), (1, 2));
        assert_eq!(t.offsets, vec![150, 13500]);
        assert_eq!(t.leadout, 22500);
    }
    #[test]
    fn discid_matches_musicbrainz_example() {
        // Example from the MusicBrainz Disc ID documentation.
        let toc = Toc {
            first: 1,
            last: 6,
            leadout: 95462,
            offsets: vec![150, 15363, 32314, 46592, 63414, 80489],
        };
        assert_eq!(disc_id(&toc), "49HHV7Eb8UKF3aQiNmu1GR8vKTY-");
    }

    /// Network test: `cargo test musicbrainz_online -- --ignored`
    #[test]
    #[ignore]
    fn musicbrainz_online() {
        let toc = Toc { first: 1, last: 6, leadout: 95462, offsets: vec![150, 15363, 32314, 46592, 63414, 80489] };
        let (m, tracks) = musicbrainz(&toc, &disc_id(&toc), false, 6).expect("exact lookup");
        assert!(!m.album.is_empty() && tracks.len() == 6 && !tracks[0].0.is_empty());
        let mut shifted = toc;
        shifted.offsets[0] += 1; // fuzzy TOC search must still find it
        let (m2, _) = musicbrainz(&shifted, "-", true, 6).expect("fuzzy lookup");
        println!("{} / {} / {:?}", m.album, m2.album, tracks[0]);
    }
}
