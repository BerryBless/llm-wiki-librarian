use super::*;
use std::process::ExitCode;

pub const DENIAL: &str = "공개 문서 경로와 편집자 허용 명령을 확인하십시오.";

#[derive(Serialize, Deserialize)]
pub struct GuardContext {
    pub wiki_dir: String,
    pub state_file: String,
    #[serde(default)]
    pub report_state_file: Option<String>,
    pub limits: GuardLimits,
}

#[derive(Serialize, Deserialize)]
pub struct GuardLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_folder: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub never_send: Vec<String>,
}

#[derive(Deserialize)]
pub struct HookEvent {
    pub tool_name: String,
    pub tool_input: Value,
    #[serde(default)]
    pub cwd: Option<Value>,
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Deny,
    Allow,
    AllowRewritten(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Reach {
    File,
    Listing,
    Tree,
    StateRead,
}

static COMMAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\A(?:[ \t\w.,/+@%:=~-]|'[^']*'|"[^"$`\\!]*")+\z"#).unwrap());
static UNIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A(?:[\w@][\w@.-]*)\z").unwrap());
static GIT_LOG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A(?:--oneline|--no-decorate|-[0-9]+)\z").unwrap());
static HELD_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[/\\]|\.\.|^-").unwrap());
static SEARCH_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A(?:[\w /*?.-]+)\z").unwrap());
static SECRET_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:^|[-_. ])(?:secrets?|passwords?|tokens?|api[-_]?keys?|id_rsa|id_ed25519)(?:$|[-_. ])",
    )
    .unwrap()
});

pub fn main() -> ExitCode {
    std::panic::set_hook(Box::new(|_| {}));
    let verdict = std::panic::catch_unwind(judge).unwrap_or(Verdict::Deny);
    let printed = match &verdict {
        Verdict::Deny => false,
        Verdict::Allow => true,
        Verdict::AllowRewritten(command) => {
            let decision = json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow","updatedInput":{"command":command}}});
            writeln!(io::stdout().lock(), "{decision}").is_ok()
        }
    };
    if printed {
        return ExitCode::SUCCESS;
    }
    let _ = writeln!(io::stderr().lock(), "{DENIAL}");
    ExitCode::from(2)
}

fn judge() -> Verdict {
    let Ok(event) = serde_json::from_reader::<_, HookEvent>(io::stdin().lock()) else {
        return Verdict::Deny;
    };
    let Some(context) = env::var("WIKI_EDITOR_CONTEXT")
        .ok()
        .and_then(|text| serde_json::from_str::<GuardContext>(&text).ok())
    else {
        return Verdict::Deny;
    };
    decide(&event, &context)
}

pub fn decide(event: &HookEvent, context: &GuardContext) -> Verdict {
    let judged = (|| -> io::Result<Verdict> {
        if !allowed(event, context)? {
            return Ok(Verdict::Deny);
        }
        Ok(match public_listing(event, context)? {
            Some(command) => Verdict::AllowRewritten(command),
            None => Verdict::Allow,
        })
    })();
    judged.unwrap_or(Verdict::Deny)
}

fn refused() -> io::Error {
    io::Error::other("refused")
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn state_dir(context: &GuardContext) -> PathBuf {
    Path::new(&context.state_file)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

fn pure_path(value: &str, base: &Path) -> Option<PathBuf> {
    if value.starts_with("//") && !value.starts_with("///") {
        return None;
    }
    let joined = base.join(value);
    Some(
        joined
            .components()
            .filter(|c| *c != std::path::Component::CurDir)
            .collect(),
    )
}

fn settled(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(_) => path.canonicalize().is_ok_and(|real| real == path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => parent
                .canonicalize()
                .is_ok_and(|real| real.join(name) == path),
            _ => false,
        },
        Err(_) => false,
    }
}

fn segment_matches(part: &str, pattern: &str) -> bool {
    glob::Pattern::new(pattern).map_or(true, |p| {
        p.matches_with(
            part,
            glob::MatchOptions {
                case_sensitive: true,
                require_literal_separator: false,
                require_literal_leading_dot: false,
            },
        )
    })
}

fn pattern_matches(parts: &[String], pattern: &[&str]) -> bool {
    let mut reach = vec![vec![false; pattern.len() + 1]; parts.len() + 1];
    reach[parts.len()][pattern.len()] = true;
    for i in (0..=parts.len()).rev() {
        for j in (0..pattern.len()).rev() {
            reach[i][j] = if pattern[j] == "**" {
                reach[i][j + 1] || (i < parts.len() && reach[i + 1][j])
            } else {
                i < parts.len() && segment_matches(&parts[i], pattern[j]) && reach[i + 1][j + 1]
            };
        }
    }
    reach[0][0]
}

fn protected(path: &Path, wiki: &Path, limits: &GuardLimits) -> io::Result<bool> {
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Ok(true);
    }
    let relative = path.strip_prefix(wiki).map_err(|_| refused())?;
    let parts = relative
        .components()
        .map(|c| {
            c.as_os_str()
                .to_str()
                .map(str::to_lowercase)
                .ok_or_else(refused)
        })
        .collect::<io::Result<Vec<_>>>()?;
    let joined = parts.join("/");
    let private = limits
        .private_folder
        .as_deref()
        .unwrap_or("")
        .to_lowercase();
    let private = private.trim_matches('/');
    if !private.is_empty() && (joined == private || joined.starts_with(&format!("{private}/"))) {
        return Ok(true);
    }
    if parts.iter().any(|part| {
        part.starts_with('.')
            || part == PRIVATE_DIR
            || part == PERSONAL_DIR
            || part.contains("credential")
            || SECRET_NAME.is_match(part)
            || part.ends_with(".pem")
            || part.ends_with(".key")
    }) {
        return Ok(true);
    }
    Ok(limits.never_send.iter().any(|pattern| {
        let pattern = pattern.to_lowercase();
        pattern_matches(&parts, &pattern.split('/').collect::<Vec<_>>())
    }))
}

fn text_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_lowercase().as_str(), "md" | "txt"))
}

fn readable(value: &str, context: &GuardContext, reach: Reach) -> io::Result<bool> {
    let Some(path) = pure_path(value, &state_dir(context)) else {
        return Ok(false);
    };
    readable_path(&path, context, reach)
}

fn readable_path(path: &Path, context: &GuardContext, reach: Reach) -> io::Result<bool> {
    if !settled(path) {
        return Ok(false);
    }
    if path == Path::new(&context.state_file)
        || context
            .report_state_file
            .as_deref()
            .is_some_and(|f| path == Path::new(f))
    {
        return Ok(path.is_file() || (reach == Reach::StateRead && !path.exists()));
    }
    if !path.exists() {
        return Ok(false);
    }
    let wiki = Path::new(&context.wiki_dir);
    if !["wiki", "raw"]
        .iter()
        .any(|base| path.starts_with(wiki.join(base)))
    {
        return Ok(false);
    }
    if protected(path, wiki, &context.limits)? {
        return Ok(false);
    }
    if path.is_file() {
        return Ok(text_file(path));
    }
    if !path.is_dir() {
        return Ok(false);
    }
    match reach {
        Reach::Listing => Ok(true),
        Reach::Tree => tree_readable(path, wiki, &context.limits),
        Reach::File | Reach::StateRead => Ok(false),
    }
}

fn tree_readable(dir: &Path, wiki: &Path, limits: &GuardLimits) -> io::Result<bool> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let item = entry.path();
        if protected(&item, wiki, limits)? {
            return Ok(false);
        }
        let readable = if entry.file_type()?.is_dir() {
            tree_readable(&item, wiki, limits)?
        } else {
            item.is_file() && text_file(&item)
        };
        if !readable {
            return Ok(false);
        }
    }
    Ok(true)
}

fn lint_args(values: &[String]) -> bool {
    match values {
        [] => true,
        [only] => only == "--summary",
        _ => {
            let mut seen = Vec::new();
            values.chunks(2).all(|pair| match pair {
                [flag, value] if !seen.contains(flag) => {
                    seen.push(flag.clone());
                    match flag.as_str() {
                        "--rule" => {
                            !value.is_empty()
                                && value.chars().all(|ch| ch.is_ascii_lowercase() || ch == '_')
                        }
                        "--limit" => {
                            !value.is_empty()
                                && value.len() <= 4
                                && value.chars().all(|ch| ch.is_ascii_digit())
                        }
                        _ => false,
                    }
                }
                _ => false,
            })
        }
    }
}

fn bash_allowed(command: &str, context: &GuardContext) -> io::Result<bool> {
    if !COMMAND.is_match(command) {
        return Ok(false);
    }
    let Some(words) = shlex::split(command) else {
        return Ok(false);
    };
    let Some((tool, args)) = words.split_first() else {
        return Ok(false);
    };
    let paths = |args: &[String], reach: Reach| -> io::Result<bool> {
        for arg in args {
            if arg.starts_with('-') || !readable(arg, context, reach)? {
                return Ok(false);
            }
        }
        Ok(true)
    };
    match tool.as_str() {
        "ls" => return Ok(!args.is_empty() && paths(args, Reach::Listing)?),
        "cat" => return Ok(!args.is_empty() && paths(args, Reach::File)?),
        "grep" => {
            let args = args.strip_prefix(&["-n".to_string()][..]).unwrap_or(args);
            return Ok(args.len() >= 3 && args[0] == "-e" && paths(&args[2..], Reach::File)?);
        }
        "systemctl" => {
            return Ok(args.len() == 3
                && args[0] == "--user"
                && args[1] == "status"
                && UNIT.is_match(&args[2]));
        }
        "git" => {
            return Ok(args.first().is_some_and(|a| a == "log")
                && args[1..].iter().all(|a| GIT_LOG.is_match(a)));
        }
        "wiki" => {}
        _ => return Ok(false),
    }
    let Some((sub, values)) = args.split_first() else {
        return Ok(false);
    };
    let options: &[&str] = match sub.as_str() {
        "lint" => return Ok(lint_args(values)),
        "held" => {
            return Ok(values.is_empty()
                || (values.len() == 1 && !HELD_NAME.is_match(catalog::held_file(&values[0]))));
        }
        "ask" => &["--history", "--limit"],
        "memo"
            if values.first().is_some_and(|v| v == "--editor")
                && values.iter().any(|v| v == "--body") =>
        {
            &[
                "--editor",
                "--title",
                "--evidence",
                "--body",
                "--topic",
                "--replaces",
                "--retracts",
                "--held",
                "--project",
            ]
        }
        "editor-record" => &["--rule", "--paragraph", "--held", "--result", "--note"],
        "editor-report"
            if context
                .report_state_file
                .as_deref()
                .is_some_and(|f| !f.is_empty()) =>
        {
            return Ok(values.len() == 1 && values[0] == "--dry-run");
        }
        _ => return Ok(false),
    };
    Ok(values
        .iter()
        .all(|v| !v.starts_with('-') || options.contains(&v.as_str())))
}

fn allowed(event: &HookEvent, context: &GuardContext) -> io::Result<bool> {
    fn text(value: Option<&Value>) -> io::Result<&str> {
        value.and_then(Value::as_str).ok_or_else(refused)
    }
    let data = event.tool_input.as_object().ok_or_else(refused)?;
    match event.tool_name.as_str() {
        "Read" => readable(text(data.get("file_path"))?, context, Reach::StateRead),
        "Glob" | "Grep" => {
            let cwd = event.cwd.as_ref().ok_or_else(refused)?;
            let key = if event.tool_name == "Glob" {
                "pattern"
            } else {
                "glob"
            };
            match data.get(key) {
                Some(Value::String(pattern)) if !pattern.is_empty() => {
                    if pattern.starts_with(['/', '~', '-'])
                        || pattern.contains("..")
                        || !SEARCH_PATTERN.is_match(pattern)
                    {
                        return Ok(false);
                    }
                }
                value if truthy(value) => return Err(refused()),
                _ => {}
            }
            readable(
                text(Some(data.get("path").unwrap_or(cwd)))?,
                context,
                Reach::Tree,
            )
        }
        "Bash" => {
            if truthy(data.get("run_in_background")) {
                return Ok(false);
            }
            bash_allowed(text(data.get("command"))?, context)
        }
        _ => Ok(false),
    }
}

fn public_listing(event: &HookEvent, context: &GuardContext) -> io::Result<Option<String>> {
    if event.tool_name != "Bash" {
        return Ok(None);
    }
    let command = event.tool_input["command"].as_str().ok_or_else(refused)?;
    let words = shlex::split(command).ok_or_else(refused)?;
    let Some((tool, args)) = words.split_first() else {
        return Err(refused());
    };
    if tool != "ls" {
        return Ok(None);
    }
    let base = state_dir(context);
    let mut entries = Vec::new();
    for arg in args {
        let path = pure_path(arg, &base).ok_or_else(refused)?;
        if path.is_dir() {
            let mut children = fs::read_dir(&path)?
                .map(|entry| entry.map(|e| e.path()))
                .collect::<io::Result<Vec<_>>>()?;
            children.sort();
            for child in children {
                if readable_path(&child, context, Reach::Listing)? {
                    entries.push(child.to_str().ok_or_else(refused)?.to_owned());
                }
            }
        } else {
            entries.push(path.to_str().ok_or_else(refused)?.to_owned());
        }
    }
    if entries.is_empty() {
        return Ok(Some("ls -d -- .".into()));
    }
    let words = ["ls", "-d", "--"]
        .into_iter()
        .chain(entries.iter().map(String::as_str));
    shlex::try_join(words).map(Some).map_err(|_| refused())
}
