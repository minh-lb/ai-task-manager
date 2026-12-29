//! Private write-only credential files; DB records only a random opaque reference.
use atm_domain::Id;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub(crate) struct SecretStore {
    root: PathBuf,
}
fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "Unsafe credential storage")
}
#[cfg(unix)]
fn private_dir(path: &Path) -> io::Result<()> {
    let m = fs::symlink_metadata(path)?;
    if !m.is_dir() || m.uid() != crate::effective_uid() || m.permissions().mode() & 0o077 != 0 {
        return Err(denied());
    }
    Ok(())
}
#[cfg(unix)]
fn private_secret(path: &Path) -> io::Result<()> {
    let m = fs::symlink_metadata(path)?;
    if !m.is_file()
        || m.uid() != crate::effective_uid()
        || m.permissions().mode() & 0o077 != 0
        || m.nlink() != 1
        || m.len() == 0
        || m.len() > 4096
    {
        return Err(denied());
    }
    Ok(())
}
impl SecretStore {
    pub(crate) fn open(parent: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            private_dir(parent)?;
            let root = parent.join("secrets");
            match fs::DirBuilder::new().mode(0o700).create(&root) {
                Ok(()) => {
                    File::open(parent)?.sync_all()?;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
            private_dir(&root)?;
            Ok(Self { root })
        }
        #[cfg(not(unix))]
        Err(denied())
    }
    fn path(&self, reference: &str) -> io::Result<PathBuf> {
        let id: Id = reference.parse().map_err(|_| denied())?;
        if id.to_string() != reference {
            return Err(denied());
        }
        private_dir(&self.root)?;
        Ok(self.root.join(reference))
    }
    pub(crate) fn configured(&self, reference: &str) -> bool {
        self.path(reference)
            .and_then(|p| private_secret(&p))
            .is_ok()
    }
    pub(crate) fn stage(&self, credential: &str) -> io::Result<String> {
        let reference = Id::new().to_string();
        let path = self.path(&reference)?;
        #[cfg(unix)]
        {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&path)?;
            let written = (|| {
                file.write_all(credential.as_bytes())?;
                file.sync_all()?;
                File::open(&self.root)?.sync_all()
            })();
            if let Err(e) = written {
                let _ = fs::remove_file(&path);
                return Err(e);
            }
            Ok(reference)
        }
        #[cfg(not(unix))]
        Err(denied())
    }
    pub(crate) fn remove(&self, reference: &str) -> io::Result<()> {
        let path = self.path(reference)?;
        // An incomplete stage after a crash may be empty; unlink only private owned regular files.
        match fs::symlink_metadata(&path) {
            Ok(m) => {
                #[cfg(unix)]
                if !m.is_file()
                    || m.uid() != crate::effective_uid()
                    || m.permissions().mode() & 0o077 != 0
                    || m.nlink() != 1
                {
                    return Err(denied());
                }
                fs::remove_file(path)?;
                File::open(&self.root)?.sync_all()
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
    /// Run only under the instance lock at startup, before handling credential writes.
    pub(crate) fn prune_unreferenced(&self, referenced: &HashSet<String>) -> io::Result<()> {
        private_dir(&self.root)?;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                return Err(denied());
            };
            // Unknown files are never interpreted as credential paths or deleted.
            if name.parse::<Id>().is_ok() && !referenced.contains(&name) {
                self.remove(&name)?;
            }
        }
        Ok(())
    }
}
