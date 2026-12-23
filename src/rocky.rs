use super::*;
use rmcp::{
    ErrorData, ServerHandler,
    handler::server::{tool::Extension, wrapper::Parameters},
    model::{
        CallToolResult, ContentBlock, ListToolsResult, PaginatedRequestParams, ServerCapabilities,
        ServerConfig,
    },
    schemars,
    service::RequestContext,
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

#[derive(clap::Subcommand)]
pub enum Action {
    #[command(about = "MCP 입구를 띄웁니다. 개인 토큰이 있는 요청만 받습니다")]
    Serve {
        #[arg(long, default_value = "127.0.0.1:8765")]
        bind: String,
        #[arg(
            long = "allowed-host",
            value_parser = allowed_host,
            help = "루프백 밖에서 받을 Host 이름(사내 주소). 여러 번 적을 수 있습니다"
        )]
        allowed_hosts: Vec<String>,
        #[arg(
            long = "allowed-origin",
            value_parser = allowed_origin,
            help = "받을 브라우저 Origin(예: https://wiki.example:443). 없으면 Origin이 있는 요청을 모두 거부합니다"
        )]
        allowed_origins: Vec<String>,
        #[arg(
            long = "tls-cert",
            requires = "tls_key",
            help = "HTTPS 인증서 PEM 파일(중간 인증서 포함). --tls-key와 함께 적습니다"
        )]
        tls_cert: Option<PathBuf>,
        #[arg(
            long = "tls-key",
            requires = "tls_cert",
            help = "HTTPS 개인 키 PEM 파일"
        )]
        tls_key: Option<PathBuf>,
    },
    #[command(about = "개인 토큰을 발급하거나 끊거나 목록을 봅니다")]
    Token {
        #[command(subcommand)]
        action: TokenAction,
    },
}

fn authority(value: &str) -> Option<axum::http::uri::Authority> {
    let authority = value.parse::<axum::http::uri::Authority>().ok()?;
    let canonical = match authority.port_u16() {
        Some(0) => return None,
        Some(port) => format!("{}:{port}", authority.host()),
        None => authority.host().to_owned(),
    };
    (authority.as_str() == canonical).then_some(authority)
}

fn allowed_host(value: &str) -> Result<String, remedy::ArgumentReason> {
    match authority(value) {
        Some(_) => Ok(value.to_owned()),
        None => Err(remedy::ArgumentReason(
            "주소나 주소:포트만 적으십시오(예: wiki.example 또는 wiki.example:8765)",
        )),
    }
}

fn allowed_origin(value: &str) -> Result<String, remedy::ArgumentReason> {
    match value.split_once("://") {
        Some(("http" | "https", rest)) if authority(rest).is_some_and(|a| a.port().is_some()) => {
            Ok(value.to_owned())
        }
        _ => Err(remedy::ArgumentReason(
            "scheme://주소:포트 꼴로 포트까지 적으십시오(예: https://wiki.example:443)",
        )),
    }
}

#[derive(clap::Subcommand)]
pub enum TokenAction {
    #[command(about = "새 토큰을 발급합니다. 토큰은 이때 한 번만 보입니다")]
    Issue {
        #[arg(long)]
        person: String,
        #[arg(
            long,
            help = "비공개와 모든 사람의 개인 문서까지 읽고 관리 도구를 쓰는 토큰. 클라우드 모델에 넣지 않습니다"
        )]
        admin: bool,
        #[arg(
            long,
            help = "비공개 폴더 본문을 읽을 수 있는 토큰. 로컬 모델 에이전트에만 발급합니다"
        )]
        private_reader: bool,
        #[arg(
            long,
            help = "같은 사람으로 치는 소유자 이름. 개인 문서를 함께 읽습니다. 없으면 --person과 같습니다"
        )]
        owner: Option<String>,
    },
    #[command(about = "발급해 둔 토큰의 소유자를 바꿉니다. 토큰은 그대로입니다")]
    Owner {
        #[arg(long)]
        person: String,
        #[arg(long)]
        owner: String,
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
    #[serde(default)]
    admin: bool,
    #[serde(default)]
    private_reader: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<String>,
}

impl Holder {
    fn owner_of<'a>(&'a self, person: &'a str) -> &'a str {
        self.owner.as_deref().unwrap_or(person)
    }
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
        Action::Serve {
            bind,
            allowed_hosts,
            allowed_origins,
            tls_cert,
            tls_key,
        } => serve(
            &c.state,
            &bind,
            allowed_hosts,
            allowed_origins,
            tls_cert.zip(tls_key),
        ),
        Action::Token { action } => token(&c.state, action),
    }
}

fn token(state: &Path, action: TokenAction) -> Result<Value> {
    let mut holders = load(state)?;
    match action {
        TokenAction::Issue {
            person,
            admin,
            private_reader,
            owner,
        } => {
            if !author_name(&person) {
                return Err(remedy::advised(
                    format!("토큰을 받을 사람의 이름으로 쓸 수 없습니다: {person:?}"),
                    Fix::Usage,
                    Some("--person에는 공백·하이픈(-)·파일명에 못 쓰는 문자가 없는 이름을 적으십시오. 이 이름이 올린 메모의 작성자로 남습니다".into()),
                ));
            }
            if let Some(owner) = &owner {
                owner_name(owner)?;
            }
            let token = format!("wk_{}", random_hex(32)?);
            let issued = chrono::Local::now().format("%Y-%m-%d").to_string();
            let replaced = holders
                .insert(
                    person.clone(),
                    Holder {
                        sha256: digest(&token),
                        issued: issued.clone(),
                        admin,
                        private_reader,
                        owner: owner.clone(),
                    },
                )
                .is_some();
            storage::write_json(&tokens_path(state), &holders)?;
            Ok(
                json!({"person": person, "owner": owner.unwrap_or_else(|| person.clone()), "token": token, "issued": issued, "admin": admin, "private_reader": private_reader, "replaced": replaced}),
            )
        }
        TokenAction::Owner { person, owner } => {
            owner_name(&owner)?;
            let Some(holder) = holders.get_mut(&person) else {
                return Err(remedy::advised(
                    format!("토큰이 없는 사람입니다: {person}"),
                    Fix::Usage,
                    Some("`wiki rocky token list`로 이름을 확인하십시오".into()),
                ));
            };
            holder.owner = Some(owner.clone());
            storage::write_json(&tokens_path(state), &holders)?;
            Ok(json!({"person": person, "owner": owner}))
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
                .map(|(person, h)| json!({"person": person, "owner": h.owner_of(person), "issued": h.issued, "admin": h.admin, "private_reader": h.private_reader}))
                .collect::<Vec<_>>()
        })),
    }
}

fn random_hex(len: usize) -> Result<String> {
    let mut bytes = vec![0u8; len];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("난수를 얻지 못했습니다"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn owner_name(owner: &str) -> Result<()> {
    if author_name(owner) {
        return Ok(());
    }
    Err(remedy::advised(
        format!("소유자 이름으로 쓸 수 없습니다: {owner:?}"),
        Fix::Usage,
        Some("--owner에는 공백·하이픈(-)·파일명에 못 쓰는 문자가 없는 이름을 적으십시오".into()),
    ))
}

fn author_name(person: &str) -> bool {
    !person.is_empty()
        && valid_name(person)
        && !person.contains(['-', ' '])
        && person.trim() == person
}

#[derive(Clone)]
struct Person {
    owner: String,
    name: String,
    admin: bool,
    private_reader: bool,
}

#[derive(Default)]
struct Shared {
    state: PathBuf,
    live: Arc<live::Live>,
    people: live::Watched<Arc<HashMap<String, Person>>>,
    synonyms: live::Watched<Arc<Vec<BTreeSet<String>>>>,
    hidden: live::Watched<Arc<BTreeSet<String>>>,
}

impl Shared {
    fn person(&self, header: Option<&str>) -> Result<Option<Person>> {
        let Some(token) = header
            .and_then(|h| h.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, token)| token)
        else {
            return Ok(None);
        };
        let people = self.people.get(&tokens_path(&self.state), || {
            let mut people = HashMap::new();
            for (name, h) in load(&self.state)? {
                let person = Person {
                    owner: h.owner_of(&name).to_owned(),
                    name,
                    admin: h.admin,
                    private_reader: h.private_reader,
                };
                people.entry(h.sha256).or_insert(person);
            }
            Ok(Arc::new(people))
        })?;
        Ok(people.get(&digest(token.trim())).cloned())
    }

    fn config(&self) -> Result<Config> {
        let mut c = rocky_config()?;
        c.live = Some(self.live.clone());
        Ok(c)
    }

    fn synonyms(&self) -> Result<Arc<Vec<BTreeSet<String>>>> {
        self.synonyms
            .get(&synonyms_path()?, || synonyms().map(Arc::new))
    }

    fn hidden(&self, c: &Config) -> Result<Arc<BTreeSet<String>>> {
        self.hidden.get(&disabled_path(&c.state), || {
            Ok(Arc::new(disabled(&c.state)?.into_keys().collect()))
        })
    }
}

const ADMIN_TOOLS: [&str; 5] = [
    "wiki_editor",
    "wiki_disable",
    "wiki_enable",
    "wiki_proposals",
    "wiki_conflicts",
];

#[derive(Serialize, Deserialize)]
struct Disabled {
    by: String,
    at: String,
    reason: String,
}

type DisabledList = BTreeMap<String, Disabled>;

fn disabled_path(state: &Path) -> PathBuf {
    state.join("rocky-disabled.json")
}

fn disabled(state: &Path) -> Result<DisabledList> {
    match fs::read(disabled_path(state)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(DisabledList::new()),
        Err(e) => Err(e.into()),
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct AskRequest {
    #[schemars(description = "찾을 질문 (필수)")]
    question: String,
    #[schemars(description = "돌려받을 최대 문단 수, 기본 3")]
    limit: Option<usize>,
    #[schemars(description = "대체·철회된 옛 문단도 볼지, 기본 false")]
    history: Option<bool>,
}

const EVIDENCE_KINDS: [&str; 4] = ["실행", "사용자", "자료", "AI 의견"];
const MAX_LIMIT: usize = 50;
const MAX_ATTACHMENT_BYTES: usize = 1_048_576;
const OFFLINE_INLINE_MAX_BYTES: usize = 2_000_000;

#[derive(Clone, Copy, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum OfflineScope {
    Wiki,
    Public,
    Full,
}

impl OfflineScope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Wiki => "wiki",
            Self::Public => "public",
            Self::Full => "full",
        }
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct OfflineExportRequest {
    #[schemars(
        description = "내려받을 범위: wiki(기본, wiki/ 전체+index.md+log.md, 비공개 폴더는 비공개 읽기 토큰이나 관리자 토큰일 때만), public(공개 wiki/+index.md+log.md만), full(wiki/+raw/ 텍스트 원자료+index.md+log.md). never_send 문서, 숨긴 문서와 문단, 그 원자료, 민감정보 패턴 파일은 항상 제외됩니다"
    )]
    scope: Option<OfflineScope>,
}

#[derive(serde::Deserialize)]
struct ExportQuery {
    scope: Option<OfflineScope>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Attachment {
    #[schemars(description = "파일 이름")]
    name: String,
    #[schemars(description = "파일 내용(base64). 풀었을 때 1MB(1048576바이트)까지")]
    base64: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct MemoRequest {
    #[schemars(
        description = "제목 (필수). 파일 이름에 들어가므로 / \\ : 같은 문자는 쓰지 않습니다"
    )]
    title: String,
    #[schemars(
        description = "근거 (필수). 위치(raw/…, wiki/….md, p-…, 접수 번호)는 백틱으로 감쌉니다"
    )]
    evidence: String,
    #[schemars(description = "본문 (필수)")]
    body: String,
    #[schemars(description = "근거 종류 (필수): 실행, 사용자, 자료, AI 의견 가운데 하나 이상")]
    evidence_kind: Vec<String>,
    #[schemars(description = "대체할 문단 번호(p-…) 또는 접수 번호 목록")]
    replaces: Option<Vec<String>>,
    #[schemars(description = "철회할 문단 번호 목록. 다른 항목과 함께 쓰지 않습니다")]
    retracts: Option<Vec<String>>,
    #[schemars(description = "들어갈 문서 wiki/….md")]
    topic: Option<String>,
    #[schemars(
        description = "true면 모델·원격 백업으로 보내지 않습니다. false면 공개입니다. 그림·PDF 첨부가 있으면 둘 중 하나를 꼭 적습니다"
    )]
    private: Option<bool>,
    #[schemars(
        description = "true면 개인 메모입니다. 올린 사람의 토큰(같은 소유자의 다른 토큰 포함)만 읽을 수 있고 모델·원격 백업·편집자로 가지 않습니다. private와 함께 쓸 수 없고 replaces·retracts·topic도 쓸 수 없습니다"
    )]
    personal: Option<bool>,
    #[schemars(description = "첨부 목록, 하나에 1MB까지")]
    attachments: Option<Vec<Attachment>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct ReceiptRequest {
    #[schemars(description = "wiki_memo가 돌려준 receipt 값")]
    receipt: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct DisableRequest {
    #[schemars(description = "찾기에서 뺄 문서 경로(wiki/….md) 또는 문단 번호(p-…)")]
    target: String,
    #[schemars(description = "빼는 이유")]
    reason: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct EnableRequest {
    #[schemars(description = "찾기에 되돌릴 문서 경로 또는 문단 번호")]
    target: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum EditorAction {
    View,
    Discard,
    Release,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct EditorRequest {
    #[schemars(
        description = "view(기본): 시험 운전 여부, 마지막 하루 요약, 실패, 사용자 몫·판정불가 목록. discard: 편집자가 판정한 보류 하나를 버림으로 기록. release: 시험 운전 해제"
    )]
    action: Option<EditorAction>,
    #[schemars(
        description = "discard할 보류 이름. view의 open 목록에서 key가 inbox/보류/로 시작하는 항목의 그 뒤 이름"
    )]
    held: Option<String>,
    #[schemars(description = "discard 이유 한 줄")]
    reason: Option<String>,
}

fn person_of(parts: &axum::http::request::Parts) -> Result<Person, ErrorData> {
    parts
        .extensions
        .get::<Person>()
        .cloned()
        .ok_or_else(|| ErrorData::internal_error("토큰 확인 정보가 없습니다", None))
}

fn admin_of(parts: &axum::http::request::Parts) -> Result<Person, CallToolResult> {
    match parts.extensions.get::<Person>() {
        Some(person) if person.admin => Ok(person.clone()),
        _ => Err(CallToolResult::error(vec![ContentBlock::text(
            json!({"error": {
                "what": "관리자 토큰만 쓸 수 있는 도구입니다",
                "fix": "관리자에게 요청하십시오. 관리자 토큰은 `wiki rocky token issue --admin`으로 발급합니다"
            }})
            .to_string(),
        )])),
    }
}

async fn blocking(
    work: impl FnOnce() -> Result<Value> + Send + 'static,
    fix: Fix,
) -> Result<CallToolResult, ErrorData> {
    let answer = tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
    Ok(match answer {
        Ok(v) => CallToolResult::success(vec![ContentBlock::text(v.to_string())]),
        Err(e) => CallToolResult::error(vec![ContentBlock::text(
            json!({"error": remedy::tool_details(&e, fix)}).to_string(),
        )]),
    })
}

#[derive(Clone)]
struct Librarian {
    shared: Arc<Shared>,
}

#[tool_router]
impl Librarian {
    #[tool(
        name = "wiki_ask",
        description = "사내 사서 위키에서 찾습니다. 일을 시작하거나 위키에 올리기 전에 먼저 이 도구로 찾습니다. 결과는 문단 번호·문서·앞부분 목록입니다. question에 문단 번호(p-…)를 넣으면 그 문단 전문과 근거(sources)가 나옵니다. 판단에 쓰기 전에 전문과 근거를 확인하십시오.",
        annotations(read_only_hint = true)
    )]
    async fn wiki_ask(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(AskRequest {
            question,
            limit,
            history,
        }): Parameters<AskRequest>,
    ) -> Result<CallToolResult, ErrorData> {
        let limit = limit.unwrap_or(3);
        if !(1..=MAX_LIMIT).contains(&limit) {
            return Err(ErrorData::invalid_params(
                format!("limit에는 1부터 {MAX_LIMIT}까지의 정수를 적으십시오"),
                None,
            ));
        }
        let history = history.unwrap_or(false);
        let person = person_of(&parts)?;
        let shared = self.shared.clone();
        blocking(
            move || ask(&shared, person, question, history, limit),
            Fix::Ask,
        )
        .await
    }

    #[tool(
        name = "wiki_memo",
        description = "사내 사서 위키에 메모를 올립니다. 올리기 전에 wiki_ask로 같은 내용이 있는지 찾고, 있으면 replaces로 대체합니다. 근거와 근거 종류는 필수입니다. 비밀값, 개인정보, 대화 전문, 원시 로그는 올리지 않습니다. 접수는 바로 끝나고 위키 반영은 다음 사서 회차입니다. 돌려받은 receipt로 wiki_receipt에서 처리 결과를 봅니다."
    )]
    async fn wiki_memo(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(request): Parameters<MemoRequest>,
    ) -> Result<CallToolResult, ErrorData> {
        let person = person_of(&parts)?;
        blocking(move || memo(person.name, person.owner, request), Fix::Memo).await
    }

    #[tool(
        name = "wiki_receipt",
        description = "wiki_memo로 올린 글의 처리 결과를 봅니다. accepted(대기), held(보류와 사유), installed(반영된 문단 번호와 문서), superseded(반영 뒤 모두 대체·철회됨). 본인이 올린 것만 볼 수 있습니다.",
        annotations(read_only_hint = true)
    )]
    async fn wiki_receipt(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(ReceiptRequest { receipt }): Parameters<ReceiptRequest>,
    ) -> Result<CallToolResult, ErrorData> {
        let person = person_of(&parts)?;
        let shared = self.shared.clone();
        blocking(
            move || receipt_state(&shared, person.name, person.owner, receipt),
            Fix::Usage,
        )
        .await
    }

    #[tool(
        name = "wiki_offline_export",
        description = "오프라인에서 쓸 위키 스냅샷(.tar)을 내려받습니다. scope는 wiki(기본, 비공개 폴더는 비공개 읽기 토큰이나 관리자 토큰일 때만), public(공개 문서만), full(wiki/+raw/ 텍스트 원자료) 가운데 고릅니다. 2MB 이하면 tar+base64로 바로 돌려주고, 넘으면 같은 Bearer 토큰으로 내려받을 GET /export 경로를 돌려줍니다.",
        annotations(read_only_hint = true)
    )]
    async fn wiki_offline_export(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(OfflineExportRequest { scope }): Parameters<OfflineExportRequest>,
    ) -> Result<CallToolResult, ErrorData> {
        let person = person_of(&parts)?;
        let scope = scope.unwrap_or(OfflineScope::Wiki);
        blocking(move || offline_export(scope, person), Fix::Usage).await
    }

    #[tool(
        name = "wiki_disable",
        description = "관리자 전용. 문서나 문단을 MCP 찾기에서 뺍니다. 지우지 않고, wiki_enable로 되돌립니다. 결과는 지금 빠져 있는 목록입니다."
    )]
    async fn wiki_disable(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(DisableRequest { target, reason }): Parameters<DisableRequest>,
    ) -> Result<CallToolResult, ErrorData> {
        let admin = match admin_of(&parts) {
            Ok(person) => person.name,
            Err(refused) => return Ok(refused),
        };
        blocking(move || disable(admin, target, reason), Fix::Usage).await
    }

    #[tool(
        name = "wiki_enable",
        description = "관리자 전용. wiki_disable로 뺀 문서나 문단을 찾기에 되돌립니다. 결과는 지금 빠져 있는 목록입니다."
    )]
    async fn wiki_enable(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(EnableRequest { target }): Parameters<EnableRequest>,
    ) -> Result<CallToolResult, ErrorData> {
        if let Err(refused) = admin_of(&parts) {
            return Ok(refused);
        }
        blocking(move || enable(target), Fix::Usage).await
    }

    #[tool(
        name = "wiki_proposals",
        description = "관리자 전용. 보류된 공개 메모 목록과 종류(cleanup_proposal 정리 제안, duplicate_hold 중복, external_edit 외부 수정, 그 밖)를 봅니다. 받아들일 내용은 wiki_memo의 replaces나 retracts로 올립니다.",
        annotations(read_only_hint = true)
    )]
    async fn wiki_proposals(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        if let Err(refused) = admin_of(&parts) {
            return Ok(refused);
        }
        let shared = self.shared.clone();
        blocking(move || proposals(&shared), Fix::Held).await
    }

    #[tool(
        name = "wiki_conflicts",
        description = "관리자 전용. 서로 어긋나 둘 다 남은 문단(충돌 요약이 붙은 현재 문단)과 근거 확인이 필요해 보류된 충돌 메모를 봅니다. 고를 때는 wiki_memo의 replaces나 retracts로 올립니다.",
        annotations(read_only_hint = true)
    )]
    async fn wiki_conflicts(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        let admin = match admin_of(&parts) {
            Ok(person) => person,
            Err(refused) => return Ok(refused),
        };
        let shared = self.shared.clone();
        blocking(move || conflicts(&shared, admin), Fix::Held).await
    }

    #[tool(
        name = "wiki_editor",
        description = "관리자 전용. 편집자의 마지막 하루 요약, 실패, 사용자 몫·판정불가 목록을 봅니다. 보류 하나를 버림으로 기록하거나 시험 운전을 해제합니다. 반영할 내용은 wiki_memo의 replaces나 retracts로 올립니다."
    )]
    async fn wiki_editor(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(request): Parameters<EditorRequest>,
    ) -> Result<CallToolResult, ErrorData> {
        let admin = match admin_of(&parts) {
            Ok(person) => person.name,
            Err(refused) => return Ok(refused),
        };
        blocking(move || editor_tool(admin, request), Fix::Editor).await
    }
}

#[tool_handler]
impl ServerHandler for Librarian {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(
            "사내 사서 위키입니다. 먼저 찾고, 근거를 확인한 뒤 판단하십시오. 비밀값과 개인정보는 위키에 쓰지 않습니다.",
        )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<rmcp::RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let admin = context
            .extensions
            .get::<axum::http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<Person>())
            .is_some_and(|p| p.admin);
        Ok(ListToolsResult::with_all_items(
            Self::tool_router()
                .list_all()
                .into_iter()
                .filter(|tool| admin || !ADMIN_TOOLS.contains(&tool.name.as_ref()))
                .collect(),
        ))
    }
}

fn reading(mut c: Config, person: &Person) -> Config {
    c.reveal_private = person.private_reader;
    c.read_everything = person.admin;
    c.owner = Some(person.owner.clone());
    c
}

fn ask(
    shared: &Shared,
    person: Person,
    question: String,
    history: bool,
    limit: usize,
) -> Result<Value> {
    let c = reading(shared.config()?, &person);
    let synonyms = shared.synonyms()?;
    let hidden = shared.hidden(&c)?;
    let result = catalog::ask(
        &c,
        &question,
        history,
        limit,
        false,
        Some(&catalog::Strict {
            synonyms: &synonyms,
            disabled: &hidden,
        }),
    );
    let by_id = search::is_paragraph_id(question.trim());
    let recorded = if by_id {
        Ok(())
    } else {
        metrics::rocky_ask(
            &c,
            &person.name,
            result.as_ref().ok().is_some_and(|v| v["found"] == true),
        )
    };
    let mut value = result?;
    if !by_id {
        value = listing(value);
    }
    if let Err(e) = recorded {
        value["warnings"] = json!([unrecorded(&e)]);
    }
    Ok(value)
}

const SNIPPET_CHARS: usize = 80;

fn listing(mut value: Value) -> Value {
    let entries = |key: &str, value: &mut Value| -> Vec<Value> {
        let Some(Value::Array(items)) = value.as_object_mut().and_then(|o| o.remove(key)) else {
            return Vec::new();
        };
        items
            .into_iter()
            .map(|p| {
                let text = p["body"]
                    .as_str()
                    .unwrap_or_default()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                let mut snippet: String = text.chars().take(SNIPPET_CHARS).collect();
                if text.chars().count() > SNIPPET_CHARS {
                    snippet.push('…');
                }
                let mut entry = json!({"id":p["id"],"path":p["path"],"snippet":snippet});
                for key in ["replaced_by", "project", "project_code"] {
                    if !p[key].is_null() {
                        entry[key] = p[key].clone();
                    }
                }
                entry
            })
            .collect()
    };
    let paragraphs = entries("paragraphs", &mut value);
    let similar = entries("similar", &mut value);
    if paragraphs.is_empty() {
        value["similar"] = json!(similar);
    } else {
        let o = value.as_object_mut().unwrap();
        o.remove("raw");
        o.remove("raw_excluded");
    }
    value["paragraphs"] = json!(paragraphs);
    value
}

fn unrecorded(e: &anyhow::Error) -> String {
    format!("사용 기록을 남기지 못했습니다: {e:#}. 결과는 정상이니 다시 보내지 마십시오")
}

fn synonyms_path() -> Result<PathBuf> {
    Ok(config_path()?.with_file_name("synonyms.json"))
}

fn synonyms() -> Result<Vec<BTreeSet<String>>> {
    let path = synonyms_path()?;
    let groups: Vec<Vec<String>> = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| {
            remedy::advised(
                format!("동의어 표 JSON 형식 오류: {}", path.display()),
                Fix::Config,
                Some(r#"[["jenkins", "젠킨스"], ["svn", "서브버전"]]처럼 같은 뜻의 낱말 묶음 목록으로 적으십시오"#.into()),
            )
        })?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(e.into()),
    };
    groups
        .into_iter()
        .map(|group| {
            group
                .into_iter()
                .map(|word| {
                    let word = word.to_lowercase();
                    if search::terms(&word).contains(&word) && !word.contains(char::is_whitespace) {
                        Ok(word)
                    } else {
                        Err(remedy::advised(
                            format!("동의어 표에 낱말 하나로 쓸 수 없는 값이 있습니다: {word:?}"),
                            Fix::Config,
                            Some("띄어쓰기·기호 없는 두 글자 이상의 낱말만 적으십시오".into()),
                        ))
                    }
                })
                .collect()
        })
        .collect()
}

fn editor_release_path(c: &Config) -> PathBuf {
    c.editor.state_file.with_file_name("release.json")
}

fn editor_settings() -> Result<(Config, PathBuf, DocumentMut)> {
    let c = rocky_config()?;
    let path = config_path()?;
    let doc = fs::read_to_string(&path)?
        .parse::<DocumentMut>()
        .map_err(|_| anyhow::anyhow!("설정 TOML 형식 오류"))?;
    Ok((c, path, doc))
}

fn editor_tool(admin: String, r: EditorRequest) -> Result<Value> {
    let (c, _, doc) = editor_settings()?;
    ensure!(
        doc.get("editor").is_some(),
        "이 서버에는 편집자가 설정되지 않았습니다. 설치 문서의 편집자 단계로 [editor]를 더하십시오"
    );
    match r.action.unwrap_or(EditorAction::View) {
        EditorAction::View => {
            let day = editor::last_day(&c)?;
            let released = match fs::read(editor_release_path(&c)) {
                Ok(bytes) => serde_json::from_slice::<Value>(&bytes)?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => Value::Null,
                Err(e) => return Err(e.into()),
            };
            Ok(json!({
                "dry_run": c.editor.dry_run,
                "released": released,
                "last_run": day.as_ref().map(|d| d.date.clone()),
                "failures": day.as_ref().map(|d| d.failures()).unwrap_or_default(),
                "summary": day.as_ref().map(|d| d.summary.clone()),
                "open": editor::open_items(&c)?,
            }))
        }
        EditorAction::Discard => {
            let name = r.held.context("discard에는 held 이름이 필요합니다")?;
            let reason = r.reason.context("discard에는 reason 한 줄이 필요합니다")?;
            let key = format!("inbox/보류/{name}");
            let state = editor::read(&c.editor.state_file)?;
            let rule = state
                .held
                .get(&key)
                .and_then(|v| v["rule"].as_str())
                .context(
                    "편집자가 판정한 보류가 아닙니다. view의 open 목록에서 이름을 확인하십시오",
                )?
                .to_owned();
            editor::record(
                &c,
                &rule,
                None,
                Some(name),
                "버림",
                &format!("사용자 판정: {reason} · {admin}"),
            )
        }
        EditorAction::Release => {
            let _run = editor::idle_run(&c)?;
            let _lock = editor::lock(&c)?;
            let (c, path, mut doc) = editor_settings()?;
            ensure!(c.editor.dry_run, "시험 운전이 이미 해제되어 있습니다");
            let record = json!({"by": admin, "at": kst().to_rfc3339()});
            doc["editor"]["dry_run"] = toml_edit::value(false);
            editor::replace(&path, doc.to_string().as_bytes())?;
            editor::replace(&editor_release_path(&c), &serde_json::to_vec(&record)?)?;
            Ok(json!({"dry_run": false, "released": record}))
        }
    }
}

fn rocky_config() -> Result<Config> {
    config(&Cmd::Rocky {
        action: Action::Token {
            action: TokenAction::List,
        },
    })
}

fn memo(person: String, owner: String, r: MemoRequest) -> Result<Value> {
    let personal = r.personal.unwrap_or(false);
    if personal && r.private == Some(true) {
        return Err(remedy::advised(
            "personal과 private를 함께 true로 쓸 수 없습니다",
            Fix::Memo,
            Some("회사 비공개는 private, 올린 사람만 보는 개인 메모는 personal 하나만 true로 하십시오".into()),
        ));
    }
    let mut kinds: Vec<String> = Vec::new();
    for kind in r.evidence_kind {
        if !EVIDENCE_KINDS.contains(&kind.as_str()) {
            return Err(evidence_kind_problem());
        }
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    if kinds.is_empty() {
        return Err(evidence_kind_problem());
    }
    let c = rocky_config()?;
    let upload = c.state.join("rocky-upload").join(random_hex(16)?);
    let saved = write_attachments(&upload, r.attachments.unwrap_or_default()).and_then(|paths| {
        save_memo(
            &c,
            Memo {
                project: None,
                held: None,
                editor: None,
                personal: personal.then_some(owner),
                title: r.title,
                date: kst().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
                host: person.clone(),
                evidence: r.evidence,
                evidence_kind: kinds,
                origin: "internal".into(),
                attachments: vec![],
                stored: None,
                bundle: None,
                replaces: r.replaces.unwrap_or_default(),
                retracts: r.retracts.unwrap_or_default(),
                visibility: if personal {
                    Some("private".into())
                } else {
                    r.private
                        .map(|private| if private { "private" } else { "public" }.into())
                },
                topic: r.topic.map(|path| path.replace('\\', "/")),
            },
            &r.body,
            &paths,
            false,
        )
    });
    let cleaned = match upload.try_exists() {
        Ok(true) => fs::remove_dir_all(&upload),
        other => other.map(|_| ()),
    };
    let saved = saved.inspect_err(|_| {
        if let Err(e) = &cleaned {
            eprintln!(
                "{}",
                json!({"upload_cleanup_failed": upload.display().to_string(), "error": e.to_string()})
            );
        }
    })?;
    let mut warnings = saved["warnings"].as_array().cloned().unwrap_or_default();
    if let Err(e) = cleaned {
        warnings.push(json!(format!(
            "임시 첨부 폴더를 지우지 못했습니다: {}: {e}. 메모는 접수되었으니 다시 올리지 마십시오",
            upload.display()
        )));
    }
    if let Err(e) = metrics::rocky_memo(&c, &person) {
        warnings.push(json!(unrecorded(&e)));
    }
    Ok(json!({
        "receipt": saved["file"],
        "state": "accepted",
        "author": person,
        "warnings": warnings,
        "attachments": saved["attachments"],
    }))
}

fn evidence_kind_problem() -> anyhow::Error {
    remedy::advised(
        "근거 종류(evidence_kind)가 없거나 정해진 값이 아닙니다",
        Fix::Evidence,
        Some(format!(
            "evidence_kind에 {} 가운데 하나 이상을 적으십시오",
            EVIDENCE_KINDS.join(", ")
        )),
    )
}

fn write_attachments(dir: &Path, list: Vec<Attachment>) -> Result<Vec<PathBuf>> {
    use base64::Engine;
    let too_big = |name: &str| {
        remedy::advised(
            format!("첨부가 1MB(1048576바이트)를 넘습니다: {name}"),
            Fix::OversizedAttachment,
            None,
        )
    };
    let mut paths = Vec::new();
    for a in list {
        if !valid_name(&a.name) {
            return Err(remedy::advised(
                format!("첨부 파일 이름으로 쓸 수 없습니다: {:?}", a.name),
                Fix::Memo,
                Some(r#"경로 구분자(/ \)나 : * ? " < > | 없이 파일 이름만 적으십시오"#.into()),
            ));
        }
        let text: String = a
            .base64
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        if text.len() > MAX_ATTACHMENT_BYTES.div_ceil(3) * 4 {
            return Err(too_big(&a.name));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&text)
            .map_err(|_| {
                remedy::advised(
                    format!("첨부 내용이 base64가 아닙니다: {}", a.name),
                    Fix::Memo,
                    Some("파일 내용을 표준 base64로 인코딩해 보내십시오".into()),
                )
            })?;
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err(too_big(&a.name));
        }
        fs::create_dir_all(dir)?;
        let path = dir.join(&a.name);
        let mut file = fs::File::create_new(&path).map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => remedy::advised(
                format!("같은 이름의 첨부가 두 번 있습니다: {}", a.name),
                Fix::Memo,
                Some("첨부 이름을 서로 다르게 하십시오".into()),
            ),
            _ => e.into(),
        })?;
        file.write_all(&bytes)?;
        paths.push(path);
    }
    Ok(paths)
}

fn receipt_state(shared: &Shared, person: String, owner: String, receipt: String) -> Result<Value> {
    let name = receipt.rsplit('/').next().unwrap_or_default().to_owned();
    let not_own = || {
        remedy::advised(
            format!("본인이 올린 접수 번호가 아닙니다: {receipt}"),
            Fix::Usage,
            Some("wiki_memo가 돌려준 receipt 값을 그대로 적으십시오. 다른 사람이 올린 글은 wiki_ask로 찾으십시오".into()),
        )
    };
    if !name.ends_with(".md") || name.splitn(4, '-').nth(2) != Some(person.as_str()) {
        return Err(not_own());
    }
    let mut c = shared.config()?;
    c.owner = Some(owner.clone());
    let found = search::replacements(&c, std::slice::from_ref(&receipt))?
        .pop()
        .context("접수 번호 조회 결과가 없습니다")?;
    let memo = memo_path(&c, &name, &owner);
    let source = if memo.is_none() || matches!(found.target, search::Target::Missing) {
        raw_source(&c, &name, &found.target)?
    } else {
        None
    };
    match memo.or_else(|| source.as_ref().map(|s| c.wiki.join(s))) {
        Some(path) if header_host(&path)?.is_some_and(|host| host != person) => {
            return Err(not_own());
        }
        None if !matches!(found.target, search::Target::Missing) => return Err(not_own()),
        _ => {}
    }
    Ok(match found.target {
        search::Target::Waiting => json!({"receipt": receipt, "state": "accepted"}),
        search::Target::Held => {
            let mut reason = None;
            for p in [
                format!("inbox/보류/{name}.reason"),
                format!("inbox/보류/{PRIVATE_DIR}/{name}.reason"),
            ] {
                match fs::read_to_string(c.wiki.join(&p)) {
                    Ok(text) => {
                        reason = Some(text);
                        break;
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => {
                        return Err(anyhow::Error::from(e)
                            .context(format!("보류 사유를 읽지 못했습니다: {p}")));
                    }
                }
            }
            json!({"receipt": receipt, "state": "held", "reason": reason})
        }
        search::Target::Current(paragraphs) => json!({
            "receipt": receipt,
            "state": "installed",
            "paragraphs": paragraphs
                .iter()
                .map(|p| json!({"id": p.id, "path": p.path}))
                .collect::<Vec<_>>(),
        }),
        search::Target::Superseded => json!({"receipt": receipt, "state": "superseded"}),
        search::Target::Missing if let Some(source) = source => {
            json!({"receipt": receipt, "state": "installed", "paragraphs": [], "source": source})
        }
        search::Target::Missing => {
            return Err(remedy::advised(
                format!("접수 번호에 해당하는 글이 없습니다: {receipt}"),
                Fix::Usage,
                Some("wiki_memo가 돌려준 receipt 값을 그대로 적으십시오".into()),
            ));
        }
    })
}

fn disabled_value(list: &DisabledList) -> Value {
    json!({"disabled": list
        .iter()
        .map(|(target, d)| json!({"target": target, "by": d.by, "at": d.at, "reason": d.reason}))
        .collect::<Vec<_>>()})
}

fn disabled_lock(c: &Config) -> Result<fs::File> {
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(c.state.join("rocky-disabled.lock"))?;
    lock.lock()?;
    Ok(lock)
}

fn disable(admin: String, target: String, reason: String) -> Result<Value> {
    let c = rocky_config()?;
    let db = search::synchronize(&c)?;
    let exists = if target.starts_with("p-") {
        search::records(&db, &target)?
            .iter()
            .any(|p| !c.hides(&p.path))
    } else {
        topic_path(&target)
            && !c.hides(&target)
            && db
                .query_row("SELECT 1 FROM files WHERE path=?", [&target], |_| Ok(()))
                .optional()?
                .is_some()
    };
    if !exists {
        return Err(remedy::advised(
            format!("찾기에서 뺄 대상이 없습니다: {target}"),
            Fix::Usage,
            Some(
                "문서 경로(wiki/….md)나 문단 번호(p-…)를 wiki_ask 결과에서 그대로 적으십시오"
                    .into(),
            ),
        ));
    }
    if reason.trim().is_empty() {
        return Err(remedy::advised(
            "빼는 이유가 비어 있습니다",
            Fix::Usage,
            Some("reason에 빼는 이유를 적으십시오".into()),
        ));
    }
    let _lock = disabled_lock(&c)?;
    let mut list = disabled(&c.state)?;
    list.insert(
        target,
        Disabled {
            by: admin,
            at: kst().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            reason,
        },
    );
    storage::write_json(&disabled_path(&c.state), &list)?;
    Ok(disabled_value(&list))
}

fn enable(target: String) -> Result<Value> {
    let c = rocky_config()?;
    let _lock = disabled_lock(&c)?;
    let mut list = disabled(&c.state)?;
    if list.remove(&target).is_none() {
        return Err(remedy::advised(
            format!("찾기에서 빠져 있지 않은 대상입니다: {target}"),
            Fix::Usage,
            Some("wiki_disable 결과의 target 값을 그대로 적으십시오".into()),
        ));
    }
    storage::write_json(&disabled_path(&c.state), &list)?;
    Ok(disabled_value(&list))
}

fn proposals(shared: &Shared) -> Result<Value> {
    let c = shared.config()?;
    let held = catalog::held(&c, None)?;
    let items = held["held"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|mut item| {
            let reason = item["reason"].as_str().unwrap_or_default().to_owned();
            item["kind"] = json!(lint::held_finding(&c, &reason).map_or("other", |(rule, _)| rule));
            item
        })
        .collect::<Vec<_>>();
    Ok(json!({"held": items}))
}

fn memo_path(c: &Config, name: &str, owner: &str) -> Option<PathBuf> {
    let personal = c
        .wiki
        .join(format!("inbox/{PERSONAL_DIR}/{owner}"))
        .join(name);
    if personal.is_file() {
        return Some(personal);
    }
    for dir in ["inbox/보류".to_owned(), "inbox".to_owned()] {
        for dir in [format!("{dir}/{PRIVATE_DIR}"), dir.clone()] {
            let path = c.wiki.join(&dir).join(name);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn raw_source(c: &Config, name: &str, target: &search::Target) -> Result<Option<String>> {
    if let search::Target::Current(paragraphs) = target
        && let Some(source) = paragraphs.iter().flat_map(|p| &p.sources).find(|s| {
            s.starts_with("raw/")
                && !s.split('/').any(|part| part == "첨부")
                && Path::new(s.as_str()).file_name().and_then(|f| f.to_str()) == Some(name)
                && plain_file(c, s)
        })
    {
        return Ok(Some(source.clone()));
    }
    applied_source(c, name)
}

fn plain_file(c: &Config, source: &str) -> bool {
    let path = c.wiki.join(source);
    path.is_file() && catalog::plain_path(&c.wiki, &path).is_ok()
}

pub(super) fn header_host(path: &Path) -> Result<Option<String>> {
    storage::plain(path)?;
    let text = fs::read_to_string(path)?;
    let Some(fields) = catalog::HEADER
        .captures(&text)
        .and_then(|head| serde_yaml::from_str::<serde_yaml::Mapping>(&head[1]).ok())
    else {
        return Ok(None);
    };
    Ok(["호스트", "host"]
        .iter()
        .find_map(|key| fields.get(*key).and_then(serde_yaml::Value::as_str))
        .map(str::to_owned))
}

pub(super) fn owner_of(state: &Path, person: &str) -> Result<String> {
    Ok(load(state)?
        .get(person)
        .map_or(person, |h| h.owner_of(person))
        .to_owned())
}

pub(super) fn is_admin(state: &Path, person: &str) -> Result<bool> {
    Ok(load(state)?.get(person).is_some_and(|h| h.admin))
}

fn applied_source(c: &Config, name: &str) -> Result<Option<String>> {
    let raw = c.wiki.join("raw");
    if !raw.try_exists()? {
        return Ok(None);
    }
    let filed = name
        .get(..9)
        .and_then(|prefix| prefix.strip_suffix('-'))
        .filter(|day| day.bytes().all(|b| b.is_ascii_digit()));
    if let Some(day) = filed {
        let day = format!("{}-{}-{}", &day[..4], &day[4..6], &day[6..]);
        for source in [
            format!("raw/{day}/{name}"),
            format!("raw/{day}/{PRIVATE_DIR}/{name}"),
        ] {
            if plain_file(c, &source) {
                return Ok(Some(source));
            }
        }
    }
    let mut todo = vec![raw];
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                if entry.file_name() != "첨부" {
                    todo.push(path);
                }
            } else if entry.file_name() == name && path.is_file() {
                return Ok(Some(catalog::relative(&c.wiki, &path)?));
            }
        }
    }
    Ok(None)
}

fn conflicts(shared: &Shared, admin: Person) -> Result<Value> {
    let c = reading(shared.config()?, &admin);
    let hidden = shared.hidden(&c)?;
    let db = search::synchronize(&c)?;
    let marked = db.remembered(&shared.live.scans.conflicting, db.mark(), || {
        let marked = db
            .prepare_cached("SELECT record FROM paragraphs WHERE instr(record, ?) > 0")?
            .query_map([r#""conflict":"#], |r| r.get::<_, String>(0))?
            .map(|record| Ok(serde_json::from_str::<paragraph::Paragraph>(&record?)?))
            .collect::<Result<Vec<_>>>()?;
        Ok(Arc::new(marked))
    })?;
    let paragraphs = marked
        .iter()
        .filter(|p| {
            p.replaced_by.is_none()
                && p.retracted_by.is_none()
                && p.conflict.is_some()
                && !c.denies_body(&p.path)
                && !hidden.contains(&p.path)
                && !hidden.contains(&p.id)
        })
        .map(|p| json!({"id": p.id, "path": p.path, "heading": p.heading, "date": p.date, "body": p.body, "conflict": p.conflict, "sources": p.sources}))
        .collect::<Vec<_>>();
    let held = catalog::held(&c, None)?["held"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|item| {
            item["reason"]
                .as_str()
                .is_some_and(|r| r.starts_with("충돌 근거 확인 필요"))
        })
        .collect::<Vec<_>>();
    Ok(json!({"paragraphs": paragraphs, "held": held}))
}

fn unreadable_tokens(e: &anyhow::Error) -> axum::response::Response {
    axum::response::IntoResponse::into_response((
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        json!({"error": {
            "what": format!("토큰 파일을 읽지 못했습니다: {e:#}"),
            "fix": "관리자는 state 폴더의 rocky-tokens.json이 JSON인지 확인하십시오. `wiki rocky token list`로 같은 오류가 나는지 볼 수 있습니다"
        }})
        .to_string(),
    ))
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

fn offline_collect(
    root: &Path,
    dir: &Path,
    exts: &[&str],
    skip_attachments: bool,
    c: &Config,
    hidden: &catalog::Concealed,
    out: &mut BTreeSet<String>,
) -> Result<()> {
    if !dir.try_exists()? {
        return Ok(());
    }
    let mut todo = vec![dir.to_path_buf()];
    while let Some(cur) = todo.pop() {
        for entry in fs::read_dir(&cur)? {
            let entry = entry?;
            let ft = entry.file_type()?;
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                if skip_attachments && entry.file_name() == "첨부" {
                    continue;
                }
                todo.push(path);
            } else if ft.is_file() {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(str::to_lowercase);
                if !ext.as_deref().is_some_and(|e| exts.contains(&e)) {
                    continue;
                }
                let rel = catalog::relative(root, &path)?;
                if c.denies_body(&rel)
                    || hidden.targets.contains(&rel)
                    || hidden.sources.contains(&rel)
                {
                    continue;
                }
                out.insert(rel);
            }
        }
    }
    Ok(())
}

fn build_offline_tar(
    scope: OfflineScope,
    person: &Person,
) -> Result<(Vec<u8>, Vec<String>, usize)> {
    let c = match scope {
        OfflineScope::Public => rocky_config()?,
        OfflineScope::Wiki | OfflineScope::Full => reading(rocky_config()?, person),
    };
    let hidden = catalog::concealed(
        &*search::synchronize(&c)?,
        &c,
        &disabled(&c.state)?.into_keys().collect(),
    )?;
    let mut candidates = BTreeSet::new();
    for top in ["index.md", "log.md", "SCHEMA.md", "AGENTS.md"] {
        let path = c.wiki.join(top);
        if path.is_file()
            && !fs::symlink_metadata(&path)?.file_type().is_symlink()
            && !c.denies_body(top)
            && !hidden.targets.contains(top)
        {
            candidates.insert(top.to_owned());
        }
    }
    offline_collect(
        &c.wiki,
        &c.wiki.join("wiki"),
        &["md"],
        false,
        &c,
        &hidden,
        &mut candidates,
    )?;
    if matches!(scope, OfflineScope::Full) {
        offline_collect(
            &c.wiki,
            &c.wiki.join("raw"),
            &["md", "txt"],
            true,
            &c,
            &hidden,
            &mut candidates,
        )?;
    }
    let mut builder = tar::Builder::new(Vec::new());
    let mut included = Vec::new();
    let mut excluded = 0usize;
    for rel in candidates {
        if sensitive(&rel).is_some() {
            excluded += 1;
            continue;
        }
        let full = c.wiki.join(&rel);
        let Ok(text) = fs::read_to_string(&full) else {
            excluded += 1;
            continue;
        };
        if sensitive(&text).is_some() {
            excluded += 1;
            continue;
        }
        let text = paragraph::without(&rel, &text, &hidden.targets);
        let bytes = text.as_bytes();
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(
            fs::metadata(&full)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0),
        );
        header.set_cksum();
        builder.append_data(&mut header, &rel, bytes)?;
        included.push(rel);
    }
    let tar_bytes = builder.into_inner()?;
    Ok((tar_bytes, included, excluded))
}

fn offline_filename(scope: OfflineScope) -> String {
    format!(
        "wiki-offline-{}-{}.tar",
        scope.as_str(),
        kst().format("%Y%m%d")
    )
}

fn offline_export(scope: OfflineScope, person: Person) -> Result<Value> {
    use base64::Engine;
    let (tar_bytes, files, excluded) = build_offline_tar(scope, &person)?;
    let sha256 = format!("{:x}", Sha256::digest(&tar_bytes));
    let filename = offline_filename(scope);
    let download_path = format!("/export?scope={}", scope.as_str());
    if tar_bytes.len() <= OFFLINE_INLINE_MAX_BYTES {
        let data_base64 = base64::engine::general_purpose::STANDARD.encode(&tar_bytes);
        Ok(json!({
            "mode": "inline",
            "scope": scope.as_str(),
            "filename": filename,
            "file_count": files.len(),
            "excluded": excluded,
            "bytes": tar_bytes.len(),
            "sha256": sha256,
            "encoding": "tar+base64",
            "data_base64": data_base64,
            "download_path": download_path,
            "files": files,
        }))
    } else {
        Ok(json!({
            "mode": "download",
            "scope": scope.as_str(),
            "filename": filename,
            "file_count": files.len(),
            "excluded": excluded,
            "bytes": tar_bytes.len(),
            "sha256": sha256,
            "download_path": download_path,
            "files": files,
        }))
    }
}

async fn export_http(
    axum::Extension(person): axum::Extension<Person>,
    axum::extract::Query(query): axum::extract::Query<ExportQuery>,
) -> axum::response::Response {
    let scope = query.scope.unwrap_or(OfflineScope::Wiki);
    let built = tokio::task::spawn_blocking(move || build_offline_tar(scope, &person)).await;
    match built {
        Ok(Ok((tar_bytes, files, _))) => {
            let sha256 = format!("{:x}", Sha256::digest(&tar_bytes));
            let filename = offline_filename(scope);
            let mut response = axum::response::Response::new(axum::body::Body::from(tar_bytes));
            let headers = response.headers_mut();
            headers.insert(
                axum::http::header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/x-tar"),
            );
            if let Ok(v) =
                axum::http::HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
            {
                headers.insert(axum::http::header::CONTENT_DISPOSITION, v);
            }
            if let Ok(v) = axum::http::HeaderValue::from_str(&sha256) {
                headers.insert(axum::http::HeaderName::from_static("x-wiki-sha256"), v);
            }
            if let Ok(v) = axum::http::HeaderValue::from_str(&files.len().to_string()) {
                headers.insert(axum::http::HeaderName::from_static("x-wiki-files"), v);
            }
            response
        }
        Ok(Err(e)) => axum::response::IntoResponse::into_response((
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            json!({"error": remedy::tool_details(&e, Fix::Usage)}).to_string(),
        )),
        Err(e) => axum::response::IntoResponse::into_response((
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            json!({"error": {"what": e.to_string(), "fix": "다시 시도하십시오"}}).to_string(),
        )),
    }
}

fn serve(
    state: &Path,
    bind: &str,
    allowed_hosts: Vec<String>,
    allowed_origins: Vec<String>,
    tls: Option<(PathBuf, PathBuf)>,
) -> Result<Value> {
    let shared = Arc::new(Shared {
        state: state.to_path_buf(),
        ..Default::default()
    });
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let librarian = Librarian {
            shared: shared.clone(),
        };
        let service = StreamableHttpService::new(
            move || Ok(librarian.clone()),
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default()
                .with_sse_keep_alive(None)
                .with_legacy_session_mode(false)
                .with_json_response(true)
                .with_allowed_hosts(
                    ["localhost", "127.0.0.1", "::1"]
                        .map(String::from)
                        .into_iter()
                        .chain(allowed_hosts),
                )
                .with_allowed_origins(allowed_origins)
                .enforce_origin_validation(),
        );
        let router = axum::Router::new()
            .route("/export", axum::routing::get(export_http))
            .nest_service("/mcp", service)
            .layer(
            axum::middleware::from_fn(
                move |request: axum::extract::Request, next: axum::middleware::Next| {
                    let shared = shared.clone();
                    async move {
                        let mut request = request;
                        let header = request
                            .headers()
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok());
                        match shared.person(header) {
                            Ok(Some(person)) => {
                                request.extensions_mut().insert(person);
                                next.run(request).await
                            }
                            Ok(None) => unauthorized(),
                            Err(e) => unreadable_tokens(&e),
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
        let shutdown = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        match tls {
            None => {
                eprintln!("{}", json!({"listening": format!("http://{address}/mcp")}));
                axum::serve(listener, router)
                    .with_graceful_shutdown(shutdown)
                    .await?;
            }
            Some((cert, key)) => {
                let config = axum_server::tls_rustls::RustlsConfig::from_pem_file(&cert, &key)
                    .await
                    .map_err(|e| {
                        remedy::advised(
                            format!("HTTPS 인증서나 개인 키를 읽을 수 없습니다: {e}"),
                            Fix::Usage,
                            Some("--tls-cert에는 PEM 인증서, --tls-key에는 짝이 맞는 PEM 개인 키 파일을 지정하십시오".into()),
                        )
                    })?;
                eprintln!("{}", json!({"listening": format!("https://{address}/mcp")}));
                let handle = axum_server::Handle::new();
                let stopper = handle.clone();
                tokio::spawn(async move {
                    shutdown.await;
                    stopper.graceful_shutdown(None);
                });
                axum_server::tls_rustls::from_tcp_rustls(listener.into_std()?, config)?
                    .handle(handle)
                    .serve(router.into_make_service())
                    .await?;
            }
        }
        Ok(json!({"stopped": true, "address": address.to_string()}))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(c: &Config, name: &str) {
        let path = c.wiki.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "---\n제목: 메모\n호스트: alice\n---\n본문\n").unwrap();
    }

    fn current(source: &str) -> search::Target {
        search::Target::Current(vec![paragraph::Paragraph {
            sources: vec![source.to_owned()],
            ..Default::default()
        }])
    }

    #[test]
    fn applied_source_checks_the_filed_day_then_walks_raw() {
        let c = test_config("applied-source");
        let found = |name: &str| applied_source(&c, name).unwrap();
        write(&c, "raw/2026-12-20/20261220-101500123456789-alice-day.md");
        write(&c, "raw/2026-12-20/비공개/20261220-101500123456789-alice-private.md");
        write(&c, "raw/2026-12-21/20261220-101500123456789-alice-late.md");
        write(&c, "raw/2026-12-18/custom-123-alice-legacy.md");
        write(&c, "raw/2026-12-20/첨부/sub/20261220-101500123456789-alice-attached.md");
        assert_eq!(
            found("20261220-101500123456789-alice-day.md").as_deref(),
            Some("raw/2026-12-20/20261220-101500123456789-alice-day.md")
        );
        assert_eq!(
            found("20261220-101500123456789-alice-private.md").as_deref(),
            Some("raw/2026-12-20/비공개/20261220-101500123456789-alice-private.md")
        );
        assert_eq!(
            found("20261220-101500123456789-alice-late.md").as_deref(),
            Some("raw/2026-12-21/20261220-101500123456789-alice-late.md")
        );
        assert_eq!(
            found("custom-123-alice-legacy.md").as_deref(),
            Some("raw/2026-12-18/custom-123-alice-legacy.md")
        );
        assert_eq!(found("20261220-101500123456789-alice-attached.md"), None);
        assert_eq!(found("20261220-101500123456789-alice-none.md"), None);
    }

    #[test]
    fn raw_source_uses_paragraph_sources_but_never_attachments() {
        let c = test_config("raw-source");
        let name = "20261220-101500123456789-alice-helm.md";
        write(&c, &format!("raw/2026-12-22/{name}"));
        write(&c, &format!("raw/2026-12-20/첨부/sub/{name}"));
        let source = |s: &str| raw_source(&c, name, &current(s)).unwrap();
        assert_eq!(
            source(&format!("raw/2026-12-22/{name}")).as_deref(),
            Some(format!("raw/2026-12-22/{name}").as_str())
        );
        assert_eq!(
            source(&format!("raw/2026-12-20/첨부/sub/{name}")).as_deref(),
            Some(format!("raw/2026-12-22/{name}").as_str())
        );
        assert_eq!(
            source(&format!("raw/2026-12-21/{name}")).as_deref(),
            Some(format!("raw/2026-12-22/{name}").as_str())
        );
    }
}
