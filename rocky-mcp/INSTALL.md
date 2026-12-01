# 서버로 설치해줘

에이전트가 `rocky-mcp` 브랜치 주소와 함께 "설치해줘"를 받았을 때 따르는 절차입니다. 결과는 사내 리눅스 서버(Rocky Linux 9 x86-64 기준)에서 HTTPS로 도는 위키 MCP 입구입니다. PC 한 대에 개인 위키를 까는 절차는 저장소 맨 위의 [INSTALL.md](../INSTALL.md)입니다.

이 브랜치에는 배포판이 없으므로 서버에서 소스를 빌드합니다.

이미 깔린 `wiki`나 `wiki-rocky` 서비스가 있으면 지우거나 덮어쓰지 않습니다. 2단계에서 멈추고 사용자에게 알립니다.

## 0. 사용자에게 받을 것

설치를 시작하기 전에 아래 네 가지를 묻습니다. 답을 받기 전에는 해당 단계에서 멈춥니다.

| 항목 | 예 | 쓰는 단계 |
|---|---|---|
| 동료가 접속할 서버 주소 | `wiki.example` | 5, 6 |
| 인증서와 개인 키 PEM 파일 위치 | `/etc/pki/wiki/cert.pem`, `/etc/pki/wiki/key.pem` | 5 |
| 기존 위키를 옮겨 올지, 빈 위키로 시작할지 | 옮긴다면 위키 폴더 사본과 `wiki export` 묶음 위치 | 3 |
| sudo를 쓸 수 있는지 | 방화벽 열기와 자동 시작 등록에 필요 | 6 |

인증서는 사내 인증 기관이 발급한 것을 씁니다. 인증서 파일에는 중간 인증서까지 넣고, 개인 키는 암호 없이 둡니다. 두 파일은 1~3단계를 실행할 계정이 읽을 수 있어야 합니다. root만 읽을 수 있으면 5단계에서 `Permission denied`로 멈춥니다. 에이전트는 개인 키 내용을 열거나 대화와 파일에 옮기지 않습니다.

## 1. 빌드 도구

```sh
command -v git && command -v cc || { echo 'git이나 cc가 없습니다'; exit 1; }
command -v cargo || curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal
. "$HOME/.cargo/env"
```

`git`이나 `cc`가 없으면 멈추고, 관리자에게 `sudo dnf install -y git gcc`를 부탁하라고 사용자에게 알립니다. Rust는 사용자 홈(`~/.cargo`)에만 설치되며 sudo가 필요 없습니다.

## 2. 받아서 빌드하고 놓기

```sh
for f in ~/.local/bin/wiki /usr/local/bin/wiki /etc/systemd/system/wiki-rocky.service; do [ -e "$f" ] && { echo "이미 설치된 파일이 있습니다: $f"; exit 1; }; done
git clone --branch rocky-mcp --depth 1 https://github.com/BerryBless/llm-wiki-librarian ~/src/llm-wiki-librarian
cd ~/src/llm-wiki-librarian && cargo build --release --locked
install -D -m 755 target/release/wiki ~/.local/bin/wiki
~/.local/bin/wiki rocky serve --help
```

마지막 명령이 `--tls-cert`, `--allowed-host`를 보여 주면 맞는 판입니다. `~/.local/bin`이 PATH에 없으면 `~/.bashrc`에 더합니다.

## 3. 위키 만들기

사용자가 위치를 말하지 않았으면 위키 폴더 `~/LLM-Wiki`, 상태 폴더 `~/.local/state/wiki-librarian`을 씁니다.

```sh
wiki init --wiki-dir ~/LLM-Wiki --state-dir ~/.local/state/wiki-librarian
mkdir -p ~/LLM-Wiki/wiki/비공개
printf '\n[limits]\nprivate_folder = "wiki/비공개"\nheld_days = 7\n' >> ~/.config/wiki-librarian/config.toml
```

`private_folder`가 있어야 동료가 `private` 메모를 올릴 수 있습니다. `held_days = 7`은 7일 지난 보류 메모를 사서 회차 때 지웁니다(Rocky 결정). 옮겨 온 위키에 이미 오래된 보류가 있으면 첫 회차에 한꺼번에 지워지므로, 그때는 `wiki run --dry-run`의 `purge` 목록을 사용자에게 먼저 보여 줍니다. `config.toml`에 이미 `[limits]`가 있으면 새로 더하지 말고 그 절에 두 줄만 넣습니다.

기존 위키를 옮겨 오면 `wiki init` 전에 위키 폴더 사본을 그 자리에 두고, `wiki init` 직후 `wiki import --from <묶음>`을 실행합니다. 옮기기 전 기기의 정리 사서는 먼저 멈추고, 이 서버에서 `wiki claim`으로 담당을 넘겨받습니다. 자세한 순서는 [README의 설치와 이사](../README.md#설치와-이사)에 있습니다.

## 4. 모델 연결 (사용자가 원할 때)

`wiki_ask`와 `wiki_memo`는 모델 없이 동작합니다. 올라온 메모를 위키에 정리하는 사서(`wiki serve`, `wiki run`)는 모델이 있어야 하므로, 모델 연결은 [INSTALL.md 4단계](../INSTALL.md#4-모델-연결)를 따릅니다. 열쇠는 사용자가 직접 적습니다.

## 5. 띄워 보기

```sh
chmod 600 <개인 키>
wiki rocky serve --bind 0.0.0.0:8765 --tls-cert <인증서> --tls-key <개인 키> --allowed-host <서버 주소>
```

다른 터미널에서 확인합니다.

```sh
curl -sS -o /dev/null -w '%{http_code}\n' -X POST https://<서버 주소>:8765/mcp
```

`401`이 나오면 HTTPS와 토큰 검사가 살아 있는 것입니다. `000`과 함께 인증서 오류가 나면 서버가 아니라 이 기기가 사내 인증 기관을 믿지 않는 것이므로 `--cacert <사내 인증 기관 PEM>`을 붙여 다시 확인합니다. 확인을 마치면 띄운 서버를 Ctrl+C로 멈춥니다.

## 6. 방화벽과 자동 시작 (sudo)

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
systemctl status wiki-rocky --no-pager
```

인증서와 개인 키는 `<사용자>`가 읽을 수 있어야 합니다. 모델을 연결했다면 정리 사서도 같은 꼴로 `wiki-librarian.service`(`ExecStart=/usr/local/bin/wiki serve`)를 등록합니다. 그 사서는 한 위키에 하나만 돌립니다. 모델이 없으면 올라온 메모는 대기함에 쌓입니다. 이때 `private` 메모는 모델 없이 반영되므로 `<사용자>`로 `wiki run`을 돌리면 들어가고, 공개 메모는 모델을 연결할 때까지 기다립니다.

## 7. 토큰 나눠 주기

토큰은 사람마다 하나이고 발급할 때 한 번만 보입니다. 에이전트는 토큰을 대신 발급하거나 대화·파일에 옮기지 않습니다. 사용자가 서버 터미널에서 직접 실행하도록 명령만 알려 줍니다.

```sh
sudo -u <사용자> -i wiki rocky token issue --person <이름>
sudo -u <사용자> -i wiki rocky token issue --person <관리자 이름> --admin
```

토큰 명령은 반드시 1~3단계 계정(`<사용자>`)으로 실행합니다. 다른 계정에서 실행하면 그 계정의 설정을 보므로, 발급이 성공한 것처럼 보여도 서버에서는 401이 나옵니다. 목록과 끊기도 `sudo -u <사용자> -i wiki rocky token list`, `… revoke --person <이름>`으로 합니다.

받은 사람은 [README의 연결](README.md#연결-에이전트-쪽)대로 Claude Code나 Codex에 `https://<서버 주소>:8765/mcp`를 등록하고, 토큰은 환경 변수 `WIKI_TOKEN`에 둡니다. 사내 인증 기관을 믿지 않는 PC에서는 `NODE_EXTRA_CA_CERTS=<사내 인증 기관 PEM>`이 필요합니다.

## 8. 확인

토큰을 받은 사용자가 에이전트에서 `wiki_ask`로 아무 질문이나 하고 답이 오면 설치가 끝난 것입니다. 빈 위키에서는 `"found": false`가 정상입니다. 사용자에게 서버 주소, 위키 폴더, 상태 폴더, 등록한 서비스 이름을 알립니다.

## 갱신

```sh
cd ~/src/llm-wiki-librarian && git pull --ff-only && cargo build --release --locked
install -m 755 target/release/wiki ~/.local/bin/wiki
sudo systemctl stop wiki-rocky
sudo install -m 755 target/release/wiki /usr/local/bin/wiki
sudo systemctl start wiki-rocky
```

## 지우기

`sudo systemctl disable --now wiki-rocky`로 서비스를 멈추고 `/etc/systemd/system/wiki-rocky.service`, `/usr/local/bin/wiki`, `~/.local/bin/wiki`를 지웁니다. 위키 폴더와 상태 폴더는 사용자가 지우라고 할 때만 지웁니다.
