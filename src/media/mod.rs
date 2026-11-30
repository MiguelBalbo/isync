pub mod metadata;
pub mod online;
pub mod transcode;

use crate::config::Settings;
use crate::ipod::itunesdb::NewTrack;
use crate::ipod::ReadyTrack;
use anyhow::Result;
use metadata::Meta;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "m4a", "m4b", "aac", "mp4", "flac", "wav", "aif", "aiff", "aifc", "ogg", "oga", "opus", "wma", "ape",
    "wv", "alac", "caf", "dsf",
];

pub fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXTENSIONS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

/// Expand dropped folders into the audio files they contain.
pub fn expand(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for p in paths {
        if p.is_dir() {
            let mut files: Vec<PathBuf> = walkdir::WalkDir::new(p)
                .into_iter()
                .flatten()
                .map(|e| e.into_path())
                .filter(|f| f.is_file() && is_audio(f))
                .collect();
            files.sort();
            out.extend(files);
        } else if is_audio(p) {
            out.push(p.clone());
        }
    }
    out
}

pub fn temp_dir() -> PathBuf {
    let d = std::env::temp_dir().join("isync");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn cover_cache() -> &'static Mutex<HashMap<(String, String), Option<Vec<u8>>>> {
    static C: OnceLock<Mutex<HashMap<(String, String), Option<Vec<u8>>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Ensure the metadata has a cover: embedded → online → generated placeholder.
pub fn resolve_cover(m: &mut Meta, settings: &Settings) {
    if m.cover.as_ref().is_some_and(|c| image::load_from_memory(c).is_ok()) {
        return;
    }
    let artist = if m.album_artist.is_empty() { m.artist.clone() } else { m.album_artist.clone() };
    let key = (artist.to_lowercase(), m.album.to_lowercase());
    let cached = cover_cache().lock().unwrap().get(&key).cloned();
    let found = match cached {
        Some(c) => c,
        None => {
            let c = if settings.fetch_online_metadata && m.album != metadata::UNKNOWN_ALBUM {
                online::find_cover(if artist == metadata::UNKNOWN_ARTIST { "" } else { &artist }, &m.album)
            } else {
                None
            };
            cover_cache().lock().unwrap().insert(key, c.clone());
            c
        }
    };
    m.cover = Some(found.unwrap_or_else(|| online::placeholder_cover(&m.album, &artist)));
}

/// Read tags, apply `overrides`, convert, tag and probe one file.
pub fn prepare(
    input: &Path,
    overrides: Option<&Meta>,
    settings: &Settings,
    alac_ok: bool,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<ReadyTrack> {
    let mut m = metadata::read(input);
    if let Some(o) = overrides {
        merge(&mut m, o);
    }
    metadata::fill_defaults(&mut m, input);
    resolve_cover(&mut m, settings);

    let (file, ext) = transcode::convert(input, &temp_dir(), settings, alac_ok, m.podcast, cancel)?;
    if let Err(e) = metadata::write(&file, &m) {
        log::warn!("não foi possível gravar tags em {}: {e:#}", file.display());
    }
    let p = transcode::probe(&file)?;
    let meta = NewTrack {
        title: m.title.clone(),
        artist: m.artist.clone(),
        album: m.album.clone(),
        album_artist: m.album_artist.clone(),
        genre: m.genre.clone(),
        composer: m.composer.clone(),
        year: m.year,
        track_number: m.track_number,
        track_total: m.track_total,
        disc_number: m.disc_number,
        disc_total: m.disc_total,
        compilation: m.compilation,
        duration_ms: p.duration_ms,
        bitrate_kbps: p.bitrate_kbps,
        sample_rate: if p.sample_rate == 0 { 44_100 } else { p.sample_rate },
        ext: ext.clone(),
        podcast: m.podcast,
        release_date: release_date(input),
        ..Default::default()
    };
    Ok(ReadyTrack { file, ext, meta, cover: m.cover })
}

/// File modification time as an iPod (Mac epoch, local) timestamp.
fn release_date(path: &Path) -> u32 {
    let unix = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if unix == 0 {
        return 0;
    }
    (unix + crate::ipod::itunesdb::local_utc_offset() + 2_082_844_800) as u32
}

/// Duration in seconds (tags/headers first, ffprobe as a fallback).
pub fn duration_secs(path: &Path) -> u32 {
    use lofty::prelude::AudioFile;
    if let Ok(f) = lofty::read_from_path(path) {
        let d = f.properties().duration().as_secs() as u32;
        if d > 0 {
            return d;
        }
    }
    transcode::probe(path).map(|p| p.duration_ms / 1000).unwrap_or(0)
}

pub fn merge(m: &mut Meta, o: &Meta) {
    let set = |dst: &mut String, src: &String| {
        if !src.is_empty() {
            *dst = src.clone();
        }
    };
    set(&mut m.title, &o.title);
    set(&mut m.artist, &o.artist);
    set(&mut m.album, &o.album);
    set(&mut m.album_artist, &o.album_artist);
    set(&mut m.genre, &o.genre);
    set(&mut m.composer, &o.composer);
    let num = |dst: &mut u32, src: u32| {
        if src > 0 {
            *dst = src;
        }
    };
    num(&mut m.year, o.year);
    num(&mut m.track_number, o.track_number);
    num(&mut m.track_total, o.track_total);
    num(&mut m.disc_number, o.disc_number);
    num(&mut m.disc_total, o.disc_total);
    m.compilation |= o.compilation;
    m.podcast |= o.podcast;
    if o.cover.is_some() {
        m.cover = o.cover.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::FormatKind;

    #[test]
    fn podcasts_use_their_own_format() {
        let Some(ffmpeg) = transcode::ffmpeg() else { return };
        let dir = std::env::temp_dir().join(format!("isync-podfmt-{}", rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("episodio.wav");
        assert!(std::process::Command::new(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=300:duration=30"])
            .args(["-ac", "2", "-ar", "44100"])
            .arg(&src)
            .status()
            .unwrap()
            .success());
        let mut settings = Settings::default();
        settings.format = FormatKind::Alac;
        settings.fetch_online_metadata = false;
        let cancel = Default::default();

        let pod = Meta { podcast: true, ..Default::default() };
        let ready = prepare(&src, Some(&pod), &settings, true, &cancel).unwrap();
        let p = transcode::probe(&ready.file).unwrap();
        println!("podcast: {} {}ch {}kbps", p.codec, p.channels, p.bitrate_kbps);
        assert_eq!((p.codec.as_str(), p.channels), ("aac", 1));
        assert!(p.bitrate_kbps <= 80, "{} kbps", p.bitrate_kbps);
        assert!(ready.meta.podcast && ready.meta.genre == "Podcast");

        let song = prepare(&src, None, &settings, true, &cancel).unwrap();
        let s = transcode::probe(&song.file).unwrap();
        println!("música: {} {}ch {}kbps", s.codec, s.channels, s.bitrate_kbps);
        assert_eq!((s.codec.as_str(), s.channels), ("alac", 2));

        settings.podcast_bitrate = 0; // "igual às músicas"
        let same = prepare(&src, Some(&pod), &settings, true, &cancel).unwrap();
        assert_eq!(transcode::probe(&same.file).unwrap().codec, "alac");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
