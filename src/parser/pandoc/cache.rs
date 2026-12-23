//! Content-addressed cache of pandoc JSON ASTs.
//!
//! Obtain-AST dominates cost. After the first successful parse of a given
//! (format, source) pair, reuse JSON from:
//! 1. Process-local memory (hash → Arc<str>)
//! 2. Disk under `$SNAPPER_PANDOC_CACHE_DIR`,
//!    `$XDG_CACHE_HOME/snapper/pandoc-ast`, or `$HOME/.cache/snapper/pandoc-ast`
//!    (disable with `SNAPPER_PANDOC_CACHE=0`).
//!
//! There is no shared temporary-directory fallback. The cache directory must
//! be a real directory owned by the current user and not group- or
//! world-writable. Entries are published by renaming a same-directory
//! temporary file into place. Symlinks are not followed.
//!
//! Keys are SHA-256 over the reader that made the JSON (its version and its
//! options, or the file of the loaded library), the format, and the input, so
//! an upgrade of pandoc does not bring back what the old one read. Values are
//! raw pandoc JSON bytes.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use sha2::{Digest, Sha256};

use super::PandocBackend;

static MEM: OnceLock<Mutex<HashMap<[u8; 32], Arc<str>>>> = OnceLock::new();

#[cfg(unix)]
static TEMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn mem() -> &'static Mutex<HashMap<[u8; 32], Arc<str>>> {
    MEM.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Changes when the meaning of an entry does.
const SCHEMA: &str = "snapper-pandoc-ast-2";

/// Stable key for (format, input), read by the backend `auto` picks.
pub fn cache_key(format: &str, input: &str) -> [u8; 32] {
    key_for(&reader_id(PandocBackend::Auto, format), format, input)
}

fn key_for(reader: &str, format: &str, input: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    for part in [SCHEMA, reader, format, input] {
        h.update((part.len() as u64).to_le_bytes());
        h.update(part.as_bytes());
    }
    h.finalize().into()
}

/// The program and the options that turn `format` into JSON.
pub(crate) fn reader_id(backend: PandocBackend, format: &str) -> String {
    if backend.resolve() == PandocBackend::Ffi {
        return super::ffi::library_id().unwrap_or_else(|| "no library".to_string());
    }
    let version = super::cli::pandoc_version().unwrap_or("no pandoc");
    let options = super::cli::pandoc_reader_args(format).unwrap_or_default();
    format!("{version} {}", options.join(" "))
}

fn cache_enabled() -> bool {
    match std::env::var("SNAPPER_PANDOC_CACHE") {
        Ok(v) => {
            let v = v.to_ascii_lowercase();
            !(v == "0" || v == "off" || v == "false" || v == "no")
        }
        Err(_) => true,
    }
}

fn disk_dir() -> Option<PathBuf> {
    if !cache_enabled() {
        return None;
    }
    cache_dir_from(
        std::env::var_os("SNAPPER_PANDOC_CACHE_DIR").as_deref(),
        std::env::var_os("XDG_CACHE_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

fn cache_dir_from(
    explicit: Option<&OsStr>,
    xdg: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(explicit) = explicit {
        if explicit.is_empty() {
            return None;
        }
        return Some(PathBuf::from(explicit));
    }
    if let Some(xdg) = xdg.filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(xdg).join("snapper/pandoc-ast"));
    }
    if let Some(home) = home.filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(home).join(".cache/snapper/pandoc-ast"));
    }
    None
}

fn disk_path(key: &[u8; 32]) -> Option<PathBuf> {
    let dir = disk_dir()?;
    let name = key.iter().map(|b| format!("{b:02x}")).collect::<String>();
    Some(dir.join(name).with_extension("json"))
}

fn is_pandoc_ast(json: &str) -> bool {
    super::ast::regions_from_pandoc_json(json).is_ok()
}

/// Look up JSON the `auto` backend cached for (format, input).
pub fn get_json(format: &str, input: &str) -> Option<Arc<str>> {
    get_json_from(PandocBackend::Auto, format, input)
}

/// Look up JSON that `backend` cached for (format, input).
pub(crate) fn get_json_from(backend: PandocBackend, format: &str, input: &str) -> Option<Arc<str>> {
    if !cache_enabled() {
        return None;
    }
    let key = key_for(&reader_id(backend, format), format, input);
    if let Ok(guard) = mem().lock()
        && let Some(v) = guard.get(&key)
    {
        return Some(Arc::clone(v));
    }
    let path = disk_path(&key)?;
    let bytes = read_cache_bytes(&path).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    if !is_pandoc_ast(&text) {
        return None;
    }
    Some(remember_disk_hit(key, Arc::from(text)))
}

/// Store JSON of the `auto` backend for (format, input) in memory and on disk.
pub fn put_json(format: &str, input: &str, json: &str) {
    put_json_from(PandocBackend::Auto, format, input, json);
}

/// Store JSON that `backend` made for (format, input) in memory and on disk.
pub(crate) fn put_json_from(backend: PandocBackend, format: &str, input: &str, json: &str) {
    if !cache_enabled() || !is_pandoc_ast(json) {
        return;
    }
    let key = key_for(&reader_id(backend, format), format, input);
    let arc: Arc<str> = Arc::from(json);
    if let Ok(mut guard) = mem().lock() {
        guard.insert(key, Arc::clone(&arc));
    }
    if let Some(path) = disk_path(&key) {
        let _ = write_cache_bytes(&path, arc.as_bytes());
    }
}

fn remember_disk_hit(key: [u8; 32], arc: Arc<str>) -> Arc<str> {
    before_remember();
    match mem().lock() {
        Ok(mut guard) => Arc::clone(guard.entry(key).or_insert(arc)),
        Err(_) => arc,
    }
}

/// Clear process-local memory cache (tests / benchmarks).
pub fn clear_memory() {
    if let Ok(mut guard) = mem().lock() {
        guard.clear();
    }
}

fn read_cache_bytes(path: &Path) -> io::Result<Vec<u8>> {
    let parent = cache_parent(path)?;
    accept_private_dir(parent)?;
    let name = cache_file_name(path)?;
    #[cfg(unix)]
    {
        read_nofollow(parent, name)
    }
    #[cfg(not(unix))]
    {
        let _ = name;
        read_refuse_symlink(path)
    }
}

fn write_cache_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = cache_parent(path)?;
    prepare_cache_dir(parent)?;
    let name = cache_file_name(path)?;
    write_atomic(parent, name, bytes)
}

fn cache_parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "cache path has no directory"))
}

fn cache_file_name(path: &Path) -> io::Result<&OsStr> {
    path.file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "cache path has no file name"))
}

fn prepare_cache_dir(path: &Path) -> io::Result<()> {
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pandoc cache dir must not contain ..",
        ));
    }
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.file_type().is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "pandoc cache dir is not a real directory",
                ));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                fs::create_dir_all(parent)?;
            }
            create_private_leaf(path)?;
        }
        Err(err) => return Err(err),
    }
    accept_private_dir(path)
}

fn accept_private_dir(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "pandoc cache dir is not a real directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata_uid(&meta) != current_euid() || (meta.permissions().mode() & 0o022) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "pandoc cache dir is not private",
            ));
        }
        let fd = open_dir_nofollow(path)?;
        let st = rustix::fs::fstat(&fd)?;
        let (dev, ino) = metadata_dev_ino(&meta);
        if stat_number(st.st_dev) != dev || stat_number(st.st_ino) != ino {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "pandoc cache dir changed",
            ));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn create_private_leaf(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    match rustix::fs::mkdir(path, rustix::fs::Mode::RWXU) {
        Ok(()) => {
            let fd = open_dir_nofollow(path)?;
            let file = fs::File::from(fd);
            file.set_permissions(fs::Permissions::from_mode(0o700))?;
            Ok(())
        }
        Err(err) if err == rustix::io::Errno::EXIST => Ok(()),
        Err(err) => Err(err.into()),
    }
}

#[cfg(not(unix))]
fn create_private_leaf(path: &Path) -> io::Result<()> {
    fs::create_dir(path)
}

#[cfg(unix)]
fn open_dir_nofollow(path: &Path) -> io::Result<rustix::fd::OwnedFd> {
    Ok(rustix::fs::openat(
        rustix::fs::CWD,
        path,
        dir_flags(),
        rustix::fs::Mode::empty(),
    )?)
}

#[cfg(unix)]
fn dir_flags() -> rustix::fs::OFlags {
    rustix::fs::OFlags::RDONLY
        | rustix::fs::OFlags::DIRECTORY
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::CLOEXEC
}

#[cfg(unix)]
fn read_nofollow(parent: &Path, name: &OsStr) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let dir = open_dir_nofollow(parent)?;
    let fd = rustix::fs::openat(
        &dir,
        name,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )?;
    let mut file = fs::File::from(fd);
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(not(unix))]
fn read_refuse_symlink(path: &Path) -> io::Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing to follow pandoc cache symlink",
        ));
    }
    fs::read(path)
}

fn write_atomic(parent: &Path, name: &OsStr, bytes: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        write_atomic_unix(parent, name, bytes)
    }
    #[cfg(not(unix))]
    {
        write_atomic_fallback(parent, name, bytes)
    }
}

#[cfg(unix)]
fn write_atomic_unix(parent: &Path, name: &OsStr, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::Ordering;
    let dir = open_dir_nofollow(parent)?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.{}.{}.partial",
        name.to_string_lossy(),
        std::process::id(),
        seq
    );
    let flags = rustix::fs::OFlags::WRONLY
        | rustix::fs::OFlags::CREATE
        | rustix::fs::OFlags::EXCL
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::CLOEXEC;
    let mode = rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR;
    let fd = rustix::fs::openat(&dir, tmp_name.as_str(), flags, mode)?;
    let wrote = (|| -> io::Result<()> {
        let mut file = fs::File::from(fd);
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = wrote {
        let _ = rustix::fs::unlinkat(&dir, tmp_name.as_str(), rustix::fs::AtFlags::empty());
        return Err(err);
    }
    if let Err(err) = rustix::fs::renameat(&dir, tmp_name.as_str(), &dir, name) {
        let _ = rustix::fs::unlinkat(&dir, tmp_name.as_str(), rustix::fs::AtFlags::empty());
        return Err(err.into());
    }
    let _ = fs::File::from(dir).sync_all();
    Ok(())
}

#[cfg(not(unix))]
fn write_atomic_fallback(parent: &Path, name: &OsStr, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let path = parent.join(name);
    if let Ok(meta) = fs::symlink_metadata(&path)
        && meta.file_type().is_symlink()
    {
        fs::remove_file(&path)?;
    }
    let tmp = parent.join(format!(
        ".{}.{}.partial",
        name.to_string_lossy(),
        std::process::id()
    ));
    let result = (|| -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(unix)]
fn metadata_uid(meta: &std::fs::Metadata) -> u32 {
    #[cfg(target_os = "linux")]
    {
        std::os::linux::fs::MetadataExt::st_uid(meta)
    }
    #[cfg(not(target_os = "linux"))]
    {
        std::os::unix::fs::MetadataExt::uid(meta)
    }
}

#[cfg(unix)]
fn metadata_dev_ino(meta: &std::fs::Metadata) -> (u64, u64) {
    #[cfg(target_os = "linux")]
    {
        use std::os::linux::fs::MetadataExt;
        (meta.st_dev(), meta.st_ino())
    }
    #[cfg(not(target_os = "linux"))]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    }
}

#[cfg(unix)]
fn stat_number<T>(value: T) -> u64
where
    T: TryInto<u64>,
{
    value.try_into().unwrap_or(0)
}

#[cfg(unix)]
fn current_euid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: geteuid is a POSIX getter with no preconditions.
    unsafe { geteuid() }
}

#[cfg(test)]
thread_local! {
    static BEFORE_REMEMBER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

fn before_remember() {
    #[cfg(test)]
    if let Some(hook) = BEFORE_REMEMBER.with(|slot| slot.borrow_mut().take()) {
        hook();
    }
}

#[cfg(test)]
fn arm_before_remember(hook: impl FnOnce() + 'static) {
    BEFORE_REMEMBER.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

#[cfg(test)]
mod tests {
    use super::*;

    const TINY_AST: &str = r#"{"pandoc-api-version":[1,23,1],"meta":{},"blocks":[{"t":"Para","c":[{"t":"Str","c":"Hi."}]}]}"#;

    fn unique_input(label: &str) -> String {
        format!(
            "cache {label} {} {}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        )
    }

    fn isolate_cache(mode: u32, body: impl FnOnce(&Path)) {
        static LOCK: Mutex<()> = Mutex::new(());
        let dir = std::env::temp_dir().join(format!(
            "snap-pandoc-cache-{}-{}-{}",
            std::process::id(),
            mode,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
        }
        let _guard = LOCK.lock().expect("cache test lock");
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                // SAFETY: test-only env isolation; restored when the test returns.
                unsafe {
                    std::env::remove_var("SNAPPER_PANDOC_CACHE_DIR");
                    std::env::remove_var("SNAPPER_PANDOC_CACHE");
                }
            }
        }
        let _restore = Restore;
        // SAFETY: test-only env isolation for the cache directory.
        unsafe {
            std::env::set_var("SNAPPER_PANDOC_CACHE", "1");
            std::env::set_var("SNAPPER_PANDOC_CACHE_DIR", &dir);
        }
        clear_memory();
        body(&dir);
        clear_memory();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    fn entry_names(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn tiny_ast_parses() {
        assert!(is_pandoc_ast(TINY_AST));
        assert!(!is_pandoc_ast(""));
        assert!(!is_pandoc_ast("{"));
        assert!(!is_pandoc_ast("[]"));
        assert!(!is_pandoc_ast(r#"{"meta":{}}"#));
    }

    #[test]
    fn cache_roundtrip_memory_and_disk() {
        let input = unique_input("round");
        isolate_cache(0o755, |dir| {
            assert!(get_json("markdown", &input).is_none());
            put_json("markdown", &input, TINY_AST);
            let hit = get_json("markdown", &input).expect("memory hit");
            assert!(hit.contains("pandoc-api-version"));
            clear_memory();
            let disk = get_json("markdown", &input).expect("disk hit");
            assert_eq!(&*disk, TINY_AST);
            let names = entry_names(dir);
            assert!(
                names.iter().all(|name| !name.contains("partial")),
                "partial publish files left behind: {names:?}"
            );
        });
    }

    #[test]
    fn different_inputs_different_keys() {
        assert_ne!(cache_key("markdown", "a"), cache_key("markdown", "b"));
        assert_ne!(cache_key("org", "a"), cache_key("markdown", "a"));
        assert_ne!(
            key_for("pandoc 3.1", "org", "a"),
            key_for("pandoc 3.8", "org", "a")
        );
        assert_ne!(key_for("p", "org", "a"), key_for("p", "or", "ga"));
    }

    #[test]
    fn disk_cache_has_no_shared_temp_fallback() {
        assert!(cache_dir_from(None, None, None).is_none());
        assert!(cache_dir_from(Some(OsStr::new("")), Some(OsStr::new("/xdg")), None).is_none());
        assert_eq!(
            cache_dir_from(Some(OsStr::new("/explicit")), None, None).as_deref(),
            Some(Path::new("/explicit"))
        );
        assert_eq!(
            cache_dir_from(None, Some(OsStr::new("/xdg")), Some(OsStr::new("/home/u"))).as_deref(),
            Some(Path::new("/xdg/snapper/pandoc-ast"))
        );
        assert_eq!(
            cache_dir_from(None, None, Some(OsStr::new("/home/u"))).as_deref(),
            Some(Path::new("/home/u/.cache/snapper/pandoc-ast"))
        );
    }

    #[test]
    fn garbage_is_not_a_cache_hit() {
        let input = unique_input("garbage");
        isolate_cache(0o700, |dir| {
            put_json("markdown", &input, "not-json");
            assert!(get_json("markdown", &input).is_none());
            assert!(
                entry_names(dir).is_empty(),
                "invalid JSON must not be published"
            );
            let path = disk_path(&cache_key("markdown", &input)).unwrap();
            fs::write(&path, b"{\"pandoc-api-version\":").unwrap();
            assert!(get_json("markdown", &input).is_none());
            fs::remove_file(&path).unwrap();
            assert!(
                get_json("markdown", &input).is_none(),
                "a torn file must not stick in memory"
            );
            fs::write(&path, b"").unwrap();
            assert!(get_json("markdown", &input).is_none());
            fs::remove_file(&path).unwrap();
            assert!(get_json("markdown", &input).is_none());
        });
    }

    #[test]
    fn disk_hit_does_not_replace_a_memory_value() {
        let input = unique_input("race");
        isolate_cache(0o700, |_| {
            put_json("markdown", &input, TINY_AST);
            clear_memory();
            let key = cache_key("markdown", &input);
            arm_before_remember(move || {
                mem()
                    .lock()
                    .expect("mem")
                    .insert(key, Arc::from("newer-ast"));
            });
            let hit = get_json("markdown", &input).expect("hit");
            assert_eq!(&*hit, "newer-ast");
        });
    }

    #[test]
    fn new_cache_leaf_is_owner_only() {
        isolate_cache(0o700, |dir| {
            let leaf = dir.join("pandoc-ast");
            // SAFETY: test-only env isolation; the outer guard restores it.
            unsafe {
                std::env::set_var("SNAPPER_PANDOC_CACHE_DIR", &leaf);
            }
            let input = unique_input("leaf");
            put_json("markdown", &input, TINY_AST);
            let meta = fs::symlink_metadata(&leaf).unwrap();
            assert!(meta.is_dir());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(meta.permissions().mode() & 0o777, 0o700);
                assert_eq!(metadata_uid(&meta), current_euid());
            }
            clear_memory();
            assert_eq!(&*get_json("markdown", &input).unwrap(), TINY_AST);
        });
    }

    #[cfg(unix)]
    #[test]
    fn world_writable_dir_is_not_used() {
        let input = unique_input("world");
        isolate_cache(0o777, |dir| {
            put_json("markdown", &input, TINY_AST);
            clear_memory();
            assert!(get_json("markdown", &input).is_none());
            assert!(
                entry_names(dir).is_empty(),
                "refusing a shared cache dir must not publish"
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn cache_file_symlink_is_not_followed() {
        let input = unique_input("symlink");
        isolate_cache(0o700, |dir| {
            let secret = dir.join("secret");
            fs::write(&secret, b"SECRET-BYTES").unwrap();
            let cache_path = disk_path(&cache_key("markdown", &input)).unwrap();
            std::os::unix::fs::symlink(&secret, &cache_path).unwrap();
            assert!(get_json("markdown", &input).is_none());
            assert_eq!(fs::read(&secret).unwrap(), b"SECRET-BYTES");
            put_json("markdown", &input, TINY_AST);
            assert_eq!(fs::read(&secret).unwrap(), b"SECRET-BYTES");
            let meta = fs::symlink_metadata(&cache_path).unwrap();
            assert!(meta.is_file(), "rename must replace the symlink entry");
            assert!(!meta.file_type().is_symlink());
            assert_eq!(fs::read(&cache_path).unwrap(), TINY_AST.as_bytes());
        });
    }

    #[cfg(unix)]
    #[test]
    fn cache_dir_symlink_is_not_followed() {
        use std::os::unix::fs::PermissionsExt;
        isolate_cache(0o700, |dir| {
            let real = dir.join("real");
            fs::create_dir(&real).unwrap();
            fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).unwrap();
            let link = dir.join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            // SAFETY: test-only env isolation; the outer guard restores it.
            unsafe {
                std::env::set_var("SNAPPER_PANDOC_CACHE_DIR", &link);
            }
            let input = unique_input("dirlink");
            put_json("markdown", &input, TINY_AST);
            clear_memory();
            assert!(get_json("markdown", &input).is_none());
            assert!(
                fs::read_dir(&real).unwrap().next().is_none(),
                "cache writes must not follow a symlink directory"
            );
        });
    }

    #[test]
    fn parent_dir_component_is_refused() {
        isolate_cache(0o700, |dir| {
            let sneaky = dir
                .join("..")
                .join(format!("snap-cache-escape-{}", std::process::id()));
            // SAFETY: test-only env isolation; the outer guard restores it.
            unsafe {
                std::env::set_var("SNAPPER_PANDOC_CACHE_DIR", &sneaky);
            }
            let input = unique_input("dotdot");
            put_json("markdown", &input, TINY_AST);
            clear_memory();
            assert!(get_json("markdown", &input).is_none());
            assert!(!sneaky.exists());
        });
    }
}
