//! New versions of a program, as its releases on GitHub tell about them.
//!
//! The launchers for the consoles look for theirs with this. A file of a release only counts
//! once all of it matches what the release says: see [`Check`].

use std::fmt;
use std::io::{self, ErrorKind};
use std::str::FromStr;

use serde::Deserialize;
use sha2::{Digest as _, Sha256};

/// Far more than any program for a console needs.
const MAX_FILE: u64 = 64 * 1024 * 1024;

/// Where GitHub tells about the last release of a project.
pub fn latest(project: &str) -> String {
    format!("https://api.github.com/repos/getconchiglia/{project}/releases/latest")
}

fn wrong(problem: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, problem.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3]);

impl FromStr for Version {
    type Err = io::Error;

    /// Only those that are for everyone: three numbers, as in `v1.2.0`.
    fn from_str(text: &str) -> io::Result<Self> {
        let numbers = text.strip_prefix('v').unwrap_or(text).split('.');
        let numbers: Option<Vec<u32>> = numbers.map(|number| number.parse().ok()).collect();
        let numbers = numbers.and_then(|numbers| numbers.try_into().ok());
        let numbers = numbers.ok_or_else(|| wrong(format!("{text} is not a version")));
        numbers.map(Self)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

/// One of the files of a release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub url: String,
    pub size: u64,
    sum: [u8; 32],
}

/// The part of a release that matters to one program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// The file for it. `None` if there is none that can be checked.
    pub file: Option<Asset>,
}

#[derive(Deserialize)]
struct Answer {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Listed>,
}

#[derive(Deserialize)]
struct Listed {
    name: String,
    size: u64,
    /// `sha256:` and 64 digits.
    digest: Option<String>,
    browser_download_url: String,
}

impl Release {
    /// Reads what GitHub answers to [`latest`], and looks for the file with this `name`.
    pub fn read(answer: &[u8], name: &str) -> io::Result<Self> {
        let answer: Answer = serde_json::from_slice(answer)?;
        let version = answer.tag_name.parse()?;
        let listed = answer.assets.into_iter().find(|asset| asset.name == name);
        let file = listed.and_then(|asset| {
            let sum = asset.digest.as_deref()?.strip_prefix("sha256:")?;
            Some(Asset {
                sum: digits(sum)?,
                size: Some(asset.size).filter(|size| (1..=MAX_FILE).contains(size))?,
                url: asset.browser_download_url,
            })
        });
        Ok(Self { version, file })
    }
}

fn digits(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let mut sum = [0; 32];
    for (at, byte) in sum.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[at * 2..at * 2 + 2], 16).ok()?;
    }
    Some(sum)
}

/// Follows a download, to tell at the end whether it is what the release has.
pub struct Check {
    sum: Sha256,
    done: u64,
    size: u64,
    expected: [u8; 32],
}

impl Check {
    pub fn new(asset: &Asset) -> Self {
        Self {
            sum: Sha256::new(),
            done: 0,
            size: asset.size,
            expected: asset.sum,
        }
    }

    /// To call for each piece, in order. Fails as soon as there is too much.
    pub fn add(&mut self, piece: &[u8]) -> io::Result<()> {
        self.done += piece.len() as u64;
        if self.done > self.size {
            return Err(wrong("the file is longer than it should be"));
        }
        self.sum.update(piece);
        Ok(())
    }

    /// How many bytes there are so far.
    pub fn done(&self) -> u64 {
        self.done
    }

    pub fn finish(self) -> io::Result<()> {
        if self.done < self.size {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        if self.sum.finalize()[..] != self.expected {
            return Err(wrong("the file is not the one of the release"));
        }
        Ok(())
    }
}

/// What GitHub would answer about a release with one file. For tests.
#[doc(hidden)]
pub fn synthetic_answer(version: &str, name: &str, url: &str, file: &[u8]) -> String {
    let sum = Sha256::digest(file);
    let sum: String = sum.iter().map(|byte| format!("{byte:02x}")).collect();
    let answer = serde_json::json!({
        "tag_name": version,
        "assets": [
            { "name": "other.txt", "size": 3, "digest": null, "browser_download_url": "" },
            {
                "name": name,
                "size": file.len(),
                "digest": format!("sha256:{sum}"),
                "browser_download_url": url,
            },
        ],
    });
    answer.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_numbers() {
        let version = |text: &str| text.parse::<Version>().unwrap();
        assert!(version("v1.10.0") > version("1.9.9"));
        assert_eq!(version("v1.2.3").to_string(), "1.2.3");
        for wrong in ["", "v1", "1.2", "1.2.3.4", "1.2.0-beta", "a.b.c", "1.-2.0"] {
            assert!(wrong.parse::<Version>().is_err(), "{wrong}");
        }
    }

    #[test]
    fn finds_the_file_for_the_program() {
        let answer = synthetic_answer("v1.2.0", "a.zip", "https://a/a.zip", b"hello");
        let release = Release::read(answer.as_bytes(), "a.zip").unwrap();
        assert_eq!(release.version.to_string(), "1.2.0");
        let file = release.file.unwrap();
        assert_eq!((&*file.url, file.size), ("https://a/a.zip", 5));
        // Others, and those that cannot be checked, do not count.
        for name in ["b.zip", "other.txt"] {
            assert_eq!(Release::read(answer.as_bytes(), name).unwrap().file, None);
        }
        for wrong in ["", "{}", r#"{"tag_name": "nightly"}"#] {
            assert!(Release::read(wrong.as_bytes(), "a.zip").is_err());
        }
        let none = Release::read(br#"{"tag_name": "v1.0.0"}"#, "a.zip").unwrap();
        assert_eq!(none.file, None);
    }

    #[test]
    fn only_the_whole_file_is_right() {
        let answer = synthetic_answer("v1.2.0", "a", "", b"hello");
        let file = Release::read(answer.as_bytes(), "a").unwrap().file.unwrap();
        let check = |pieces: &[&[u8]]| {
            let mut check = Check::new(&file);
            for piece in pieces {
                check.add(piece)?;
            }
            assert_eq!(check.done(), 5);
            check.finish()
        };
        check(&[b"he", b"", b"llo"]).unwrap();
        assert!(check(&[b"hello", b"!"]).is_err());
        assert!(check(&[b"hellO"]).is_err());
        let mut short = Check::new(&file);
        short.add(b"hell").unwrap();
        assert_eq!(short.finish().unwrap_err().kind(), ErrorKind::UnexpectedEof);
    }
}
