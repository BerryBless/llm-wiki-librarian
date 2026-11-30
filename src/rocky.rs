use super::*;
use rmcp::{
    ErrorData, ServerHandler,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc};

#[derive(clap::Subcommand)]
pub enum Action {
    #[command(about = "MCP 입구를 띄웁니다. 개인 토큰이 있는 요청만 받습니다")]
    Serve {
        #[arg(long, default_value = "127.0.0.1:8765")]
        bind: String,
    },
    #[command(about = "개인 토큰을 발급하거나 끊거나 목록을 봅니다")]
    Token {
        #[command(subcommand)]
        action: TokenAction,
    },
}

#[derive(clap::Subcommand)]
pub enum TokenAction {
    #[command(about = "새 토큰을 발급합니다. 토큰은 이때 한 번만 보입니다")]
    Issue {
        #[arg(long)]
        person: String,
    },
    #[command(about = "토큰을 바로 끊습니다")]
    Revoke {
        #[arg(long)]
        person: String,
    },
    #[command(about = "토큰이 있는 사람과 발급일을 봅니다")]
    List,
}

#[derive(Serialize, Deserialize)]
struct Holder {
    sha256: String,
    issued: String,
}

type Holders = BTreeMap<String, Holder>;

fn tokens_path(state: &Path) -> PathBuf {
    state.join("rocky-tokens.json")
}

fn load(state: &Path) -> Result<Holders> {
    match fs::read(tokens_path(state)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Holders::new()),
        Err(e) => Err(e.into()),
    }
}

fn digest(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

pub fn command(c: &Config, action: Action) -> Result<Value> {
    match action {
        Action::Serve { bind } => serve(&c.state, &bind),
        Action::Token { action } => token(&c.state, action),
    }
}

fn token(state: &Path, action: TokenAction) -> Result<Value> {
    let mut holders = load(state)?;
    match action {
        TokenAction::Issue { person } => {
            if person.trim().is_empty() {
                return Err(remedy::advised(
                    "토큰을 받을 사람의 이름이 비어 있습니다",
                    Fix::Usage,
                    Some("--person에 이름을 적으십시오".into()),
                ));
            }
            let mut bytes = [0u8; 32];
            getrandom::fill(&mut bytes)
                .map_err(|_| anyhow::anyhow!("토큰을 만들 난수를 얻지 못했습니다"))?;
            let token = format!(
                "wk_{}",
                bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
            );
            let issued = chrono::Local::now().format("%Y-%m-%d").to_string();
            let replaced = holders
                .insert(
                    person.clone(),
                    Holder {
                        sha256: digest(&token),
                        issued: issued.clone(),
                    },
                )
                .is_some();
            storage::write_json(&tokens_path(state), &holders)?;
            Ok(json!({"person": person, "token": token, "issued": issued, "replaced": replaced}))
        }
        TokenAction::Revoke { person } => {
            if holders.remove(&person).is_none() {
                return Err(remedy::advised(
                    format!("토큰이 없는 사람입니다: {person}"),
                    Fix::Usage,
                    Some("`wiki rocky token list`로 이름을 확인하십시오".into()),
                ));
            }
            storage::write_json(&tokens_path(state), &holders)?;
            Ok(json!({"person": person, "revoked": true}))
        }
        TokenAction::List => Ok(json!({
            "holders": holders
                .iter()
                .map(|(person, h)| json!({"person": person, "issued": h.issued}))
                .collect::<Vec<_>>()
        })),
    }
}

fn holder_of(state: &Path, header: Option<&str>) -> Option<String> {
    let wanted = digest(header?.strip_prefix("Bearer ")?.trim());
    load(state)
        .ok()?
        .into_iter()
        .find(|(_, h)| h.sha256 == wanted)
        .map(|(person, _)| person)
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct AskRequest {
    #[schemars(description = "찾을 질문")]
    question: String,
    #[schemars(description = "돌려받을 최대 문단 수, 기본 5")]
    limit: Option<usize>,
    #[schemars(description = "대체·철회된 옛 문단도 볼지, 기본 false")]
    history: Option<bool>,
}

#[derive(Clone)]
struct Librarian;

#[tool_router]
impl Librarian {
    #[tool(
        name = "wiki_ask",
        description = "사내 사서 위키에서 찾습니다. 일을 시작하거나 위키에 올리기 전에 먼저 이 도구로 찾습니다. 결과는 문단 목록 JSON이고, 각 문단의 sources가 근거입니다. 판단에 쓰기 전에 근거를 확인하십시오.",
        annotations(read_only_hint = true)
    )]
    async fn wiki_ask(
        &self,
        Parameters(AskRequest {
            question,
            limit,
            history,
        }): Parameters<AskRequest>,
    ) -> Result<CallToolResult, ErrorData> {
        let limit = limit.unwrap_or(5);
        if limit == 0 {
            return Err(ErrorData::invalid_params(
                "limit에는 양의 정수를 적으십시오",
                None,
            ));
        }
        let history = history.unwrap_or(false);
        let answer = tokio::task::spawn_blocking(move || ask(question, history, limit))
            .await
            .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        Ok(match answer {
            Ok(v) => CallToolResult::success(vec![ContentBlock::text(v.to_string())]),
            Err(e) => CallToolResult::error(vec![ContentBlock::text(
                json!({"error": remedy::details(&e, Fix::Ask)}).to_string(),
            )]),
        })
    }
}

#[tool_handler]
impl ServerHandler for Librarian {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(
            "사내 사서 위키입니다. 먼저 찾고, 근거를 확인한 뒤 판단하십시오. 비밀값과 개인정보는 위키에 쓰지 않습니다.",
        )
    }
}

fn ask(question: String, history: bool, limit: usize) -> Result<Value> {
    let c = config(&Cmd::Ask {
        to: None,
        history,
        answer: false,
        limit,
        question: question.clone(),
    })?;
    let result = catalog::ask(&c, &question, history, limit, false);
    metrics::ask(&c, result.as_ref().ok().is_some_and(|v| v["found"] == true))?;
    result
}

fn unauthorized() -> axum::response::Response {
    axum::response::IntoResponse::into_response((
        axum::http::StatusCode::UNAUTHORIZED,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        json!({"error": {
            "what": "개인 토큰이 없거나 맞지 않습니다",
            "fix": "Authorization: Bearer <토큰> 머리글을 보내십시오. 토큰은 관리자가 `wiki rocky token issue`로 발급합니다"
        }})
        .to_string(),
    ))
}

fn serve(state: &Path, bind: &str) -> Result<Value> {
    let state = state.to_path_buf();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let service = StreamableHttpService::new(
            || Ok(Librarian),
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default()
                .with_sse_keep_alive(None)
                .with_legacy_session_mode(false)
                .with_json_response(true),
        );
        let router = axum::Router::new().nest_service("/mcp", service).layer(
            axum::middleware::from_fn(
                move |request: axum::extract::Request, next: axum::middleware::Next| {
                    let state = state.clone();
                    async move {
                        let header = request
                            .headers()
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok());
                        match holder_of(&state, header) {
                            Some(_) => next.run(request).await,
                            None => unauthorized(),
                        }
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind(bind).await.map_err(|e| {
            remedy::advised(
                format!("{bind}에 연결을 열 수 없습니다: {e}"),
                Fix::Usage,
                Some("--bind의 주소와 포트를 확인하고, 같은 포트를 쓰는 프로그램이 없는지 확인하십시오".into()),
            )
        })?;
        let address = listener.local_addr()?;
        eprintln!("{}", json!({"listening": format!("http://{address}/mcp")}));
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await?;
        Ok(json!({"stopped": true, "address": address.to_string()}))
    })
}
