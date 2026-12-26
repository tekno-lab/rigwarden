// Gives RamCapper.exe its icon and the file-properties block (antivirus heuristics treat an anonymous exe more suspiciously).
fn main() {
    println!("cargo:rerun-if-changed=assets/ramcapper.ico");
    println!("cargo:rerun-if-changed=web");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/ramcapper.ico");
    for (key, value) in [
        ("CompanyName", "tekno-lab"),
        ("FileDescription", "RamCapper - RAM monitor and limiter"),
        ("InternalName", "RamCapper"),
        ("LegalCopyright", "PolyForm Noncommercial License 1.0.0"),
        ("OriginalFilename", "RamCapper.exe"),
        ("ProductName", "RamCapper"),
        ("Comments", "https://github.com/tekno-lab/ramcapper"),
    ] {
        res.set(key, value);
    }
    res.compile().expect("could not compile the Windows resources");
}
