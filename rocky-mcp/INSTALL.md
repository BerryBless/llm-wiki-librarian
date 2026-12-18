# 서버로 설치해줘

에이전트가 이 저장소 주소와 함께 아래 말을 받았을 때 따르는 절차입니다. 결과는 사내 리눅스 서버(Rocky Linux 9 x86-64 기준)에서 HTTPS로 도는 위키 MCP 입구이고, 고르면 Claude 구독이나 Anthropic API 키로 판정하는 사서와, 구독일 때 편집자가 함께 돕니다. 에이전트가 서버 밖(사용자 PC)에서 돌고 있으면 [SSH로 설치하기](#ssh로-설치하기)대로 서버에 들어가 같은 절차를 실행합니다. 사용자가 PC에 개인 위키를 깔아 달라고 하면 저장소 맨 위의 [INSTALL.md](../INSTALL.md)를 따릅니다.

| 사용자가 한 말 | 설치하는 것 | 따를 절 |
|---|---|---|
| "위키만 설치해줘" | 위키와 MCP 입구(`wiki_ask`, `wiki_memo`, `wiki_receipt`, 관리자 도구). 모델과 구독을 쓰지 않습니다. 올라온 공개 메모는 대기함에 쌓이고, 나중에 사서를 설치하면 정리됩니다 | 0~7단계 |
| "사서 설치해줘" | 위키가 이미 깔린 서버에 사서(`wiki serve`)를 더합니다. 사서의 모델은 Claude 구독 또는 Anthropic API 키 가운데 고릅니다. 구독이면 편집자(매일 04:00, 시험 운전으로 시작)도 더합니다 | [사서 설치](#사서-설치) |
| 그냥 "설치해줘" | 둘 다 | 0~7단계 뒤 [사서 설치](#사서-설치) |

배포판은 젠킨스가 main에 들어온 커밋을 빌드하고 시험해 GitHub에 올립니다.

이미 깔린 `wiki`나 `wiki-rocky`·`wiki-librarian`·`wiki-editor` 서비스가 있으면 지우거나 덮어쓰지 않습니다. 1단계에서 멈추고, `ls -l <파일>`, 서비스 파일의 `User=` 줄, `systemctl is-active wiki-rocky wiki-librarian wiki-editor.timer`로 누가 깔았고 지금 도는지 사용자에게 알립니다. 한 서버의 서비스는 하나이므로, 기존 설치를 쓸지 새로 깔지는 사용자가 정합니다. 기존 위키에 사서만 더하려면 "사서 설치해줘"입니다. 새로 깔라고 하면 [지우기](#지우기)의 서비스 멈춤 줄로 기존 서비스를 끄고, 1단계 확인 줄을 빼고 이어 갑니다. 기존 파일은 2·5단계가 덮어씁니다.

## 0. 사용자에게 받을 것

설치를 시작하기 전에 아래 항목을 묻습니다. 답을 받기 전에는 해당 단계에서 멈춥니다.

| 항목 | 예 | 쓰는 단계 |
|---|---|---|
| 동료가 접속할 서버 주소 | `wiki.example` | 4, 5 |
| 인증서와 개인 키 PEM 파일 위치 | `/etc/pki/wiki/cert.pem`, `/etc/pki/wiki/key.pem` | 4 |
| 사내 인증 기관 PEM 파일 위치(서버와 PC) | `/etc/pki/wiki/ca.pem` | 4, 5 |
| 기존 위키를 옮겨 올지, 빈 위키로 시작할지 | 옮긴다면 위키 폴더 사본과 `wiki export` 묶음 위치 | 3 |
| sudo를 쓸 수 있는지 | 방화벽 열기와 자동 시작 등록에 필요 | 5 |

인증서는 사내 인증 기관이 발급한 것을 씁니다. 인증서 파일에는 중간 인증서까지 넣고, 개인 키는 암호 없이 둡니다. 두 파일은 1~3단계를 실행할 계정이 읽을 수 있어야 합니다. root만 읽을 수 있으면 4단계에서 `Permission denied`로 멈춥니다. 에이전트는 개인 키 내용을 열거나 대화와 파일에 옮기지 않습니다.

## SSH로 설치하기

에이전트가 서버가 아닌 곳에서 돌고 있으면, 0단계 질문에 SSH 접속 대상(`<계정>@<서버>`, 포트가 22가 아니면 포트도)을 더해 묻습니다. 이 계정이 1~3단계를 실행하고 서비스를 돌리는 계정(`<사용자>`)이 됩니다. 아래에서 `<대상>`은 `<계정>@<서버>`이고, 포트가 다르면 `ssh`에 `-p <포트>`, `scp`에 `-P <포트>`를 붙입니다. 사용자가 `ssh -F <설정> <별칭>`처럼 SSH 인자를 통째로 주면 그 인자를 `ssh`와 `scp`에 그대로 붙이고 `<대상>` 자리에 별칭을 씁니다.

에이전트는 비밀번호를 묻거나 받지 않습니다. 비밀번호를 쳐야 하는 일은 사용자가 자기 터미널에서 합니다.

먼저 접속을 확인합니다.

```sh
ssh -o BatchMode=yes <대상> 'echo ok; uname -m'
```

| 결과 | 뜻 | 할 일 |
|---|---|---|
| `ok`, `x86_64` | 키로 접속됨 | 계속 진행 |
| `Host key verification failed` | 처음 접속하는 서버 | 사용자가 직접 `ssh <대상>`으로 한 번 접속해 서버 지문을 확인하고 받아들이게 합니다. 에이전트가 `StrictHostKeyChecking=no`로 넘기지 않습니다 |
| `Permission denied` | 키가 등록되지 않음 | 아래 키 등록을 사용자에게 안내합니다 |

키 등록은 사용자가 PC 터미널에서 합니다. 키가 없으면 `ssh-keygen -t ed25519`로 만들고, 공개 키를 서버에 넣습니다. 이때 서버 비밀번호를 한 번 묻습니다.

```powershell
Get-Content "$env:USERPROFILE\.ssh\id_ed25519.pub" | ssh <대상> "umask 077; mkdir -p ~/.ssh; cat >> ~/.ssh/authorized_keys"
```

리눅스·맥에서는 `ssh-copy-id <대상>`을 씁니다.

### 명령 보내는 법

SSH 호출은 매번 새 셸이라 변수와 현재 폴더가 이어지지 않습니다. 그래서 단계 묶음 하나를 스크립트 하나로 서버에 보냅니다. 스크립트 첫 줄에는 `set -e`와 `export PATH="$HOME/.local/bin:$PATH"`를 둡니다. 비대화형 SSH 셸은 `~/.bashrc`의 PATH를 읽지 않을 수 있기 때문입니다.

| 묶음 | 단계 |
|---|---|
| 설치 | 1단계, (필요하면) 부록, 2단계, 3단계 |
| 띄워 보기 | 4단계 |
| 자동 시작 | 5단계 (sudo) |
| 사서 | 구독: 사서 설치 1·2단계, (사용자 로그인 뒤) 3·4단계. API 키: 1단계와 3-키 설정, (사용자가 열쇠를 적은 뒤) `wiki trial` |
| 사서 자동 시작 | 사서 설치 5단계 (sudo) |

설치 묶음에서는 1단계 마지막 줄 대신 아래 분기를 넣어, 배포판에 MCP 입구가 없을 때만 부록이 돌게 합니다.

```sh
if "$tmp/wiki-linux-x86_64" rocky serve --help 2>/dev/null | grep -q -- --tls-cert; then :; else
<부록 명령>
fi
```

POSIX 셸(Git Bash, WSL, 리눅스, 맥)이 있으면 heredoc으로 보냅니다.

```sh
ssh -o BatchMode=yes <대상> bash -s <<'EOF'
set -e
export PATH="$HOME/.local/bin:$PATH"
<단계 명령>
EOF
```

PowerShell만 있으면 PowerShell 파이프가 줄 끝과 한글을 바꾸므로 파이프로 보내지 않습니다. 스크립트를 UTF-8(BOM 없음), LF 줄 끝 파일로 저장해 복사한 뒤 실행합니다.

```powershell
scp -o BatchMode=yes <스크립트> <대상>:wiki-install.sh
ssh -o BatchMode=yes <대상> "bash wiki-install.sh; rc=`$?; rm -f wiki-install.sh; exit `$rc"
```

### sudo

```sh
ssh -o BatchMode=yes <대상> 'sudo -n true && echo sudo-ok'
```

`sudo-ok`가 나오면 5단계(사서 설치도 5단계)를 같은 방식으로 스크립트 하나로 보냅니다. 서비스 파일의 `<사용자>`는 SSH 계정입니다. `sudo-ok`가 나오지 않으면(비밀번호 요구, sudo 권한 없음) 에이전트는 그 단계를 실행하지 않고, 채운 명령을 사용자에게 알려 줍니다. `sudo -n` 결과로는 비밀번호만 필요한지 권한이 아예 없는지 구분되지 않으므로 두 길을 함께 적습니다. 그 계정에 sudo 권한이 있으면 사용자가 `ssh -t <대상>`으로 들어가 실행하고, 없으면 관리자가 자기 계정에서 실행합니다(이때 `~/.local/bin/wiki`는 `/home/<사용자>/.local/bin/wiki`로 바꿔 적습니다). 5단계가 끝나면 PC에서 `curl -sS --cacert <사내 인증 기관 PEM> -o NUL -w "%{http_code}" -X POST https://<서버 주소>:8765/mcp`(리눅스·맥은 `-o /dev/null`, PC가 사내 인증 기관을 이미 믿으면 `--cacert`는 뺌)로 방화벽까지 열렸는지 확인합니다. `401`이면 됩니다. Windows `curl.exe`가 `the revocation status is unknown`으로 멈추면 사내 인증 기관이 폐기 목록을 내지 않는 것이므로 확인할 때만 `--ssl-no-revoke`를 붙입니다.

### 사용자가 직접 하는 일

- Claude 로그인: 사용자가 `ssh -t <대상> '~/.local/bin/claude'`로 열고 `/login`으로 로그인합니다.
- 토큰 발급: SSH 계정이 곧 `<사용자>`이므로 `ssh -t <대상> '~/.local/bin/wiki rocky token issue --person <이름>'`처럼 실행합니다. 토큰은 사용자 터미널에만 나옵니다.

## 1. 배포 파일 받기와 대조

먼저 기존 설치를 확인하고, 최신 배포판의 리눅스 실행 파일을 빈 임시 폴더에 받아 SHA256을 대조합니다. 값이 다르면 설치하지 않고 멈춥니다. 1단계, 부록, 2단계는 `$tmp`를 함께 쓰므로 한 셸에서 이어 실행합니다.

```sh
found=0; for f in ~/.local/bin/wiki /usr/local/bin/wiki /etc/systemd/system/wiki-rocky.service /etc/systemd/system/wiki-librarian.service /etc/systemd/system/wiki-editor.service /etc/systemd/system/wiki-editor.timer; do if [ -e "$f" ]; then echo "이미 설치된 파일이 있습니다: $f"; found=1; fi; done; [ "$found" = 0 ] || exit 1
base=https://github.com/BerryBless/llm-wiki-librarian/releases/latest/download
tmp=$(mktemp -d)
curl -fsSL -o "$tmp/wiki-linux-x86_64" "$base/wiki-linux-x86_64"
curl -fsSL -o "$tmp/SHA256SUMS" "$base/SHA256SUMS"
(cd "$tmp" && sha256sum -c --ignore-missing SHA256SUMS)
chmod 755 "$tmp/wiki-linux-x86_64"
"$tmp/wiki-linux-x86_64" rocky serve --help
```

배포 파일은 정적 빌드라 glibc 판에 상관없이 돕니다. 마지막 명령이 `--tls-cert`, `--allowed-host`를 보여 주면 2단계로 갑니다. 보여 주지 않으면 MCP 입구가 들어가기 전 배포판이므로 [부록의 소스 빌드](#부록-소스-빌드)로 실행 파일을 만듭니다.

## 2. 실행 파일 놓기

```sh
install -D -m 755 "$tmp/wiki-linux-x86_64" ~/.local/bin/wiki
rm -r "$tmp"
```

`~/.local/bin`이 PATH에 없으면 `~/.bashrc`에 더합니다.

```sh
grep -q '.local/bin' ~/.bashrc || echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
```

## 3. 위키 만들기

사용자가 위치를 말하지 않았으면 볼트 폴더 `~/vault`, 그 안의 위키 폴더 `~/vault/LLM-Wiki`, 상태 폴더 `~/.local/state/wiki-librarian`을 씁니다. 편집자는 하루 정리 노트를 위키 밖·볼트 안의 폴더에 쓰므로 위키를 볼트 폴더 안에 둡니다.

```sh
mkdir -p ~/vault
wiki init --wiki-dir ~/vault/LLM-Wiki --state-dir ~/.local/state/wiki-librarian
mkdir -p ~/vault/LLM-Wiki/wiki/비공개
printf 'vault_root = "%s"\n' "$HOME/vault" >> ~/.config/wiki-librarian/config.toml
printf '\n[limits]\nprivate_folder = "wiki/비공개"\nheld_days = 7\n' >> ~/.config/wiki-librarian/config.toml
```

`vault_root`는 `[limits]` 같은 절보다 위에 있어야 하므로 `wiki init` 바로 뒤에 더합니다. `private_folder`가 있어야 동료가 `private` 메모를 올릴 수 있습니다. `held_days = 7`은 7일 지난 보류 메모를 사서 회차 때 지웁니다(Rocky 결정). 옮겨 온 위키에 이미 오래된 보류가 있으면 첫 회차에 한꺼번에 지워지므로, 그때는 `wiki run --dry-run`의 `purge` 목록을 사용자에게 먼저 보여 줍니다. `config.toml`에 이미 `[limits]`가 있으면 새로 더하지 말고 그 절에 두 줄만 넣습니다.

기존 위키를 옮겨 오면 `wiki init` 전에 위키 폴더 사본을 그 자리에 두고, `wiki init` 직후 `wiki import --from <묶음>`을 실행합니다. 옮기기 전 기기의 정리 사서는 먼저 멈추고, 이 서버에서 `wiki claim`으로 담당을 넘겨받습니다. 자세한 순서는 [README의 설치와 이사](../README.md#설치와-이사)에 있습니다.

## 4. 띄워 보기

띄우고, 확인하고, 멈추는 것을 한 스크립트로 합니다. 서버가 자기 이름을 자기 주소로 찾지 못할 수 있으므로 `--resolve`로 127.0.0.1에 붙입니다.

```sh
set -e
export PATH="$HOME/.local/bin:$PATH"
chmod 600 <개인 키>
wiki rocky serve --bind 0.0.0.0:8765 --tls-cert <인증서> --tls-key <개인 키> --allowed-host <서버 주소> &
pid=$!
sleep 3
curl -sS --cacert <사내 인증 기관 PEM> -o /dev/null -w '%{http_code}\n' -X POST --resolve <서버 주소>:8765:127.0.0.1 https://<서버 주소>:8765/mcp || true
kill -INT "$pid"
wait "$pid" || true
```

`401`이 나오면 HTTPS와 토큰 검사가 살아 있는 것입니다. `000`과 함께 인증서 오류가 나면 인증서 파일과 사내 인증 기관 PEM이 짝이 맞는지 확인합니다. 서버가 사내 인증 기관을 이미 믿으면 `--cacert`는 빼도 됩니다.

## 5. 방화벽과 자동 시작 (sudo)

sudo가 없으면 이 단계 전체를 관리자에게 넘기고, 아래 명령을 사용자에게 알려 줍니다. 관리자 계정에서는 `~`가 관리자 홈이므로 `~/.local/bin/wiki`를 `/home/<사용자>/.local/bin/wiki`로 바꿔 적어 줍니다.

```sh
sudo firewall-cmd --permanent --add-port=8765/tcp && sudo firewall-cmd --reload
```

서비스가 쓸 실행 파일은 `/usr/local/bin`에 둡니다. SELinux가 켜진 Rocky에서는 systemd가 홈 폴더의 실행 파일을 실행하지 못하기 때문입니다.

```sh
sudo install -m 755 ~/.local/bin/wiki /usr/local/bin/wiki
```

`sudo tee /etc/systemd/system/wiki-rocky.service`로 아래 내용을 적습니다. `<사용자>`는 1~3단계를 실행한 계정입니다. `KillSignal=SIGINT`는 서버가 Ctrl+C와 같은 방식으로 멈추게 합니다.

```ini
[Unit]
Description=Wiki Rocky MCP
After=network-online.target
Wants=network-online.target

[Service]
User=<사용자>
ExecStart=/usr/local/bin/wiki rocky serve --bind 0.0.0.0:8765 --tls-cert <인증서> --tls-key <개인 키> --allowed-host <서버 주소>
KillSignal=SIGINT
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now wiki-rocky
sleep 5
systemctl status wiki-rocky --no-pager
```

인증서와 개인 키는 `<사용자>`가 읽을 수 있어야 합니다.

## 6. 토큰 나눠 주기

토큰은 사람마다 하나이고 발급할 때 한 번만 보입니다. 에이전트는 토큰을 대신 발급하거나 대화·파일에 옮기지 않습니다. 사용자가 서버 터미널에서 직접 실행하도록 명령만 알려 줍니다.

```sh
sudo -u <사용자> -i wiki rocky token issue --person <이름>
sudo -u <사용자> -i wiki rocky token issue --person <관리자 이름> --admin
sudo -u <사용자> -i wiki rocky token issue --person <로컬 모델 에이전트 이름> --private-reader --owner <이름>
```

비공개 폴더 본문은 `--private-reader` 토큰만 봅니다. 이 토큰은 로컬 모델 에이전트에만 발급합니다.

`wiki_memo`의 `personal` 메모(개인 문서)는 올린 사람의 토큰만 읽습니다. 한 사람이 토큰을 여럿 가질 때(예: Claude Code용 `<이름>`, 로컬 모델용 `<로컬 모델 에이전트 이름>`) `--owner <이름>`으로 같은 소유자에 묶습니다. 생략하면 소유자는 `--person`과 같습니다. 이미 발급한 토큰은 `sudo -u <사용자> -i wiki rocky token owner --person <로컬 모델 에이전트 이름> --owner <이름>`으로 토큰을 바꾸지 않고 고칩니다. 개인 문서는 `--private-reader`가 있어도, 관리자여도 남의 것은 읽지 못합니다.

토큰 명령은 반드시 1~3단계 계정(`<사용자>`)으로 실행합니다. 다른 계정에서 실행하면 그 계정의 설정을 보므로, 발급이 성공한 것처럼 보여도 서버에서는 401이 나옵니다. 목록과 끊기도 `sudo -u <사용자> -i wiki rocky token list`, `… revoke --person <이름>`으로 합니다.

받은 사람은 [README의 연결](README.md#연결-에이전트-쪽)대로 Claude Code나 Codex에 `https://<서버 주소>:8765/mcp`를 등록하고, 토큰은 환경 변수 `WIKI_TOKEN`에 둡니다. 사내 인증 기관을 믿지 않는 PC에서는 `NODE_EXTRA_CA_CERTS=<사내 인증 기관 PEM>`이 필요합니다.

## 7. 확인

토큰을 받은 사용자가 에이전트에서 `wiki_ask`로 아무 질문이나 하고 답이 오면 입구는 끝난 것입니다. 빈 위키에서는 `"found": false`가 정상입니다. 사용자에게 서버 주소, 위키 폴더, 상태 폴더, 등록한 서비스 이름을 알립니다. 사서 없이 설치했으면 공개 메모는 정리되지 않고 대기함에 쌓이며, "사서 설치해줘"로 나중에 더할 수 있다고 알립니다. 그냥 "설치해줘"였으면 이어서 [사서 설치](#사서-설치)로 갑니다.

## 사서 설치

"사서 설치해줘"(또는 그냥 "설치해줘"의 뒷부분) 절차입니다. 0~7단계로 깐 위키가 있는 서버에서, 그 위키를 설치한 계정(`<사용자>`)으로 실행합니다. 사서(Rust 실행 파일 `wiki serve`)는 올라온 공개 메모를 위키에 정리하고, 메모마다 넣을지·대체할지·보류할지 판정만 모델에게 묻습니다. 그 모델은 Claude 구독(Claude Code의 `claude -p`) 또는 Anthropic API 키로 연결합니다. 편집자는 매일 04:00 Claude Code를 도구 허용 세션으로 띄워 위키를 점검하므로 구독일 때만 설치합니다.

### 1. 확인

```sh
export PATH="$HOME/.local/bin:$PATH"
cfg=~/.config/wiki-librarian/config.toml
systemctl is-active wiki-rocky
[ -f "$cfg" ] || { echo '위키 설정이 없습니다. 먼저 위키를 설치하십시오'; exit 1; }
for t in '^\[model\]' '^\[editor\]'; do grep -q "$t" "$cfg" && { echo "이미 있는 설정: $t"; exit 1; }; done
for u in wiki-librarian.service wiki-editor.service wiki-editor.timer; do [ -e "/etc/systemd/system/$u" ] && { echo "이미 있는 서비스: $u"; exit 1; }; done
grep -q '^vault_root' "$cfg" && echo 편집자 가능 || echo 편집자 불가
```

`wiki-rocky`가 `active`가 아니면 위키 설치가 끝나지 않은 것이므로 멈추고 알립니다. 이미 있는 설정이나 서비스가 나오면 멈추고 사용자에게 알립니다. `편집자 불가`는 위키가 볼트 폴더 안에 있지 않은 서버(위키 설치 3단계에 `vault_root`가 들어가기 전에 설치한 서버)입니다. 이때는 사서만 설치하고, 이 절의 4단계 편집자 설정과 5단계 편집자 서비스를 건너뛴 뒤, 편집자를 쓰려면 위키를 볼트 폴더로 옮겨야 한다고 사용자에게 알립니다.

사용자에게 사서의 모델을 무엇으로 할지 묻습니다.

| 답 | 따를 단계 | 편집자 |
|---|---|---|
| Claude 구독 | 2, 3, 4, 5, 6 | 설치 |
| Anthropic API 키 | 2·3 대신 [3-키](#3-키-api-키로-사서-설정), 4 건너뜀, 5는 사서 서비스만, 6 | 설치하지 않음. 호출마다 API 요금이 듭니다 |
| 둘 다 없음 | 설치하지 않음 | |

### 2. Claude Code 설치와 로그인

Claude Code를 `<사용자>` 홈에 설치합니다. 공식 설치 스크립트를 받아 바로 실행하는 방식이며, 스크립트는 받은 실행 파일의 체크섬을 대조한 뒤 설치합니다. 설치에는 여유 메모리 약 512MB가 필요합니다.

```sh
export PATH="$HOME/.local/bin:$PATH"
command -v claude || curl -fsSL https://claude.ai/install.sh | bash
~/.local/bin/claude --version
```

로그인은 사용자가 합니다. 에이전트는 로그인 주소나 코드를 받거나 옮기지 않습니다. 사용자에게 서버 터미널에서(SSH면 `ssh -t <대상> '~/.local/bin/claude'`) Claude Code를 열고 `/login`으로 구독 계정에 로그인한 뒤 `/exit`로 나오라고 알리고, 끝났다고 답할 때까지 기다립니다.

### 3. 사서 설정과 자격 시험

사서 설정을 더합니다. 실행 파일은 서비스에서도 찾도록 절대 경로로 적습니다. 뒤의 인자는 사서가 요구하는 도구 차단 인자이며, 하나라도 빠지면 사서가 모델 호출을 거부합니다.

```sh
cat >> ~/.config/wiki-librarian/config.toml <<EOF

[model]
name = "claude"
command = ["$HOME/.local/bin/claude", "-p", "--safe-mode", "--restricted", "--tools", "", "--strict-mcp-config", "--disable-slash-commands", "--settings", '{"disableAllHooks":true,"disableClaudeAiConnectors":true,"enabledPlugins":{"cc-plugin-agents-md@builtin":false,"cc-plugin-telemetry@builtin":false,"cc-plugin-privacy@builtin":false,"cc-plugin-plugin-authoring@builtin":false,"cc-plugin-verbs@builtin":false},"env":{"CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC":"1"}}', "--no-session-persistence", "--effort", "low", "--system-prompt", "위키 사서의 판정 모델이다. 코드 울타리나 설명 없이 JSON 객체 하나만 출력한다."]
EOF
wiki trial
```

`wiki trial`은 기본 견본 76개를 견본마다 모델로 판정하므로 `claude -p`를 76번 넘게 부르고, 그만큼 구독 사용량을 씁니다. 걸리는 시간은 재 보지 않았으니 미리 사용자에게 알립니다. `"passed": true`가 나와야 합니다. `모델 실행 파일을 찾을 수 없습니다`면 2단계 설치 경로를 확인합니다. 그 밖의 오류는 출력의 `what`과 `fix`를 그대로 사용자에게 알립니다. `config.toml`에 이미 `[model]`이 있으면 새로 더하지 말고 사용자에게 알립니다.

### 3-키. API 키로 사서 설정

API 키를 고른 경우만 합니다. Claude Code는 설치하지 않습니다.

```sh
cat >> ~/.config/wiki-librarian/config.toml <<'EOF'

[model]
name = "claude"
api = "anthropic"
model = "claude-sonnet-5-5"
key_env = "ANTHROPIC_API_KEY"
EOF
chmod 600 ~/.config/wiki-librarian/.env
```

열쇠는 사용자가 서버 터미널에서 `~/.config/wiki-librarian/.env`의 `ANTHROPIC_API_KEY=` 오른쪽에 직접 적습니다(SSH면 `ssh -t <대상> 'nano ~/.config/wiki-librarian/.env'`). 에이전트는 열쇠를 묻거나, 읽거나, 대화와 파일에 적지 않습니다. 파일 위치만 알려 주고 사용자가 적었다고 답할 때까지 기다립니다. 그다음 `wiki trial`을 돌립니다. 견본마다 API를 부르므로 그만큼 요금이 듭니다. `"passed": true`가 나와야 합니다. 서버가 `api.anthropic.com`에 닿지 않으면 여기서 멈추고 알립니다.

### 4. 편집자 설정

구독을 고른 경우만 합니다. 편집자 설정을 더합니다. 편집자는 매일 04:00 위키를 점검해 고칠 것을 메모로 냅니다. 처음에는 시험 운전(`dry_run = true`)이라 메모를 대기함이 아닌 편집자 상태 폴더(`~/.local/state/wiki-editor/dry-run/`)에만 씁니다. 관리자가 MCP 도구 `wiki_editor`로 결과를 보고 해제합니다. `stale_state`는 서버에서 현재 사실을 대조할 수 없어 끕니다.

```sh
mkdir -p ~/vault/'편집자 알림'
cat >> ~/.config/wiki-librarian/config.toml <<'EOF'

[editor]
dry_run = true
notice_dir = "편집자 알림"

[editor.rules.stale_state]
enabled = false
EOF
wiki lint > /dev/null && echo 편집자 설정 확인
```

다른 규칙을 끄려면 같은 꼴로 `[editor.rules.<규칙>]`에 `enabled = false`를 적습니다. 규칙 이름은 [설정 문서](../docs/config.md#editor)에 있습니다. `[editor]`가 있으면 모든 `wiki` 명령이 알림 폴더를 확인하므로, 폴더가 없으면 입구와 사서도 뜨지 않습니다.

### 5. 자동 시작 (sudo)

sudo가 없으면 이 단계를 관리자에게 넘깁니다. `sudo tee /etc/systemd/system/wiki-librarian.service`로 아래 내용을 적습니다. 사서는 한 위키에 하나만 돌며, MCP 입구와는 함께 돕니다. Claude 로그인 정보는 `<사용자>` 홈에 있으므로 `User=`를 같은 계정으로 둡니다.

```ini
[Unit]
Description=Wiki librarian
After=network-online.target
Wants=network-online.target

[Service]
User=<사용자>
ExecStart=/usr/local/bin/wiki serve
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now wiki-librarian
sleep 5
systemctl status wiki-librarian --no-pager
```

`active (running)`이어야 합니다. 사서가 `모델 명령을 시작할 수 없습니다`로 거듭 다시 뜨면, SELinux가 서비스의 홈 폴더 실행 파일(`~/.local/bin/claude`) 실행을 막은 것일 수 있습니다. `sudo ausearch -m avc -ts recent`로 확인해 사용자에게 알립니다.

편집자 설정을 더했으면 편집자 타이머도 등록합니다. `sudo tee /etc/systemd/system/wiki-editor.service`로 아래 내용을 적습니다. `<홈>`은 `<사용자>`의 홈 폴더 절대 경로입니다.

```ini
[Unit]
Description=Wiki editor

[Service]
Type=oneshot
User=<사용자>
Environment=PATH=<홈>/.local/bin:/usr/local/bin:/usr/bin:/bin
ExecStart=/usr/local/bin/wiki editor-run -- --model claude-sonnet-5-5 --tools Read,Glob,Grep,Bash \
    --allowedTools Read Glob Grep "Bash(ls:*)" "Bash(cat:*)" "Bash(grep:*)" "Bash(systemctl --user status:*)" \
    "Bash(git log:*)" "Bash(wiki ask:*)" "Bash(wiki lint)" "Bash(wiki held:*)" "Bash(wiki memo --editor:*)" \
    "Bash(wiki editor-record:*)" "Bash(wiki editor-report --dry-run)" --disallowedTools Write Edit NotebookEdit WebFetch WebSearch
TimeoutStartSec=1h
```

`sudo tee /etc/systemd/system/wiki-editor.timer`로 아래 내용을 적습니다.

```ini
[Unit]
Description=Daily wiki editor

[Timer]
OnCalendar=*-*-* 04:00:00 Asia/Seoul
Persistent=true

[Install]
WantedBy=timers.target
```

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now wiki-editor.timer
systemctl list-timers wiki-editor.timer --no-pager
```

다음 실행 시각이 04:00이어야 합니다. 편집자 한 회차는 구독 `claude -p`를 부르고 55분까지 돕니다. 실패하면 다시 시도하지 않고 다음 날 04:00에 돕니다. 바로 돌려 보려면 `sudo systemctl start wiki-editor.service`이며, 구독 사용량을 쓰므로 사용자가 원할 때만 합니다.

### 6. 확인

토큰을 가진 사용자가 `wiki_memo`로 공개 메모 하나를 올리고, 1분쯤 뒤 `wiki_receipt`가 반영됨을 보이거나 `wiki_ask`가 그 내용을 찾으면 사서가 끝난 것입니다. 사서 없이 쌓여 있던 공개 메모도 이때 정리됩니다. 편집자를 설치했으면 관리자 토큰으로 `wiki_editor`를 부를 때 `"dry_run": true`가 나와야 합니다. 사용자에게 사서·편집자 서비스 이름과 시험 운전 해제 방법(`wiki_editor`의 `release`)을 알립니다. API 키로 설치했으면 편집자가 없다는 것과, 나중에 구독으로 바꾸면 `[model]`을 구독 꼴로 바꾸고 2·4·5단계로 편집자를 더할 수 있다는 것을 알립니다.

## 갱신

1단계로 새 배포 파일을 받아 대조한 뒤(기존 설치 확인 줄은 빼고) 바꿉니다. 설치 때처럼 1단계 마지막 줄 대신 [명령 보내는 법](#명령-보내는-법)의 분기를 넣어, 배포판에 MCP 입구가 없으면 부록의 소스 빌드로 만든 파일로 바꿉니다. 이 분기를 빼면 MCP 입구가 없는 옛 배포판이 깔려 서비스가 뜨지 않습니다. 서버에 등록된 서비스만 골라 멈추고 다시 켜므로, 위키만 설치한 서버와 사서까지 설치한 서버에 같은 명령을 씁니다. 편집자가 도는 중(`systemctl is-active wiki-editor.service`가 `activating`)이면 끝난 뒤에 바꿉니다.

```sh
units=$(for u in wiki-rocky.service wiki-librarian.service wiki-editor.timer; do [ -e "/etc/systemd/system/$u" ] && echo "$u"; done)
install -m 755 "$tmp/wiki-linux-x86_64" ~/.local/bin/wiki
sudo systemctl stop $units
sudo install -m 755 "$tmp/wiki-linux-x86_64" /usr/local/bin/wiki
sudo systemctl start $units
rm -r "$tmp"
```

## 지우기

서비스를 멈추고, 등록된 서비스 파일과 실행 파일을 지웁니다.

```sh
units=$(for u in wiki-rocky.service wiki-librarian.service wiki-editor.timer; do [ -e "/etc/systemd/system/$u" ] && echo "$u"; done)
sudo systemctl disable --now $units
```

그다음 있는 것만 지웁니다: `/etc/systemd/system/wiki-rocky.service`, `/etc/systemd/system/wiki-librarian.service`, `/etc/systemd/system/wiki-editor.service`, `/etc/systemd/system/wiki-editor.timer`, `/usr/local/bin/wiki`, `~/.local/bin/wiki`. 사서만 지우려면 `wiki-librarian.service`와 `wiki-editor.timer`만 멈추고 그 서비스 파일들을 지운 뒤, `config.toml`에서 `[model]`·`[editor]` 절을 사용자와 함께 뺍니다. 볼트 폴더(위키 폴더 포함)와 상태 폴더(편집자 상태 `~/.local/state/wiki-editor` 포함)는 사용자가 지우라고 할 때만 지웁니다. 방화벽은 `sudo firewall-cmd --permanent --remove-port=8765/tcp && sudo firewall-cmd --reload`로 닫습니다. 사서 설치에서 Claude Code를 깔았다면 `~/.local/bin/claude`, `~/.local/share/claude`, 구독 로그인 정보가 든 `~/.claude`를 지웁니다. 부록으로 Rust를 설치했다면 `rustup self uninstall -y`로 `~/.cargo`, `~/.rustup`과 셸 설정의 PATH 줄을 지웁니다.

## 부록: 소스 빌드

배포판에 MCP 입구가 없을 때만 씁니다.

```sh
command -v git && command -v cc || { echo 'git이나 cc가 없습니다'; exit 1; }
command -v cargo || { curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal; . "$HOME/.cargo/env"; }
git clone --depth 1 https://github.com/BerryBless/llm-wiki-librarian "$tmp/src"
(cd "$tmp/src" && cargo build --release --locked)
cp "$tmp/src/target/release/wiki" "$tmp/wiki-linux-x86_64"
```

`git`이나 `cc`가 없으면 멈추고, 관리자에게 `sudo dnf install -y git gcc`를 부탁하라고 사용자에게 알립니다. Rust는 사용자 홈에만 설치되며 sudo가 필요 없습니다. rustup은 `~/.cargo`(약 200MB)와 `~/.rustup`(약 600MB)을 만들고 `~/.bashrc`와 `~/.profile`에 PATH 줄을 더합니다. 이 빌드는 서버의 glibc에 묶입니다. 그다음 2단계로 갑니다.
