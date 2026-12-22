use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, BTreeSet};
use std::time::UNIX_EPOCH;

#[derive(Serialize, Clone, Copy)]
pub struct Coverage {
    pub hits: usize,
    pub of: usize,
}

impl Coverage {
    pub fn strong(&self) -> bool {
        self.hits >= 2 || (self.of == 1 && self.hits == 1)
    }
}

fn question_words(q: &str) -> BTreeSet<String> {
    q.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn alternatives(word: &str, synonyms: &[BTreeSet<String>]) -> BTreeSet<String> {
    let mut alts = terms(word);
    for group in synonyms {
        if group.iter().any(|s| alts.contains(s)) {
            alts.extend(group.iter().flat_map(|s| terms(s)));
        }
    }
    alts
}

pub fn expand(q: &str, synonyms: &[BTreeSet<String>]) -> String {
    let mut text = q.to_owned();
    for word in question_words(q) {
        for alt in alternatives(&word, synonyms) {
            text.push(' ');
            text.push_str(&alt);
        }
    }
    text
}

fn concepts(q: &str, synonyms: &[BTreeSet<String>]) -> Vec<BTreeSet<String>> {
    let mut concepts: Vec<BTreeSet<String>> = Vec::new();
    for word in question_words(q) {
        let alts = alternatives(&word, synonyms);
        match concepts.iter_mut().find(|c| !c.is_disjoint(&alts)) {
            Some(concept) => concept.extend(alts),
            None => concepts.push(alts),
        }
    }
    concepts
}

pub fn strong_match(q: &str, synonyms: &[BTreeSet<String>]) -> String {
    let concepts = concepts(q, synonyms);
    let groups: Vec<String> = concepts
        .iter()
        .filter(|c| !c.is_empty())
        .take(12)
        .map(|c| {
            let words: Vec<String> = c.iter().map(|w| format!("\"{w}\"")).collect();
            format!("({})", words.join(" OR "))
        })
        .collect();
    if concepts.len() == 1 {
        return groups.join("");
    }
    let mut pairs = Vec::new();
    for (i, a) in groups.iter().enumerate() {
        for b in &groups[i + 1..] {
            pairs.push(format!("({a} AND {b})"));
        }
    }
    pairs.join(" OR ")
}

pub fn is_paragraph_id(q: &str) -> bool {
    q.starts_with("p-") && q.len() > 2 && q[2..].bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn any_term(q: &str) -> String {
    terms(q)
        .iter()
        .take(64)
        .map(|w| format!("\"{w}\""))
        .collect::<Vec<_>>()
        .join(" OR ")
}

pub fn coverage(q: &str, synonyms: &[BTreeSet<String>], words: &BTreeSet<String>) -> Coverage {
    let concepts = concepts(q, synonyms);
    Coverage {
        hits: concepts.iter().filter(|c| !c.is_disjoint(words)).count(),
        of: concepts.len(),
    }
}

pub(super) fn terms(text: &str) -> BTreeSet<String> {
    let mut terms = BTreeSet::new();
    for word in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() > 1)
    {
        terms.insert(word.to_lowercase());
        for suffix in [
            "으로부터",
            "에서는",
            "으로는",
            "에서",
            "에게",
            "으로",
            "까지",
            "부터",
            "처럼",
            "에도",
            "에는",
            "은",
            "는",
            "이",
            "가",
            "을",
            "를",
            "와",
            "과",
            "의",
            "에",
            "로",
        ] {
            if let Some(stem) = word.strip_suffix(suffix)
                && stem.chars().count() >= 2
            {
                terms.insert(stem.to_lowercase());
                break;
            }
        }
    }
    terms
}

fn inventory(root: &Path, dir: &Path, items: &mut BTreeMap<String, (i64, i64)>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            storage::plain(&path)?;
            inventory(root, &path, items)?;
        } else if kind.is_file()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("txt"))
        {
            let meta = entry.metadata()?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 1024 != 0 {
                    continue;
                }
            }
            items.insert(
                catalog::relative(root, &path)?,
                (
                    meta.modified()?.duration_since(UNIX_EPOCH)?.as_nanos() as i64,
                    meta.len() as i64,
                ),
            );
        }
    }
    Ok(())
}

type Indexed = BTreeMap<String, (i64, i64, i64)>;

fn indexed(db: &Connection, table: &str) -> rusqlite::Result<Indexed> {
    db.prepare(&format!("SELECT path,id,mtime,size FROM {table}"))?
        .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))?
        .collect()
}

fn unchanged(old: &Indexed, current: &BTreeMap<String, (i64, i64)>) -> bool {
    old.len() == current.len()
        && old
            .iter()
            .all(|(name, (_, mtime, size))| current.get(name) == Some(&(*mtime, *size)))
}

pub fn synchronize(c: &Config) -> Result<Connection> {
    fs::create_dir_all(&c.state)?;
    let db = Connection::open(c.state.join("search.sqlite3"))?;
    db.busy_timeout(std::time::Duration::from_secs(20))?;
    db.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))?;
    db.pragma_update(None, "synchronous", "NORMAL")?;
    index_documents(c, db)
}

pub fn snapshot(c: &Config) -> Result<Connection> {
    index_documents(c, Connection::open_in_memory()?)
}

fn index_documents(c: &Config, mut db: Connection) -> Result<Connection> {
    let mut current = BTreeMap::new();
    storage::plain(&c.wiki.join("wiki"))?;
    inventory(&c.wiki, &c.wiki.join("wiki"), &mut current)?;
    if db.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))? == 10
        && unchanged(&indexed(&db, "files")?, &current)
    {
        return Ok(db);
    }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if tx.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))? != 10 {
        tx.execute_batch("DROP TABLE IF EXISTS search; DROP TABLE IF EXISTS links; DROP TABLE IF EXISTS paragraphs; DROP TABLE IF EXISTS files;
        DROP TABLE IF EXISTS raw_search; DROP TABLE IF EXISTS raw_paragraphs; DROP TABLE IF EXISTS raw_files;
        CREATE TABLE raw_files(id INTEGER PRIMARY KEY,path TEXT NOT NULL UNIQUE,mtime INTEGER,size INTEGER,excluded TEXT,title TEXT);
        CREATE TABLE raw_paragraphs(file INTEGER NOT NULL,heading TEXT NOT NULL,body TEXT NOT NULL);
        CREATE INDEX raw_paragraph_file ON raw_paragraphs(file);
        CREATE VIRTUAL TABLE raw_search USING fts5(title,heading,words);
        CREATE TABLE files(id INTEGER PRIMARY KEY,path TEXT NOT NULL UNIQUE,mtime INTEGER,size INTEGER,excluded TEXT,title TEXT);
        CREATE INDEX excluded_files ON files(path,excluded) WHERE excluded IS NOT NULL;
        CREATE VIRTUAL TABLE search USING fts5(title,heading,words);
        CREATE TABLE paragraphs(file INTEGER NOT NULL,id TEXT NOT NULL,replaced_by TEXT,record TEXT NOT NULL);
        CREATE INDEX paragraph_id ON paragraphs(id);
        CREATE INDEX paragraph_file ON paragraphs(file);
        CREATE INDEX paragraph_replacement ON paragraphs(replaced_by);
        CREATE TABLE links(file INTEGER,target TEXT,PRIMARY KEY(file,target));
        PRAGMA user_version=10;")?;
    }
    let old = indexed(&tx, "files")?;
    for (name, (id, mtime, size)) in &old {
        if current.get(name) == Some(&(*mtime, *size)) {
            continue;
        }
        tx.execute(
            "DELETE FROM search WHERE rowid IN (SELECT rowid FROM paragraphs WHERE file=?)",
            [id],
        )?;
        tx.execute("DELETE FROM paragraphs WHERE file=?", [id])?;
        tx.execute("DELETE FROM links WHERE file=?", [id])?;
        tx.execute("DELETE FROM files WHERE id=?", [id])?;
    }
    for (name, (mtime, size)) in current {
        if old
            .get(&name)
            .is_some_and(|(_, m, s)| (*m, *s) == (mtime, size))
        {
            continue;
        }
        let path = c.wiki.join(&name);
        catalog::plain_path(&c.wiki, &path)?;
        let body = fs::read_to_string(&path)?;
        let excluded = sensitive(&name).or_else(|| sensitive(&body));
        let title = excluded.is_none().then(|| {
            catalog::document_title(&body)
                .unwrap_or_else(|| path.file_stem().and_then(|s| s.to_str()).unwrap_or(&name))
        });
        tx.execute(
            "INSERT INTO files(path,mtime,size,excluded,title) VALUES(?,?,?,?,?)",
            params![name, mtime, size, excluded, title],
        )?;
        let file = tx.last_insert_rowid();
        if excluded.is_some() {
            continue;
        }
        for link in catalog::LINKS.captures_iter(&body) {
            tx.execute(
                "INSERT OR IGNORE INTO links(file,target) VALUES(?,?)",
                params![file, &link[1]],
            )?;
        }
        let words = |s: &str| terms(s).into_iter().collect::<Vec<_>>().join(" ");
        let title = words(&format!("{name} {}", title.unwrap_or_default()));
        let mut paragraphs = paragraph::parse(&name, &body);
        if paragraphs.is_empty() {
            paragraphs.push(Paragraph {
                path: name.clone(),
                ..Default::default()
            });
        }
        for p in paragraphs {
            tx.execute(
                "INSERT INTO paragraphs(file,id,replaced_by,record) VALUES(?,?,?,?)",
                params![file, p.id, p.replaced_by, serde_json::to_string(&p)?],
            )?;
            tx.execute(
                "INSERT INTO search(rowid,title,heading,words) VALUES(?,?,?,?)",
                params![
                    tx.last_insert_rowid(),
                    title,
                    words(&p.heading),
                    words(&p.body)
                ],
            )?;
        }
    }
    tx.commit()?;
    Ok(db)
}

use paragraph::Paragraph;

pub fn sources_of(db: &Connection, targets: &BTreeSet<String>) -> Result<BTreeSet<String>> {
    let mut sources = BTreeSet::new();
    let mut stmt = db.prepare(
        "SELECT p.record FROM paragraphs p JOIN files f ON f.id=p.file WHERE p.id=?1 OR f.path=?1",
    )?;
    for target in targets {
        for record in stmt.query_map([target], |r| r.get::<_, String>(0))? {
            let p: Paragraph = serde_json::from_str(&record?)?;
            sources.extend(p.sources);
        }
    }
    Ok(sources)
}

pub fn predecessors(db: &Connection, disabled: &BTreeSet<String>) -> Result<BTreeSet<String>> {
    let mut stmt = db.prepare("SELECT id FROM paragraphs WHERE replaced_by=?1")?;
    let mut in_file = db.prepare(
        "SELECT paragraphs.id FROM paragraphs JOIN files ON files.id=paragraphs.file WHERE files.path=?1",
    )?;
    let mut todo: Vec<String> = disabled.iter().cloned().collect();
    for target in disabled {
        for id in in_file.query_map([target], |r| r.get::<_, String>(0))? {
            todo.push(id?);
        }
    }
    let mut found = BTreeSet::new();
    while let Some(id) = todo.pop() {
        for older in stmt.query_map([&id], |r| r.get::<_, String>(0))? {
            let older = older?;
            if found.insert(older.clone()) {
                todo.push(older);
            }
        }
    }
    Ok(found)
}

pub(super) fn records(db: &Connection, id: &str) -> Result<Vec<Paragraph>> {
    let records = db
        .prepare("SELECT record FROM paragraphs WHERE id=? ORDER BY file LIMIT 2")?
        .query_map([id], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(records
        .into_iter()
        .map(|s| serde_json::from_str(&s))
        .collect::<serde_json::Result<_>>()?)
}

pub fn targets(c: &Config, ids: &[String], retracting: Option<&str>) -> Result<Vec<Paragraph>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let db = synchronize(c)?;
    let mut result = Vec::new();
    for id in ids {
        ensure!(
            !id.is_empty(),
            problem("문단 번호가 비었습니다", Fix::CurrentParagraph)
        );
        let mut matches = records(&db, id)?;
        ensure!(
            !matches.is_empty(),
            problem(
                format!("찾을 수 없는 문단 번호입니다: {id}"),
                Fix::CurrentParagraph
            )
        );
        ensure!(
            matches.len() == 1,
            problem(
                format!("여러 문서에 같은 문단 번호가 있습니다: {id}"),
                Fix::AmbiguousParagraph
            )
        );
        ensure!(
            !result.iter().any(|p: &Paragraph| p.id == *id),
            problem(
                format!("대체 대상 번호를 두 번 지정했습니다: {id}"),
                Fix::CurrentParagraph
            )
        );
        let p = matches.pop().unwrap();
        ensure!(
            !c.hides(&p.path),
            problem(
                format!("찾을 수 없는 문단 번호입니다: {id}"),
                Fix::CurrentParagraph
            )
        );
        if let Some(next) = &p.replaced_by {
            return Err(problem(
                format!("이미 대체된 문단입니다: {id} (replaced_by: {next})"),
                if retracting.is_some() {
                    Fix::SupersededRetraction
                } else {
                    Fix::Superseded
                },
            ));
        }
        if let Some(by) = &p.retracted_by
            && retracting != Some(by.as_str())
        {
            return Err(problem(
                format!("이미 철회된 문단입니다: {id} (retracted_by: {by})"),
                if retracting.is_some() {
                    Fix::Retracted
                } else {
                    Fix::RetractedReplacement
                },
            ));
        }
        catalog::plain_path(&c.wiki, &c.wiki.join(&p.path))?;
        result.push(p);
    }
    Ok(result)
}

pub enum Target {
    Current(Vec<Paragraph>),
    Superseded,
    Waiting,
    Held,
    Missing,
}

pub struct Replacement {
    pub value: String,
    pub private: Option<bool>,
    pub target: Target,
}

impl Replacement {
    pub fn state(&self) -> &'static str {
        match self.target {
            Target::Current(_) => "반영됨",
            Target::Superseded => "이미 대체·철회됨",
            Target::Waiting => "대기 중",
            Target::Held => "보류됨",
            Target::Missing => "없음",
        }
    }
}

fn receipt_value(value: &str) -> bool {
    value.ends_with(".md")
}

pub fn replacements(c: &Config, values: &[String]) -> Result<Vec<Replacement>> {
    if values.is_empty() {
        return Ok(vec![]);
    }
    let ids: Vec<String> = values
        .iter()
        .filter(|v| !receipt_value(v))
        .cloned()
        .collect();
    let mut paragraphs = targets(c, &ids, None)?.into_iter();
    let db = synchronize(c)?;
    let mut result = Vec::new();
    for value in values {
        let found = if receipt_value(value) {
            receipt(c, &db, value)?
        } else {
            let p = paragraphs.next().unwrap();
            Replacement {
                value: value.clone(),
                private: Some(private_paragraph(c, &p)),
                target: Target::Current(vec![p]),
            }
        };
        ensure!(
            !result.iter().any(|r: &Replacement| r.value == found.value),
            problem(
                format!("대체 대상을 두 번 지정했습니다: {value}"),
                Fix::CurrentParagraph
            )
        );
        result.push(found);
    }
    Ok(result)
}

pub fn replaced(found: Vec<Replacement>) -> Vec<Paragraph> {
    let mut out: Vec<Paragraph> = Vec::new();
    for r in found {
        if let Target::Current(paragraphs) = r.target {
            for p in paragraphs {
                if !out.iter().any(|o| o.id == p.id) {
                    out.push(p);
                }
            }
        }
    }
    out
}

fn private_paragraph(c: &Config, p: &Paragraph) -> bool {
    c.private_path(Path::new(&p.path)) || p.sources.iter().any(|s| c.private_path(Path::new(s)))
}

fn receipt(c: &Config, db: &Connection, value: &str) -> Result<Replacement> {
    let (folder, name) = match value.rsplit_once('/') {
        Some((folder, name)) => (Some(folder), name),
        None => (None, value),
    };
    let declared = match folder {
        None => None,
        Some("inbox") => Some(false),
        Some(folder) if folder == format!("inbox/{PRIVATE_DIR}") => Some(true),
        Some(folder)
            if c.owner
                .as_ref()
                .is_some_and(|owner| folder == format!("inbox/{PERSONAL_DIR}/{owner}")) =>
        {
            Some(true)
        }
        Some(_) => {
            return Err(problem(
                format!(
                    "--replaces의 접수 이름은 wiki memo가 돌려준 file 값이어야 합니다: {value}"
                ),
                Fix::CurrentParagraph,
            ));
        }
    };
    ensure!(
        valid_name(name),
        problem(
            format!("접수 이름에 파일명으로 쓸 수 없는 문자가 있습니다: {value}"),
            Fix::CurrentParagraph
        )
    );
    let needle = serde_json::to_string(name)?;
    let needle = &needle[1..needle.len() - 1];
    let applied = db
        .prepare("SELECT record FROM paragraphs WHERE instr(record, ?) > 0")?
        .query_map([needle], |r| r.get::<_, String>(0))?
        .map(|record| Ok(serde_json::from_str::<Paragraph>(&record?)?))
        .filter(|p: &Result<Paragraph>| {
            p.as_ref().map_or(true, |p| {
                !c.hides(&p.path)
                    && p.sources.iter().any(|s| {
                        s.starts_with("raw/")
                            && Path::new(s).file_name().and_then(|f| f.to_str()) == Some(name)
                    })
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let (private, target) = if applied.is_empty() {
        let mut located = (declared, Target::Missing);
        for (dir, held) in [("inbox", false), ("inbox/보류", true)] {
            for (private, dir) in [
                (false, dir.to_owned()),
                (true, format!("{dir}/{PRIVATE_DIR}")),
            ] {
                if c.wiki.join(format!("{dir}/{name}")).is_file() {
                    located = (
                        Some(private),
                        if held { Target::Held } else { Target::Waiting },
                    );
                }
            }
        }
        if let Some(owner) = &c.owner
            && c.wiki
                .join(format!("inbox/{PERSONAL_DIR}/{owner}/{name}"))
                .is_file()
        {
            located = (Some(true), Target::Waiting);
        }
        located
    } else {
        let private = applied.iter().any(|p| private_paragraph(c, p));
        let current: Vec<_> = applied
            .into_iter()
            .filter(|p| p.replaced_by.is_none() && p.retracted_by.is_none())
            .collect();
        for p in &current {
            catalog::plain_path(&c.wiki, &c.wiki.join(&p.path))?;
        }
        let target = if current.is_empty() {
            Target::Superseded
        } else {
            Target::Current(current)
        };
        (Some(private), target)
    };
    Ok(Replacement {
        value: value.to_owned(),
        private,
        target,
    })
}

pub struct Match {
    pub paragraph: Paragraph,
    pub previous: bool,
}

pub fn lookup(
    db: &Connection,
    c: &Config,
    query: &str,
    history: bool,
    limit: usize,
) -> Result<Vec<Match>> {
    if query.is_empty() {
        return Ok(vec![]);
    }
    let scope = c.scope.as_ref().map(|s| format!("{s}/"));
    let mut stmt = if is_paragraph_id(query) {
        db.prepare(
            "SELECT p.record FROM paragraphs p JOIN files f ON f.id=p.file
        WHERE p.id=?1 AND (?2 IS NULL OR substr(path,1,length(?2))=?2)",
        )?
    } else {
        db.prepare("SELECT p.record FROM search JOIN paragraphs p ON p.rowid=search.rowid JOIN files f ON f.id=p.file
        WHERE search MATCH ?1 AND (?2 IS NULL OR substr(path,1,length(?2))=?2)
        ORDER BY bm25(search,3,3,1),p.rowid DESC")?
    };
    let mut rows = stmt.query(params![query, scope])?;
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    'rows: while let Some(row) = rows.next()? {
        let mut p: Paragraph = serde_json::from_str(&row.get::<_, String>(0)?)?;
        if c.hides(&p.path) || p.id.is_empty() && !c.denies_body(&p.path) {
            continue;
        }
        let mut chain = BTreeSet::new();
        loop {
            if !chain.insert(p.id.clone()) || scope.as_ref().is_some_and(|s| !p.path.starts_with(s))
            {
                break;
            }
            if p.retracted_by.is_some() && !history {
                break;
            }
            let next = p.replaced_by.clone();
            let source_path = p.path.clone();
            let restricted = c.denies_body(&p.path);
            let key = if restricted {
                p.path.clone()
            } else {
                format!("{}\0{}", p.path, p.id)
            };
            if (restricted || history || next.is_none()) && seen.insert(key) {
                found.push(p);
                if found.len() >= limit {
                    break 'rows;
                }
            }
            if restricted {
                break;
            }
            let Some(id) = next else { break };
            let same_file: Option<String> = db.query_row("SELECT record FROM paragraphs JOIN files ON files.id=paragraphs.file WHERE paragraphs.id=? AND files.path=?", params![id,source_path],|r|r.get(0)).optional()?;
            p = if let Some(record) = same_file {
                serde_json::from_str(&record)?
            } else {
                let mut matches = records(db, &id)?;
                if matches.len() != 1 {
                    break;
                }
                matches.pop().unwrap()
            };
        }
    }
    if found.is_empty() {
        return Ok(vec![]);
    }
    let replaced = db
        .prepare("SELECT DISTINCT replaced_by FROM paragraphs WHERE replaced_by IS NOT NULL")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<BTreeSet<_>>>()?;
    Ok(found
        .into_iter()
        .map(|paragraph| Match {
            previous: replaced.contains(&paragraph.id),
            paragraph,
        })
        .collect())
}

pub struct RawHit {
    pub path: String,
    pub title: String,
    pub heading: String,
    pub body: String,
    pub restricted: bool,
}

pub fn raw_lookup(
    db: &mut Connection,
    c: &Config,
    q: &str,
    limit: usize,
) -> Result<(Vec<RawHit>, usize)> {
    let dir = c.wiki.join("raw");
    if !dir.is_dir() {
        return Ok((vec![], 0));
    }
    storage::plain(&dir)?;
    let mut current = BTreeMap::new();
    inventory(&c.wiki, &dir, &mut current)?;
    current.retain(|path, _| !path.split('/').any(|part| part == "첨부"));
    if !unchanged(&indexed(db, "raw_files")?, &current) {
        index_raw(db, c, current)?;
    }
    let skipped: usize = db.query_row(
        "SELECT count(*) FROM raw_files WHERE excluded IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    let query = terms(q)
        .iter()
        .take(64)
        .map(|w| format!("\"{w}\""))
        .collect::<Vec<_>>()
        .join(" OR ");
    if query.is_empty() {
        return Ok((vec![], skipped));
    }
    let mut stmt = db.prepare(
        "SELECT f.path,f.title,p.heading,p.body FROM raw_search
        JOIN raw_paragraphs p ON p.rowid=raw_search.rowid JOIN raw_files f ON f.id=p.file
        WHERE raw_search MATCH ?1 ORDER BY bm25(raw_search,3,3,1),p.rowid DESC",
    )?;
    let mut rows = stmt.query([query])?;
    let mut hits = Vec::<RawHit>::new();
    let mut open = 0;
    while let Some(row) = rows.next()? {
        let path: String = row.get(0)?;
        if c.hides(&path) || hits.iter().any(|hit| hit.path == path) {
            continue;
        }
        let restricted = c.denies_body(&path);
        if restricted && hits.len() - open >= limit {
            continue;
        }
        let heading: String = row.get(2)?;
        let body: String = if restricted {
            String::new()
        } else {
            row.get(3)?
        };
        if !restricted
            && hits
                .iter()
                .any(|hit| !hit.restricted && hit.heading == heading && hit.body == body)
        {
            continue;
        }
        hits.push(RawHit {
            path,
            title: row.get(1)?,
            heading,
            body,
            restricted,
        });
        if !restricted {
            open += 1;
            if open >= limit {
                break;
            }
        }
    }
    Ok((hits, skipped))
}

fn index_raw(db: &mut Connection, c: &Config, current: BTreeMap<String, (i64, i64)>) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let old = indexed(&tx, "raw_files")?;
    for (name, (id, mtime, size)) in &old {
        if current.get(name) == Some(&(*mtime, *size)) {
            continue;
        }
        tx.execute(
            "DELETE FROM raw_search WHERE rowid IN (SELECT rowid FROM raw_paragraphs WHERE file=?)",
            [id],
        )?;
        tx.execute("DELETE FROM raw_paragraphs WHERE file=?", [id])?;
        tx.execute("DELETE FROM raw_files WHERE id=?", [id])?;
    }
    let words = |s: &str| terms(s).into_iter().collect::<Vec<_>>().join(" ");
    for (name, (mtime, size)) in current {
        if old
            .get(&name)
            .is_some_and(|(_, m, s)| (*m, *s) == (mtime, size))
        {
            continue;
        }
        let path = c.wiki.join(&name);
        catalog::plain_path(&c.wiki, &path)?;
        let body = String::from_utf8(fs::read(&path)?).ok();
        let excluded = match &body {
            None => Some("UTF-8 아님"),
            Some(text) => sensitive(&name).or_else(|| sensitive(text)),
        };
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(&name);
        let title = body
            .as_deref()
            .and_then(catalog::document_title)
            .unwrap_or(stem);
        tx.execute(
            "INSERT INTO raw_files(path,mtime,size,excluded,title) VALUES(?,?,?,?,?)",
            params![name, mtime, size, excluded, title],
        )?;
        let file = tx.last_insert_rowid();
        let Some(text) = body.as_deref().filter(|_| excluded.is_none()) else {
            continue;
        };
        let indexed_title = words(&format!("{name} {title}"));
        for p in paragraph::parse(&name, text) {
            tx.execute(
                "INSERT INTO raw_paragraphs(file,heading,body) VALUES(?,?,?)",
                params![file, p.heading, p.body],
            )?;
            tx.execute(
                "INSERT INTO raw_search(rowid,title,heading,words) VALUES(?,?,?,?)",
                params![
                    tx.last_insert_rowid(),
                    indexed_title,
                    words(&p.heading),
                    words(&p.body)
                ],
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn named_topics(c: &Config, memo_title: &str) -> Result<Vec<(usize, String)>> {
    let db = synchronize(c)?;
    let wanted = terms(memo_title);
    let mut named = Vec::new();
    let mut query = db.prepare("SELECT path,title FROM files")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let path: String = row.get(0)?;
        let heading: Option<String> = row.get(1)?;
        if c.hides(&path) {
            continue;
        }
        let stem = Path::new(&path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let score = [stem, heading.as_deref().unwrap_or("")]
            .into_iter()
            .map(terms)
            .filter(|name| !name.is_empty() && name.is_subset(&wanted))
            .map(|name| name.len())
            .max();
        if let Some(score) = score {
            named.push((score, path));
        }
    }
    Ok(named)
}

pub enum TopicRefusal {
    Missing { similar: Vec<String> },
    Protected,
    Excluded { kind: String },
}

impl std::fmt::Display for TopicRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing { similar } if similar.is_empty() => {
                f.write_str("지정한 문서가 없습니다")
            }
            Self::Missing { similar } => write!(
                f,
                "지정한 문서가 없습니다 · 비슷한 문서: {}",
                similar.join(", ")
            ),
            Self::Protected => f.write_str("지정한 문서는 보호 문서입니다"),
            Self::Excluded { kind } => write!(
                f,
                "지정한 문서가 민감정보 패턴({kind})으로 색인에서 빠져 있습니다 · 사서 현황의 목록을 확인하십시오"
            ),
        }
    }
}

pub fn topic_refusal(c: &Config, topic: &str, allow_new: bool) -> Result<Option<TopicRefusal>> {
    let db = synchronize(c)?;
    if topic_path(topic) {
        if c.denies_body(topic) {
            return Ok(Some(TopicRefusal::Protected));
        }
        let indexed = db
            .query_row("SELECT excluded FROM files WHERE path=?", [topic], |r| {
                r.get::<_, Option<String>>(0)
            })
            .optional()?;
        match indexed {
            Some(None) => return Ok(None),
            Some(Some(kind)) => return Ok(Some(TopicRefusal::Excluded { kind })),
            None if allow_new && sensitive(topic).is_none() => return Ok(None),
            None => {}
        }
    }
    let file_name = |path: &str| {
        let file = path.rsplit('/').next().unwrap_or(path);
        file.strip_suffix(".md")
            .unwrap_or(file)
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let wanted = file_name(topic);
    let similar = db
        .prepare("SELECT path FROM files WHERE excluded IS NULL ORDER BY path")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter(|path| topic_path(path) && file_name(path) == wanted && !c.denies_body(path))
        .take(3)
        .collect();
    Ok(Some(TopicRefusal::Missing { similar }))
}

pub fn best_named(named: &[(usize, String)], keep: impl Fn(&str) -> bool) -> Option<String> {
    let kept = named.iter().filter(|(_, path)| keep(path));
    let top = kept.clone().map(|(score, _)| *score).max()?;
    let mut best = kept.filter(|(score, _)| *score == top);
    let (_, path) = best.next()?;
    best.next().is_none().then(|| path.clone())
}

pub fn excluded(db: &Connection, c: &Config, scope: Option<&str>) -> Result<Vec<(String, String)>> {
    let prefix = scope.map(|s| format!("{s}/"));
    Ok(db
        .prepare("SELECT path,excluded FROM files WHERE excluded IS NOT NULL AND (?1 IS NULL OR substr(path,1,length(?1))=?1) ORDER BY path")?
        .query_map([prefix], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))?
        .filter(|row| row.as_ref().map_or(true, |(path, _)| !c.hides(path)))
        .map(|row| row.map(|(path, kind)| (catalog::display_path(&path), kind)))
        .collect::<rusqlite::Result<_>>()?)
}

pub fn document_links(c: &Config, db: &Connection) -> Result<BTreeMap<String, Vec<String>>> {
    let mut map = BTreeMap::<String, Vec<String>>::new();
    let mut query=db.prepare("SELECT files.path,links.target FROM files LEFT JOIN links ON files.id=links.file ORDER BY files.path")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let links = map.entry(row.get(0)?).or_default();
        if let Some(target) = row.get::<_, Option<String>>(1)? {
            links.push(target);
        }
    }
    for name in ["index.md", "log.md"] {
        let path = c.wiki.join(name);
        catalog::plain_path(&c.wiki, &path)?;
        if !storage::text_file(&path)? {
            continue;
        }
        let text = fs::read_to_string(path)?;
        map.insert(
            name.into(),
            catalog::LINKS
                .captures_iter(&text)
                .map(|l| l[1].to_string())
                .collect(),
        );
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(c: &Config, name: &str, text: &str) {
        let path = c.wiki.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn matches(db: &Connection, word: &str) -> i64 {
        db.query_row(
            "SELECT count(*) FROM search WHERE search MATCH ?",
            [format!("\"{word}\"")],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn unchanged_files_are_read_while_another_writer_holds_the_lock() {
        let c = test_config("sync-unchanged");
        write(&c, "wiki/a.md", "# 가\n\n## 절\n\n첫 문서 본문\n");
        write(
            &c,
            "raw/2026-12-20/20261220-1-bob-note.md",
            "---\n제목: 메모\n---\n원자료 본문\n",
        );
        let mut db = synchronize(&c).unwrap();
        raw_lookup(&mut db, &c, "원자료", 5).unwrap();
        drop(db);
        let writer = Connection::open(c.state.join("search.sqlite3")).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        let mut db = synchronize(&c).unwrap();
        let (hits, skipped) = raw_lookup(&mut db, &c, "원자료", 5).unwrap();
        assert_eq!(
            (hits.len(), hits[0].path.as_str(), skipped),
            (1, "raw/2026-12-20/20261220-1-bob-note.md", 0)
        );
        writer.execute_batch("ROLLBACK").unwrap();
    }

    #[test]
    fn changed_files_are_reindexed_and_unchanged_ones_kept() {
        let c = test_config("sync-changed");
        write(&c, "wiki/a.md", "# 가\n\n## 절\n\n가나다 본문\n");
        write(&c, "wiki/b.md", "# 나\n\n## 절\n\n옛날 낱말\n");
        write(&c, "wiki/c.md", "# 다\n\n## 절\n\n지울 문서\n");
        synchronize(&c).unwrap();
        let a = c.wiki.join("wiki/a.md");
        let modified = fs::metadata(&a).unwrap().modified().unwrap();
        write(&c, "wiki/a.md", "# 가\n\n## 절\n\n라마바 본문\n");
        fs::File::options()
            .write(true)
            .open(&a)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        write(&c, "wiki/b.md", "# 나\n\n## 절\n\n새로운 낱말이 들어간 본문\n");
        fs::remove_file(c.wiki.join("wiki/c.md")).unwrap();
        write(&c, "wiki/d.md", "# 라\n\n## 절\n\n추가 문서\n");
        let db = synchronize(&c).unwrap();
        assert_eq!((matches(&db, "가나다"), matches(&db, "라마바")), (1, 0));
        assert_eq!((matches(&db, "새로운"), matches(&db, "옛날")), (1, 0));
        assert_eq!((matches(&db, "지울"), matches(&db, "추가")), (0, 1));
    }
}
