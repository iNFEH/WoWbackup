//! Embeds the application icon in the Windows executable.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        println!("cargo:rerun-if-changed=packaging/windows/wow-backup.rc");
        println!("cargo:rerun-if-changed=packaging/windows/wow-backup.ico");
        embed_resource::compile_for(
            "packaging/windows/wow-backup.rc",
            ["wow-backup"],
            embed_resource::ParamsIncludeDirs(["packaging/windows"]),
        )
        .manifest_required()
        .expect("could not embed the Windows application icon");
    }
}
