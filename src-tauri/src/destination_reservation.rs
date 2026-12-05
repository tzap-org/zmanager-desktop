use std::{
    fs::{self, File, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
};

fn identity(path: &Path) -> String {
    let path = if let Some(parent) = path.parent() {
        let normalized_parent = parent.canonicalize().unwrap_or_else(|_| parent.to_path_buf());
        normalized_parent.join(path.file_name().unwrap_or_else(|| std::ffi::OsStr::new("")))
    } else {
        path.to_path_buf()
    };
    crate::platform::destination_identity(&path)
}

#[derive(Debug)]
pub(crate) struct DestinationReservation {
    _lock_file: File,
    path: PathBuf,
}

impl DestinationReservation {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

pub(crate) fn try_reserve(path: impl Into<PathBuf>) -> Option<DestinationReservation> {
    let path = path.into();
    let key = identity(&path);
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    // Different launchers may give the same user different temporary directories.
    let directory = dirs::data_local_dir()?.join("org.tzap-org.zmanager").join("destination-reservations");
    fs::create_dir_all(&directory).ok()?;
    let lock_path = directory.join(format!("{:016x}.lock", hasher.finish()));
    let lock_file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(lock_path).ok()?;
    lock_file.try_lock().ok()?;
    Some(DestinationReservation { _lock_file: lock_file, path })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn unique_path() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        std::env::temp_dir().join(format!("zmanager-destination-reservation-{}-{}.zip", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
    }

    #[test]
    fn reservation_is_exclusive_until_guard_drops() {
        let path = unique_path();
        let first = try_reserve(path.clone()).expect("first reservation should succeed");
        assert!(try_reserve(path.clone()).is_none());
        drop(first);
        assert!(try_reserve(path).is_some());
    }

    #[test]
    fn reservation_releases_during_unwind() {
        let path = unique_path();
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _reservation = try_reserve(path.clone()).expect("reservation should succeed");
            panic!("test panic");
        }));
        assert!(result.is_err());
        assert!(try_reserve(path).is_some());
    }

    #[test]
    fn reservation_is_exclusive_across_processes() {
        const CHILD_PATH: &str = "ZMANAGER_DESTINATION_RESERVATION_TEST_PATH";
        let path = unique_path();
        let reservation = try_reserve(path.clone()).expect("parent should reserve destination");
        let child_temp = unique_path();
        fs::create_dir(&child_temp).expect("child temp directory");
        let output = std::process::Command::new(std::env::current_exe().expect("test executable path"))
            .args(["--exact", "destination_reservation::tests::reservation_process_probe", "--nocapture"])
            .env(CHILD_PATH, &path)
            .env("TMPDIR", &child_temp)
            .env("TEMP", &child_temp)
            .env("TMP", &child_temp)
            .output()
            .expect("child test process should start");
        fs::remove_dir_all(child_temp).expect("remove child temp directory");
        assert!(output.status.success(), "child failed: {}", String::from_utf8_lossy(&output.stdout));
        drop(reservation);
        assert!(try_reserve(path).is_some(), "destination should become available after release");
    }

    #[test]
    fn reservation_process_probe() {
        const CHILD_PATH: &str = "ZMANAGER_DESTINATION_RESERVATION_TEST_PATH";
        let Ok(path) = std::env::var(CHILD_PATH) else {
            return;
        };
        assert!(try_reserve(path).is_none(), "child process must not reserve the parent's destination");
    }
}
