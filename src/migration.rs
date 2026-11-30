use super::*;
use std::io::Write;

const ROOTS: [&str; 4] = ["snapshots", "weekly", "runs", "quarantine"];

pub fn location(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    ensure!(
        !path
            .components()
            .any(|c| c == std::path::Component::ParentDir),
        "경로에 ..를 사용할 수 없습니다"
    );
    let base = path
        .ancestors()
        .find(|p| p.exists())
        .context("경로의 상위 폴더가 없습니다")?;
    let mut resolved = base.canonicalize()?;
    let rest = path.strip_prefix(base)?;
    if !rest.as_os_str().is_empty() {
        resolved.push(rest);
    }
    Ok(resolved)
}

fn init_path(path: &Path) -> Result<String> {
    let name = path.to_str().context("경로를 문자로 표시할 수 없습니다")?;
    #[cfg(windows)]
    if let Some(drive) = name.strip_prefix(r"\\?\")
        && drive.as_bytes().get(1) == Some(&b':')
    {
        return Ok(drive.to_owned());
    }
    #[cfg(windows)]
    if let Some(share) = name.strip_prefix(r"\\?\UNC\") {
        return Ok(format!(r"\\{share}"));
    }
    Ok(name.to_owned())
}

pub fn init(wiki: &Path, state: &Path, dry: bool) -> Result<Value> {
    let wiki = location(wiki)?;
    let state = location(state)?;
    let config = location(&config_path()?)?;
    ensure!(
        !wiki.starts_with(&state)
            && !state.starts_with(&wiki)
            && !config.starts_with(&wiki)
            && !config.starts_with(&state),
        "위키·상태·설정 위치가 겹칩니다"
    );
    let settings = format!(
        "wiki_dir = {}\nstate_dir = {}\n",
        serde_json::to_string(&init_path(&wiki)?)?,
        serde_json::to_string(&init_path(&state)?)?
    );
    let entries = [
        (wiki.clone(), None),
        (state, None),
        (wiki.join("wiki"), None),
        (wiki.join("raw"), None),
        (wiki.join("inbox"), None),
        (wiki.join("index.md"), Some("# 위키 색인\n")),
        (wiki.join("log.md"), Some("# 변경 기록\n")),
        (
            config.with_file_name(".env"),
            Some(include_str!("../.env.example")),
        ),
        (config, Some(settings.as_str())),
    ];
    let mut existing = vec![];
    let mut created = vec![];
    for (path, contents) in &entries {
        if fs::symlink_metadata(path).is_ok() {
            storage::plain(path)?;
            ensure!(
                if contents.is_some() {
                    path.is_file()
                } else {
                    path.is_dir()
                },
                "필요한 경로의 파일 종류가 다릅니다"
            );
            existing.push(path);
        } else {
            created.push(path);
        }
    }
    if !dry {
        for (path, contents) in &entries {
            if created.contains(&path) {
                if let Some(s) = contents {
                    fs::create_dir_all(path.parent().context("상위 폴더 없음")?)?;
                    let mut file = if path.file_name().is_some_and(|n| n == ".env") {
                        private(path, false)?.unwrap()
                    } else {
                        fs::File::create_new(path)?
                    };
                    file.write_all(s.as_bytes())?;
                } else {
                    fs::create_dir_all(path)?;
                }
            }
        }
    }
    let created = created
        .into_iter()
        .map(|p| init_path(p))
        .collect::<Result<Vec<_>>>()?;
    let existing = existing
        .into_iter()
        .map(|p| init_path(p))
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({"dry_run":dry,"created":created,"existing":existing}))
}

#[cfg(windows)]
fn private(path: &Path, directory: bool) -> Result<Option<fs::File>> {
    use std::os::windows::{ffi::OsStrExt, io::FromRawHandle};
    use windows_sys::Win32::{
        Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree},
        Security::{
            Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_NORMAL},
    };
    let name = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let acl = "D:P(A;OICI;FA;;;OW)"
        .encode_utf16()
        .chain([0])
        .collect::<Vec<_>>();
    unsafe {
        let mut descriptor = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let result = if directory {
            if CreateDirectoryW(name.as_ptr(), &sa) == 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(None)
            }
        } else {
            let h = CreateFileW(
                name.as_ptr(),
                GENERIC_WRITE,
                0,
                &sa,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            if h == INVALID_HANDLE_VALUE {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(Some(fs::File::from_raw_handle(h)))
            }
        };
        LocalFree(descriptor);
        Ok(result?)
    }
}
#[cfg(unix)]
fn private(path: &Path, directory: bool) -> Result<Option<fs::File>> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if directory {
        fs::DirBuilder::new().mode(0o700).create(path)?;
        Ok(None)
    } else {
        Ok(Some(
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(path)?,
        ))
    }
}

#[derive(Default, Serialize)]
struct Inventory {
    snapshots: usize,
    weekly: usize,
    runs: usize,
    quarantined: usize,
}
impl Inventory {
    fn count(&mut self, path: &Path, dir: bool) {
        let parts: Vec<_> = path.iter().filter_map(|s| s.to_str()).collect();
        match parts.as_slice() {
            ["snapshots", id] if dir && id.parse::<u64>().is_ok() => self.snapshots += 1,
            ["weekly", _] if dir => self.weekly += 1,
            ["runs", name] if !dir && name.ends_with(".json") => self.runs += 1,
            ["quarantine", ..] if !dir => self.quarantined += 1,
            _ => (),
        }
    }
    fn report(&self, file: &Path) -> Result<Value> {
        let mut v = serde_json::to_value(self)?;
        v["file"] = json!(file);
        Ok(v)
    }
}

fn state_file(rel: &Path, bytes: u64, max_bytes: u64) -> bool {
    let mut parts = rel.iter();
    match parts.next().and_then(|n| n.to_str()) {
        Some("weekly" | "snapshots") => {
            let kind = if rel.starts_with("weekly") {
                storage::CopyKind::Weekly
            } else {
                storage::CopyKind::Snapshot
            };
            parts.next();
            kind.includes(parts.as_path(), bytes, max_bytes)
        }
        Some("runs") => rel.extension().is_some_and(|ext| ext == "json"),
        Some("last-check.json") => true,
        Some("quarantine") => {
            storage::CopyKind::Vault.includes(rel, bytes, max_bytes)
                || rel.extension().is_some_and(|ext| ext == "reason")
        }
        _ => false,
    }
}

fn collect(c: &Config, rel: &Path, entries: &mut Vec<(PathBuf, bool)>) -> Result<()> {
    if rel
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(".env"))
    {
        return Ok(());
    }
    let path = c.state.join(rel);
    storage::plain(&path)?;
    let dir = path.is_dir();
    ensure!(
        dir || path.is_file(),
        "일반 파일과 폴더만 이사할 수 있습니다"
    );
    if !dir && !state_file(rel, path.metadata()?.len(), c.max_file_bytes) {
        return Ok(());
    }
    entries.push((rel.to_owned(), dir));
    if dir {
        for entry in fs::read_dir(path)? {
            collect(c, &rel.join(entry?.file_name()), entries)?;
        }
    }
    Ok(())
}

pub fn export(c: &Config, out: &Path, dry: bool) -> Result<Value> {
    let dest = location(out)?;
    ensure!(
        !dest.starts_with(&c.state) && !dest.starts_with(&c.wiki) && !dest.exists(),
        "기존 파일이나 위키·상태 폴더에는 내보낼 수 없습니다"
    );
    let _lock = if dry {
        None
    } else {
        Some(storage::require_lock(c)?)
    };
    ensure!(
        ["current", "pending-edit", "restore-plan.json"]
            .iter()
            .all(|p| !c.state.join(p).exists()),
        "완료하지 않은 회차가 있습니다"
    );
    let mut items = Vec::new();
    let mut inventory = Inventory::default();
    for name in ROOTS {
        if c.state.join(name).exists() {
            collect(c, Path::new(name), &mut items)?;
        }
    }
    if c.state.join("last-check.json").is_file() {
        collect(c, Path::new("last-check.json"), &mut items)?;
    }
    for (rel, dir) in &items {
        inventory.count(rel, *dir);
    }
    if !dry {
        let tmp = dest.with_file_name(format!(".wiki-export-{}", model::nonce()?));
        let file = private(&tmp, false)?.unwrap();
        let result = (|| -> Result<()> {
            let mut tar = tar::Builder::new(file);
            let mut header = tar::Header::new_gnu();
            header.set_size(0);
            header.set_mode(0o600);
            header.set_cksum();
            for (rel, dir) in items {
                let path = c.state.join(&rel);
                if dir {
                    tar.append_dir(rel, path)?;
                } else {
                    tar.append_file(rel, &mut fs::File::open(path)?)?;
                }
            }
            tar.append_data(&mut header, "wiki-state-v1", std::io::empty())?;
            tar.into_inner()?.sync_all()?;
            fs::hard_link(&tmp, &dest)?;
            Ok(())
        })();
        fs::remove_file(tmp)?;
        result?;
    }
    let mut report = inventory.report(out)?;
    report["notice"] = json!(".env는 포함하지 않았습니다. 새 기기의 설정 폴더로 직접 옮기십시오.");
    Ok(report)
}
fn empty(path: &Path) -> Result<()> {
    if path.exists() {
        storage::plain(path)?;
        if !path.is_dir() || fs::read_dir(path)?.next().transpose()?.is_some() {
            return Err(problem("state_dir가 비어 있지 않습니다", Fix::EmptyState));
        }
    }
    Ok(())
}
pub fn import(c: &Config, from: &Path, dry: bool) -> Result<Value> {
    empty(&c.state)?;
    let mut archive = tar::Archive::new(fs::File::open(from)?);
    let parent = c.state.parent().context("상태 폴더의 상위 경로 없음")?;
    let stage = parent.join(format!(".wiki-import-{}", model::nonce()?));
    if !dry {
        fs::create_dir_all(parent)?;
        private(&stage, true)?;
    }
    let result = (|| -> Result<Value> {
        let mut inventory = Inventory::default();
        let mut marker = false;
        let mut names = std::collections::HashSet::new();
        for entry in archive.entries()? {
            let mut e = entry?;
            let rel = e.path()?.into_owned();
            let kind = e.header().entry_type();
            ensure!(!marker, "묶음 종료 표식 뒤에 항목이 있습니다");
            if rel == Path::new("wiki-state-v1") {
                ensure!(kind.is_file() && e.size() == 0, "묶음 표식 오류");
                marker = true;
                continue;
            }
            ensure!(
                kind.is_dir() || kind.is_file(),
                "연결 파일은 가져올 수 없습니다"
            );
            for component in rel.components() {
                let std::path::Component::Normal(s) = component else {
                    bail!("묶음 경로 형식 오류")
                };
                let s = s.to_str().context("묶음 파일 이름 인코딩 오류")?;
                let stem = s.split('.').next().unwrap().to_ascii_uppercase();
                ensure!(
                    !s.contains(['\\', ':'])
                        && !s.ends_with([' ', '.'])
                        && !["CON", "PRN", "NUL", "AUX", "CONIN$", "CONOUT$"]
                            .contains(&stem.as_str())
                        && !((stem.starts_with("COM") || stem.starts_with("LPT"))
                            && stem.len() == 4
                            && stem.as_bytes()[3].is_ascii_digit()),
                    "이사할 수 없는 파일 이름"
                );
            }
            ensure!(
                (ROOTS.iter().any(|p| rel.starts_with(p))
                    || (rel == Path::new("last-check.json") && kind.is_file()))
                    && names.insert(rel.to_string_lossy().to_lowercase()),
                "허용되지 않거나 중복된 묶음 경로"
            );
            inventory.count(&rel, kind.is_dir());
            if dry {
                let size = e.size();
                ensure!(
                    std::io::copy(&mut e, &mut std::io::sink())? == size,
                    "묶음 파일이 잘렸습니다"
                );
            } else {
                let dest = stage.join(&rel);
                if kind.is_dir() {
                    fs::create_dir_all(dest)?;
                } else {
                    fs::create_dir_all(dest.parent().unwrap())?;
                    let size = e.size();
                    ensure!(
                        std::io::copy(&mut e, &mut fs::File::create_new(dest)?)? == size,
                        "묶음 파일이 잘렸습니다"
                    );
                }
            }
        }
        ensure!(marker, "wiki export가 만든 묶음 표식이 없습니다");
        if !dry {
            empty(&c.state)?;
            let existed = c.state.exists();
            if existed {
                fs::remove_dir(&c.state)?;
            }
            if let Err(e) = fs::rename(&stage, &c.state) {
                if existed && !c.state.exists() {
                    fs::create_dir(&c.state)?;
                }
                return Err(e.into());
            }
        }
        inventory.report(from)
    })();
    if !dry && stage.exists() {
        fs::remove_dir_all(stage)?;
    }
    result
}
