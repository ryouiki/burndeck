use embedinator::{Icon, ResourceBuilder};

fn main() {
    const ICON: &str = "assets/burndeck.png";
    println!("cargo:rerun-if-changed={ICON}");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }

    // Link Windows resources with the self-contained GNU toolchain. No SDK
    // or windres required. The versions come from the workspace via Cargo.
    let png = std::fs::read(ICON).expect("read Burndeck app icon");
    ResourceBuilder::from_env()
        .add_icon(1, Icon::from_png_bytes(png))
        .add_string("ProductName", "Burndeck")
        .add_string(
            "FileDescription",
            "Burndeck - AI subscription usage monitor",
        )
        .add_string("OriginalFilename", "burndeck.exe")
        .add_string("InternalName", "burndeck")
        .add_string("Comments", "https://github.com/ryouiki/burndeck")
        .finish();
}
