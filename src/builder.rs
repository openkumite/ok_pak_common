//! The trait OpenKumite calls a pak builder by. OpenKumite shows the games a builder offers, asks the player for their
//! discs and gives them to [`PakBuilder::build`]; what a disc holds and how it becomes a pak is the builder's alone.
//! It works on every platform: discs, work files and the pak come through traits, never as paths.

use anyhow::{bail, Context, Result};
use ok_converter_common::disc::{Disc, Folder};
pub use ok_converter_common::io::Vfs;
use ok_converter_common::io::{Ctx, Entry, Store};
use std::collections::BTreeMap;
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
}

/// A pak being written, as the folder a converter writes into. It cannot be read back: a converter that reads its own
/// files writes into [`Job::work`].
pub struct Pak<'a> {
    writer: Mutex<kumite_pak::Writer<&'a mut dyn Out>>,
    job: &'a Job<'a>,
}

impl<'a> Pak<'a> {
    /// `manifest`: the text of the pak's `manifest.json`.
    pub fn new(manifest: &str, logic: &[u8], job: &'a Job<'a>, out: &'a mut dyn Out) -> Result<Self> {
        job.go()?;
        let writer = kumite_pak::Writer::new(out, &serde_json::from_str(manifest)?, logic)?;
        Ok(Self { writer: Mutex::new(writer), job })
    }
    /// The pak is readable only after this.
    pub fn finish(self) -> Result<()> {
        let out = self.writer.into_inner().unwrap_or_else(PoisonError::into_inner).finish()?;
        Ok(out.flush()?)
    }
}

impl Vfs for Pak<'_> {
    fn write(&self, path: &str, data: &[u8]) -> Result<()> {
        self.job.go()?;
        self.writer.lock().unwrap_or_else(PoisonError::into_inner).add(&format!("assets/{path}"), data)
    }
    fn read(&self, path: &str) -> Result<Vec<u8>> {
        bail!("{path} is in the pak already: it cannot be read back")
    }
    fn exists(&self, _: &str) -> bool {
        false
    }
    fn list(&self, _: &str) -> Result<Vec<Entry>> {
        Ok(Vec::new())
    }
    fn remove_all(&self, path: &str) -> Result<()> {
        bail!("{path} cannot be taken out of the pak")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicBool, Ordering};

    const MANIFEST: &str = r#"{"format":1,"id":"demo","name":"Demo","version":"1","api":1}"#;

    #[test]
    fn what_a_converter_writes_is_the_paks_assets_until_the_player_stops_it() {
        let stop = AtomicBool::new(false);
        let work = ok_converter_common::io::StdFs("nowhere".into());
        let job = Job { log: &|_| {}, cancelled: &|| stop.load(Ordering::Relaxed), work: &work, scratch: &|| bail!("no archive here"), jobs: 1 };
        let mut out = Cursor::new(Vec::new());
        let pak = Pak::new(MANIFEST, b"\0asm\x01\0\0\0", &job, &mut out).unwrap();
        pak.write("a/b.png", b"x").unwrap();
        assert!(pak.write("../b", b"x").is_err());
        stop.store(true, Ordering::Relaxed);
        assert_eq!(pak.write("c", b"x").unwrap_err().to_string(), CANCELLED);
        pak.finish().unwrap();
        let mut pak = kumite_pak::Pak::open(out).unwrap();
        assert_eq!(pak.manifest().id, "demo");
        assert_eq!(pak.read("assets/a/b.png").unwrap(), b"x");
        assert!(!pak.exists("assets/c"));
        assert!(job.disc(&Sources::new(), "demo").is_err());
    }
}
