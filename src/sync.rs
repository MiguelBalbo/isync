//! Background engine: a worker thread that syncs files / imports CDs / deletes
//! tracks, plus a watcher that notices iPods and audio CDs coming and going.
//!
//! Syncing runs as a pipeline so the slow parts overlap:
//!   reader (sequential, CD drives hate seeking) → N converters → iPod copier.

use crate::cd::{self, AudioCd};
use crate::config::Settings;
use crate::ipod::itunesdb::{ItunesDb, TrackInfo};
use crate::ipod::{device, ReadyTrack, Session};
use crate::media::transcode::Cancelled;
use crate::media::{self, metadata::Meta};
use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum JobStatus {
    Waiting,
    Working(&'static str),
    Done,
    Skipped(String),
    Failed(String),
    Cancelled,
}

impl JobStatus {
    fn finished(&self) -> bool {
        !matches!(self, JobStatus::Waiting | JobStatus::Working(_))
    }
}

#[derive(Clone, Debug)]
pub struct Job {
    pub label: String,
    pub status: JobStatus,
}

#[derive(Clone, Debug, Default)]
pub struct IpodView {
    pub name: String,
    pub model: String,
    pub free: u64,
    pub total: u64,
    pub supported: bool,
}

/// Long files waiting for the user to say whether they are podcasts.
#[derive(Clone, Debug)]
pub struct PodcastQuestion {
    /// (file, display name, duration in seconds, currently marked as podcast)
    pub files: Vec<(PathBuf, String, u32, bool)>,
}

#[derive(Default)]
pub struct State {
    pub ipod: Option<IpodView>,
    pub cd: Option<AudioCd>,
    /// CDs for which the user already answered (or that were auto-imported).
    pub cd_answered: Vec<PathBuf>,
    pub busy: bool,
    pub cancelling: bool,
    pub ejecting: bool,
    pub jobs: Vec<Job>,
    pub message: String,
    /// Tracks on the iPod, for the music manager (None = not loaded).
    pub library: Option<Vec<TrackInfo>>,
    pub library_loading: bool,
    pub podcast_question: Option<PodcastQuestion>,
}

impl State {
    pub fn progress(&self) -> (usize, usize) {
        let done = self.jobs.iter().filter(|j| j.status.finished()).count();
        (done, self.jobs.len())
    }
    pub fn cd_prompt(&self) -> Option<&AudioCd> {
        self.cd.as_ref().filter(|c| !self.cd_answered.contains(&c.mount))
    }
}

pub enum Command {
    SyncFiles(Vec<PathBuf>),
    ImportCd(AudioCd),
    DeleteTracks(HashSet<u64>),
}

pub type Notify = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub struct Engine {
    pub state: Arc<Mutex<State>>,
    pub settings: Arc<RwLock<Settings>>,
    tx: Sender<Command>,
    cancel: Arc<AtomicBool>,
    answer: (Sender<Option<HashSet<PathBuf>>>, Receiver<Option<HashSet<PathBuf>>>),
    notify: Arc<Mutex<Vec<Notify>>>,
}

impl Engine {
    pub fn start(settings: Settings) -> Engine {
        let (tx, rx) = unbounded();
        let engine = Engine {
            state: Arc::new(Mutex::new(State::default())),
            settings: Arc::new(RwLock::new(settings)),
            tx,
            cancel: Arc::new(AtomicBool::new(false)),
            answer: bounded(1),
            notify: Arc::new(Mutex::new(Vec::new())),
        };
        let worker = engine.clone();
        std::thread::Builder::new().name("isync-worker".into()).spawn(move || worker.run(rx)).unwrap();
        let watcher = engine.clone();
        std::thread::Builder::new().name("isync-watch".into()).spawn(move || watcher.watch()).unwrap();
        engine
    }

    pub fn on_change(&self, f: Notify) {
        self.notify.lock().unwrap().push(f);
    }

    fn changed(&self) {
        let list = self.notify.lock().unwrap().clone();
        for f in list {
            f();
        }
    }

    pub fn sync_files(&self, files: Vec<PathBuf>) {
        if !files.is_empty() {
            let _ = self.tx.send(Command::SyncFiles(files));
        }
    }

    pub fn import_cd(&self, cd: AudioCd) {
        self.answer_cd(&cd);
        let _ = self.tx.send(Command::ImportCd(cd));
    }

    pub fn delete_tracks(&self, dbids: HashSet<u64>) {
        log::info!("excluir {} faixa(s) solicitado", dbids.len());
        if !dbids.is_empty() {
            let _ = self.tx.send(Command::DeleteTracks(dbids));
        }
    }

    /// Stop the running sync/import (and drop anything queued behind it).
    /// Tracks already copied are kept and registered on the iPod.
    pub fn cancel(&self) {
        let mut s = self.state.lock().unwrap();
        if s.busy {
            s.cancelling = true;
            s.message = "Cancelando…".into();
            self.cancel.store(true, Ordering::SeqCst);
        }
        drop(s);
        self.changed();
    }

    /// Answer the podcast question: `Some(podcast files)` or `None` to abort the sync.
    pub fn answer_podcasts(&self, podcasts: Option<HashSet<PathBuf>>) {
        self.state.lock().unwrap().podcast_question = None;
        let _ = self.answer.0.try_send(podcasts);
        self.changed();
    }

    pub fn answer_cd(&self, cd: &AudioCd) {
        let mut s = self.state.lock().unwrap();
        if !s.cd_answered.contains(&cd.mount) {
            s.cd_answered.push(cd.mount.clone());
        }
        drop(s);
        self.changed();
    }

    pub fn clear_finished(&self) {
        let mut s = self.state.lock().unwrap();
        if !s.busy {
            s.jobs.clear();
            s.message.clear();
        }
        drop(s);
        self.changed();
    }

    /// Read the iPod's track list in the background for the music manager.
    pub fn load_library(&self) {
        {
            let mut s = self.state.lock().unwrap();
            if s.library_loading {
                return;
            }
            s.library_loading = true;
        }
        self.changed();
        let me = self.clone();
        std::thread::spawn(move || {
            let model = me.settings.read().unwrap().model_override.clone();
            let tracks = device::find_ipod(&model).map(|ipod| {
                let path = ipod.control().join("iTunes/iTunesDB");
                if path.exists() {
                    ItunesDb::load(&path).map(|db| db.tracks()).unwrap_or_else(|e| {
                        log::warn!("iTunesDB ilegível: {e:#}");
                        Vec::new()
                    })
                } else {
                    Vec::new()
                }
            });
            let mut s = me.state.lock().unwrap();
            s.library = tracks;
            s.library_loading = false;
            drop(s);
            me.changed();
        });
    }

    pub fn eject_ipod(&self) {
        let model = self.settings.read().unwrap().model_override.clone();
        {
            let mut s = self.state.lock().unwrap();
            if s.busy || s.ejecting {
                return;
            }
            s.ejecting = true;
            s.message = "Ejetando o iPod…".into();
        }
        self.changed();
        let me = self.clone();
        std::thread::spawn(move || {
            let msg = match device::find_ipod(&model) {
                Some(ipod) => {
                    unsafe { libc::sync() };
                    if device::eject(&ipod.mount) {
                        format!("“{}” foi ejetado — já pode desconectar.", ipod.name)
                    } else {
                        "Não foi possível ejetar o iPod (algum app está usando o disco?).".into()
                    }
                }
                None => "Nenhum iPod conectado.".into(),
            };
            let mut s = me.state.lock().unwrap();
            s.ejecting = false;
            s.library = None;
            s.message = msg;
            drop(s);
            me.changed();
        });
    }

    fn set_message(&self, msg: impl Into<String>) {
        self.state.lock().unwrap().message = msg.into();
        self.changed();
    }

    fn set_job(&self, i: usize, status: JobStatus) {
        if let Some(j) = self.state.lock().unwrap().jobs.get_mut(i) {
            j.status = status;
        }
        self.changed();
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    // ---------------------------------------------------------------- watcher

    fn watch(self) {
        loop {
            let model_override = self.settings.read().unwrap().model_override.clone();
            let ipod = device::find_ipod(&model_override).map(|i| IpodView {
                name: i.name.clone(),
                model: i.model.name.to_string(),
                free: i.free_bytes,
                total: i.total_bytes,
                supported: i.model.checksum != device::Checksum::Unsupported,
            });
            let cd = cd::find_audio_cds().into_iter().next();
            let mut new_cd = None;
            let changed = {
                let mut s = self.state.lock().unwrap();
                let before = (s.ipod.as_ref().map(|i| (i.name.clone(), i.free)), s.cd.clone());
                if cd != s.cd {
                    if let Some(c) = &cd {
                        if !s.cd_answered.contains(&c.mount) {
                            new_cd = Some(c.clone());
                        }
                    } else {
                        s.cd_answered.clear();
                    }
                    s.cd = cd.clone();
                }
                if ipod.is_none() {
                    s.library = None;
                }
                s.ipod = ipod;
                before != (s.ipod.as_ref().map(|i| (i.name.clone(), i.free)), s.cd.clone())
            };
            if let Some(c) = new_cd {
                let settings = self.settings.read().unwrap().clone();
                if settings.auto_import_cd {
                    notify(&settings, "CD detectado", &format!("Importando “{}” para o iPod automaticamente…", c.name));
                    self.import_cd(c);
                } else {
                    notify(&settings, "CD detectado", &format!("“{}” — abra o iSync para importar para o iPod.", c.name));
                }
            }
            if changed {
                self.changed();
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    // ---------------------------------------------------------------- worker

    fn run(self, rx: Receiver<Command>) {
        while let Ok(cmd) = rx.recv() {
            {
                let mut s = self.state.lock().unwrap();
                s.busy = true;
                if s.jobs.iter().all(|j| j.status.finished()) {
                    s.jobs.clear();
                }
            }
            self.changed();
            let is_delete = matches!(cmd, Command::DeleteTracks(_));
            let result = match cmd {
                Command::SyncFiles(files) => {
                    let files = media::expand(&files);
                    match self.ask_podcasts(&files) {
                        Some(podcasts) => {
                            let items = files
                                .into_iter()
                                .map(|f| {
                                    let meta = podcasts.contains(&f).then(|| Meta { podcast: true, ..Default::default() });
                                    (f, meta)
                                })
                                .collect();
                            self.sync(items, None)
                        }
                        None => Ok("Sincronização cancelada.".into()),
                    }
                }
                Command::ImportCd(cd) => self.import(cd),
                Command::DeleteTracks(ids) => self.delete(ids),
            };
            let settings = self.settings.read().unwrap().clone();
            let was_cancelled = self.cancel.swap(false, Ordering::SeqCst);
            if was_cancelled {
                // drop syncs/imports queued behind the cancelled one
                let rest: Vec<Command> = rx.try_iter().collect();
                for c in rest {
                    if let Command::DeleteTracks(ids) = c {
                        let _ = self.tx.send(Command::DeleteTracks(ids));
                    }
                }
            }
            match result {
                Ok(msg) => {
                    if !is_delete {
                        notify(&settings, "iSync", &msg);
                    }
                    self.set_message(msg);
                }
                Err(e) => {
                    let msg = format!("Erro: {e:#}");
                    notify(&settings, "iSync — falha", &msg);
                    self.set_message(msg);
                }
            }
            {
                let mut s = self.state.lock().unwrap();
                s.busy = false;
                s.cancelling = false;
                for j in s.jobs.iter_mut().filter(|j| !j.status.finished()) {
                    j.status = JobStatus::Cancelled;
                }
            }
            self.changed();
            if self.state.lock().unwrap().library.is_some() || is_delete {
                self.load_library();
            }
        }
    }

    /// If some files are long, ask the user which ones are podcasts. Returns
    /// the podcast set, or None when the user (or a cancel) aborted.
    fn ask_podcasts(&self, files: &[PathBuf]) -> Option<HashSet<PathBuf>> {
        let settings = self.settings.read().unwrap().clone();
        if !settings.ask_podcast {
            return Some(HashSet::new());
        }
        let limit = settings.podcast_minutes.max(1) * 60;
        self.set_message("Analisando a duração dos arquivos…");
        let long: Vec<(PathBuf, String, u32, bool)> = files
            .iter()
            .filter_map(|f| {
                let secs = media::duration_secs(f);
                (secs >= limit).then(|| {
                    let name = f.file_stem().unwrap_or_default().to_string_lossy().to_string();
                    (f.clone(), name, secs, true)
                })
            })
            .collect();
        self.set_message("");
        if long.is_empty() {
            return Some(HashSet::new());
        }
        while self.answer.1.try_recv().is_ok() {}
        self.state.lock().unwrap().podcast_question = Some(PodcastQuestion { files: long });
        self.changed();
        notify(
            &settings,
            "iSync",
            &format!("Alguns áudios têm mais de {} minutos — são podcasts?", settings.podcast_minutes),
        );
        loop {
            match self.answer.1.recv_timeout(Duration::from_millis(200)) {
                Ok(answer) => return answer,
                Err(_) if self.cancelled() => {
                    self.state.lock().unwrap().podcast_question = None;
                    return None;
                }
                Err(_) => {}
            }
        }
    }

    fn delete(&self, ids: HashSet<u64>) -> anyhow::Result<String> {
        log::info!("worker: excluindo {:?}", ids);
        let settings = self.settings.read().unwrap().clone();
        let ipod = device::find_ipod(&settings.model_override).ok_or_else(|| anyhow::anyhow!("nenhum iPod conectado"))?;
        self.set_message(format!("Excluindo {} música(s) do iPod…", ids.len()));
        let mut session = Session::open(ipod)?;
        let n = session.delete(&ids);
        session.commit()?;
        Ok(format!("{n} música(s) excluída(s) do iPod."))
    }

    fn import(&self, cd: AudioCd) -> anyhow::Result<String> {
        let tracks = cd::track_files(&cd);
        if tracks.is_empty() {
            anyhow::bail!("nenhuma faixa de áudio encontrada no CD");
        }
        self.set_message(format!("Identificando o CD “{}” no MusicBrainz…", cd.name));
        let online = self.settings.read().unwrap().fetch_online_metadata;
        let metas = cd::lookup(&cd, tracks.len(), online);
        if self.cancelled() {
            return Ok("Importação cancelada.".into());
        }
        let items = tracks.into_iter().zip(metas).map(|((_, path), m)| (path, Some(m))).collect();
        let msg = self.sync(items, Some(&cd))?;
        if !self.cancelled() && self.settings.read().unwrap().eject_cd_after_import {
            if !cd::eject(&cd) {
                log::warn!("não foi possível ejetar o CD");
            }
        }
        Ok(msg)
    }

    fn sync(&self, items: Vec<(PathBuf, Option<Meta>)>, cd: Option<&AudioCd>) -> anyhow::Result<String> {
        if items.is_empty() {
            anyhow::bail!("nenhum arquivo de áudio reconhecido");
        }
        let settings = self.settings.read().unwrap().clone();
        let base = {
            let mut s = self.state.lock().unwrap();
            let base = s.jobs.len();
            for (path, meta) in &items {
                let label = match meta {
                    Some(m) if !m.title.is_empty() => format!("{}. {} — {}", m.track_number, m.artist, m.title),
                    _ => path.file_name().unwrap_or_default().to_string_lossy().to_string(),
                };
                s.jobs.push(Job { label, status: JobStatus::Waiting });
            }
            base
        };
        self.changed();

        let ipod = device::find_ipod(&settings.model_override)
            .ok_or_else(|| anyhow::anyhow!("nenhum iPod conectado — conecte-o em modo disco e tente novamente"))?;
        let mount = ipod.mount.clone();
        let mut session = Session::open(ipod)?;
        let alac_ok = session.ipod.model.alac;
        let source = cd.map(|c| format!(" do CD “{}”", c.name)).unwrap_or_default();
        self.set_message(format!("Sincronizando{source} com {}…", session.ipod.name));

        let from_cd_items = cd.is_some();
        // Skip duplicates before spending time reading/converting them.
        let mut skip = HashSet::new();
        if settings.skip_duplicates {
            for (i, (path, meta)) in items.iter().enumerate() {
                let m = match meta {
                    Some(m) if from_cd_items => m.clone(),
                    _ => {
                        let mut m = media::metadata::read(path);
                        if let Some(o) = meta {
                            media::merge(&mut m, o);
                        }
                        media::metadata::fill_defaults(&mut m, path);
                        m
                    }
                };
                if session.is_duplicate(&m.title, &m.artist, &m.album) {
                    skip.insert(i);
                    self.set_job(base + i, JobStatus::Skipped("já está no iPod".into()));
                }
            }
        }

        let from_cd = cd.is_some();
        let workers = std::env::var("ISYNC_WORKERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 4));
        let (ok, failed) = std::thread::scope(|sc| {
            let (work_tx, work_rx) = bounded::<(usize, PathBuf, Option<Meta>, bool)>(workers + 2);
            let (done_tx, done_rx) = unbounded::<(usize, anyhow::Result<ReadyTrack>)>();

            // Stage 1: read sequentially (rip CD tracks to a local temp file).
            let reader_done = done_tx.clone();
            let items_ref = &items;
            let skip_ref = &skip;
            sc.spawn(move || {
                for (i, (path, meta)) in items_ref.iter().enumerate() {
                    if self.cancelled() {
                        break;
                    }
                    if skip_ref.contains(&i) {
                        continue;
                    }
                    if from_cd {
                        self.set_job(base + i, JobStatus::Working("Lendo do CD"));
                        match rip(path, &self.cancel) {
                            Ok(local) => {
                                let _ = work_tx.send((i, local, meta.clone(), true));
                            }
                            Err(e) => {
                                let _ = reader_done.send((i, Err(e)));
                            }
                        }
                    } else {
                        let _ = work_tx.send((i, path.clone(), meta.clone(), false));
                    }
                }
            });

            // Stage 2: convert in parallel.
            for _ in 0..workers {
                let rx = work_rx.clone();
                let tx = done_tx.clone();
                let settings = &settings;
                sc.spawn(move || {
                    for (i, path, meta, temp) in rx.iter() {
                        let r = if self.cancelled() {
                            Err(Cancelled.into())
                        } else {
                            self.set_job(base + i, JobStatus::Working("Convertendo"));
                            media::prepare(&path, meta.as_ref(), settings, alac_ok, &self.cancel)
                        };
                        if temp {
                            let _ = std::fs::remove_file(&path);
                        }
                        let _ = tx.send((i, r));
                    }
                });
            }
            drop(work_rx);
            drop(done_tx);

            // Stage 3: copy to the iPod in the original order.
            let (mut ok, mut failed) = (0usize, 0usize);
            let mut pending: BTreeMap<usize, anyhow::Result<ReadyTrack>> = BTreeMap::new();
            let mut next = 0usize;
            for (i, r) in done_rx.iter() {
                pending.insert(i, r);
                loop {
                    while skip.contains(&next) {
                        next += 1;
                    }
                    let Some(r) = pending.remove(&next) else { break };
                    let idx = base + next;
                    next += 1;
                    match r {
                        Ok(ready) => {
                            if self.cancelled() {
                                let _ = std::fs::remove_file(&ready.file);
                                self.set_job(idx, JobStatus::Cancelled);
                                continue;
                            }
                            if let Some(j) = self.state.lock().unwrap().jobs.get_mut(idx) {
                                j.label = format!("{} — {}", ready.meta.artist, ready.meta.title);
                            }
                            self.set_job(idx, JobStatus::Working("Copiando para o iPod"));
                            let res = session.add(&ready);
                            let _ = std::fs::remove_file(&ready.file);
                            match res {
                                Ok(()) => {
                                    ok += 1;
                                    self.set_job(idx, JobStatus::Done);
                                }
                                Err(e) => {
                                    failed += 1;
                                    self.set_job(idx, JobStatus::Failed(format!("{e:#}")));
                                }
                            }
                        }
                        Err(e) if e.is::<Cancelled>() => self.set_job(idx, JobStatus::Cancelled),
                        Err(e) => {
                            failed += 1;
                            self.set_job(idx, JobStatus::Failed(format!("{e:#}")));
                        }
                    }
                }
            }
            // Results that arrived out of order after a cancel.
            for (i, r) in pending {
                if let Ok(ready) = r {
                    let _ = std::fs::remove_file(&ready.file);
                }
                self.set_job(base + i, JobStatus::Cancelled);
            }
            (ok, failed)
        });

        self.set_message("Gravando banco de dados do iPod…");
        session.commit()?;
        let cancelled = self.cancelled();
        if settings.eject_ipod_after_sync && ok > 0 && !cancelled {
            device::eject(&mount);
        }
        let mut msg = if cancelled {
            format!("Cancelado — {ok} item(ns) já copiado(s){source} foram mantidos")
        } else {
            format!("{ok} item(ns) sincronizado(s){source}")
        };
        if !skip.is_empty() {
            msg.push_str(&format!(", {} já existia(m)", skip.len()));
        }
        if failed > 0 {
            msg.push_str(&format!(", {failed} com erro"));
        }
        Ok(msg + ".")
    }
}

/// Copy a CD track to local disk with large sequential reads.
fn rip(path: &Path, cancel: &AtomicBool) -> anyhow::Result<PathBuf> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("aiff");
    let out = media::temp_dir().join(format!("cd-{}.{ext}", rand::random::<u32>()));
    let mut src = std::fs::File::open(path)?;
    let mut dst = std::fs::File::create(&out)?;
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(dst);
            let _ = std::fs::remove_file(&out);
            return Err(Cancelled.into());
        }
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])?;
    }
    Ok(out)
}

pub fn notify(settings: &Settings, title: &str, body: &str) {
    if !settings.notifications {
        return;
    }
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!("display notification \"{}\" with title \"{}\"", esc(body), esc(title));
    let _ = std::process::Command::new("/usr/bin/osascript").args(["-e", &script]).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn fake_ipod(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("isync-engine-{name}-{}", rand::random::<u32>()));
        std::fs::create_dir_all(root.join("iPod_Control/iTunes")).unwrap();
        root
    }

    fn make_tracks(dir: &Path, n: usize, secs: u32) -> Vec<PathBuf> {
        let ffmpeg = media::transcode::ffmpeg().unwrap();
        (0..n)
            .map(|i| {
                let tag = dir.file_name().unwrap().to_string_lossy().to_string();
                let p = dir.join(format!("{:02} faixa {tag} {i}.aiff", i + 1));
                std::process::Command::new(ffmpeg)
                    .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i"])
                    .arg(format!("sine=frequency={}:duration={secs}", 300 + i * 50))
                    .args(["-ac", "2", "-ar", "44100"])
                    .arg(&p)
                    .status()
                    .unwrap();
                p
            })
            .collect()
    }

    fn wait_idle(e: &Engine) {
        std::thread::sleep(Duration::from_millis(300));
        while e.state.lock().unwrap().busy {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Engine pipeline + cancel against a fake iPod folder (one test: it uses an env var).
    #[test]
    fn engine_sync_and_cancel() {
        if media::transcode::ffmpeg().is_none() {
            return;
        }
        let root = fake_ipod("a");
        unsafe { std::env::set_var("ISYNC_IPOD_MOUNT", &root) };
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let files = make_tracks(&src, 6, 20);
        let mut settings = Settings::default();
        settings.fetch_online_metadata = false;
        settings.notifications = false;
        settings.model_override = "video".into();
        let e = Engine::start(settings);

        let t = Instant::now();
        e.sync_files(files.clone());
        wait_idle(&e);
        println!("6 faixas de 20s em {:?}: {}", t.elapsed(), e.state.lock().unwrap().message);
        let db = ItunesDb::load(&root.join("iPod_Control/iTunes/iTunesDB")).unwrap();
        assert_eq!(db.tracks().len(), 6);

        // Cancel shortly after starting a second batch: the worker must stop early
        // and keep the DB consistent with the files actually copied.
        let dir2 = root.join("src2");
        std::fs::create_dir_all(&dir2).unwrap();
        let files2 = make_tracks(&dir2, 8, 60);
        e.sync_files(files2);
        std::thread::sleep(Duration::from_millis(400));
        e.cancel();
        let t = Instant::now();
        wait_idle(&e);
        let s = e.state.lock().unwrap();
        println!("cancelado em {:?}: {}", t.elapsed(), s.message);
        assert!(s.message.starts_with("Cancelado"), "{}", s.message);
        assert!(s.jobs.iter().any(|j| j.status == JobStatus::Cancelled));
        drop(s);
        let db = ItunesDb::load(&root.join("iPod_Control/iTunes/iTunesDB")).unwrap();
        let n_files = walkdir::WalkDir::new(root.join("iPod_Control/Music")).into_iter().flatten().filter(|f| f.file_type().is_file()).count();
        assert_eq!(db.tracks().len(), n_files);
        assert!(db.tracks().len() < 14);

        // Bulk delete through the engine
        let ids: HashSet<u64> = db.tracks().iter().take(3).map(|t| t.dbid).collect();
        e.delete_tracks(ids);
        wait_idle(&e);
        let db2 = ItunesDb::load(&root.join("iPod_Control/iTunes/iTunesDB")).unwrap();
        assert_eq!(db2.tracks().len(), db.tracks().len() - 3);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `cargo test --release bench_pipeline -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_pipeline() {
        let src = fake_ipod("bench-src");
        let files = make_tracks(&src, 12, 240);
        for workers in ["1", "4"] {
            let root = fake_ipod("bench");
            unsafe {
                std::env::set_var("ISYNC_IPOD_MOUNT", &root);
                std::env::set_var("ISYNC_WORKERS", workers);
            }
            let mut settings = Settings::default();
            settings.fetch_online_metadata = false;
            settings.notifications = false;
            settings.model_override = "video".into();
            let e = Engine::start(settings);
            let t = Instant::now();
            e.sync_files(files.clone());
            wait_idle(&e);
            println!("BENCH {workers} conversor(es): 12 faixas de 4 min em {:?}", t.elapsed());
            let _ = std::fs::remove_dir_all(&root);
        }
        let _ = std::fs::remove_dir_all(&src);
    }
}
