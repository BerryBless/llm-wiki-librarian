use super::*;
use std::collections::BTreeMap;
use std::io::ErrorKind;

type Counts = BTreeMap<String, u64>;

pub struct Daily {
    path: PathBuf,
    identity: [u64; 4],
    counts: Counts,
}

fn read(path: &Path) -> Result<Counts> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Counts::new()),
        Err(e) => Err(e.into()),
    }
}

fn record<K: AsRef<str>>(c: &Config, values: &[(K, u64)]) -> Result<()> {
    let dir = c.state.join("runs/daily");
    if !live::stamp(&dir).is_ok_and(|seen| seen.is_some_and(|s| s.dir)) {
        fs::create_dir_all(&dir)?;
    }
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(c.state.join("daily.lock"))?;
    lock.lock()?;
    let path = dir.join(format!("{}.json", kst().date_naive()));
    let mut kept = c.live.as_ref().map(|live| live::locked(&live.daily));
    let known = kept
        .as_deref_mut()
        .and_then(Option::take)
        .filter(|d| d.path == path && live::identity(&path) == Some(d.identity));
    let mut counts = match known {
        Some(daily) => daily.counts,
        None => read(&path)?,
    };
    for (name, amount) in values {
        *counts.entry(name.as_ref().into()).or_default() += amount;
    }
    *counts.entry("model_calls".into()).or_default() += c.sent.borrow().len() as u64;
    for usage in c.usage.borrow().iter() {
        for name in [
            "input_tokens",
            "output_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
        ] {
            if let Some(n) = usage[name].as_u64() {
                *counts.entry(name.into()).or_default() += n;
            }
        }
    }
    storage::write_json(&path, &counts)?;
    if let Some(kept) = kept.as_deref_mut()
        && let Some(identity) = live::identity(&path)
    {
        *kept = Some(Daily {
            path,
            identity,
            counts,
        });
    }
    Ok(())
}

pub fn ask(c: &Config, found: bool) -> Result<()> {
    record(c, &[("asks", 1), ("found", u64::from(found))])
}

const ROCKY: &str = "rocky.";

pub fn rocky_ask(c: &Config, person: &str, found: bool) -> Result<()> {
    record(
        c,
        &[
            ("asks".to_owned(), 1),
            ("found".to_owned(), u64::from(found)),
            (format!("{ROCKY}asks.{person}"), 1),
        ],
    )
}

pub fn rocky_memo(c: &Config, person: &str) -> Result<()> {
    record(c, &[(format!("{ROCKY}memos.{person}"), 1)])
}

pub fn round(c: &Config, applied: usize, held: usize, without_model: usize) -> Result<()> {
    record(
        c,
        &[
            ("applied", applied as u64),
            ("held", held as u64),
            ("without_model", without_model as u64),
        ],
    )
}

pub fn purge(c: &Config, purged: usize, failed: usize) -> Result<()> {
    record(
        c,
        &[
            ("held_purged", purged as u64),
            ("held_purge_failed", failed as u64),
        ],
    )
}

pub fn recent(c: &Config) -> Result<String> {
    let mut sum = Counts::new();
    let today = kst().date_naive();
    for days in 0..7 {
        let date = today - chrono::Duration::days(days);
        for (key, n) in read(&c.state.join(format!("runs/daily/{date}.json")))? {
            *sum.entry(key).or_default() += n;
        }
    }
    let n = |key: &str| sum.get(key).copied().unwrap_or(0);
    let ratio = |a: u64, b: u64| {
        if b == 0 {
            "집계 없음".into()
        } else {
            format!("{:.1}%", 100.0 * a as f64 / b as f64)
        }
    };
    let decided = n("applied") + n("held");
    let mut people = BTreeMap::<&str, (u64, u64)>::new();
    for (key, count) in &sum {
        if let Some(rest) = key.strip_prefix(ROCKY)
            && let Some((action, person)) = rest.split_once('.')
        {
            let entry = people.entry(person).or_default();
            match action {
                "asks" => entry.0 += count,
                "memos" => entry.1 += count,
                _ => {}
            }
        }
    }
    let purges = if n("held_purged") + n("held_purge_failed") == 0 {
        String::new()
    } else {
        format!(
            "\n\n보류 삭제 {}건 · 삭제 실패 {}건 (실패 내용은 state/purged.jsonl)",
            n("held_purged"),
            n("held_purge_failed")
        )
    };
    let people = if people.is_empty() {
        String::new()
    } else {
        format!(
            "

사람별 찾기·올리기: {}",
            people
                .iter()
                .map(|(person, (asks, memos))| format!("{person} {asks}·{memos}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    Ok(format!(
        "질문 {}건 · 찾음 {}건 ({})\n\n메모 반영 {}건 ({}) · 보류 {}건 ({}) · 모델 없이 처리 {}건\n\n모델 호출 {}회 · 보고된 입력 {}토큰 · 출력 {}토큰 · 캐시 읽기 {}토큰 · 캐시 생성 {}토큰",
        n("asks"),
        n("found"),
        ratio(n("found"), n("asks")),
        n("applied"),
        ratio(n("applied"), decided),
        n("held"),
        ratio(n("held"), decided),
        n("without_model"),
        n("model_calls"),
        n("input_tokens"),
        n("output_tokens"),
        n("cache_read_input_tokens"),
        n("cache_creation_input_tokens")
    ) + &purges
        + &people)
}
