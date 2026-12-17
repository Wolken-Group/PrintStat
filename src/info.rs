//! Produktangaben an einer Stelle. Die Version kommt aus `Cargo.toml`.

/// Produktname.
pub const PRODUKT: &str = "PrintStat";
/// Programmversion.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Rechteinhaber.
pub const COPYRIGHT: &str = "Copyright © 2026 Phillip Steffenhagen | bit-Systemberatung";
/// Kurzfassung der Lizenz (vollständig in der Datei `LICENSE`).
pub const LIZENZ_KURZ: &str =
    "Kostenlos nutzbar, auch kommerziell. Der Verkauf ist nicht gestattet.";
