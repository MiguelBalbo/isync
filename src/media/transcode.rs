//! Audio conversion through ffmpeg/ffprobe.

use crate::config::{FormatKind, Settings};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

fn find_tool(name: &str) -> Option<PathBuf> {
    for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        let p = Path::new(dir).join(name);
        if p.exists() {
            return Some(p);
        }
    }
    let out = Command::new("/usr/bin/which").arg(name).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then(|| PathBuf::from(s))
}

pub fn ffmpeg() -> Option<&'static PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| find_tool("ffmpeg")).as_ref()
}

fn ffprobe() -> Option<&'static PathBuf> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| find_tool("ffprobe")).as_ref()
}

fn has_encoder(name: &str) -> bool {
    static ENC: OnceLock<String> = OnceLock::new();
    let list = ENC.get_or_init(|| {
        ffmpeg()
            .and_then(|f| Command::new(f).args(["-hide_banner", "-encoders"]).output().ok())
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default()
    });
    list.lines().any(|l| l.split_whitespace().nth(1) == Some(name))
}

#[derive(Clone, Debug, Default)]
pub struct Probe {
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub bitrate_kbps: u32,
    pub duration_ms: u32,
}

pub fn probe(path: &Path) -> Result<Probe> {
    let ffprobe = ffprobe().context("ffprobe não encontrado (instale com: brew install ffmpeg)")?;
    let out = Command::new(ffprobe)
        .args(["-v", "error", "-select_streams", "a:0", "-show_entries"])
        .arg("stream=codec_name,sample_rate,channels,bit_rate:format=duration,bit_rate")
        .args(["-of", "json"])
        .arg(path)
        .output()?;
    if !out.status.success() {
        bail!("arquivo de áudio ilegível: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let stream = v["streams"].get(0).context("nenhuma faixa de áudio encontrada")?;
    let num = |x: &serde_json::Value| -> f64 {
        x.as_str().and_then(|s| s.parse().ok()).or_else(|| x.as_f64()).unwrap_or(0.0)
    };
    let bitrate = {
        let b = num(&stream["bit_rate"]);
        if b > 0.0 { b } else { num(&v["format"]["bit_rate"]) }
    };
    Ok(Probe {
        codec: stream["codec_name"].as_str().unwrap_or("").to_string(),
        sample_rate: num(&stream["sample_rate"]) as u32,
        channels: stream["channels"].as_u64().unwrap_or(2) as u32,
        bitrate_kbps: (bitrate / 1000.0).round() as u32,
        duration_ms: (num(&v["format"]["duration"]) * 1000.0).round() as u32,
    })
}

/// Can the iPod play this file as is?
fn ipod_compatible(p: &Probe, ext: &str, alac_ok: bool) -> bool {
    if p.sample_rate > 48_000 || p.channels > 2 {
        return false;
    }
    match ext {
        "mp3" => p.codec == "mp3",
        "m4a" | "m4b" | "mp4" | "aac" => p.codec == "aac" || (p.codec == "alac" && alac_ok),
        "wav" => p.codec.starts_with("pcm_s16"),
        "aif" | "aiff" => p.codec.starts_with("pcm_s16"),
        _ => false,
    }
}

/// Convert (or copy) `input` into `out_dir`; returns the produced file and its extension.
pub fn convert(
    input: &Path,
    out_dir: &Path,
    settings: &Settings,
    alac_ok: bool,
    podcast: bool,
    cancel: &AtomicBool,
) -> Result<(PathBuf, String)> {
    let ffmpeg = ffmpeg().context("ffmpeg não encontrado (instale com: brew install ffmpeg)")?;
    let p = probe(input)?;
    let in_ext = input.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let stem = format!("track-{}", rand::random::<u32>());

    // Podcasts (spoken word) get their own compact AAC format unless set to "same as music".
    let spoken = podcast && settings.podcast_bitrate > 0;
    let mono = spoken && settings.podcast_mono;
    let mut kind = if spoken { FormatKind::Aac } else { settings.format };
    if kind == FormatKind::Alac && !alac_ok {
        kind = FormatKind::Aac;
    }
    let bitrate = if spoken { settings.podcast_bitrate.clamp(32, 128) } else { settings.bitrate_kbps.clamp(96, 320) };
    let passthrough = ipod_compatible(&p, &in_ext, alac_ok)
        && if spoken {
            // Keep an already-small MP3/AAC episode as is; re-encode bigger ones to save space.
            matches!(p.codec.as_str(), "aac" | "mp3")
                && p.bitrate_kbps > 0
                && p.bitrate_kbps <= bitrate + 16
                && (!mono || p.channels == 1)
        } else {
            // Never re-encode a lossy file into the same lossy codec.
            match kind {
                FormatKind::Original => true,
                FormatKind::Aac => p.codec == "aac",
                FormatKind::Mp3 => p.codec == "mp3",
                FormatKind::Alac => p.codec == "alac",
            }
        };
    if passthrough {
        let ext = match in_ext.as_str() {
            "mp4" | "aac" => "m4a".to_string(),
            "aiff" => "aif".to_string(),
            e => e.to_string(),
        };
        let out = out_dir.join(format!("{stem}.{ext}"));
        if in_ext == "aac" {
            // raw ADTS → remux into MP4 container
            run(
                Command::new(ffmpeg)
                    .args(["-hide_banner", "-nostdin", "-y", "-i"])
                    .arg(input)
                    .args(["-map", "0:a:0", "-c:a", "copy", "-map_metadata", "-1"])
                    .arg(&out),
                cancel,
            )?;
        } else {
            std::fs::copy(input, &out)?;
        }
        return Ok((out, ext));
    }

    let (ext, codec_args): (&str, Vec<String>) = match kind {
        FormatKind::Mp3 => (
            "mp3",
            vec!["-c:a".into(), "libmp3lame".into(), "-b:a".into(), format!("{bitrate}k"), "-id3v2_version".into(), "3".into()],
        ),
        FormatKind::Alac => ("m4a", vec!["-c:a".into(), "alac".into(), "-sample_fmt".into(), "s16p".into()]),
        FormatKind::Aac | FormatKind::Original => {
            let enc = if has_encoder("aac_at") { "aac_at" } else { "aac" };
            ("m4a", vec!["-c:a".into(), enc.into(), "-b:a".into(), format!("{bitrate}k")])
        }
    };
    let out = out_dir.join(format!("{stem}.{ext}"));
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i"])
        .arg(input)
        .args(["-map", "0:a:0", "-vn", "-map_metadata", "-1"])
        .args(&codec_args);
    if p.sample_rate > 48_000 || p.sample_rate == 0 {
        cmd.args(["-ar", "44100"]);
    }
    if mono {
        cmd.args(["-ac", "1"]);
    } else if p.channels > 2 {
        cmd.args(["-ac", "2"]);
    }
    if ext == "m4a" {
        cmd.args(["-movflags", "+faststart"]);
    }
    cmd.arg(&out);
    run(&mut cmd, cancel)?;
    Ok((out, ext.to_string()))
}

pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelado")
    }
}
impl std::fmt::Debug for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelado")
    }
}
impl std::error::Error for Cancelled {}

/// Run ffmpeg, killing it as soon as `cancel` is set.
fn run(cmd: &mut Command, cancel: &AtomicBool) -> Result<()> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(e) = stderr.as_mut() {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Cancelled.into());
        }
        if let Some(st) = child.try_wait()? {
            break st;
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    };
    let err = reader.join().unwrap_or_default();
    if !status.success() {
        bail!("falha na conversão: {}", err.lines().last().unwrap_or("erro desconhecido"));
    }
    Ok(())
}
