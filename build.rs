fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "Zvuk Desktop");
        res.set("FileDescription", "Zvuk Desktop — Lightweight Music Client");
        res.set("LegalCopyright", "Open Source (Unofficial Zvuk Client)");
        if let Err(err) = res.compile() {
            eprintln!("Warning: failed to compile Windows resources: {err}");
        }
    }
}
