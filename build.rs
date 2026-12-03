fn main() {
    println!("cargo:rerun-if-changed=assets/noisetrim.rc");
    println!("cargo:rerun-if-changed=assets/noisetrim.ico");
    println!("cargo:rerun-if-env-changed=NOISETRIM_BUNDLE_LICENSES");
    let macros: &[&str] = if std::env::var_os("NOISETRIM_BUNDLE_LICENSES").is_some() {
        println!("cargo:rerun-if-changed=LICENSE");
        println!("cargo:rerun-if-changed=src/dsp/silero/LICENSE-MIT");
        println!("cargo:rerun-if-changed=dist/THIRD-PARTY-NOTICES.txt");
        &["BUNDLE_LICENSES"]
    } else {
        &[]
    };
    embed_resource::compile_for("assets/noisetrim.rc", ["noisetrim"], macros)
        .manifest_required()
        .expect("Embed NoiseTrim resources in the Windows executable");
}
