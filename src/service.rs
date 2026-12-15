use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

pub const STABLE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_secs(1);
const PULSE: Duration = Duration::from_secs(60);
const MARKER: &str = "사서 담당.md";
const STATUS: &str = "사서 현황.md";
static STOP: AtomicBool = AtomicBool::new(false);

pub fn host() -> Result<String> {
    let name = env::var("COMPUTERNAME")
        .or_else(|_| env::var("HOSTNAME"))
        .or_else(|_| fs::read_to_string("/etc/hostname"))?
        .trim()
        .to_owned();
    ensure!(valid_name(&name), "기기 이름 형식을 확인하십시오");
    Ok(name)
}

fn conflicts(c: &Config) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(&c.wiki)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy().to_lowercase();
        if name.starts_with("사서 담당.sync-conflict-") && name.ends_with(".md") {
            storage::plain(&entry.path())?;
            ensure!(
                entry.path().is_file(),
                "담당 충돌 표식이 일반 파일이어야 합니다"
            );
            found.push(entry.path());
        }
    }
    Ok(found)
}

fn current(c: &Config) -> Result<Option<String>> {
    let path = c.wiki.join(MARKER);
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
        Ok(_) => {
            storage::plain(&path)?;
            let name = fs::read_to_string(path)?.trim().to_owned();
            ensure!(
                valid_name(&name),
                "담당 표식에 유효한 기기 이름이 필요합니다"
            );
            Ok(Some(name))
        }
    }
}

pub fn check(c: &Config, required: bool) -> Result<Option<String>> {
    ensure!(
        conflicts(c)?.is_empty(),
        problem("담당 표식이 충돌했습니다", Fix::Owner)
    );
    let name = current(c)?;
    if let Some(name) = &name {
        ensure!(
            *name == host()?,
            problem(format!("담당 기기는 {name}입니다"), Fix::Owner)
        );
    } else {
        ensure!(
            !required,
            problem("실행 중 담당 표식이 사라졌습니다", Fix::Owner)
        );
    }
    Ok(name)
}

pub fn owner(c: &Config, dry: bool) -> Result<()> {
    if check(c, false)?.is_none() && !dry {
        let mut f = fs::File::create_new(c.wiki.join(MARKER))?;
        writeln!(f, "{}", host()?)?;
        f.sync_all()?;
    }
    Ok(())
}

pub fn claim(c: &Config, dry: bool) -> Result<Value> {
    let _lock = if dry {
        None
    } else {
        Some(storage::require_lock(c)?)
    };
    let previous = current(c)?;
    let conflict = conflicts(c)?;
    let new = host()?;
    if !dry {
        let stage = c.state.join("claim.part");
        fs::write(&stage, format!("{new}\n"))?;
        storage::install(&stage, &c.wiki.join(MARKER))?;
        if !conflict.is_empty() {
            let archive = c
                .state
                .join("owner-conflicts")
                .join(kst().timestamp_nanos_opt().unwrap().to_string());
            fs::create_dir_all(&archive)?;
            for path in &conflict {
                storage::install(path, &archive.join(path.file_name().unwrap()))?;
            }
        }
        check(c, true)?;
    }
    Ok(json!({"host":new,"previous":previous,"conflicts":conflict.len(),"dry_run":dry}))
}

pub fn heartbeat() -> Result<String> {
    Ok(format!(
        "담당 기기: {}\n마지막 실행 시각: {}",
        host()?,
        kst().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
    ))
}

pub fn write_status(c: &Config, text: &str) -> Result<()> {
    let path = c.wiki.join(STATUS);
    if path.exists() {
        storage::plain(&path)?;
    }
    let stage = c.state.join("status.part");
    fs::write(&stage, text)?;
    storage::install(&stage, &path)
}

fn pulse(c: &Config) -> Result<()> {
    let path = c.wiki.join(STATUS);
    storage::plain(&path)?;
    let text = fs::read_to_string(&path)?;
    let (_, rest) = text
        .split_once("\n\n담당 기기: ")
        .context("현황 문서에서 담당 기기를 찾지 못했습니다")?;
    let (_, tail) = rest
        .split_once("\n\n")
        .context("현황 문서의 실행 시각 형식 오류")?;
    let (before, held) = tail
        .split_once("\n## 보류\n")
        .context("현황 문서의 보류 절이 없습니다")?;
    let (_, after) = held
        .split_once("\n\n## 실패\n")
        .context("현황 문서의 실패 절이 없습니다")?;
    let holds = librarian::list(librarian::held_status(c)?);
    let before = before.trim_end_matches('\n');
    let before = before
        .split_once("\n\n편집자 ")
        .map_or(before, |(base, _)| base);
    write_status(
        c,
        &format!(
            "# 사서 현황\n\n{}\n\n{before}{}\n\n## 보류\n{holds}\n\n## 실패\n{after}",
            heartbeat()?,
            librarian::editor_line(c)
        ),
    )
}

pub fn warning(c: &Config) -> Result<Option<String>> {
    if !conflicts(c)?.is_empty() {
        return Ok(Some(
            "담당 표식이 충돌했습니다. 정리 사서를 멈추고 담당 기기에서 wiki claim을 실행하십시오"
                .into(),
        ));
    }
    let path = c.wiki.join(STATUS);
    if !path.try_exists()? {
        return Ok(None);
    }
    storage::plain(&path)?;
    let status = fs::read_to_string(path)?;
    let stamp = status
        .lines()
        .find_map(|l| l.strip_prefix("마지막 실행 시각: "))
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok());
    Ok(match stamp {
        Some(t) if kst() - t > chrono::Duration::hours(2) => {
            Some("정리 사서가 2시간 넘게 실행되지 않았습니다".into())
        }
        _ => None,
    })
}

pub type Signature = Vec<(PathBuf, u64, SystemTime)>;
pub type Inputs = BTreeMap<PathBuf, Signature>;

pub fn stop_requested() -> bool {
    STOP.load(Ordering::Relaxed)
}

pub fn signature(path: &Path) -> Result<Signature> {
    let group = attachments::group(path);
    let mut files = vec![path.to_owned()];
    if group.parent().unwrap().try_exists()? {
        storage::plain(group.parent().unwrap())?;
        if group.try_exists()? {
            files.extend(storage::files(&group)?);
        }
    }
    files
        .into_iter()
        .map(|p| {
            storage::plain(&p)?;
            let m = p.metadata()?;
            Ok((p, m.len(), m.modified()?))
        })
        .collect()
}

pub fn present<T>(value: Result<T>) -> Result<Option<T>> {
    match value {
        Ok(v) => Ok(Some(v)),
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn inputs(c: &Config) -> Result<Inputs> {
    let mut found = BTreeMap::new();
    for p in librarian::pending(c)? {
        if let Some(sig) = present(signature(&p))? {
            found.insert(p, sig);
        }
    }
    Ok(found)
}

pub fn stable_once(c: &Config) -> Result<Inputs> {
    let mut first = inputs(c)?;
    if !first.is_empty() {
        std::thread::sleep(STABLE);
        let second = inputs(c)?;
        first.retain(|p, s| second.get(p) == Some(s));
    }
    Ok(first)
}

#[cfg(unix)]
fn handle_stop() -> Result<()> {
    extern "C" fn stop(_: libc::c_int) {
        STOP.store(true, Ordering::Relaxed);
    }
    for sig in [libc::SIGINT, libc::SIGTERM] {
        ensure!(
            unsafe { libc::signal(sig, stop as *const () as libc::sighandler_t) } != libc::SIG_ERR,
            "종료 신호 등록 실패"
        );
    }
    Ok(())
}

#[cfg(windows)]
fn handle_stop() -> Result<()> {
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler,
    };
    unsafe extern "system" fn stop(signal: u32) -> i32 {
        if matches!(signal, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
            STOP.store(true, Ordering::Relaxed);
            1
        } else {
            0
        }
    }
    ensure!(
        unsafe { SetConsoleCtrlHandler(Some(stop), 1) } != 0
            && unsafe { SetConsoleCtrlHandler(None, 0) } != 0,
        "콘솔 종료 신호 등록 실패"
    );
    Ok(())
}

struct Queued {
    signature: Signature,
    ready: Instant,
    delay: Duration,
}

/// Longest wait before a failed memo is judged again. A failure that never
/// clears (e.g. a rejected target name) costs one model call per retry, so
/// 5 minutes meant ~290 paid calls a day per stuck memo.
const RETRY_CAP: Duration = Duration::from_secs(3600);

pub fn serve(c: &Config, dry: bool) -> Result<Value> {
    check(c, false)?;
    if dry {
        return Ok(
            json!({"dry_run":true,"host":host()?,"pending":librarian::pending(c)?.len(),"poll_seconds":POLL.as_secs(),"stable_seconds":STABLE.as_secs()}),
        );
    }
    let _lock = storage::require_lock(c)?;
    owner(c, false)?;
    handle_stop()?;
    let mut queue = BTreeMap::<PathBuf, Queued>::new();
    let mut checked = None;
    let mut failures = BTreeMap::new();
    let mut reported_pending = 0;
    let mut last_pulse = Instant::now();
    while !stop_requested() {
        check(c, true)?;
        let snapshot = inputs(c)?;
        let now = Instant::now();
        let pending_changed = snapshot.len() != reported_pending
            || failures
                .keys()
                .any(|p: &String| !snapshot.contains_key(&c.wiki.join(p)));
        queue.retain(|p, _| snapshot.contains_key(p));
        let mut ready = Inputs::new();
        for (path, sig) in snapshot {
            let entry = queue.entry(path.clone()).or_insert_with(|| Queued {
                signature: Vec::new(),
                ready: now,
                delay: STABLE,
            });
            if entry.signature != sig {
                entry.signature = sig;
                entry.ready = now + STABLE;
                entry.delay = STABLE;
            } else if now >= entry.ready {
                ready.insert(path, entry.signature.clone());
            }
        }
        let day = kst().date_naive();
        let full = checked != Some(day);
        if pending_changed || full || !ready.is_empty() {
            let r = librarian::round(c, ready, full, &mut failures)?;
            reported_pending = r["remaining"]
                .as_u64()
                .context("회차의 대기 건수가 없습니다")? as usize;
            for failure in r["failed"].as_array().into_iter().flatten() {
                if let Some(entry) = failure["file"]
                    .as_str()
                    .and_then(|p| queue.get_mut(&c.wiki.join(p)))
                {
                    entry.delay = (entry.delay * 2).min(RETRY_CAP);
                    entry.ready = Instant::now() + entry.delay;
                }
            }
            checked = Some(day);
            last_pulse = Instant::now();
        } else if last_pulse.elapsed() >= PULSE {
            let _queue = librarian::queue_lock(c)?;
            protect::if_enabled(c)?;
            pulse(c)?;
            last_pulse = Instant::now();
        }
        std::thread::sleep(POLL);
    }
    Ok(json!({"stopped":true,"host":host()?}))
}
