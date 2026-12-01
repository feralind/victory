//! Fingerprints the shader translator, so that cached translations
//! (`src/shader_cache.rs`) last until the translator itself changes and not
//! only until the next build of anything.

use std::path::{Path, PathBuf};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn main() {
    let here = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let crates = here.join("..");
    let root = crates.join("..");
    // The translator, what it is built from, and the form entries are kept in.
    let shader_cache = here.join("src/shader_cache.rs");
    let mut all = vec![
        crates.join("victory-shader/Cargo.toml"),
        shader_cache.clone(),
        root.join("Cargo.lock"),
        root.join("rust-toolchain.toml"),
    ];
    let source = crates.join("victory-shader/src");
    println!("cargo:rerun-if-changed={}", source.display());
    files(&source, &mut all);
    all.sort();
    let mut hash = blake3::Hasher::new();
    for path in &all {
        println!("cargo:rerun-if-changed={}", path.display());
        // Names and line endings as they are in every checkout.
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let bytes: Vec<u8> = std::fs::read(path).unwrap_or_default().into_iter().filter(|&b| b != 13).collect();
        // Including the read-only observer would mark every existing
        // translation stale even when the translator and encoding were
        // unchanged. The declaration is appended to the hashed source.
        let bytes = if path == &shader_cache {
            bytes.strip_suffix(b"\npub mod probe;\n").unwrap_or(&bytes)
        } else {
            &bytes
        };
        hash.update(name.as_bytes());
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    println!("cargo:rerun-if-changed=build.rs");
    let source = hash.finalize().to_hex();
    println!("cargo:rustc-env=VICTORY_TRANSLATOR={source}");
    // This port's only translator change is opt-in. Keep the previous
    // source-keyed entries for this exact build while it is disabled.
    // Any future translator change gets its own source key as usual.
    let without_knee = match source.as_str() {
        "407065defbc027a65c1d01af47a93a6d4a52d75c0c0a93cd0985b1e037cb7cc3" =>
            "1227693d2a9d66bba87cb81281b9137b767e499b297a1f95a2c3eb03a055dfb4",
        others => others,
    };
    println!("cargo:rustc-env=VICTORY_TRANSLATOR_WITHOUT_PARTICLE_KNEE={without_knee}");
}
