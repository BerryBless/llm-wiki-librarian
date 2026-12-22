use super::*;
use std::time::Duration;

#[derive(Clone, Copy)]
pub enum Task {
    Memo,
    Ask,
}
impl Task {
    fn schema(self) -> Value {
        let string = json!({"type":"string"});
        match self {
            Self::Ask => {
                json!({"type":"object","properties":{"answer":string,"found":{"type":"boolean"},"sources":{"type":"array","items":string}},"required":["answer","sources","found"],"additionalProperties":false})
            }
            Self::Memo => {
                json!({"type":"object","properties":{"decision":{"enum":["new","duplicate","conflict","command"],"type":"string"},"related":{"type":"array","items":string},"summary":string},"required":["decision","related"],"additionalProperties":false})
            }
        }
    }
}

#[derive(Clone)]
enum Protocol {
    OpenAi,
    Anthropic { effort: String },
}
#[derive(Clone)]
pub struct Connection {
    protocol: Protocol,
    url: String,
    model: String,
    key: Option<String>,
    env_file: PathBuf,
}

fn variable_name(name: &str) -> Result<&str> {
    ensure!(
        !name.eq_ignore_ascii_case("WIKI_LAN_TOKEN")
            && !name.is_empty()
            && !name.as_bytes()[0].is_ascii_digit()
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
        "모델용 환경 변수 이름을 지정하십시오"
    );
    Ok(name)
}

fn setting(path: &Path, name: &str) -> Result<String> {
    let missing = || {
        problem(
            format!(
                "{}의 {name} 항목 또는 같은 이름의 환경 변수가 비어 있습니다",
                path.display()
            ),
            Fix::Key,
        )
    };
    let file = if path.try_exists()? {
        storage::plain(path).map_err(|_| problem(".env는 일반 파일이어야 합니다", Fix::Key))?;
        let f = fs::File::open(path).map_err(|_| problem(".env를 열 수 없습니다", Fix::Key))?;
        let m = f.metadata()?;
        ensure!(
            m.is_file(),
            problem(".env는 일반 파일이어야 합니다", Fix::Key)
        );
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                m.mode() & 0o177 == 0 && m.uid() == fs::metadata("/proc/self")?.uid(),
                problem(".env 소유자 또는 접근 권한 오류", Fix::Key)
            );
        }
        Some(f)
    } else {
        None
    };
    if let Some(value) = env::var_os(name) {
        return value
            .into_string()
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(missing);
    }
    let file = file.ok_or_else(missing)?;
    use std::io::BufRead;
    for line in std::io::BufReader::new(file).lines() {
        let line = line.map_err(|_| problem(".env를 UTF-8로 읽을 수 없습니다", Fix::Key))?;
        let Some((k, v)) = line.trim().split_once('=') else {
            continue;
        };
        if k.trim() != name {
            continue;
        }
        let value = v.trim();
        let value = ['\'', '"']
            .iter()
            .find_map(|q| value.strip_prefix(*q)?.strip_suffix(*q))
            .unwrap_or(value);
        return (!value.trim().is_empty())
            .then(|| value.to_owned())
            .ok_or_else(missing);
    }
    Err(missing())
}
impl Connection {
    pub fn new(
        model: &str,
        api: Option<&str>,
        effort: Option<&str>,
        endpoint: Option<&str>,
        endpoint_env: Option<&str>,
        key: Option<&str>,
        env_file: PathBuf,
    ) -> Result<Self> {
        ensure!(
            endpoint.is_none() || endpoint_env.is_none(),
            "endpoint와 endpoint_env 중 하나를 지정하십시오"
        );
        let key = key.map(variable_name).transpose()?.map(str::to_owned);
        let protocol = match api {
            Some("anthropic") => {
                ensure!(key.is_some(), "Anthropic에는 key_env가 필요합니다");
                let effort = effort.unwrap_or("low");
                ensure!(
                    matches!(effort, "low" | "medium" | "high" | "xhigh" | "max"),
                    "지원하지 않는 effort 값입니다"
                );
                Protocol::Anthropic {
                    effort: effort.into(),
                }
            }
            None => {
                ensure!(effort.is_none(), "effort는 Anthropic 방식에서 지정하십시오");
                Protocol::OpenAi
            }
            _ => bail!("api에는 anthropic을 지정하거나 OpenAI 호환 방식에서는 생략하십시오"),
        };
        let indirect = endpoint_env
            .map(variable_name)
            .transpose()?
            .map(|n| setting(&env_file, n))
            .transpose()?;
        let base = endpoint
            .or(indirect.as_deref())
            .or(match protocol {
                Protocol::Anthropic { .. } => Some("https://api.anthropic.com/v1"),
                _ => None,
            })
            .context("endpoint 또는 endpoint_env가 필요합니다")?
            .trim_end_matches('/');
        let uri = base
            .parse::<ureq::http::Uri>()
            .map_err(|_| problem("endpoint 주소 형식 오류", Fix::Config))?;
        ensure!(
            matches!(uri.scheme_str(), Some("http" | "https"))
                && uri.host().is_some()
                && !base.contains(['?', '#', '@']),
            "endpoint에는 인증 정보가 없는 HTTP(S) 주소가 필요합니다"
        );
        let url = match protocol {
            Protocol::OpenAi => format!("{base}/chat/completions"),
            Protocol::Anthropic { .. } if base.ends_with("/messages") => base.into(),
            Protocol::Anthropic { .. } if uri.path() == "/" || uri.path().is_empty() => {
                format!("{base}/v1/messages")
            }
            Protocol::Anthropic { .. } => format!("{base}/messages"),
        };
        Ok(Self {
            url,
            model: model.into(),
            env_file,
            key,
            protocol,
        })
    }
    pub fn respond(
        &self,
        system: &str,
        data: &Value,
        task: Task,
        usage: &mut Vec<Value>,
        trial_reply: Option<&std::cell::RefCell<trial::Reply>>,
        mut record_attempt: impl FnMut(),
    ) -> Result<Value> {
        let key = self
            .key
            .as_deref()
            .map(|n| setting(&self.env_file, n))
            .transpose()?;
        ensure!(
            key.as_ref()
                .is_none_or(|s| s.bytes().all(|c| c.is_ascii_graphic())),
            problem("열쇠 값은 공백 없는 한 줄이어야 합니다", Fix::Key)
        );
        let native = matches!(self.protocol, Protocol::Anthropic { .. });
        let payload = match &self.protocol {
            Protocol::OpenAi => {
                json!({"model":self.model,"messages":[{"role":"user","content":format!("{system}\n{data}")}],"stream":false,"response_format":{"type":"json_schema","json_schema":{"name":"reply","strict":true,"schema":task.schema()}}})
            }
            Protocol::Anthropic { effort } => {
                json!({"model":self.model,"max_tokens":4096,"system":[{"type":"text","text":system,"cache_control":{"type":"ephemeral"}}],"messages":[{"role":"user","content":[{"type":"text","text":data.to_string(),"cache_control":{"type":"ephemeral"}}]}],"output_config":{"effort":effort,"format":{"type":"json_schema","schema":task.schema()}}})
            }
        };
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(MODEL_TIMEOUT))
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .into();
        let body = serde_json::to_vec(&payload)?;
        let mut tries = 0;
        let reply: Value = loop {
            let mut req = agent
                .post(&self.url)
                .header("content-type", "application/json");
            if native {
                req = req.header("anthropic-version", "2026-10-21");
            }
            if let Some(k) = &key {
                req = if native {
                    req.header("x-api-key", k)
                } else {
                    req.header("Authorization", format!("Bearer {k}"))
                };
            }
            record_attempt();
            let mut response = req.send(body.as_slice()).map_err(transport)?;
            let status = response.status().as_u16();
            if response.status().is_success() {
                let bytes = response
                    .body_mut()
                    .with_config()
                    .limit(8 * 1024 * 1024)
                    .read_to_vec()
                    .map_err(transport)?;
                break serde_json::from_slice(&bytes)
                    .map_err(|_| problem("서버 응답이 JSON이 아닙니다", Fix::Response))?;
            }
            if native && tries < 2 && (status == 429 || (500..600).contains(&status)) {
                let delay = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| {
                        s.parse::<u64>().ok().or_else(|| {
                            chrono::DateTime::parse_from_rfc2822(s)
                                .ok()
                                .map(|d| (d.timestamp() - Utc::now().timestamp()).max(0) as u64)
                        })
                    })
                    .unwrap_or(1 << tries);

                drop(response);
                std::thread::sleep(Duration::from_secs(delay));
                tries += 1;
                continue;
            }
            return Err(problem(
                format!("모델 서버 HTTP {status}"),
                match status {
                    400 => Fix::Request,
                    401 => Fix::Auth,
                    403 => Fix::Forbidden,
                    404 => Fix::MissingModel,
                    429 => Fix::Rate,
                    500..=599 => Fix::Unavailable,
                    _ => Fix::Connect,
                },
            ));
        };
        let usage_before = usage.len();
        if let Some(u) = reply["usage"].as_object() {
            let mut numbers = serde_json::Map::new();
            for (name, alias) in [
                ("input_tokens", "prompt_tokens"),
                ("output_tokens", "completion_tokens"),
                ("cache_read_input_tokens", "cache_read_input_tokens"),
                ("cache_creation_input_tokens", "cache_creation_input_tokens"),
            ] {
                if let Some(n) = u.get(name).or_else(|| u.get(alias)).and_then(Value::as_u64) {
                    numbers.insert(name.into(), json!(n));
                }
            }
            if let Some(n) = reply
                .pointer("/usage/prompt_tokens_details/cached_tokens")
                .and_then(Value::as_u64)
            {
                numbers.insert("cache_read_input_tokens".into(), json!(n));
            }
            if !numbers.is_empty() {
                usage.push(Value::Object(numbers));
            }
        }
        let message = if native {
            match reply["stop_reason"].as_str() {
                Some("end_turn" | "stop_sequence") => (),
                Some("refusal") => {
                    return Err(problem(
                        "모델이 답변을 거부했습니다 (refusal)",
                        Fix::Refused,
                    ));
                }
                Some("max_tokens") => {
                    return Err(problem(
                        "모델 답이 토큰 한도에서 잘렸습니다 (max_tokens)",
                        Fix::Truncated,
                    ));
                }
                _ => {
                    return Err(problem(
                        "모델이 완성된 답변을 반환하지 않았습니다",
                        Fix::Response,
                    ));
                }
            }
            let blocks = reply["content"]
                .as_array()
                .ok_or_else(|| problem("content 배열이 없습니다", Fix::Response))?;
            let mut text = String::new();
            for b in blocks.iter().filter(|b| b["type"] == "text") {
                text.push_str(
                    b["text"]
                        .as_str()
                        .ok_or_else(|| problem("text 블록 형식 오류", Fix::Response))?,
                );
            }
            text
        } else {
            reply
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
                .ok_or_else(|| problem("서버 응답에 답변 문자열이 없습니다", Fix::Response))?
                .to_owned()
        };
        if usage.len() == usage_before {
            usage.push(json!({}));
        }
        let measured = usage.last_mut().unwrap();
        measured["input_chars"] =
            json!(system.chars().count() + 1 + data.to_string().chars().count());
        measured["output_chars"] = json!(message.chars().count());
        model::parse_reply(&message, key.as_deref(), trial_reply)
    }
}
const MODEL_TIMEOUT: Duration = Duration::from_secs(60);

fn transport(err: ureq::Error) -> anyhow::Error {
    match err {
        ureq::Error::Timeout(_) => problem(
            format!("모델 서버 응답 시간 {}초 초과", MODEL_TIMEOUT.as_secs()),
            Fix::Timeout,
        ),
        _ => problem("모델 서버와 통신할 수 없습니다", Fix::Connect),
    }
}
