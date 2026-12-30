//! Reads what GBA games say about themselves, and recognizes them.

use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::Path;

use crc32fast::Hasher;

use crate::nds::{Console, Health, RomInfo, ascii, crc16};

const HEADER_LEN: usize = 0xC0;
/// How much is read at a time. From the SD card of a 3DS, pieces of 4 KB take five times as
/// long, and larger ones are not faster.
const PIECE: usize = 512 * 1024;

/// Only reads the header, so it is quick. GBA games have neither a title for people nor an
/// icon.
pub fn read(rom: &Path) -> io::Result<RomInfo> {
    let mut header = [0; HEADER_LEN];
    File::open(rom)?.read_exact(&mut header)?;
    let sum = header[0xA0..0xBD]
        .iter()
        .fold(0x19, |sum: u8, b| sum.wrapping_add(*b));
    // The console itself refuses the others.
    let is_whole = header[0xB2] == 0x96 && header[0xBD] == sum.wrapping_neg();
    Ok(RomInfo {
        console: Console::Gba,
        internal_name: ascii(&header[0xA0..0xAC]),
        game_code: game_code(&header).unwrap_or_default().to_owned(),
        header_crc: crc16(&header),
        health: if is_whole {
            Health::Ok
        } else {
            Health::BadHeader
        },
        titles: Default::default(),
        icon: None,
    })
}

/// The key of the first save of a game, such as `gba:ABCE-F9801D43`. `progress` gets how
/// many bytes more were read, and returns whether to go on. `None` if it did not.
///
/// This reads the whole ROM, which takes a 3DS about 5 seconds for 32 MB:
/// [`Keys`](crate::keys::Keys) remembers the result. The header is not enough, since a
/// modified game often has that of the original, and one would replace the save of the other.
///
/// The rule is in `PROTOCOL.md` of the server. With another one, devices would not find
/// each other's saves any more.
pub fn key(
    mut rom: impl Read,
    mut progress: impl FnMut(usize) -> bool,
) -> io::Result<Option<String>> {
    let mut piece = vec![0; PIECE];
    let mut header = Vec::with_capacity(HEADER_LEN);
    let mut sum = Sum::default();
    loop {
        let read = match rom.read(&mut piece) {
            Ok(0) => break,
            Ok(len) => &piece[..len],
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        header.extend(read.iter().take(HEADER_LEN - header.len()));
        sum.update(read);
        if !progress(read.len()) {
            return Ok(None);
        }
    }
    if header.len() < HEADER_LEN {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    let sum = sum.finish();
    Ok(Some(match game_code(&header) {
        Some(code) => format!("gba:{code}-{sum:08X}"),
        None => format!("gba:{sum:08X}"),
    }))
}

/// Four characters, e.g. `BPEE`. Most homebrew has none.
fn game_code(header: &[u8]) -> Option<&str> {
    let code = &header[0xAC..0xB0];
    let is_valid = |b: &u8| b.is_ascii_uppercase() || b.is_ascii_digit();
    if code.iter().all(is_valid) {
        str::from_utf8(code).ok()
    } else {
        None
    }
}

/// The CRC-32 of a ROM without the `0x00` and `0xFF` at its end, which some copies lack.
#[derive(Default)]
struct Sum {
    all: Hasher,
    /// Up to the last byte that is neither.
    used: Hasher,
}

impl Sum {
    fn update(&mut self, piece: &[u8]) {
        let used = piece
            .iter()
            .rposition(|b| !matches!(b, 0x00 | 0xFF))
            .map_or(0, |last| last + 1);
        if used > 0 {
            self.all.update(&piece[..used]);
            self.used = self.all.clone();
        }
        // These count if anything else follows.
        self.all.update(&piece[used..]);
    }

    fn finish(self) -> u32 {
        self.used.finalize()
    }
}

/// Builds minimal, content-free `.gba` files for tests and demos.
#[doc(hidden)]
pub fn synthetic_rom(internal: &str, code: &str) -> Vec<u8> {
    let mut rom = vec![0; 256];
    rom[0xA0..0xA0 + internal.len()].copy_from_slice(internal.as_bytes());
    rom[0xAC..0xAC + code.len()].copy_from_slice(code.as_bytes());
    rom[0xB2] = 0x96;
    let sum = rom[0xA0..0xBD]
        .iter()
        .fold(0x19, |sum: u8, b| sum.wrapping_add(*b));
    rom[0xBD] = sum.wrapping_neg();
    rom
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::is_valid_key;
    use crate::library::Game;
    use crate::nds::Language;

    fn key(rom: impl Read) -> io::Result<String> {
        super::key(rom, |_| true).map(|key| key.expect("it goes on"))
    }

    /// The ROM in the test vectors of `PROTOCOL.md`.
    fn example() -> Vec<u8> {
        let mut rom = vec![0; HEADER_LEN];
        rom[0xAC..0xB0].copy_from_slice(b"ABCE");
        rom[0xB2] = 0x96;
        rom.resize(256, 0xFF);
        rom
    }

    /// Gives a few bytes at a time, and is interrupted before each.
    struct Slow<'a> {
        rom: &'a [u8],
        step: usize,
        interrupted: bool,
    }

    impl Read for Slow<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.interrupted = !self.interrupted;
            if self.interrupted {
                return Err(ErrorKind::Interrupted.into());
            }
            let len = self.step.min(buffer.len());
            self.rom.read(&mut buffer[..len])
        }
    }

    #[test]
    fn makes_the_keys_of_the_protocol() {
        let mut rom = example();
        assert_eq!(key(&rom[..]).unwrap(), "gba:ABCE-F9801D43");
        rom[0xAC..0xB0].fill(0);
        assert_eq!(key(&rom[..]).unwrap(), "gba:EAF5427F");
    }

    #[test]
    fn reads_the_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Città (Hack).gba");
        let read = |rom: &[u8]| {
            std::fs::write(&path, rom).unwrap();
            read(&path)
        };
        let rom = synthetic_rom("TITLE", "ABCE");
        let info = read(&rom).unwrap();
        assert_eq!((&*info.internal_name, &*info.game_code), ("TITLE", "ABCE"));
        assert_eq!((info.console, info.health), (Console::Gba, Health::Ok));
        assert!(info.is_game());
        // Only the name of the file tells the title.
        let game = Game::new(path.clone(), 256, info, Vec::new());
        assert_eq!(game.title(Language::Italian), "Città (Hack)");
        assert_eq!(game.key(), "gba-Città (Hack)");

        let homebrew = read(&synthetic_rom("TOOL", "")).unwrap();
        assert!(homebrew.game_code.is_empty() && !homebrew.is_game());
        for at in [0xA0, 0xB2, 0xBD] {
            let mut bad = rom.clone();
            bad[at] ^= 1;
            assert_eq!(read(&bad).unwrap().health, Health::BadHeader, "{at:x}");
        }
        assert!(read(&rom[..HEADER_LEN - 1]).is_err());
    }

    #[test]
    fn leaves_out_codes_that_are_not_valid() {
        for code in [b"abce", b"AB E", b"AB-E", b"ABC\0", b"\xC3\x88AB"] {
            let mut rom = example();
            rom[0xAC..0xB0].copy_from_slice(code);
            let key = key(&rom[..]).unwrap();
            assert_eq!(key.len(), "gba:EAF5427F".len(), "{key}");
            assert!(is_valid_key(&key));
        }
        assert!(is_valid_key(&key(&example()[..]).unwrap()));
    }

    #[test]
    fn padding_only_counts_inside() {
        let mut rom = example();
        rom.extend((0..PIECE as u32).map(|i| (i.wrapping_mul(i) >> 7) as u8));
        // More than a piece of it, with something after.
        rom.resize(rom.len() + PIECE * 3 / 2, 0xFF);
        rom.resize(rom.len() + PIECE, 0x00);
        rom.push(1);
        let expected = format!("gba:ABCE-{:08X}", crc32fast::hash(&rom));
        for end in [
            vec![],
            vec![0x00; PIECE * 2],
            vec![0xFF; PIECE + 1],
            [0x00, 0xFF].repeat(PIECE),
        ] {
            assert_eq!(key(&[&rom[..], &end].concat()[..]).unwrap(), expected);
        }
    }

    #[test]
    fn it_does_not_matter_how_the_file_is_read() {
        let rom = example();
        for step in [1, 7, 0xAD, HEADER_LEN, 300] {
            let slow = Slow {
                rom: &rom,
                step,
                interrupted: false,
            };
            assert_eq!(key(slow).unwrap(), "gba:ABCE-F9801D43");
        }
    }

    #[test]
    fn a_modified_game_has_another_key() {
        let mut rom = example();
        rom.resize(4096, 7);
        let original = key(&rom[..]).unwrap();
        rom[2000] = 8;
        let modified = key(&rom[..]).unwrap();
        assert_ne!(original, modified);
        assert_eq!(original[..9], modified[..9]);
    }

    #[test]
    fn stops_when_asked() {
        let rom = vec![1; PIECE * 3];
        let mut read = 0;
        let mut until = |last: usize| {
            read = 0;
            let progress = |len| {
                read += len;
                read < last
            };
            (super::key(&rom[..], progress).unwrap().is_some(), read)
        };
        assert_eq!(until(usize::MAX), (true, PIECE * 3));
        assert_eq!(until(PIECE + 1), (false, PIECE * 2));
    }

    #[test]
    fn needs_a_whole_header() {
        let rom = example();
        let error = key(&rom[..HEADER_LEN - 1]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
        assert!(key(&rom[..HEADER_LEN]).is_ok());
    }
}
