//! iPod discovery on macOS: mount point, model, FireWire GUID and capabilities.

use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checksum {
    None,
    Hash58,
    /// nano 5G/6G/7G use HASH72/HASHAB + SQLite databases — not supported.
    Unsupported,
}

#[derive(Clone, Copy, Debug)]
pub struct ArtFormat {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub row_bytes: u32,
}

impl ArtFormat {
    pub const fn new(id: u32, width: u32, height: u32, row_bytes: u32) -> Self {
        ArtFormat { id, width, height, row_bytes }
    }
    pub fn frame_size(&self) -> usize {
        (self.row_bytes * self.height) as usize
    }
}

#[derive(Clone, Debug)]
pub struct Model {
    pub name: &'static str,
    pub checksum: Checksum,
    pub db_version: u32,
    pub art: &'static [ArtFormat],
    pub music_dirs: u32,
    pub alac: bool,
}

const F1055: ArtFormat = ArtFormat::new(1055, 128, 128, 256);
const F1060: ArtFormat = ArtFormat::new(1060, 320, 320, 640);
const F1061: ArtFormat = ArtFormat::new(1061, 55, 55, 112);
const F1068: ArtFormat = ArtFormat::new(1068, 128, 128, 256);
const F1028: ArtFormat = ArtFormat::new(1028, 100, 100, 200);
const F1029: ArtFormat = ArtFormat::new(1029, 200, 200, 400);
const F1027: ArtFormat = ArtFormat::new(1027, 100, 100, 200);
const F1031: ArtFormat = ArtFormat::new(1031, 42, 42, 84);
const F1016: ArtFormat = ArtFormat::new(1016, 140, 140, 280);
const F1017: ArtFormat = ArtFormat::new(1017, 56, 56, 112);
const F1071: ArtFormat = ArtFormat::new(1071, 240, 240, 480);
const F1074: ArtFormat = ArtFormat::new(1074, 50, 50, 100);
const F1078: ArtFormat = ArtFormat::new(1078, 80, 80, 160);
const F1084: ArtFormat = ArtFormat::new(1084, 240, 240, 480);

pub const MODEL_KEYS: &[(&str, &str)] = &[
    ("auto", "Detectar automaticamente"),
    ("classic", "iPod Classic (6ª/7ª geração)"),
    ("video", "iPod Video (5ª geração)"),
    ("nano3", "iPod nano 3ª geração"),
    ("nano4", "iPod nano 4ª geração"),
    ("nano12", "iPod nano 1ª/2ª geração"),
    ("photo", "iPod Photo / 4ª geração colorido"),
    ("mini", "iPod mini"),
    ("old", "iPod 1ª–4ª geração (monocromático)"),
];

pub fn model_by_key(key: &str) -> Option<Model> {
    let m = |name, checksum, db_version, art, music_dirs, alac| Model {
        name,
        checksum,
        db_version,
        art,
        music_dirs,
        alac,
    };
    Some(match key {
        "classic" => m("iPod Classic", Checksum::Hash58, 0x30, &[F1055, F1060, F1061, F1068][..], 50, true),
        "nano3" => m("iPod nano 3G", Checksum::Hash58, 0x30, &[F1061, F1055, F1068, F1060][..], 20, true),
        "nano4" => m("iPod nano 4G", Checksum::Hash58, 0x30, &[F1055, F1068, F1071, F1074, F1078, F1084][..], 20, true),
        "video" => m("iPod Video", Checksum::None, 0x30, &[F1028, F1029][..], 20, true),
        "nano12" => m("iPod nano 1G/2G", Checksum::None, 0x13, &[F1031, F1027][..], 14, true),
        "photo" => m("iPod Photo", Checksum::None, 0x13, &[F1017, F1016][..], 20, true),
        "mini" => m("iPod mini", Checksum::None, 0x13, &[][..], 6, true),
        "old" => m("iPod", Checksum::None, 0x13, &[][..], 20, false),
        "nano5" => m("iPod nano 5G", Checksum::Unsupported, 0x30, &[][..], 14, true),
        "nano6" => m("iPod nano 6G", Checksum::Unsupported, 0x30, &[][..], 20, true),
        "nano7" => m("iPod nano 7G", Checksum::Unsupported, 0x30, &[][..], 20, true),
        _ => return None,
    })
}

fn key_for_usb_product(pid: u32) -> Option<&'static str> {
    Some(match pid {
        0x1261 => "classic",
        0x1262 => "nano3",
        0x1263 => "nano4",
        0x1265 => "nano5",
        0x1266 => "nano6",
        0x1267 => "nano7",
        0x1209 => "video",
        0x120A | 0x1260 => "nano12",
        0x1204 => "photo",
        0x1205 => "mini",
        0x1201 | 0x1203 => "old",
        _ => return None,
    })
}

#[derive(Clone, Debug)]
pub struct Ipod {
    pub mount: PathBuf,
    pub name: String,
    pub model: Model,
    pub guid: Option<[u8; 8]>,
    pub free_bytes: u64,
    pub total_bytes: u64,
}

impl Ipod {
    pub fn control(&self) -> PathBuf {
        self.mount.join("iPod_Control")
    }
}

/// Find the first mounted iPod in disk mode.
pub fn find_ipod(model_override: &str) -> Option<Ipod> {
    // Debug/testing: point iSync at any folder containing iPod_Control.
    if let Ok(dir) = std::env::var("ISYNC_IPOD_MOUNT") {
        let mount = PathBuf::from(dir);
        return mount.join("iPod_Control").is_dir().then(|| inspect(&mount, model_override));
    }
    let entries = std::fs::read_dir("/Volumes").ok()?;
    for e in entries.flatten() {
        let mount = e.path();
        if mount.join("iPod_Control").is_dir() {
            return Some(inspect(&mount, model_override));
        }
    }
    None
}

fn inspect(mount: &Path, model_override: &str) -> Ipod {
    let sysinfo = read_sysinfo(mount);
    let usb = usb_ipod();
    let mut guid = sysinfo
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("FirewireGuid"))
        .and_then(|(_, v)| super::hash58::parse_guid(v));
    if guid.is_none() {
        guid = sysinfo_extended_guid(mount);
    }
    if guid.is_none() {
        guid = usb.as_ref().and_then(|(_, serial)| super::hash58::parse_guid(serial));
    }
    let mut key = if model_override != "auto" { Some(model_override.to_string()) } else { None };
    if key.is_none() {
        key = usb.as_ref().and_then(|(pid, _)| key_for_usb_product(*pid)).map(String::from);
    }
    if key.is_none() {
        key = sysinfo
            .iter()
            .find(|(k, _)| k == "ModelNumStr")
            .and_then(|(_, v)| key_for_model_number(v))
            .map(String::from);
    }
    let model = key
        .as_deref()
        .and_then(model_by_key)
        .unwrap_or_else(|| model_by_key("classic").unwrap());
    let (free_bytes, total_bytes) = disk_space(mount);
    Ipod {
        mount: mount.to_path_buf(),
        name: mount.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
        model,
        guid,
        free_bytes,
        total_bytes,
    }
}

fn key_for_model_number(v: &str) -> Option<&'static str> {
    let v = v.trim().trim_start_matches(['x', 'M', 'P']);
    let p = &v.get(0..4)?.to_ascii_uppercase();
    Some(match p.as_str() {
        "B029" | "B150" | "B145" | "B147" | "C293" | "C297" => "classic",
        "A978" | "A980" | "B261" | "B249" | "B253" | "B257" => "nano3",
        "B754" | "B903" | "B905" | "B598" | "B732" | "B735" | "B739" | "B742" | "B745" | "B748" | "B751" | "B907" | "B909" | "B911" | "B918" => "nano4",
        "A002" | "A146" | "A003" | "A147" | "A444" | "A446" | "A448" | "A450" | "A664" => "video",
        _ => return None,
    })
}

fn read_sysinfo(mount: &Path) -> Vec<(String, String)> {
    let path = mount.join("iPod_Control/Device/SysInfo");
    let Ok(text) = std::fs::read_to_string(path) else { return vec![] };
    text.lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            Some((k.trim().to_string(), v.trim().to_string()))
        })
        .collect()
}

fn sysinfo_extended_guid(mount: &Path) -> Option<[u8; 8]> {
    let path = mount.join("iPod_Control/Device/SysInfoExtended");
    let value: plist::Value = plist::from_file(path).ok()?;
    let dict = value.as_dictionary()?;
    let s = dict.get("FireWireGUID")?.as_string()?;
    super::hash58::parse_guid(s)
}

/// Returns (USB product id, serial) of a connected Apple iPod.
fn usb_ipod() -> Option<(u32, String)> {
    let out = Command::new("/usr/sbin/ioreg")
        .args(["-a", "-l", "-r", "-c", "IOUSBHostDevice"])
        .output()
        .ok()?;
    let value: plist::Value = plist::from_bytes(&out.stdout).ok()?;
    let mut found = None;
    walk_usb(&value, &mut found);
    found
}

fn walk_usb(v: &plist::Value, found: &mut Option<(u32, String)>) {
    if found.is_some() {
        return;
    }
    match v {
        plist::Value::Array(a) => a.iter().for_each(|x| walk_usb(x, found)),
        plist::Value::Dictionary(d) => {
            let vendor = d.get("idVendor").and_then(|x| x.as_unsigned_integer());
            let product = d.get("idProduct").and_then(|x| x.as_unsigned_integer());
            if vendor == Some(0x05ac) {
                if let Some(pid) = product {
                    if (0x1200..0x1300).contains(&pid) {
                        let serial = d
                            .get("USB Serial Number")
                            .or_else(|| d.get("kUSBSerialNumberString"))
                            .and_then(|x| x.as_string())
                            .unwrap_or("")
                            .to_string();
                        *found = Some((pid as u32, serial));
                        return;
                    }
                }
            }
            if let Some(children) = d.get("IORegistryEntryChildren") {
                walk_usb(children, found);
            }
        }
        _ => {}
    }
}

pub fn disk_space(path: &Path) -> (u64, u64) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = CString::new(path.as_os_str().as_bytes()) else { return (0, 0) };
    unsafe {
        let mut s: libc::statfs = std::mem::zeroed();
        if libc::statfs(c.as_ptr(), &mut s) == 0 {
            let bs = s.f_bsize as u64;
            return (s.f_bavail as u64 * bs, s.f_blocks as u64 * bs);
        }
    }
    (0, 0)
}

pub fn eject(mount: &Path) -> bool {
    Command::new("/usr/sbin/diskutil")
        .arg("eject")
        .arg(mount)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}
