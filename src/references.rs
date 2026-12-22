use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::TryLockError;
use std::time::{Duration, Instant};

const LOCK_WAIT: Duration = Duration::from_secs(2);
const LOCK_POLL: Duration = Duration::from_millis(5);

#[derive(Serialize, Deserialize)]
struct Reference {
    count: u64,
    last: String,
}

type References = BTreeMap<String, Reference>;

fn file(c: &Config) -> PathBuf {
    c.state.join("runs/references/counts.json")
}

fn read(path: &Path) -> Result<References> {
    let describe = || format!("참조 기록 {}을 읽지 못했습니다", path.display());
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).with_context(describe),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(References::new()),
        Err(e) => Err(e).with_context(describe),
    }
}

fn lock(c: &Config) -> Result<fs::File> {
    fs::create_dir_all(&c.state)?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(c.state.join("references.lock"))?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(LOCK_POLL);
            }
            Err(TryLockError::WouldBlock) => bail!("참조 기록을 다른 작업이 쓰고 있습니다"),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

fn documents(c: &Config, answer: &Value) -> BTreeSet<String> {
    let listed = |key: &str| answer[key].as_array().into_iter().flatten();
    let sent = c.sent.borrow();
    listed("paragraphs")
        .chain(listed("raw"))
        .chain(
            sent.iter()
                .flat_map(|call| call["documents"].as_array().into_iter().flatten()),
        )
        .map(|document| &document["path"])
        .chain(listed("sources"))
        .filter_map(Value::as_str)
        .chain(
            answer["titles"]
                .as_object()
                .into_iter()
                .flat_map(|titles| titles.keys().map(String::as_str)),
        )
        .map(str::to_owned)
        .collect()
}

pub fn record(c: &Config, answer: &Value) -> Result<()> {
    let documents = documents(c, answer);
    if documents.is_empty() {
        return Ok(());
    }
    let path = file(c);
    fs::create_dir_all(path.parent().unwrap())?;
    let _lock = lock(c)?;
    let mut references = read(&path)?;
    let now = kst().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    for document in documents {
        let reference = references.entry(document).or_insert(Reference {
            count: 0,
            last: String::new(),
        });
        reference.count += 1;
        reference.last.clone_from(&now);
    }
    storage::write_json(&path, &references)
}

pub fn ranking(c: &Config, limit: usize) -> Result<Value> {
    ensure!(
        limit > 0,
        problem("--limit에는 양의 정수를 적으십시오", Fix::Usage)
    );
    let references = {
        let _lock = lock(c)?;
        read(&file(c))?
    };
    let documents = references.len();
    let mut ranked: Vec<_> = references.into_iter().collect();
    ranked.sort_by(|(_, a), (_, b)| b.count.cmp(&a.count).then_with(|| b.last.cmp(&a.last)));
    let ranked: Vec<_> = ranked
        .into_iter()
        .take(limit)
        .map(|(path, r)| json!({"path":path,"count":r.count,"last":r.last}))
        .collect();
    Ok(json!({"documents":documents,"references":ranked}))
}
