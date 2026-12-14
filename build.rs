// Windows only: give recipebox.exe its icon, version details and manifest.
fn main() {
    println!("cargo:rerun-if-changed=packaging/icon.ico");
    println!("cargo:rerun-if-changed=packaging/recipebox.exe.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("packaging/icon.ico")
            .set_manifest_file("packaging/recipebox.exe.manifest")
            .set("ProductName", "Recipe Box")
            .set("FileDescription", "Recipe Box")
            .set("CompanyName", "Recipe Box")
            .set("LegalCopyright", "Recipe Box");
        if let Err(e) = res.compile() {
            panic!("couldn't add the Windows icon and details: {e}");
        }
    }
}
