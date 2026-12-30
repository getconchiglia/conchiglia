# Conchiglia

Conchiglia is a native library manager for DS, DSi and GBA games, available for Windows,
macOS and Linux. It reads the metadata stored in each game file, displays the collection as
a grid of covers, organizes file names and saves, and starts games in the emulator of your
choice.

It is a standalone application. Saves can optionally be shared with other devices through
the companion projects:

| Project | Description |
| --- | --- |
| **Conchiglia** | Library manager for computers, and the shared `conchiglia-core` library |
| [Conchiglia 3DS](https://github.com/getconchiglia/conchiglia-3ds) | Game launcher for the 3DS |
| [Conchiglia DSi](https://github.com/getconchiglia/conchiglia-dsi) | Game launcher for the DSi |
| [Conchiglia Cloud](https://github.com/getconchiglia/conchiglia-cloud) | Self-hosted save synchronization server |

## Purpose

Conchiglia is a free and open source project for people who want to preserve the games they
own, in the same way that others digitize their records and discs. It is designed to be
self-hosted: games and saves remain on devices under the control of their owner, and no
subscription or third-party account is required.

## Features

- Separate DS and GBA libraries, each with its own folder and emulator.
- Searchable collection, sorted by title, last played or most played. Files are indexed once,
  so large collections and slow drives open quickly.
- Batch renaming from a template, with preview and undo. Saves are renamed with their game,
  and existing files are never overwritten.
- Recovery of saves that no longer match a game, and detection of duplicate games.
- Up to ten named save slots per game, with any emulator that stores saves next to the games.
- Covers from an online database or from local images.
- Play time tracking.
- Optional save synchronization, with a comparison before each game starts. The server is
  configured by scanning a QR code with the webcam.
- Full support for mouse, keyboard and game controllers.
- Automatic updates, which can be disabled.
- Detection of damaged headers and incomplete files.

## Installation

Download the installer for your system from the
[latest release](https://github.com/getconchiglia/conchiglia/releases/latest):

| System | File |
| --- | --- |
| Windows 10 or later, 64-bit | `conchiglia-windows-x64-setup.exe` |
| macOS 11 or later, Apple silicon and Intel | `conchiglia-macos-universal.dmg` |
| Debian 12, Ubuntu 22.04 or later, 64-bit | `conchiglia-linux-x64.deb` |
| Other Linux distributions, 64-bit | `conchiglia-linux-x64.AppImage` |

`SHA256SUMS` contains the checksums of all files.

The installers are not signed with a developer certificate, and the system may display a
warning when they are first opened:

- **Windows**: select *More info*, then *Run anyway*.
- **macOS**: open the application once, then select *Open Anyway* in *System Settings* >
  *Privacy & Security*.
- **Linux**: install the package with `sudo apt install ./conchiglia-linux-x64.deb`, or make
  the AppImage executable with `chmod +x`.

New versions are then [installed by the application](docs/GUIDE.md#updates), except for the
Debian package, which has to be downloaded again.

## Usage

1. Open the folder that contains your DS games, or drop it on the window.
2. For GBA games, select the second round button at the top of the window and open their folder.
3. If no emulator was detected, choose one for each library in the settings.
4. Select a game and press Enter to start it.

The [user guide](docs/GUIDE.md) describes every feature in detail, including keyboard
shortcuts, save management, synchronization and the location of application data.

## Development

### Prerequisites

- [Rust](https://rustup.rs) 1.92 or later.
- On Linux, the ALSA and udev development packages and libclang: `libasound2-dev`,
  `libudev-dev` and `libclang-dev` on Debian and Ubuntu, `alsa-lib-devel`, `systemd-devel` and
  `clang-devel` on Fedora.

### Building

```sh
git clone https://github.com/getconchiglia/conchiglia.git
cd conchiglia
cargo run --example demo_library -- target/demo    # generates a sample library
cargo run -- target/demo                           # opens it
```

The files in the sample library contain no code. They are intended for work on the interface
and cannot be started.

### Testing

Run the same checks as the continuous integration workflow before submitting a change:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

### Development tools

| Command or variable | Description |
| --- | --- |
| `cargo run -- --debug target/demo` | Enables logging. Logs contain file paths and should be reviewed before sharing |
| `CONCHIGLIA_DATA_DIR=target/data` | Stores settings and covers separately from the installed application |
| `CONCHIGLIA_UPDATES=http://127.0.0.1:8000/latest.json` | Looks for new versions at another address, with the format of the GitHub API. Only installed copies look for them |
| `CONCHIGLIA_SLOW_SCAN=50` | Simulates a slow drive, with a delay in milliseconds for each file |
| `cargo run --example screenshots -- target/demo target/shots` | Saves an image of each screen |
| `cargo run --example sounds -- target/sounds.wav` | Exports the interface sounds to a file |
| `cargo run --example icons` | Regenerates the icons in `packaging/icons` |

### Repository layout

| Path | Contents |
| --- | --- |
| `src` | Desktop application |
| `crates/conchiglia-core` | Library shared with the launchers for consoles: game file parsing, library index, saves, statistics and synchronization client |
| `docs` | User documentation |
| `packaging` | Resources for the installers |

### Releasing

1. Update the version in `Cargo.toml`.
2. Push a tag with the same version, such as `v1.0.0`.
3. Review and publish the draft release created by the
   [release workflow](.github/workflows/release.yml).

As soon as it is published as the latest one, installed copies download it. They look for the
files by name, so the names of the installers cannot change.

When started manually, the workflow builds the installers without creating a release. To build
an installer for the current system:

```sh
cargo install cargo-packager --locked
cargo build --release
cargo packager --release
```

## Use of artificial intelligence

Generative AI tools were used extensively in the development of this project, including its
code, tests, documentation and graphics. The software is provided as is, without warranty of
any kind. Keep a backup of your games and saves.

## Legal notice

Conchiglia is an independent project, not affiliated with, endorsed by or sponsored by any
console manufacturer or game publisher. Product names are used solely to describe
compatibility and are the property of their respective owners.

This project does not contain or distribute games, system software or game artwork. Use it
only with copies of games that you own, in accordance with the laws of your country.

## License

Licensed under either the [MIT License](LICENSE-MIT) or the
[Apache License 2.0](LICENSE-APACHE), at your option. The licenses of third-party components
are listed in [THIRD-PARTY.md](THIRD-PARTY.md).
