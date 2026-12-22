//! The trait OpenKumite calls a pak builder by. OpenKumite shows the games a builder offers, asks the player for their
//! discs and gives them to [`PakBuilder::build`]; what a disc holds and how it becomes a pak is the builder's alone.
//! It works on every platform: discs, work files and the pak come through traits, never as paths.

use anyhow::{bail, ensure, Context, Result};
use ok_converter_common::disc::{Disc, Folder};
pub use ok_converter_common::io::Vfs;
use ok_converter_common::io::{join, Ctx, Entry, Store, Sub};
use std::collections::BTreeMap;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::io::{Seek, Write};
use std::sync::{Arc, Mutex, PoisonError};

/// A game a builder can make a pak of.
#[derive(Clone, Copy, Debug)]
pub struct Game {
    /// The pak's id.
    pub id: &'static str,
    pub name: &'static str,
    /// How far it is, for players: "ALPHA".
    pub stage: Option<&'static str>,
    /// What the player's own copies are needed of, the game's own disc first.
    pub inputs: &'static [Input],
}

#[derive(Clone, Copy, Debug)]
pub struct Input {
    /// The same copy has the same id in every game that takes it.
    pub id: &'static str,
    pub name: &'static str,
    /// Which edition, and what it brings.
    pub about: &'static str,
    /// What to choose: "Choose its disc image: ..."
    pub choose: &'static str,
    pub required: bool,
    pub kind: Kind,
    /// What the player may leave out of it.
    pub optional: &'static [Part],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// One file, with those it names beside it.
    Image,
    /// A folder and all in it.
    Folder,
}

#[derive(Clone, Copy, Debug)]
pub struct Part {
    pub id: &'static str,
    pub name: &'static str,
    /// About how much smaller the pak is without it.
    pub bytes: u64,
}

/// The player's own copy.
pub struct Source {
    pub files: Files,
    /// Ids of [`Input::optional`].
    pub skip: Vec<String>,
}

pub enum Files {
    Image { folder: Box<dyn Folder>, name: String },
    Folder(Box<dyn Vfs>),
}

/// By [`Input::id`].
pub type Sources = BTreeMap<String, Source>;

/// What a builder works with.
pub struct Job<'a> {
    pub log: &'a (dyn Fn(&str) + Sync),
    pub cancelled: &'a (dyn Fn() -> bool + Sync),
    /// An empty place for files on their way into the pak; the caller empties it afterwards.
    pub work: &'a dyn Vfs,
    /// Room for an archive's unpacked disc.
    pub scratch: &'a (dyn Fn() -> Result<Arc<dyn Store>> + Sync),
    /// Threads; the pak never depends on it.
    pub jobs: usize,
}

pub trait Out: Write + Seek + Send {}
impl<T: Write + Seek + Send> Out for T {}

pub trait PakBuilder: Sync {
    fn games(&self) -> &'static [Game];
    /// Write the pak of `game`, one of [`Self::games`], from the player's copies. After an error `out` holds no pak.
    fn build(&self, game: &str, from: &Sources, job: &Job, out: &mut dyn Out) -> Result<()>;
}

/// The message of a job the player stopped.
pub const CANCELLED: &str = "cancelled";

impl Job<'_> {
    pub fn go(&self) -> Result<()> {
        if (self.cancelled)() {
            bail!(CANCELLED);
        }
        Ok(())
    }
    /// The copy `id` as a disc.
    pub fn disc(&self, from: &Sources, id: &str) -> Result<Disc> {
        let Files::Image { folder, name } = &from.get(id).with_context(|| format!("the {id} disc is missing"))?.files else {
            bail!("choose a disc image, not a folder");
        };
        let disc = Disc::open_unpacking(folder.as_ref(), name, self.scratch, self.log)?;
        (self.log)(&disc.summary());
        Ok(disc)
    }
    pub fn ctx<'b>(&'b self, out: &'b dyn Vfs) -> Ctx<'b> {
        Ctx { out, log: self.log, jobs: self.jobs }
    }
    /// A folder of [`Self::work`], for the files a converter reads again; it stops when the player does.
    pub fn folder<'b>(&'b self, name: &str) -> Work<'b> {
        Work { files: Sub { inner: self.work, prefix: name.into() }, job: self }
    }
}

/// [`Job::folder`].
pub struct Work<'a> {
    files: Sub<'a>,
    job: &'a Job<'a>,
}

impl Vfs for Work<'_> {
    fn read(&self, path: &str) -> Result<Vec<u8>> {
        self.job.go()?;
        self.files.read(path)
    }
    fn write(&self, path: &str, data: &[u8]) -> Result<()> {
        self.job.go()?;
        self.files.write(path, data)
    }
    fn exists(&self, path: &str) -> bool {
        self.files.exists(path)
    }
    fn list(&self, dir: &str) -> Result<Vec<Entry>> {
        self.files.list(dir)
    }
    fn remove_all(&self, path: &str) -> Result<()> {
        self.files.remove_all(path)
    }
    fn size(&self, path: &str) -> Result<u64> {
        self.files.size(path)
    }
}

/// A pak being written, as the folder a converter writes into. It cannot be read back: a converter that reads its own
/// files writes into [`Job::work`].
pub struct Pak<'a> {
    writer: Mutex<kumite_pak::Writer<&'a mut dyn Out>>,
    /// Each file in it, with a hash of its data.
    names: Mutex<BTreeMap<String, u64>>,
    job: &'a Job<'a>,
}

impl<'a> Pak<'a> {
    /// `manifest`: the text of the pak's `manifest.json`.
    pub fn new(manifest: &str, logic: &[u8], job: &'a Job<'a>, out: &'a mut dyn Out) -> Result<Self> {
        job.go()?;
        let writer = kumite_pak::Writer::new(out, &serde_json::from_str(manifest)?, logic)?;
        Ok(Self { writer: Mutex::new(writer), names: Mutex::default(), job })
    }
    fn names(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, u64>> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Move the files of a work folder in, but those the pak has already: of folders laid over each other, the top one
    /// first. (moved: both at once would take twice the pak's size)
    pub fn take(&self, from: &dyn Vfs) -> Result<()> {
        let mut dirs = vec![String::new()];
        while let Some(dir) = dirs.pop() {
            for entry in from.list(&dir)? {
                let path = join(&dir, &entry.name);
                if entry.is_dir {
                    dirs.push(path);
                } else {
                    if !self.exists(&path) {
                        self.write(&path, &from.read(&path)?)?;
                    }
                    from.remove_all(&path)?;
                }
            }
        }
        Ok(())
    }
    /// The pak is readable only after this.
    pub fn finish(self) -> Result<()> {
        self.job.go()?;
        let out = self.writer.into_inner().unwrap_or_else(PoisonError::into_inner).finish()?;
        Ok(out.flush()?)
    }
}

impl Vfs for Pak<'_> {
    fn write(&self, path: &str, data: &[u8]) -> Result<()> {
        self.job.go()?;
        let hash = BuildHasherDefault::<DefaultHasher>::default().hash_one(data);
        // (a converter may write the same file again; a pak's file cannot change)
        if let Some(there) = self.names().get(path) {
            ensure!(*there == hash, "{path} is written twice with different data");
            return Ok(());
        }
        self.writer.lock().unwrap_or_else(PoisonError::into_inner).add(&format!("assets/{path}"), data)?;
        self.names().insert(path.into(), hash);
        Ok(())
    }
    fn read(&self, path: &str) -> Result<Vec<u8>> {
        bail!("{path} is in the pak already: it cannot be read back")
    }
    /// Whether this file is in it.
    fn exists(&self, path: &str) -> bool {
        self.names().contains_key(path)
    }
    fn list(&self, _: &str) -> Result<Vec<Entry>> {
        Ok(Vec::new())
    }
    fn remove_all(&self, path: &str) -> Result<()> {
        // (a converter empties its folder first: nothing of it is here yet)
        let there = |name: &String| path.is_empty() || name.strip_prefix(path).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        ensure!(!self.names().keys().any(there), "{path} cannot be taken out of the pak");
        Ok(())
    }
}

/// A converter's folder whose files go elsewhere under other names, or (None) nowhere.
pub struct Renamed<'a> {
    pub to: &'a dyn Vfs,
    pub name: &'a (dyn Fn(&str) -> Option<String> + Sync),
}

impl Vfs for Renamed<'_> {
    fn write(&self, path: &str, data: &[u8]) -> Result<()> {
        (self.name)(path).map_or(Ok(()), |name| self.to.write(&name, data))
    }
    fn read(&self, path: &str) -> Result<Vec<u8>> {
        self.to.read(&(self.name)(path).with_context(|| format!("{path} was left out"))?)
    }
    fn exists(&self, path: &str) -> bool {
        (self.name)(path).is_some_and(|name| self.to.exists(&name))
    }
    fn list(&self, dir: &str) -> Result<Vec<Entry>> {
        (self.name)(dir).map_or(Ok(Vec::new()), |name| self.to.list(&name))
    }
    fn remove_all(&self, path: &str) -> Result<()> {
        (self.name)(path).map_or(Ok(()), |name| self.to.remove_all(&name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicBool, Ordering};

    const MANIFEST: &str = r#"{"format":1,"id":"demo","name":"Demo","version":"1","api":1}"#;

    #[test]
    fn of_two_folders_with_a_file_the_first_gives_it() {
        let dir = std::env::temp_dir().join(format!("ok_pak_take_{}", std::process::id()));
        let work = ok_converter_common::io::StdFs(dir.clone());
        let stop = AtomicBool::new(false);
        let job = Job { log: &|_| {}, cancelled: &|| stop.load(Ordering::Relaxed), work: &work, scratch: &|| bail!("no archive here"), jobs: 1 };
        let (over, under) = (job.folder("over"), job.folder("under"));
        over.write("a/x", b"over").unwrap();
        under.write("a/x", b"under").unwrap();
        under.write("b", b"under").unwrap();
        let mut out = Cursor::new(Vec::new());
        let pak = Pak::new(MANIFEST, b"\0asm\x01\0\0\0", &job, &mut out).unwrap();
        pak.take(&over).unwrap();
        pak.take(&under).unwrap();
        pak.finish().unwrap();
        assert!(!work.exists("over/a/x") && !work.exists("under/b"));
        stop.store(true, Ordering::Relaxed);
        assert!(under.write("c", b"").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
        let mut pak = kumite_pak::Pak::open(out).unwrap();
        assert_eq!(pak.read("assets/a/x").unwrap(), b"over");
        assert_eq!(pak.read("assets/b").unwrap(), b"under");
    }

    #[test]
    fn what_a_converter_writes_is_the_paks_assets_until_the_player_stops_it() {
        let stop = AtomicBool::new(false);
        let work = ok_converter_common::io::StdFs("nowhere".into());
        let job = Job { log: &|_| {}, cancelled: &|| stop.load(Ordering::Relaxed), work: &work, scratch: &|| bail!("no archive here"), jobs: 1 };
        let mut out = Cursor::new(Vec::new());
        let pak = Pak::new(MANIFEST, b"\0asm\x01\0\0\0", &job, &mut out).unwrap();
        pak.write("a/b.png", b"x").unwrap();
        assert!(pak.write("../b", b"x").is_err());
        pak.write("a/b.png", b"x").unwrap();
        assert!(pak.write("a/b.png", b"y").is_err());
        assert!(pak.exists("a/b.png") && !pak.exists("../b") && pak.remove_all("a").is_err() && pak.remove_all("").is_err());
        pak.remove_all("a/b").unwrap();
        let renamed = Renamed { to: &pak, name: &|p| p.strip_prefix("in/").map(|p| format!("a/{p}")) };
        renamed.write("in/c", b"c").unwrap();
        renamed.write("list.json", b"{}").unwrap();
        assert!(renamed.exists("in/c") && !renamed.exists("list.json"));
        stop.store(true, Ordering::Relaxed);
        assert_eq!(pak.write("c", b"x").unwrap_err().to_string(), CANCELLED);
        assert!(pak.finish().is_err());
        stop.store(false, Ordering::Relaxed);
        let mut out = Cursor::new(Vec::new());
        let pak = Pak::new(MANIFEST, b"\0asm\x01\0\0\0", &job, &mut out).unwrap();
        pak.write("a/b.png", b"x").unwrap();
        pak.finish().unwrap();
        let mut pak = kumite_pak::Pak::open(out).unwrap();
        assert_eq!(pak.manifest().id, "demo");
        assert_eq!(pak.read("assets/a/b.png").unwrap(), b"x");
        assert!(job.disc(&Sources::new(), "demo").is_err());
    }
}
