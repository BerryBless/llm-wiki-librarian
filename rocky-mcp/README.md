# rocky-mcp: 사서 위키 사내 MCP 입구

회사 Rocky 서버의 사서 위키에 사람 15명과 그들의 에이전트(Claude Code, Codex)가 MCP 하나로 찾고 올리는 입구다. 이 문서는 구현 전에 쓴 호출자 관점의 사용법이고, 구현의 완료 기준이다.

결정 출처: 2026-11-30 사용자 그릴링(질문 Q3~Q32). B안 설계(근거 종류, 근거 위치 확인, 끄기, 사용 기록, 편집자)는 hermes-infra `docs/superpowers/research/2026-11-30-librarian-wiki-plan-b.md`.

## 무엇이 정해졌나

| 영역 | 결정 |
|---|---|
| 뼈대 | 사서 설계 유지: 메모를 내면 사서가 판정해 붙이고 옛 글자를 남긴다. 직접 편집하는 위키 엔진은 쓰지 않는다 |
| 쓰는 사람 | 나와 동료, 동시에 15명. 모두 에이전트를 쓴다 |
| 입구 | 모두 이 MCP 하나. 사람용 검색창·봇은 처음에 만들지 않는다. PC의 `wiki` 명령은 Rocky로 옮긴 뒤 쓰지 않는다 |
| 인증 | 사내망 + HTTPS + 사람마다 개인 토큰. 장비 인증서는 쓰지 않는다 |
| 보기 | 모든 문서를 모두가 본다. 비공개 문서도 본문까지. "비공개"는 모델·원격 백업으로 보내지 않는다는 뜻만 남는다 |
| 올리기 | 모두 동시에. 글 메모는 일반 사서 처리(판정·배치·대체). 첨부는 1MB까지 |
| 고치기 | 누구나 근거를 붙여 대체·철회. 어긋나는 글은 둘 다 남기고 관리자가 결정 |
| 관리자 전용 | 편집자 제안 승인, 끄기·켜기 |
| 찾기 | 확실하지 않으면 "못 찾음", 비슷한 문단은 따로 |
| 클라우드 AI | 사람이 요약을 자기 에이전트에게 넘기면 에이전트가 올린다. 근거 종류 `AI 의견` |

## 연결 (에이전트 쪽)

관리자에게 개인 토큰을 받아 환경 변수 `WIKI_TOKEN`에 둔다. 토큰은 설정 파일이나 저장소에 쓰지 않는다.

Claude Code:

```
claude mcp add --transport http wiki https://<사내 주소>/mcp --header "Authorization: Bearer ${WIKI_TOKEN}"
```

Codex (`~/.codex/config.toml`):

```toml
[mcp_servers.wiki]
url = "https://<사내 주소>/mcp"
bearer_token_env_var = "WIKI_TOKEN"
```

- 사내 인증서를 PC가 믿지 않으면 Claude Code는 `NODE_EXTRA_CA_CERTS`에 사내 CA 파일을 준다.
- Claude Code 연결은 씽크패드 로컬 http 주소로 시험했다(맞는 토큰 Connected, 틀린 토큰 401). Codex와 HTTPS 연결은 아직 시험하지 않았다.
- 사내망 밖에서는 연결되지 않고 오류로 끝난다. 로컬 사본으로 대신 답하지 않는다.

## 도구

모든 도구의 설명 글에 위키 사용 규칙이 들어간다: 먼저 찾기, 근거 필수, 올리지 않을 것(비밀값, 개인정보, 대화 전문, 원시 로그). 꼭 지켜야 할 규칙은 서버가 다시 검사한다.

### `wiki_ask` — 찾기

| 입력 | 뜻 |
|---|---|
| `question` | 질문 (필수) |
| `limit` | 최대 문단 수, 기본 5 |
| `history` | 대체·철회된 옛 문단도 볼지, 기본 false |

출력은 지금 `wiki ask` JSON에 `similar`와 문단별 `coverage`를 더한 것이다.

```json
{"found": false,
 "paragraphs": [],
 "similar": [{"id": "p-…", "path": "wiki/jenkins.md", "heading": "백업", "date": "2026-11-27", "body": "…", "sources": ["raw/…"], "coverage": {"hits": 1, "of": 3}}],
 "raw": [], "raw_excluded": 0}
```

- `coverage`는 질문 낱말 `of`개 가운데 문단(문서 경로·제목·소제목·본문)에 있는 것이 `hits`개라는 뜻이다. 조사를 뗀 형태와 동의어도 같은 낱말로 센다.
- 엄격 기준(임시): `hits`가 2개 이상이면 `paragraphs`, 아니면 `similar`. 한 낱말 질문은 그 낱말이 있으면 `paragraphs`. `found`는 `paragraphs`가 있을 때만 true다. 원자료(`raw`)만 걸린 경우에도 `found`는 false다.
- `paragraphs`와 `similar`는 각각 `limit`개까지다.
- 같은 동의어 묶음에 든 질문 낱말(예: "젠킨스(Jenkins)")은 한 낱말로 센다.
- 비공개 폴더(`[limits] private_folder`)와 비공개 메모 원자료도 MCP 찾기에서는 본문까지 나온다(2026-11-30 사용자 결정: 사내망이므로 보여 준다). `never_send` 패턴에 걸린 문서는 여전히 제목만 나온다. PC의 `wiki ask`는 그대로 제목만 보여 준다.
- 엄격 기준은 MCP 입구에만 적용된다. PC의 `wiki ask`는 그대로다.
- 동의어 표: 설정 파일 옆 `synonyms.json`. 예 `[["jenkins", "젠킨스"], ["svn", "서브버전", "subversion"]]`. 띄어쓰기 없는 낱말만 쓴다. 요청마다 다시 읽는다. 첫 내용은 아직 정하지 않았다.
- 문단마다 `evidence_kind`와 올린 사람 `author`를 붙이는 일은 아직 만들지 않았다(올린 메모 머리말에는 남는다).

### `wiki_memo` — 올리기

| 입력 | 뜻 |
|---|---|
| `title`, `evidence`, `body` | 제목, 근거, 본문 (필수) |
| `evidence_kind` | 실행·사용자·자료·AI 의견 가운데 하나 이상 (필수) |
| `replaces` | 대체할 문단 번호(`p-…`) 또는 접수 번호 목록 |
| `retracts` | 철회할 문단 번호 목록. 대체·대상 문서·비공개·첨부와 함께 쓰지 않는다 |
| `topic` | 들어갈 문서 `wiki/….md` |
| `private` | true면 모델·원격 백업으로 보내지 않음, false면 공개. 그림·PDF 첨부에는 꼭 적는다 |
| `attachments` | 파일 이름과 내용(base64), 하나에 1MB까지 |

출력:

```json
{"receipt": "inbox/20261130-180143147947400-kim-제목.md", "state": "accepted", "author": "kim", "warnings": [], "attachments": []}
```

- 접수 번호(`receipt`)는 대기함 파일 경로다. `replaces`에 그대로 넣을 수 있다. 올린 사람은 토큰의 이름으로 정해지고 파일 이름과 머리말 `호스트`에 남는다. 근거 종류는 머리말 `근거 종류`에 남는다.
- 근거 칸의 위치(`raw/…`, `wiki/….md`, `p-…`, 접수 번호)는 백틱이나 링크로 감싼다. 사서가 실제로 있는지 확인하는 일은 아직 만들지 않았다.
- 한 번 호출의 요청 크기는 4MB(rmcp 기본값)까지다. 쓰면서 413이 잦으면 늘린다(2026-11-30 사용자 결정). base64로 1MB 첨부는 약 1.33MB가 되므로 1MB 첨부는 한 번에 2개까지 넣는다. 넘으면 HTTP 413이 난다.
- 거부되면 MCP 도구 오류로 `what`과 `fix`를 돌려준다. 예: 근거 없음, 근거 종류 없음, 민감정보 패턴, 첨부 1MB 초과.
- 접수는 바로 끝나고, 위키 반영은 다음 사서 회차(30분 간격)다.

### `wiki_receipt` — 올린 글의 처리 결과

| 입력 | 뜻 |
|---|---|
| `receipt` | `wiki_memo`가 돌려준 번호 |

출력: `accepted`(대기) / `held`(보류, 사유) / `installed`(반영, 문단 번호와 문서 경로) / `superseded`(반영 뒤 모두 대체·철회됨). 자기가 올린 것만 볼 수 있다.

### 관리자 전용

| 도구 | 하는 일 |
|---|---|
| `wiki_disable`, `wiki_enable` | 문서(`wiki/….md`)·문단(`p-…`)을 MCP 찾기에서 빼거나 되돌림. 지우지 않는다. 누가 언제 왜 뺐는지 `<state_dir>/rocky-disabled.json`에 남고, 두 도구 모두 지금 빠진 목록을 돌려준다 |
| `wiki_proposals` | 보류된 공개 메모 목록과 종류(`cleanup_proposal`, `duplicate_hold`, `external_edit`, `other`) |
| `wiki_conflicts` | 충돌 요약이 붙은 현재 문단과 "충돌 근거 확인 필요"로 보류된 메모 |

- 관리자 토큰이 아니면 이 도구는 목록에 나오지 않고, 불러도 `what`·`fix`와 함께 거부된다.
- 뺀 문단은 `paragraphs`, `similar`, `history`, 문서 제목 목록에서 빠지고, 그 문단의 원자료(`raw/…`)도 `raw`에서 빠진다. 같은 원자료를 쓰는 다른 문단의 원자료 표시도 함께 빠진다.
- 빼기는 MCP 찾기에만 적용된다. PC의 `wiki ask`와 사서의 중복·충돌 판정은 뺀 글을 그대로 본다.
- 제안 승인·충돌 고르기는 따로 도구를 두지 않았다. `wiki_memo`의 `replaces`·`retracts`로 올린다(누구나 근거를 붙여 대체·철회할 수 있다는 결정과 같다).
- 보류 메모는 보류된 지 7일(사유 파일 시각 기준)이 지나면 사서 회차 시작 때 첨부와 함께 지워진다. 회차 결과의 `purged`에 지운 목록이 나온다. "외부 수정" 보류는 보호 기준이 기억하므로 지우지 않는다. 지워진 메모의 `wiki_receipt`는 "접수 번호에 해당하는 글이 없습니다"가 된다.

## 토큰 (관리자 쪽)

```
wiki rocky token issue --person 사용자A
wiki rocky token issue --person 관리자 --admin
wiki rocky token revoke --person 사용자A
wiki rocky token list
```

- 사람 이름에는 공백·하이픈(-)·파일명에 못 쓰는 문자를 쓰지 않는다. 이 이름이 올린 메모의 작성자가 된다.
- `issue`는 토큰을 한 번만 보여 준다. 서버는 sha256 해시만 `<state_dir>/rocky-tokens.json`에 저장한다.
- `revoke`는 바로 끊는다. 같은 사람에게 새 토큰을 다시 줄 수 있다.
- 사람별 찾기·올리기 횟수는 `<state_dir>/runs/daily/<날짜>.json`의 `rocky.asks.<이름>`, `rocky.memos.<이름>`에 쌓이고, `사서 현황.md`의 "최근 7일"에 "사람별 찾기·올리기: kim 3·1" 꼴로 나온다. 올리기는 접수된 것만 센다. 질문 글은 남기지 않는다.

## 확인 방법

1. Claude Code 한 대, Codex 한 대를 위 설정으로 붙여 `wiki_ask`가 답한다. 토큰 없음·틀린 토큰·끊은 토큰은 각각 거부된다.
2. 동료 토큰으로 관리자 도구가 목록에 없고, 직접 불러도 거부된다.
3. 질문 시험지(가상 위키 + 질문과 기대 답)에서 엄격 기준이 거짓 찾음 없이 기대 문단을 돌려준다.
4. 근거 없는 메모, 근거 종류 없는 메모, 1MB 넘는 첨부가 각각 `what`·`fix`와 함께 거부된다.
5. `wiki_memo`로 올린 글이 다음 사서 회차 뒤 `wiki_receipt`에서 `installed`가 되고, 꼬리줄에 올린 사람이 있다. `replaces`가 반영된다.
6. 15개 토큰으로 동시에 `wiki_ask`를 보내 실패 0건(씽크패드 실측: 15명 동시 최대 1.00초, 색인 없을 때 5.56초. Rocky에서 다시 잰다).
7. `private` 메모가 모델 호출 기록과 원격 백업 목록에 없다.
8. 질문 글이 서버 기록·DB 어디에도 없다.

## 구현 상태

- 언어와 라이브러리: Rust, 공식 MCP SDK `rmcp` 3.12(Streamable HTTP, 상태 없는 JSON 응답), `axum` 0.8.
- 띄우기: `wiki rocky serve --bind 127.0.0.1:8765` → `http://<주소>/mcp`. 모든 요청은 `Authorization: Bearer <토큰>`을 확인하고, 토큰 파일은 요청마다 다시 읽으므로 `revoke`가 바로 적용된다.
- 된 것: `wiki_ask`(엄격 기준, `similar`, `coverage`, 동의어 표), 관리자 토큰과 관리자 도구 4개(`wiki_disable`, `wiki_enable`, `wiki_proposals`, `wiki_conflicts`), `wiki_memo`(근거 종류·올린 사람·첨부 1MB), `wiki_receipt`(본인 것만), 토큰 발급·끊기·목록, 토큰 없음·틀림·끊김 401, 사람별 사용 기록.
- `private` 메모는 설정 `[limits] private_folder`가 있어야 받는다.
- 안 된 것: HTTPS, 루프백 밖 주소 허용, 찾기 결과의 `evidence_kind`·`author`, 근거 위치 존재 확인, Linux 빌드, SVN→Jenkins 빌드·자동 배포.
- 확인 못 한 것: 실제 사서 회차 뒤 `installed`와 `replaces` 반영(사서 회차는 모델을 부르므로 시험하지 않았다).

## 질문 시험지 결과 (2026-11-30, 임시)

가상 위키(주제 7개, 문단 14개, 지어낸 사내 사실)와 질문 30개로 후보 기준 4개를 같은 조건에서 비교했다. 동의어 표는 `jenkins=젠킨스`, `svn=서브버전=subversion`, `프린터=복합기`.

| 기준 | 맞음 | 거짓 찾음 | 놓침 | 엉뚱한 문단 섞임 |
|---|---|---|---|---|
| A 2개 이상(한 낱말 질문은 1개) | 27/30 | 1 | 1 | 1 |
| B 60% 이상 | 24/30 | 1 | 5 | 0 |
| C 절반 이상 | 20/30 | 3 | 0 | 7 |
| D 2개 이상이면서 절반 이상 | 27/30 | 1 | 1 | 1 |

A와 D가 같아 더 단순한 A를 임시 기준으로 했다. 뒤에 동의어 묶음을 한 낱말로 세도록 고치고 질문 2개("젠킨스(Jenkins) 라이선스", "NAS 백업 계정")와 NAS 문단 하나를 더해 다시 돌렸다: A 27/32, 거짓 찾음 1, 놓침 1, 섞임 3(새 섞임은 "백업"에 NAS 계정 문단, "NAS 백업 계정"에 Jenkins 백업 문단). 남은 틀림: "스테이징 서버 주소"(주소가 없는데 찾음), "VPN 끊김"(본문 "끊기면"과 안 맞아 놓침), "SVN 저장소 주소가 뭐예요"(Jenkins 플러그인 문단이 섞임). 실제 질문으로 만든 시험지로 다시 정한다.

## 아직 정하지 않은 것


- 사내 주소, 사내 인증서 발급 방식.
- 찾기 엄격 기준과 동의어 표의 첫 내용(질문 시험지로 정함).
