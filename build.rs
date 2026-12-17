//! Windows: bettet Icon und Versionsangaben in die `.exe` ein.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/printstat.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // Datei- und Produktversion übernimmt winresource aus Cargo.toml.
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/printstat.ico")
        .set("ProductName", "PrintStat")
        .set("FileDescription", "PrintStat")
        .set("CompanyName", "bit-Systemberatung")
        .set(
            "LegalCopyright",
            "Copyright © 2026 Phillip Steffenhagen | bit-Systemberatung",
        )
        .set("OriginalFilename", "printstat.exe")
        .set_language(0x0407); // Deutsch (Deutschland)
    if let Err(e) = res.compile() {
        panic!("Windows-Ressourcen konnten nicht erzeugt werden: {e}");
    }
}
