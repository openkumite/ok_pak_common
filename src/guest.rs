//! The module's side of [`super`]: the host's functions as the traits a builder works with.

use super::{Copied, Moved, Wanted, Work, FAILED, LOG, PAK, SAVES, UNPACKED, WORK};
use crate::builder::{Files, InputKind, Job, PakBuilder, Saves, Source, Sources};
use anyhow::{bail, ensure, Context, Result};
use ok_converter_common::disc::Folder;
use ok_converter_common::io::{list_paths, path_exists, DiscFile, Entry, ReadSeek, Store, Vfs};
use std::collections::BTreeMap;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

#[link(wasm_import_module = "kumite_builder")]
unsafe extern "C" {
    // Each: 0, or below 0 when it failed, the reason so many bytes long for `reply`.
    fn read(input: u32, at: u64, ptr: *mut u8, len: usize) -> i32;
    fn load(file: u32, at: u64, ptr: *mut u8, len: usize) -> i32;
    fn store(file: u32, at: u64, ptr: *const u8, len: usize) -> i32;
    fn size(file: u32) -> i64;
    fn cut(file: u32, len: u64) -> i32;
    fn flush(file: u32) -> i32;
    fn say(what: u32, ptr: *const u8, len: usize);
    /// How far the job is: `Job::written`.
    fn written(bytes: u64);
    /// An old save, or the names that begin so (JSON): its length, for `reply`; below 0: there is none.
    fn kept(ptr: *const u8, len: usize) -> i32;
    fn kept_names(ptr: *const u8, len: usize) -> i32;
    /// What the last function had to say.
    fn reply(ptr: *mut u8);
}

fn take(len: usize) -> Vec<u8> {
    let mut data = vec![0; len];
    // SAFETY: the host writes the length it gave
    unsafe { reply(data.as_mut_ptr()) };
    data
}

fn done(answer: i64) -> Result<u64> {
    u64::try_from(answer).map_err(|_| anyhow::anyhow!("{}", String::from_utf8_lossy(&take(answer.unsigned_abs() as usize))))
}

fn tell(what: u32, text: &[u8]) {
    // SAFETY: the host reads the text only
    unsafe { say(what, text.as_ptr(), text.len()) }
}

/// A file of the player's.
#[derive(Clone)]
struct Input {
    name: String,
    id: u32,
    size: u64,
}

impl Input {
    fn read(&self, at: u64, buf: &mut [u8]) -> Result<()> {
        // SAFETY: the host fills the buffer
        done(unsafe { read(self.id, at, buf.as_mut_ptr(), buf.len()) }.into()).map(drop).with_context(|| format!("cannot read {}", self.name))
    }
}

impl DiscFile for Input {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn open(&self) -> Result<Box<dyn ReadSeek>> {
        Ok(Box::new(BufReader::with_capacity(1 << 16, Reader { file: self.clone(), pos: 0 })))
    }
}

fn moved(to: SeekFrom, pos: u64, size: impl FnOnce() -> std::io::Result<u64>) -> std::io::Result<u64> {
    let pos = match to {
        SeekFrom::Start(p) => Some(p),
        SeekFrom::End(d) => size()?.checked_add_signed(d),
        SeekFrom::Current(d) => pos.checked_add_signed(d),
    };
    pos.ok_or_else(|| std::io::Error::other("a seek before the start of the file"))
}

struct Reader {
    file: Input,
    pos: u64,
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(usize::try_from(self.file.size.saturating_sub(self.pos)).unwrap_or(usize::MAX));
        if n > 0 {
            self.file.read(self.pos, &mut buf[..n]).map_err(std::io::Error::other)?;
        }
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Reader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.pos = moved(to, self.pos, || Ok(self.file.size))?;
        Ok(self.pos)
    }
}

/// The player's files, by path: a disc image with those beside it, or a folder.
struct Picked(BTreeMap<String, Input>);

impl Folder for Picked {
    fn files(&self) -> Vec<(String, u64)> {
        self.0.values().map(|f| (f.name.clone(), f.size)).collect()
    }
    fn file(&self, name: &str) -> Option<Arc<dyn DiscFile>> {
        self.0.get(name).map(|f| Arc::new(f.clone()) as Arc<dyn DiscFile>)
    }
}

impl Vfs for Picked {
    fn read(&self, path: &str) -> Result<Vec<u8>> {
        let file = self.0.get(path).with_context(|| format!("no {path} in the folder"))?;
        let mut data = vec![0; usize::try_from(file.size)?];
        file.read(0, &mut data)?;
        Ok(data)
    }
    fn write(&self, path: &str, _: &[u8]) -> Result<()> {
        bail!("cannot write {path}: the folder is read only")
    }
    fn exists(&self, path: &str) -> bool {
        path_exists(&self.0, path)
    }
    fn list(&self, dir: &str) -> Result<Vec<Entry>> {
        Ok(list_paths(&self.0, dir))
    }
    fn remove_all(&self, path: &str) -> Result<()> {
        bail!("cannot remove {path}: the folder is read only")
    }
}

/// How far the job is, and how far the host was told.
static WRITTEN: AtomicU64 = AtomicU64::new(0);
static TOLD: AtomicU64 = AtomicU64::new(0);

/// A file of the job's.
struct File(u32);

// SAFETY (all): the host reads or fills the buffer given
impl Store for File {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
        done(unsafe { load(self.0, off, buf.as_mut_ptr(), buf.len()) }.into()).map(drop)
    }
    fn write_at(&self, off: u64, data: &[u8]) -> Result<()> {
        done(unsafe { store(self.0, off, data.as_ptr(), data.len()) }.into())?;
        let now = WRITTEN.load(Ordering::Relaxed);
        // (for every few MB, not for every file)
        if now - TOLD.load(Ordering::Relaxed) > 4_000_000 {
            TOLD.store(now, Ordering::Relaxed);
            unsafe { written(now) };
        }
        Ok(())
    }
    fn size(&self) -> Result<u64> {
        done(unsafe { size(self.0) })
    }
    fn truncate(&self, len: u64) -> Result<()> {
        done(unsafe { cut(self.0, len) }.into()).map(drop)
    }
    fn flush(&self) -> Result<()> {
        done(unsafe { flush(self.0) }.into()).map(drop)
    }
}

/// The pak as it is written.
struct Out(u64);

impl Write for Out {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        File(PAK).write_at(self.0, data).map_err(std::io::Error::other)?;
        self.0 += data.len() as u64;
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Store::flush(&File(PAK)).map_err(std::io::Error::other)
    }
}

impl Seek for Out {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.0 = moved(to, self.0, || File(PAK).size().map_err(std::io::Error::other))?;
        Ok(self.0)
    }
}

/// What the host writes before it calls.
static SAID: Mutex<Vec<u8>> = Mutex::new(Vec::new());

pub fn alloc(len: usize) -> *mut u8 {
    let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
    *said = vec![0; len];
    said.as_mut_ptr()
}

fn run(f: impl FnOnce(&[u8]) -> Result<()>) -> i32 {
    std::panic::set_hook(Box::new(|info| tell(FAILED, format!("The builder stopped: {info}").as_bytes())));
    let said = std::mem::take(&mut *SAID.lock().unwrap_or_else(PoisonError::into_inner));
    match f(&said) {
        Ok(()) => 0,
        Err(e) => {
            tell(FAILED, format!("{e:#}").as_bytes());
            1
        }
    }
}

pub fn update(builder: &dyn PakBuilder) -> i32 {
    run(|wanted| {
        let Wanted { game, inputs } = serde_json::from_slice(wanted)?;
        let game = crate::builder::game(builder.games(), &game)?;
        let (name, (id, size)) = inputs.into_values().flat_map(|i| i.files).next().context("there is no pak")?;
        let old = BufReader::with_capacity(1 << 20, Reader { file: Input { name, id, size }, pos: 0 });
        let work = Work::new((WORK..UNPACKED).map(File).collect());
        let job = Job { log: &|line| tell(LOG, line.as_bytes()), cancelled: &|| false, work: &work, scratch: &|| bail!("no archive here"), jobs: 1, written: &WRITTEN };
        let mut out = BufWriter::with_capacity(1 << 20, Out(0));
        crate::builder::update(builder, game, old, &job, &mut out)?;
        Ok(out.flush()?)
    })
}

pub fn build(builder: &dyn PakBuilder) -> i32 {
    run(|wanted| {
        let Wanted { game, inputs } = serde_json::from_slice(wanted)?;
        let game = crate::builder::game(builder.games(), &game)?;
        let (mut from, archives) = (Sources::new(), inputs.len() as u32);
        for (id, Copied { files, chosen, skip }) in inputs {
            let input = game.inputs.iter().find(|i| i.id == id).with_context(|| format!("{} takes no {id}", game.name))?;
            let picked = Box::new(Picked(files.into_iter().map(|(name, (id, size))| (name.clone(), Input { name, id, size })).collect()));
            let files = match (input.kind, chosen) {
                (InputKind::Folder, _) => Files::Folder(picked),
                (InputKind::Image, Some(name)) => Files::Image { folder: picked, name },
                (InputKind::Image, None) => Files::image(picked)?,
            };
            from.insert(id, Source { files, skip });
        }
        let unpacked = AtomicU32::new(0);
        let scratch = || -> Result<Arc<dyn Store>> {
            let n = unpacked.fetch_add(1, Ordering::Relaxed);
            ensure!(n < archives, "too many archives");
            Ok(Arc::new(File(UNPACKED + n)))
        };
        let work = Work::new((WORK..UNPACKED).map(File).collect());
        // (the host stops the module itself)
        let job = Job { log: &|line| tell(LOG, line.as_bytes()), cancelled: &|| false, work: &work, scratch: &scratch, jobs: 1, written: &WRITTEN };
        let mut out = BufWriter::with_capacity(1 << 20, Out(0));
        builder.build(game.id, &from, &job, &mut out)?;
        Ok(out.flush()?)
    })
}

/// What the player saved before the games were paks.
struct Kept;

impl Saves for Kept {
    fn read(&self, file: &str) -> Option<Vec<u8>> {
        // SAFETY: the host reads the name only
        usize::try_from(unsafe { kept(file.as_ptr(), file.len()) }).ok().map(take)
    }
    fn list(&self, start: &str) -> Vec<String> {
        // SAFETY: the host reads the name only
        let names = usize::try_from(unsafe { kept_names(start.as_ptr(), start.len()) }).ok().map(take);
        names.and_then(|n| serde_json::from_slice(&n).ok()).unwrap_or_default()
    }
}

pub fn old_saves(builder: &dyn PakBuilder) -> i32 {
    run(|game| {
        let saves = builder.old_saves(std::str::from_utf8(game)?, &Kept).into_iter().filter_map(|s| {
            let data = (s.read)(&Kept, &s.file)?;
            Some(Moved { name: s.name, data: data.iter().map(|b| format!("{b:02x}")).collect() })
        });
        tell(SAVES, &serde_json::to_vec(&saves.collect::<Vec<_>>())?);
        Ok(())
    })
}
