//! Reading and writing tags (title, artist, album, cover...) with lofty.

use lofty::config::WriteOptions;
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::*;
use lofty::tag::{ItemKey, Tag, TagType};
use std::path::Path;

#[derive(Clone, Debug, Default)]
pub struct Meta {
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
    pub podcast: bool,
    pub cover: Option<Vec<u8>>,
}

pub const UNKNOWN_ARTIST: &str = "Artista desconhecido";
pub const UNKNOWN_ALBUM: &str = "Álbum desconhecido";

pub fn read(path: &Path) -> Meta {
    let mut m = Meta::default();
    let Ok(file) = lofty::read_from_path(path) else { return m };
    let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) else { return m };
    let s = |v: Option<std::borrow::Cow<'_, str>>| v.map(|c| c.trim().to_string()).unwrap_or_default();
    m.title = s(tag.title());
    m.artist = s(tag.artist());
    m.album = s(tag.album());
    m.genre = s(tag.genre());
    m.album_artist = tag.get_string(ItemKey::AlbumArtist).unwrap_or_default().trim().to_string();
    m.composer = tag.get_string(ItemKey::Composer).unwrap_or_default().trim().to_string();
    m.year = tag.date().map(|d| d.year as u32).unwrap_or(0);
    m.track_number = tag.track().unwrap_or(0);
    m.track_total = tag.track_total().unwrap_or(0);
    m.disc_number = tag.disk().unwrap_or(0);
    m.disc_total = tag.disk_total().unwrap_or(0);
    m.compilation = matches!(tag.get_string(ItemKey::FlagCompilation), Some("1") | Some("true"));
    let pics = tag.pictures();
    let pic = pics
        .iter()
        .find(|p| p.pic_type() == PictureType::CoverFront)
        .or_else(|| pics.first());
    m.cover = pic.map(|p| p.data().to_vec()).filter(|d| !d.is_empty());
    m
}

/// Fill anything still missing so every synced track has name/artist/album.
pub fn fill_defaults(m: &mut Meta, path: &Path) {
    if m.title.is_empty() {
        m.title = title_from_filename(path);
    }
    if m.podcast {
        // The show name lives in the album field on the iPod.
        if m.album.is_empty() {
            m.album = if !m.album_artist.is_empty() {
                m.album_artist.clone()
            } else if !m.artist.is_empty() {
                m.artist.clone()
            } else {
                "Podcast".into()
            };
        }
        if m.artist.is_empty() {
            m.artist = m.album.clone();
        }
        if m.genre.is_empty() {
            m.genre = "Podcast".into();
        }
    }
    if m.artist.is_empty() {
        m.artist = if m.album_artist.is_empty() { UNKNOWN_ARTIST.into() } else { m.album_artist.clone() };
    }
    if m.album.is_empty() {
        m.album = UNKNOWN_ALBUM.into();
    }
    if m.disc_number == 0 && m.disc_total > 0 {
        m.disc_number = 1;
    }
}

fn title_from_filename(path: &Path) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    // "01 - Song", "01. Song", "1 Song"
    let trimmed = stem.trim_start_matches(|c: char| c.is_ascii_digit());
    let trimmed = trimmed.trim_start_matches([' ', '-', '.', '_']);
    if trimmed.is_empty() { stem } else { trimmed.replace('_', " ") }
}

/// Write the final metadata (including cover) into the converted file.
pub fn write(path: &Path, m: &Meta) -> anyhow::Result<()> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let tag_type = match ext.as_str() {
        "mp3" | "wav" | "aif" | "aiff" => TagType::Id3v2,
        _ => TagType::Mp4Ilst,
    };
    let mut tag = Tag::new(tag_type);
    tag.set_title(m.title.clone());
    tag.set_artist(m.artist.clone());
    tag.set_album(m.album.clone());
    if !m.genre.is_empty() {
        tag.set_genre(m.genre.clone());
    }
    if !m.album_artist.is_empty() {
        tag.insert_text(ItemKey::AlbumArtist, m.album_artist.clone());
    }
    if !m.composer.is_empty() {
        tag.insert_text(ItemKey::Composer, m.composer.clone());
    }
    if m.year > 0 {
        tag.set_date(lofty::tag::items::Timestamp { year: m.year as u16, ..Default::default() });
    }
    if m.track_number > 0 {
        tag.set_track(m.track_number);
    }
    if m.track_total > 0 {
        tag.set_track_total(m.track_total);
    }
    if m.disc_number > 0 {
        tag.set_disk(m.disc_number);
    }
    if m.disc_total > 0 {
        tag.set_disk_total(m.disc_total);
    }
    if m.compilation {
        tag.insert_text(ItemKey::FlagCompilation, "1".into());
    }
    if let Some(cover) = &m.cover {
        let mime = if cover.starts_with(&[0x89, b'P', b'N', b'G']) { MimeType::Png } else { MimeType::Jpeg };
        tag.push_picture(
            Picture::unchecked(cover.clone())
                .pic_type(PictureType::CoverFront)
                .mime_type(mime)
                .build(),
        );
    }
    tag.save_to_path(path, WriteOptions::default())?;
    Ok(())
}
