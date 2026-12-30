//! Finds copies of the same game and keeps only one of them.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::library::{Game, sidecars};
use crate::nds::Health;
use crate::store::Stats;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// Same game, header and size.
    SameDump,
    /// Same game, but another revision, a patched ROM or a damaged dump.
    OtherVersion,
    /// The same game for different regions.
    OtherRegion,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub kind: Kind,
    /// Indices of the games, the suggested one first.
    pub games: Vec<usize>,
}

/// `is_blank` tells whether a save is known to hold nothing.
pub fn find(games: &[Game], stats: &Stats, is_blank: impl Fn(&Path) -> bool) -> Vec<Group> {
    let mut families: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, game) in games.iter().enumerate() {
        let code = &game.info.game_code;
        let family = match code.get(..3) {
            Some(family) if code.len() == 4 => family.to_owned(),
            _ => game.key(),
        };
        families.entry(family).or_default().push(i);
    }
    let mut groups: Vec<_> = families
        .into_values()
        .filter(|members| members.len() > 1)
        .map(|mut members| {
            let all_same = |f: &dyn Fn(&Game) -> (String, u64)| {
                members
                    .iter()
                    .all(|i| f(&games[*i]) == f(&games[members[0]]))
            };
            // Modified GBA games often have the header and the size of the original, and
            // only their whole content would tell.
            let is_gba = games[members[0]].is_gba();
            let kind = if !is_gba && all_same(&|g| (g.key(), g.size)) {
                Kind::SameDump
            } else if all_same(&|g| (g.info.game_code.clone(), 0)) {
                Kind::OtherVersion
            } else {
                Kind::OtherRegion
            };
            members.sort_by_key(|i| {
                let game = &games[*i];
                let progress = game.save.as_ref().filter(|s| !is_blank(&s.path));
                (
                    Reverse(progress.map(|s| s.modified)),
                    game.info.health != Health::Ok,
                    Reverse(game.last_played(stats)),
                    game.path.components().count(),
                    game.path.clone(),
                )
            });
            Group {
                kind,
                games: members,
            }
        })
        .collect();
    groups.sort_by_key(|g| g.kind);
    groups
}

/// Removes a game with its saves, provided that `keep` stays. Returns the
/// number of files removed.
pub fn discard(
    rom: &Path,
    keep: &Path,
    remove: impl Fn(&Path) -> io::Result<()>,
) -> io::Result<usize> {
    // Fails if the copy to keep is gone, and catches links to the same file.
    if rom.canonicalize()? == keep.canonicalize()? {
        return Err(io::Error::other("both are the same file"));
    }
    let kept = sidecars(keep);
    let mut files: Vec<PathBuf> = sidecars(rom);
    files.retain(|f| !kept.contains(f));
    files.insert(0, rom.to_owned());
    for file in &files {
        log::debug!("discarding {}", file.display());
        remove(file)?;
    }
    Ok(files.len())
}

/// Moves a file to the system's trash.
pub fn trash(path: &Path) -> io::Result<()> {
    #[allow(unused_mut)]
    let mut context = trash::TrashContext::default();
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        // The other method controls the Finder, which needs a permission.
        context.set_delete_method(DeleteMethod::NsFileManager);
    }
    context.delete(path).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nds::synthetic_rom;
    use std::fs;
    use std::time::{Duration, UNIX_EPOCH};

    fn game(dir: &Path, file: &str, code: &str, color: u16, save: Option<u64>) -> Game {
        let path = dir.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, synthetic_rom("T", code, "Game\nMe", color)).unwrap();
        if let Some(time) = save {
            let save = fs::File::create(path.with_extension("sav")).unwrap();
            let time = UNIX_EPOCH + Duration::from_secs(time);
            save.set_modified(time).unwrap();
        }
        Game::load(path).unwrap()
    }

    #[test]
    fn suggests_the_newest_save_with_progress() {
        let dir = tempfile::tempdir().unwrap();
        let games = [
            game(dir.path(), "a.nds", "AMCE", 0, None),
            game(dir.path(), "b.nds", "AMCE", 0, Some(100)),
            game(dir.path(), "old/c.nds", "AMCE", 0, Some(200)),
            game(dir.path(), "blank.nds", "AMCE", 0, Some(300)),
            game(dir.path(), "it.nds", "ADAI", 0, None),
            game(dir.path(), "es.nds", "ADAS", 0, Some(5)),
            game(dir.path(), "alone.nds", "YYYE", 0, None),
        ];
        let groups = find(&games, &Stats::default(), |p| p.ends_with("blank.sav"));
        assert_eq!(groups.len(), 2);
        assert_eq!((groups[0].kind, groups[0].games[0]), (Kind::SameDump, 2));
        assert_eq!(groups[0].games.len(), 4);
        assert_eq!((groups[1].kind, groups[1].games[0]), (Kind::OtherRegion, 5));
    }

    #[test]
    fn never_takes_gba_games_for_plain_copies() {
        let dir = tempfile::tempdir().unwrap();
        let gba = |file: &str| {
            let path = dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, conchiglia_core::gba::synthetic_rom("T", "BPEE")).unwrap();
            let info = conchiglia_core::gba::read(&path).unwrap();
            Game::new(path, 256, info, Vec::new())
        };
        let games = [gba("a/game.gba"), gba("b/game.gba")];
        assert_eq!(games[0].key(), games[1].key());
        let groups = find(&games, &Stats::default(), |_| false);
        assert_eq!((groups.len(), groups[0].kind), (1, Kind::OtherVersion));
    }

    #[test]
    fn discards_a_copy_with_its_save_only() {
        let dir = tempfile::tempdir().unwrap();
        let keep = game(dir.path(), "a.nds", "AMCE", 0, Some(1)).path;
        let other = game(dir.path(), "b.nds", "AMCE", 0, Some(2)).path;
        let remove = |p: &Path| fs::remove_file(p);
        assert!(discard(&keep, &keep, remove).is_err());
        assert!(discard(&other, &dir.path().join("gone.nds"), remove).is_err());
        assert!(other.exists());
        assert_eq!(discard(&other, &keep, remove).unwrap(), 2);
        assert!(keep.exists() && keep.with_extension("sav").exists());
        assert!(!other.exists() && !other.with_extension("sav").exists());
    }
}
