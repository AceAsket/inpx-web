//! Optional process-wide workspace for disposable files. Never redirect atomic
//! publication or recovery journals: those must stay on the destination volume.
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Called once at standalone startup. Do not change the process environment
/// after worker threads have started or empty a user-supplied directory.
pub fn configure(path: &Path) -> io::Result<()> {
    let path = std::path::absolute(path)?;
    std::fs::create_dir_all(&path)?;
    // Verify that private files can be created before accepting requests.
    drop(tempfile::tempfile_in(&path)?);
    ROOT.set(path)
        .map_err(|_| io::Error::other("temporary directory already configured"))
}

pub fn custom() -> Option<&'static Path> {
    ROOT.get().map(PathBuf::as_path)
}

pub fn directory(fallback: &Path) -> &Path {
    custom().unwrap_or(fallback)
}

pub fn workspace(prefix: &str, fallback: &Path) -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir_in(directory(fallback))
}
