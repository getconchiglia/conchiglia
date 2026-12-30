//! Finds out which game a save file belongs to when its name does not say.
//!
//! Flash cards often number their saves, so the content matters more than the
//! name: many games write their own name, code or a fixed mark into the save.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use serde::{Deserialize, Serialize};

use crate::index::{Index, Stamp, is_in_cloud};
use crate::library::{Game, searchable, stem};
use crate::rename::{Move, is_taken, run};

/// DS saves are at most 8 MB. Anything far bigger is something else.
const MAX_SIZE: u64 = 32 * 1024 * 1024;
const MAX_STRINGS: usize = 300;
/// Added by some flash cards to every save, also to empty ones.
const CARD_MARK: &[u8] = b"NMSY";
/// Suggestions below this are left for the user to decide.
const CONFIDENT: u32 = 60;
/// How far ahead of the second best game a suggestion has to be.
const CLEAR_LEAD: u32 = 8;

/// Marks that do not contain the title of their game, with the game code
/// without its region. All the parts have to be there.
const MARKS: [(&[&str], &str); 14] = [
    (&["MKDSSV"], "AMC"),
    (&["Mario2d"], "A2D"),
    (&["mario8000"], "ASM"),
    (&["PANEL"], "A8N"),
    (&["POKE_DUNGEON"], "APH"),
    (&["MLRPG2"], "ARM"),
    (&["DRAGON BALL DS"], "CDZ"),
    (&["SIMPSONS DS"], "YSZ"),
    (&["YuGiWC07"], "AY7"),
    (&["NOU-DRILL-DS"], "AND"),
    (&["MOTTO-NOU-DS"], "ANM"),
    (&["HELLOKITTYBC"], "YUK"),
    // Characters and players rather than a title.
    (&["MRIO", "PECH", "SNIC"], "AY9"),
    (&["J.RICE", "T.OWENS", "M.STRAHAN"], "AM6"),
];

/// What a save says about itself.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Clues {
    /// Nothing was ever saved in it.
    pub blank: bool,
    head: Vec<u8>,
    strings: Vec<String>,
    /// The same, for games that store text as little-endian words.
    swapped: Vec<String>,
}

impl Clues {
    pub fn read(path: &Path) -> io::Result<Self> {
        if fs::metadata(path)?.len() > MAX_SIZE {
            return Err(io::Error::other("too big for a save"));
        }
        Ok(Self::of(&fs::read(path)?))
    }

    fn of(data: &[u8]) -> Self {
        let mut used = data.iter().filter(|b| !matches!(b, 0 | 0xFF)).count();
        if data.windows(CARD_MARK.len()).any(|w| w == CARD_MARK) {
            used -= CARD_MARK.len();
        }
        let swapped: Vec<u8> = data
            .as_chunks()
            .0
            .iter()
            .flat_map(|[a, b, c, d]| [*d, *c, *b, *a])
            .collect();
        let mut strings = strings(data.iter().copied());
        // UTF-16, at either alignment.
        for start in [0, 1] {
            let (wide, _) = data.get(start..).unwrap_or_default().as_chunks();
            strings.extend(self::strings(
                wide.iter()
                    .map(|[low, high]| if *high == 0 { *low } else { 0 }),
            ));
        }
        Self {
            blank: used <= 2,
            head: data[..data.len().min(8)].to_vec(),
            strings,
            swapped: self::strings(swapped.into_iter()),
        }
    }

    /// A few readable words, to help a person recognize the save.
    pub fn preview(&self) -> Option<String> {
        let readable = |s: &&String| {
            let letters = s.chars().filter(|c| c.is_alphabetic()).count();
            letters >= 4
                && letters * 10 >= s.len() * 8
                && s.to_lowercase().contains(['a', 'e', 'i', 'o', 'u'])
        };
        let words: Vec<_> = self
            .strings
            .iter()
            .filter(readable)
            .take(4)
            .map(|s| s.trim().chars().take(24).collect::<String>())
            .collect();
        (!words.is_empty()).then(|| words.join(", "))
    }

    fn contains(&self, text: &str) -> bool {
        let mut all = self.strings.iter().chain(&self.swapped);
        all.any(|s| s.contains(text))
    }

    /// Whether the first bytes are the same and say something.
    fn starts_like(&self, other: &Self) -> bool {
        let distinct: BTreeSet<_> = self.head.iter().collect();
        distinct.len() >= 5 && self.head == other.head
    }
}

/// Runs of printable characters that could be words.
fn strings(bytes: impl Iterator<Item = u8>) -> Vec<String> {
    let mut found = Vec::new();
    let mut run = String::new();
    for byte in bytes.chain([0]) {
        if (0x20..0x7F).contains(&byte) {
            run.push(byte as char);
            continue;
        }
        let letters = run.chars().filter(char::is_ascii_alphabetic);
        let distinct: BTreeSet<_> = letters.clone().collect();
        let plausible = distinct.len() >= 3 && letters.count() * 2 >= run.len();
        if plausible && run.as_bytes() != CARD_MARK && !found.contains(&run) {
            run.truncate(64);
            found.push(run.clone());
            if found.len() == MAX_STRINGS {
                break;
            }
        }
        run.clear();
    }
    found
}

/// Reads saves in the background, the first ones first. Saves in the second
/// list are only needed for comparison and are not worth a download.
pub fn investigate(
    wanted: Vec<PathBuf>,
    others: Vec<PathBuf>,
    index: Arc<Mutex<Index<Clues>>>,
    wake: impl Fn() + Send + 'static,
) -> Receiver<(PathBuf, Option<Clues>)> {
    let (results, receiver) = channel();
    thread::spawn(move || {
        let lock = || index.lock().unwrap_or_else(PoisonError::into_inner);
        let wanted = wanted.into_iter().map(|p| (p, true));
        for (path, needed) in wanted.chain(others.into_iter().map(|p| (p, false))) {
            let clues = fs::metadata(&path).ok().and_then(|metadata| {
                let stamp = Stamp::of(&metadata);
                let known = lock().get(&path, stamp);
                if known.is_some() || (!needed && is_in_cloud(&metadata)) {
                    return known;
                }
                match Clues::read(&path) {
                    Ok(clues) => {
                        log::debug!("read save {}", path.display());
                        lock().insert(path.clone(), stamp, clues.clone());
                        Some(clues)
                    }
                    Err(error) => {
                        log::warn!("cannot read {}: {error}", path.display());
                        None
                    }
                }
            });
            if results.send((path, clues)).is_err() {
                return;
            }
            wake();
        }
    });
    receiver
}

#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    /// Index of the game.
    pub game: usize,
    pub score: u32,
    pub reason: String,
}

/// Everything about a game that a save may refer to.
pub struct Profile {
    code: String,
    /// Words of each known title.
    titles: Vec<Vec<String>>,
    /// Its save, unless that is empty.
    save: Option<Clues>,
    has_save: bool,
}

impl Profile {
    /// `clues` are those of the save the game has now.
    pub fn new(game: &Game, clues: Option<&Clues>) -> Self {
        let mut titles: Vec<_> = game.info.titles().iter().map(|t| words(t)).collect();
        titles.push(words(&game.stem()));
        titles.retain(|t| !t.is_empty());
        titles.sort();
        titles.dedup();
        Self {
            code: game.info.game_code.clone(),
            titles,
            save: clues.filter(|c| !c.blank).cloned(),
            has_save: game.save.is_some() && clues.is_none_or(|c| !c.blank),
        }
    }
}

/// Games the save could belong to, best first.
pub fn candidates(path: &Path, clues: Option<&Clues>, games: &[Profile]) -> Vec<Match> {
    let name = words(&without_brackets(&stem(path)));
    let clues = clues.filter(|c| !c.blank);
    let quotes: Vec<_> = games.iter().map(|g| longest_quote(clues?, g)).collect();
    let mut matches: Vec<_> = games
        .iter()
        .enumerate()
        .filter_map(|(game, profile)| {
            let mut evidence = by_name(&stem(path), &name, profile);
            if let Some(clues) = clues {
                evidence.extend(by_content(clues, profile, games, game, &quotes));
            }
            evidence.sort_by_key(|(score, _)| Reverse(*score));
            let (best, reason) = evidence.first()?.clone();
            let more: u32 = evidence[1..].iter().map(|(score, _)| score / 4).sum();
            let vacancy = if profile.has_save { 0 } else { 10 };
            Some(Match {
                game,
                score: best + more + vacancy,
                reason,
            })
        })
        .collect();
    matches.sort_by_key(|m| (Reverse(m.score), m.game));
    matches
}

/// Pairs saves with games, each at most once, leaving out doubtful cases and
/// games that already have a save with something in it.
pub fn pair(candidates: &[Vec<Match>], games: &[Profile]) -> Vec<Option<usize>> {
    let mut sure: Vec<_> = candidates
        .iter()
        .enumerate()
        .filter_map(|(save, list)| {
            let best = list.first()?;
            let second = list.get(1).map_or(0, |m| m.score);
            (best.score >= CONFIDENT && best.score >= second + CLEAR_LEAD).then_some((
                Reverse(best.score),
                save,
                best.game,
            ))
        })
        .filter(|(_, _, game)| !games[*game].has_save)
        .collect();
    sure.sort();
    let mut result = vec![None; candidates.len()];
    for (_, save, game) in sure {
        if !result.contains(&Some(game)) {
            result[save] = Some(game);
        }
    }
    result
}

type Evidence = (u32, String);

fn by_name(stem: &str, name: &[String], game: &Profile) -> Vec<Evidence> {
    let mut found = Vec::new();
    let mut parts = stem.split(|c: char| !c.is_ascii_alphanumeric());
    if game.code.len() == 4 && parts.any(|p| p.eq_ignore_ascii_case(&game.code)) {
        found.push((100, "Game code in the file name".into()));
    }
    let total: usize = name.iter().map(String::len).sum();
    let shared = |title: &Vec<String>| -> usize {
        let known = name.iter().filter(|w| title.contains(w));
        known.map(String::len).sum()
    };
    let best = game.titles.iter().map(shared).max().unwrap_or(0);
    // One word in common is not enough, unless there is no other.
    if best >= 5 && best * 4 >= total * 3 {
        found.push(((70 * best / total) as u32, "Similar file name".into()));
    }
    found
}

fn by_content(
    clues: &Clues,
    game: &Profile,
    all: &[Profile],
    index: usize,
    quotes: &[Option<String>],
) -> Vec<Evidence> {
    let mut found = Vec::new();
    // Games of a series share code, so what also shows up in the save of a
    // different game proves little.
    let unique = |text: &str| {
        all.iter()
            .filter(|g| family(&g.code) != family(&game.code))
            .all(|g| g.save.as_ref().is_none_or(|s| !s.contains(text)))
    };
    if let Some(family) = family(&game.code) {
        let backwards = |s: &str| s.chars().rev().collect::<String>();
        if clues.contains(&game.code) || clues.contains(&backwards(&game.code)) {
            let score = if unique(&game.code) && unique(&backwards(&game.code)) {
                90
            } else {
                40
            };
            found.push((score, format!("{} inside the save", game.code)));
        }
        let mark = MARKS
            .iter()
            .find(|(parts, code)| *code == family && parts.iter().all(|p| clues.contains(p)));
        if let Some((parts, _)) = mark {
            found.push((80, format!("“{}” inside the save", parts[0])));
        }
    }
    if let Some(quote) = &quotes[index] {
        // A shorter part of the same words is explained by the other title.
        let mut others = quotes.iter().flatten();
        let beaten = others.any(|q| q.len() > quote.len() && q.contains(quote.as_str()));
        let score = 50 + quote.len().min(30) as u32 - if beaten { 15 } else { 0 };
        found.push((score, format!("“{quote}” inside the save")));
    }
    if game.save.as_ref().is_some_and(|s| clues.starts_like(s)) {
        found.push((60, "Looks like the save it has now".into()));
    }
    found
}

/// The longest part of one of the game's titles found in the save.
fn longest_quote(clues: &Clues, game: &Profile) -> Option<String> {
    let texts = clues.strings.iter().chain(&clues.swapped);
    texts
        .map(|text| words(text).concat())
        .flat_map(|text| {
            let quotes = game.titles.iter().filter_map(move |t| quoted(&text, t));
            quotes.max_by_key(String::len)
        })
        .max_by_key(String::len)
}

/// The code without its last letter, the region.
fn family(code: &str) -> Option<&str> {
    code.get(..3).filter(|_| code.len() == 4)
}

/// The longest part of `title`, from the start of a word, found in `text`.
fn quoted(text: &str, title: &[String]) -> Option<String> {
    const SHORTEST: usize = 7;
    (0..title.len())
        .filter_map(|start| {
            let rest = title[start..].concat();
            let ends = rest.char_indices().map(|(i, c)| i + c.len_utf8());
            ends.filter(|end| *end >= SHORTEST)
                .take_while(|end| text.contains(&rest[..*end]))
                .last()
                .map(|end| rest[..end].to_owned())
        })
        .max_by_key(String::len)
}

/// Words that tell games apart, in a form that can be compared.
fn words(text: &str) -> Vec<String> {
    const IGNORED: [&str; 12] = [
        "nintendo", "nds", "the", "sav", "save", "proper", "eur", "usa", "ita", "jpn", "www", "com",
    ];
    searchable(text)
        .replace(['\'', '’'], "")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !IGNORED.contains(w))
        .filter(|w| !w.chars().all(|c| c.is_ascii_digit()))
        .map(str::to_owned)
        .collect()
}

/// Dumps often carry a region or the name of a website in brackets.
fn without_brackets(name: &str) -> String {
    let mut depth = 0;
    name.chars()
        .filter(|c| {
            match c {
                '(' | '[' => depth += 1,
                ')' | ']' if depth > 0 => {
                    depth -= 1;
                    return false;
                }
                _ => {}
            }
            depth == 0
        })
        .collect()
}

/// Gives the save the name of the game and puts it where emulators look for
/// it. A save that is already there gets another name.
pub fn assign(save: &Path, rom: &Path) -> io::Result<Vec<Move>> {
    let folder = rom.parent().unwrap_or(Path::new(""));
    let nested = folder.join("saves");
    let folder = if save.parent() == Some(&nested) {
        &nested
    } else {
        folder
    };
    let extension = save.extension().unwrap_or_default().to_ascii_lowercase();
    let extension = extension.to_string_lossy();
    let name = stem(rom);
    let to = folder.join(format!("{name}.{extension}"));
    let mut moves = Vec::new();
    if is_taken(save, &to) {
        let aside = (1..)
            .map(|n| match n {
                1 => format!("{name} (previous).{extension}"),
                n => format!("{name} (previous {n}).{extension}"),
            })
            .map(|file| folder.join(file))
            .find(|path| fs::symlink_metadata(path).is_err());
        moves.push(Move {
            from: to.clone(),
            to: aside.expect("some number is free"),
        });
    }
    moves.push(Move {
        from: save.to_owned(),
        to,
    });
    run(&moves)?;
    Ok(moves)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nds::synthetic_rom;
    use crate::rename::undo;

    fn game(dir: &Path, code: &str, title: &str) -> Game {
        let path = dir.join(format!("{code}.nds"));
        fs::write(&path, synthetic_rom("T", code, title, 0)).unwrap();
        Game::load(path).unwrap()
    }

    fn save(content: &[u8]) -> Clues {
        let mut data = vec![0xFF; 4096];
        data[..content.len()].copy_from_slice(content);
        Clues::of(&data)
    }

    /// Which game each save is paired with.
    fn pairs(games: &[(&str, &str)], saves: &[(&str, &[u8])]) -> Vec<Option<usize>> {
        let dir = tempfile::tempdir().unwrap();
        let profiles: Vec<_> = games
            .iter()
            .map(|(code, title)| Profile::new(&game(dir.path(), code, title), None))
            .collect();
        let candidates: Vec<_> = saves
            .iter()
            .map(|(name, content)| candidates(Path::new(name), Some(&save(content)), &profiles))
            .collect();
        pair(&candidates, &profiles)
    }

    #[test]
    fn recognizes_saves_by_content() {
        let games = [
            ("ASKJ", "LOST in BLUE\nKONAMI"),
            ("AFWP", "Flipper Critters\nX"),
            ("C3VP", "Flipper Deluxe\nX"),
            ("A8TP", "Mario Party DS\nNintendo"),
            ("ANMP", "MORE BRAIN TRAINING\nNintendo"),
            ("YSRP", "Hello Kitty Daily\nX"),
            ("YUKP", "Hello Kitty\nBig City Dreams\nX"),
        ];
        let saves: [(&str, &[u8]); 7] = [
            ("92.SAV", b"Lost in blue.  konami hawaii"),
            ("20.SAV", b"\x01\0\0\0PILFCREP"),
            ("7.sav", b"\0\0\0\0NTR-P-A8TP"),
            ("88.sav", b"MOTTO-NOU-DS \0m"),
            ("KITTY.SAV", b"HELLOKITTYBCSAVE*"),
            ("1.sav", b"\x01\x02\x03\x04\x05"),
            ("2.sav", b"ARCHI\0DAVE"),
        ];
        let expected = [Some(0), Some(1), Some(3), Some(4), Some(6), None, None];
        assert_eq!(pairs(&games, &saves), expected);
    }

    #[test]
    fn recognizes_names_but_not_other_games() {
        let games = [
            ("YAIP", "Alvin Superstar\nX"),
            ("AYAP", "Big Brain Academy\nNintendo"),
            ("AUFP", "Pony Friends\nX"),
        ];
        let progress: &[u8] = b"\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0A";
        let saves = [
            ("ALVIN.SAV", progress),
            ("5164 - Art Academy (E)(site.com).sav", progress),
            (
                "0102 - Nintendogs - Labrador & Friends (E) [ www.x.com ].sav",
                progress,
            ),
            ("AYAP.sav", progress),
        ];
        assert_eq!(pairs(&games, &saves), [Some(0), None, None, Some(1)]);
    }

    #[test]
    fn shared_marks_are_weak_and_empty_saves_are_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let diamond = game(dir.path(), "ADAI", "Diamante\nX");
        let pearl = game(dir.path(), "APAI", "Perla\nX");
        let known = save(b"\x01\x02IADA rest of it");
        let games = [
            Profile::new(&diamond, None),
            Profile::new(&pearl, Some(&known)),
        ];
        let found = candidates(Path::new("3.sav"), Some(&save(b"\x07IADA")), &games);
        assert!(found[0].score < CONFIDENT, "{found:?}");

        assert!(save(b"NMSY").blank && Clues::of(b"").blank);
        assert!(save(b"\x0D\0\0NMSY").blank);
        assert!(!save(b"\x01\x02\x03").blank);
        assert_eq!(
            save(b"\x01ARCHI\0\x02x9$z\0DAVE").preview().unwrap(),
            "ARCHI, DAVE"
        );
    }

    #[test]
    fn assigning_keeps_the_old_save_and_can_be_undone() {
        let dir = tempfile::tempdir().unwrap();
        let at = |f: &str| dir.path().join(f);
        fs::write(at("Kart.nds"), "rom").unwrap();
        fs::write(at("19.SAV"), "found").unwrap();
        fs::write(at("Kart.sav"), "old").unwrap();
        let moves = assign(&at("19.SAV"), &at("Kart.nds")).unwrap();
        assert_eq!(fs::read(at("Kart.sav")).unwrap(), b"found");
        assert_eq!(fs::read(at("Kart (previous).sav")).unwrap(), b"old");
        undo(&moves).unwrap();
        assert_eq!(fs::read(at("Kart.sav")).unwrap(), b"old");
        assert_eq!(fs::read(at("19.SAV")).unwrap(), b"found");
    }
}
