use super::*;
use std::collections::BTreeSet;

pub const PRIVACY_RULE: &str = "회사·고객의 문서, 도면, 계약서, 개인정보나 비밀값이 보이는 것은 --private. 직접 만든 다이어그램, 시험 결과 화면, 위키·사서 화면은 --public.";
pub const VISIBILITY_REQUIRED: &str = "그림이나 PDF 첨부에는 --public 또는 --private가 필요합니다.";

pub fn video(path: &Path) -> bool {
    matches!(
        path.extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
            .as_str(),
        "mp4"
            | "m4v"
            | "mov"
            | "avi"
            | "mkv"
            | "webm"
            | "mpeg"
            | "mpg"
            | "wmv"
            | "flv"
            | "ts"
            | "mts"
            | "m2ts"
            | "3gp"
            | "ogv"
            | "vob"
            | "asf"
            | "mxf"
    )
}

pub struct Large {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
}

pub fn validate(paths: &[PathBuf], max_bytes: u64) -> Result<Vec<String>> {
    split(paths, max_bytes, false).map(|(names, _)| names)
}

pub fn split(
    paths: &[PathBuf],
    max_bytes: u64,
    keep_large: bool,
) -> Result<(Vec<String>, Vec<Large>)> {
    let mut names = vec![];
    let mut large = vec![];
    let mut seen = BTreeSet::new();
    let mut oversized = None;
    for p in paths {
        storage::plain(p)?;
        let meta = p.metadata()?;
        let name = p
            .file_name()
            .and_then(|v| v.to_str())
            .context("첨부 파일명 오류")?;
        ensure!(
            meta.is_file()
                && !name.starts_with('.')
                && !name
                    .chars()
                    .any(|c| c.is_control() || r#"\/:"<>|?*"#.contains(c))
                && sensitive(name).is_none()
                && seen.insert(name.to_lowercase()),
            "첨부 파일명 또는 중복을 확인하십시오"
        );
        if keep_large && store::large(p, meta.len(), max_bytes) {
            large.push(Large {
                path: p.clone(),
                name: name.into(),
                bytes: meta.len(),
            });
            continue;
        }
        ensure!(
            !video(p),
            problem("동영상은 첨부할 수 없습니다.", Fix::Video)
        );
        if meta.len() > max_bytes && oversized.is_none() {
            oversized = Some(format!(
                "첨부 {name}이 {}바이트로 한도 {max_bytes}바이트를 넘습니다.",
                meta.len()
            ));
        }
        names.push(name.into());
    }
    if let Some(message) = oversized {
        return Err(problem(message, Fix::OversizedAttachment));
    }
    Ok((names, large))
}
pub fn copy_inputs(paths: &[PathBuf], dir: &Path) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(dir.parent().unwrap())?;
    storage::plain(dir.parent().unwrap())?;
    fs::create_dir(dir)?;
    for path in paths {
        if let Err(err) = fs::copy(path, dir.join(path.file_name().unwrap())) {
            fs::remove_dir_all(dir)?;
            return Err(err.into());
        }
    }
    Ok(())
}
pub fn group(memo: &Path) -> PathBuf {
    memo.parent()
        .unwrap()
        .join("첨부")
        .join(memo.file_name().unwrap())
}
pub fn transfer(from: &Path, to: &Path, max_bytes: u64) -> Result<()> {
    let src = group(from);
    if !src.exists() {
        return Ok(());
    }
    storage::plain(src.parent().unwrap())?;
    storage::plain(&src)?;
    let dst = group(to);
    ensure!(!dst.exists(), "첨부 목적지가 이미 있습니다");
    fs::create_dir_all(dst.parent().unwrap())?;
    storage::plain(dst.parent().unwrap())?;
    match fs::rename(&src, &dst) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            let stage = dst.with_file_name(format!(
                ".transfer-{}",
                kst().timestamp_nanos_opt().unwrap()
            ));
            let entries = fs::read_dir(&src)?
                .map(|entry| entry.map(|item| item.path()))
                .collect::<std::io::Result<Vec<_>>>()?;
            for path in &entries {
                storage::plain(path)?;
                let meta = path.metadata()?;
                ensure!(
                    meta.is_file()
                        && meta.len() <= max_bytes
                        && !path.file_name().unwrap().eq_ignore_ascii_case(".env"),
                    "첨부를 다른 디스크로 이관할 수 없습니다. 원본은 보존했습니다"
                );
            }
            if entries.is_empty() {
                fs::create_dir(&stage)?;
            } else {
                copy_inputs(&entries, &stage)?;
            }
            fs::rename(stage, &dst)?;
            fs::remove_dir_all(src)?;
        }
        Err(e) => return Err(e.into()),
    }
    Ok(())
}
