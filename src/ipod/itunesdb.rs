//! iTunesDB editing: load an existing database (or create a new one), append
//! tracks, keep the master playlists, album list and browse indexes coherent,
//! then serialize and sign it.

use super::chunk::{Body, Chunk};
use super::device::{Checksum, Model};
use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::path::Path;

const MHBD_HEADER: usize = 0xF4;
const MHSD_HEADER: usize = 0x60;
const LIST_HEADER: usize = 0x5C;
const MHYP_HEADER: usize = 0xB8;
const MHIP_HEADER: usize = 0x4C;
const MHIA_HEADER: usize = 0x58;
const MHII_HEADER: usize = 0x50;
const MEDIA_PODCAST: u32 = 0x04;

pub mod mhod {
    pub const TITLE: u32 = 1;
    pub const LOCATION: u32 = 2;
    pub const ALBUM: u32 = 3;
    pub const ARTIST: u32 = 4;
    pub const GENRE: u32 = 5;
    pub const FILETYPE: u32 = 6;
    pub const COMPOSER: u32 = 12;
    pub const ALBUM_ARTIST: u32 = 22;
    pub const SORT_ARTIST: u32 = 23;
    pub const SORT_TITLE: u32 = 27;
    pub const SORT_ALBUM: u32 = 28;
    pub const SORT_ALBUM_ARTIST: u32 = 29;
    pub const SORT_COMPOSER: u32 = 30;
    pub const INDEX: u32 = 52;
    pub const JUMP: u32 = 53;
    pub const POSITION: u32 = 100;
    pub const ALBUM_ITEM_ALBUM: u32 = 200;
    pub const ALBUM_ITEM_ARTIST: u32 = 201;
    pub const ALBUM_ITEM_SORT_ARTIST: u32 = 202;
    pub const ARTIST_ITEM_NAME: u32 = 300;
}

/// Everything needed to describe a new track on the device.
#[derive(Clone, Debug, Default)]
pub struct NewTrack {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub genre: String,
    pub composer: String,
    pub year: u32,
    pub track_number: u32,
    pub track_total: u32,
    pub disc_number: u32,
    pub disc_total: u32,
    pub compilation: bool,
    pub duration_ms: u32,
    pub bitrate_kbps: u32,
    pub sample_rate: u32,
    pub size: u32,
    pub vbr: bool,
    /// Podcast episode: shows under Podcasts, remembers position, skipped by shuffle.
    pub podcast: bool,
    /// Release date (Mac epoch, local time); used to order podcast episodes.
    pub release_date: u32,
    /// lower-case extension: mp3, m4a, wav, aif
    pub ext: String,
    /// ":iPod_Control:Music:F01:ABCD.m4a"
    pub location: String,
}

#[derive(Clone, Debug, Default)]
pub struct TrackInfo {
    pub id: u32,
    pub dbid: u64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub genre: String,
    pub composer: String,
    pub sort_title: String,
    pub sort_artist: String,
    pub sort_album: String,
    pub sort_album_artist: String,
    pub sort_composer: String,
    pub track_number: u32,
    pub disc_number: u32,
    pub duration_ms: u32,
    pub location: String,
    pub podcast: bool,
    pub release_date: u32,
}

pub struct ItunesDb {
    pub root: Chunk,
    mhit_header_len: usize,
}

// ---------------------------------------------------------------- helpers

pub fn mac_time_now() -> u32 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let offset = local_utc_offset();
    (now + offset + 2_082_844_800) as u32
}

pub fn local_utc_offset() -> i64 {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm.tm_gmtoff
    }
}

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
}

pub fn string_mhod(kind: u32, value: &str) -> Chunk {
    let mut c = Chunk::new(b"mhod", 0x18);
    c.set_u32(0x0C, kind);
    let s = utf16(value);
    let mut body = Vec::with_capacity(16 + s.len());
    body.extend_from_slice(&1u32.to_le_bytes()); // encoding: UTF-16
    body.extend_from_slice(&(s.len() as u32).to_le_bytes());
    body.extend_from_slice(&1u32.to_le_bytes()); // bypass pair composition
    body.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&s);
    c.body = Body::Raw(body);
    c
}

fn mhod_type(c: &Chunk) -> u32 {
    c.u32(0x0C)
}

/// Decode a string mhod body (UTF-16LE or UTF-8).
fn read_string_mhod(c: &Chunk) -> Option<String> {
    let body = c.raw_body();
    if body.len() < 16 {
        return None;
    }
    let enc = u32::from_le_bytes(body[0..4].try_into().ok()?);
    let len = u32::from_le_bytes(body[4..8].try_into().ok()?) as usize;
    let bytes = body.get(16..16 + len)?;
    Some(if enc == 2 {
        String::from_utf8_lossy(bytes).to_string()
    } else {
        let u: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        String::from_utf16_lossy(&u)
    })
}

/// Opaque playlist settings (MHOD 102) iTunes writes on the Podcasts playlist.
fn settings_mhod() -> Chunk {
    let mut c = Chunk::new(b"mhod", 0x18);
    c.set_u32(0x0C, 102);
    let mut body = vec![0u8; 332];
    for (off, v) in [(0usize, 1u32), (8, 1), (76, 4), (140, 120)] {
        body[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    c.body = Body::Raw(body);
    c
}

fn position_mhod(position: u32) -> Chunk {
    let mut c = Chunk::new(b"mhod", 0x18);
    c.set_u32(0x0C, mhod::POSITION);
    let mut body = vec![0u8; 20];
    body[0..4].copy_from_slice(&position.to_le_bytes());
    c.body = Body::Raw(body);
    c
}

fn filetype_code(ext: &str) -> u32 {
    match ext {
        "mp3" => 0x4D50_3320,
        "m4a" => 0x4D34_4120,
        "m4b" => 0x4D34_4220,
        "wav" => 0x5741_5620,
        "aif" | "aiff" => 0x4149_4646,
        _ => 0x4D34_4120,
    }
}

fn filetype_name(ext: &str, alac: bool) -> &'static str {
    match ext {
        "mp3" => "MPEG audio file",
        "wav" => "WAV audio file",
        "aif" | "aiff" => "AIFF audio file",
        _ if alac => "Apple Lossless audio file",
        _ => "AAC audio file",
    }
}

fn header_len_for_version(version: u32) -> usize {
    match version {
        v if v <= 0x12 => 0x9C,
        v if v <= 0x19 => 0x148,
        v if v <= 0x2D => 0x1F8,
        _ => 0x270,
    }
}

// ---------------------------------------------------------------- database

impl ItunesDb {
    pub fn load(path: &Path) -> Result<ItunesDb> {
        let data = std::fs::read(path).with_context(|| format!("lendo {}", path.display()))?;
        if data.len() < 4 || &data[0..4] != b"mhbd" {
            bail!("iTunesDB inválido (cabeçalho mhbd ausente)");
        }
        let root = Chunk::parse(&data).context("iTunesDB corrompido")?;
        let mut db = ItunesDb { root, mhit_header_len: 0 };
        let version = db.root.u32(0x10);
        db.mhit_header_len = db
            .tracks_list()
            .and_then(|l| l.children().first().map(|t| t.header.len()))
            .unwrap_or_else(|| header_len_for_version(version));
        db.ensure_structure("iPod");
        Ok(db)
    }

    pub fn new(model: &Model, ipod_name: &str) -> ItunesDb {
        let mut root = Chunk::new(b"mhbd", MHBD_HEADER);
        root.set_u32(0x0C, 1);
        root.set_u32(0x10, model.db_version);
        root.set_u64(0x18, rand::random());
        root.set_u8(0x20, 2);
        root.header[0x46..0x48].copy_from_slice(b"en");
        root.set_u64(0x48, rand::random());
        root.set_u32(0x50, 1);
        root.set_u32(0x54, 15);
        root.set_i32(0x6C, local_utc_offset() as i32);
        let mut db = ItunesDb { root, mhit_header_len: header_len_for_version(model.db_version) };
        db.ensure_structure(ipod_name);
        db
    }

    /// Make sure the datasets we write to exist (tracks, playlists, podcasts, albums).
    fn ensure_structure(&mut self, ipod_name: &str) {
        // Album lists (dataset 4) only exist from database version 0x19 on.
        let albums = self.root.u32(0x10) >= 0x19;
        for (kind, list_tag) in [(4u32, b"mhla"), (1, b"mhlt"), (3, b"mhlp"), (2, b"mhlp")] {
            if kind == 4 && !albums {
                continue;
            }
            if self.dataset_index(kind).is_none() {
                let mut sd = Chunk::new(b"mhsd", MHSD_HEADER);
                sd.set_u32(0x0C, kind);
                sd.children_mut().push(Chunk::new(list_tag, LIST_HEADER));
                let children = self.root.children_mut();
                // keep the track list before the playlist lists
                let pos = if kind == 4 { 0 } else { children.len() };
                children.insert(pos, sd);
            }
        }
        for kind in [2u32, 3] {
            let list = self.dataset_list_mut(kind).unwrap();
            let has_master = list.children().iter().any(|p| p.u8(0x14) == 1);
            if !has_master {
                let mut pl = Chunk::new(b"mhyp", MHYP_HEADER);
                pl.set_u8(0x14, 1);
                pl.set_u32(0x18, mac_time_now());
                pl.set_u64(0x1C, rand::random());
                pl.set_u16(0x28, 1);
                pl.children_mut().push(string_mhod(mhod::TITLE, ipod_name));
                list.children_mut().insert(0, pl);
            }
        }
    }

    fn dataset_index(&self, kind: u32) -> Option<usize> {
        self.root
            .children()
            .iter()
            .position(|sd| &sd.tag == b"mhsd" && sd.u32(0x0C) == kind && !sd.children().is_empty())
    }

    fn dataset_list_mut(&mut self, kind: u32) -> Option<&mut Chunk> {
        let i = self.dataset_index(kind)?;
        self.root.children_mut()[i].children_mut().first_mut()
    }

    fn dataset_list(&self, kind: u32) -> Option<&Chunk> {
        let i = self.dataset_index(kind)?;
        self.root.children()[i].children().first()
    }

    fn tracks_list(&self) -> Option<&Chunk> {
        self.dataset_list(1)
    }

    pub fn tracks(&self) -> Vec<TrackInfo> {
        let Some(list) = self.tracks_list() else { return vec![] };
        list.children().iter().filter(|c| &c.tag == b"mhit").map(track_info).collect()
    }

    /// Append a track; returns its database id (used to link artwork).
    pub fn add_track(&mut self, t: &NewTrack) -> u64 {
        let existing = self.tracks();
        let track_id = existing.iter().map(|t| t.id).max().unwrap_or(0).max(1000) + 1;
        let mut dbid: u64 = rand::random();
        while dbid == 0 || existing.iter().any(|e| e.dbid == dbid) {
            dbid = rand::random();
        }
        let now = mac_time_now();
        let album_id = self.album_id_for(t);
        let artist_id = self.artist_id_for(&t.artist);

        let mut it = Chunk::new(b"mhit", self.mhit_header_len);
        let hl = it.header.len();
        it.set_u32(0x10, track_id);
        it.set_u32(0x14, 1);
        it.set_u32(0x18, filetype_code(&t.ext));
        it.set_u8(0x1C, t.vbr as u8);
        it.set_u8(0x1D, (t.ext == "mp3") as u8);
        it.set_u8(0x1E, t.compilation as u8);
        it.set_u32(0x20, now);
        it.set_u32(0x24, t.size);
        it.set_u32(0x28, t.duration_ms);
        it.set_u32(0x2C, t.track_number);
        it.set_u32(0x30, t.track_total);
        it.set_u32(0x34, t.year);
        it.set_u32(0x38, t.bitrate_kbps);
        it.set_u32(0x3C, t.sample_rate.min(0xFFFF) << 16);
        it.set_u32(0x5C, t.disc_number);
        it.set_u32(0x60, t.disc_total);
        it.set_u32(0x68, now);
        it.set_u64(0x70, dbid);
        let av = match t.ext.as_str() {
            "wav" | "aif" | "aiff" => 0,
            "m4b" => 1,
            _ => 0xFFFF,
        };
        it.set_u16(0x7E, av);
        if hl > 0x9C {
            it.set_f32(0x88, t.sample_rate as f32);
            it.set_u8(0xA4, 2); // no artwork (yet)
            it.set_u64(0xA8, dbid);
            it.set_u8(0xB2, 2);
            let samples = t.duration_ms as u64 * t.sample_rate as u64 / 1000;
            it.set_u64(0xBC, samples);
            it.set_u32(0xD0, 1); // media type: audio
            it.set_u32(0x8C, t.release_date);
            if t.podcast {
                it.set_u32(0xD0, MEDIA_PODCAST);
                it.set_u8(0xA5, 1); // skip when shuffling
                it.set_u8(0xA6, 1); // remember playback position
                it.set_u8(0xA7, 1); // podcast
            }
        }
        if hl >= 0x1F8 {
            it.set_u32(0x120, album_id);
            it.set_u32(0x168, 1);
            it.set_u8(0x197, 1);
            it.set_u32(0x1E0, artist_id);
            it.set_u32(0x1EC, 1);
        }
        if hl >= 0x270 {
            it.set_u32(0x20C, 2);
        }
        let alac = t.ext == "m4a" && t.bitrate_kbps > 400;
        let mut mhods = vec![
            string_mhod(mhod::TITLE, &t.title),
            string_mhod(mhod::LOCATION, &t.location),
            string_mhod(mhod::ALBUM, &t.album),
            string_mhod(mhod::ARTIST, &t.artist),
            string_mhod(mhod::FILETYPE, filetype_name(&t.ext, alac)),
        ];
        if !t.genre.is_empty() {
            mhods.push(string_mhod(mhod::GENRE, &t.genre));
        }
        if !t.composer.is_empty() {
            mhods.push(string_mhod(mhod::COMPOSER, &t.composer));
        }
        if !t.album_artist.is_empty() {
            mhods.push(string_mhod(mhod::ALBUM_ARTIST, &t.album_artist));
        }
        it.set_u32(0x0C, mhods.len() as u32);
        *it.children_mut() = mhods;
        self.dataset_list_mut(1).unwrap().children_mut().push(it);

        for kind in [2u32, 3] {
            if let Some(list) = self.dataset_list_mut(kind) {
                if let Some(master) = list.children_mut().iter_mut().find(|p| p.u8(0x14) == 1) {
                    let count = master.children().iter().filter(|c| &c.tag == b"mhip").count() as u32;
                    let mut ip = Chunk::new(b"mhip", MHIP_HEADER);
                    ip.set_u32(0x0C, 1);
                    ip.set_u32(0x14, track_id + 0x10000);
                    ip.set_u32(0x18, track_id);
                    ip.set_u32(0x1C, now);
                    ip.children_mut().push(position_mhod(count));
                    master.children_mut().push(ip);
                }
            }
        }
        dbid
    }

    /// Remove tracks (by database id) from the track list, every playlist and
    /// the album/artist lists. Returns the removed tracks and their former
    /// positions in the track list (needed to fix the "Play Counts" file).
    pub fn delete_tracks(&mut self, dbids: &std::collections::HashSet<u64>) -> (Vec<TrackInfo>, Vec<usize>) {
        let mut removed = Vec::new();
        let mut positions = Vec::new();
        let mut ids = std::collections::HashSet::new();
        if let Some(list) = self.dataset_list_mut(1) {
            let old = std::mem::take(list.children_mut());
            for (i, it) in old.into_iter().enumerate() {
                if &it.tag == b"mhit" && dbids.contains(&it.u64(0x70)) {
                    ids.insert(it.u32(0x10));
                    positions.push(i);
                    removed.push(track_info(&it));
                } else {
                    list.children_mut().push(it);
                }
            }
        }
        if ids.is_empty() {
            return (removed, positions);
        }
        for kind in [2u32, 3, 5] {
            let Some(list) = self.dataset_list_mut(kind) else { continue };
            for pl in list.children_mut().iter_mut() {
                if !matches!(pl.body, Body::Children(_)) {
                    continue;
                }
                pl.children_mut().retain(|c| !(&c.tag == b"mhip" && ids.contains(&c.u32(0x18))));
                let mut pos = 0u32;
                for c in pl.children_mut().iter_mut().filter(|c| &c.tag == b"mhip") {
                    if !matches!(c.body, Body::Children(_)) {
                        pos += 1;
                        continue;
                    }
                    for m in c.children_mut().iter_mut() {
                        if mhod_type(m) == mhod::POSITION {
                            if let Body::Raw(b) = &mut m.body {
                                if b.len() >= 4 {
                                    b[0..4].copy_from_slice(&pos.to_le_bytes());
                                }
                            }
                        }
                    }
                    pos += 1;
                }
            }
        }
        // Drop album/artist items no remaining track points to.
        let (albums, artists): (std::collections::HashSet<u32>, std::collections::HashSet<u32>) = self
            .tracks_list()
            .map(|l| l.children().iter().map(|t| (t.u32(0x120), t.u32(0x1E0))).unzip())
            .unwrap_or_default();
        if let Some(list) = self.dataset_list_mut(4) {
            list.children_mut().retain(|a| albums.contains(&a.u32(0x10)));
        }
        if let Some(list) = self.dataset_list_mut(8) {
            list.children_mut().retain(|a| artists.contains(&a.u32(0x10)));
        }
        (removed, positions)
    }

    pub fn set_artwork(&mut self, dbid: u64, image_id: u32, source_size: u32) {
        let Some(list) = self.dataset_list_mut(1) else { return };
        for it in list.children_mut().iter_mut() {
            if it.u64(0x70) == dbid {
                it.set_u16(0x7C, 1);
                it.set_u32(0x80, source_size);
                it.set_u8(0xA4, 1);
                it.set_u32(0x160, image_id);
            }
        }
    }

    fn album_id_for(&mut self, t: &NewTrack) -> u32 {
        let artist = if t.album_artist.is_empty() { &t.artist } else { &t.album_artist };
        let Some(list) = self.dataset_list_mut(4) else { return 0 };
        let mut max = 0;
        for a in list.children() {
            max = max.max(a.u32(0x10));
            let (mut name, mut art) = (None, None);
            for m in a.children() {
                match mhod_type(m) {
                    mhod::ALBUM_ITEM_ALBUM => name = read_string_mhod(m),
                    mhod::ALBUM_ITEM_ARTIST => art = read_string_mhod(m),
                    _ => {}
                }
            }
            if name.as_deref() == Some(t.album.as_str()) && art.as_deref() == Some(artist.as_str()) {
                return a.u32(0x10);
            }
        }
        let id = max.max(100) + 1;
        let mut a = Chunk::new(b"mhia", MHIA_HEADER);
        a.set_u32(0x10, id);
        a.set_u64(0x14, rand::random());
        a.set_u16(0x1C, 2);
        a.set_u16(0x1E, t.compilation as u16);
        let kids = vec![
            string_mhod(mhod::ALBUM_ITEM_ALBUM, &t.album),
            string_mhod(mhod::ALBUM_ITEM_ARTIST, artist),
            string_mhod(mhod::ALBUM_ITEM_SORT_ARTIST, artist),
        ];
        a.set_u32(0x0C, kids.len() as u32);
        *a.children_mut() = kids;
        list.children_mut().push(a);
        id
    }

    /// The artist list (dataset 8) only exists on newer databases; keep it in sync if present.
    fn artist_id_for(&mut self, artist: &str) -> u32 {
        let Some(list) = self.dataset_list_mut(8) else { return 0 };
        let mut max = 0;
        for a in list.children() {
            max = max.max(a.u32(0x10));
            if a.children().iter().any(|m| mhod_type(m) == mhod::ARTIST_ITEM_NAME && read_string_mhod(m).as_deref() == Some(artist)) {
                return a.u32(0x10);
            }
        }
        let id = max.max(100) + 1;
        let mut a = Chunk::new(b"mhii", MHII_HEADER);
        a.set_u32(0x0C, 1);
        a.set_u32(0x10, id);
        a.set_u64(0x14, rand::random());
        a.set_u32(0x1C, 2);
        a.children_mut().push(string_mhod(mhod::ARTIST_ITEM_NAME, artist));
        list.children_mut().push(a);
        id
    }

    /// Regenerate the special "Podcasts" playlist: grouped by show in dataset 3
    /// (what the Podcasts menu reads) and flat in dataset 2, like iTunes does.
    fn rebuild_podcasts(&mut self) {
        let is_podcasts = |p: &Chunk| {
            &p.tag == b"mhyp" && p.u8(0x14) & 1 == 0 && p.u16(0x2A) & 1 != 0 && p.u16(0x2A) & 0x100 == 0
        };
        let mut template: Option<Chunk> = None;
        for kind in [3u32, 2] {
            if let Some(list) = self.dataset_list_mut(kind) {
                if template.is_none() {
                    template = list.children().iter().find(|p| is_podcasts(p)).cloned();
                }
                list.children_mut().retain(|p| !is_podcasts(p));
            }
        }
        let mut episodes: Vec<TrackInfo> = self.tracks().into_iter().filter(|t| t.podcast).collect();
        if episodes.is_empty() {
            return;
        }
        let show = |t: &TrackInfo| if t.album.is_empty() { t.artist.clone() } else { t.album.clone() };
        episodes.sort_by(|a, b| (fold(&show(a)), a.release_date, a.id).cmp(&(fold(&show(b)), b.release_date, b.id)));

        let mut cursor = 1u32;
        for kind in [2u32, 3, 5] {
            if let Some(list) = self.dataset_list(kind) {
                for p in list.children() {
                    for ip in p.children().iter().filter(|c| &c.tag == b"mhip") {
                        cursor = cursor.max(ip.u32(0x14).saturating_add(1));
                    }
                }
            }
        }
        let now = mac_time_now();
        let playlist_id: u64 = template.as_ref().map(|t| t.u64(0x1C)).unwrap_or_else(rand::random);
        let header = |template: &Option<Chunk>| {
            let mut pl = Chunk::new(b"mhyp", MHYP_HEADER);
            if let Some(t) = template {
                pl.header = t.header.clone();
            } else {
                pl.set_u64(0x1C, playlist_id);
                pl.set_u16(0x28, 1);
                pl.set_u32(0x2C, 3); // sort by title
                pl.set_u16(0x52, 11);
            }
            pl.set_u8(0x14, 0);
            pl.set_u16(0x2A, pl.u16(0x2A) | 1);
            pl.set_u32(0x18, if pl.u32(0x18) == 0 { now } else { pl.u32(0x18) });
            pl.set_u32(0x58, now);
            pl.body = Body::Children(vec![string_mhod(mhod::TITLE, "Podcasts"), settings_mhod()]);
            pl
        };
        let mut grouped = header(&template);
        let mut flat = header(&template);
        let mut current_show: Option<String> = None;
        let mut group_id = 0;
        for t in &episodes {
            let name = show(t);
            if current_show.as_deref() != Some(name.as_str()) {
                group_id = cursor;
                cursor += 1;
                let mut g = Chunk::new(b"mhip", MHIP_HEADER);
                g.set_u32(0x0C, 1);
                g.set_u8(0x11, 1);
                g.set_u32(0x14, group_id);
                g.set_u32(0x1C, now);
                g.children_mut().push(string_mhod(mhod::TITLE, &name));
                grouped.children_mut().push(g);
                current_show = Some(name);
            }
            let item = cursor;
            cursor += 1;
            for (pl, group_ref) in [(&mut grouped, group_id), (&mut flat, 0)] {
                let mut ip = Chunk::new(b"mhip", MHIP_HEADER);
                ip.set_u32(0x0C, 1);
                ip.set_u32(0x14, item);
                ip.set_u32(0x18, t.id);
                ip.set_u32(0x1C, now);
                ip.set_u32(0x20, group_ref);
                ip.children_mut().push(position_mhod(item));
                pl.children_mut().push(ip);
            }
        }
        if let Some(list) = self.dataset_list_mut(3) {
            list.children_mut().push(grouped);
        }
        if let Some(list) = self.dataset_list_mut(2) {
            list.children_mut().push(flat);
        }
    }

    /// Recompute counts and the library browse indexes of both master playlists.
    fn finalize(&mut self) {
        self.rebuild_podcasts();
        let infos: HashMap<u32, TrackInfo> = self.tracks().into_iter().map(|t| (t.id, t)).collect();
        for kind in [2u32, 3, 5] {
            let Some(list) = self.dataset_list_mut(kind) else { continue };
            for pl in list.children_mut().iter_mut() {
                if !matches!(pl.body, Body::Children(_)) {
                    continue;
                }
                if pl.u8(0x14) == 1 && kind != 5 {
                    rebuild_master_indexes(pl, &infos);
                }
                let mhods = pl.children().iter().filter(|c| &c.tag == b"mhod").count() as u32;
                let mhips = pl.children().iter().filter(|c| &c.tag == b"mhip").count() as u32;
                pl.set_u32(0x0C, mhods);
                pl.set_u32(0x10, mhips);
            }
        }
        if let Some(list) = self.dataset_list_mut(1) {
            for it in list.children_mut().iter_mut() {
                let n = it.children().len() as u32;
                it.set_u32(0x0C, n);
            }
        }
        let n = self.root.children().len() as u32;
        self.root.set_u32(0x14, n);
    }

    pub fn to_bytes(&mut self, checksum: Checksum, guid: Option<[u8; 8]>) -> Result<Vec<u8>> {
        self.finalize();
        let mut bytes = self.root.serialize();
        match checksum {
            Checksum::None => {}
            Checksum::Hash58 => {
                let guid = guid.context(
                    "não foi possível obter o FireWire GUID do iPod (necessário para assinar o banco)",
                )?;
                super::hash58::sign(&mut bytes, &guid);
            }
            Checksum::Unsupported => bail!("este modelo de iPod ainda não é suportado"),
        }
        Ok(bytes)
    }
}

fn track_info(it: &Chunk) -> TrackInfo {
    let mut t = TrackInfo {
        id: it.u32(0x10),
        dbid: it.u64(0x70),
        track_number: it.u32(0x2C),
        disc_number: it.u32(0x5C),
        duration_ms: it.u32(0x28),
        podcast: it.header.len() > 0xD4 && it.u32(0xD0) & MEDIA_PODCAST != 0,
        release_date: it.u32(0x8C),
        ..Default::default()
    };
    for m in it.children() {
        let Some(s) = (match mhod_type(m) {
            1..=30 => read_string_mhod(m),
            _ => None,
        }) else {
            continue;
        };
        match mhod_type(m) {
            mhod::TITLE => t.title = s,
            mhod::LOCATION => t.location = s,
            mhod::ALBUM => t.album = s,
            mhod::ARTIST => t.artist = s,
            mhod::GENRE => t.genre = s,
            mhod::COMPOSER => t.composer = s,
            mhod::ALBUM_ARTIST => t.album_artist = s,
            mhod::SORT_TITLE => t.sort_title = s,
            mhod::SORT_ARTIST => t.sort_artist = s,
            mhod::SORT_ALBUM => t.sort_album = s,
            mhod::SORT_ALBUM_ARTIST => t.sort_album_artist = s,
            mhod::SORT_COMPOSER => t.sort_composer = s,
            _ => {}
        }
    }
    t
}

// ---------------------------------------------------------------- browse indexes

pub fn fold(s: &str) -> String {
    let lower = s.trim().to_lowercase();
    let mut v = lower.as_str();
    for article in ["the ", "an ", "a "] {
        if let Some(rest) = v.strip_prefix(article) {
            v = rest;
            break;
        }
    }
    v.chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

fn pick<'a>(sort: &'a str, value: &'a str) -> &'a str {
    if sort.is_empty() { value } else { sort }
}

fn index_key(t: &TrackInfo, kind: u32) -> Vec<String> {
    let title = fold(pick(&t.sort_title, &t.title));
    let album = fold(pick(&t.sort_album, &t.album));
    let artist = fold(pick(&t.sort_artist, &t.artist));
    let album_artist = fold(if !t.sort_album_artist.is_empty() {
        &t.sort_album_artist
    } else if !t.album_artist.is_empty() {
        &t.album_artist
    } else {
        pick(&t.sort_artist, &t.artist)
    });
    let num = vec![format!("{:010}", t.disc_number), format!("{:010}", t.track_number)];
    let mut k = match kind {
        3 => vec![title.clone()],
        4 => vec![album, album_artist],
        5 => vec![artist, album],
        7 => vec![fold(&t.genre), artist, album],
        0x12 => vec![fold(pick(&t.sort_composer, &t.composer)), album],
        _ => vec![],
    };
    if kind != 3 {
        k.extend(num);
        k.push(title);
    }
    k
}

fn jump_letter(s: &str) -> u16 {
    for c in s.chars() {
        if c.is_ascii_digit() {
            return b'0' as u16;
        }
        if c.is_alphanumeric() {
            let up = c.to_uppercase().next().unwrap_or(c) as u32;
            if up <= 0xFFFF {
                return up as u16;
            }
        }
    }
    if s.is_empty() { 0 } else { b'0' as u16 }
}

fn rebuild_master_indexes(master: &mut Chunk, infos: &HashMap<u32, TrackInfo>) {
    let order: Vec<u32> = master
        .children()
        .iter()
        .filter(|c| &c.tag == b"mhip")
        .map(|c| c.u32(0x18))
        .collect();
    let empty = TrackInfo::default();
    let tracks: Vec<&TrackInfo> = order.iter().map(|id| infos.get(id).unwrap_or(&empty)).collect();
    let mut kids: Vec<Chunk> = master
        .children()
        .iter()
        .filter(|c| !(&c.tag == b"mhod" && matches!(mhod_type(c), mhod::INDEX | mhod::JUMP)))
        .cloned()
        .collect();
    let mut new = Vec::new();
    if !tracks.is_empty() {
        for kind in [3u32, 5, 4, 7, 0x12] {
            let keys: Vec<Vec<String>> = tracks.iter().map(|t| index_key(t, kind)).collect();
            let mut idx: Vec<u32> = (0..tracks.len() as u32).collect();
            idx.sort_by(|a, b| keys[*a as usize].cmp(&keys[*b as usize]));

            let mut c = Chunk::new(b"mhod", 0x18);
            c.set_u32(0x0C, mhod::INDEX);
            let mut body = Vec::with_capacity(48 + idx.len() * 4);
            body.extend_from_slice(&kind.to_le_bytes());
            body.extend_from_slice(&(idx.len() as u32).to_le_bytes());
            body.extend_from_slice(&[0u8; 40]);
            for i in &idx {
                body.extend_from_slice(&i.to_le_bytes());
            }
            c.body = Body::Raw(body);
            new.push(c);

            let mut jumps: Vec<(u16, u32, u32)> = Vec::new();
            for (pos, i) in idx.iter().enumerate() {
                let letter = jump_letter(keys[*i as usize].first().map(String::as_str).unwrap_or(""));
                match jumps.last_mut() {
                    Some(last) if last.0 == letter => last.2 += 1,
                    _ => jumps.push((letter, pos as u32, 1)),
                }
            }
            let mut j = Chunk::new(b"mhod", 0x18);
            j.set_u32(0x0C, mhod::JUMP);
            let mut body = Vec::with_capacity(16 + jumps.len() * 12);
            body.extend_from_slice(&kind.to_le_bytes());
            body.extend_from_slice(&(jumps.len() as u32).to_le_bytes());
            body.extend_from_slice(&[0u8; 8]);
            for (l, s, n) in jumps {
                body.extend_from_slice(&l.to_le_bytes());
                body.extend_from_slice(&0u16.to_le_bytes());
                body.extend_from_slice(&s.to_le_bytes());
                body.extend_from_slice(&n.to_le_bytes());
            }
            j.body = Body::Raw(body);
            new.push(j);
        }
    }
    let first_mhip = kids.iter().position(|c| &c.tag == b"mhip").unwrap_or(kids.len());
    kids.splice(first_mhip..first_mhip, new);
    *master.children_mut() = kids;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipod::device::model_by_key;

    #[test]
    fn new_db_add_and_reparse() {
        let model = model_by_key("video").unwrap();
        let mut db = ItunesDb::new(&model, "Meu iPod");
        let t = NewTrack {
            title: "Águas de Março".into(),
            artist: "Elis Regina".into(),
            album: "Elis & Tom".into(),
            ext: "m4a".into(),
            location: ":iPod_Control:Music:F00:ABCD.m4a".into(),
            duration_ms: 210_000,
            sample_rate: 44100,
            bitrate_kbps: 256,
            size: 1234,
            ..Default::default()
        };
        db.add_track(&t);
        db.add_track(&NewTrack { title: "Zebra".into(), ..t.clone() });
        let bytes = db.to_bytes(Checksum::None, None).unwrap();
        let tmp = std::env::temp_dir().join("isync-test-itunesdb");
        std::fs::write(&tmp, &bytes).unwrap();
        let db2 = ItunesDb::load(&tmp).unwrap();
        let tracks = db2.tracks();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].title, "Águas de Março");
        assert_eq!(db2.dataset_list(4).unwrap().children().len(), 1);
        let mut db2 = db2;
        assert_eq!(db2.to_bytes(Checksum::None, None).unwrap(), bytes);
    }

    #[test]
    fn podcasts_playlist_grouped_by_show() {
        let model = model_by_key("classic").unwrap();
        let mut db = ItunesDb::new(&model, "iPod");
        let base = NewTrack { ext: "m4a".into(), location: ":iPod_Control:Music:F00:A.m4a".into(), ..Default::default() };
        db.add_track(&NewTrack { title: "Música".into(), album: "Disco".into(), ..base.clone() });
        let ep = |t: &str, show: &str, d: u32| NewTrack {
            title: t.into(),
            album: show.into(),
            artist: show.into(),
            podcast: true,
            release_date: d,
            ..base.clone()
        };
        let e2 = db.add_track(&ep("Ep 2", "Show B", 20));
        db.add_track(&ep("Ep 1", "Show B", 10));
        db.add_track(&ep("Único", "Show A", 5));
        db.to_bytes(Checksum::None, None).unwrap();
        assert_eq!(db.tracks().iter().filter(|t| t.podcast).count(), 3);

        let find = |db: &ItunesDb, kind: u32| {
            db.dataset_list(kind).unwrap().children().iter().find(|p| p.u16(0x2A) & 1 == 1 && p.u8(0x14) == 0).cloned()
        };
        let grouped = find(&db, 3).expect("grouped podcasts playlist");
        let mhips: Vec<&Chunk> = grouped.children().iter().filter(|c| &c.tag == b"mhip").collect();
        // Show A (group + 1 episode), Show B (group + 2 episodes)
        assert_eq!(mhips.len(), 5);
        assert_eq!(mhips[0].u8(0x11), 1);
        assert_eq!(mhips[1].u32(0x20), mhips[0].u32(0x14));
        assert_eq!(mhips[2].u8(0x11), 1);
        let ids: Vec<u32> = mhips.iter().map(|m| m.u32(0x14)).collect();
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "ids must increase: {ids:?}");
        let flat = find(&db, 2).expect("flat podcasts playlist");
        assert_eq!(flat.children().iter().filter(|c| &c.tag == b"mhip").count(), 3);
        assert_eq!(flat.u64(0x1C), grouped.u64(0x1C));

        // Deleting every episode removes the playlist again.
        let all: std::collections::HashSet<u64> = db.tracks().iter().filter(|t| t.podcast).map(|t| t.dbid).collect();
        assert!(all.contains(&e2));
        db.delete_tracks(&all);
        db.to_bytes(Checksum::None, None).unwrap();
        assert!(find(&db, 3).is_none() && find(&db, 2).is_none());
        assert_eq!(db.tracks().len(), 1);
    }
}
