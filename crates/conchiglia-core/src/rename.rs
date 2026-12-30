//! Safe batch renaming: plan, preview, apply, undo. Never overwrites a file.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::library::{Game, sidecars, stem};
use crate::nds::Language;

pub const DEFAULT_TEMPLATE: &str = "{title} ({region}) [{code}]";
/// Leaves room for extensions within the usual 255 byte limit.
const MAX_STEM_BYTES: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    Unchanged,
    /// Another file already has, or is about to get, this name.
    Conflict,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub from: PathBuf,
    pub to: PathBuf,
    pub status: Status,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Move {
    pub from: PathBuf,
    pub to: PathBuf,
}

impl Move {
    pub fn reversed(&self) -> Self {
        Self {
            from: self.to.clone(),
            to: self.from.clone(),
        }
    }
}

pub fn file_stem(game: &Game, template: &str, language: Language) -> String {
    // Each value is inserted in a single pass, so braces inside a title are
    // never expanded again.
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find('}') else { break };
        match &rest[..=end] {
            "{title}" => out.push_str(&game.title(language)),
            "{region}" => match game.info.region() {
                "Unknown" => {}
                region => out.push_str(region),
            },
            "{code}" => out.push_str(&game.info.game_code),
            "{publisher}" => out.push_str(&game.info.publisher(language).unwrap_or_default()),
            other => out.push_str(other),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    // Homebrew has no region or code; do not leave empty brackets behind.
    sanitize(&out.replace("()", "").replace("[]", ""))
}

/// Makes a name valid on Windows, macOS, Linux and FAT-formatted SD cards.
pub fn sanitize(name: &str) -> String {
    let replaced = name.replace(": ", " - ");
    let mut clean = String::new();
    for c in replaced.chars() {
        let c = match c {
            ':' | '/' | '\\' | '|' => '-',
            '"' => '\'',
            '?' | '*' | '<' | '>' => continue,
            c if c.is_control() => ' ',
            c => c,
        };
        if c != ' ' || !clean.ends_with(' ') {
            clean.push(c);
        }
        if clean.len() >= MAX_STEM_BYTES {
            break;
        }
    }
    let clean = clean
        .trim_start()
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    let base = clean.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.as_bytes()[3].is_ascii_digit());
    if clean.is_empty() || reserved || clean.starts_with('.') {
        format!("_{clean}")
    } else {
        clean.to_owned()
    }
}

pub fn plan(games: &[&Game], template: &str, language: Language) -> Vec<Plan> {
    let mut plans: Vec<_> = games
        .iter()
        .map(|g| {
            let stem = file_stem(g, template, language);
            plan_with(&g.path, &g.sidecars, &stem)
        })
        .collect();
    let mut targets: HashMap<String, usize> = HashMap::new();
    for plan in &plans {
        *targets.entry(folded(&plan.to)).or_default() += 1;
    }
    for plan in &mut plans {
        if plan.status == Status::Ready && targets[&folded(&plan.to)] > 1 {
            plan.status = Status::Conflict;
        }
    }
    plans
}

pub fn plan_one(rom: &Path, new_stem: &str) -> Plan {
    plan_with(rom, &sidecars(rom), new_stem)
}

fn plan_with(rom: &Path, sidecars: &[PathBuf], new_stem: &str) -> Plan {
    let to = with_stem(rom, new_stem);
    let status = if to == rom {
        Status::Unchanged
    } else if moves_for(rom, sidecars, new_stem)
        .iter()
        .any(|m| is_taken(&m.from, &m.to))
    {
        Status::Conflict
    } else {
        Status::Ready
    };
    Plan {
        from: rom.to_owned(),
        to,
        status,
    }
}

/// Renames a ROM and its saves as one unit: if any step fails, the steps
/// already taken are reverted.
pub fn apply(plan: &Plan) -> io::Result<Vec<Move>> {
    // Looked up again, in case a save appeared since the plan was made.
    let moves = moves_for(&plan.from, &sidecars(&plan.from), &stem(&plan.to));
    run(&moves)?;
    Ok(moves)
}

pub fn undo(moves: &[Move]) -> io::Result<()> {
    let reversed: Vec<_> = moves.iter().rev().map(Move::reversed).collect();
    run(&reversed)
}

pub fn run(moves: &[Move]) -> io::Result<()> {
    for (done, step) in moves.iter().enumerate() {
        if let Err(error) = move_file(step) {
            for step in moves[..done].iter().rev() {
                log::warn!("rolling back {}", step.to.display());
                let _ = fs::rename(&step.to, &step.from);
            }
            return Err(error);
        }
    }
    Ok(())
}

fn move_file(step: &Move) -> io::Result<()> {
    if is_taken(&step.from, &step.to) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists", step.to.display()),
        ));
    }
    log::debug!("rename {} -> {}", step.from.display(), step.to.display());
    fs::rename(&step.from, &step.to)
}

fn moves_for(rom: &Path, sidecars: &[PathBuf], new_stem: &str) -> Vec<Move> {
    std::iter::once(rom.to_owned())
        .chain(sidecars.iter().cloned())
        .map(|from| Move {
            to: with_stem(&from, new_stem),
            from,
        })
        .collect()
}

/// `Path::with_extension` would mangle stems that contain dots.
fn with_stem(path: &Path, new_stem: &str) -> PathBuf {
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!("{new_stem}.{extension}"))
}

/// Whether `to` belongs to a different file. On case-insensitive disks
/// `mario.nds` and `Mario.nds` are the same file, and that rename is fine.
pub fn is_taken(from: &Path, to: &Path) -> bool {
    if fs::symlink_metadata(to).is_err() {
        return false;
    }
    let same_file = folded(from) == folded(to)
        && matches!((fs::canonicalize(from), fs::canonicalize(to)), (Ok(a), Ok(b)) if a == b);
    !same_file
}

fn folded(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nds::synthetic_rom;

    fn game(dir: &Path, file: &str, code: &str, title: &str) -> Game {
        let path = dir.join(file);
        fs::write(&path, synthetic_rom("T", code, title, 0)).unwrap();
        Game::load(path).unwrap()
    }

    #[test]
    fn sanitizes_names() {
        assert_eq!(sanitize("Zelda: Phantom / A?"), "Zelda - Phantom - A");
        assert_eq!(sanitize("Mr. "), "Mr");
        assert_eq!(sanitize("con"), "_con");
        assert_eq!(sanitize("???"), "_");
        assert_eq!(sanitize("../x"), "_..-x");
        assert!(sanitize(&"é".repeat(400)).len() <= MAX_STEM_BYTES + 4);
    }

    #[test]
    fn renames_with_saves_and_undoes() {
        let dir = tempfile::tempdir().unwrap();
        let at = |f: &str| dir.path().join(f);
        let g = game(dir.path(), "0123.nds", "AMCE", "MARIO KART DS\nNintendo");
        fs::write(at("0123.sav"), "save").unwrap();

        let plans = plan(&[&g], DEFAULT_TEMPLATE, Language::English);
        assert_eq!(plans[0].status, Status::Ready);
        let moves = apply(&plans[0]).unwrap();
        assert!(at("MARIO KART DS (USA) [AMCE].nds").exists());
        assert_eq!(
            fs::read(at("MARIO KART DS (USA) [AMCE].sav")).unwrap(),
            b"save"
        );
        assert!(!at("0123.sav").exists());

        undo(&moves).unwrap();
        assert!(at("0123.nds").exists() && at("0123.sav").exists());
    }

    #[test]
    fn never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let at = |f: &str| dir.path().join(f);
        let a = game(dir.path(), "a.nds", "AMCE", "Same");
        let b = game(dir.path(), "b.nds", "AMCE", "Same");
        let plans = plan(&[&a, &b], "{title}", Language::English);
        assert!(plans.iter().all(|p| p.status == Status::Conflict));

        // A leftover save under the new name blocks the rename too.
        fs::write(at("a.sav"), "mine").unwrap();
        fs::write(at("Same.sav"), "other").unwrap();
        let blocked = plan_one(&a.path, "Same");
        assert_eq!(blocked.status, Status::Conflict);
        assert!(apply(&blocked).is_err());
        assert!(at("a.nds").exists(), "the ROM must be rolled back");
        assert_eq!(fs::read(at("Same.sav")).unwrap(), b"other");
    }

    #[test]
    fn allows_changing_only_case_and_ignores_braces_in_titles() {
        let dir = tempfile::tempdir().unwrap();
        let g = game(dir.path(), "mario.nds", "AMCE", "{code}");
        let p = plan_one(&g.path, "Mario");
        assert_eq!(p.status, Status::Ready);
        apply(&p).unwrap();
        assert_eq!(
            file_stem(&g, "{title} {nope} {", Language::English),
            "{code} {nope} {"
        );
        let homebrew = game(dir.path(), "h.nds", "####", "Tool\nMe");
        assert_eq!(
            file_stem(&homebrew, DEFAULT_TEMPLATE, Language::English),
            "Tool"
        );
    }
}
