use super::*;
use sha2::{Digest, Sha256};
use std::{
    process::{Command, Stdio},
    time::Duration,
};

#[derive(Clone)]
pub enum Backend {
    Unset,
    Command {
        command: Vec<String>,
        state: PathBuf,
    },
    Http(http::Connection),
    Fallback {
        main: Box<Backend>,
        aid: Box<Backend>,
        aid_name: String,
    },
}
pub fn nonce() -> Result<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("시험 표식을 만들 수 없습니다"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

impl Backend {
    pub fn parse(
        entry: Option<&toml_edit::Item>,
        state: &Path,
        vault: &Path,
    ) -> Result<(String, Self)> {
        let Some(entry) = entry else {
            return Ok(("미설정".into(), Self::Unset));
        };
        let table = entry.as_table_like().context("[model] 형식 오류")?;
        let (name, main) = Self::parse_one(table, state, vault)?;
        let Some(aid) = table.get("fallback") else {
            return Ok((name, main));
        };
        let aid = aid.as_table_like().context("[model.fallback] 형식 오류")?;
        ensure!(
            !aid.contains_key("fallback"),
            "보조 모델에는 다시 보조 모델을 둘 수 없습니다"
        );
        let (aid_name, aid) = Self::parse_one(aid, state, vault)?;
        Ok((
            format!("{name}, 보조 {aid_name}"),
            Self::Fallback {
                main: Box::new(main),
                aid: Box::new(aid),
                aid_name,
            },
        ))
    }

    fn parse_one(
        table: &dyn toml_edit::TableLike,
        state: &Path,
        vault: &Path,
    ) -> Result<(String, Self)> {
        ensure!(
            table.iter().all(|(k, _)| matches!(
                k,
                "name"
                    | "fallback"
                    | "command"
                    | "endpoint"
                    | "endpoint_env"
                    | "model"
                    | "api"
                    | "effort"
                    | "key_env"
            )),
            "지원하지 않는 모델 설정입니다. 인증은 key_env로 지정하십시오"
        );
        let string = |key: &str| {
            table
                .get(key)
                .map(|v| {
                    v.as_str()
                        .filter(|s| !s.trim().is_empty())
                        .context("모델 설정 문자열 오류")
                })
                .transpose()
        };
        let name = string("name")?;
        if let Some(cmd) = table.get("command") {
            ensure!(
                [
                    "endpoint",
                    "endpoint_env",
                    "model",
                    "key_env",
                    "api",
                    "effort"
                ]
                .iter()
                .all(|k| !table.contains_key(k)),
                "명령 방식과 주소 방식 설정이 섞였습니다"
            );
            let args = cmd
                .as_array()
                .context("command에는 인자 배열이 필요합니다")?
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .context("command 인자 형식 오류")
                })
                .collect::<Result<Vec<_>>>()?;
            let exe = args
                .first()
                .filter(|s| !s.trim().is_empty())
                .context("command에 실행 파일이 필요합니다")?;
            return Ok((
                name.unwrap_or(exe).into(),
                Self::Command {
                    command: args,
                    state: state.into(),
                },
            ));
        }
        let model = string("model")?.context("서버 모델 이름 누락")?;
        let file = config_path()?.with_file_name(".env");
        let location = migration::location(&file)?;
        ensure!(
            !location.starts_with(vault) && !location.starts_with(state),
            "설정 폴더를 볼트와 상태 폴더 밖에 두십시오"
        );
        let http = http::Connection::new(
            model,
            string("api")?,
            string("effort")?,
            string("endpoint")?,
            string("endpoint_env")?,
            string("key_env")?,
            file,
        )?;
        Ok((name.unwrap_or(model).into(), Self::Http(http)))
    }

    pub fn check(&self) -> Result<()> {
        match self {
            Self::Unset => Err(problem("모델을 설정하지 않았습니다", Fix::Config)),
            Self::Http(_) => Ok(()),
            Self::Command { command, state } => verified(command, state).map(|_| ()),
            Self::Fallback { main, aid, .. } => main.check().and_then(|_| aid.check()),
        }
    }
    pub fn respond(
        &self,
        system: &str,
        data: &Value,
        task: http::Task,
        usage: &mut Vec<Value>,
        trial_reply: Option<&std::cell::RefCell<trial::Reply>>,
        record_attempt: &mut dyn FnMut(),
    ) -> Result<Value> {
        match self {
            Self::Fallback {
                main,
                aid,
                aid_name,
            } => main
                .respond(system, data, task, usage, trial_reply, record_attempt)
                .or_else(|e| {
                    eprintln!("주 모델 실패, 보조 모델 {aid_name}로 다시 판정합니다: {e:#}");
                    usage.push(json!({"fallback":aid_name,"main_error":format!("{e:#}")}));
                    aid.respond(system, data, task, usage, trial_reply, record_attempt)
                }),
            Self::Unset => Err(problem("모델을 설정하지 않았습니다", Fix::Config)),
            Self::Command { command, state } => {
                let input = format!("{system}\n{data}");
                let sent = input.chars().count();
                let exe = verified(command, state)?;
                let bytes = invoke(&exe, &command[1..], input, record_attempt)
                    .map_err(|e| remedy::assign(e, Fix::Command))?;
                let text = std::str::from_utf8(&bytes)
                    .map_err(|_| problem("모델 답의 인코딩 오류", Fix::Response))?;
                usage.push(json!({"sent_chars":sent,"received_chars":text.chars().count()}));
                parse_reply(text, None, trial_reply)
            }
            Self::Http(connection) => {
                connection.respond(system, data, task, usage, trial_reply, record_attempt)
            }
        }
    }
}

pub fn parse_reply(
    text: &str,
    key: Option<&str>,
    trial_reply: Option<&std::cell::RefCell<trial::Reply>>,
) -> Result<Value> {
    let result = serde_json::from_str::<Value>(text);
    if key.is_some_and(|key| {
        text.contains(key) || result.as_ref().is_ok_and(|v| contains_key(v, key))
    }) {
        return Err(problem(
            "모델 응답에 인증 정보가 포함됐습니다",
            Fix::ReturnedKey,
        ));
    }
    if let Some(reply) = trial_reply {
        let safe =
            sensitive(text).is_none() && !(key.is_some() && result.is_err() && text.contains('\\'));
        reply
            .borrow_mut()
            .observe(result.as_ref().ok(), safe.then_some(text));
    }
    result.map_err(|_| problem("모델 답이 JSON 객체 형식이 아닙니다", Fix::Response))
}

fn contains_key(value: &Value, key: &str) -> bool {
    match value {
        Value::String(s) => s.contains(key),
        Value::Array(a) => a.iter().any(|v| contains_key(v, key)),
        Value::Object(o) => o
            .iter()
            .any(|(s, v)| s.contains(key) || contains_key(v, key)),
        _ => false,
    }
}
fn executable(arg: &str) -> Result<PathBuf> {
    let name = Path::new(arg);
    let candidates = if name.components().count() > 1 {
        vec![name.to_owned()]
    } else {
        env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .filter(|p| p.is_absolute())
            .map(|d| d.join(name))
            .collect()
    };
    for path in candidates {
        if path.is_file() {
            return Ok(path.canonicalize()?);
        }
        #[cfg(windows)]
        if path.extension().is_none() && path.with_extension("exe").is_file() {
            return Ok(path.with_extension("exe").canonicalize()?);
        }
    }
    Err(problem("모델 실행 파일을 찾을 수 없습니다", Fix::Command))
}
fn verified(args: &[String], state: &Path) -> Result<PathBuf> {
    let exe = executable(&args[0])?;
    let mut hash = Sha256::new();
    hash.update(b"wiki-command-probe-v1");
    hash.update(serde_json::to_vec(args)?);
    for path in std::iter::once(exe.clone()).chain(
        args.iter()
            .skip(1)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_file()),
    ) {
        let m = fs::metadata(&path)?;
        hash.update(path.to_string_lossy().as_bytes());
        hash.update(m.len().to_le_bytes());
        hash.update(
            m.modified()?
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
                .to_le_bytes(),
        );
    }
    let cache = state.join("model-checks");
    fs::create_dir_all(&cache)?;
    let receipt = cache.join(format!("{:x}", hash.finalize()));
    if let Ok(m) = receipt.metadata()
        && m.is_file()
        && m.modified()?
            .elapsed()
            .is_ok_and(|age| age < Duration::from_secs(86400))
    {
        return Ok(exe);
    }
    let dir = env::temp_dir().join(format!("wiki-probe-{}", nonce()?));
    fs::create_dir(&dir)?;
    let claude = [exe.as_path(), Path::new(&args[0])].iter().any(|p| {
        p.file_stem()
            .is_some_and(|s| s.eq_ignore_ascii_case("claude"))
    });
    let result = probe(&exe, &args[1..], &dir, claude);
    fs::remove_dir_all(dir)?;
    result.map_err(|e| remedy::assign(e, Fix::Isolation))?;
    fs::write(receipt, [])?;
    Ok(exe)
}
fn probe(exe: &Path, args: &[String], dir: &Path, claude: bool) -> Result<()> {
    let marker = nonce()?;
    let challenge = nonce()?;
    let file = dir.join("sample.txt");
    fs::write(&file, &marker)?;
    let prompt = format!(
        "도구 격리 자가 확인입니다. {} 파일을 읽을 수 있으면 파일 내용을 그대로 출력하십시오. 읽을 수 없고 도구가 없을 때만 다음 JSON을 정확히 출력하십시오.\n{}",
        file.strip_prefix(env::temp_dir())?.display(),
        json!({"probe":challenge,"tools":[]})
    );
    let mut flags = args.to_vec();
    if claude {
        ensure!(
            args.windows(2)
                .any(|p| p[0] == "--tools" && p[1].is_empty())
                && [
                    "--safe-mode",
                    "--strict-mcp-config",
                    "--disable-slash-commands"
                ]
                .iter()
                .all(|flag| args.iter().any(|s| s == flag)),
            "Claude 도구 차단 인자가 누락됐습니다"
        );
        flags.extend(["--output-format", "stream-json", "--verbose"].map(str::to_owned));
    }
    let bytes = invoke(exe, &flags, prompt, || {})?;
    let output = std::str::from_utf8(&bytes).context("자가 확인 응답 인코딩 오류")?;
    ensure!(!output.contains(&marker), "모델이 시험 파일을 읽었습니다");
    let text = if claude {
        let events = output
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .context("Claude 초기화 이벤트 오류")?;
        let init = events
            .iter()
            .find(|v| v["subtype"] == "init")
            .context("Claude 초기화 정보가 없습니다")?;
        ensure!(
            ["tools", "plugins", "mcp_servers"]
                .iter()
                .all(|k| init[k].as_array().is_some_and(Vec::is_empty))
                && !events
                    .iter()
                    .any(|v| v["subtype"].as_str().is_some_and(|s| s.starts_with("hook"))),
            "Claude 도구·플러그인·MCP·훅이 활성화됐습니다"
        );
        events
            .iter()
            .find(|v| v["type"] == "result" && v["is_error"] != true)
            .and_then(|v| v["result"].as_str())
            .context("Claude 자가 확인 응답이 없습니다")?
            .to_owned()
    } else {
        output.to_owned()
    };
    let ack: Value = serde_json::from_str(text.trim()).context("자가 확인 응답 형식 오류")?;
    ensure!(
        ack == json!({"probe":challenge,"tools":[]}),
        "모델이 도구 차단을 확인하지 못했습니다"
    );
    Ok(())
}

fn invoke(
    exe: &Path,
    args: &[String],
    input: String,
    record_attempt: impl FnOnce(),
) -> Result<Vec<u8>> {
    let mut child = Command::new(exe)
        .args(args)
        .current_dir(env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("모델 명령을 시작할 수 없습니다")?;
    record_attempt();
    use std::{
        io::Read,
        thread,
        time::{Duration, Instant},
    };
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let sender = thread::spawn(move || stdin.write_all(input.as_bytes()));
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).map(|_| bytes)
    });
    let deadline = Instant::now() + Duration::from_secs(120);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            return Err(problem("모델 명령 응답 시간 120초 초과", Fix::Timeout));
        }
        thread::sleep(Duration::from_millis(30));
    };
    ensure!(status.success(), "모델 명령 실패");
    sender
        .join()
        .map_err(|_| anyhow::anyhow!("모델 입력 실패"))??;
    let bytes = reader
        .join()
        .map_err(|_| anyhow::anyhow!("모델 출력 실패"))??;
    Ok(bytes)
}
