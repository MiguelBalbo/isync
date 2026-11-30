pub mod artwork;
pub mod chunk;
pub mod device;
pub mod hash58;
pub mod itunesdb;

use anyhow::{bail, Context, Result};
use device::{Checksum, Ipod};
use itunesdb::{ItunesDb, NewTrack, TrackInfo};
use rand::RngExt;
use std::path::{Path, PathBuf};

/// A transcoded file ready to be copied, with its final metadata.
#[derive(Clone, Debug)]
pub struct ReadyTrack {
    pub file: PathBuf,
    pub ext: String,
    pub meta: NewTrack,
    pub cover: Option<Vec<u8>>,
}

/// Open write session on one iPod. Nothing is persisted until `commit`.
pub struct Session {
    pub ipod: Ipod,
    db: ItunesDb,
    art: Option<artwork::ArtworkDb>,
    existing: Vec<TrackInfo>,
    added: usize,
    dirty: bool,
}

impl Session {
    pub fn open(ipod: Ipod) -> Result<Session> {
        if ipod.model.checksum == Checksum::Unsupported {
            bail!(
                "{} usa um banco de dados (iTunesCDB/SQLite) que ainda não é suportado. \
                 Modelos suportados: Classic, Video, nano 1G–4G, mini, Photo.",
                ipod.model.name
            );
        }
        if ipod.model.checksum == Checksum::Hash58 && ipod.guid.is_none() {
            bail!("não foi possível ler o FireWire GUID do {} — reconecte o iPod via USB.", ipod.model.name);
        }
        let itunes = ipod.control().join("iTunes");
        std::fs::create_dir_all(&itunes)?;
        let path = itunes.join("iTunesDB");
        let db = if path.exists() {
            ItunesDb::load(&path)?
        } else {
            ItunesDb::new(&ipod.model, &ipod.name)
        };
        let art = if ipod.model.art.is_empty() {
            None
        } else {
            match artwork::ArtworkDb::open(&ipod.control(), ipod.model.art) {
                Ok(a) => Some(a),
                Err(e) => {
                    log::warn!("ArtworkDB ignorado: {e:#}");
                    None
                }
            }
        };
        let existing = db.tracks();
        Ok(Session { ipod, db, art, existing, added: 0, dirty: false })
    }

    pub fn is_duplicate(&self, title: &str, artist: &str, album: &str) -> bool {
        let n = |s: &str| itunesdb::fold(s);
        let (t, a, b) = (n(title), n(artist), n(album));
        self.existing.iter().any(|e| n(&e.title) == t && n(&e.artist) == a && n(&e.album) == b)
    }

    pub fn add(&mut self, track: &ReadyTrack) -> Result<()> {
        let size = std::fs::metadata(&track.file)?.len();
        let (free, _) = device::disk_space(&self.ipod.mount);
        if size + 20 * 1024 * 1024 > free {
            bail!("espaço insuficiente no iPod");
        }
        let (dest, location) = self.destination(&track.ext)?;
        std::fs::copy(&track.file, &dest)
            .with_context(|| format!("copiando para {}", dest.display()))?;
        let mut meta = track.meta.clone();
        meta.location = location;
        meta.ext = track.ext.clone();
        meta.size = size as u32;
        let dbid = self.db.add_track(&meta);
        if let (Some(art), Some(cover)) = (self.art.as_mut(), track.cover.as_ref()) {
            match art.add_cover(dbid, cover) {
                Ok(id) => self.db.set_artwork(dbid, id, cover.len() as u32),
                Err(e) => log::warn!("capa não gravada: {e:#}"),
            }
        }
        self.existing.push(TrackInfo {
            title: meta.title.clone(),
            artist: meta.artist.clone(),
            album: meta.album.clone(),
            ..Default::default()
        });
        self.added += 1;
        self.dirty = true;
        Ok(())
    }

    /// Delete tracks (database + audio files + artwork records). Persisted on `commit`.
    pub fn delete(&mut self, dbids: &std::collections::HashSet<u64>) -> usize {
        let (removed, positions) = self.db.delete_tracks(dbids);
        if removed.is_empty() {
            return 0;
        }
        if let Some(art) = self.art.as_mut() {
            art.remove_for_tracks(dbids);
        }
        for t in &removed {
            if let Some(path) = self.location_path(&t.location) {
                let _ = std::fs::remove_file(path);
            }
        }
        fix_play_counts(&self.ipod.control().join("iTunes/Play Counts"), &positions);
        self.existing = self.db.tracks();
        self.dirty = true;
        removed.len()
    }

    fn location_path(&self, location: &str) -> Option<PathBuf> {
        let rel = location.trim_start_matches(':').replace(':', "/");
        if rel.is_empty() || rel.contains("..") || !rel.starts_with("iPod_Control/") {
            return None;
        }
        Some(self.ipod.mount.join(rel))
    }

    fn destination(&self, ext: &str) -> Result<(PathBuf, String)> {
        let music = self.ipod.control().join("Music");
        let mut rng = rand::rng();
        let dirs = self.ipod.model.music_dirs.max(1);
        loop {
            let folder = format!("F{:02}", rng.random_range(0..dirs));
            let name: String = (0..4)
                .map(|_| (b'A' + rng.random_range(0..26u8)) as char)
                .collect();
            let file = format!("{name}.{ext}");
            let dir = music.join(&folder);
            std::fs::create_dir_all(&dir)?;
            let path = dir.join(&file);
            if !path.exists() {
                return Ok((path, format!(":iPod_Control:Music:{folder}:{file}")));
            }
        }
    }

    /// Write iTunesDB (signed when required) and ArtworkDB.
    pub fn commit(mut self) -> Result<usize> {
        if !self.dirty {
            return Ok(0);
        }
        if let Some(art) = self.art.as_mut() {
            art.save()?;
        }
        let bytes = self.db.to_bytes(self.ipod.model.checksum, self.ipod.guid)?;
        let dir = self.ipod.control().join("iTunes");
        let path = dir.join("iTunesDB");
        let backup = dir.join("iTunesDB.isync-backup");
        if path.exists() {
            let _ = std::fs::copy(&path, &backup);
        }
        let tmp = dir.join("iTunesDB.isync-tmp");
        std::fs::write(&tmp, &bytes)?;
        std::fs::rename(&tmp, &path)?;
        sync_fs(&self.ipod.mount);
        Ok(self.added)
    }
}

/// "Play Counts" (written by the iPod) has one entry per track in track-list
/// order; drop the entries of deleted tracks so the rest stay aligned.
fn fix_play_counts(path: &Path, removed_positions: &[usize]) {
    let Ok(data) = std::fs::read(path) else { return };
    if data.len() < 16 || &data[0..4] != b"mhdp" {
        return;
    }
    let u = |o: usize| u32::from_le_bytes(data[o..o + 4].try_into().unwrap()) as usize;
    let (header, entry, count) = (u(4), u(8), u(12));
    if entry == 0 || header + entry * count > data.len() {
        return;
    }
    let mut out = data[..header].to_vec();
    let mut kept = 0u32;
    for i in 0..count {
        if !removed_positions.contains(&i) {
            out.extend_from_slice(&data[header + i * entry..header + (i + 1) * entry]);
            kept += 1;
        }
    }
    out[12..16].copy_from_slice(&kept.to_le_bytes());
    let _ = std::fs::write(path, out);
}

fn sync_fs(_mount: &Path) {
    unsafe { libc::sync() };
}

#[cfg(test)]
mod e2e {
    use super::*;

    /// Full pipeline against a fake iPod folder: ffmpeg → tags → copy → iTunesDB/ArtworkDB.
    #[test]
    fn sync_into_fake_ipod() {
        let Some(ffmpeg) = crate::media::transcode::ffmpeg() else { return };
        let root = std::env::var("ISYNC_E2E_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir().join(format!("isync-e2e-{}", rand::random::<u32>())));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("iPod_Control/iTunes")).unwrap();
        let src = root.join("Música de Teste.flac");
        let ok = std::process::Command::new(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=3"])
            .args(["-metadata", "title=Canção Teste", "-metadata", "artist=Artista X", "-metadata", "album=Álbum Y"])
            .arg(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let mut settings = crate::config::Settings::default();
        settings.fetch_online_metadata = false;
        for (key, guid) in [("video", None), ("classic", super::hash58::parse_guid("000A27001A2B3C4D"))] {
            let ipod = device::Ipod {
                mount: root.clone(),
                name: "iPod Teste".into(),
                model: device::model_by_key(key).unwrap(),
                guid,
                free_bytes: 0,
                total_bytes: 0,
            };
            let ready = crate::media::prepare(&src, None, &settings, true, &Default::default()).unwrap();
            assert_eq!(ready.ext, "m4a");
            assert!(ready.cover.is_some(), "placeholder cover expected");
            let tags = crate::media::metadata::read(&ready.file);
            assert_eq!(tags.title, "Canção Teste");
            assert!(tags.cover.is_some());
            let mut s = Session::open(ipod).unwrap();
            s.add(&ready).unwrap();
            assert_eq!(s.commit().unwrap(), 1);
        }
        let db = ItunesDb::load(&root.join("iPod_Control/iTunes/iTunesDB")).unwrap();
        let tracks = db.tracks();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[1].album, "Álbum Y");
        let art = std::fs::read(root.join("iPod_Control/Artwork/ArtworkDB")).unwrap();
        chunk::Chunk::parse(&art).unwrap();

        // Play Counts with one 16-byte entry per track: [1,1,..] and [2,2,..]
        let pc = root.join("iPod_Control/iTunes/Play Counts");
        let mut data = b"mhdp".to_vec();
        for v in [0x60u32, 16, 2] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        data.resize(0x60, 0);
        data.extend_from_slice(&[1u8; 16]);
        data.extend_from_slice(&[2u8; 16]);
        std::fs::write(&pc, &data).unwrap();

        // Delete the first track
        let first = tracks[0].clone();
        let ipod = device::Ipod {
            mount: root.clone(),
            name: "iPod Teste".into(),
            model: device::model_by_key("classic").unwrap(),
            guid: super::hash58::parse_guid("000A27001A2B3C4D"),
            free_bytes: 0,
            total_bytes: 0,
        };
        let mut s = Session::open(ipod).unwrap();
        let file = root.join(first.location.trim_start_matches(':').replace(':', "/"));
        assert!(file.exists());
        assert_eq!(s.delete(&[first.dbid].into_iter().collect()), 1);
        s.commit().unwrap();
        assert!(!file.exists());
        let db = ItunesDb::load(&root.join("iPod_Control/iTunes/iTunesDB")).unwrap();
        assert_eq!(db.tracks().len(), 1);
        let pc = std::fs::read(&pc).unwrap();
        assert_eq!(u32::from_le_bytes(pc[12..16].try_into().unwrap()), 1);
        assert_eq!(&pc[0x60..0x70], &[2u8; 16]);
        let art = chunk::Chunk::parse(&std::fs::read(root.join("iPod_Control/Artwork/ArtworkDB")).unwrap()).unwrap();
        let images: Vec<u64> = art.children()[0].children()[0].children().iter().map(|c| c.u64(0x14)).collect();
        assert!(!images.contains(&first.dbid));
        // the master playlist only references the remaining track
        let remaining = db.tracks()[0].id;
        let bytes = std::fs::read(root.join("iPod_Control/iTunes/iTunesDB")).unwrap();
        let root_chunk = chunk::Chunk::parse(&bytes).unwrap();
        for sd in root_chunk.children().iter().filter(|c| matches!(c.u32(0x0C), 2 | 3)) {
            let master = &sd.children()[0].children()[0];
            let mhips: Vec<u32> = master.children().iter().filter(|c| &c.tag == b"mhip").map(|c| c.u32(0x18)).collect();
            assert_eq!(mhips, vec![remaining]);
        }
        println!("E2E_DIR {}", root.display());
    }
}
