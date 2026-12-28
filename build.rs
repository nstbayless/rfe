use std::path::{Path, PathBuf};

/// Lists every file below `folder` in `out`.
fn files(folder: &Path, out: &mut Vec<PathBuf>) {
    println!("cargo:rerun-if-changed={}", folder.display());
    for entry in std::fs::read_dir(folder).expect("the folder in assets is there").flatten() {
        if entry.path().is_dir() { files(&entry.path(), out) } else { out.push(entry.path()) }
    }
}

/// Puts the shaders into the program: `BUILT_IN`, by their paths in assets/shaders.
fn shaders() {
    let folder = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets/shaders");
    let mut found = Vec::new();
    files(&folder, &mut found);
    found.sort();
    let mut code = String::from("static BUILT_IN: &[(&str, &[u8])] = &[\n");
    for file in found.iter().filter(|f| f.extension().is_some_and(|e| ["glsl", "glslp", "png"].iter().any(|k| e == *k))) {
        code += &format!("({:?}, include_bytes!({file:?})),\n", file.strip_prefix(&folder).unwrap());
    }
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("shaders.rs"), code + "];\n").unwrap();
}

/// The same for the pictures of src/artwork.rs, by their names: `MEDIA`, `TEXTURES` and `FONTS`
fn artwork() {
    let folder = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets/home");
    let mut code = String::new();
    for (name, kind) in [("media", "png"), ("textures", "png"), ("fonts", "ttf")] {
        let mut found = Vec::new();
        files(&folder.join(name), &mut found);
        found.sort();
        code += &format!("pub static {}: &[(&str, &[u8])] = &[\n", name.to_uppercase());
        for file in found.iter().filter(|f| f.extension().is_some_and(|e| e == kind)) {
            code += &format!("({:?}, include_bytes!({file:?})),\n", file.file_stem().unwrap());
        }
        code += "];\n";
    }
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("home_assets.rs"), code).unwrap();
}

/// And the translation files, for src/text.rs: `FILES`, by their languages
fn texts() {
    let folder = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets/locale");
    let mut found = Vec::new();
    files(&folder, &mut found);
    found.sort();
    let mut code = String::from("static FILES: &[(&str, &str)] = &[\n");
    for file in found.iter().filter(|f| f.extension().is_some_and(|e| e == "po")) {
        code += &format!("({:?}, include_str!({file:?})),\n", file.file_stem().unwrap());
    }
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("locale.rs"), code + "];\n").unwrap();
}

/// RetroAchievements' client library, and what it is told about the memory of libretro cores
fn achievements() {
    let folder = Path::new("vendor/rcheevos");
    println!("cargo:rerun-if-changed=src/achievements.c");
    let mut sources = Vec::new();
    files(folder, &mut sources);
    sources.retain(|f| f.extension().is_some_and(|e| e == "c"));
    sources.sort();
    let mut build = cc::Build::new();
    build.files(sources).file("src/achievements.c").warnings(false).opt_level(2);
    for part in ["include", "src", "libretro"] {
        build.include(folder.join(part));
    }
    build.compile("rcheevos");
}

fn main() {
    shaders();
    artwork();
    texts();
    println!("cargo:rerun-if-changed=src/log.c");
    println!("cargo:rerun-if-changed=src/qt.cpp");
    cc::Build::new().file("src/log.c").compile("rfe_log");
    achievements();
    // On Android the interface is src/android.rs, with SDL's window.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        // SDL has some C++ there, whose library is linked in: the app ships no libc++_shared.so.
        println!("cargo:rustc-link-lib=c++_static");
        println!("cargo:rustc-link-lib=c++abi");
        return;
    }

    // No class in qt.cpp uses Q_OBJECT, so there is nothing for moc to do.
    let qt = pkg_config::Config::new().atleast_version("6.2").cargo_metadata(false).probe("Qt6Widgets")
        .expect("Qt 6 Widgets is needed (Debian and Ubuntu: qt6-base-dev)");
    let mut build = cc::Build::new();
    build.cpp(true).std("c++17").file("src/qt.cpp").pic(true).flag_if_supported("-Wno-unused-parameter");
    // As system headers, whose warnings are not ours
    qt.include_paths.iter().for_each(|p| { build.flag("-isystem").flag(p); });
    build.compile("rfe_qt");
    // After the code that uses it
    for path in &qt.link_paths {
        println!("cargo:rustc-link-search=native={}", path.display());
    }
    for lib in &qt.libs {
        println!("cargo:rustc-link-lib={lib}");
    }
}
