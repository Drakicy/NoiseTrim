use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=assets/noisetrim.rc");
    println!("cargo:rerun-if-changed=assets/noisetrim.ico");
    println!("cargo:rerun-if-env-changed=NOISETRIM_BUNDLE_LICENSES");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let version = env!("CARGO_PKG_VERSION");
    let major = env!("CARGO_PKG_VERSION_MAJOR");
    let minor = env!("CARGO_PKG_VERSION_MINOR");
    let patch = env!("CARGO_PKG_VERSION_PATCH");
    let out_dir =
        PathBuf::from(env::var_os("OUT_DIR").expect("Find Cargo's build output directory"));
    fs::write(
        out_dir.join("noisetrim-version.h"),
        format!(
            "#define NOISETRIM_VERSION {major},{minor},{patch},0\n#define NOISETRIM_VERSION_STRING \"{version}\\0\"\n"
        ),
    )
    .expect("Write NoiseTrim version information for Windows");

    let macros: &[&str] = if env::var_os("NOISETRIM_BUNDLE_LICENSES").is_some() {
        println!("cargo:rerun-if-changed=LICENSE");
        println!("cargo:rerun-if-changed=src/dsp/silero/LICENSE-MIT");
        println!("cargo:rerun-if-changed=src/dsp/dpdfnet/LICENSE-Apache");
        println!("cargo:rerun-if-changed=src/dsp/dpdfnet/SOURCE.md");
        println!("cargo:rerun-if-changed=dist/THIRD-PARTY-NOTICES.txt");
        &["BUNDLE_LICENSES"]
    } else {
        &[]
    };
    embed_resource::compile_for("assets/noisetrim.rc", ["noisetrim"], macros)
        .manifest_required()
        .expect("Embed NoiseTrim resources in the Windows executable");
}
