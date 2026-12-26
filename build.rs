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
    res.set_manifest(&format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="tekno-lab.RigWarden" version="{}.0"/>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application><supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/></application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings><dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness></windowsSettings>
  </application>
</assembly>"#,
        env!("CARGO_PKG_VERSION")
    ));
    res.compile().expect("could not compile the Windows resources");
}
