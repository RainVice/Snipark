use std::env;
use std::fs;
use std::path::PathBuf;
use std::process;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let manifest_dir = match env::var("CARGO_MANIFEST_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(err) => fail(&format!("CARGO_MANIFEST_DIR is not set: {err}")),
    };
    let out_dir = match env::var("OUT_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(err) => fail(&format!("OUT_DIR is not set: {err}")),
    };

    let assets_dir = manifest_dir.join("..").join("..").join("assets");
    let icon_path = assets_dir.join("Snipark.ico");
    println!("cargo:rerun-if-changed={}", icon_path.display());

    if !icon_path.is_file() {
        fail(&format!(
            "missing Windows icon asset at {}; run `python3 scripts/gen_icons.py --ico assets/Snipark.ico`",
            icon_path.display()
        ));
    }

    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| String::from("0.1.11"));
    let major = env::var("CARGO_PKG_VERSION_MAJOR").unwrap_or_else(|_| String::from("0"));
    let minor = env::var("CARGO_PKG_VERSION_MINOR").unwrap_or_else(|_| String::from("1"));
    let patch = env::var("CARGO_PKG_VERSION_PATCH").unwrap_or_else(|_| String::from("11"));

    // Do NOT embed RT_MANIFEST here: `gpui` already embeds `1 RT_MANIFEST` with PerMonitorV2 DPI awareness.
    let rc_content = format!(
        r#"#pragma code_page(65001)

1 ICON "Snipark.ico"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "CompanyName", "RainVice"
            VALUE "FileDescription", "Snipark Clipboard Manager"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "snipark"
            VALUE "LegalCopyright", "Copyright (c) 2026 RainVice (MIT License)"
            VALUE "OriginalFilename", "snipark.exe"
            VALUE "ProductName", "Snipark"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );

    let rc_path = out_dir.join("snipark.rc");
    if let Err(err) = fs::write(&rc_path, rc_content) {
        fail(&format!("failed to write {}: {err}", rc_path.display()));
    }

    if let Err(err) =
        embed_resource::compile(&rc_path, embed_resource::ParamsIncludeDirs([assets_dir]))
            .manifest_required()
    {
        fail(&format!("failed to compile Windows resource file: {err}"));
    }
}

fn fail(message: &str) -> ! {
    eprintln!("snipark-desktop build.rs error: {message}");
    process::exit(1);
}
