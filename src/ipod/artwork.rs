//! ArtworkDB + .ithmb writer: the cover art shown on the iPod screen.

use super::chunk::{Body, Chunk};
use super::device::ArtFormat;
use anyhow::{Context, Result};
use image::{imageops::FilterType, DynamicImage, RgbImage};
use std::collections::HashMap;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const MAX_ITHMB: u64 = 256 * 1024 * 1024;
const EMPTY_MHAF: [u8; 12] = [0x6d, 0x68, 0x61, 0x66, 0x60, 0, 0, 0, 0x3c, 0, 0, 0];

pub struct ArtworkDb {
    root: Chunk,
    dir: PathBuf,
    formats: Vec<ArtFormat>,
    /// cover hash -> (format id -> (file name, offset))
    cache: HashMap<u64, Vec<(u32, String, u32)>>,
}

fn ensure_dataset(root: &mut Chunk, kind: u16, list_tag: &[u8; 4]) {
    let exists = root
        .children()
        .iter()
        .any(|sd| &sd.tag == b"mhsd" && sd.u16(0x0C) == kind && !sd.children().is_empty());
    if !exists {
        let mut sd = Chunk::new(b"mhsd", 0x60);
        sd.set_u16(0x0C, kind);
        sd.children_mut().push(Chunk::new(list_tag, 0x5C));
        root.children_mut().push(sd);
    }
}

fn artwork_string(kind: u16, value: &str) -> Chunk {
    let mut c = Chunk::new(b"mhod", 0x18);
    c.set_u16(0x0C, kind);
    let s: Vec<u8> = value.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let pad = (4 - s.len() % 4) % 4;
    c.set_u8(0x0F, pad as u8);
    let mut body = Vec::new();
    body.extend_from_slice(&(s.len() as u32).to_le_bytes());
    body.push(2); // UTF-16LE
    body.extend_from_slice(&[0, 0, 0]);
    body.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&s);
    body.extend(std::iter::repeat_n(0u8, pad));
    c.body = Body::Raw(body);
    c
}

impl ArtworkDb {
    pub fn open(ipod_control: &Path, formats: &[ArtFormat]) -> Result<ArtworkDb> {
        let dir = ipod_control.join("Artwork");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("ArtworkDB");
        let mut root = match std::fs::read(&path) {
            Ok(data) if data.len() > 4 && &data[0..4] == b"mhfd" => {
                Chunk::parse(&data).context("ArtworkDB corrompido")?
            }
            _ => {
                let mut r = Chunk::new(b"mhfd", 0x84);
                r.set_u32(0x10, 6);
                r.set_u32(0x1C, 100);
                r.set_u32(0x30, 2);
                r
            }
        };
        ensure_dataset(&mut root, 1, b"mhli");
        ensure_dataset(&mut root, 2, b"mhla");
        ensure_dataset(&mut root, 3, b"mhlf");
        Ok(ArtworkDb { root, dir, formats: formats.to_vec(), cache: HashMap::new() })
    }

    fn list_mut(&mut self, kind: u16) -> &mut Chunk {
        self.root
            .children_mut()
            .iter_mut()
            .find(|sd| &sd.tag == b"mhsd" && sd.u16(0x0C) == kind && !sd.children().is_empty())
            .unwrap()
            .children_mut()
            .first_mut()
            .unwrap()
    }

    fn next_id(&mut self) -> u32 {
        let stored = self.root.u32(0x1C);
        let max = self.list_mut(1).children().iter().map(|c| c.u32(0x10)).max().unwrap_or(99);
        let id = stored.max(max + 1).max(100);
        self.root.set_u32(0x1C, id + 1);
        id
    }

    /// Add a cover for the track `dbid`; returns the new image id.
    pub fn add_cover(&mut self, dbid: u64, cover: &[u8]) -> Result<u32> {
        let img = image::load_from_memory(cover).context("capa inválida")?;
        let hash = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            cover.hash(&mut h);
            h.finish()
        };
        let locations = match self.cache.get(&hash) {
            Some(l) => l.clone(),
            None => {
                let mut l = Vec::new();
                for f in self.formats.clone() {
                    let pixels = encode_rgb565(&img, &f);
                    let (name, off) = self.append_pixels(&f, &pixels)?;
                    l.push((f.id, name, off));
                }
                self.cache.insert(hash, l.clone());
                l
            }
        };
        let id = self.next_id();
        let mut ii = Chunk::new(b"mhii", 0x98);
        ii.set_u32(0x10, id);
        ii.set_u64(0x14, dbid);
        ii.set_u32(0x30, cover.len() as u32);
        for (fid, name, off) in &locations {
            let f = self.formats.iter().find(|f| f.id == *fid).unwrap();
            let mut ni = Chunk::new(b"mhni", 0x4C);
            ni.set_u32(0x0C, 1);
            ni.set_u32(0x10, f.id);
            ni.set_u32(0x14, *off);
            ni.set_u32(0x18, f.frame_size() as u32);
            ni.set_u16(0x20, f.height as u16);
            ni.set_u16(0x22, f.width as u16);
            ni.set_u32(0x28, f.frame_size() as u32);
            ni.children_mut().push(artwork_string(3, &format!(":{name}")));
            let mut od = Chunk::new(b"mhod", 0x18);
            od.set_u16(0x0C, 2);
            od.body = Body::Children(vec![ni]);
            ii.children_mut().push(od);
        }
        let mut aux = Chunk::new(b"mhod", 0x18);
        aux.set_u16(0x0C, 6);
        let mut body = EMPTY_MHAF.to_vec();
        body.extend_from_slice(&[0u8; 84]);
        aux.body = Body::Raw(body);
        ii.children_mut().push(aux);
        let n = ii.children().len() as u32;
        ii.set_u32(0x0C, n);
        self.list_mut(1).children_mut().push(ii);
        Ok(id)
    }

    fn append_pixels(&mut self, f: &ArtFormat, pixels: &[u8]) -> Result<(String, u32)> {
        let frame = f.frame_size() as u64;
        let mut shard = 1;
        loop {
            let name = format!("F{}_{}.ithmb", f.id, shard);
            let path = self.dir.join(&name);
            let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let off = len.div_ceil(frame) * frame;
            if off + frame > MAX_ITHMB {
                shard += 1;
                continue;
            }
            let mut file = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(&path)?;
            file.seek(SeekFrom::Start(off))?;
            file.write_all(pixels)?;
            return Ok((name, off as u32));
        }
    }

    /// Drop the image records of deleted tracks (pixel data stays in the .ithmb).
    pub fn remove_for_tracks(&mut self, dbids: &std::collections::HashSet<u64>) {
        self.list_mut(1).children_mut().retain(|ii| !dbids.contains(&ii.u64(0x14)));
    }

    pub fn save(&mut self) -> Result<()> {
        let formats = self.formats.clone();
        let lf = self.list_mut(3);
        for f in &formats {
            if !lf.children().iter().any(|c| c.u32(0x10) == f.id) {
                let mut mf = Chunk::new(b"mhif", 0x7C);
                mf.set_u32(0x10, f.id);
                mf.set_u32(0x14, f.frame_size() as u32);
                lf.children_mut().push(mf);
            }
        }
        let n = self.root.children().len() as u32;
        self.root.set_u32(0x14, n);
        let bytes = self.root.serialize();
        let tmp = self.dir.join("ArtworkDB.isync-tmp");
        std::fs::write(&tmp, &bytes)?;
        std::fs::rename(&tmp, self.dir.join("ArtworkDB"))?;
        Ok(())
    }
}

/// Fit without cropping, center on black, encode RGB565 little-endian.
pub fn encode_rgb565(img: &DynamicImage, f: &ArtFormat) -> Vec<u8> {
    let (w, h) = (f.width, f.height);
    let scale = (w as f32 / img.width() as f32).min(h as f32 / img.height() as f32);
    let nw = ((img.width() as f32 * scale).round() as u32).clamp(1, w);
    let nh = ((img.height() as f32 * scale).round() as u32).clamp(1, h);
    let resized = img.resize_exact(nw, nh, FilterType::Lanczos3).to_rgb8();
    let mut canvas = RgbImage::new(w, h);
    image::imageops::overlay(&mut canvas, &resized, ((w - nw) / 2) as i64, ((h - nh) / 2) as i64);
    let mut out = vec![0u8; f.frame_size()];
    for y in 0..h {
        for x in 0..w {
            let p = canvas.get_pixel(x, y);
            let v: u16 = ((p[0] as u16 >> 3) << 11) | ((p[1] as u16 >> 2) << 5) | (p[2] as u16 >> 3);
            let o = (y * f.row_bytes + x * 2) as usize;
            out[o..o + 2].copy_from_slice(&v.to_le_bytes());
        }
    }
    out
}
