//! Shares saves between devices through a server of one's own, `conchiglia-cloud`.
//!
//! The server is a project of its own, with its own half of the protocol: a change here
//! has to be made there too, and the tests of both check the same signatures.
//!
//! The server keeps a key-value store for each user. A key is that of a game, see
//! [`Game::shared_key`](crate::library::Game::shared_key), and its value is the save. Every
//! change makes a new revision. [`sync`] decides what goes where.
//!
//! As little as possible travels: only what has changed since the last time is listed,
//! and only the bytes that are different are sent, see [`patch`].
//!
//! Not every server at home has HTTPS, so the requests work over plain HTTP too: the
//! token of the user never travels, but signs each request and each response.
//! Nobody on the way can change a save or send one. They could read it, unless
//! HTTPS is used.

pub mod patch;
pub mod sync;

use std::fmt;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io;

use hmac::{Hmac, KeyInit, Mac};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const DEFAULT_PORT: u16 = 8766;
/// DS saves are at most 8 MB.
pub const MAX_SAVE: usize = 16 * 1024 * 1024;
/// A save that cannot be compressed, and what is said about it.
pub const MAX_BODY: usize = MAX_SAVE + 64 * 1024;

pub const USER_HEADER: &str = "x-conchiglia-user";
/// Different for every request. The response is signed together with it, so that
/// an old one cannot be passed off as new.
pub const NONCE_HEADER: &str = "x-conchiglia-nonce";
pub const SIGNATURE_HEADER: &str = "x-conchiglia-signature";

/// How a connection code begins: see [`Account::from_code`].
const CODE: &str = "conchiglia:";

/// Tells which versions the server speaks. It is the same in all of them.
pub const VERSIONS_PATH: &str = "/protocol";
pub const CHANGES_PATH: &str = "/v2/changes";
pub const SAVES_PATH: &str = "/v2/saves";
pub const NAMES_PATH: &str = "/v2/names";
pub const CHEATS_PATH: &str = "/v3/cheats";
/// Of servers from before there was a [`VERSIONS_PATH`].
const OLD_PATH: &str = "/v1/saves";

/// Where the saves are shared, and as whom.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub enabled: bool,
    /// As typed: see [`Account::url`].
    pub server: String,
    pub user: String,
    pub token: String,
}

/// Leaves the token out, since settings may end up in a log.
impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Account")
            .field("enabled", &self.enabled)
            .field("server", &self.server)
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

impl Account {
    /// Whether there is all it takes to share saves.
    pub fn is_ready(&self) -> bool {
        self.enabled && self.is_complete()
    }

    pub fn is_complete(&self) -> bool {
        let filled = |text: &str| !text.trim().is_empty();
        // `https://` alone is no address.
        let host = self.server.split("://").last().unwrap_or_default();
        filled(host) && filled(&self.user) && filled(&self.token)
    }

    /// The address with a scheme, and with a port if there was no scheme.
    pub fn url(&self) -> String {
        let server = self.server.trim().trim_end_matches('/');
        if server.contains("://") {
            server.to_owned()
        } else if server.contains(':') {
            format!("http://{server}")
        } else {
            format!("http://{server}:{DEFAULT_PORT}")
        }
    }

    /// Reads the code the web page of the server gives for a device, as text or in a QR
    /// code: `conchiglia:http://192.168.1.5:8766#user:token`.
    pub fn from_code(code: &str) -> Option<Self> {
        let (server, identity) = code.trim().strip_prefix(CODE)?.rsplit_once('#')?;
        let (user, token) = identity.split_once(':')?;
        let allowed = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
        let is_name = |text: &str| !text.is_empty() && text.chars().all(allowed);
        let host = server
            .strip_prefix("http://")
            .or_else(|| server.strip_prefix("https://"))?;
        let is_host = !host.is_empty() && host.chars().all(|c| c.is_ascii_graphic());
        (is_host && is_name(user) && is_name(token)).then(|| Self {
            enabled: true,
            server: server.to_owned(),
            user: user.to_owned(),
            token: token.to_owned(),
        })
    }

    fn user(&self) -> String {
        self.user.trim().to_lowercase()
    }
}

/// A revision of a save, as the server describes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Save {
    pub key: String,
    /// From 1 on. It is 0 if the server does not have the save any more, and knows
    /// nothing about it.
    pub revision: u64,
    /// Unix seconds, by the clock of the server.
    pub modified: u64,
    /// See [`hash`]. Empty if the save was deleted on some device.
    pub hash: String,
    /// What the user calls it, if anything.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

impl Save {
    pub fn is_deletion(&self) -> bool {
        self.hash.is_empty()
    }
}

/// What has changed on the server.
#[derive(Debug, Serialize, Deserialize)]
pub struct News {
    /// The clock of the server. That of a 3DS is in local time, and may be wrong.
    pub now: u64,
    /// To ask for what changes from now on.
    pub mark: String,
    /// These are all the saves, and any others are gone.
    pub all: bool,
    /// The last revision of each.
    pub saves: Vec<Save>,
}

/// Comes before the data in an upload, on a line of its own.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Upload {
    pub modified: u64,
    pub hash: String,
    /// The name of the game, for the web page.
    #[serde(default)]
    pub title: String,
    /// See [`Save::name`]. Without it, the save keeps the one it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The revision that the data is a patch for, or 0 if it is the whole save.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub from: u64,
}

fn is_zero(number: &u64) -> bool {
    *number == 0
}

/// Comes before the data in a download, on a line of its own.
#[derive(Debug, Serialize, Deserialize)]
pub struct Download {
    /// As in an [`Upload`].
    pub from: u64,
}

/// What a change did to the mark of the server: see [`News::mark`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Marks {
    pub before: String,
    pub mark: String,
}

/// The answer to an upload or a deletion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Done {
    pub revision: u64,
    pub modified: u64,
    #[serde(flatten)]
    pub marks: Marks,
}

/// The versions of the protocol that a server speaks.
#[derive(Deserialize)]
struct Versions {
    server: String,
    oldest: u32,
    newest: u32,
}

/// What the server says about the cheats of a game.
#[derive(Debug, PartialEq, Eq)]
pub enum Cheats {
    /// The section of the game in a database `usrcheat.dat`.
    Found(Vec<u8>),
    /// The database has none for that game.
    None,
    NoDatabase,
}

/// A save that the server has too, and the number of that revision.
pub type Known<'a> = (u64, &'a [u8]);

/// Keys are part of a path.
pub fn is_valid_key(key: &str) -> bool {
    let Some((console, game)) = key.split_once(':') else {
        return false;
    };
    let allowed = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    let is_console = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    (1..=8).contains(&console.len())
        && console.chars().all(is_console)
        && (1..=64).contains(&game.len())
        && game.chars().all(allowed)
        && !game.starts_with('.')
}

/// Identifies the content of a save. Programs fill the end of the file in their own
/// way, so the unused memory there does not count.
pub fn hash(save: &[u8]) -> String {
    to_hex(&Sha256::digest(used(save)))
}

/// Without the erased memory at the end.
pub fn used(save: &[u8]) -> &[u8] {
    let len = save.iter().rposition(|b| *b != 0xFF).map_or(0, |at| at + 1);
    &save[..len]
}

/// Whether nothing was ever saved in it.
pub fn is_blank(save: &[u8]) -> bool {
    save.iter().all(|b| matches!(b, 0 | 0xFF))
}

/// `effort` goes from 1 to 10. Saves are mostly empty, so 3 is plenty: more would only
/// cost time on the console.
pub fn compress(data: &[u8], effort: u8) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec_zlib(data, effort)
}

pub fn decompress(data: &[u8]) -> Option<Vec<u8>> {
    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(data, MAX_SAVE).ok()
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| char::from(c).to_digit(16);
    if !text.len().is_multiple_of(2) {
        return None;
    }
    text.as_bytes()
        .chunks(2)
        .map(|pair| Some((digit(pair[0])? * 16 + digit(pair[1])?) as u8))
        .collect()
}

/// Signs and checks messages with the token of a user.
#[derive(Clone)]
pub struct Secret(Hmac<Sha256>);

impl Secret {
    /// Ignores capitals, spaces and hyphens, which only help reading the token.
    pub fn new(token: &str) -> Self {
        let token: String = token
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        Self(Hmac::new_from_slice(token.as_bytes()).expect("any length will do"))
    }

    fn request(&self, method: &str, path: &str, nonce: &str, body: &[u8]) -> Hmac<Sha256> {
        self.message(&format!("request\n{method}\n{path}\n{nonce}\n"), body)
    }

    fn response(&self, nonce: &str, status: u16, body: &[u8]) -> Hmac<Sha256> {
        self.message(&format!("response\n{nonce}\n{status}\n"), body)
    }

    fn message(&self, head: &str, body: &[u8]) -> Hmac<Sha256> {
        let mut mac = self.0.clone();
        mac.update(head.as_bytes());
        mac.update(&Sha256::digest(body));
        mac
    }

    pub fn sign_request(&self, method: &str, path: &str, nonce: &str, body: &[u8]) -> String {
        to_hex(
            &self
                .request(method, path, nonce, body)
                .finalize()
                .into_bytes(),
        )
    }

    pub fn sign_response(&self, nonce: &str, status: u16, body: &[u8]) -> String {
        to_hex(&self.response(nonce, status, body).finalize().into_bytes())
    }

    pub fn is_request(
        &self,
        signature: &str,
        method: &str,
        path: &str,
        nonce: &str,
        body: &[u8],
    ) -> bool {
        let message = self.request(method, path, nonce, body);
        from_hex(signature).is_some_and(|s| message.verify_slice(&s).is_ok())
    }

    pub fn is_response(&self, signature: &str, nonce: &str, status: u16, body: &[u8]) -> bool {
        let message = self.response(nonce, status, body);
        from_hex(signature).is_some_and(|s| message.verify_slice(&s).is_ok())
    }
}

/// It has to be unique, not secret.
fn nonce() -> String {
    let number = || RandomState::new().build_hasher().finish();
    format!("{:016x}{:016x}", number(), number())
}

pub struct Request<'a> {
    pub method: &'static str,
    pub url: String,
    pub headers: [(&'static str, String); 3],
    pub body: &'a [u8],
}

pub struct Response {
    pub status: u16,
    /// The header [`SIGNATURE_HEADER`].
    pub signature: Option<String>,
    pub body: Vec<u8>,
}

/// Something that speaks HTTP. Any status is a success, and no body may be longer
/// than [`MAX_BODY`].
pub trait Transport {
    fn send(&self, request: &Request) -> io::Result<Response>;
}

#[derive(Debug)]
pub enum Error {
    Unreachable(io::Error),
    /// The server does not know the user, or not with this token.
    Denied,
    /// The user has as many games on the server as allowed. The others are shared.
    Full,
    /// The answer does not come from our server, or was changed on the way.
    Untrusted,
    /// The server could not do it.
    Failed(u16),
    /// The server is from before the version spoken here, and has to be updated.
    OldServer,
    /// The server does not speak this version any more, so this program has to be.
    OldClient,
    /// The save here could not be read.
    File(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(error) => write!(f, "the server cannot be reached: {error}"),
            Self::Denied => f.write_str("the server refused the user name or the token"),
            Self::Full => {
                f.write_str("the server accepts no more games; those already there are shared")
            }
            Self::Untrusted => {
                f.write_str("the answer does not come from a Conchiglia Cloud server")
            }
            Self::Failed(status) => write!(f, "the server answered with error {status}"),
            Self::OldServer => f.write_str(
                "the server is too old for this version of Conchiglia. Update the server",
            ),
            Self::OldClient => f.write_str(
                "the server is too new for this version of Conchiglia. Update Conchiglia",
            ),
            Self::File(error) => write!(f, "the save cannot be read: {error}"),
        }
    }
}

impl std::error::Error for Error {}

/// What became of an upload or a deletion.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Done(Done),
    /// Another device was faster. This is what it did.
    Outdated(Option<Save>),
}

pub struct Client<T> {
    transport: T,
    url: String,
    user: String,
    secret: Secret,
}

impl<T: Transport> Client<T> {
    pub fn new(account: &Account, transport: T) -> Self {
        Self {
            transport,
            url: account.url(),
            user: account.user(),
            secret: Secret::new(&account.token),
        }
    }

    /// Changes whenever the saves are not the same ones any more.
    fn account(&self) -> String {
        format!("{} {}", self.user, self.url)
    }

    /// What has changed since a [`News::mark`], or everything if it is unknown.
    pub fn news(&self, mark: &str) -> Result<News, Error> {
        let mark = if mark.is_empty() { "0" } else { mark };
        match self.send("GET", &format!("{CHANGES_PATH}/{mark}"), &[])? {
            (200, body) => parse(&decompress(&body).ok_or(Error::Untrusted)?),
            (status, _) => Err(Error::Failed(status)),
        }
    }

    /// `known` spares most of the way, if the server still has that revision.
    pub fn download(&self, save: &Save, known: Option<Known>) -> Result<Vec<u8>, Error> {
        let (from, old) = known.unwrap_or_default();
        let path = format!("{SAVES_PATH}/{}/{}/{from}", save.key, save.revision);
        let body = match self.send("GET", &path, &[])? {
            (200, body) => body,
            (status, _) => return Err(Error::Failed(status)),
        };
        let read = || {
            let (head, data) = split(&body)?;
            let head: Download = serde_json::from_slice(head).ok()?;
            let data = decompress(data)?;
            let data = match head.from {
                0 => data,
                _ if head.from == from => patch::apply(old, &data)?,
                _ => return None,
            };
            (hash(&data) == save.hash).then_some(data)
        };
        match read() {
            Some(data) => Ok(data),
            // What we have is not what the server thinks.
            None if from > 0 => self.download(save, None),
            None => Err(Error::Untrusted),
        }
    }

    /// Replaces the revision `base`. `known` spares most of the way, as in
    /// [`Client::download`].
    pub fn upload(
        &self,
        key: &str,
        base: u64,
        upload: &Upload,
        data: &[u8],
        known: Option<Known>,
    ) -> Result<Outcome, Error> {
        let patch = known.map(|(from, old)| (from, patch::diff(old, data)));
        // Otherwise nearly all of it is different.
        let patch = patch.filter(|(_, patch)| patch.len() < used(data).len() / 2);
        let is_patch = patch.is_some();
        let (from, sent) = match patch {
            Some((from, patch)) => (from, compress(&patch, 6)),
            None => (0, compress(data, 3)),
        };
        let head = Upload {
            from,
            ..upload.clone()
        };
        let mut body = serde_json::to_vec(&head).expect("plain values");
        body.push(b'\n');
        body.extend(sent);
        match self.send("PUT", &format!("{SAVES_PATH}/{key}/{base}"), &body)? {
            // The server does not have that revision any more, or it is another one.
            (400 | 410, _) if is_patch => self.upload(key, base, upload, data, None),
            (507, _) => Err(Error::Full),
            answer => outcome(answer),
        }
    }

    /// Deletes a save, if `base` still is its last revision.
    pub fn delete(&self, key: &str, base: u64) -> Result<Outcome, Error> {
        match self.send("DELETE", &format!("{SAVES_PATH}/{key}/{base}"), &[])? {
            (404, _) => Ok(Outcome::Outdated(None)),
            answer => outcome(answer),
        }
    }

    /// Changes what the user calls a save. `None` if the server does not have it.
    pub fn rename(&self, key: &str, name: &str) -> Result<Option<Marks>, Error> {
        match self.send("PUT", &format!("{NAMES_PATH}/{key}"), name.as_bytes())? {
            (200, body) => parse(&body).map(Some),
            (404, _) => Ok(None),
            (status, _) => Err(Error::Failed(status)),
        }
    }

    /// The cheats of a game: see `PROTOCOL.md` of the server for how it is called there.
    pub fn cheats(&self, game: &str) -> Result<Cheats, Error> {
        match self.send("GET", &format!("{CHEATS_PATH}/{game}"), &[])? {
            (200, body) => decompress(&body).map(Cheats::Found).ok_or(Error::Untrusted),
            (404, _) => Ok(Cheats::None),
            (503, _) => Ok(Cheats::NoDatabase),
            (status, _) => Err(Error::Failed(status)),
        }
    }

    fn send(&self, method: &'static str, path: &str, body: &[u8]) -> Result<(u16, Vec<u8>), Error> {
        let (trusted, status, body) = self.exchange(method, path, body)?;
        match status {
            _ if trusted => Ok((status, body)),
            // Without the token, the server cannot sign for it.
            401 => Err(Error::Denied),
            404 => Err(self.mismatch(version(path))),
            // From something in between, such as a proxy.
            500.. => Err(Error::Failed(status)),
            _ => Err(Error::Untrusted),
        }
    }

    /// Finds out why the server does not have what we asked for, in some version.
    fn mismatch(&self, version: u32) -> Error {
        match self.exchange("GET", VERSIONS_PATH, &[]) {
            Err(error) => return error,
            Ok((_, 200, body)) => {
                if let Ok(versions) = parse::<Versions>(&body)
                    && versions.server == "conchiglia-cloud"
                {
                    return if version > versions.newest {
                        Error::OldServer
                    } else if version < versions.oldest {
                        Error::OldClient
                    } else {
                        Error::Untrusted
                    };
                }
            }
            Ok(_) => {}
        }
        match self.exchange("GET", OLD_PATH, &[]) {
            Ok((true, ..)) => Error::OldServer,
            Ok((_, 401, _)) => Error::Denied,
            Ok(_) => Error::Untrusted,
            Err(error) => error,
        }
    }

    /// Returns whether the answer comes from our server, its status and its body.
    fn exchange(
        &self,
        method: &'static str,
        path: &str,
        body: &[u8],
    ) -> Result<(bool, u16, Vec<u8>), Error> {
        let nonce = nonce();
        let signature = self.secret.sign_request(method, path, &nonce, body);
        let request = Request {
            method,
            url: format!("{}{path}", self.url),
            headers: [
                (USER_HEADER, self.user.clone()),
                (NONCE_HEADER, nonce.clone()),
                (SIGNATURE_HEADER, signature),
            ],
            body,
        };
        let response = self.transport.send(&request).map_err(Error::Unreachable)?;
        let Response { status, body, .. } = response;
        let trusted = response
            .signature
            .is_some_and(|s| self.secret.is_response(&s, &nonce, status, &body));
        Ok((trusted, status, body))
    }
}

/// The version of the protocol that a path belongs to, as in `/v2/saves`.
fn version(path: &str) -> u32 {
    let version = path.strip_prefix("/v").and_then(|p| p.split('/').next());
    version.and_then(|v| v.parse().ok()).unwrap_or_default()
}

/// What is on the first line, and what comes after it.
fn split(body: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = body.iter().position(|b| *b == b'\n')?;
    Some((&body[..end], &body[end + 1..]))
}

fn outcome(answer: (u16, Vec<u8>)) -> Result<Outcome, Error> {
    match answer {
        (200, body) => parse(&body).map(Outcome::Done),
        (409, body) => parse(&body).map(Outcome::Outdated),
        (status, _) => Err(Error::Failed(status)),
    }
}

fn parse<D: DeserializeOwned>(body: &[u8]) -> Result<D, Error> {
    serde_json::from_slice(body).map_err(|_| Error::Untrusted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completes_addresses() {
        let url = |server: &str| {
            let server = server.to_owned();
            let account = Account {
                server,
                ..Default::default()
            };
            account.url()
        };
        assert_eq!(url(" 192.168.1.5 "), "http://192.168.1.5:8766");
        assert_eq!(url("nas.local:80/"), "http://nas.local:80");
        assert_eq!(url("https://me.example/ds/"), "https://me.example/ds");
    }

    #[test]
    fn the_unused_end_of_a_save_does_not_count() {
        assert_eq!(hash(b"abc"), hash(b"abc\xFF\xFF"));
        assert_ne!(hash(b"abc"), hash(b"abc\0"));
        assert_eq!(hash(b""), hash(&[0xFF; 512]));
        assert!(is_blank(&[0xFF; 8]) && is_blank(b"\0\0") && !is_blank(b"\0a"));
        let save = [&b"progress"[..], &[0xFF; 100_000]].concat();
        assert!(compress(&save, 3).len() < 1000);
        assert_eq!(decompress(&compress(&save, 3)).unwrap(), save);
        assert!(decompress(&compress(&vec![0; MAX_SAVE + 1], 1)).is_none());
        assert!(decompress(b"nonsense").is_none());
    }

    #[test]
    fn signatures_cover_everything() {
        let secret = Secret::new("abcd-EFGH");
        let signature = secret.sign_request("PUT", "/a", "1", b"x");
        let is = |s: &Secret, method, path, nonce, body| {
            s.is_request(&signature, method, path, nonce, body)
        };
        assert!(is(&Secret::new("ABCD efgh"), "PUT", "/a", "1", b"x"));
        assert!(!is(&Secret::new("other"), "PUT", "/a", "1", b"x"));
        assert!(!is(&secret, "GET", "/a", "1", b"x"));
        assert!(!is(&secret, "PUT", "/b", "1", b"x"));
        assert!(!is(&secret, "PUT", "/a", "2", b"x"));
        assert!(!is(&secret, "PUT", "/a", "1", b"y"));
        assert!(!secret.is_request("zz", "PUT", "/a", "1", b"x"));

        let signature = secret.sign_response("1", 200, b"x");
        assert!(secret.is_response(&signature, "1", 200, b"x"));
        assert!(!secret.is_response(&signature, "1", 409, b"x"));
        assert!(!secret.is_response(&signature, "2", 200, b"x"));
    }

    #[test]
    fn keys_cannot_leave_their_place() {
        assert!(is_valid_key("nds:AMCE-1A2B.3"));
        let long = format!("nds:{}", "a".repeat(65));
        for key in [
            "",
            "AMCE-1A2B",
            ":a",
            "nds:",
            "NDS:a",
            "nds:..",
            "nds:a/b",
            "nds:a b",
            "nds:è",
            "nds:a:b",
            &long,
        ] {
            assert!(!is_valid_key(key), "{key}");
        }
    }

    /// The server has the same test.
    #[test]
    fn signs_like_the_server() {
        let secret = Secret::new("abcd-efgh");
        assert_eq!(
            secret.sign_request("PUT", "/v1/saves/nds:A/0", "n", b"body"),
            "e0b61df9b6e814bdd8bee55d322bb7920e3c689d7ab6af799f0ea147bf3fea40"
        );
        assert_eq!(
            secret.sign_response("n", 200, b"body"),
            "4246568e82f3da53540d2f3c24797f48c3568011f6e6f7a26d2f93091fbb0398"
        );
        assert_eq!(
            hash(b"save\xFF\xFF"),
            "157dca92e4250458339d4b835250d44c238f3355e1b7986195188ee434e9baff"
        );
    }

    #[test]
    fn reads_connection_codes() {
        let read = |code| Account::from_code(code).map(|a| (a.server, a.user, a.token));
        let expected = |server: &str| Some((server.into(), "ada".into(), "ab-cd".into()));
        assert_eq!(
            read(" conchiglia:http://192.168.1.5:8766#ada:ab-cd\n"),
            expected("http://192.168.1.5:8766")
        );
        assert_eq!(
            read("conchiglia:https://me.example/ds#ada:ab-cd"),
            expected("https://me.example/ds")
        );
        for wrong in [
            "",
            "https://example.com",
            "conchiglia:ftp://a#ada:ab",
            "conchiglia:http://#ada:ab",
            "conchiglia:http://a b#ada:ab",
            "conchiglia:http://a#ada",
            "conchiglia:http://a#ada:",
            "conchiglia:http://a#a/b:c",
        ] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_scheme_is_no_address() {
        let is_complete = |server: &str| {
            let account = Account {
                server: server.into(),
                user: "ada".into(),
                token: "abcd".into(),
                ..Default::default()
            };
            account.is_complete()
        };
        assert!(is_complete("me.example") && is_complete("https://me.example"));
        assert!(!is_complete(" ") && !is_complete("http://") && !is_complete("https:// "));
    }

    #[test]
    fn the_token_is_not_shown() {
        let account = Account {
            token: "secret".into(),
            ..Default::default()
        };
        assert!(!format!("{account:?}").contains("secret"));
    }
}
