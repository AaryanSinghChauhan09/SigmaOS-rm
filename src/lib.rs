//! rm — remove files or directories.
#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::path::Path;

/// Remove a file or (with recursive) directory tree.
pub fn remove(path: &str, recursive: bool, force: bool) -> io::Result<()> {
    let p = Path::new(path);
    let md = match fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(e) => {
            if force && e.kind() == io::ErrorKind::NotFound {
                return Ok(());
            }
            return Err(e);
        }
    };
    if md.is_dir() && !md.file_type().is_symlink() {
        if !recursive {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Is a directory",
            ));
        }
        remove_dir_all(p)?;
    } else {
        fs::remove_file(p)?;
    }
    Ok(())
}

fn remove_dir_all(p: &Path) -> io::Result<()> {
    for entry in fs::read_dir(p)? {
        let e = entry?;
        let path = e.path();
        let md = fs::symlink_metadata(&path)?;
        if md.is_dir() && !md.file_type().is_symlink() {
            remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    fs::remove_dir(p)
}
