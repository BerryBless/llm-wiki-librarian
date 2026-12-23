use super::*;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

const SETTLE: Duration = Duration::from_secs(2);
const MEMO_ENTRIES: usize = 32;

pub fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn settled(modified: SystemTime, now: SystemTime) -> bool {
    now.duration_since(modified).is_ok_and(|age| age > SETTLE)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    modified: SystemTime,
    size: u64,
    pub dir: bool,
    replaced: (u64, i64, i64),
}

#[cfg(not(windows))]
fn replaced(meta: &fs::Metadata) -> (u64, i64, i64) {
    use std::os::unix::fs::MetadataExt;
    (meta.ino(), meta.ctime(), meta.ctime_nsec())
}

#[cfg(windows)]
fn replaced(meta: &fs::Metadata) -> (u64, i64, i64) {
    use std::os::windows::fs::MetadataExt;
    (meta.creation_time(), 0, 0)
}

fn followed(path: &Path) -> io::Result<Option<Stamp>> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(Stamp {
            modified: meta.modified()?,
            size: meta.len(),
            dir: meta.is_dir(),
            replaced: replaced(&meta),
        })),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(not(windows))]
pub fn stamp(path: &Path) -> io::Result<Option<Stamp>> {
    followed(path)
}

#[cfg(windows)]
pub fn stamp(path: &Path) -> io::Result<Option<Stamp>> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, GetFileAttributesExW,
        GetFileExInfoStandard, WIN32_FILE_ATTRIBUTE_DATA,
    };
    const UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
    let read = unsafe {
        GetFileAttributesExW(name.as_ptr(), GetFileExInfoStandard, (&raw mut data).cast())
    } != 0;
    let ticks = u64::from(data.ftLastWriteTime.dwHighDateTime) << 32
        | u64::from(data.ftLastWriteTime.dwLowDateTime);
    if !read
        || data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || ticks < UNIX_EPOCH_TICKS
    {
        return followed(path);
    }
    Ok(Some(Stamp {
        modified: SystemTime::UNIX_EPOCH + Duration::from_nanos((ticks - UNIX_EPOCH_TICKS) * 100),
        size: u64::from(data.nFileSizeHigh) << 32 | u64::from(data.nFileSizeLow),
        dir: data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0,
        replaced: (
            u64::from(data.ftCreationTime.dwHighDateTime) << 32
                | u64::from(data.ftCreationTime.dwLowDateTime),
            0,
            0,
        ),
    }))
}

#[cfg(not(windows))]
pub fn identity(_: &Path) -> Option<[u64; 4]> {
    None
}

#[cfg(windows)]
pub fn identity(path: &Path) -> Option<[u64; 4]> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, GetFileInformationByHandle,
        GetVolumeInformationByHandleW,
    };
    let file = fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    let handle = file.as_raw_handle().cast();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut system = [0u16; 8];
    let read = unsafe {
        GetFileInformationByHandle(handle, &raw mut info) != 0
            && GetVolumeInformationByHandleW(
                handle,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                system.as_mut_ptr(),
                system.len() as u32,
            ) != 0
    };
    (read && system[..5] == [78, 84, 70, 83, 0]).then(|| {
        [
            u64::from(info.dwVolumeSerialNumber),
            u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
            u64::from(info.ftLastWriteTime.dwHighDateTime) << 32
                | u64::from(info.ftLastWriteTime.dwLowDateTime),
            u64::from(info.nFileSizeHigh) << 32 | u64::from(info.nFileSizeLow),
        ]
    })
}

pub fn glance(path: &Path, now: SystemTime) -> io::Result<Option<(String, bool)>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let modified = meta.modified()?;
    #[cfg(windows)]
    let kind = std::os::windows::fs::MetadataExt::file_attributes(&meta);
    #[cfg(not(windows))]
    let kind = std::os::unix::fs::MetadataExt::mode(&meta);
    Ok(Some((
        format!("{modified:?} {} {kind}", meta.len()),
        settled(modified, now),
    )))
}

pub struct Watched<T> {
    seen: Mutex<Option<(PathBuf, Option<Stamp>, T)>>,
}

impl<T> Default for Watched<T> {
    fn default() -> Self {
        Self {
            seen: Mutex::new(None),
        }
    }
}

impl<T: Clone> Watched<T> {
    pub fn get(&self, path: &Path, load: impl FnOnce() -> Result<T>) -> Result<T> {
        let now = SystemTime::now();
        let Ok(stamp) = stamp(path) else {
            *locked(&self.seen) = None;
            return load();
        };
        let mut seen = locked(&self.seen);
        if let Some((known, at, value)) = &*seen
            && known == path
            && *at == stamp
        {
            return Ok(value.clone());
        }
        *seen = None;
        let value = load()?;
        if stamp.is_none_or(|s| settled(s.modified, now)) {
            *seen = Some((path.to_owned(), stamp, value.clone()));
        }
        Ok(value)
    }
}

pub struct Memo<K, V> {
    kept: Mutex<Vec<(K, V)>>,
}

impl<K, V> Default for Memo<K, V> {
    fn default() -> Self {
        Self {
            kept: Mutex::new(Vec::new()),
        }
    }
}

impl<K: PartialEq, V: Clone> Memo<K, V> {
    pub fn find(&self, key: &K) -> Option<V> {
        locked(&self.kept)
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }

    pub fn keep(&self, key: K, value: V) {
        let mut kept = locked(&self.kept);
        kept.retain(|(k, _)| *k != key);
        if kept.len() >= MEMO_ENTRIES {
            kept.remove(0);
        }
        kept.push((key, value));
    }
}

#[derive(Default)]
pub struct Live {
    pub readers: search::Pool,
    pub scans: search::Scans,
    pub daily: Mutex<Option<metrics::Daily>>,
    pub held: Memo<String, Value>,
    pub hidden_sources: Memo<String, Arc<BTreeSet<String>>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn old(path: &Path) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(60))
            .unwrap();
    }

    fn read(path: &Path, loads: &Cell<u32>) -> Result<String> {
        loads.set(loads.get() + 1);
        match fs::read_to_string(path) {
            Ok(text) => Ok(text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(e.into()),
        }
    }

    #[test]
    fn watched_file_is_reread_after_every_change_and_while_freshly_written() {
        let dir = test_config("watched").state;
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("list.json");
        let watched = Watched::<String>::default();
        let loads = Cell::new(0);
        let get = || watched.get(&path, || read(&path, &loads)).unwrap();
        assert_eq!((get().as_str(), get().as_str(), loads.get()), ("", "", 1));
        fs::write(&path, "aaaa").unwrap();
        assert_eq!(
            (get().as_str(), get().as_str(), loads.get()),
            ("aaaa", "aaaa", 3)
        );
        let written = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, "bbbb").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(written)
            .unwrap();
        assert_eq!((get().as_str(), loads.get()), ("bbbb", 4));
        old(&path);
        assert_eq!(
            (get().as_str(), get().as_str(), loads.get()),
            ("bbbb", "bbbb", 5)
        );
        fs::write(&path, "cc").unwrap();
        old(&path);
        assert_eq!(
            (get().as_str(), get().as_str(), loads.get()),
            ("cc", "cc", 6)
        );
        fs::remove_file(&path).unwrap();
        assert_eq!((get().as_str(), get().as_str(), loads.get()), ("", "", 7));
    }

    #[test]
    fn watched_load_errors_are_not_kept() {
        let dir = test_config("watched-error").state;
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("list.json");
        fs::write(&path, "{").unwrap();
        old(&path);
        let watched = Watched::<Value>::default();
        let parse = || -> Result<Value> { Ok(serde_json::from_slice(&fs::read(&path)?)?) };
        assert!(watched.get(&path, parse).is_err());
        assert!(watched.get(&path, parse).is_err());
        fs::write(&path, "{}").unwrap();
        assert_eq!(watched.get(&path, parse).unwrap(), json!({}));
    }
}
