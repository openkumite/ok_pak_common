//! The command line every pak builder has.

use crate::builder::{Files, Game, Input, InputKind, Job, PakBuilder, Source, Sources};
use crate::module::{Manifest, API};
use anyhow::{bail, ensure, Context, Result};
use ok_converter_common::disc::{StdFolder, TempStore};
use ok_converter_common::io::{print_line, StdFs, Store};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

impl Files {
    /// The copy at `path` on this computer.
    pub fn at(path: &Path, kind: InputKind) -> Result<Self> {
        ensure!(path.exists(), "there is nothing at {}", path.display());
        if path.is_dir() && kind == InputKind::Folder {
            return Ok(Self::Folder(Box::new(StdFs(path.into()))));
        }
        if path.is_dir() {
            return Self::image(Box::new(StdFolder(path.into()))).with_context(|| path.display().to_string());
        }
        let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        Ok(Self::Image { folder: Box::new(StdFolder(dir.into())), name: path.file_name().unwrap_or_default().to_string_lossy().into_owned() })
    }
}

/// Build the pak file `out`, whole or not at all: one cut short never takes the place of a good one.
pub fn build_file(builder: &dyn PakBuilder, game: &str, from: &Sources, out: &Path, log: &(dyn Fn(&str) + Sync), cancelled: &(dyn Fn() -> bool + Sync), written: &AtomicU64) -> Result<()> {
    let (part, work) = (out.with_extension("part"), out.with_extension("work"));
    std::fs::create_dir(&work).with_context(|| format!("cannot make {}", work.display()))?;
    let made = (|| {
        let scratch = || -> Result<Arc<dyn Store>> { Ok(Arc::new(TempStore::new(&work)?)) };
        let files = StdFs(work.join("files"));
        let jobs = std::thread::available_parallelism().map_or(1, |n| n.get());
        let mut file = BufWriter::new(std::fs::File::create(&part).with_context(|| part.display().to_string())?);
        builder.build(game, from, &Job { log, cancelled, work: &files, scratch: &scratch, jobs, written }, &mut file)?;
        file.flush()?;
        file.get_ref().sync_all()?;
        drop(file);
        std::fs::rename(&part, out).with_context(|| out.display().to_string())
    })();
    let _ = std::fs::remove_dir_all(&work);
    if made.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    made
}

/// About how much making the pak writes: each copy's [`Input::bytes`] without the parts left out.
fn expected(game: &Game, from: &Sources) -> u64 {
    game.inputs.iter().filter_map(|i| Some(i.written(&from.get(i.id)?.skip))).sum()
}

fn usage(games: &[Game]) -> String {
    let mut text = String::from("usage: GAME OUT.pak --INPUT PATH ... [--without INPUT/PART]\n");
    for g in games {
        text += &format!("\n{}: {}\n", g.id, g.name);
        for Input { id, name, required, about, optional, .. } in g.inputs {
            text += &format!("  --{id} PATH  {name}{}. {about}\n", if *required { "" } else { " (optional)" });
            for p in *optional {
                text += &format!("    --without {id}/{}\n", p.id);
            }
        }
    }
    text
}

fn sources(game: &Game, args: &[String]) -> Result<Sources> {
    let mut from = Sources::new();
    let (pairs, rest) = args.as_chunks::<2>();
    ensure!(rest.is_empty(), "{} needs a value", rest.concat());
    for [option, value] in pairs {
        let id = option.strip_prefix("--").with_context(|| format!("{option} is not an option"))?;
        if id == "without" {
            continue;
        }
        let input = game.inputs.iter().find(|i| i.id == id).with_context(|| format!("{} takes no {option}", game.name))?;
        from.insert(id.into(), Source { files: Files::at(Path::new(value), input.kind)?, skip: Vec::new() });
    }
    for [_, value] in pairs.iter().filter(|[o, _]| o == "--without") {
        let known = value.split_once('/').filter(|(id, part)| game.inputs.iter().any(|i| i.id == *id && i.optional.iter().any(|p| p.id == *part)));
        let (id, part) = known.with_context(|| format!("there is no part {value}"))?;
        from.get_mut(id).with_context(|| format!("--without {value} needs --{id}"))?.skip.push(part.into());
    }
    if let Some(i) = game.inputs.iter().find(|i| i.required && !from.contains_key(i.id)) {
        bail!("{} needs --{} PATH: {}", game.name, i.id, i.name);
    }
    Ok(from)
}

/// The whole program.
pub fn main(builder: &dyn PakBuilder) -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [option, wasm, id, version, out] = &args[..]
        && option == "--module"
    {
        let manifest = Manifest { api: API, id: id.clone(), version: version.clone(), games: builder.games().to_vec() };
        let file = std::fs::File::create(out).with_context(|| out.clone())?;
        kumite_pak::builder::write(BufWriter::new(file), &serde_json::to_vec_pretty(&manifest)?, &std::fs::read(wasm).with_context(|| wasm.clone())?)?.flush()?;
        return Ok(());
    }
    let [game, out, rest @ ..] = &args[..] else {
        print_line(&usage(builder.games()));
        return Ok(());
    };
    let game = crate::builder::game(builder.games(), game).with_context(|| usage(builder.games()))?;
    let (from, written) = (sources(game, rest)?, AtomicU64::new(0));
    build_file(builder, game.id, &from, Path::new(out), &print_line, &|| false, &written)?;
    print_line(&format!("{out}: wrote {} MB, expected about {} MB", written.into_inner() / 1_000_000, expected(game, &from) / 1_000_000));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::{game, Out, Pak, Part};

    struct Demo;
    const DISC: Input =
        Input { id: "disc", name: "Demo disc", about: "", choose: "", required: true, kind: InputKind::Image, types: &[], bytes: 1, optional: &[Part { id: "music", name: "MUSIC", bytes: 1 }] };
    impl PakBuilder for Demo {
        fn games(&self) -> &'static [Game] {
            &[Game { id: "demo", name: "Demo", version: "1", data: 0, stage: None, inputs: &[DISC, Input { id: "maps", required: false, kind: InputKind::Folder, optional: &[], ..DISC }] }]
        }
        fn logic(&self) -> &'static [u8] {
            b"\0asm\x01\0\0\0"
        }
        fn build(&self, id: &str, from: &Sources, job: &Job, out: &mut dyn Out) -> Result<()> {
            let pak = Pak::new(game(self.games(), id)?, b"\0asm\x01\0\0\0", job, out)?;
            job.work.write("half", b"x")?;
            ensure!(from["disc"].skip.is_empty(), "stopped half way");
            pak.finish()
        }
    }

    #[test]
    fn a_failed_pak_leaves_the_old_one_and_no_work_files() {
        let dir = std::env::temp_dir().join(format!("ok_pak_common_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (out, disc) = (dir.join("demo.pak"), dir.join("disc.iso"));
        std::fs::write(&disc, b"").unwrap();
        let make = |more: &[&str]| {
            let args: Vec<String> = ["--disc", disc.to_str().unwrap()].iter().chain(more).map(|a| a.to_string()).collect();
            build_file(&Demo, "demo", &sources(&Demo.games()[0], &args)?, &out, &|_| {}, &|| false, &AtomicU64::new(0))
        };
        make(&[]).unwrap();
        let good = std::fs::read(&out).unwrap();
        assert_eq!(make(&["--without", "disc/music"]).unwrap_err().to_string(), "stopped half way");
        assert_eq!(std::fs::read(&out).unwrap(), good);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        assert!(make(&["--without", "disc/voices"]).is_err() && make(&["--maps", "nowhere"]).is_err() && make(&["--other", "x"]).is_err() && make(&["--maps"]).is_err());
        assert!(sources(&Demo.games()[0], &[]).err().unwrap().to_string().contains("--disc"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
