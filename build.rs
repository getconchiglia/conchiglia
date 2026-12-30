//! Gives the Windows program its icon and its details, and the Mac program the reason why it
//! uses the webcam.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=packaging/icons/conchiglia.ico");
    println!("cargo::rerun-if-changed=packaging/macos/Info.plist");
    // The package has the same file. Without one, the system closes the program as soon as it
    // asks for the webcam.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let folder = std::env::var("CARGO_MANIFEST_DIR").expect("set by cargo");
        println!(
            "cargo::rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,\
             {folder}/packaging/macos/Info.plist"
        );
    }
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("packaging/icons/conchiglia.ico")
        .set("ProductName", "Conchiglia")
        .set("FileDescription", "Conchiglia")
        .compile()
        .expect("the resources of the program");
}
