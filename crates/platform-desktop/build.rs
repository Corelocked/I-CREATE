//! Gives the Windows executable its icon and version.

fn main() {
    let icon = "../../packaging/icon.ico";
    println!("cargo:rerun-if-changed={icon}");
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon(icon)
            .set("ProductName", "iCreate")
            .set("FileDescription", "iCreate");
        resource
            .compile()
            .expect("the icon goes into the executable");
    }
}
