//! Fills a folder with content-free `.nds` and `.gba` files, for trying Conchiglia
//! without real dumps: `cargo run --example demo_library -- some/folder [count]`

use std::time::{Duration, SystemTime};
use std::{fs, path::PathBuf};

fn main() -> std::io::Result<()> {
    let folder = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .expect("usage: demo_library FOLDER"),
    );
    fs::create_dir_all(&folder)?;
    let games = [
        ("AMCE", "MARIO KART DS\nNintendo"),
        ("A2DE", "NEW\nSUPER MARIO BROS.\nNintendo"),
        ("ADAE", "POKÉMON\nDIAMOND VERSION\nNintendo"),
        ("ADME", "Animal Crossing:\nWild World\nNintendo"),
        ("AZEP", "The Legend of Zelda:\nPhantom Hourglass\nNintendo"),
        ("ASCE", "Sonic Rush\nSEGA"),
        ("AYWE", "YOSHI'S ISLAND DS\nNintendo"),
        ("ASME", "SUPER MARIO 64 DS\nNintendo"),
        ("AGYE", "Phoenix Wright\nAce Attorney\nCAPCOM"),
        (
            "A5FE",
            "Professor Layton and\nthe Curious Village\nNintendo",
        ),
        ("IPKE", "POKÉMON\nHeartGold Version\nNintendo"),
        ("IRBO", "Pokémon\nBlack Version\nNintendo"),
        ("AH9E", "Tony Hawk's\nAmerican Sk8land\nActivision"),
        ("ACVE", "CASTLEVANIA\nDawn of Sorrow\nKONAMI"),
        ("YCOE", "Call of Duty 4:\nModern Warfare\nActivision"),
        ("AMHE", "METROID PRIME\nHUNTERS\nNintendo"),
        ("####", "My Homebrew\nMe"),
        ("ZZZJ", "ゲームのテスト\nテスト"),
    ];
    let count = std::env::args()
        .nth(2)
        .map_or(games.len(), |n| n.parse().expect("a number"));
    for (i, (code, title)) in games.iter().cycle().take(count).enumerate() {
        let color = (i as u16).wrapping_mul(7919) & 0x7FFF;
        let mut rom = conchiglia::nds::synthetic_rom("DEMO", code, title, color);
        if i == 7 {
            rom.pop(); // one damaged dump
        }
        let stem = format!("NTR-{:04}_dump({i})", i * 37);
        fs::write(folder.join(format!("{stem}.nds")), rom)?;
        if i % 3 == 0 {
            let save = fs::File::create(folder.join(format!("{stem}.sav")))?;
            save.set_len(512 * 1024)?;
            let age = Duration::from_secs(3600 * 30 * (i as u64 % 300 + 1));
            save.set_modified(SystemTime::now() - age)?;
        }
    }
    // These have no title inside, only the name of the file.
    let gba = [
        ("BPEE", "Pokemon - Emerald Version (USA, Europe)"),
        ("AMAE", "Super Mario Advance (USA, Europe)"),
        ("BZME", "The Legend of Zelda - The Minish Cap (USA)"),
        ("AMTE", "Metroid Fusion (USA)"),
        ("AGSE", "Golden Sun (USA, Europe)"),
        ("A88P", "Mario & Luigi - Superstar Saga (Europe)"),
        ("AMKP", "Mario Kart - Super Circuit (Europe)"),
        ("BPEE", "A modified Emerald v1.2"),
        ("", "Homebrew"),
    ];
    for (i, (code, name)) in gba.iter().enumerate() {
        let mut rom = conchiglia_core::gba::synthetic_rom("DEMO", code);
        if i == 6 {
            rom[0xBD] ^= 1; // one damaged header
        }
        fs::write(folder.join(format!("{name}.gba")), rom)?;
        if i % 3 == 0 {
            fs::write(folder.join(format!("{name}.sav")), [1; 32 * 1024])?;
        }
    }
    let count = count + gba.len();
    println!("Created {} demo files in {}", count, folder.display());
    Ok(())
}
