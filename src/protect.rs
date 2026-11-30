use super::*;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

#[derive(Subcommand)]
pub enum Action {
    Init,
    Check,
    Accept {
        #[arg(required = true)]
        paths: Vec<String>,
    },
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u8,
    host: String,
    baseline_at: String,
    files: BTreeMap<String, Entry>,
}

#[derive(Default, Serialize, Deserialize)]
struct Entry {
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    held: Option<Held>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Held {
    sha256: String,
    hold: String,
}

fn scope(path: &str) -> bool {
    if (cfg!(windows) && path.contains(['\\', ':']))
        || path.split('/').any(|s| s.is_empty() || s.starts_with('.'))
    {
        return false;
    }
    matches!(path, "index.md" | "log.md" | "SCHEMA.md" | "AGENTS.md")
        || path.starts_with("wiki/")
        || path.starts_with("raw/")
}

fn hash(path: &Path) -> Result<String> {
    let mut digest = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

fn scan(c: &Config, dir: &Path, files: &mut BTreeMap<String, String>) -> Result<()> {
    storage::plain(dir)?;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let rel = path
            .strip_prefix(&c.wiki)?
            .to_str()
            .context("보호 파일에 UTF-8 경로가 필요합니다")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        if !scope(&rel) && rel != "wiki" && rel != "raw" {
            continue;
        }
        storage::plain(&path)?;
        if path.is_dir()
            && (rel.starts_with("wiki/")
                || rel.starts_with("raw/")
                || rel == "wiki"
                || rel == "raw")
        {
            scan(c, &path, files)?;
        } else if scope(&rel) {
            ensure!(
                path.is_file(),
                "보호 범위에 일반 파일이 아닌 경로가 있습니다"
            );
            files.insert(rel, hash(&path)?);
        }
    }
    Ok(())
}

fn blob(root: &Path, digest: &str) -> Result<PathBuf> {
    ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "기준 파일의 지문 형식을 확인하십시오"
    );
    Ok(root.join("blobs").join(&digest[..2]).join(digest))
}

fn store_blob(root: &Path, source: &Path, digest: &str) -> Result<()> {
    let dest = blob(root, digest)?;
    if !dest.try_exists()? {
        fs::create_dir_all(dest.parent().unwrap())?;
        let stage = root.join("blob.part");
        fs::copy(source, &stage)?;
        ensure!(
            hash(&stage)? == digest,
            "기준 생성 중 파일이 바뀌었습니다. 쓰기가 끝나면 다시 실행하십시오"
        );
        storage::install(&stage, &dest)?;
    }
    Ok(())
}

fn save(root: &Path, m: &Manifest) -> Result<()> {
    storage::write_json(&root.join("manifest.json"), m)
}

fn load(root: &Path) -> Result<Manifest> {
    let m: Manifest = serde_json::from_slice(
        &fs::read(root.join("manifest.json"))
            .context("보호 기준이 없습니다. wiki protect init으로 기준을 만드십시오")?,
    )?;
    ensure!(
        m.version == 1 && m.host == service::host()?,
        "다른 기기 또는 다른 버전의 기준입니다. 담당 넘기기 절차로 기준을 새로 만드십시오"
    );
    for (path, entry) in &m.files {
        ensure!(scope(path), "기준에 범위 밖 경로가 있습니다");
        if let Some(d) = &entry.sha256 {
            blob(root, d)?;
        }
        if let Some(h) = &entry.held {
            let (dir, name) = h.hold.rsplit_once('/').context("보류 경로 오류")?;
            ensure!(
                matches!(dir, "inbox/보류" | "inbox/보류/비공개") && catalog::held_name(name),
                "기준의 보류 경로를 확인하십시오"
            );
        }
    }
    Ok(m)
}

fn event(root: &Path, value: &Value) -> Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("events.jsonl"))?
        .write_all(&line)?;
    Ok(())
}

pub fn command(c: &Config, action: Action, dry: bool) -> Result<Value> {
    service::check(c, true)?;
    let _locks = if dry {
        None
    } else {
        Some((storage::require_lock(c)?, librarian::queue_lock(c)?))
    };
    let root = c.state.join("protect");
    if matches!(action, Action::Check) {
        return check(c, &root, dry);
    }
    let init = matches!(action, Action::Init);
    let mut m = if init {
        ensure!(
            !root.join("manifest.json").try_exists()?,
            "이미 보호 기준이 있습니다. 개별 경로는 accept로 인정하십시오"
        );
        Manifest {
            version: 1,
            host: service::host()?,
            baseline_at: kst().to_rfc3339(),
            files: BTreeMap::new(),
        }
    } else {
        load(&root)?
    };
    let mut disk = BTreeMap::new();
    scan(c, &c.wiki, &mut disk)?;
    let paths: BTreeSet<String> = match action {
        Action::Accept { paths } => paths.into_iter().collect(),
        _ => disk.keys().cloned().collect(),
    };
    let mut changes = Vec::new();
    for path in &paths {
        ensure!(
            scope(path) && !c.wiki.join(path).is_dir(),
            "보호 범위의 파일 경로만 인정할 수 있습니다"
        );
    }
    for path in paths {
        let before = m.files.remove(&path).and_then(|e| e.sha256);
        let after = disk.get(&path);
        if let Some(d) = after {
            if !dry {
                store_blob(&root, &c.wiki.join(&path), d)?;
            }
            m.files.insert(
                path.clone(),
                Entry {
                    sha256: Some(d.clone()),
                    held: None,
                },
            );
        }
        if !init {
            changes.push(json!({"kind":"인정","path":path,"time":kst().to_rfc3339(),"before":before,"after":after}));
        }
    }
    if !dry {
        fs::create_dir_all(&root)?;
        save(&root, &m)?;
        prune_blobs(&root, &m)?;
        for change in &changes {
            event(&root, change)?;
        }
    }
    Ok(json!({"changes":changes,"files":m.files.len(),"dry_run":dry}))
}

fn prune_blobs(root: &Path, m: &Manifest) -> Result<()> {
    let blobs = root.join("blobs");
    if blobs.try_exists()? {
        let used: BTreeSet<_> = m
            .files
            .values()
            .filter_map(|e| e.sha256.as_deref())
            .collect();
        for file in storage::files(&blobs)? {
            if !used.contains(
                file.file_name()
                    .unwrap()
                    .to_str()
                    .context("blob 이름 오류")?,
            ) {
                fs::remove_file(file)?;
            }
        }
    }
    Ok(())
}

pub fn verify<'a>(c: &Config, paths: impl Iterator<Item = &'a str>) -> Result<()> {
    let root = c.state.join("protect");
    if !root.join("manifest.json").try_exists()? {
        return Ok(());
    }
    let manifest = load(&root)?;
    for path in paths.filter(|p| scope(p)) {
        let file = c.wiki.join(path);
        catalog::plain_path(&c.wiki, &file)?;
        let disk = if file.try_exists()? {
            Some(hash(&file)?)
        } else {
            None
        };
        if manifest.files.get(path).and_then(|e| e.sha256.as_ref()) != disk.as_ref() {
            return Err(remedy::problem(
                format!("보호 기준과 다른 파일입니다: {path}"),
                Fix::ExternalEdit,
            ));
        }
    }
    Ok(())
}

pub fn update(
    c: &Config,
    after: &BTreeMap<String, Option<String>>,
    routes: &[(String, String)],
) -> Result<()> {
    let root = c.state.join("protect");
    if !root.join("manifest.json").try_exists()? {
        return Ok(());
    }
    let mut manifest = load(&root)?;
    let mut updates = after.clone();
    for endpoint in routes.iter().flat_map(|(a, b)| [a, b]).filter(|p| scope(p)) {
        let group = attachments::group(Path::new(endpoint));
        let directory = c.wiki.join(&group);
        catalog::plain_path(&c.wiki, &directory)?;
        manifest
            .files
            .retain(|p, _| !Path::new(p).starts_with(&group));
        if directory.try_exists()? {
            let mut files = BTreeMap::new();
            scan(c, &directory, &mut files)?;
            updates.extend(files.into_iter().map(|(p, d)| (p, Some(d))));
        }
    }
    for (path, digest) in updates.into_iter().filter(|(p, _)| scope(p)) {
        if let Some(d) = digest {
            store_blob(&root, &c.wiki.join(&path), &d)?;
            manifest.files.insert(
                path,
                Entry {
                    sha256: Some(d),
                    held: None,
                },
            );
        } else {
            manifest.files.remove(&path);
        }
    }
    save(&root, &manifest)?;
    prune_blobs(&root, &manifest)
}

pub fn if_enabled(c: &Config) -> Result<()> {
    let root = c.state.join("protect");
    if root.join("manifest.json").try_exists()? {
        check(c, &root, false)?;
    }
    Ok(())
}

fn signature(c: &Config, path: &str) -> Result<Option<(u64, SystemTime)>> {
    let p = c.wiki.join(path);
    catalog::plain_path(&c.wiki, &p)?;
    match fs::metadata(p) {
        Ok(m) => Ok(Some((m.len(), m.modified()?))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

struct Change {
    path: String,
    new_path: Option<String>,
    kind: &'static str,
}

fn classify(
    m: &Manifest,
    disk: &BTreeMap<String, String>,
    stable: &BTreeSet<String>,
) -> Vec<Vec<Change>> {
    let mut removed = BTreeMap::<&str, Vec<&String>>::new();
    let mut added = BTreeMap::<&str, Vec<&String>>::new();
    let mut groups = Vec::new();
    for path in stable {
        match (
            m.files.get(path).and_then(|e| e.sha256.as_deref()),
            disk.get(path),
        ) {
            (Some(d), None) => removed.entry(d).or_default().push(path),
            (None, Some(d)) => added.entry(d).or_default().push(path),
            (Some(_), Some(_)) => groups.push(vec![Change {
                path: path.clone(),
                new_path: None,
                kind: "수정",
            }]),
            _ => (),
        }
    }
    let mut structure = Vec::new();
    for (digest, paths) in removed {
        let renamed = paths.len() == 1 && added.get(digest).is_some_and(|v| v.len() == 1);
        for path in paths {
            let new_path = if renamed {
                Some(added.remove(digest).unwrap()[0].clone())
            } else {
                None
            };
            structure.push(Change {
                path: path.clone(),
                kind: if renamed { "이름 바꿈" } else { "삭제" },
                new_path,
            });
        }
    }
    for path in added.into_values().flatten() {
        groups.push(vec![Change {
            path: path.clone(),
            new_path: None,
            kind: "새 파일",
        }]);
    }
    if !structure.is_empty() {
        groups.push(structure);
    }
    groups
}

fn install_bytes(c: &Config, root: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    catalog::plain_path(&c.wiki, path)?;
    fs::create_dir_all(path.parent().unwrap())?;
    let stage = root.join("install.part");
    fs::write(&stage, bytes)?;
    storage::install(&stage, path)
}

fn publish(
    c: &Config,
    root: &Path,
    target: &Path,
    group: &[Change],
    disk: &BTreeMap<String, String>,
    m: &Manifest,
    title: &str,
) -> Result<()> {
    let first = &group[0];
    let structure = matches!(first.kind, "삭제" | "이름 바꿈");
    let now = kst();
    let mut header = json!({"제목":title,"날짜":now.date_naive().to_string(),"호스트":m.host,"근거":format!("외부 수정 감지 (서버 지문 대조, {})",now.to_rfc3339()),"출처 구분":"외부 수정","대상":first.path,"수정 종류":if structure {"구조 변경"} else {first.kind}});
    let (reason, body, attachment) = if structure {
        let renamed = group.iter().filter(|g| g.new_path.is_some()).count();
        let mut table = String::from("| 종류 | 경로 | 새 경로 |\n|---|---|---|\n");
        for g in group {
            table.push_str(&format!(
                "| {} | {} | {} |\n",
                g.kind,
                g.path,
                g.new_path.as_deref().unwrap_or("")
            ));
        }
        (
            format!("삭제 {}건, 이름 바꿈 {renamed}건", group.len() - renamed),
            table,
            None,
        )
    } else {
        let source = c.wiki.join(&first.path);
        let staged = root.join("external.part");
        fs::copy(&source, &staged)?;
        ensure!(
            hash(&staged)? == disk[&first.path],
            "보류 중 파일이 바뀌었습니다. 다음 대조에서 확인하십시오"
        );
        header["고친 판 지문"] = json!(format!("sha256:{}", disk[&first.path]));
        if let Some(d) = &m.files[&first.path].sha256 {
            header["사서 판 지문"] = json!(format!("sha256:{d}"));
        }
        let reason = format!("{} · {}", first.kind, first.path);
        let text = if storage::text_file(&source)? {
            String::from_utf8(fs::read(&staged)?).ok()
        } else {
            None
        };
        if let Some(body) = text {
            fs::remove_file(&staged)?;
            (reason, body, None)
        } else {
            let name = source.file_name().unwrap();
            header["첨부"] = json!([name.to_str()]);
            (
                reason,
                "고친 판을 첨부했습니다.".into(),
                Some((attachments::group(target).join(name), staged)),
            )
        }
    };
    install_bytes(
        c,
        root,
        &target.with_added_extension("reason"),
        format!("외부 수정 · {reason}").as_bytes(),
    )?;
    if let Some((asset, stage)) = attachment {
        catalog::plain_path(&c.wiki, &asset)?;
        fs::create_dir_all(asset.parent().unwrap())?;
        storage::install(&stage, &asset)?;
    }
    install_bytes(
        c,
        root,
        target,
        format!("---\n{}---\n{body}", serde_yaml::to_string(&header)?).as_bytes(),
    )?;
    Ok(())
}

fn check(c: &Config, root: &Path, dry: bool) -> Result<Value> {
    let mut m = load(root)?;
    let (captured, groups) = storage::current_paths(c)?;
    let excluded = |path: &str| {
        captured.contains(path) || groups.iter().any(|g| Path::new(path).starts_with(g))
    };
    let mut disk = BTreeMap::new();
    scan(c, &c.wiki, &mut disk)?;
    if !dry {
        let restored: Vec<_> = m
            .files
            .iter()
            .filter(|(path, entry)| {
                !excluded(path) && entry.held.is_some() && entry.sha256.as_ref() == disk.get(*path)
            })
            .map(|(path, _)| path.clone())
            .collect();
        if !restored.is_empty() {
            for path in restored {
                if disk.contains_key(&path) {
                    m.files.get_mut(&path).unwrap().held = None;
                } else {
                    m.files.remove(&path);
                }
            }
            save(root, &m)?;
        }
    }
    let paths: BTreeSet<_> = disk.keys().chain(m.files.keys()).collect();
    let mut candidates = BTreeMap::new();
    for path in paths {
        if !excluded(path) && disk.get(path) != m.files.get(path).and_then(|e| e.sha256.as_ref()) {
            candidates.insert(path.clone(), signature(c, path)?);
        }
    }
    if !candidates.is_empty() {
        std::thread::sleep(service::STABLE);
    }
    let mut stable = BTreeSet::new();
    for (path, first) in candidates {
        if signature(c, &path)? == first
            && first.is_some() == disk.contains_key(&path)
            && (!disk.contains_key(&path) || hash(&c.wiki.join(&path))? == disk[&path])
        {
            stable.insert(path);
        }
    }
    let mut changes = Vec::new();
    for group in classify(&m, &disk, &stable) {
        let first = &group[0];
        let structure = matches!(first.kind, "삭제" | "이름 바꿈");
        let doc = if structure {
            "구조 변경"
        } else {
            Path::new(&first.path)
                .file_stem()
                .unwrap()
                .to_str()
                .context("파일 이름 오류")?
        };
        let now = kst();
        let title = format!("외부 수정 {doc}");
        let prefix = format!("{}-{}-", now.format("%Y%m%d-%H%M%S%9f"), m.host);
        static INVALID: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r#"\.{2,}|[\\/:*?"<>|\p{Cc}]"#).unwrap());
        let stem = INVALID.replace_all(&title, "_");
        let mut name: String = format!("{prefix}{stem}").chars().take(117).collect();
        while name.len() > 245 {
            name.pop();
        }
        let name = format!("{}.md", name.trim_end_matches(['.', ' ']));
        let paths: Vec<_> = group
            .iter()
            .flat_map(|g| std::iter::once(&g.path).chain(g.new_path.as_ref()))
            .collect();
        let private = paths.iter().any(|p| c.denies_body(p));
        let folder = if private {
            "inbox/보류/비공개"
        } else {
            "inbox/보류"
        };
        let held = paths
            .iter()
            .map(|p| {
                m.files
                    .get(*p)
                    .and_then(|e| e.held.as_ref())
                    .filter(|h| h.sha256 == disk.get(*p).map_or("삭제", String::as_str))
            })
            .collect::<Option<Vec<_>>>();
        let previous = held
            .filter(|v| {
                v.iter().all(|h| h.hold == v[0].hold)
                    && Path::new(&v[0].hold).parent() == Some(Path::new(folder))
            })
            .map(|v| v[0].hold.clone());
        let hold = previous
            .clone()
            .unwrap_or_else(|| format!("{folder}/{name}"));
        let target = c.wiki.join(&hold);
        catalog::plain_path(&c.wiki, &target)?;
        if !dry {
            ensure!(
                previous.is_some() || !target.try_exists()?,
                "같은 이름의 보류가 이미 있습니다. 보류 폴더를 확인하십시오"
            );
            for p in &paths {
                m.files.entry((*p).clone()).or_default().held = Some(Held {
                    sha256: disk.get(*p).cloned().unwrap_or_else(|| "삭제".into()),
                    hold: hold.clone(),
                });
            }
            save(root, &m)?;
            if !target.try_exists()? {
                publish(c, root, &target, &group, &disk, &m, &title)?;
            }
        }
        for g in group {
            let before = m.files.get(&g.path).and_then(|e| e.sha256.clone());
            let change = json!({"time":now.to_rfc3339(),"kind":g.kind,"path":g.path,"new_path":g.new_path,"before":before,"after":disk.get(g.new_path.as_ref().unwrap_or(&g.path)),"hold":hold,"reverted":!dry});
            if !dry {
                for path in std::iter::once(&g.path).chain(g.new_path.as_ref()) {
                    let dest = c.wiki.join(path);
                    catalog::plain_path(&c.wiki, &dest)?;
                    let current = if dest.try_exists()? {
                        Some(hash(&dest)?)
                    } else {
                        None
                    };
                    ensure!(
                        current.as_ref() == disk.get(path),
                        "되돌리기 전에 파일이 바뀌었습니다. 다음 대조에서 확인하십시오"
                    );
                    if let Some(d) = &m.files[path].sha256 {
                        let stage = root.join("restore.part");
                        fs::copy(blob(root, d)?, &stage)?;
                        ensure!(
                            hash(&stage)? == *d,
                            "사서 판 사본의 지문이 다릅니다. 상태 폴더를 확인하십시오"
                        );
                        fs::create_dir_all(dest.parent().unwrap())?;
                        storage::install(&stage, &dest)?;
                        m.files.get_mut(path).unwrap().held = None;
                    } else {
                        fs::remove_file(dest)?;
                        m.files.remove(path);
                    }
                }
                save(root, &m)?;
                event(root, &change)?;
            }
            changes.push(change);
        }
    }
    Ok(json!({"changes":changes,"files":disk.len(),"dry_run":dry}))
}
