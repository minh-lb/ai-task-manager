//! Private write-only credential files; DB records only a random opaque reference.
use atm_domain::Id;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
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
    /// Internal runtime only. No API response or persisted snapshot receives these bytes.
    pub(crate) fn read_for_runtime(
        &self,
        reference: &str,
    ) -> io::Result<zeroize::Zeroizing<String>> {
        use rustix::fs::{Mode, OFlags, openat};
        let _ = self.path(reference)?;
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&self.root)?;
        let m = dir.metadata()?;
        if !m.is_dir() || m.uid() != crate::effective_uid() || m.permissions().mode() & 0o077 != 0 {
            return Err(denied());
        }
        let file = File::from(openat(
            &dir,
            reference,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let m = file.metadata()?;
        if !m.is_file()
            || m.uid() != crate::effective_uid()
            || m.permissions().mode() & 0o077 != 0
            || m.nlink() != 1
            || !(1..=4096).contains(&m.len())
        {
            return Err(denied());
        }
        let mut bytes = zeroize::Zeroizing::new(Vec::with_capacity(4097));
        file.take(4097).read_to_end(&mut bytes)?;
        let value = std::str::from_utf8(&bytes).map_err(|_| denied())?;
        if !atm_application::settings::valid_credential(value) {
            return Err(denied());
        }
        Ok(zeroize::Zeroizing::new(value.to_owned()))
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
