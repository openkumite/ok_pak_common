//! The PS2 game's install (engine addition: a separate game beside the main one): its folder in the
//! game data (`br3/`), its manifest and quick check, its fighters, stages and music.
//!
//! The data is written by `ok_br3_converter`'s `runtime::Converter` (the setup's CONVERT DISC IMAGE given the BR3
//! disc, or `okconv-br3 runtime IMAGE OUT`): `manifest.json` (`game`, `format`, `source`, `fighters`, `stages`,
//! `music`, `files` with size and CRC-32), `models/CHR/<XX>/<nnnn>.glb`, `models/STG/<nnn>/stage.glb`,
//! `audio/music/<Mnn>.adp`, `audio/se/…`, `game/…` (the executable, scripts and motion banks, verbatim) and
//! `data/names.json`. Only this game's start reads it; the main game's record and check never look at it.

use serde::Deserialize;

/// The install's folder in the game data.
pub const BR3_DIR: &str = "br3";
/// `manifest.json` `game` of this data.
pub const GAME: &str = "Bloody Roar 3 (USA) SLUS-20212";
pub const GAME_EU: &str = "Bloody Roar 3 (Europe) SLES-50203";
const TITLE: &str = "game/image00/ISSHIKI/TITLE/TITLE.SEQ";

// A manifest may select an edition, never a path on the host.
fn program_path(game: &str) -> Option<&'static str> {
    match game {
        GAME => Some("game/SLUS_202.12"),
        GAME_EU => Some("game/SLES_502.03"),
        _ => None,
    }
}

/// The data formats this build reads (`manifest.json` `format`).
pub const FORMAT_MIN: u32 = 1;
pub const FORMAT_MAX: u32 = 2;

/// Pack paths and card names use slash-separated components on every platform.
pub fn safe_path(path: &str) -> bool {
    !path.contains(['\\', ':', '\0']) && path.split('/').all(|p| !matches!(p, "" | "." | ".."))
}

/// The quick check's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Br3Verdict {
    /// no `manifest.json`
    Absent,
    Ok,
    /// unusable (why)
    Broken(String),
}

impl Br3Verdict {
    pub fn usable(&self) -> bool {
        *self == Br3Verdict::Ok
    }

    /// The setup screen's line about it.
    pub fn note(&self) -> String {
        match self {
            Br3Verdict::Absent => "Bloody Roar 3: not installed.".into(),
            Br3Verdict::Ok => "Bloody Roar 3: installed.".into(),
            Br3Verdict::Broken(e) => format!("Bloody Roar 3: damaged, not used ({e})."),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Fighter {
    /// the folder's code (`ALI`, `YUG` …)
    pub code: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub full: Option<String>,
    /// the main models' stems: `0c00` human form, `0c10` beast form of costume c
    pub models: Vec<String>,
}

impl Fighter {
    pub fn label(&self) -> &str {
        self.full.as_deref().or(self.name.as_deref()).unwrap_or(&self.code)
    }

    /// The costumes (0, 1, 2 …) that have both forms.
    pub fn costumes(&self) -> Vec<u8> {
        (0..10u8).filter(|c| self.model(*c, false).is_some() && self.model(*c, true).is_some()).collect()
    }

    /// The model file of costume `costume` in human or beast form, if the data has it.
    pub fn model(&self, costume: u8, beast: bool) -> Option<String> {
        let stem = format!("0{costume}{}0", if beast { 1 } else { 0 });
        self.models.contains(&stem).then(|| format!("models/CHR/{}/{stem}.glb", self.code))
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Stage {
    /// `001` …
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
}

impl Stage {
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }

    pub fn file(&self) -> String {
        format!("models/STG/{}/stage.glb", self.id)
    }

    /// The music the game plays on it (stage N plays track M(N+1)), when the data has it.
    pub fn music(&self, tracks: &[String]) -> Option<String> {
        let n: u32 = self.id.parse().ok()?;
        let t = format!("M{:02}", n + 1);
        tracks.contains(&t).then(|| format!("audio/music/{t}.adp"))
    }
}

#[derive(Debug, Deserialize)]
struct FileEntry {
    size: u64,
}

#[derive(Debug, Deserialize)]
struct Raw {
    game: String,
    format: u32,
    #[serde(default)]
    source: String,
    fighters: Vec<Fighter>,
    stages: Vec<Stage>,
    #[serde(default)]
    music: Vec<String>,
    files: std::collections::BTreeMap<String, FileEntry>,
}

/// What the install holds.
#[derive(Clone, Debug)]
pub struct Br3Data {
    pub program: &'static str,
    pub source: String,
    pub fighters: Vec<Fighter>,
    pub stages: Vec<Stage>,
    pub music: Vec<String>,
}

/// True when `m` is this data's manifest (a manifest of other data is not looked at further).
pub fn is_br3_manifest(m: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct G {
        game: String,
    }
    serde_json::from_slice::<G>(m).is_ok_and(|g| program_path(&g.game).is_some())
}

/// The quick check: the manifest is this data's, of a format this build reads, with fighters and stages, and every
/// file it lists has its size (`size`: a file's size, None when missing).
pub fn quick_check(manifest: Option<&[u8]>, size: &dyn Fn(&str) -> Option<u64>) -> (Br3Verdict, Option<Br3Data>) {
    let Some(m) = manifest else { return (Br3Verdict::Absent, None) };
    let raw: Raw = match serde_json::from_slice(m) {
        Ok(r) => r,
        Err(e) => return (Br3Verdict::Broken(format!("its manifest.json: {e}")), None),
    };
    let Some(program) = program_path(&raw.game) else {
        return (Br3Verdict::Broken(format!("its manifest.json is of {}", raw.game)), None);
    };
    if raw.format < FORMAT_MIN {
        return (Br3Verdict::Broken(format!("made by an older converter (format {}): convert it again", raw.format)), None);
    }
    if raw.format > FORMAT_MAX {
        return (Br3Verdict::Broken(format!("made by a newer version (format {}): update the game", raw.format)), None);
    }
    if raw.fighters.is_empty() || raw.stages.is_empty() {
        return (Br3Verdict::Broken("no fighters or no stages".into()), None);
    }
    if raw.format >= 2 {
        for path in [program, TITLE] {
            if raw.files.get(path).is_none_or(|file| file.size == 0) {
                return (Br3Verdict::Broken(format!("{path} missing from manifest")), None);
            }
        }
    }
    for (path, f) in &raw.files {
        if !safe_path(path) {
            return (Br3Verdict::Broken(format!("{path}: not a path inside the install")), None);
        }
        match size(path) {
            Some(n) if n == f.size => {}
            Some(n) => return (Br3Verdict::Broken(format!("{path}: {n} bytes, {} expected", f.size)), None),
            None => return (Br3Verdict::Broken(format!("{path} is missing")), None),
        }
    }
    for f in &raw.fighters {
        if let Some(p) = f.model(0, false).filter(|p| !raw.files.contains_key(p)) {
            return (Br3Verdict::Broken(format!("{p} is not listed")), None);
        }
    }
    (Br3Verdict::Ok, Some(Br3Data { program, source: raw.source, fighters: raw.fighters, stages: raw.stages, music: raw.music }))
}

/// `quick_check` of the install folder `dir`.
pub fn check_dir(dir: &std::path::Path) -> (Br3Verdict, Option<Br3Data>) {
    let manifest = match super::manifest::read_json(&dir.join("manifest.json")) {
        Ok(m) => m,
        Err(e) => return (Br3Verdict::Broken(e), None),
    };
    let size = |p: &str| kumite_fs::size(&dir.join(p));
    quick_check(manifest.as_deref(), &size)
}

/// Read the program selected by a checked install for the desktop demo and VM tools.
pub fn read_program(dir: &std::path::Path) -> Result<Vec<u8>, String> {
    let (verdict, data) = check_dir(dir);
    let data = data.ok_or_else(|| verdict.note())?;
    kumite_fs::read(&dir.join(data.program)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(format: u32, size: u64) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "game": GAME, "format": format, "source": "bin",
            "fighters": [{"code": "ALI", "name": "Alice", "full": "Alice (Rabbit)", "models": ["0000", "0010", "0100"]}],
            "stages": [{"id": "001", "name": "Dino Museum"}],
            "music": ["M01", "M02"],
            "files": {"models/CHR/ALI/0000.glb": {"size": size, "crc32": 1}},
        }))
        .unwrap()
    }

    #[test]
    fn program_must_match_the_manifest_region() {
        for (game, expected, other) in [(GAME, "game/SLUS_202.12", "game/SLES_502.03"), (GAME_EU, "game/SLES_502.03", "game/SLUS_202.12")] {
            let mut m: serde_json::Value = serde_json::from_slice(&manifest(2, 10)).unwrap();
            m["game"] = game.into();
            m["files"][TITLE] = serde_json::json!({"size":10});
            m["files"][other] = serde_json::json!({"size":10});
            let check = |m: &serde_json::Value| quick_check(Some(&serde_json::to_vec(m).unwrap()), &|_| Some(10)).1;
            assert!(check(&m).is_none());
            m["files"].as_object_mut().unwrap().remove(other);
            m["files"][expected] = serde_json::json!({"size":10});
            assert_eq!(check(&m).unwrap().program, expected);
            m["files"].as_object_mut().unwrap().remove(TITLE);
            assert!(check(&m).is_none());
        }
    }

    #[test]
    fn verdicts() {
        let size = |p: &str| (p == "models/CHR/ALI/0000.glb").then_some(10);
        assert_eq!(quick_check(None, &size).0, Br3Verdict::Absent);
        let (v, d) = quick_check(Some(&manifest(1, 10)), &size);
        assert_eq!(v, Br3Verdict::Ok);
        let d = d.unwrap();
        assert_eq!(d.fighters[0].costumes(), [0]);
        assert_eq!(d.fighters[0].model(0, true).as_deref(), Some("models/CHR/ALI/0010.glb"));
        assert_eq!(d.fighters[0].model(1, true), None);
        assert_eq!(d.stages[0].music(&d.music).as_deref(), Some("audio/music/M02.adp"));
        assert!(matches!(quick_check(Some(&manifest(1, 11)), &size).0, Br3Verdict::Broken(_)));
        assert!(matches!(quick_check(Some(&manifest(FORMAT_MAX + 1, 10)), &size).0, Br3Verdict::Broken(e) if e.contains("newer")));
        assert!(matches!(quick_check(Some(b"{}"), &size).0, Br3Verdict::Broken(_)));
        assert!(is_br3_manifest(&manifest(1, 10)) && !is_br3_manifest(b"{\"game\":\"x\"}"));
    }
}
