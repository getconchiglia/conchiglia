//! What programs put in their save files, and what of it is shared.
//!
//! Only the save memory of the cartridge is shared, the same for every program: see
//! "Content" in `PROTOCOL.md` of the server. Some programs for GBA games add something of
//! their own or change the order of the bytes, so that has to be undone and done again.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;

use crate::cloud::used;

/// The save memories of GBA games: two kinds of EEPROM, an SRAM and two kinds of flash.
const MEMORIES: [usize; 5] = [512, LARGE_EEPROM, 32 * 1024, 64 * 1024, 128 * 1024];
const LARGE_EEPROM: usize = 8 * 1024;
/// What some emulators write after the memory, for games with a clock.
const CLOCK: usize = 16;
/// An EEPROM is read and written in groups of this many bytes.
const GROUP: usize = 8;

/// How a program writes a save in its file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    /// Nothing but the memory: for DS games.
    #[default]
    Plain,
    /// For GBA games, by nearly every emulator. The time of a clock may follow the memory.
    Emulator,
    /// For GBA games, by programs that use the GBA hardware of a 3DS. Each group of an EEPROM
    /// is back to front. The date of the file means nothing.
    Hardware,
}

impl Format {
    /// Whether the date of a file changes when a program writes it.
    pub fn is_dated(self) -> bool {
        self != Self::Hardware
    }

    /// Whether a file as long as this may be a save.
    pub fn fits(self, len: u64) -> bool {
        self == Self::Plain || len == 0 || memory(len).is_some()
    }

    /// How much of a file as long as this is the save.
    pub(crate) fn memory_len(self, len: u64) -> u64 {
        let memory = memory(len).filter(|_| self != Self::Plain);
        memory.map_or(len, |size| size as u64)
    }

    /// The save in a file, as it is shared. The error is of the kind `InvalidData` if
    /// the file cannot be a save.
    pub fn decode(self, mut file: Vec<u8>) -> io::Result<Vec<u8>> {
        if self == Self::Plain {
            return Ok(file);
        }
        let len = memory(file.len() as u64).ok_or_else(|| wrong("not the save of a GBA game"))?;
        file.truncate(len);
        self.turn(&mut file);
        Ok(file)
    }

    /// What to write in the file at `path` so that its program finds this save. If there is
    /// one already, it keeps its size, which is the one that works, and its clock.
    pub fn encode(self, mut save: Vec<u8>, path: &Path) -> io::Result<Vec<u8>> {
        let len = match fs::metadata(path) {
            Ok(file) => file.len(),
            Err(error) if error.kind() == ErrorKind::NotFound => 0,
            Err(error) => return Err(error),
        };
        let needed = used(&save).len();
        if self == Self::Plain {
            if len > 0 && len >= needed as u64 {
                save.resize(len as usize, 0xFF);
            }
            return Ok(save);
        }
        let there = memory(len).filter(|size| *size >= needed);
        let size = there.or_else(|| self.size_for(&save, needed));
        save.resize(size.ok_or_else(|| wrong("too large for a GBA game"))?, 0xFF);
        self.turn(&mut save);
        if let Some(size) = memory(len).filter(|size| len > *size as u64) {
            let mut file = File::open(path)?;
            file.seek(SeekFrom::Start(size as u64))?;
            file.take(CLOCK as u64).read_to_end(&mut save)?;
        }
        Ok(save)
    }

    /// The size of a new file.
    fn size_for(self, save: &[u8], needed: usize) -> Option<usize> {
        let wanted = match save.len() {
            len if MEMORIES.contains(&len) => len,
            _ => needed,
        };
        let size = *MEMORIES.iter().find(|size| **size >= wanted)?;
        // These programs do not notice that a file is too short, and give the game whatever
        // is in their memory after it. Of a longer one they only take what they need.
        let is_hardware = self == Self::Hardware;
        Some(if is_hardware {
            size.max(LARGE_EEPROM)
        } else {
            size
        })
    }

    fn turn(self, save: &mut [u8]) {
        if self == Self::Hardware && save.len() <= LARGE_EEPROM {
            save.chunks_mut(GROUP).for_each(<[u8]>::reverse);
        }
    }
}

/// The size of the memory in a file of a GBA game, if it can be one.
fn memory(len: u64) -> Option<usize> {
    let sizes = MEMORIES.into_iter();
    let mut sizes = sizes.filter(|size| [*size, size + CLOCK].contains(&(len as usize)));
    sizes.next()
}

fn wrong(problem: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, problem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::hash;
    use Format::{Emulator, Hardware, Plain};

    /// Of `save`, in `PROTOCOL.md`.
    const HASH: &str = "157dca92e4250458339d4b835250d44c238f3355e1b7986195188ee434e9baff";

    fn memory_with(start: &[u8], len: usize) -> Vec<u8> {
        let mut memory = start.to_vec();
        memory.resize(len, 0xFF);
        memory
    }

    /// What is written over a file with this content, or where there is none.
    fn encoded(format: Format, save: &[u8], there: Option<&[u8]>) -> io::Result<Vec<u8>> {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.sav");
        if let Some(there) = there {
            fs::write(&path, there).unwrap();
        }
        format.encode(save.to_vec(), &path)
    }

    #[test]
    fn has_the_hashes_of_the_protocol() {
        let mut clock = memory_with(b"save", 32768);
        clock.extend([7; CLOCK]);
        assert_eq!(hash(&Emulator.decode(clock).unwrap()), HASH);
        let turned = memory_with(b"\xFF\xFF\xFF\xFFevas", 512);
        assert_eq!(hash(&Hardware.decode(turned).unwrap()), HASH);
        assert_eq!(hash(&Plain.decode(b"save\xFF\xFF".to_vec()).unwrap()), HASH);
    }

    #[test]
    fn every_program_gets_its_own_order() {
        let save: Vec<u8> = (0..=255).chain(0..=255).collect();
        assert_eq!(encoded(Emulator, &save, None).unwrap(), save);
        let turned = encoded(Hardware, &save, Some(&[0; 512])).unwrap();
        assert_eq!(turned[..9], [7, 6, 5, 4, 3, 2, 1, 0, 15]);
        assert_eq!(Hardware.decode(turned).unwrap(), save);
        // Only an EEPROM is like that.
        let sram = memory_with(&save, 32768);
        assert_eq!(encoded(Hardware, &sram, None).unwrap(), sram);
        assert_eq!(Hardware.decode(sram.clone()).unwrap(), sram);
    }

    #[test]
    fn a_save_survives_every_program() {
        for size in MEMORIES {
            // Up to the last byte, or with an end that was never used.
            for len in [size, size - 13, 3] {
                let mut save: Vec<u8> = (0..len).map(|i| (i * 7 % 251) as u8).collect();
                save.resize(size, 0xFF);
                for (first, second) in [(Emulator, Hardware), (Hardware, Emulator)] {
                    let file = encoded(first, &save, None).unwrap();
                    let shared = first.decode(file).unwrap();
                    assert_eq!(hash(&shared), hash(&save), "{size} {len}");
                    let file = encoded(second, used(&shared), None).unwrap();
                    assert_eq!(hash(&second.decode(file).unwrap()), hash(&save));
                }
            }
        }
    }

    #[test]
    fn keeps_the_size_and_the_clock_of_a_file() {
        let clock = [5; CLOCK];
        let there = [&[1; 65536][..], &clock].concat();
        let file = encoded(Emulator, b"new", Some(&there)).unwrap();
        assert_eq!(file.len(), 65536 + CLOCK);
        assert_eq!((&file[..4], &file[65536..]), (&b"new\xFF"[..], &clock[..]));
        // The clock goes on also where there is more in the save than before.
        let there = [&[1; 512][..], &clock].concat();
        let file = encoded(Emulator, &[2; 600], Some(&there)).unwrap();
        assert_eq!(file.len(), 8192 + CLOCK);
        assert_eq!(file[8192..], clock);

        // Those for the DS have any size.
        assert_eq!(
            encoded(Plain, b"new", Some(b"older")).unwrap(),
            b"new\xFF\xFF"
        );
        assert_eq!(encoded(Plain, b"longer", Some(b"old")).unwrap(), b"longer");
        assert_eq!(encoded(Plain, b"new", None).unwrap(), b"new");
    }

    #[test]
    fn a_new_file_is_never_too_short() {
        let len = |format, save: &[u8]| encoded(format, save, None).unwrap().len();
        assert_eq!(len(Emulator, b"a"), 512);
        assert_eq!(len(Emulator, &memory_with(b"a", 65536)), 65536);
        assert_eq!(len(Hardware, b"a"), 8192);
        assert_eq!(len(Hardware, &memory_with(b"a", 512)), 8192);
        assert_eq!(len(Hardware, &memory_with(b"a", 32768)), 32768);
        assert!(encoded(Emulator, &[1; 131_073], None).is_err());
        // An unused end does not count.
        assert_eq!(len(Emulator, &memory_with(&[1; 131_072], 200_000)), 131_072);
    }

    #[test]
    fn leaves_out_what_is_not_a_save() {
        for len in [1, 511, 513, 524_288] {
            assert!(!Emulator.fits(len) && !Hardware.fits(len) && Plain.fits(len));
            let error = Emulator.decode(vec![1; len as usize]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidData, "{len}");
        }
        for len in [0, 512, 528, 8192, 131_088] {
            assert!(Emulator.fits(len) && Hardware.fits(len), "{len}");
        }
    }
}
