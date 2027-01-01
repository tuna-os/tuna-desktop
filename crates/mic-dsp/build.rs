//! Compiles DPDFNet's C runtime (third-party/dpdfnet) with the flags of its own
//! CMakeLists.txt. It has x86-64 assembly only; elsewhere RNNoise does the work.

use std::path::{Path, PathBuf};

const VNNI_PROBE: &str = "#include <immintrin.h>
int main(void) { __m256i x = _mm256_set1_epi32(__builtin_cpu_supports(\"avxvnni\"));
x = _mm256_dpbusd_avx_epi32(x, x, x); return _mm256_extract_epi32(x, 0); }
";

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../third-party/dpdfnet");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", root.display());
    println!("cargo:rustc-check-cfg=cfg(dpdfnet)");
    let target = |key: &str| std::env::var(key).unwrap_or_default();
    if target("CARGO_CFG_TARGET_ARCH") != "x86_64" || target("CARGO_CFG_TARGET_OS") != "linux" {
        return;
    }
    println!("cargo:rustc-cfg=dpdfnet");

    let build = || {
        let mut b = cc::Build::new();
        b.opt_level(3)
            .define("NDEBUG", None)
            .include(root.join("include"))
            .include(root.join("src"))
            .include(root.join("src/private"))
            .define("DPDF_MODEL_SIZE", "2")
            .flag("-include")
            .flag(root.join("src/private/namespace2.h"))
            // A distribution's LTO would leave objects Rust's linker can't read.
            .flag("-fno-lto");
        for on in [
            "DPDF_X86_DISPATCH",
            "DPDF_QASM64",
            "DPDF_QFUSED64",
            "DPDF_QPAIR_FIXED",
            "DPDF_QFUSED256",
            "DPDF_QPAIR_FUSED64",
        ] {
            b.define(on, None);
        }
        b
    };

    let probe = PathBuf::from(target("OUT_DIR")).join("vnni.c");
    std::fs::write(&probe, VNNI_PROBE).expect("OUT_DIR is writable");
    let vnni = cc::Build::new()
        .file(&probe)
        .flags(["-mavx2", "-mfma", "-mavxvnni"])
        .cargo_warnings(false)
        .try_compile_intermediates()
        .is_ok();

    let model = "src/models/dpdfnet2_48khz_hr";
    let assembly = |isa: &str| {
        let common = ["qdot64_fixed", "qdot4pair_fixed"].map(|f| format!("src/common/{f}_{isa}.S"));
        let own = [
            "qaffine64_fused",
            "qaffine256_fused",
            "qaffine4pair64_fused",
        ]
        .map(|f| format!("{model}/{f}_{isa}.S"));
        common.into_iter().chain(own).collect::<Vec<_>>()
    };
    let common = |names: &[&str]| -> Vec<String> {
        names.iter().map(|n| format!("src/common/{n}")).collect()
    };
    // Only the files that need an instruction set get its flag: the rest must
    // run on any CPU, to find out what it has.
    let mut plain = common(&["full_ops.c", "dpdf_dprnn.c", "extended_ops.c"]);
    plain.push("src/model_backend.c".into());
    plain.push(format!("{model}/generated_model.c"));
    let mut parts: Vec<(Vec<String>, &[&str])> = vec![
        (plain, &[]),
        (common(&["avx2.c", "int8.c"]), &["-mavx2", "-mfma"]),
        (common(&["fp16.c"]), &["-mavx2", "-mfma", "-mf16c"]),
        (assembly("avx2"), &[]),
    ];
    if vnni {
        parts.push((common(&["int8_vnni.c"]), &["-mavx2", "-mfma", "-mavxvnni"]));
        parts.push((assembly("vnni"), &[]));
    }
    let mut objects = Vec::new();
    for (files, flags) in parts {
        let mut b = build();
        if files.iter().all(|f| f.ends_with(".c")) {
            b.std("gnu11")
                .flag("-ffp-contract=off")
                .flag("-fvisibility=hidden");
        }
        if vnni {
            b.define("DPDF_HAS_AVX_VNNI", None);
        }
        b.flags(flags).files(files.iter().map(|f| root.join(f)));
        objects.extend(b.compile_intermediates());
    }
    cc::Build::new().objects(objects).compile("tuna_dpdfnet");
    println!("cargo:rustc-link-lib=m");
}
