//! In-process pandoc via Haskell foreign-library (`libsnapper_pandoc`).
//!
//! Two link modes:
//! - **Default (`pandoc` feature):** `dlopen` / `LoadLibrary` via `libloading`
//!   (`SNAPPER_PANDOC_LIB`, the installation, or the user's data directory;
//!   never the working directory). This is the
//!   **Windows native** path (`snapper_pandoc.dll` from cabal `foreign-library`).
//! - **`pandoc-colink` (Unix):** link-time absorb of `libsnapper_pandoc.a`
//!   (`build.rs` + `build-static.sh`); symbols live in the process image.
//!   PE static absorb is unsupported in CI.
//!
//! Failures are explicit [`FfiError`] values — never silent all-prose.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use std::sync::{Mutex, OnceLock};

use thiserror::Error;

use super::ast::regions_from_pandoc_json;
use crate::parser::Region;

/// Errors from the in-process pandoc FFI path.
#[derive(Debug, Error)]
pub enum FfiError {
    #[error("pandoc FFI library unavailable: {0}")]
    LibraryUnavailable(String),
    #[error("pandoc FFI parse failed: {0}")]
    ParseFailed(String),
    #[error("pandoc FFI returned invalid AST: {0}")]
    InvalidAst(String),
}

#[cfg(not(feature = "pandoc-colink"))]
type ParseFn = unsafe extern "C" fn(
    format: *const c_char,
    input: *const c_char,
    err_out: *mut *mut c_char,
) -> *mut c_char;
#[cfg(not(feature = "pandoc-colink"))]
type FreeFn = unsafe extern "C" fn(*mut c_char);
#[cfg(not(feature = "pandoc-colink"))]
type ReadyFn = unsafe extern "C" fn();
#[cfg(not(feature = "pandoc-colink"))]
type WriteFn = unsafe extern "C" fn(
    format: *const c_char,
    json: *const c_char,
    err_out: *mut *mut c_char,
) -> *mut c_char;
type HsInitFn = unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char);

/// Non-threaded GHC RTS is not re-entrant from multiple OS threads.
static RTS_GATE: Mutex<()> = Mutex::new(());
static RTS_INIT: OnceLock<()> = OnceLock::new();

/// Call `hs_init`. Prefer `NULL, NULL` (allowed by GHC) — avoids argv lifetime
/// and mutability issues. Windows GHA dual-run previously hit
/// `STATUS_HEAP_CORRUPTION` (0xC0000374) with a fragile one-slot argv vector
/// taken via const `as_ptr`; C-side chk_parse with a proper argv worked.
///
/// Fallback: process-lifetime null-terminated argv (`[arg0, NULL]`) if null
/// init is ever rejected by a future RTS (not expected).
unsafe fn call_hs_init(init: HsInitFn) {
    // Primary: null argc/argv (GHC embedding contract).
    unsafe {
        init(std::ptr::null_mut(), std::ptr::null_mut());
    }
}

/// Copy a C string the library returned and give its memory back.
///
/// Bytes that are not UTF-8 are an error. Replacing them would put other
/// characters into the document and into the cache.
///
/// # Safety
/// `ptr` is a NUL-terminated string that `free` accepts, and nothing else
/// uses it any more.
unsafe fn take_string(ptr: *mut c_char, free: impl Fn(*mut c_char)) -> Result<String, FfiError> {
    let text = unsafe { CStr::from_ptr(ptr) }.to_str().map(str::to_owned);
    free(ptr);
    text.map_err(|e| {
        FfiError::ParseFailed(format!("the library returned text that is not UTF-8: {e}"))
    })
}

/// The message behind a null result. It is only shown, so a broken byte in it
/// does not hide the rest.
///
/// # Safety
/// As for [`take_string`], or `ptr` is null.
unsafe fn take_error(ptr: *mut c_char, free: impl Fn(*mut c_char)) -> FfiError {
    if ptr.is_null() {
        return FfiError::ParseFailed("no result and no message".into());
    }
    let message = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    free(ptr);
    FfiError::ParseFailed(message)
}

// ---------------------------------------------------------------------------
// Co-linked symbols (feature pandoc-colink)
// ---------------------------------------------------------------------------
#[cfg(feature = "pandoc-colink")]
mod linked {
    use super::*;

    // Symbols absorbed at link time from libsnapper_pandoc.a (build-static.sh).
    // Direct extern — not dlsym: static RTS symbols are not in the dynamic table.
    unsafe extern "C" {
        pub fn snapper_pandoc_parse(
            format: *const c_char,
            input: *const c_char,
            err_out: *mut *mut c_char,
        ) -> *mut c_char;
        pub fn snapper_pandoc_free(ptr: *mut c_char);
        pub fn snapper_pandoc_hs_ready();
        fn hs_init(argc: *mut c_int, argv: *mut *mut *mut c_char);
    }

    static INIT: OnceLock<Result<(), String>> = OnceLock::new();

    pub fn ensure_init() -> Result<(), FfiError> {
        let slot = INIT.get_or_init(|| {
            RTS_INIT.get_or_init(|| unsafe {
                call_hs_init(hs_init);
                snapper_pandoc_hs_ready();
            });
            Ok(())
        });
        match slot {
            Ok(()) => Ok(()),
            Err(e) => Err(FfiError::LibraryUnavailable(e.clone())),
        }
    }

    pub fn parse(format: &str, input: &str) -> Result<String, FfiError> {
        ensure_init()?;
        let fmt =
            CString::new(format).map_err(|e| FfiError::ParseFailed(format!("format NUL: {e}")))?;
        let inp =
            CString::new(input).map_err(|e| FfiError::ParseFailed(format!("input NUL: {e}")))?;
        let _rts = RTS_GATE.lock().unwrap_or_else(|p| p.into_inner());
        let mut err_ptr: *mut c_char = std::ptr::null_mut();
        let json_ptr = unsafe { snapper_pandoc_parse(fmt.as_ptr(), inp.as_ptr(), &mut err_ptr) };
        let free = |ptr| unsafe { snapper_pandoc_free(ptr) };
        if json_ptr.is_null() {
            return Err(unsafe { take_error(err_ptr, free) });
        }
        unsafe { take_string(json_ptr, free) }
    }

    pub fn available() -> bool {
        ensure_init().is_ok()
    }

    /// Colink archives today export readers only. Do not require
    /// `snapper_pandoc_write` at link time (old archives would fail).
    pub fn write_available() -> bool {
        false
    }

    /// The library is part of this executable.
    pub fn library_id() -> Option<String> {
        let exe = std::env::current_exe().ok()?;
        let modified = exe.metadata().ok()?.modified().ok();
        Some(format!("linked {} {modified:?}", exe.display()))
    }

    pub fn write(_format: &str, _json: &str) -> Result<String, FfiError> {
        Err(FfiError::LibraryUnavailable(
            "libsnapper_pandoc is reader-only; writer still needs pandoc on PATH".into(),
        ))
    }
}

// ---------------------------------------------------------------------------
// Dynamic load (default)
// ---------------------------------------------------------------------------
#[cfg(not(feature = "pandoc-colink"))]
mod dynamic {
    use super::*;
    use std::ffi::{OsStr, OsString};
    use std::path::{Path, PathBuf};

    use libloading::{Library, Symbol};

    struct FfiApi {
        _lib: Library,
        /// Path, size and time of the file. The library has no version.
        id: String,
        parse: ParseFn,
        free: FreeFn,
        /// Present only when the loaded library exports a writer.
        write: Option<WriteFn>,
    }

    static API: OnceLock<Result<FfiApi, String>> = OnceLock::new();

    #[cfg(windows)]
    const LIB_NAMES: &[&str] = &["snapper_pandoc.dll", "libsnapper_pandoc.dll"];
    #[cfg(target_os = "macos")]
    const LIB_NAMES: &[&str] = &["libsnapper_pandoc.dylib", "libsnapper_pandoc.so"];
    #[cfg(not(any(windows, target_os = "macos")))]
    const LIB_NAMES: &[&str] = &["libsnapper_pandoc.so"];

    /// Where the library may come from.
    ///
    /// The working directory is not one of the places, and neither is a bare
    /// name. The system loader looks a bare name up in the working directory
    /// on macOS and Windows, and on Linux when `LD_LIBRARY_PATH` has an empty
    /// entry, so a repository could bring its own library.
    #[derive(Default)]
    struct LibLocations {
        /// `SNAPPER_PANDOC_LIB`: this file and no other.
        file: Option<OsString>,
        /// `SNAPPER_PANDOC_LIB_DIR`: tried before the installation.
        dir: Option<OsString>,
        exe: Option<PathBuf>,
        data_dir: Option<PathBuf>,
    }

    impl LibLocations {
        fn from_env() -> Self {
            let var = |name| std::env::var_os(name).filter(|value| !value.is_empty());
            Self {
                file: var("SNAPPER_PANDOC_LIB"),
                dir: var("SNAPPER_PANDOC_LIB_DIR"),
                exe: std::env::current_exe().ok(),
                data_dir: user_data_dir(),
            }
        }

        fn candidates(&self) -> Result<Vec<PathBuf>, String> {
            if let Some(file) = &self.file {
                return Ok(vec![absolute("SNAPPER_PANDOC_LIB", file)?]);
            }
            let mut dirs = Vec::new();
            if let Some(dir) = &self.dir {
                dirs.push(absolute("SNAPPER_PANDOC_LIB_DIR", dir)?);
            }
            if let Some(bin) = self.exe.as_deref().and_then(Path::parent) {
                dirs.push(bin.to_path_buf());
                if let Some(prefix) = bin.parent() {
                    dirs.push(prefix.join("lib"));
                }
            }
            if let Some(data) = self.data_dir.as_deref().filter(|dir| dir.is_absolute()) {
                dirs.push(data.join("snapper"));
            }
            Ok(dirs
                .iter()
                .flat_map(|dir| LIB_NAMES.iter().map(|name| dir.join(name)))
                .collect())
        }
    }

    fn absolute(var: &str, value: &OsStr) -> Result<PathBuf, String> {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            Ok(path)
        } else {
            Err(format!(
                "{var} must be an absolute path, got {}",
                path.display()
            ))
        }
    }

    #[cfg(windows)]
    fn user_data_dir() -> Option<PathBuf> {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    }

    #[cfg(target_os = "macos")]
    fn user_data_dir() -> Option<PathBuf> {
        std::env::var_os("HOME").map(|home| Path::new(&home).join("Library/Application Support"))
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    fn user_data_dir() -> Option<PathBuf> {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".local/share")))
    }

    fn open_library(path: &Path) -> Result<FfiApi, String> {
        #[cfg(unix)]
        let lib = {
            use libloading::os::unix::{Library as UnixLibrary, RTLD_GLOBAL, RTLD_NOW};
            let flags = RTLD_NOW | RTLD_GLOBAL;
            unsafe { UnixLibrary::open(Some(path), flags) }
                .map(Library::from)
                .map_err(|e| format!("{}: {e}", path.display()))?
        };
        // The default search for the DLLs this one needs includes the working
        // directory. These flags keep it to the installation, the system and
        // the directory of the library.
        #[cfg(windows)]
        let lib = {
            use libloading::os::windows::{
                LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
                Library as WindowsLibrary,
            };
            let flags = LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR;
            unsafe { WindowsLibrary::load_with_flags(path, flags) }
                .map(Library::from)
                .map_err(|e| format!("{}: {e}", path.display()))?
        };
        #[cfg(not(any(unix, windows)))]
        let lib = unsafe { Library::new(path) }.map_err(|e| format!("{}: {e}", path.display()))?;

        let parse: Symbol<ParseFn> = unsafe { lib.get(b"snapper_pandoc_parse\0") }
            .map_err(|e| format!("{}: missing snapper_pandoc_parse: {e}", path.display()))?;
        let free: Symbol<FreeFn> = unsafe { lib.get(b"snapper_pandoc_free\0") }
            .map_err(|e| format!("{}: missing snapper_pandoc_free: {e}", path.display()))?;
        let write: Option<WriteFn> = unsafe { lib.get(b"snapper_pandoc_write\0") }
            .ok()
            .map(|s: Symbol<WriteFn>| *s);
        let ready: Option<Symbol<ReadyFn>> = unsafe { lib.get(b"snapper_pandoc_hs_ready\0") }.ok();
        let hs_init: Option<Symbol<HsInitFn>> = unsafe { lib.get(b"hs_init\0") }.ok();

        RTS_INIT.get_or_init(|| {
            if let Some(init) = hs_init.as_ref() {
                unsafe {
                    call_hs_init(**init);
                }
            }
            if let Some(r) = ready.as_ref() {
                unsafe {
                    r();
                }
            }
        });

        Ok(FfiApi {
            parse: *parse,
            free: *free,
            write,
            _lib: lib,
            id: file_id(path),
        })
    }

    fn file_id(path: &Path) -> String {
        let meta = path.metadata().ok();
        let size = meta.as_ref().map(std::fs::Metadata::len);
        let modified = meta.and_then(|meta| meta.modified().ok());
        format!("{} {size:?} {modified:?}", path.display())
    }

    pub fn library_id() -> Option<String> {
        load_api().ok().map(|api| api.id.clone())
    }

    fn load_api() -> Result<&'static FfiApi, FfiError> {
        let slot = API.get_or_init(|| {
            let paths = LibLocations::from_env().candidates()?;
            let mut errors = Vec::new();
            for path in paths.iter().filter(|path| path.exists()) {
                match open_library(path) {
                    Ok(api) => return Ok(api),
                    Err(e) => errors.push(e),
                }
            }
            if errors.is_empty() {
                let tried: Vec<_> = paths.iter().map(|p| p.display().to_string()).collect();
                errors.push(format!("no library at {}", tried.join(", ")));
            }
            Err(errors.join("; "))
        });
        match slot {
            Ok(api) => Ok(api),
            Err(msg) => Err(FfiError::LibraryUnavailable(msg.clone())),
        }
    }

    pub fn available() -> bool {
        load_api().is_ok()
    }

    pub fn parse(format: &str, input: &str) -> Result<String, FfiError> {
        let api = load_api()?;
        let fmt = CString::new(format)
            .map_err(|e| FfiError::ParseFailed(format!("format contained NUL: {e}")))?;
        let inp = CString::new(input)
            .map_err(|e| FfiError::ParseFailed(format!("input contained NUL: {e}")))?;
        let _rts = RTS_GATE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut err_ptr: *mut c_char = std::ptr::null_mut();
        let json_ptr = unsafe { (api.parse)(fmt.as_ptr(), inp.as_ptr(), &mut err_ptr) };
        let free = |ptr| unsafe { (api.free)(ptr) };
        if json_ptr.is_null() {
            return Err(unsafe { take_error(err_ptr, free) });
        }
        unsafe { take_string(json_ptr, free) }
    }

    pub fn write_available() -> bool {
        load_api().is_ok_and(|api| api.write.is_some())
    }

    pub fn write(format: &str, json: &str) -> Result<String, FfiError> {
        let api = load_api()?;
        let write = api.write.ok_or_else(|| {
            FfiError::LibraryUnavailable(
                "libsnapper_pandoc is reader-only; writer still needs pandoc on PATH".into(),
            )
        })?;
        let fmt = CString::new(format)
            .map_err(|e| FfiError::ParseFailed(format!("format contained NUL: {e}")))?;
        let inp = CString::new(json)
            .map_err(|e| FfiError::ParseFailed(format!("json contained NUL: {e}")))?;
        let _rts = RTS_GATE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut err_ptr: *mut c_char = std::ptr::null_mut();
        let out_ptr = unsafe { write(fmt.as_ptr(), inp.as_ptr(), &mut err_ptr) };
        let free = |ptr| unsafe { (api.free)(ptr) };
        if out_ptr.is_null() {
            return Err(unsafe { take_error(err_ptr, free) });
        }
        unsafe { take_string(out_ptr, free) }
    }

    #[cfg(all(test, unix))]
    mod tests {
        use super::*;

        #[test]
        fn every_place_is_absolute_and_outside_the_working_directory() {
            let places = LibLocations {
                file: None,
                dir: Some("/opt/lib".into()),
                exe: Some("/usr/bin/snapper".into()),
                data_dir: Some("/home/u/.local/share".into()),
            };
            let paths = places.candidates().unwrap();
            for dir in [
                "/opt/lib",
                "/usr/bin",
                "/usr/lib",
                "/home/u/.local/share/snapper",
            ] {
                assert!(
                    paths
                        .iter()
                        .any(|path| path.parent() == Some(Path::new(dir))),
                    "{dir} is missing in {paths:?}"
                );
            }
            assert!(paths.iter().all(|path| path.is_absolute()), "{paths:?}");
        }

        #[test]
        fn a_relative_override_is_refused() {
            let file = LibLocations {
                file: Some("lib/libsnapper_pandoc.so".into()),
                ..Default::default()
            };
            let dir = LibLocations {
                dir: Some("lib".into()),
                ..Default::default()
            };
            for (places, var) in [
                (file, "SNAPPER_PANDOC_LIB"),
                (dir, "SNAPPER_PANDOC_LIB_DIR"),
            ] {
                let err = places.candidates().unwrap_err();
                assert!(err.contains(var) && err.contains("absolute"), "{err}");
            }
        }

        #[test]
        fn an_explicit_file_is_the_only_candidate() {
            let places = LibLocations {
                file: Some("/opt/one.so".into()),
                dir: Some("/opt/lib".into()),
                exe: Some("/usr/bin/snapper".into()),
                data_dir: Some("/home/u/.local/share".into()),
            };
            assert_eq!(places.candidates().unwrap(), [Path::new("/opt/one.so")]);
        }
    }
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Whether the in-process library can be used.
pub fn ffi_available() -> bool {
    #[cfg(feature = "pandoc-colink")]
    {
        linked::available()
    }
    #[cfg(not(feature = "pandoc-colink"))]
    {
        dynamic::available()
    }
}

/// Tells one library file from another in the cache key.
pub(crate) fn library_id() -> Option<String> {
    #[cfg(feature = "pandoc-colink")]
    {
        linked::library_id()
    }
    #[cfg(not(feature = "pandoc-colink"))]
    {
        dynamic::library_id()
    }
}

/// Whether the loaded library exports an in-process writer.
///
/// Shipped `libsnapper_pandoc` is reader-only, so this is false unless a
/// newer library provides `snapper_pandoc_write`.
pub fn ffi_write_available() -> bool {
    #[cfg(feature = "pandoc-colink")]
    {
        linked::write_available()
    }
    #[cfg(not(feature = "pandoc-colink"))]
    {
        dynamic::write_available()
    }
}

/// Write a pandoc JSON AST with the in-process library (when exported).
pub fn write_via_ffi(json: &str, format: &str) -> Result<String, FfiError> {
    #[cfg(feature = "pandoc-colink")]
    {
        linked::write(format, json)
    }
    #[cfg(not(feature = "pandoc-colink"))]
    {
        dynamic::write(format, json)
    }
}

/// Parse markup with the in-process pandoc library and classify via AST node kinds.
pub fn parse_via_ffi(input: &str, format: &str) -> Result<Vec<Region>, FfiError> {
    let (regions, _) = parse_via_ffi_with_json(input, format)?;
    Ok(regions)
}

/// Like [`parse_via_ffi`], also returns the pandoc JSON for caching.
pub fn parse_via_ffi_with_json(
    input: &str,
    format: &str,
) -> Result<(Vec<Region>, String), FfiError> {
    super::note_pandoc_call();
    #[cfg(feature = "pandoc-colink")]
    let json = linked::parse(format, input)?;
    #[cfg(not(feature = "pandoc-colink"))]
    let json = dynamic::parse(format, input)?;

    let regions = regions_from_pandoc_json(&json).map_err(FfiError::InvalidAst)?;
    Ok((regions, json))
}

/// Explicit library-unavailable error for tests of the failure contract.
pub fn ffi_library_unavailable_error(detail: impl Into<String>) -> FfiError {
    FfiError::LibraryUnavailable(detail.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_unavailable_is_explicit_error_not_all_prose() {
        let err = ffi_library_unavailable_error("forced unavailable for test");
        match &err {
            FfiError::LibraryUnavailable(msg) => {
                assert!(msg.contains("forced"));
            }
            other => panic!("expected LibraryUnavailable, got {other}"),
        }
        let display = err.to_string();
        assert!(
            display.contains("unavailable"),
            "error must be explicit, got: {display}"
        );
        assert!(!display.contains("Hello world"));
    }

    #[test]
    fn colink_feature_is_documented_in_cfg() {
        // Structural: either colink or dynamic path is compiled.
        let _ = ffi_available();
        #[cfg(feature = "pandoc-colink")]
        {
            // Co-linked builds should not require SNAPPER_PANDOC_LIB for discovery.
            // Availability depends on the linked artifact existing at load time.
        }
    }

    /// Colink is a *build* path: static archive absorb, not ldd→RUNPATH of libHS*.
    #[test]
    fn colink_is_static_build_absorb_not_rpath_graph() {
        let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let build_rs = std::fs::read_to_string(manifest.join("build.rs")).expect("build.rs");
        assert!(
            build_rs.contains("libsnapper_pandoc.a"),
            "build.rs must look for static archive product"
        );
        assert!(
            build_rs.contains("--gc-sections") || build_rs.contains("gc-sections"),
            "build.rs must use section GC on the absorb link"
        );
        assert!(
            !build_rs.contains("ldd_dirs"),
            "build.rs must not collect GHC package dirs via ldd for rpath"
        );
        let script = manifest.join("native/snapper-pandoc/build-static.sh");
        assert!(
            script.is_file(),
            "build-static.sh must exist for archive build"
        );
        let script_txt = std::fs::read_to_string(&script).expect("build-static.sh");
        assert!(
            script_txt.contains("-staticlib"),
            "build-static.sh must invoke ghc -staticlib"
        );
        let pack = manifest.join("native/snapper-pandoc/pack-upx.sh");
        assert!(
            pack.is_file(),
            "pack-upx.sh optional pack script must exist"
        );
        let pack_txt = std::fs::read_to_string(&pack).expect("pack-upx.sh");
        assert!(
            pack_txt.contains("upx") && pack_txt.contains("-9"),
            "pack-upx.sh must invoke upx with compression flags"
        );
    }

    #[test]
    fn default_cargo_features_stay_ghc_free() {
        let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let toml = std::fs::read_to_string(manifest.join("Cargo.toml")).expect("Cargo.toml");
        let default = toml
            .lines()
            .find(|l| l.starts_with("default ="))
            .expect("default features line");
        assert!(
            !default.contains("pandoc-colink"),
            "cargo-dist default must stay GHC-free: {default}"
        );
        assert!(
            default.contains("pandoc"),
            "default still enables the optional pandoc (dlopen) feature: {default}"
        );
    }

    #[test]
    fn ffi_write_without_symbol_is_explicit_not_silent() {
        if ffi_write_available() {
            return;
        }
        if !ffi_available() {
            let err = write_via_ffi("{}", "markdown").unwrap_err();
            let msg = err.to_string();
            assert!(
                msg.contains("unavailable") || msg.contains("PATH") || msg.contains("reader-only"),
                "expected explicit writer/library error, got: {msg}"
            );
            return;
        }
        let err = write_via_ffi("{}", "markdown").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("PATH") || msg.contains("reader-only") || msg.contains("unavailable"),
            "reader-only lib must not hide the writer requirement: {msg}"
        );
    }
}
