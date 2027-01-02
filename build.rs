//! pandoc-colink: absorb static archive build product into the snapper binary.
//! See native/snapper-pandoc/build-static.sh (ghc -staticlib).
//!
//! Link flags are target-OS specific (Linux / Darwin / Windows). Default cargo
//! builds without this feature never touch GHC.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=native/snapper-pandoc");
    println!("cargo:rerun-if-changed=native/snapper-pandoc/build-static.sh");
    println!("cargo:rerun-if-env-changed=SNAPPER_PANDOC_LIB_DIR");
    println!("cargo:rerun-if-env-changed=SNAPPER_PANDOC_STATIC_LIB");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_PANDOC_COLINK");

    if env::var("CARGO_FEATURE_PANDOC_COLINK").is_err() {
        return;
    }

    let archive = find_static_archive().unwrap_or_else(|| {
        panic!(
            "pandoc-colink: missing libsnapper_pandoc.a (static build product).\n\
             From native/snapper-pandoc run: ./build-static.sh\n\
             Or set SNAPPER_PANDOC_STATIC_LIB / SNAPPER_PANDOC_LIB_DIR.\n\
             Colink is a build/absorb path — not shared lib + rpath.\n\
             See native/snapper-pandoc/README.md for Linux / macOS / Windows notes."
        );
    });
    let archive = archive.canonicalize().unwrap_or(archive);
    // MinGW ld rejects the Windows extended-length prefix (`\\?\D:\...`) with
    // "member … in archive is not an object" (GHA run 28965683301). Strip it.
    // (Avoid raw-string edge cases ending in `\`; use normal escapes.)
    let archive = {
        let s = archive.to_string_lossy();
        let stripped = s
            .strip_prefix("\\\\?\\UNC\\")
            .or_else(|| s.strip_prefix("\\\\?\\"))
            .or_else(|| s.strip_prefix("//?/UNC/"))
            .or_else(|| s.strip_prefix("//?/"))
            .unwrap_or(s.as_ref());
        PathBuf::from(stripped)
    };
    let target = env::var("TARGET").unwrap_or_else(|_| env::var("HOST").unwrap_or_default());

    if target.contains("apple-darwin") || target.contains("apple-ios") {
        emit_darwin(&archive);
    } else if target.contains("windows") {
        // PE static absorb of a GHC archive into rustc is unsupported in CI
        // (multi-CRT / undefined POSIX shims). Preferred Windows path: cabal
        // foreign-library DLL + default `pandoc` feature (LoadLibrary). This
        // branch remains for optional local experiments only.
        println!(
            "cargo:warning=pandoc-colink on Windows is unsupported in CI; \
             prefer cabal foreign-library snapper_pandoc.dll + features cli,pandoc \
             (see native/snapper-pandoc/README.md)"
        );
        emit_windows(&archive);
    } else {
        // Linux and other Unix-likes (proven baseline).
        emit_linux(&archive, &target);
    }

    println!("cargo:rustc-cfg=pandoc_colink");
    println!(
        "cargo:warning=pandoc-colink: static absorb {} for target {target}",
        archive.display()
    );
}

/// Link flags for executables, integration tests, examples, and benches.
///
/// A shared library (`cdylib`) does not get these when `-no-pie` or non-PIC
/// archive flags cannot be gated on `!shared`.
fn link_arg(arg: &str) {
    for kind in ["bins", "tests", "examples", "benches"] {
        println!("cargo:rustc-link-arg-{kind}={arg}");
    }
}

/// Link flags for every supported Cargo artifact of this crate, including the
/// `cdylib` and the library unit-test harness (`lib --test`).
fn link_all(arg: &str) {
    println!("cargo:rustc-link-arg={arg}");
}

const LINUX_LIBS: &[&str] = &[
    "m", "z", "gmp", "ffi", "bz2", "lzma", "zstd", "elf", "dw", "numa", "pthread", "dl", "rt", "c",
];

fn linux_linker(target: &str) -> String {
    let target_upper = target.replace(['-', '.'], "_").to_ascii_uppercase();
    let target_under = target.replace(['-', '.'], "_");
    let vars = [
        format!("CARGO_TARGET_{target_upper}_LINKER"),
        format!("CC_{target}"),
        format!("CC_{target_under}"),
        "CC".to_string(),
    ];
    for var in &vars {
        println!("cargo:rerun-if-env-changed={var}");
    }
    for var in &vars {
        if let Ok(val) = env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    "cc".to_string()
}

fn linker_supports_gcc_specs(linker: &str) -> bool {
    let Ok(output) = Command::new(linker).arg("-dumpspecs").output() else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let specs = String::from_utf8_lossy(&output.stdout);
    specs.contains("*self_spec:") && specs.contains("*endfile:")
}

/// Write a GCC specs file that switches non-shared links (including the
/// library `--test` harness, binaries, integration tests, examples, and
/// benches) to `-no-pie` + `ld.bfd` and appends the static GHC archive group
/// right before `crtend.o`, while leaving `-shared` (`cdylib`) links untouched.
fn write_linux_gcc_specs(archive: &Path) -> Option<PathBuf> {
    let archive_str = archive.to_str()?;
    if archive_str
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '}' | '\0'))
    {
        return None;
    }
    let escaped_archive = archive_str.replace('%', "%%");
    let mut endfile_args = vec![
        "--gc-sections".to_string(),
        "--no-as-needed".to_string(),
        "--start-group".to_string(),
        escaped_archive,
    ];
    for lib in LINUX_LIBS {
        endfile_args.push(format!("-l{lib}"));
    }
    endfile_args.push("--end-group".to_string());

    let contents = format!(
        "%rename endfile pandoc_colink_orig_endfile\n\n\
         *self_spec:\n\
         + %{{!shared:%{{!r:%<pie -no-pie %<fuse-ld=* -fuse-ld=bfd -L/usr/lib -L/usr/lib64}}}}\n\n\
         *endfile:\n\
         %{{!shared:%{{!r:{args}}}}} %(pandoc_colink_orig_endfile)\n\n",
        args = endfile_args.join(" ")
    );

    let out_dir = PathBuf::from(env::var_os("OUT_DIR")?);
    let specs_path = out_dir.join("pandoc-colink.specs");
    std::fs::write(&specs_path, contents).ok()?;
    Some(specs_path)
}

fn emit_linux(archive: &Path, target: &str) {
    // Never put -no-pie in global RUSTFLAGS: that breaks proc-macro .so links.
    // Cargo forwards only `rustc-link-arg` (not `-bins`/`-tests`) to the
    // library unit-test harness (`lib --test`), and also forwards it to the
    // `cdylib` target. A GCC specs file gates `-no-pie`, `-fuse-ld=bfd`, and
    // the non-PIC GHC archive on `!shared`, so executables and every test
    // harness absorb the archive while `libsnapper_fmt.so` links untouched.
    let linker = linux_linker(target);
    if linker_supports_gcc_specs(&linker)
        && let Some(specs_path) = write_linux_gcc_specs(archive)
    {
        link_all(&format!("-specs={}", specs_path.display()));
        return;
    }

    // Fallback when the configured linker does not support GCC `-specs`:
    // keep executable targets linking without breaking `cdylib`.
    println!(
        "cargo:warning=pandoc-colink: linker `{linker}` does not support GCC -specs; \
         falling back to bins/tests/examples/benches link flags (lib --test may not link)"
    );
    link_arg("-no-pie");
    link_arg("-fuse-ld=bfd");
    link_arg("-Wl,--gc-sections");
    link_arg("-Wl,--no-as-needed");
    link_arg("-Wl,--start-group");
    link_arg(&archive.display().to_string());
    for lib in LINUX_LIBS {
        link_arg(&format!("-l{lib}"));
    }
    link_arg("-Wl,--end-group");
    link_arg("-L/usr/lib");
    link_arg("-L/usr/lib64");
}

fn emit_darwin(archive: &Path) {
    // ld64: dead_strip matches gc-sections; Darwin objects are PIC, so
    // `rustc-link-arg` works across binaries, tests, lib --test, and cdylib.
    link_all("-Wl,-dead_strip");
    // Force-load so C exports from the staticlib are not dropped early.
    link_all(&format!("-Wl,-force_load,{}", archive.display()));
    for lib in ["m", "z", "iconv", "System", "pthread", "dl", "c"] {
        link_all(&format!("-l{lib}"));
    }
    // GHC RTS / splitmix on Darwin needs Security.framework (SecRandomCopyBytes).
    // Also pull common frameworks that HS staticlibs reference on recent GHC.
    for fw in ["Security", "CoreFoundation", "SystemConfiguration"] {
        link_all("-framework");
        link_all(fw);
    }
    // Homebrew / ghcup often put deps here.
    for dir in [
        "/opt/homebrew/lib",
        "/usr/local/lib",
        "/opt/local/lib",
        "/opt/homebrew/opt/gmp/lib",
        "/opt/homebrew/opt/libffi/lib",
    ] {
        if Path::new(dir).is_dir() {
            link_all(&format!("-L{dir}"));
        }
    }
    // Common C deps pulled by GHC/pandoc staticlibs on macOS when present.
    for lib in ["gmp", "ffi"] {
        link_all(&format!("-l{lib}"));
    }
}

/// Git-Bash `/c/foo` → `C:/foo` so rustc/`is_dir` and MinGW ld see real Windows paths.
fn win_mingw_path(p: &str) -> PathBuf {
    let p = p.trim();
    if p.len() >= 3 {
        let bytes = p.as_bytes();
        if bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b'/' {
            let drive = (bytes[1] as char).to_ascii_uppercase();
            return PathBuf::from(format!("{drive}:/{}", &p[3..]));
        }
    }
    PathBuf::from(p)
}

/// Split SNAPPER_MINGW_LIB. Only `;` / newlines — never `:` (that chops `C:/…` drive letters).
fn split_mingw_lib_dirs(extra: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for part in extra.split([';', '\n', '\r']) {
        let part = part.trim();
        if !part.is_empty() {
            out.push(win_mingw_path(part));
        }
    }
    out
}

fn find_named_lib(dirs: &[PathBuf], names: &[&str]) -> Option<PathBuf> {
    for d in dirs {
        for name in names {
            let p = d.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn emit_windows(archive: &Path) {
    // Prefer linking the archive path directly. MinGW-built .a may require
    // x86_64-pc-windows-gnu; MSVC often cannot consume mingw .a — build fails loudly.
    let s = archive.display().to_string().replace('\\', "/");
    let is_gnu = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu");
    let is_msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");

    // Search paths for libgmp / libffi (often in GHC bindist mingw/lib, not plain MinGW).
    println!("cargo:rerun-if-env-changed=SNAPPER_MINGW_BIN");
    println!("cargo:rerun-if-env-changed=SNAPPER_GHC_REAL");
    println!("cargo:rerun-if-env-changed=SNAPPER_MINGW_LIB");
    println!("cargo:rerun-if-env-changed=SNAPPER_MINGW_GMP");
    println!("cargo:rerun-if-env-changed=SNAPPER_MINGW_FFI");
    let mut lib_dirs: Vec<PathBuf> = Vec::new();
    if let Ok(extra) = env::var("SNAPPER_MINGW_LIB") {
        // GHA run 28984590129: split on ':' turned C:/msys64/... into "C" + "/msys64/..."
        // so -lgmp was never found despite libgmp.a on disk.
        lib_dirs.extend(split_mingw_lib_dirs(&extra));
    }
    if let Ok(bin) = env::var("SNAPPER_MINGW_BIN") {
        let bin = win_mingw_path(&bin);
        lib_dirs.push(bin.join("..").join("lib"));
        lib_dirs.push(bin.join("..").join("x86_64-w64-mingw32").join("lib"));
    }
    if let Ok(ghc) = env::var("SNAPPER_GHC_REAL") {
        // …/ghc/9.8.4/bin/ghc.exe → …/ghc/9.8.4/mingw/lib
        let ghc = win_mingw_path(&ghc);
        if let Some(root) = ghc.parent().and_then(|p| p.parent()) {
            lib_dirs.push(root.join("mingw").join("lib"));
            lib_dirs.push(root.join("mingw").join("x86_64-w64-mingw32").join("lib"));
            lib_dirs.push(root.join("lib"));
        }
    }
    for d in [
        r"C:\msys64\mingw64\lib",
        r"C:\mingw64\lib",
        r"C:\ProgramData\mingw64\mingw64\lib",
        r"C:\tools\msys64\mingw64\lib",
        "/c/msys64/mingw64/lib",
        "/c/mingw64/lib",
        "/mingw64/lib",
    ] {
        lib_dirs.push(win_mingw_path(d));
    }

    // Prefer absolute paths to libgmp.a / libffi.a (avoids -L search bugs).
    let gmp_abs = env::var("SNAPPER_MINGW_GMP")
        .ok()
        .map(|p| win_mingw_path(&p))
        .filter(|p| p.is_file())
        .or_else(|| find_named_lib(&lib_dirs, &["libgmp.a", "gmp.lib"]));
    let ffi_abs = env::var("SNAPPER_MINGW_FFI")
        .ok()
        .map(|p| win_mingw_path(&p))
        .filter(|p| p.is_file())
        .or_else(|| find_named_lib(&lib_dirs, &["libffi.a", "ffi.lib"]));

    for d in &lib_dirs {
        if d.is_dir() {
            // Forward slashes: backslashes in -L… confuse GNU ld when passed via rustc.
            let p = d.display().to_string().replace('\\', "/");
            link_arg(&format!("-L{p}"));
        }
    }
    if let Some(ref g) = gmp_abs {
        println!(
            "cargo:warning=pandoc-colink: gmp archive {}",
            g.display().to_string().replace('\\', "/")
        );
    }
    if let Some(ref f) = ffi_abs {
        println!(
            "cargo:warning=pandoc-colink: ffi archive {}",
            f.display().to_string().replace('\\', "/")
        );
    }

    if s.ends_with(".lib") {
        link_arg(&s);
    } else if is_gnu {
        // Single coherent MinGW final-link model for snapper.exe:
        // start-group over the COFF archive + gmp/ffi + Win32/CRT that GHC RTS needs.
        // Product is the bin only (see colink-os: lib.crate-type=["rlib"]).
        link_arg("-Wl,--allow-multiple-definition");
        link_arg("-Wl,--start-group");
        link_arg(&s);
        if let Some(g) = gmp_abs {
            link_arg(&g.display().to_string().replace('\\', "/"));
        } else {
            link_arg("-lgmp");
        }
        if let Some(f) = ffi_abs {
            link_arg(&f.display().to_string().replace('\\', "/"));
        } else {
            link_arg("-lffi");
        }
        // Win32 only — do NOT pass -lmsvcrt/-lmingwex/-lgcc here: rustc's
        // windows-gnu driver already supplies CRT. Hand-rolling CRT broke
        // crt2.o (__set_app_type) while still missing strdup (GHA 18a6971).
        for lib in [
            "z", "ws2_32", "user32", "shell32", "gdi32", "advapi32", "kernel32", "ole32",
            "oleaut32", "rpcrt4", "uuid", "winmm", "dbghelp", "ntdll", "pthread",
        ] {
            link_arg(&format!("-l{lib}"));
        }
        link_arg("-Wl,--end-group");
        // After rustc CRT: pull mingwex POSIX shims (strdup/getpid) if needed.
        link_arg("-lmingwex");
        link_arg("-lmsvcrt");
    } else {
        link_arg(&s);
        link_arg("-Wl,--allow-multiple-definition");
    }
    if is_msvc {
        println!(
            "cargo:warning=pandoc-colink on windows-msvc: ensure the static archive \
             was built for MSVC or use windows-gnu; mingw .a often fails to link"
        );
    }
}

fn find_static_archive() -> Option<PathBuf> {
    if let Ok(p) = env::var("SNAPPER_PANDOC_STATIC_LIB") {
        let path = PathBuf::from(p);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Ok(d) = env::var("SNAPPER_PANDOC_LIB_DIR") {
        let dir = PathBuf::from(&d);
        for name in [
            "libsnapper_pandoc.a",
            "snapper_pandoc.lib",
            "libsnapper_pandoc.lib",
        ] {
            let a = dir.join(name);
            if a.is_file() {
                return Some(a);
            }
        }
    }
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    for c in [
        manifest.join("native/snapper-pandoc/lib/libsnapper_pandoc.a"),
        manifest.join("native/snapper-pandoc/lib/snapper_pandoc.lib"),
        manifest.join("native/snapper-pandoc/static-build/libsnapper_pandoc.a"),
    ] {
        if c.is_file() {
            return Some(c);
        }
    }
    let dist = manifest.join("native/snapper-pandoc/dist-newstyle");
    if dist.is_dir()
        && let Some(found) = find_file(&dist, "libsnapper_pandoc.a")
    {
        return Some(found);
    }
    None
}

fn find_file(root: &Path, name: &str) -> Option<PathBuf> {
    fn walk(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
        if depth > 10 {
            return None;
        }
        for ent in std::fs::read_dir(dir).ok()?.flatten() {
            let p = ent.path();
            if p.is_file() && p.file_name().and_then(|s| s.to_str()) == Some(name) {
                return Some(p);
            }
            if p.is_dir()
                && let Some(f) = walk(&p, name, depth + 1)
            {
                return Some(f);
            }
        }
        None
    }
    walk(root, name, 0)
}
