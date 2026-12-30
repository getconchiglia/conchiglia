//! Parser for the parts of the `.nds` format we care about: header and banner.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const ICON_SIZE: usize = 32;
const HEADER_LEN: usize = 0x200;
const BANNER_LEN: usize = 0x840;
const TITLE_LEN: usize = 0x100;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    Japanese,
    #[default]
    English,
    French,
    German,
    Italian,
    Spanish,
}

impl Language {
    pub const ALL: [Self; 6] = [
        Self::English,
        Self::Italian,
        Self::French,
        Self::German,
        Self::Spanish,
        Self::Japanese,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Japanese => "日本語",
            Self::English => "English",
            Self::French => "Français",
            Self::German => "Deutsch",
            Self::Italian => "Italiano",
            Self::Spanish => "Español",
        }
    }
}

/// Result of the quick integrity check. It cannot prove a dump is good (that
/// takes a hash database), only that it is certainly bad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Health {
    Ok,
    BadHeader,
    /// The file is shorter than the size the header declares.
    Truncated,
}

/// The icon as stored in the ROM: 4-bit tiles followed by the palette.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Icon(Vec<u8>);

impl Icon {
    const LEN: usize = 0x220;

    /// 32x32 RGBA.
    pub fn to_rgba(&self) -> Vec<u8> {
        decode_icon(&self.0)
    }
}

impl From<Icon> for String {
    fn from(icon: Icon) -> Self {
        icon.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl TryFrom<String> for Icon {
    type Error = &'static str;

    fn try_from(hex: String) -> Result<Self, Self::Error> {
        let bytes: Option<Vec<u8>> = hex
            .as_bytes()
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
            .collect();
        bytes
            .filter(|b| b.len() == Self::LEN)
            .map(Self)
            .ok_or("not an icon")
    }
}

/// What a game is made for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Console {
    /// The DSi too.
    #[default]
    Ds,
    Gba,
}

impl Console {
    pub const ALL: [Self; 2] = [Self::Ds, Self::Gba];

    /// For the user, and short.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ds => "DS",
            Self::Gba => "GBA",
        }
    }

    fn is_ds(&self) -> bool {
        *self == Self::Ds
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RomInfo {
    #[serde(default, skip_serializing_if = "Console::is_ds")]
    pub console: Console,
    pub internal_name: String,
    /// Four characters, e.g. `AMCE`. Empty for most homebrew.
    pub game_code: String,
    pub header_crc: u16,
    pub health: Health,
    /// Raw banner titles, indexed by `Language as usize`.
    pub(crate) titles: [String; 6],
    pub icon: Option<Icon>,
}

impl RomInfo {
    pub fn read(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut header = [0u8; HEADER_LEN];
        file.read_exact(&mut header)?;

        let banner_offset = u64::from(u32_at(&header, 0x68));
        let mut banner = Vec::new();
        if banner_offset != 0 && banner_offset < len {
            file.seek(SeekFrom::Start(banner_offset))?;
            file.take(BANNER_LEN as u64).read_to_end(&mut banner)?;
        }
        Ok(Self::parse(&header, &banner, len))
    }

    fn parse(header: &[u8; HEADER_LEN], banner: &[u8], file_len: u64) -> Self {
        let header_crc = u16_at(header, 0x15E);
        let used_size = u64::from(u32_at(header, 0x80));
        let health = if crc16(&header[..0x15E]) != header_crc {
            Health::BadHeader
        } else if file_len < used_size {
            Health::Truncated
        } else {
            Health::Ok
        };

        let code = ascii(&header[0x0C..0x10]);
        let valid_code = code.len() == 4 && code.bytes().all(|b| b.is_ascii_alphanumeric());

        let titles = std::array::from_fn(|i| {
            let start = 0x240 + i * TITLE_LEN;
            banner
                .get(start..start + TITLE_LEN)
                .map(utf16)
                .unwrap_or_default()
        });

        Self {
            console: Console::Ds,
            internal_name: ascii(&header[..0x0C]),
            game_code: if valid_code { code } else { String::new() },
            header_crc,
            health,
            titles,
            icon: banner.get(0x20..0x20 + Icon::LEN).map(|b| Icon(b.to_vec())),
        }
    }

    fn banner_title(&self, language: Language) -> Option<&str> {
        [language, Language::English]
            .into_iter()
            .map(|l| self.titles[l as usize].as_str())
            .chain(self.titles.iter().map(String::as_str))
            .find(|t| !t.is_empty())
    }

    /// Game title without the publisher line.
    pub fn title(&self, language: Language) -> Option<String> {
        let lines = lines(self.banner_title(language)?);
        let count = if lines.len() > 1 {
            lines.len() - 1
        } else {
            lines.len()
        };
        let title = lines[..count].join(" ");
        (!title.is_empty()).then_some(title)
    }

    /// The title in every language, without repetitions.
    pub fn titles(&self) -> Vec<String> {
        let mut all: Vec<_> = Language::ALL
            .iter()
            .filter_map(|l| self.title(*l))
            .collect();
        all.sort();
        all.dedup();
        all
    }

    /// Whether this is a commercial game rather than homebrew, such as the
    /// tools of a flash card, which has no game code. A damaged header may have
    /// lost its code, so it gets the benefit of the doubt.
    pub fn is_game(&self) -> bool {
        !self.game_code.is_empty() || self.health == Health::BadHeader
    }

    /// By convention the last line of the banner title.
    pub fn publisher(&self, language: Language) -> Option<String> {
        let lines = lines(self.banner_title(language)?);
        (lines.len() > 1).then(|| lines[lines.len() - 1].to_owned())
    }

    pub fn region(&self) -> &'static str {
        match self.game_code.as_bytes().get(3) {
            Some(b'E') => "USA",
            Some(b'P' | b'V' | b'X' | b'Y' | b'Z') => "Europe",
            Some(b'J') => "Japan",
            Some(b'K') => "Korea",
            Some(b'I') => "Italy",
            Some(b'S') => "Spain",
            Some(b'D') => "Germany",
            Some(b'F') => "France",
            Some(b'H') => "Netherlands",
            Some(b'R') => "Russia",
            Some(b'U') => "Australia",
            Some(b'C') => "China",
            Some(b'O' | b'A' | b'W') => "World",
            _ => "Unknown",
        }
    }
}

fn lines(title: &str) -> Vec<&str> {
    title
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect()
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

pub(crate) fn ascii(data: &[u8]) -> String {
    data.iter()
        .take_while(|b| **b != 0)
        .filter(|b| b.is_ascii_graphic() || **b == b' ')
        .map(|b| char::from(*b))
        .collect::<String>()
        .trim()
        .to_owned()
}

fn utf16(data: &[u8]) -> String {
    let units = data
        .as_chunks()
        .0
        .iter()
        .map(|unit| u16::from_le_bytes(*unit))
        .take_while(|u| *u != 0 && *u != 0xFFFF);
    char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect::<String>()
        .trim()
        .to_owned()
}

/// CRC-16/MODBUS, as used by the DS firmware.
pub(crate) fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0xFFFF, |crc, byte| {
        (0..8).fold(crc ^ u16::from(*byte), |crc, _| {
            if crc & 1 == 1 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            }
        })
    })
}

/// 4x4 tiles of 8x8 pixels at 4 bits per pixel, followed by a BGR555 palette.
fn decode_icon(data: &[u8]) -> Vec<u8> {
    let (pixels, palette) = data.split_at(0x200);
    let mut out = vec![0; ICON_SIZE * ICON_SIZE * 4];
    for (i, byte) in pixels.iter().enumerate() {
        for (half, index) in [byte & 0xF, byte >> 4].into_iter().enumerate() {
            if index == 0 {
                continue; // transparent
            }
            let pixel = i * 2 + half;
            let (tile, x, y) = (pixel / 64, pixel % 8, pixel / 8 % 8);
            let at = ((tile / 4 * 8 + y) * ICON_SIZE + tile % 4 * 8 + x) * 4;
            let color = u16_at(palette, usize::from(index) * 2);
            let channel = |shift: u16| {
                let c = (color >> shift & 31) as u8;
                c << 3 | c >> 2
            };
            out[at..at + 4].copy_from_slice(&[channel(0), channel(5), channel(10), 255]);
        }
    }
    out
}

/// Builds minimal, content-free `.nds` files for tests and demos.
#[doc(hidden)]
pub fn synthetic_rom(internal: &str, code: &str, title: &str, color: u16) -> Vec<u8> {
    let mut rom = vec![0u8; 0x400 + BANNER_LEN];
    let used = rom.len() as u32;
    rom[..internal.len()].copy_from_slice(internal.as_bytes());
    rom[0x0C..0x0C + code.len()].copy_from_slice(code.as_bytes());
    rom[0x68..0x6C].copy_from_slice(&0x400u32.to_le_bytes());
    rom[0x80..0x84].copy_from_slice(&used.to_le_bytes());
    let crc = crc16(&rom[..0x15E]);
    rom[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());

    let banner = &mut rom[0x400..];
    banner[0x20..0x220].fill(0x11);
    banner[0x222..0x224].copy_from_slice(&color.to_le_bytes());
    for language in 0..6 {
        let start = 0x240 + language * TITLE_LEN;
        for (i, unit) in title.encode_utf16().enumerate() {
            banner[start + i * 2..start + i * 2 + 2].copy_from_slice(&unit.to_le_bytes());
        }
    }
    rom
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(bytes: &[u8]) -> io::Result<RomInfo> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.nds");
        std::fs::write(&path, bytes).unwrap();
        RomInfo::read(&path)
    }

    #[test]
    fn crc_matches_reference_vector() {
        assert_eq!(crc16(b"123456789"), 0x4B37);
    }

    #[test]
    fn reads_header_and_banner() {
        let rom = synthetic_rom(
            "ZELDA_DS",
            "AZEP",
            "Pokémon\nTest Version\nNintendo",
            0x001F,
        );
        let info = read(&rom).unwrap();
        assert_eq!(info.game_code, "AZEP");
        assert_eq!(info.internal_name, "ZELDA_DS");
        assert_eq!(info.region(), "Europe");
        assert_eq!(info.health, Health::Ok);
        assert_eq!(
            info.title(Language::Italian).unwrap(),
            "Pokémon Test Version"
        );
        assert_eq!(info.publisher(Language::Italian).unwrap(), "Nintendo");
        assert_eq!(&info.icon.unwrap().to_rgba()[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn detects_damage() {
        let mut rom = synthetic_rom("X", "AAAE", "X", 0);
        assert_eq!(
            read(&rom[..rom.len() - 1]).unwrap().health,
            Health::Truncated
        );
        rom[3] ^= 0xFF;
        assert_eq!(read(&rom).unwrap().health, Health::BadHeader);
        assert!(read(&rom[..100]).is_err());
    }

    #[test]
    fn homebrew_without_banner_or_code() {
        let mut rom = synthetic_rom("HB", "####", "", 0);
        rom[0x68..0x6C].fill(0xFF);
        let info = read(&rom).unwrap();
        assert_eq!(info.game_code, "");
        assert_eq!(info.title(Language::English), None);
        assert!(info.icon.is_none());
    }
}
