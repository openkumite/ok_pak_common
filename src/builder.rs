//! The trait OpenKumite calls a pak builder by. OpenKumite shows the games a builder offers, asks the player for their
//! discs and gives them to [`PakBuilder::build`]; what a disc holds and how it becomes a pak is the builder's alone.
//! It works on every platform: discs, work files and the pak come through traits, never as paths.

use anyhow::{bail, ensure, Context, Result};
use ok_converter_common::disc::{is_archive, main_image, Disc, Folder};
pub use ok_converter_common::io::Vfs;
use ok_converter_common::io::{join, Ctx, Entry, Store, Sub};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::io::{Read, Seek, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

fn text<'de, D: Deserializer<'de>>(d: D) -> Result<Text, D::Error> {
    Ok(String::deserialize(d)?.leak())
}
fn stage<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Text>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.map(|s| &*s.leak()))
}
fn list<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<&'static [T], D::Error> {
    Ok(Vec::deserialize(d)?.leak())
}
fn types<'de, D: Deserializer<'de>>(d: D) -> Result<&'static [Text], D::Error> {
    Ok(Vec::<String>::deserialize(d)?.into_iter().map(|s| &*s.leak()).collect::<Vec<_>>().leak())
}

/// A text of the program's; one read from a builder's file is kept for good. (a name of its own: serde would borrow a
/// plain `&str` from the file)
pub type Text = &'static str;

/// A game a builder can make a pak of.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Game {
    /// The pak's id.
    #[serde(deserialize_with = "text")]
    pub id: Text,
    #[serde(deserialize_with = "text")]
    pub name: Text,
    /// The pak's version: one kept from an older version still plays, without what is new since.
    #[serde(deserialize_with = "text")]
    pub version: Text,
    /// The version of the pak's resources, raised when the game's logic needs others than it did. An older pak of the
    /// same one takes new logic without the disc ([`update`]); any other is made again.
    pub data: u32,
    /// How far it is, for players: "ALPHA".
    #[serde(deserialize_with = "stage")]
    pub stage: Option<Text>,
    /// What the player's own copies are needed of, the game's own disc first.
    #[serde(deserialize_with = "list")]
    pub inputs: &'static [Input],
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Input {
    /// The same copy has the same id in every game that takes it.
    #[serde(deserialize_with = "text")]
    pub id: Text,
    #[serde(deserialize_with = "text")]
    pub name: Text,
    /// Which edition, and what it brings.
    #[serde(deserialize_with = "text")]
    pub about: Text,
    /// What to choose: "Choose its disc image: ..."
    #[serde(deserialize_with = "text")]
    pub choose: Text,
    pub required: bool,
    pub kind: InputKind,
    /// The extensions of the files it reads; none: every kind of disc image.
    #[serde(deserialize_with = "types")]
    pub types: &'static [Text],
    /// About how much is written for it, for the space it needs and how far a job is.
    pub bytes: u64,
    /// What the player may leave out of it.
    #[serde(deserialize_with = "list")]
    pub optional: &'static [Part],
}

/// About how much a disc takes.
const UNPACKED: u64 = 900_000_000;

impl Input {
    /// About how much is written for it without the parts in `skip`.
    pub fn written(&self, skip: &[String]) -> u64 {
        let left_out = self.optional.iter().filter(|p| skip.iter().any(|s| s == p.id)).map(|p| p.bytes).sum();
        self.bytes.saturating_sub(left_out)
    }
    /// About how much space it needs: an archive's disc (`file`: the one chosen) is unpacked beside the pak.
    pub fn room(&self, file: &str, skip: &[String]) -> u64 {
        // (one of a kind that is no disc image is read as it is)
        let unpacked = if self.types.is_empty() && is_archive(file) { UNPACKED } else { 0 };
        self.written(skip) + unpacked
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputKind {
    /// One file, with those it names beside it.
    Image,
    /// A folder and all in it.
    Folder,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Part {
    #[serde(deserialize_with = "text")]
    pub id: Text,
    #[serde(deserialize_with = "text")]
    pub name: Text,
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

impl Files {
    /// The disc image among the files, else the largest (a ROM set's: the builder knows them).
    pub fn image(folder: Box<dyn Folder>) -> Result<Self> {
        let largest = || folder.files().into_iter().max_by_key(|f| f.1).map(|f| f.0);
        let name = main_image(folder.as_ref()).or_else(largest).context("there is no file to read")?;
        Ok(Self::Image { folder, name })
    }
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
    /// Bytes written so far, of the inputs' [`Input::bytes`].
    pub written: &'a AtomicU64,
}

pub trait Out: Write + Seek + Send {}
impl<T: Write + Seek + Send> Out for T {}

pub trait PakBuilder: Sync {
    fn games(&self) -> &'static [Game];
    /// The code of its games, as [`Pak::new`] is given it.
    fn logic(&self) -> &'static [u8];
    /// Write the pak of `game`, one of [`Self::games`], from the player's copies. After an error `out` holds no pak.
    fn build(&self, game: &str, from: &Sources, job: &Job, out: &mut dyn Out) -> Result<()>;
    /// What a player of `game` saved before it was a pak: its pak reads these until it writes its own.
    fn old_saves(&self, _game: &str, _kept: &dyn Saves) -> Vec<OldSave> {
        Vec::new()
    }
}

/// Write a pak of `game` again with this builder's logic, its resources as they are.
pub fn update(builder: &dyn PakBuilder, game: &Game, old: impl Read + Seek, job: &Job, out: &mut dyn Out) -> Result<()> {
    let each = |size| {
        job.written.fetch_add(size, Ordering::Relaxed);
        job.go()
    };
    kumite_pak::update(old, &manifest(game), builder.logic(), out, each)?.flush()?;
    Ok(())
}

fn manifest(game: &Game) -> kumite_pak::Manifest {
    kumite_pak::Manifest { format: kumite_pak::FORMAT, id: game.id.into(), name: game.name.into(), version: game.version.into(), api: API, data: game.data }
}

/// Where OpenKumite keeps what a player saves: a folder, in a browser the page's storage.
pub trait Saves {
    fn read(&self, file: &str) -> Option<Vec<u8>>;
    /// The files whose names begin with this ("replays/": all in that folder). A folder's own name ends with "/".
    fn list(&self, start: &str) -> Vec<String>;
}

pub struct OldSave {
    /// As the pak's logic calls it: small letters, digits and `_`.
    pub name: String,
    pub file: String,
    /// One of several the player sees and can remove, as a replay is.
    pub listed: bool,
    pub read: fn(&dyn Saves, &str) -> Option<Vec<u8>>,
}

impl OldSave {
    /// The file as it is.
    pub fn new(name: &str, file: &str) -> Self {
        Self { name: name.into(), file: file.into(), listed: false, read: |kept, file| kept.read(file) }
    }
    /// A JSON file; its `.bak` when it does not read.
    pub fn json(name: &str, file: &str) -> Self {
        let read = |kept: &dyn Saves, file: &str| {
            let reads = |f: &str| kept.read(f).filter(|t| serde_json::from_slice::<serde_json::Value>(t).is_ok());
            reads(file).or_else(|| reads(&format!("{file}.bak")))
        };
        Self { read, ..Self::new(name, file) }
    }
    pub fn listed(self) -> Self {
        Self { listed: true, ..self }
    }
}

/// The game `id` of a builder's.
pub fn game(games: &'static [Game], id: &str) -> Result<&'static Game> {
    games.iter().find(|g| g.id == id).with_context(|| format!("no game {id}"))
}

/// Begins a log line the player should see when the pak is made: what their copy did not hold.
pub const NOTE: &str = "Note: ";

/// The version of OpenKumite's interface that the games' logic is built for.
const API: u32 = 1;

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
    fn wrote(&self, data: &[u8]) {
        self.written.fetch_add(data.len() as u64, Ordering::Relaxed);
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
        self.job.wrote(data);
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
    pub fn new(game: &Game, logic: &[u8], job: &'a Job<'a>, out: &'a mut dyn Out) -> Result<Self> {
        job.go()?;
        let writer = kumite_pak::Writer::new(out, &manifest(game), logic)?;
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
                        self.add(&path, &from.read(&path)?)?;
                    }
                    from.remove_all(&path)?;
                }
            }
        }
        Ok(())
    }
    fn add(&self, path: &str, data: &[u8]) -> Result<()> {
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
    /// The pak is readable only after this.
    pub fn finish(self) -> Result<()> {
        self.job.go()?;
        let out = self.writer.into_inner().unwrap_or_else(PoisonError::into_inner).finish()?;
        Ok(out.flush()?)
    }
}

impl Vfs for Pak<'_> {
    fn write(&self, path: &str, data: &[u8]) -> Result<()> {
        self.job.wrote(data);
        self.add(path, data)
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

    const DEMO: Game = Game { id: "demo", name: "Demo", version: "1", data: 0, stage: None, inputs: &[] };

    #[test]
    fn of_two_folders_with_a_file_the_first_gives_it() {
        let dir = std::env::temp_dir().join(format!("ok_pak_take_{}", std::process::id()));
        let work = ok_converter_common::io::StdFs(dir.clone());
        let (stop, written) = (AtomicBool::new(false), AtomicU64::new(0));
        let job = Job { log: &|_| {}, cancelled: &|| stop.load(Ordering::Relaxed), work: &work, scratch: &|| bail!("no archive here"), jobs: 1, written: &written };
        let (over, under) = (job.folder("over"), job.folder("under"));
        over.write("a/x", b"over").unwrap();
        under.write("a/x", b"under").unwrap();
        under.write("b", b"under").unwrap();
        let mut out = Cursor::new(Vec::new());
        let pak = Pak::new(&DEMO, b"\0asm\x01\0\0\0", &job, &mut out).unwrap();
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
        // (moved from the work folder: not written twice)
        assert_eq!(written.into_inner(), 14);
    }

    #[test]
    fn a_pak_takes_its_builders_logic_until_the_player_stops_it() {
        struct New;
        impl PakBuilder for New {
            fn games(&self) -> &'static [Game] {
                &[Game { version: "2", ..DEMO }]
            }
            fn logic(&self) -> &'static [u8] {
                b"\0asm\x01\0\0\0new"
            }
            fn build(&self, _: &str, _: &Sources, _: &Job, _: &mut dyn Out) -> Result<()> {
                bail!("no disc here")
            }
        }
        let (stop, written) = (AtomicBool::new(false), AtomicU64::new(0));
        let work = ok_converter_common::io::StdFs("nowhere".into());
        let job = Job { log: &|_| {}, cancelled: &|| stop.load(Ordering::Relaxed), work: &work, scratch: &|| bail!("no archive here"), jobs: 1, written: &written };
        let mut old = Cursor::new(Vec::new());
        let pak = Pak::new(&DEMO, b"\0asm\x01\0\0\0", &job, &mut old).unwrap();
        pak.write("a.png", b"abc").unwrap();
        pak.finish().unwrap();
        let mut out = Cursor::new(Vec::new());
        update(&New, &New.games()[0], old.clone(), &job, &mut out).unwrap();
        let mut pak = kumite_pak::Pak::open(out).unwrap();
        assert_eq!((pak.manifest().version.clone(), pak.logic().unwrap(), pak.read("assets/a.png").unwrap()), ("2".into(), New.logic().to_vec(), b"abc".to_vec()));
        assert_eq!(written.load(Ordering::Relaxed), 6, "made, then copied");
        stop.store(true, Ordering::Relaxed);
        assert!(update(&New, &New.games()[0], old, &job, &mut Cursor::new(Vec::new())).is_err());
    }

    #[test]
    fn what_a_converter_writes_is_the_paks_assets_until_the_player_stops_it() {
        let (stop, written) = (AtomicBool::new(false), AtomicU64::new(0));
        let work = ok_converter_common::io::StdFs("nowhere".into());
        let job = Job { log: &|_| {}, cancelled: &|| stop.load(Ordering::Relaxed), work: &work, scratch: &|| bail!("no archive here"), jobs: 1, written: &written };
        let mut out = Cursor::new(Vec::new());
        let pak = Pak::new(&DEMO, b"\0asm\x01\0\0\0", &job, &mut out).unwrap();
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
        let pak = Pak::new(&DEMO, b"\0asm\x01\0\0\0", &job, &mut out).unwrap();
        pak.write("a/b.png", b"x").unwrap();
        pak.finish().unwrap();
        let mut pak = kumite_pak::Pak::open(out).unwrap();
        assert_eq!(pak.manifest().id, "demo");
        assert_eq!(pak.read("assets/a/b.png").unwrap(), b"x");
        assert!(job.disc(&Sources::new(), "demo").is_err());
    }
}
