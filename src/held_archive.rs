use super::*;

const HELD: &str = "inbox/보류";
const ATTACHMENTS: &str = "첨부";

fn archive_root(c: &Config) -> PathBuf {
    c.state.join("held-archive")
}

fn move_path(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    ensure!(
        !to.exists(),
        "옮길 곳 {}가 이미 있습니다. 보관 폴더를 확인하십시오",
        to.display()
    );
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_tree(from, to)?;
    if from.is_dir() {
        fs::remove_dir_all(from)?;
    } else {
        fs::remove_file(from)?;
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        fs::copy(from, to)?;
    }
    Ok(())
}

fn members(held: &Path, name: &str) -> Vec<String> {
    let mut list = vec![format!("{HELD}/{name}")];
    if held.join(name).with_added_extension("reason").is_file() {
        list.push(format!("{HELD}/{name}.reason"));
    }
    if held.join(ATTACHMENTS).join(name).is_dir() {
        list.push(format!("{HELD}/{ATTACHMENTS}/{name}"));
    }
    list
}

pub fn delete_judged(c: &Config, dry_run: bool) -> Result<Value> {
    let _lock = if dry_run {
        None
    } else {
        Some(storage::require_lock(c)?)
    };
    service::check(c, true)?;
    let _editor = if dry_run {
        None
    } else {
        Some(editor::lock(c)?)
    };
    let mut state = editor::read(&c.editor.state_file)?;
    let listing = catalog::held(c, None)?;
    let names: Vec<String> = listing["held"]
        .as_array()
        .context("보류 목록 누락")?
        .iter()
        .filter_map(|item| item["name"].as_str().map(str::to_owned))
        .collect();
    let found = editor::reflections(c, names.iter().map(|n| format!("{HELD}/{n}")).collect())?;
    let held = c.wiki.join(HELD);
    let mut chosen = Vec::new();
    let mut kept: std::collections::BTreeMap<&str, usize> = Default::default();
    for name in &names {
        let key = format!("{HELD}/{name}");
        let held_at = catalog::held_at(&held.join(name))?;
        let discarded = match state.held.get(&key) {
            Some(record) if record["result"] == "버림" => {
                let checked = record["checked"].as_str().with_context(|| {
                    format!("편집자 상태 {key}의 버림 기록에 checked가 없습니다. wiki editor-record로 다시 판정하십시오")
                })?;
                let at = chrono::DateTime::parse_from_rfc3339(checked).with_context(|| {
                    format!("편집자 상태 {key}의 checked 시각 형식 오류입니다. wiki editor-record로 다시 판정하십시오")
                })?;
                Some((at, checked))
            }
            _ => None,
        };
        let why = match (discarded, found.get(&key)) {
            (Some((at, checked)), _) if at >= held_at => {
                chosen.push((name.clone(), json!({"result": "버림", "checked": checked})));
                None
            }
            (Some(_), None) => Some("버림 판정이 보류보다 먼저 남음"),
            (None, None) => Some("반영한 원자료와 버림 판정 없음"),
            (_, Some(raw)) if catalog::held_at(raw)? < held_at => {
                Some("원자료가 보류보다 먼저 생김")
            }
            (_, Some(raw)) => {
                chosen.push((
                    name.clone(),
                    json!({"raw": catalog::relative(&c.wiki, raw)?}),
                ));
                None
            }
        };
        if let Some(why) = why {
            *kept.entry(why).or_default() += 1;
        }
    }
    let listed: Vec<Value> = chosen
        .iter()
        .map(|(name, basis)| {
            let mut item = json!({"name": name});
            item.as_object_mut()
                .unwrap()
                .extend(basis.as_object().unwrap().clone());
            item
        })
        .collect();
    let stamp = kst().format("%Y%m%d-%H%M%S").to_string();
    let folder = archive_root(c).join(&stamp);
    if !dry_run && !chosen.is_empty() {
        fs::create_dir_all(archive_root(c))?;
        fs::create_dir(&folder).with_context(|| {
            format!(
                "보관 폴더 {}를 만들지 못했습니다. 잠시 뒤 다시 실행하십시오",
                folder.display()
            )
        })?;
        let mut moved = Vec::new();
        for (item, (name, _)) in listed.iter().zip(&chosen) {
            let parts = members(&held, name);
            for rel in &parts {
                move_path(&c.wiki.join(rel), &folder.join(rel))?;
            }
            let record = state.held.remove(&format!("{HELD}/{name}"));
            let mut entry = item.clone();
            entry["files"] = json!(parts);
            entry["state"] = json!(record);
            moved.push(entry);
            fs::write(
                folder.join("manifest.json"),
                serde_json::to_vec_pretty(&json!({"version":1,"archived":moved}))?,
            )?;
            if record.is_some() {
                editor::write(&c.editor.state_file, &state)?;
            }
        }
    }
    let done = !dry_run && !chosen.is_empty();
    Ok(json!({
        "dry_run": dry_run,
        "deleted": listed,
        "kept": kept,
        "archive": if done { json!(folder) } else { Value::Null },
        "restore": if done { json!(format!("wiki held-archive --restore {stamp}")) } else { Value::Null },
    }))
}

pub fn restore(c: &Config, stamp: &str, dry_run: bool) -> Result<Value> {
    ensure!(
        !stamp.is_empty() && stamp.chars().all(|ch| ch.is_ascii_digit() || ch == '-'),
        "--restore에는 보관 폴더 이름(예: 20261206-103000)을 적으십시오"
    );
    let _lock = storage::require_lock(c)?;
    service::check(c, true)?;
    let folder = archive_root(c).join(stamp);
    let manifest: Value = serde_json::from_slice(
        &fs::read(folder.join("manifest.json"))
            .context("보관 폴더의 manifest.json을 읽지 못했습니다. 폴더 이름을 확인하십시오")?,
    )?;
    let mut files = Vec::new();
    let mut records = Vec::new();
    for item in manifest["archived"].as_array().into_iter().flatten() {
        if item["state"].is_object() {
            let name = item["name"].as_str().context("manifest.json 형식 오류")?;
            records.push((format!("{HELD}/{name}"), item["state"].clone()));
        }
        for rel in item["files"].as_array().into_iter().flatten() {
            let rel = rel.as_str().context("manifest.json 형식 오류")?;
            ensure!(
                rel.starts_with(&format!("{HELD}/")) && !rel.split('/').any(|p| p == ".."),
                "manifest.json 경로 오류: {rel}"
            );
            files.push(rel.to_owned());
        }
    }
    for rel in &files {
        ensure!(
            !c.wiki.join(rel).exists(),
            "{rel}가 이미 위키에 있습니다. 되돌리기를 멈췄습니다"
        );
    }
    if !dry_run {
        for rel in &files {
            let from = folder.join(rel);
            if from.exists() {
                move_path(&from, &c.wiki.join(rel))?;
            }
        }
        if !records.is_empty() {
            let _editor = editor::lock(c)?;
            let mut state = editor::read(&c.editor.state_file)?;
            for (key, record) in &records {
                state
                    .held
                    .entry(key.clone())
                    .or_insert_with(|| record.clone());
            }
            editor::write(&c.editor.state_file, &state)?;
        }
        fs::rename(&folder, folder.with_extension("restored"))?;
    }
    Ok(json!({"dry_run": dry_run, "restored": files.len(), "states": records.len()}))
}
