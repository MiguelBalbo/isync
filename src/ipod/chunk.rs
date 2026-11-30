//! Generic "mhXX" chunk tree used by both iTunesDB and ArtworkDB.
//!
//! Every chunk starts with a 4-byte tag and a u32 header length. List chunks
//! (`mhl*`) store a child count at 0x08; every other chunk stores its total
//! length there. We parse into a tree, keep unknown bytes verbatim and
//! recompute lengths on serialization, so data written by iTunes (or any other
//! tool) survives a round trip untouched.

use anyhow::{bail, Context, Result};

#[derive(Clone, Debug)]
pub enum Body {
    Children(Vec<Chunk>),
    Raw(Vec<u8>),
}

#[derive(Clone, Debug)]
pub struct Chunk {
    pub tag: [u8; 4],
    /// Complete header (including tag/length fields).
    pub header: Vec<u8>,
    pub body: Body,
}

const CONTAINERS: &[&[u8; 4]] = &[
    b"mhbd", b"mhsd", b"mhit", b"mhyp", b"mhip", b"mhia", b"mhii", b"mhfd", b"mhni", b"mhif",
    b"mhba",
];

pub fn is_list(tag: &[u8; 4]) -> bool {
    tag[0] == b'm' && tag[1] == b'h' && tag[2] == b'l'
}

fn u32_at(data: &[u8], off: usize) -> Result<u32> {
    let b = data
        .get(off..off + 4)
        .with_context(|| format!("leitura fora dos limites em 0x{off:x}"))?;
    Ok(u32::from_le_bytes(b.try_into().unwrap()))
}

impl Chunk {
    pub fn new(tag: &[u8; 4], header_len: usize) -> Chunk {
        let mut header = vec![0u8; header_len];
        header[0..4].copy_from_slice(tag);
        header[4..8].copy_from_slice(&(header_len as u32).to_le_bytes());
        Chunk {
            tag: *tag,
            header,
            body: if is_list(tag) || CONTAINERS.contains(&tag) {
                Body::Children(Vec::new())
            } else {
                Body::Raw(Vec::new())
            },
        }
    }

    pub fn parse(data: &[u8]) -> Result<Chunk> {
        let (c, _) = Self::parse_at(data, 0, 0)?;
        Ok(c)
    }

    fn parse_at(data: &[u8], off: usize, depth: usize) -> Result<(Chunk, usize)> {
        if depth > 16 {
            bail!("estrutura aninhada demais");
        }
        let tag: [u8; 4] = data
            .get(off..off + 4)
            .context("chunk truncado")?
            .try_into()
            .unwrap();
        if tag[0] != b'm' || tag[1] != b'h' {
            bail!("tag inválida em 0x{off:x}: {:?}", String::from_utf8_lossy(&tag));
        }
        let header_len = u32_at(data, off + 4)? as usize;
        if header_len < 12 || off + header_len > data.len() {
            bail!("cabeçalho inválido em 0x{off:x}");
        }
        let header = data[off..off + header_len].to_vec();
        if is_list(&tag) {
            let count = u32_at(data, off + 8)? as usize;
            let mut pos = off + header_len;
            let mut children = Vec::with_capacity(count);
            for _ in 0..count {
                let (c, next) = Self::parse_at(data, pos, depth + 1)?;
                children.push(c);
                pos = next;
            }
            return Ok((Chunk { tag, header, body: Body::Children(children) }, pos));
        }
        let total = u32_at(data, off + 8)? as usize;
        if total < header_len || off + total > data.len() {
            bail!("tamanho inválido em 0x{off:x}");
        }
        let body_bytes = &data[off + header_len..off + total];
        let container = CONTAINERS.contains(&&tag)
            || (&tag == b"mhod" && body_bytes.len() >= 12 && &body_bytes[0..4] == b"mhni");
        let body = if container && body_bytes.len() >= 12 && body_bytes[0] == b'm' && body_bytes[1] == b'h' {
            match Self::parse_children(data, off + header_len, off + total, depth) {
                Ok(children) => Body::Children(children),
                Err(_) => Body::Raw(body_bytes.to_vec()),
            }
        } else if container && body_bytes.is_empty() {
            Body::Children(Vec::new())
        } else {
            Body::Raw(body_bytes.to_vec())
        };
        Ok((Chunk { tag, header, body }, off + total))
    }

    fn parse_children(data: &[u8], start: usize, end: usize, depth: usize) -> Result<Vec<Chunk>> {
        let mut pos = start;
        let mut out = Vec::new();
        while pos < end {
            let (c, next) = Self::parse_at(&data[..end], pos, depth + 1)?;
            out.push(c);
            pos = next;
        }
        Ok(out)
    }

    pub fn serialize(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write_into(&mut out);
        out
    }

    fn write_into(&self, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(&self.header);
        out[start + 4..start + 8].copy_from_slice(&(self.header.len() as u32).to_le_bytes());
        match &self.body {
            Body::Children(children) => {
                for c in children {
                    c.write_into(out);
                }
            }
            Body::Raw(raw) => out.extend_from_slice(raw),
        }
        let field = if is_list(&self.tag) {
            match &self.body {
                Body::Children(c) => c.len() as u32,
                Body::Raw(_) => u32::from_le_bytes(self.header[8..12].try_into().unwrap()),
            }
        } else {
            (out.len() - start) as u32
        };
        out[start + 8..start + 12].copy_from_slice(&field.to_le_bytes());
    }

    pub fn children(&self) -> &[Chunk] {
        match &self.body {
            Body::Children(c) => c,
            Body::Raw(_) => &[],
        }
    }

    pub fn children_mut(&mut self) -> &mut Vec<Chunk> {
        if let Body::Raw(raw) = &self.body {
            if raw.is_empty() {
                self.body = Body::Children(Vec::new());
            }
        }
        match &mut self.body {
            Body::Children(c) => c,
            Body::Raw(_) => panic!("chunk {:?} não tem filhos", String::from_utf8_lossy(&self.tag)),
        }
    }

    pub fn raw_body(&self) -> &[u8] {
        match &self.body {
            Body::Raw(r) => r,
            Body::Children(_) => &[],
        }
    }

    // ---- header field helpers (grow header if needed) ----
    fn ensure(&mut self, end: usize) {
        if self.header.len() < end {
            self.header.resize(end, 0);
        }
    }
    pub fn u8(&self, off: usize) -> u8 {
        self.header.get(off).copied().unwrap_or(0)
    }
    pub fn u16(&self, off: usize) -> u16 {
        self.header
            .get(off..off + 2)
            .map(|b| u16::from_le_bytes(b.try_into().unwrap()))
            .unwrap_or(0)
    }
    pub fn u32(&self, off: usize) -> u32 {
        self.header
            .get(off..off + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .unwrap_or(0)
    }
    pub fn u64(&self, off: usize) -> u64 {
        self.header
            .get(off..off + 8)
            .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
            .unwrap_or(0)
    }
    pub fn set_u8(&mut self, off: usize, v: u8) {
        if off < self.header.len() {
            self.header[off] = v;
        }
    }
    pub fn set_u16(&mut self, off: usize, v: u16) {
        if off + 2 <= self.header.len() {
            self.header[off..off + 2].copy_from_slice(&v.to_le_bytes());
        }
    }
    pub fn set_u32(&mut self, off: usize, v: u32) {
        if off + 4 <= self.header.len() {
            self.header[off..off + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
    pub fn set_i32(&mut self, off: usize, v: i32) {
        self.set_u32(off, v as u32)
    }
    pub fn set_u64(&mut self, off: usize, v: u64) {
        if off + 8 <= self.header.len() {
            self.header[off..off + 8].copy_from_slice(&v.to_le_bytes());
        }
    }
    pub fn set_f32(&mut self, off: usize, v: f32) {
        self.set_u32(off, v.to_bits())
    }
    #[allow(dead_code)]
    pub fn grow_header(&mut self, len: usize) {
        self.ensure(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_simple_tree() {
        let mut root = Chunk::new(b"mhbd", 0x68);
        let mut sd = Chunk::new(b"mhsd", 0x60);
        sd.set_u32(0x0C, 1);
        let mut lt = Chunk::new(b"mhlt", 0x5C);
        let mut it = Chunk::new(b"mhit", 0x9C);
        let mut od = Chunk::new(b"mhod", 0x18);
        od.body = Body::Raw(vec![1, 2, 3, 4]);
        it.children_mut().push(od);
        lt.children_mut().push(it);
        sd.children_mut().push(lt);
        root.children_mut().push(sd);
        let bytes = root.serialize();
        let parsed = Chunk::parse(&bytes).unwrap();
        assert_eq!(parsed.serialize(), bytes);
        assert_eq!(parsed.children()[0].children()[0].children().len(), 1);
    }
}
