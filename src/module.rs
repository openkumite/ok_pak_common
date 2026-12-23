//! A pak builder as a module OpenKumite loads: `builder.wasm`, so that a builder or a converter changes without a new
//! OpenKumite. The module has no files, no clock and no network: it reaches the player's copies, its work files and
//! the pak only through the functions here. Those are numbers of bytes at places in numbered files, the same natively
//! (OpenKumite's kumite_builders) and in a browser (its web/build_worker.js).
//!
//! What it exports, all by [`module`](crate::module!): `kumite_builder_api`, `kumite_alloc`, `kumite_build`,
//! `kumite_update` and `kumite_old_saves`. A `.builder` file is a ZIP file of it and a [`Manifest`].

use crate::builder::Game;
use anyhow::{Context, Result};
use ok_converter_common::io::{list_paths, path_exists, Entry, Store, Vfs};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The version of the functions here and of the JSON they take.
pub const API: u32 = 1;

/// `manifest.json` in a `.builder` file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub api: u32,
    /// Names its file: `a-z`, `0-9` and `_`.
    pub id: String,
    pub version: String,
    pub games: Vec<Game>,
}

/// What `kumite_build` is told; `kumite_update` too, with the old pak as the only file of the only input.
#[derive(Debug, Serialize, Deserialize)]
pub struct Wanted {
    pub game: String,
    /// By the input's id.
    pub inputs: BTreeMap<String, Copied>,
}

/// The player's copy.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Copied {
    /// Each file's number and size by its path.
    pub files: BTreeMap<String, (u32, u64)>,
    /// The one the player chose, when it was one.
    #[serde(default)]
    pub chosen: Option<String>,
    /// The parts to leave out.
    pub skip: Vec<String>,
}

/// What `kumite_old_saves` says: the saves, each as the engine keeps a pak's (hexadecimal).
#[derive(Debug, Serialize, Deserialize)]
pub struct Moved {
    pub name: String,
    pub data: String,
}

/// The job's files by number: the pak, the work files, then one for each archive to unpack (as many as copies).
pub const PAK: u32 = 0;
pub const WORK: u32 = 1;
pub const WORK_FILES: u32 = 48;
pub const UNPACKED: u32 = WORK + WORK_FILES;

/// What `say` says.
pub const LOG: u32 = 0;
/// Why the job failed.
pub const FAILED: u32 = 1;
/// [`Moved`], as JSON.
pub const SAVES: u32 = 2;

/// A work file is full from here on, and the next one is used.
const FULL: u64 = 64 << 20;

/// The work files, as a folder. One whose files are all gone gives its space back, so a pak's files do not take twice
/// their size while they move into it.
pub struct Work<S> {
    stores: Vec<S>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Each file's store, place and size.
    files: BTreeMap<String, (usize, u64, u64)>,
    /// Each store's end, and how much of it is files.
    used: Vec<(u64, u64)>,
    now: usize,
}

impl<S: Store> Work<S> {
    pub fn new(stores: Vec<S>) -> Self {
        let used = vec![(0, 0); stores.len()];
        Self { stores, state: Mutex::new(State { used, ..State::default() }) }
    }
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn forget(&self, s: &mut State, path: &str) -> Result<()> {
        let Some((k, _, size)) = s.files.remove(path) else { return Ok(()) };
        s.used[k].1 -= size;
        if s.used[k].1 == 0 && s.used[k].0 > 0 {
            s.used[k].0 = 0;
            self.stores[k].truncate(0)?;
        }
        Ok(())
    }
}

impl<S: Store> Vfs for Work<S> {
    fn read(&self, path: &str) -> Result<Vec<u8>> {
        let (k, at, size) = *self.state().files.get(path).with_context(|| format!("no {path} in the work files"))?;
        let mut data = vec![0; usize::try_from(size)?];
        if size > 0 {
            self.stores[k].read_at(at, &mut data)?;
        }
        Ok(data)
    }
    fn write(&self, path: &str, data: &[u8]) -> Result<()> {
        let mut s = self.state();
        self.forget(&mut s, path)?;
        if s.used[s.now].0 >= FULL {
            // (none is empty: this one grows)
            s.now = s.used.iter().position(|u| u.0 == 0).unwrap_or(s.now);
        }
        let (k, size) = (s.now, data.len() as u64);
        let at = s.used[k].0;
        self.stores[k].write_at(at, data)?;
        s.used[k].0 += size;
        s.used[k].1 += size;
        s.files.insert(path.into(), (k, at, size));
        Ok(())
    }
    fn exists(&self, path: &str) -> bool {
        path_exists(&self.state().files, path)
    }
    fn list(&self, dir: &str) -> Result<Vec<Entry>> {
        Ok(list_paths(&self.state().files, dir))
    }
    fn remove_all(&self, path: &str) -> Result<()> {
        let mut s = self.state();
        let within = |name: &str| path.is_empty() || name.strip_prefix(path).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        let gone: Vec<String> = s.files.keys().filter(|name| within(name)).cloned().collect();
        gone.iter().try_for_each(|name| self.forget(&mut s, name))
    }
    fn size(&self, path: &str) -> Result<u64> {
        self.state().files.get(path).map(|f| f.2).with_context(|| format!("no {path} in the work files"))
    }
}

/// Make this builder a module, where it is built for one: all there is in the crate of its own.
#[macro_export]
macro_rules! module {
    ($builder:expr) => {
        #[cfg(target_os = "wasi")]
        #[allow(unsafe_code)] // functions the host finds by name
        mod module {
            use $crate::module::guest;
            #[unsafe(no_mangle)]
            extern "C" fn kumite_builder_api() -> u32 {
                $crate::module::API
            }
            /// Memory for what the host says next.
            #[unsafe(no_mangle)]
            extern "C" fn kumite_alloc(len: usize) -> *mut u8 {
                guest::alloc(len)
            }
            /// `Wanted` was written to the last memory given. 0: the pak is whole.
            #[unsafe(no_mangle)]
            extern "C" fn kumite_build() -> i32 {
                guest::build(&$builder)
            }
            /// The same, of the game's old pak.
            #[unsafe(no_mangle)]
            extern "C" fn kumite_update() -> i32 {
                guest::update(&$builder)
            }
            /// A game's id was. 0: they were said.
            #[unsafe(no_mangle)]
            extern "C" fn kumite_old_saves() -> i32 {
                guest::old_saves(&$builder)
            }
        }
    };
}

#[cfg(target_os = "wasi")]
#[path = "guest.rs"]
#[allow(unsafe_code)] // the host's functions
pub mod guest;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Clone, Default)]
    struct Mem(Arc<Mutex<Vec<u8>>>);
    impl Store for Mem {
        fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
            buf.copy_from_slice(self.0.lock().unwrap().get(off as usize..off as usize + buf.len()).context("past the end")?);
            Ok(())
        }
        fn write_at(&self, off: u64, data: &[u8]) -> Result<()> {
            let mut m = self.0.lock().unwrap();
            let end = off as usize + data.len();
            if m.len() < end {
                m.resize(end, 0);
            }
            m[off as usize..end].copy_from_slice(data);
            Ok(())
        }
        fn size(&self) -> Result<u64> {
            Ok(self.0.lock().unwrap().len() as u64)
        }
        fn truncate(&self, len: u64) -> Result<()> {
            self.0.lock().unwrap().truncate(len as usize);
            Ok(())
        }
        fn flush(&self) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn work_files_are_a_folder_and_give_their_space_back() {
        let stores = vec![Mem::default(); 1].into_iter().chain([Mem::default(), Mem::default()]).collect::<Vec<_>>();
        let work = Work::new(stores.clone());
        let half = vec![7; FULL as usize / 2];
        for name in ["a/1", "a/2", "b/3", "b/4"] {
            work.write(name, &half).unwrap();
        }
        work.write("a/empty", b"").unwrap();
        let sizes = || stores.iter().map(|s| s.size().unwrap()).collect::<Vec<_>>();
        assert_eq!(sizes(), [FULL, FULL, 0]);
        assert_eq!(work.list("").unwrap().iter().map(|e| (&*e.name, e.is_dir)).collect::<Vec<_>>(), [("a", true), ("b", true)]);
        assert_eq!((work.read("a/2").unwrap(), work.read("a/empty").unwrap(), work.size("b/3").unwrap()), (half.clone(), vec![], FULL / 2));
        // (a name that only begins like it stays)
        work.write("ab", b"beside").unwrap();
        work.remove_all("a").unwrap();
        assert_eq!(sizes(), [0, FULL, 6]);
        assert!(work.exists("ab") && !work.exists("a/1") && work.read("a/1").is_err());
        // written over: what it was is gone
        work.write("ab", b"again").unwrap();
        assert_eq!(work.read("ab").unwrap(), b"again");
        // no store left: the present one grows
        work.write("c", &vec![1; FULL as usize]).unwrap();
        work.write("d", &vec![2; FULL as usize]).unwrap();
        work.write("e", b"last").unwrap();
        assert_eq!((work.read("e").unwrap(), work.read("d").unwrap()[0], work.read("b/4").unwrap()), (b"last".to_vec(), 2, half));
        work.remove_all("").unwrap();
        assert_eq!(sizes(), [0, 0, 0]);
    }
}
