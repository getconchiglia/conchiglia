//! New versions of the program: finds them, downloads them and puts them in place.
//!
//! They come from the releases on GitHub, which also tell the SHA-256 of each file. Nothing
//! is opened unless it matches, and the version in use stays until the new one is whole.

use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

const LATEST: &str = "https://api.github.com/repos/getconchiglia/conchiglia/releases/latest";
/// Where people download it.
pub const PAGE: &str = "https://github.com/getconchiglia/conchiglia/releases/latest";
const MAX_ANSWER: u64 = 1024 * 1024;
const MAX_FILE: u64 = 256 * 1024 * 1024;
/// Between two reports of a download.
const REPORT_EVERY: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3]);

impl Version {
    pub fn current() -> Self {
        env!("CARGO_PKG_VERSION").parse().unwrap_or(Self([0; 3]))
    }
}

impl FromStr for Version {
    type Err = anyhow::Error;

    /// Only those that are for everyone: three numbers, as in `v1.2.0`.
    fn from_str(text: &str) -> Result<Self> {
        let numbers = text.strip_prefix('v').unwrap_or(text).split('.');
        let numbers: Vec<u32> = numbers
            .map(|n| {
                n.parse()
                    .with_context(|| format!("{text} is not a version"))
            })
            .collect::<Result<_>>()?;
        let numbers = numbers.try_into();
        numbers.map_or_else(|_| bail!("{text} is not a version"), |n| Ok(Self(n)))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

/// How this copy of the program was installed, and so how it is replaced.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// An application of macOS, in this folder.
    Bundle(PathBuf),
    /// By the installer for Windows.
    Installer,
    AppImage(PathBuf),
    /// By the system, which is the only one that can replace it.
    Package,
}

impl Kind {
    /// `None` for one that was only built, which nobody has to replace.
    pub fn detect() -> Option<Self> {
        let program = std::env::current_exe().ok()?;
        if cfg!(target_os = "macos") {
            return bundle_of(&program).map(Self::Bundle);
        }
        if cfg!(windows) {
            let uninstaller = program.with_file_name("uninstall.exe");
            return uninstaller.is_file().then_some(Self::Installer);
        }
        // Another program may have left these to the ones that it starts.
        let folder = std::env::var_os("APPDIR").filter(|folder| program.starts_with(folder));
        if let (Some(_), Some(image)) = (folder, std::env::var_os("APPIMAGE")) {
            return Some(Self::AppImage(image.into()));
        }
        program.starts_with("/usr").then_some(Self::Package)
    }

    /// What the release calls the file for it.
    fn file(&self) -> Option<&'static str> {
        match self {
            Self::Bundle(_) => Some("conchiglia-macos-universal.dmg"),
            Self::Installer => Some("conchiglia-windows-x64-setup.exe"),
            Self::AppImage(_) => Some("conchiglia-linux-x64.AppImage"),
            Self::Package => None,
        }
    }

    /// Where the new version waits, beside the one in use: only there it can take its place
    /// in a single step.
    fn staging(&self) -> Option<PathBuf> {
        match self {
            Self::Bundle(place) | Self::AppImage(place) => {
                let name = place.file_name()?.to_string_lossy();
                Some(place.with_file_name(format!(".{name}.new")))
            }
            Self::Installer | Self::Package => None,
        }
    }
}

fn bundle_of(program: &Path) -> Option<PathBuf> {
    let bundle = program.ancestors().nth(3)?;
    let is_bundle = bundle.extension().is_some_and(|e| e == "app")
        && program.parent()? == bundle.join("Contents/MacOS");
    is_bundle.then(|| bundle.to_owned())
}

/// A new version that only has to take the place of this one.
#[derive(Clone, Debug, PartialEq)]
pub struct Ready {
    pub version: Version,
    kind: Kind,
    file: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Nobody has asked yet.
    Unknown,
    Looking,
    /// This is the latest one.
    Latest,
    /// From 0 to 1.
    Downloading(Version, f32),
    Ready(Ready),
    /// There is one, but it has to be installed by hand.
    Manual(Version),
    Failed(String),
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    /// `sha256:` and 64 digits.
    digest: Option<String>,
    browser_download_url: String,
}

pub struct Updater {
    kind: Option<Kind>,
    /// For what is being downloaded.
    folder: PathBuf,
    source: String,
    state: Arc<Mutex<State>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Updater {
    /// `wake` is called whenever the state changes.
    pub fn new(folder: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let kind = Kind::detect();
        log::debug!("installed as {kind:?}");
        // To try it without a release.
        let source = std::env::var("CONCHIGLIA_UPDATES").unwrap_or_else(|_| LATEST.to_owned());
        Self {
            kind,
            folder,
            source,
            state: Arc::new(Mutex::new(State::Unknown)),
            wake: Arc::new(wake),
        }
    }

    /// Whether there is something to replace.
    pub fn is_possible(&self) -> bool {
        self.kind.is_some()
    }

    pub fn state(&self) -> State {
        let state = self.state.lock();
        state.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Looks for a new version in the background, and gets it ready.
    pub fn start(&self) {
        let Some(kind) = self.kind.clone() else {
            return;
        };
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if matches!(
                *state,
                State::Looking | State::Downloading(..) | State::Ready(_)
            ) {
                return;
            }
            *state = State::Looking;
        }
        let (state, wake) = (self.state.clone(), self.wake.clone());
        let (folder, source) = (self.folder.clone(), self.source.clone());
        std::thread::spawn(move || {
            let tell = |new: State| {
                *state.lock().unwrap_or_else(PoisonError::into_inner) = new;
                wake();
            };
            let end = look(&kind, &folder, &source, &tell).unwrap_or_else(|error| {
                log::warn!("cannot update: {error:#}");
                clean(&kind, &folder);
                State::Failed(format!("{error:#}"))
            });
            log::info!("update: {end:?}");
            tell(end);
        });
    }

    /// As if there were one, to see how it looks.
    #[doc(hidden)]
    pub fn simulate(&mut self, version: &str) {
        let version = version.parse().unwrap_or(Version::current());
        self.kind = Some(Kind::Package);
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = State::Manual(version);
    }
}

fn look(kind: &Kind, folder: &Path, source: &str, tell: &impl Fn(State)) -> Result<State> {
    clean(kind, folder);
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(30 * 60)))
        .https_only(source.starts_with("https://"))
        .user_agent(concat!("conchiglia/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let mut answer = agent.get(source).call()?;
    let answer = answer.body_mut().with_config().limit(MAX_ANSWER);
    let release: Release = serde_json::from_slice(&answer.read_to_vec()?)?;
    let version: Version = release.tag_name.parse()?;
    if version <= Version::current() {
        return Ok(State::Latest);
    }
    let asset = kind.file();
    let asset = asset.and_then(|name| release.assets.iter().find(|a| a.name == name));
    let Some(asset) = asset.filter(|_| can_replace(kind)) else {
        return Ok(State::Manual(version));
    };
    let file = folder.join(&asset.name);
    download(&agent, asset, &file, |part| {
        tell(State::Downloading(version, part));
    })?;
    let file = prepare(kind, &file, version)?;
    Ok(State::Ready(Ready {
        version,
        kind: kind.clone(),
        file,
    }))
}

/// Removes what was left by an update that did not end, or by the last one.
fn clean(kind: &Kind, folder: &Path) {
    let _ = fs::remove_dir_all(folder);
    if let Some(staging) = kind.staging() {
        remove(&staging);
    }
}

fn remove(path: &Path) {
    let _ = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
}

/// Whether the folder of the program can be changed. That of an application that was opened
/// from where it was downloaded cannot: macOS shows it a copy of itself.
fn can_replace(kind: &Kind) -> bool {
    let Some(staging) = kind.staging() else {
        return true;
    };
    let is_free = File::create(&staging).is_ok();
    remove(&staging);
    is_free
}

/// Leaves the file only if it is the one that the release tells about.
fn download(agent: &ureq::Agent, asset: &Asset, file: &Path, tell: impl Fn(f32)) -> Result<()> {
    let digest = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"));
    let digest = digest.context("the release does not tell how to check the file")?;
    ensure!(
        (1..=MAX_FILE).contains(&asset.size),
        "the file has a strange size"
    );
    fs::create_dir_all(file.parent().context("no folder")?)?;
    let part = file.with_extension("part");
    let mut answer = agent.get(&asset.browser_download_url).call()?;
    // One more byte than expected is enough to know that it is wrong.
    let mut body = answer.body_mut().as_reader().take(asset.size + 1);
    let mut output = File::create(&part)?;
    let (mut sum, mut done, mut told) = (Sha256::new(), 0, Instant::now());
    let mut buffer = vec![0; 64 * 1024];
    tell(0.0);
    loop {
        let len = body.read(&mut buffer)?;
        if len == 0 {
            break;
        }
        sum.update(&buffer[..len]);
        output.write_all(&buffer[..len])?;
        done += len as u64;
        if told.elapsed() >= REPORT_EVERY {
            told = Instant::now();
            tell(done as f32 / asset.size as f32);
        }
    }
    output.sync_all()?;
    drop(output);
    let found: String = sum.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if done != asset.size || !found.eq_ignore_ascii_case(digest) {
        let _ = fs::remove_file(&part);
        bail!("the file did not arrive whole");
    }
    fs::rename(&part, file)?;
    Ok(())
}

/// Does all that can be done while the program is open, and returns what is left to put in
/// its place.
fn prepare(kind: &Kind, file: &Path, version: Version) -> Result<PathBuf> {
    let Some(staging) = kind.staging() else {
        return Ok(file.to_owned());
    };
    let result = match kind {
        Kind::Bundle(_) => unpack(file, &staging, version),
        _ => copy_program(file, &staging),
    };
    let _ = fs::remove_file(file);
    // Empty by now.
    let _ = file.parent().map(fs::remove_dir);
    result.map(|()| staging)
}

fn copy_program(file: &Path, to: &Path) -> Result<()> {
    fs::copy(file, to)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(to, fs::Permissions::from_mode(0o755))?;
    }
    // Windows does it only for those who may write.
    File::options().write(true).open(to)?.sync_all()?;
    Ok(())
}

/// Takes the application out of its disk image.
fn unpack(image: &Path, to: &Path, version: Version) -> Result<()> {
    let mount = Mount::new(image)?;
    // Its folder cannot be left open, or the image would not close.
    let files = fs::read_dir(&mount.0)?.collect::<std::io::Result<Vec<_>>>()?;
    let mut files = files.iter().map(fs::DirEntry::path);
    let bundle = files.find(|f| f.extension().is_some_and(|e| e == "app"));
    let bundle = bundle.context("there is no application inside")?;
    run(Command::new("/usr/bin/ditto").arg(&bundle).arg(to))?;
    drop(mount);
    // macOS would not open one that is not whole.
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(to))?;
    let found = run(Command::new("/usr/bin/defaults")
        .arg("read")
        .arg(to.join("Contents/Info"))
        .arg("CFBundleShortVersionString"))?;
    ensure!(
        found.trim().parse::<Version>()? == version,
        "it contains version {}",
        found.trim()
    );
    Ok(())
}

/// A disk image that can be read, until it is dropped.
struct Mount(PathBuf);

impl Mount {
    fn new(image: &Path) -> Result<Self> {
        let folder = image.with_extension("mounted");
        fs::create_dir_all(&folder)?;
        run(Command::new("/usr/bin/hdiutil")
            .args(["attach", "-readonly", "-nobrowse", "-noautoopen", "-quiet"])
            .arg("-mountpoint")
            .arg(&folder)
            .arg(image))?;
        Ok(Self(folder))
    }
}

impl Drop for Mount {
    fn drop(&mut self) {
        let detach = |force: &[&str]| {
            run(Command::new("/usr/bin/hdiutil")
                .args(["detach", "-quiet"])
                .args(force)
                .arg(&self.0))
        };
        if let Err(error) = detach(&[]).or_else(|_| detach(&["-force"])) {
            log::warn!("{error:#}");
        }
        let _ = fs::remove_dir(&self.0);
    }
}

fn run(command: &mut Command) -> Result<String> {
    log::debug!("running {command:?}");
    let name = command.get_program().to_string_lossy().into_owned();
    let output = command.output().with_context(|| name.clone())?;
    ensure!(
        output.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

impl Ready {
    /// Puts the new version in place. Only as the last thing before the program ends: on
    /// Windows, the installer closes it if it is still open.
    ///
    /// Without `restart`, one that takes more than an instant is left for another time.
    pub fn install(&self, restart: bool) -> Result<()> {
        match &self.kind {
            Kind::Bundle(place) => {
                let result = replace(place, &self.file);
                if restart {
                    // The one in use, if it could not be replaced.
                    let mut open = Command::new("/usr/bin/open");
                    open.arg("-n").arg(place).spawn()?;
                }
                result
            }
            Kind::AppImage(place) => {
                let result = fs::rename(&self.file, place);
                if restart {
                    Command::new(place)
                        .env_remove("APPDIR")
                        .env_remove("APPIMAGE")
                        .spawn()?;
                }
                Ok(result?)
            }
            Kind::Installer if restart => {
                // Shows only its progress, opens the new version, and does not put back a
                // shortcut that the user has deleted.
                let arguments = ["/P", "/R", "/NS"];
                Command::new(&self.file).args(arguments).spawn()?;
                Ok(())
            }
            Kind::Installer | Kind::Package => Ok(()),
        }
    }
}

/// Puts a folder in place of another, which comes back if something goes wrong.
fn replace(place: &Path, new: &Path) -> Result<()> {
    let name = place.file_name().context("no name")?.to_string_lossy();
    let old = place.with_file_name(format!(".{name}.old"));
    remove(&old);
    fs::rename(place, &old)?;
    if let Err(error) = fs::rename(new, place) {
        fs::rename(&old, place)?;
        return Err(error.into());
    }
    remove(&old);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader};
    use std::net::TcpListener;

    const FILE: &[u8] = b"a new version of the program";

    fn sum(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// A release with this version, whose file is said to have this size and digest.
    fn serve(tag: &str, size: usize, digest: Option<String>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let digest = digest.map(|d| format!("sha256:{d}"));
        let assets: Vec<_> = [
            "conchiglia-macos-universal.dmg",
            "conchiglia-windows-x64-setup.exe",
            "conchiglia-linux-x64.AppImage",
        ]
        .iter()
        .map(|name| {
            let url = format!("{address}/file");
            serde_json::json!({
                "name": name, "size": size, "digest": digest, "browser_download_url": url,
            })
        })
        .collect();
        let release = serde_json::json!({ "tag_name": tag, "draft": false, "assets": assets });
        let release = release.to_string().into_bytes();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(&stream).lines();
                let request = lines.next().unwrap().unwrap();
                while lines.next().is_some_and(|l| !l.unwrap().is_empty()) {}
                let body = if request.contains(" /file ") {
                    FILE
                } else {
                    &release[..]
                };
                let length = body.len();
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n");
                write!(stream, "{head}Connection: close\r\n\r\n").unwrap();
                stream.write_all(body).unwrap();
            }
        });
        address
    }

    #[test]
    fn compares_versions() {
        let version = |text: &str| text.parse::<Version>();
        assert!(version("v1.10.0").unwrap() > version("1.9.9").unwrap());
        assert_eq!(version("v1.2.3").unwrap().to_string(), "1.2.3");
        for wrong in ["", "v1", "1.2", "1.2.3.4", "1.2.3-beta", "latest", "1..2"] {
            assert!(version(wrong).is_err(), "{wrong}");
        }
        assert_ne!(Version::current(), Version([0; 3]));
    }

    #[test]
    fn recognizes_an_application() {
        let bundle = |path: &str| bundle_of(Path::new(path));
        let place = PathBuf::from("/Applications/My shell.app");
        let program = "/Applications/My shell.app/Contents/MacOS/conchiglia";
        assert_eq!(bundle(program), Some(place));
        assert_eq!(bundle("/src/target/debug/conchiglia"), None);
        assert_eq!(bundle("/conchiglia"), None);
        assert_eq!(bundle("/a.app/b/c/conchiglia"), None);
        // These tests are not installed.
        assert_eq!(Kind::detect(), None);
    }

    #[test]
    fn gets_a_new_version_ready_and_puts_it_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let place = dir.path().join("Conchiglia.AppImage");
        fs::write(&place, "the old one").unwrap();
        let kind = Kind::AppImage(place.clone());
        let folder = dir.path().join("updates");
        let source = serve("v99.0.0", FILE.len(), Some(sum(FILE)));
        let told = Mutex::new(Vec::new());
        let state = look(&kind, &folder, &source, &|s| told.lock().unwrap().push(s)).unwrap();
        let version = Version([99, 0, 0]);
        let first = told.into_inner().unwrap().remove(0);
        assert_eq!(first, State::Downloading(version, 0.0));
        let State::Ready(ready) = state else {
            panic!("{state:?}");
        };
        assert_eq!(ready.version, version);
        assert_eq!(fs::read(&place).unwrap(), b"the old one");
        ready.install(false).unwrap();
        assert_eq!(fs::read(&place).unwrap(), FILE);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = place.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111);
        }
        clean(&kind, &folder);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn never_keeps_a_file_that_is_not_the_right_one() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("updates");
        let size = FILE.len();
        for (size, digest) in [
            (size, Some(sum(b"something else"))),
            (size - 1, Some(sum(FILE))),
            (size + 1, Some(sum(FILE))),
            (size, None),
            (0, Some(sum(FILE))),
        ] {
            let source = serve("v99.0.0", size, digest);
            let result = look(&Kind::Installer, &folder, &source, &|_| {});
            assert!(result.is_err(), "{result:?}");
            let left = fs::read_dir(&folder).map_or(0, Iterator::count);
            assert_eq!(left, 0);
        }
    }

    #[test]
    fn leaves_the_rest_alone() {
        let dir = tempfile::tempdir().unwrap();
        let look = |kind: &Kind, tag: &str| {
            let source = serve(tag, FILE.len(), Some(sum(FILE)));
            look(kind, &dir.path().join("updates"), &source, &|_| {})
        };
        let same = format!("v{}", Version::current());
        assert_eq!(look(&Kind::Installer, &same).unwrap(), State::Latest);
        assert_eq!(look(&Kind::Installer, "v0.9.0").unwrap(), State::Latest);
        assert!(look(&Kind::Installer, "v99.0.0-beta").is_err());
        let manual = State::Manual(Version([99, 0, 0]));
        assert_eq!(look(&Kind::Package, "v99.0.0").unwrap(), manual);
        // A folder where nothing can be written.
        let gone = Kind::AppImage(dir.path().join("gone/Conchiglia.AppImage"));
        assert_eq!(look(&gone, "v99.0.0").unwrap(), manual);
    }

    #[test]
    fn brings_back_the_old_folder_if_there_is_no_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let (place, new) = (dir.path().join("A.app"), dir.path().join(".A.app.new"));
        fs::create_dir(&place).unwrap();
        fs::write(place.join("version"), "1").unwrap();
        assert!(replace(&place, &new).is_err());
        assert_eq!(fs::read(place.join("version")).unwrap(), b"1");
        fs::create_dir(&new).unwrap();
        fs::write(new.join("version"), "2").unwrap();
        replace(&place, &new).unwrap();
        assert_eq!(fs::read(place.join("version")).unwrap(), b"2");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
