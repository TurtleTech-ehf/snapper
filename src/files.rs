use anyhow::{Context, Result, bail};
use std::path::Path;
use std::time::SystemTime;

use crate::FormatConfig;
use crate::diff;
use crate::format::Format;

struct Snapshot {
    text: String,
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    /// Ext4 can hand the same inode number back after unlink and create.
    /// The generation changes on that reuse. Zero means the filesystem
    /// did not report one.
    #[cfg(target_os = "linux")]
    generation: u64,
}

/// Format a file on disk, returning the formatted text.
/// Auto-detects format from the file extension.
pub fn format_file(path: &str, max_width: usize) -> Result<String> {
    format_file_with(path, max_width, Vec::new())
}

/// Format a file with extra abbreviations from a project config.
pub fn format_file_with(
    path: &str,
    max_width: usize,
    extra_abbreviations: Vec<String>,
) -> Result<String> {
    let path = Path::new(path);
    let snap = read_snapshot(path)?;
    format_loaded(path, &snap.text, max_width, extra_abbreviations)
}

/// Check if a file needs formatting. Returns `None` if already formatted,
/// or `Some(unified_diff)` if changes are needed.
pub fn check_file(path: &str, max_width: usize) -> Result<Option<String>> {
    let file = Path::new(path);
    let snap = read_snapshot(file)?;
    let formatted = format_loaded(file, &snap.text, max_width, Vec::new())?;
    before_commit();
    confirm_snapshot(file, &snap)?;
    if snap.text == formatted {
        return Ok(None);
    }
    Ok(Some(diff::unified_diff(path, &snap.text, &formatted)))
}

/// Format a file in-place. Returns `true` if the file was changed.
pub fn format_in_place(path: &str, max_width: usize) -> Result<bool> {
    let path = Path::new(path);
    let snap = read_snapshot(path)?;
    let formatted = format_loaded(path, &snap.text, max_width, Vec::new())?;
    before_commit();
    confirm_snapshot(path, &snap)?;
    if snap.text == formatted {
        return Ok(false);
    }
    crate::changed::replace_file(path, &formatted, crate::changed::HardlinkPolicy::Refuse)?;
    Ok(true)
}

fn format_loaded(
    path: &Path,
    content: &str,
    max_width: usize,
    extra_abbreviations: Vec<String>,
) -> Result<String> {
    let fmt = Format::recognized_from_path(path).ok_or_else(|| {
        anyhow::anyhow!(
            "{}: not a prose format; pass --format or use .org/.tex/.md/.rst/.typ/.adoc/.txt",
            path.display()
        )
    })?;
    let config = FormatConfig {
        format: fmt,
        max_width,
        extra_abbreviations,
        ..Default::default()
    };
    crate::format_text(content, &config)
}

fn confirm_snapshot(path: &Path, snap: &Snapshot) -> Result<()> {
    let now = read_snapshot(path)?;
    let same_id = {
        #[cfg(unix)]
        {
            now.dev == snap.dev && now.ino == snap.ino
        }
        #[cfg(not(unix))]
        {
            true
        }
    };
    #[cfg(target_os = "linux")]
    let same_gen = now.generation == snap.generation;
    #[cfg(not(target_os = "linux"))]
    let same_gen = true;
    if now.text != snap.text
        || now.len != snap.len
        || now.modified != snap.modified
        || !same_id
        || !same_gen
    {
        bail!("{} changed while formatting", path.display());
    }
    Ok(())
}

fn read_snapshot(path: &Path) -> Result<Snapshot> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            bail!("refusing to follow symlink {}", path.display());
        }
        Ok(_) => {}
        Err(err) => {
            return Err(err).with_context(|| format!("failed to read {}", path.display()));
        }
    }
    #[cfg(unix)]
    {
        read_snapshot_unix(path)
    }
    #[cfg(not(unix))]
    {
        read_snapshot_fallback(path)
    }
}

#[cfg(unix)]
fn read_snapshot_unix(path: &Path) -> Result<Snapshot> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    let fd = rustix::fs::openat(
        rustix::fs::CWD,
        path,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .with_context(|| format!("failed to read {}", path.display()))?;
    let mut file = std::fs::File::from(fd);
    let meta = file
        .metadata()
        .with_context(|| format!("failed to read {}", path.display()))?;
    if !meta.is_file() {
        bail!("{} is not a regular file", path.display());
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .with_context(|| format!("failed to read {}", path.display()))?;
    let text =
        String::from_utf8(bytes).with_context(|| format!("failed to read {}", path.display()))?;
    Ok(Snapshot {
        text,
        len: meta.len(),
        modified: meta.modified().ok(),
        dev: meta.dev(),
        ino: meta.ino(),
        #[cfg(target_os = "linux")]
        generation: inode_generation(&file),
    })
}

/// Linux `FS_IOC_GETVERSION`. A recycled inode keeps its number and gets
/// a new generation, so a replace of the same bytes is still visible.
#[cfg(target_os = "linux")]
fn inode_generation(file: &std::fs::File) -> u64 {
    use rustix::ioctl::{self, Updater};
    use std::os::raw::c_long;
    const OPCODE: rustix::ioctl::Opcode = rustix::ioctl::opcode::read::<c_long>(b'v', 1);
    // The header declares a long, but ext4, btrfs, and f2fs write only an
    // int into it. The buffer starts at zero so the bytes the kernel
    // leaves alone read the same on every call.
    let mut generation: c_long = 0;
    // SAFETY: FS_IOC_GETVERSION writes at most one long into `generation`
    // and has no other effect.
    unsafe {
        let ctl = Updater::<OPCODE, c_long>::new(&mut generation);
        if ioctl::ioctl(file, ctl).is_err() {
            return 0;
        }
    }
    generation as u64
}

#[cfg(not(unix))]
fn read_snapshot_fallback(path: &Path) -> Result<Snapshot> {
    let meta = std::fs::symlink_metadata(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    if !meta.is_file() {
        bail!("{} is not a regular file", path.display());
    }
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    Ok(Snapshot {
        text,
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

#[cfg(test)]
thread_local! {
    static BEFORE_COMMIT: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

fn before_commit() {
    #[cfg(test)]
    if let Some(hook) = BEFORE_COMMIT.with(|slot| slot.borrow_mut().take()) {
        hook();
    }
}

#[cfg(test)]
fn arm_before_commit(hook: impl FnOnce() + 'static) {
    BEFORE_COMMIT.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "snap-files-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self, name: &str) -> std::path::PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn already_formatted() {
        let scratch = Scratch::new("ok");
        let tmp = scratch.path("ok.md");
        std::fs::write(&tmp, "Hello world.\nThis is a test.\n").unwrap();
        let result = check_file(tmp.to_str().unwrap(), 0).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn needs_formatting() {
        let scratch = Scratch::new("needs");
        let tmp = scratch.path("needs.md");
        std::fs::write(&tmp, "Hello world. This is a test. Another sentence.\n").unwrap();
        let result = check_file(tmp.to_str().unwrap(), 0).unwrap();
        assert!(result.is_some());
        let diff = result.unwrap();
        assert!(diff.contains("--- a/"));
        assert!(diff.contains("+Hello world."));
    }

    #[test]
    fn format_in_place_changes_file() {
        let scratch = Scratch::new("inplace");
        let tmp = scratch.path("inplace.md");
        std::fs::write(&tmp, "Hello world. This is a test.\n").unwrap();
        let changed = format_in_place(tmp.to_str().unwrap(), 0).unwrap();
        assert!(changed);
        let content = std::fs::read_to_string(&tmp).unwrap();
        assert!(content.contains("Hello world.\n"));
        assert!(content.contains("This is a test.\n"));
    }

    #[test]
    fn format_in_place_noop_when_formatted() {
        let scratch = Scratch::new("noop");
        let tmp = scratch.path("noop.md");
        std::fs::write(&tmp, "Hello world.\nThis is a test.\n").unwrap();
        let changed = format_in_place(tmp.to_str().unwrap(), 0).unwrap();
        assert!(!changed);
    }

    #[test]
    fn format_file_refuses_source_extension() {
        let scratch = Scratch::new("refuse");
        let tmp = scratch.path("refuse.rs");
        std::fs::write(&tmp, "fn main() { let x = 1.0; }\n").unwrap();
        let err = format_file(tmp.to_str().unwrap(), 0).unwrap_err();
        assert!(err.to_string().contains("not a prose format"), "got: {err}");
    }

    #[test]
    fn format_in_place_refuses_when_bytes_change() {
        let scratch = Scratch::new("bytes");
        let tmp = scratch.path("bytes.md");
        std::fs::write(&tmp, "Hello world. This is a test.\n").unwrap();
        let later = "a later edit arrived.\n";
        let hook_path = tmp.clone();
        arm_before_commit(move || {
            std::fs::write(&hook_path, later).unwrap();
        });
        let err = format_in_place(tmp.to_str().unwrap(), 0).unwrap_err();
        assert!(
            err.to_string().contains("changed while formatting"),
            "{err}"
        );
        assert_eq!(std::fs::read_to_string(&tmp).unwrap(), later);
    }

    /// Ext4 writes a 32-bit generation. Stale stack bytes must not show up
    /// in the upper half, or two reads of one file would disagree.
    #[cfg(all(target_os = "linux", target_endian = "little"))]
    #[test]
    fn inode_generation_reads_only_the_bytes_the_kernel_wrote() {
        #[inline(never)]
        fn dirty_the_stack() {
            let junk = [0xA5u8; 4096];
            std::hint::black_box(&junk);
        }
        let scratch = Scratch::new("generation");
        let tmp = scratch.path("generation.md");
        std::fs::write(&tmp, "Hello world.\n").unwrap();
        let file = std::fs::File::open(&tmp).unwrap();
        for _ in 0..8 {
            dirty_the_stack();
            let generation = inode_generation(&file);
            assert!(generation <= u64::from(u32::MAX), "{generation:#x}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn format_in_place_refuses_when_inode_changes() {
        // Ext4 often reuses the inode number and the timestamp. Repeat so
        // a generation that did not change would fail the run.
        for n in 0..16 {
            let scratch = Scratch::new(&format!("inode-{n}"));
            let tmp = scratch.path("inode.md");
            let original = "Hello world. This is a test.\n";
            std::fs::write(&tmp, original).unwrap();
            let hook_path = tmp.clone();
            let rewritten = original.to_string();
            arm_before_commit(move || {
                std::fs::remove_file(&hook_path).unwrap();
                std::fs::write(&hook_path, &rewritten).unwrap();
            });
            let err = format_in_place(tmp.to_str().unwrap(), 0).unwrap_err();
            assert!(
                err.to_string().contains("changed while formatting"),
                "{err}"
            );
            assert_eq!(std::fs::read_to_string(&tmp).unwrap(), original);
        }
    }

    #[test]
    fn check_file_refuses_when_bytes_change() {
        let scratch = Scratch::new("check");
        let tmp = scratch.path("check.md");
        std::fs::write(&tmp, "Hello world. This is a test.\n").unwrap();
        let later = "checked against a newer body.\n";
        let hook_path = tmp.clone();
        arm_before_commit(move || {
            std::fs::write(&hook_path, later).unwrap();
        });
        let err = check_file(tmp.to_str().unwrap(), 0).unwrap_err();
        assert!(
            err.to_string().contains("changed while formatting"),
            "{err}"
        );
        assert_eq!(std::fs::read_to_string(&tmp).unwrap(), later);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_is_not_followed() {
        let scratch = Scratch::new("link");
        let target = scratch.path("target.md");
        let link = scratch.path("link.md");
        let secret = "SECRET TOKEN VALUE\n";
        std::fs::write(&target, secret).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        for result in [
            format_file(link.to_str().unwrap(), 0).map(|_| ()),
            check_file(link.to_str().unwrap(), 0).map(|_| ()),
            format_in_place(link.to_str().unwrap(), 0).map(|_| ()),
        ] {
            let err = result.expect_err("symlink must be refused");
            let text = err.to_string();
            assert!(text.contains("refusing to follow symlink"), "{text}");
            assert!(!text.contains("SECRET"), "{text}");
        }
        assert_eq!(std::fs::read_to_string(&target).unwrap(), secret);
    }
}
