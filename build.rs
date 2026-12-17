use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn main() {
    println!("cargo:rerun-if-changed=assets/noisetrim.rc");
    println!("cargo:rerun-if-changed=assets/noisetrim.ico");
    println!("cargo:rerun-if-env-changed=NOISETRIM_BUNDLE_LICENSES");
    println!("cargo:rustc-check-cfg=cfg(native_pipewire)");
    let target_os = env::var("CARGO_CFG_TARGET_OS").expect("Find Cargo's target OS");
    build_localvqe();
    if target_os == "linux" {
        build_native_pipewire();
    }
    if matches!(target_os.as_str(), "linux" | "windows")
        && env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64")
    {
        build_native_dpdfnet(target_os == "linux");
    }
    if target_os != "windows" {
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
        println!("cargo:rerun-if-changed=src/dsp/dpdfnet/LICENSE-Apache");
        println!("cargo:rerun-if-changed=src/dsp/dpdfnet/SOURCE.md");
        println!("cargo:rerun-if-changed=src/dsp/localvqe/LICENSE-Apache");
        println!("cargo:rerun-if-changed=src/dsp/localvqe/SOURCE.md");
        println!("cargo:rerun-if-changed=dist/THIRD-PARTY-NOTICES.txt");
        &["BUNDLE_LICENSES"]
    } else {
        &[]
    };
    embed_resource::compile_for("assets/noisetrim.rc", ["noisetrim"], macros)
        .manifest_required()
        .expect("Embed NoiseTrim resources in the Windows executable");
}

fn build_localvqe() {
    let source = Path::new("src/dsp/localvqe");
    println!("cargo:rerun-if-changed={}", source.display());
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .opt_level(3)
        .flag_if_supported("-ffp-contract=off")
        .file(source.join("adaptive_filter.cpp"));
    let windows_gnu = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu");
    if windows_gnu {
        build.cpp_link_stdlib_static(true);
        let compiler = build.get_compiler();
        for lib in ["libstdc++.a", "libwinpthread.a"] {
            let output = compiler
                .to_command()
                .arg(format!("-print-file-name={lib}"))
                .output()
                .expect("Find the Windows C++ runtime archive");
            let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
            assert!(
                output.status.success() && path.is_file(),
                "Cannot locate {lib}"
            );
            println!(
                "cargo:rustc-link-search=native={}",
                path.parent().unwrap().display()
            );
        }
    }
    build.compile("noisetrim_localvqe");
    if windows_gnu {
        println!("cargo:rustc-link-lib=static=winpthread");
    }
}

fn build_native_pipewire() {
    let source = "src/audio/pipewire/stream.c";
    println!("cargo:rerun-if-changed={source}");
    let Ok(headers) = pkg_config::Config::new()
        .cargo_metadata(false)
        .env_metadata(true)
        .atleast_version("0.3.49")
        .probe("libpipewire-0.3")
    else {
        return;
    };
    cc::Build::new()
        .std("gnu11")
        .includes(headers.include_paths)
        .file(source)
        .compile("noisetrim_pipewire");
    println!("cargo:rustc-cfg=native_pipewire");
    println!("cargo:rustc-link-lib=dl");
}

fn build_native_dpdfnet(fused_assembly: bool) {
    let root = Path::new("src/dsp/dpdfnet/native");
    let src = root.join("src");
    let common = src.join("common");
    let model = src.join("models/dpdfnet2_48khz_hr");
    println!("cargo:rerun-if-changed={}", root.display());

    let mut base = cc::Build::new();
    let msvc_flags = base.get_compiler().is_like_msvc();
    base.opt_level(3)
        .define("NDEBUG", None)
        .include(root.join("include"))
        .include(&src)
        .include(src.join("private"));
    if msvc_flags {
        base.std("c11").flag("/fp:precise");
    } else {
        base.std("gnu11").flag("-ffp-contract=off").flag("-fno-lto");
    }

    let mut backend = base.clone();
    backend
        .flag(if msvc_flags { "/FI" } else { "-include" })
        .flag("namespace2.h")
        .define("DPDF_MODEL_SIZE", "2")
        .define("DPDF_X86_DISPATCH", None);
    let vnni = if fused_assembly {
        backend
            .define("DPDF_QASM64", None)
            .define("DPDF_QFUSED64", None)
            .define("DPDF_QFUSED256", None)
            .define("DPDF_QPAIR_FIXED", None)
            .define("DPDF_QPAIR_FUSED64", None);
        supports_vnni_assembly()
    } else {
        false
    };
    if vnni {
        backend.define("DPDF_HAS_AVX_VNNI", None);
    }

    let mut objects = base.file(src.join("runtime.c")).compile_intermediates();
    let mut compile = |mut build: cc::Build, files: &[PathBuf]| {
        objects.extend(build.files(files).compile_intermediates());
    };
    compile(
        backend.clone(),
        &[
            common.join("full_ops.c"),
            common.join("dpdf_dprnn.c"),
            common.join("extended_ops.c"),
            src.join("model_backend.c"),
            model.join("generated_model.c"),
        ],
    );
    let mut avx2 = backend.clone();
    if msvc_flags {
        avx2.flag("/arch:AVX2");
    } else {
        avx2.flag("-mavx2").flag("-mfma");
    }
    compile(
        avx2.clone(),
        &[common.join("avx2.c"), common.join("int8.c")],
    );
    if !msvc_flags {
        avx2.flag("-mf16c");
    }
    compile(avx2, &[common.join("fp16.c")]);
    if fused_assembly {
        let isas: &[&str] = if vnni { &["avx2", "vnni"] } else { &["avx2"] };
        for isa in isas {
            compile(
                backend.clone(),
                &[
                    common.join(format!("qdot64_fixed_{isa}.S")),
                    common.join(format!("qdot4pair_fixed_{isa}.S")),
                    model.join(format!("qaffine64_fused_{isa}.S")),
                    model.join(format!("qaffine256_fused_{isa}.S")),
                    model.join(format!("qaffine4pair64_fused_{isa}.S")),
                ],
            );
        }
    }
    if vnni {
        backend.flag("-mavx2").flag("-mfma").flag("-mavxvnni");
        compile(backend, &[common.join("int8_vnni.c")]);
    }
    cc::Build::new()
        .objects(objects)
        .compile("noisetrim_dpdfnet");
    if fused_assembly {
        println!("cargo:rustc-link-lib=m");
    }
}

fn supports_vnni_assembly() -> bool {
    let probe_path = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("vnni.c");
    fs::write(&probe_path, "#include <immintrin.h>\nint probe(__m256i x) { x = _mm256_dpbusd_avx_epi32(x, x, x); return __builtin_cpu_supports(\"avxvnni\") + _mm256_extract_epi32(x, 0); }\n").expect("Write AVX-VNNI compiler probe");
    cc::Build::new()
        .file(probe_path)
        .flag("-mavxvnni")
        .cargo_warnings(false)
        .try_compile_intermediates()
        .is_ok()
}
