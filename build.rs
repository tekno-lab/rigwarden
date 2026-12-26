// Gives RigWarden.exe its icon and the file-properties block (antivirus heuristics treat an anonymous exe more suspiciously).
fn main() {
    println!("cargo:rerun-if-changed=assets/rigwarden.ico");
    println!("cargo:rerun-if-changed=web");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/rigwarden.ico");
    for (key, value) in [
        ("CompanyName", "tekno-lab"),
        ("FileDescription", "RigWarden - PC monitor, limiter and health check"),
        ("InternalName", "RigWarden"),
        ("LegalCopyright", "PolyForm Noncommercial License 1.0.0"),
        ("OriginalFilename", "RigWarden.exe"),
        ("ProductName", "RigWarden"),
        ("Comments", "https://github.com/tekno-lab/rigwarden"),
    ] {
        res.set(key, value);
    }
    res.compile().expect("could not compile the Windows resources");
}
