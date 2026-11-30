use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::process::{Command, Stdio};

pub fn plain(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    ensure!(!m.is_symlink(), "연결 경로를 처리할 수 없습니다");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            m.file_attributes() & 1024 == 0,
            "재분석 지점은 처리할 수 없습니다"
        );
    }
    Ok(())
}

pub fn files(dir: &Path) -> Result<Vec<PathBuf>> {
    plain(dir)?;
    let mut paths = fs::read_dir(dir)?
        .map(|r| r.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort();
    let mut all = Vec::new();
    for p in paths {
        plain(&p)?;
        if p.is_dir() {
            all.extend(files(&p)?);
        } else {
            all.push(p);
        }
    }
    Ok(all)
}

fn text_name(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("txt"))
}

pub fn text_file(path: &Path) -> Result<bool> {
    if !text_name(path) {
        return Ok(false);
    }
    let meta = path.metadata()?;
    Ok(meta.is_file())
}

#[derive(Clone, Copy)]
pub enum CopyKind {
    Vault,
    Weekly,
    Snapshot,
    Attachment,
}

impl CopyKind {
    pub fn includes(self, rel: &Path, bytes: u64, max_bytes: u64) -> bool {
        if rel.iter().any(|name| name.eq_ignore_ascii_case(".env")) {
            return false;
        }
        if matches!(self, Self::Snapshot) && rel == Path::new("delta.json") {
            return true;
        }
        let vault_rel = if matches!(self, Self::Snapshot) {
            rel.strip_prefix("before").unwrap_or(rel)
        } else {
            rel
        };
        if vault_rel.starts_with("inbox/보류") && rel.extension().is_some_and(|ext| ext == "reason")
        {
            return bytes <= max_bytes;
        }
        let group = vault_rel
            .parent()
            .and_then(Path::parent)
            .is_some_and(|p| p.ends_with("첨부"))
            && (vault_rel.starts_with("inbox")
                || vault_rel.starts_with("raw")
                || vault_rel.starts_with("quarantine"));
        if matches!(self, Self::Attachment) || group {
            bytes <= max_bytes
        } else {
            text_name(rel)
        }
    }
}

fn copy_filtered(
    c: &Config,
    src: &Path,
    dst: &Path,
    rel: &Path,
    kind: CopyKind,
    remote: bool,
) -> Result<()> {
    plain(src)?;
    fs::create_dir(dst)?;
    for item in fs::read_dir(src)? {
        let entry = item?;
        let path = entry.path();
        let target = dst.join(entry.file_name());
        let rel = rel.join(entry.file_name());
        let vault_path = match kind {
            CopyKind::Snapshot => rel.strip_prefix("before").ok(),
            CopyKind::Attachment => Some(path.strip_prefix(&c.wiki)?),
            _ => Some(rel.as_path()),
        };
        if remote && vault_path.is_some_and(|p| c.private_path(p)) {
            continue;
        }
        plain(&path)?;
        let meta = entry.metadata()?;
        if entry.file_name().eq_ignore_ascii_case(".env") {
            continue;
        }
        if meta.is_dir() {
            if matches!(kind, CopyKind::Weekly)
                && (rel.starts_with("inbox") || rel.starts_with("raw"))
                && rel.ends_with("첨부")
            {
                continue;
            }
            copy_filtered(c, &path, &target, &rel, kind, remote)?;
        } else if !meta.is_file() || !kind.includes(&rel, meta.len(), c.max_file_bytes) {
            continue;
        } else if remote && matches!(kind, CopyKind::Snapshot) && rel == Path::new("delta.json") {
            let mut delta: Delta = read_json(&path)?;
            delta.before.retain(|p, _| !c.private_path(Path::new(p)));
            delta.after.retain(|p, _| !c.private_path(Path::new(p)));
            delta
                .routes
                .retain(|(a, b)| !c.private_path(Path::new(a)) && !c.private_path(Path::new(b)));
            write_json(&target, &delta)?;
        } else if matches!(kind, CopyKind::Weekly) && rel.starts_with("inbox") {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.')
                || sensitive(&name).is_some()
                || remote && !rel.starts_with("inbox/보류")
            {
                continue;
            }
            let bytes = fs::read(&path)?;
            let text = String::from_utf8_lossy(&bytes);
            if sensitive(&text).is_none() && !(remote && catalog::marked(&text, "private")) {
                fs::write(target, bytes)?;
            }
        } else {
            fs::copy(path, target)?;
        }
    }
    Ok(())
}

pub fn require_lock(c: &Config) -> Result<fs::File> {
    lock(c)?.ok_or_else(|| problem("다른 작업이 실행 중입니다", Fix::Busy))
}

pub fn lock(c: &Config) -> Result<Option<fs::File>> {
    fs::create_dir_all(&c.state)?;
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(c.state.join("lock"))?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn snapshots(c: &Config) -> Result<Vec<u64>> {
    let dir = c.state.join("snapshots");
    if !dir.exists() {
        return Ok(vec![]);
    }
    let mut ids = Vec::new();
    for e in fs::read_dir(dir)? {
        let e = e?;
        if e.file_type()?.is_dir()
            && let Ok(id) = e.file_name().to_string_lossy().parse()
        {
            ids.push(id);
        }
    }
    ids.sort();
    Ok(ids)
}

#[derive(Default, Serialize, Deserialize)]
struct Delta {
    before: BTreeMap<String, bool>,
    #[serde(default)]
    after: BTreeMap<String, Option<String>>,
    routes: Vec<(String, String)>,
    id: u64,
    destination: String,
    #[serde(default)]
    restoring: bool,
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
pub fn write_json(path: &Path, v: &impl Serialize) -> Result<()> {
    let tmp = path.with_extension("part");
    fs::write(&tmp, serde_json::to_vec(v)?)?;
    fs::rename(tmp, path)?;
    Ok(())
}

fn backup(c: &Config, src: &Path, key: &str, remove: bool, kind: CopyKind) -> Result<()> {
    if c.remote.is_empty() {
        return Ok(());
    }
    let local = Path::new(&c.remote);
    if local.is_absolute() {
        ensure!(
            !local
                .components()
                .any(|x| x == std::path::Component::ParentDir),
            "백업 경로에 상위 이동이 있습니다"
        );
        let ancestor = local
            .ancestors()
            .find(|p| p.exists())
            .context("백업 경로 오류")?;
        let root = ancestor.canonicalize()?.join(local.strip_prefix(ancestor)?);
        ensure!(
            [&c.wiki, &c.state]
                .iter()
                .all(|p| !root.starts_with(p) && !p.starts_with(&root)),
            "백업 경로가 겹칩니다"
        );
        let dst = root.join(key);
        if remove {
            if dst.exists() {
                fs::remove_dir_all(dst)?;
            }
            return Ok(());
        }
        if dst.exists() {
            return Ok(());
        }
        fs::create_dir_all(dst.parent().unwrap())?;
        let stage = dst.with_file_name(format!(".upload-{}", kst().timestamp_nanos_opt().unwrap()));
        copy_filtered(c, src, &stage, Path::new(""), kind, true)?;
        fs::rename(stage, dst)?;
    } else {
        let (remote, folder) = c
            .remote
            .split_once(':')
            .context("전용 백업 폴더가 필요합니다")?;
        ensure!(
            !remote.is_empty()
                && remote
                    .chars()
                    .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_'))
                && folder.split('/').all(valid_name),
            "전용 백업 경로 오류"
        );
        let mut cmd = Command::new("rclone");
        if remove {
            cmd.arg("purge");
        } else {
            let stage = c.state.join(format!(".upload-{}", model::nonce()?));
            let result = (|| -> Result<()> {
                copy_filtered(c, src, &stage, Path::new(""), kind, true)?;
                ensure!(
                    cmd.arg("copy")
                        .arg("--immutable")
                        .arg(&stage)
                        .arg(format!("{}/{key}", c.remote))
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()?
                        .success(),
                    "백업 처리 실패"
                );
                Ok(())
            })();
            if stage.exists() {
                fs::remove_dir_all(stage)?;
            }
            return result;
        }
        ensure!(
            cmd.arg(format!("{}/{key}", c.remote))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?
                .success(),
            "백업 처리 실패"
        );
    }
    Ok(())
}

fn weekly(c: &Config) -> Result<()> {
    let week = kst().format("%G-W%V").to_string();
    let dir = c.state.join("weekly").join(&week);
    if !dir.exists() {
        fs::create_dir_all(dir.parent().unwrap())?;
        let tmp = c.state.join("weekly-preparing");
        if tmp.exists() {
            fs::remove_dir_all(&tmp)?;
        }
        copy_filtered(c, &c.wiki, &tmp, Path::new(""), CopyKind::Weekly, false)?;
        fs::rename(tmp, &dir)?;
    }
    if c.remote.is_empty() {
        return Ok(());
    }
    let receipt = c.state.join("weekly-uploaded");
    if fs::read_to_string(&receipt).ok().as_deref() != Some(&week) {
        backup(c, &dir, &format!("weekly/{week}"), false, CopyKind::Weekly)?;
        fs::write(receipt, week)?;
    }
    Ok(())
}

fn capture(c: &Config, paths: &[&str], routes: &[(String, String)]) -> Result<()> {
    let stage = c.state.join("current");
    fs::create_dir_all(&stage)?;
    let path = stage.join("delta.json");
    let mut delta: Delta = if path.exists() {
        read_json(&path)?
    } else {
        weekly(c)?;
        Delta {
            destination: c.remote.clone(),
            restoring: c.state.join("restore-plan.json").exists(),
            id: snapshots(c)?.last().copied().unwrap_or(0) + 1,
            ..Default::default()
        }
    };
    protect::verify(
        c,
        paths
            .iter()
            .copied()
            .filter(|p| !delta.before.contains_key(*p)),
    )?;
    for &rel in paths {
        if delta.before.contains_key(rel) {
            continue;
        }
        let src = checked(c, rel)?;
        let exists = src.is_file();
        if exists {
            ensure!(
                text_file(&src)?,
                "회차 사본 대상이 글 파일이 아닙니다: {rel}"
            );
            let dst = stage.join("before").join(rel);
            fs::create_dir_all(dst.parent().unwrap())?;
            fs::copy(src, dst)?;
        }
        delta.before.insert(rel.to_owned(), exists);
    }
    if !delta.routes.ends_with(routes) {
        delta.routes.extend_from_slice(routes);
    }
    write_json(&path, &delta)
}

fn checked(c: &Config, rel: &str) -> Result<PathBuf> {
    ensure!(
        rel == "index.md"
            || rel == "log.md"
            || rel.starts_with("wiki/")
            || rel.starts_with("raw/")
            || rel.starts_with("inbox/보류/"),
        "복원 범위 밖의 파일입니다"
    );
    ensure!(
        !rel.contains(['\\', ':'])
            && rel
                .split('/')
                .all(|p| !p.is_empty() && p != "." && p != ".."),
        "잘못된 상대 경로입니다"
    );
    let mut p = c.wiki.clone();
    for name in rel.split('/') {
        p.push(name);
        match fs::symlink_metadata(&p) {
            Ok(_) => plain(&p)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(p)
}

pub fn before_edit<'a>(c: &Config, mut targets: Vec<&'a str>, raw: Option<&'a str>) -> Result<()> {
    let Some(raw) = raw else {
        return capture(c, &targets, &[]);
    };
    let held = format!(
        "inbox/보류/{}{}",
        if c.private_path(Path::new(raw)) {
            format!("{PRIVATE_DIR}/")
        } else {
            String::new()
        },
        raw.rsplit('/').next().unwrap()
    );
    targets.extend([raw, "index.md", "log.md"]);
    capture(c, &targets, &[(raw.into(), held)])
}

pub fn current_paths(c: &Config) -> Result<(BTreeSet<String>, Vec<PathBuf>)> {
    let path = c.state.join("current/delta.json");
    if !path.try_exists()? {
        return Ok(Default::default());
    }
    let delta: Delta = read_json(&path)?;
    let mut paths: BTreeSet<_> = delta.before.into_keys().collect();
    let mut groups = Vec::new();
    for endpoint in delta.routes.into_iter().flat_map(|(a, b)| [a, b]) {
        checked(c, &endpoint)?;
        groups.push(attachments::group(Path::new(&endpoint)));
        paths.insert(endpoint);
    }
    Ok((paths, groups))
}

pub fn interrupted_round(c: &Config) -> Result<Option<Vec<String>>> {
    let path = c.state.join("current/delta.json");
    if !path.exists() {
        return Ok(None);
    }
    let delta: Delta = read_json(&path)?;
    Ok(Some(if delta.restoring {
        vec![]
    } else {
        delta.routes.into_iter().map(|(raw, _)| raw).collect()
    }))
}

pub fn upload_assets(c: &Config, path: &Path) -> Result<()> {
    let dir = attachments::group(path);
    if dir.exists() && !c.private_path(path.strip_prefix(&c.wiki)?) {
        backup(
            c,
            &dir,
            &format!(
                "attachments/{}",
                path.file_name().unwrap().to_string_lossy()
            ),
            false,
            CopyKind::Attachment,
        )?;
    }
    Ok(())
}

fn digest(path: &Path) -> Result<Option<String>> {
    use sha2::{Digest, Sha256};
    if !path.exists() {
        return Ok(None);
    }
    ensure!(text_file(path)?, "회차 파일이 글 문서가 아닙니다");
    let mut hash = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(Some(format!("{:x}", hash.finalize())))
}

pub fn seal(c: &Config) -> Result<Option<u64>> {
    let current = c.state.join("current");
    let manifest = current.join("delta.json");
    if !manifest.exists() {
        return Ok(None);
    }
    let mut d: Delta = read_json(&manifest)?;
    let id = d.id;
    if d.after.is_empty() {
        for rel in d
            .before
            .keys()
            .chain(d.routes.iter().flat_map(|(a, b)| [a, b]))
        {
            d.after.insert(rel.clone(), digest(&checked(c, rel)?)?);
        }
        write_json(&manifest, &d)?;
    }
    protect::update(c, &d.after, &d.routes)?;
    let ids = snapshots(c)?;
    ensure!(
        d.destination == c.remote,
        "진행 중인 회차의 백업 위치가 바뀌었습니다"
    );
    backup(c, &current, &id.to_string(), false, CopyKind::Snapshot)?;
    let root = c.state.join("snapshots");
    fs::create_dir_all(&root)?;
    fs::rename(current, root.join(id.to_string()))?;
    for old in ids
        .iter()
        .filter(|i| root.join(i.to_string()).join("delta.json").is_file())
        .rev()
        .skip(29)
    {
        let expired = root.join(old.to_string());
        let owner: Delta = read_json(&expired.join("delta.json"))?;
        if owner.destination == c.remote {
            backup(c, &root, &old.to_string(), true, CopyKind::Snapshot)?;
        }
        fs::remove_dir_all(expired)?;
    }
    Ok(Some(id))
}

fn move_route(c: &Config, from: &str, to: &str) -> Result<()> {
    let src = checked(c, from)?;
    let dst = checked(c, to)?;
    fs::create_dir_all(dst.parent().unwrap())?;
    if src.exists() {
        ensure!(!dst.exists(), "되돌림 목적지에 다른 메모가 있습니다");
        attachments::transfer(&src, &dst, c.max_file_bytes)?;
        fs::rename(&src, &dst)?;
    } else {
        ensure!(dst.exists(), "되돌릴 메모가 사라졌습니다");
    }
    if to.starts_with("inbox/") {
        fs::write(dst.with_added_extension("reason"), "되돌림")?;
    }
    if from.starts_with("inbox/") && src.with_added_extension("reason").exists() {
        fs::remove_file(src.with_added_extension("reason"))?;
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct RestorePlan {
    ids: Vec<u64>,
    step: usize,
}

pub fn resume_restore(c: &Config) -> Result<()> {
    let planfile = c.state.join("restore-plan.json");
    if !planfile.exists() {
        return Ok(());
    }
    let mut plan: RestorePlan = read_json(&planfile)?;
    if plan.step == 0 && !c.state.join("current/delta.json").exists() {
        let mut paths = std::collections::BTreeSet::new();
        let mut inverse = vec![];
        for id in &plan.ids {
            let delta: Delta = read_json(&c.state.join(format!("snapshots/{id}/delta.json")))?;
            paths.extend(delta.before.into_keys());
            inverse.extend(delta.routes.into_iter().rev().map(|(a, b)| (b, a)));
        }
        capture(
            c,
            &paths.iter().map(String::as_str).collect::<Vec<_>>(),
            &inverse,
        )?;
    }
    while plan.step < plan.ids.len() {
        let dir = c
            .state
            .join("snapshots")
            .join(plan.ids[plan.step].to_string());
        let d: Delta = read_json(&dir.join("delta.json"))?;
        for (from, to) in d.routes.iter().rev() {
            move_route(c, from, to)?;
        }
        for (rel, exists) in &d.before {
            let path = checked(c, rel)?;
            if *exists {
                fs::create_dir_all(path.parent().unwrap())?;
                let stage = c.state.join("restore-file.part");
                fs::copy(dir.join("before").join(rel), &stage)?;
                install(&stage, &path)?;
            } else if path.exists() {
                fs::remove_file(path)?;
            }
        }
        plan.step += 1;
        write_json(&planfile, &plan)?;
    }
    fs::remove_file(planfile)?;
    Ok(())
}

pub fn install(stage: &Path, target: &Path) -> Result<()> {
    match fs::rename(stage, target) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            let part = target.with_file_name(format!(
                ".restore-{}.part",
                kst().timestamp_nanos_opt().unwrap()
            ));
            fs::copy(stage, &part)?;
            fs::rename(part, target)?;
            fs::remove_file(stage)?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

pub fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide = |p: &Path| {
            p.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        };
        let (from, to) = (wide(from), wide(to));
        if unsafe {
            windows_sys::Win32::Storage::FileSystem::MoveFileExW(from.as_ptr(), to.as_ptr(), 0)
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
        let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
        if unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        } == -1
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "이 운영체제에서는 덮어쓰기 없는 이름 변경을 지원하지 않습니다",
        ))
    }
}

pub fn restore(c: &Config, n: usize, dry: bool) -> Result<Value> {
    ensure!(n > 0, "회차는 1 이상이어야 합니다");
    let _lock = require_lock(c)?;
    let _queue_lock = librarian::queue_lock(c)?;
    service::owner(c, dry)?;
    if !dry {
        resume_restore(c)?;
        librarian::finish_edit(c)?;
        librarian::finish_requeue(c)?;
        seal(c)?;
    }
    let ids = snapshots(c)?.into_iter().rev().take(n).collect::<Vec<_>>();
    ensure!(ids.len() == n, "요청한 회차의 사본이 없습니다");
    let mut routes = vec![];
    let mut paths = std::collections::BTreeSet::new();
    let mut expected = BTreeMap::new();
    for id in &ids {
        let file = c.state.join(format!("snapshots/{id}/delta.json"));
        ensure!(
            file.exists(),
            "이 회차는 파일별 복원을 지원하기 전 전체 사본입니다"
        );
        let d: Delta = read_json(&file)?;
        for (rel, exists) in &d.before {
            if *exists {
                let source = file.parent().unwrap().join("before").join(rel);
                checked(c, rel)?;
                ensure!(
                    text_file(&source)?,
                    "복원에 필요한 글 사본을 찾을 수 없습니다: {rel}"
                );
            }
        }
        paths.extend(d.before.into_keys());
        for (path, hash) in d.after {
            expected.entry(path).or_insert(hash);
        }
        routes.extend(d.routes.into_iter().rev());
    }
    for (rel, expected_hash) in expected {
        ensure!(
            digest(&checked(c, &rel)?)? == expected_hash,
            "회차 뒤에 다른 변경이 생긴 파일입니다: {rel}"
        );
    }
    let result = json!({"restored_runs":ids,"returned_to_hold":routes.iter().filter(|(_,to)|to.starts_with("inbox/")).map(|(_,to)|to).collect::<Vec<_>>(),"changed_files":paths.len(),"dry_run":dry});
    if dry {
        return Ok(result);
    }
    let mut locations = BTreeMap::new();
    for (from, to) in &routes {
        let available = *locations
            .entry(from.clone())
            .or_insert(checked(c, from)?.is_file());
        let occupied = *locations
            .entry(to.clone())
            .or_insert(checked(c, to)?.exists());
        ensure!(
            available && !occupied,
            "되돌릴 메모가 옮겨졌거나 목적지가 이미 사용 중입니다"
        );
        locations.insert(from.clone(), false);
        locations.insert(to.clone(), true);
    }
    write_json(
        &c.state.join("restore-plan.json"),
        &RestorePlan { ids, step: 0 },
    )?;
    resume_restore(c)?;
    seal(c)?;
    librarian::refresh_status(c)?;
    Ok(result)
}
