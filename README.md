# <img src="crates/app/assets/burndeck.png" width="36" alt=""> Burndeck

Windows 10/11 화면 가장자리에 AI 구독 계정별 사용량을 보여 주는 레일입니다. 리셋 전에 남을 한도와 남은 시간을 기준으로 다음에 쓸 계정을 추천합니다. 5시간 한도를 거의 다 썼거나 장기 한도를 소진한 계정은 건너뜁니다. 리셋 시각이 없는 미사용 계정은 리셋 시각을 아는 추천 후보 뒤에 둡니다.

링에 마우스를 올리면 상세 카드(우상단 새로고침·설정 아이콘)가, 레일을 클릭하면 전체 순위가 열립니다. 우클릭하거나 트레이 메뉴·패널 하단에서 **설정**, 표시 형태 전환(표준/슬림/캡슐만), 새로고침, 유령 모드, 시작 시 실행, 종료를 선택하세요.

## 미리 보기

| 기본 레일 (표준 56px) | 슬림 레일 (40px) |
|---|---|
| ![기본 레일](docs/screenshots/rail.png) | ![슬림 레일](docs/screenshots/rail-slim.png) |

| 마우스오버 상세 카드 | 레일 클릭 · 확장 패널 |
|---|---|
| ![호버 카드](docs/screenshots/hover.png) | ![확장 패널](docs/screenshots/panel.png) |

| 옵션 창 · 계정 관리 및 브라우저 로그인 | 옵션 창 · 표시 방법 및 실시간 미리보기 |
|---|---|
| ![옵션 창 - 계정 관리](docs/screenshots/settings-accounts.png) | ![옵션 창 - 표시 방법](docs/screenshots/settings-display.png) |

- 공급자 아이콘은 Claude·OpenAI(Codex)·Google Antigravity(Gemini)·Grok 공식 벡터 로고를 사용하며, 같은 공급자에 계정이 둘 이상일 때만 우하단 구분 배지(`A`·`B`·`C`, `개`·`엔`)를 함께 표시합니다.
- **설정 창**에서 텍스트 에디터를 열지 않고도 표시 방법 변경, 계정 추가·순서 조정·삭제, 이 PC 로그인 자동 스캔, 웹브라우저 OAuth 로그인(`브라우저로 로그인`), Claude 상태줄 연결을 바로 처리할 수 있습니다. 저장 시 기존 `config.toml`의 주석과 확장 필드를 보존하며 최초 수정 전 `config.toml.bak`을 자동으로 남깁니다.

## 1. 실행 파일 준비

[최신 릴리스](https://github.com/ryouiki/burndeck/releases/latest)에서 [burndeck.exe](https://github.com/ryouiki/burndeck/releases/latest/download/burndeck.exe)를 다운로드하세요. 별도 설치가 필요 없습니다. GitHub CLI를 사용할 때는 다음 명령으로 받습니다.

```powershell
gh release download --repo ryouiki/burndeck --pattern burndeck.exe
```

v0.2.3부터 릴리스에 `burndeck.exe.sha256`도 첨부합니다. 아래 명령으로 확인한 SHA-256 값이 릴리스의 값과 일치하는지 비교하세요. 해시는 파일의 일치 여부를 확인하는 용도입니다. 현재 실행 파일에는 공인 코드 서명이 없습니다. 보안 제품이 위협을 탐지하면 실행을 중단하고 버전과 탐지 이름을 확인하세요.

```powershell
Get-FileHash -Algorithm SHA256 .\burndeck.exe
```

소스 빌드에는 Git, GitHub CLI와 rustup이 필요합니다. 자체 포함 GNU 툴체인과 `windows` 0.58을 사용하므로 별도 C 컴파일러가 필요 없습니다.

```powershell
gh repo clone ryouiki/burndeck
Set-Location .\burndeck
rustup toolchain install stable-x86_64-pc-windows-gnu
$env:RUSTUP_TOOLCHAIN = "stable-x86_64-pc-windows-gnu"
$env:CARGO_TARGET_DIR = "target-app"
cargo build --locked --release -p burndeck
Set-Location .\target-app\release
```

`burndeck.exe`를 계속 사용할 폴더에 두고 그곳에서 PowerShell을 여세요. **첫 실행 전에 로그인과 수집 방식을 먼저 준비하세요.**

## 2. 이 PC에서 쓸 계정에 로그인

**가장 간단한 방법**: `burndeck.exe`를 먼저 실행한 뒤 트레이 또는 패널 하단의 **설정** → **계정 관리**에서 **`+ 추가`** 후 **`브라우저로 로그인`**을 누르세요. 공식 CLI(`claude auth login --claudeai`, `codex login`, `agy login`, `grok login --oauth`)를 프로필 폴더별로 격리 실행해 웹브라우저에서 바로 로그인할 수 있으며, Claude 계정은 같은 화면에서 **`상태줄 연결`**까지 적용할 수 있습니다. 이미 로그인된 계정이 있다면 **`로그인 스캔`**으로 한 번에 불러옵니다.

터미널에서 미리 로그인해 두려면 아래 절차를 사용하세요. Codex, Grok, Gemini(Antigravity)는 사용할 CLI에서 미리 로그인하세요. Claude를 한 계정만 쓴다면 아래 A만 준비하면 됩니다. 이미 로그인한 계정은 로그인 명령을 생략하고 상태를 확인하세요.

**A · 기본 폴더**에서 환경 변수를 지웁니다. `.claude`를 명시적으로 지정하면 CLI가 다른 상태 파일을 읽습니다.

```powershell
Remove-Item Env:\CLAUDE_CONFIG_DIR -ErrorAction SilentlyContinue
claude auth login
claude auth status --text
```

**B와 C · 별도 폴더**에서는 브라우저에서 선택한 계정과 터미널의 로그인 상태를 각각 대조하세요. 아래 함수는 실행이 끝나면 이전 폴더 설정을 복원합니다. 새 PowerShell 창에서는 함수도 다시 정의하세요.

```powershell
function Invoke-ClaudeProfile {
    param([string]$Folder, [string[]]$Arguments)
    $saved = $env:CLAUDE_CONFIG_DIR
    try {
        $env:CLAUDE_CONFIG_DIR = Join-Path $env:USERPROFILE $Folder
        New-Item -ItemType Directory -Force $env:CLAUDE_CONFIG_DIR | Out-Null
        claude @Arguments
    } finally {
        $env:CLAUDE_CONFIG_DIR = $saved
    }
}
Invoke-ClaudeProfile .claude-b @("auth", "login")
Invoke-ClaudeProfile .claude-b @("auth", "status", "--text")
Invoke-ClaudeProfile .claude-c @("auth", "login")
Invoke-ClaudeProfile .claude-c @("auth", "status", "--text")
```

## 3. 첫 실행 전에 수집 방식 선택

**Claude는 `active_refresh = true`가 기본값입니다.** 최신 상태줄 스냅샷이 없으면 첫 실행부터 `claude -p "/usage"`를 실행할 수 있습니다. 이때 Claude CLI가 자체 로그인을 갱신할 수 있습니다. 이 방식에서는 상태줄 설치가 선택 사항입니다. 다른 공급자의 `active_refresh` 기본값은 `false`입니다. burndeck이 직접 토큰을 갱신하지는 않습니다.

**자동 구성**을 원하면 설정 파일을 만들지 않고 4단계로 진행하세요. **Claude 스냅샷만 읽으려면** 레일이나 `fetch`를 처음 실행하기 전에 설정 파일을 만들고 아래 예시처럼 모든 Claude 항목에 `active_refresh = false`와 `source = "official"`을 지정하세요. 이 경우 사용량을 받으려면 5단계의 상태줄이 필요합니다.

```powershell
$folder = Join-Path $env:APPDATA "burndeck"
New-Item -ItemType Directory -Force $folder | Out-Null
notepad.exe (Join-Path $folder "config.toml")
```

`config.toml`을 UTF-8로 저장하세요. 기존 파일이 있다면 필요한 항목만 수정합니다. 아래는 기본 A와 별도 B, C를 스냅샷으로만 읽는 예시입니다.

```toml
[[accounts]]
id = "claude"
provider = "claude"
label = "Claude A"
initial = "A"
source = "official"
active_refresh = false

[[accounts]]
id = "claude-b"
provider = "claude"
label = "Claude B"
initial = "B"
config_dir = "~/.claude-b"
source = "official"
active_refresh = false

[[accounts]]
id = "claude-c"
provider = "claude"
label = "Claude C"
initial = "C"
config_dir = "~/.claude-c"
source = "official"
active_refresh = false
```

## 4. 레일 실행과 계정 추가

```powershell
.\burndeck.exe
```

레일과 `fetch`는 **설정 파일이 없을 때만** 로그인 흔적을 감지해 주석이 달린 `config.toml`을 만듭니다. 생성되는 Claude ID는 폴더 이름을 따릅니다. `.claude`는 `claude`, `.claude-b`는 `claude-b`, `.claude-work`는 `claude-work`입니다.

이후 로그인한 계정은 설정 창 **계정 관리**의 **`로그인 스캔`** 또는 **`+ 추가`**로 바로 추가할 수 있습니다. `config.toml`을 직접 편집한다면 **설정 파일 열기**에서 빈 목록인 `accounts = []` 줄이 있으면 지우고 계정별로 `[[accounts]]`를 추가하세요. 직접 설정 파일을 만든 경우에는 다른 공급자도 같은 방법으로 추가합니다. 예를 들어 다음 블록을 파일 끝에 붙여 넣을 수 있습니다.

```toml
[[accounts]]
id = "codex"
provider = "codex"
label = "Codex"
initial = "Cx"
```

기존 설치의 ID는 자동 변경되지 않습니다. `claude-a` 같은 기존 별칭을 유지해도 됩니다. **각 ID와 실제 로그인 폴더를 대조**하고, 아래 명령에도 파일에 적힌 ID를 쓰세요. 같은 별칭에 다른 공급자나 폴더, 실행 파일을 연결하면 이전 값과 이력을 버립니다. 이전 버전에서 온 식별 정보 없는 데이터도 다시 수집합니다.

변경은 다음 분에 반영됩니다. 실행 중 설정 오류가 생기면 직전 설정을 유지합니다. 재시작하면 읽을 수 있는 항목을 복구하고 잘못된 계정을 건너뜁니다. TOML 문법 오류나 파일 읽기 실패로 전체를 읽지 못하면 빈 레일로 시작합니다. `.\burndeck.exe doctor`에서 표시한 항목 번호(1부터 시작)와 설정 문법을 확인하고 파일을 고쳐 저장하세요.

## 5. Claude 상태줄 연결과 확인

자동 조회를 켠 계정은 이 단계를 건너뛰어도 됩니다. 실행 파일을 설치한 폴더에서 각 설정을 미리 보세요.

```powershell
.\burndeck.exe claude-setup --config-dir "~/.claude"   --account claude
.\burndeck.exe claude-setup --config-dir "~/.claude-b" --account claude-b
.\burndeck.exe claude-setup --config-dir "~/.claude-c" --account claude-c
```

확인 후 각 명령 끝에 `--apply`를 붙여 다시 실행하세요. 폴더와 설정이 다르면 변경을 중단합니다. 기존 `settings.json`은 같은 폴더에 `settings.json.bak` 또는 번호가 붙은 파일로 백업합니다. 실행 파일을 옮기거나 계정 매핑을 바꾸면 다시 설치하세요.

기존 상태줄 명령은 공백과 파이프를 포함한 원문을 `--chain-hex`로 인코딩해 보존합니다. 암호화되지 않으므로 설정과 백업은 비공개로 관리하세요. Git Bash가 설치되어 있으면 Git Bash에서, 없으면 Windows PowerShell에서 같은 입력으로 실행합니다. 입력은 최대 300ms 동안 기다립니다. 입력과 캡처를 포함해 **1.5초** 안에 기존 명령이 끝나지 않거나 오류 또는 빈 출력이 나오면 기본 상태줄을 표시합니다.

신뢰하는 작업 폴더에서 아래 순서로 **대화형 Claude Code**를 여세요. 계정마다 상태를 확인하고 응답을 한 번 받은 뒤 종료하고 다음 계정으로 넘어가세요. 폴더 신뢰 확인은 내용을 아는 폴더에서만 진행하세요.

```powershell
Remove-Item Env:\CLAUDE_CONFIG_DIR -ErrorAction SilentlyContinue
claude auth status --text
claude
Invoke-ClaudeProfile .claude-b @("auth", "status", "--text")
Invoke-ClaudeProfile .claude-b
Invoke-ClaudeProfile .claude-c @("auth", "status", "--text")
Invoke-ClaudeProfile .claude-c
.\burndeck.exe doctor
```

세 계정 모두 **설정 폴더 일치**와 **사용량 확인**이 표시되면 연결된 것입니다. `없음`이면 설치 위치와 ID, 대화형 세션을 확인하세요. `사용량 정보 없음`은 상태줄에 한도 수치가 없다는 뜻입니다. `오래된 값`이면 해당 계정에서 새 응답을 받아 보세요. `doctor`는 로그인 흔적과 로컬 파일만 확인합니다.

## 수집 경로와 간격

계정마다 `source = "official"`이 기본입니다. `"unofficial"`은 비공식 경로만 쓰고, `"official-then-unofficial"`은 공식 조회가 실패하거나 수치가 없을 때 비공식 경로를 시도합니다.

| 공급자 | 공식 | 비공식 |
|---|---|---|
| Claude | 상태줄 스냅샷, 필요 시 `claude -p "/usage"` | OAuth 사용량 GET 후 CLI 캐시 |
| Codex | `codex app-server` 후 실패 시 이 PC의 세션 기록 | WHAM 사용량 GET 후 rollout 로그 |
| Gemini (Antigravity) | `agy usage --json` | 미지원 |
| Grok | `grok usage --json` 후 에이전트 과금 조회 | 과금 GET 후 CLI 로그 |

`agy usage --json`이 `no quota summary is available for this account`를 반환하면 레일에는 **공유**, 상세 카드와 패널에는 **Enterprise 공유 한도 · 개인 사용량을 조회할 수 없습니다.**가 표시됩니다. 이전 개인 계정의 수치는 추천에서 제외됩니다. 조직의 공유 한도는 권한이 있는 관리자가 [Google Cloud의 Gemini Enterprise 사용량 화면](https://console.cloud.google.com/gemini-enterprise/usage-and-spending)에서 확인할 수 있습니다.

기본 조회 간격은 10분, Gemini는 30분입니다. 계정별로 `poll_minutes`를 바꾸거나 `manual = true`로 조회를 끕니다. `config_dir`는 Claude, Codex, Grok에서 지원합니다. 수치가 있는 묶음 중 `primary_scope`로 지정한 묶음, 전체 묶음, 사용률이 가장 높은 묶음 순으로 표시합니다.

레일과 `fetch`는 비공식 조회 간격을 공유합니다. 조회 제한이 걸리면 수동 새로고침도 기다립니다. 진단 시 `fetch --force`로 대기 시간을 건너뛸 수 있습니다. `[rail]`의 `autostart` 값을 바꾸면 Windows 시작 시 실행 설정을 적용합니다. 메뉴에서 바꾼 선택은 다음에 설정 값을 바꿀 때까지 유지됩니다.

### Codex 조회와 로컬 기록

기본 설정으로 [공식 App Server](https://learn.chatgpt.com/docs/app-server)의 `account/rateLimits/read`를 조회합니다. 설정에 지정한 실행 파일, PATH, 일반 설치 경로 순으로 확인한 뒤 Codex 데스크톱 앱의 `%LOCALAPPDATA%\OpenAI\Codex\bin\<버전별 폴더>\codex.exe`도 찾습니다. 데스크톱 앱 폴더에서는 Windows가 신뢰하는 OpenAI 서명을 검사합니다. 경로를 직접 지정했는데 그 파일을 사용할 수 없다면 **설정 → 계정 관리 → Codex → CLI 경로**를 비워 자동 탐색으로 돌아가세요.

- 마지막 갱신일이 오래됐다는 이유만으로 조회를 중단하지 않습니다. 토큰 만료, 만료까지 5분 미만, 만료 시각 확인 불가를 구분합니다. 이 세 경우에도 공식 CLI가 로그인을 갱신하도록 허용하려면 **CLI 인증 갱신 허용**(`active_refresh = true`)을 켜세요. Burndeck이 직접 토큰을 갱신하지는 않습니다.
- 기본 수집 경로(`source = "official"`)에서 수치를 얻지 못하면 같은 Codex 프로필의 세션 기록에서 마지막 한도와 측정 시각을 읽습니다. 추가 네트워크 요청은 없습니다. 상세 카드에 **로컬 기록**과 측정 시각이 표시됩니다. 다른 기기에서 쓴 양은 뒤늦게 반영될 수 있습니다. 한 프로필을 여러 계정이 번갈아 쓰면 이전 계정 기록이 남을 수 있으므로 계정별로 `config_dir`을 분리하세요.
- **실패 시 로컬 기록 사용**(`local_fallback = false`로 끄기)은 기본 경로에만 적용됩니다. 공식 조회만 점검하려면 `.\burndeck.exe fetch --account codex --source official --json`을 사용하세요. `--source`를 생략하면 계정 설정의 대체 조회도 적용됩니다.

## 명령

```text
.\burndeck.exe doctor
.\burndeck.exe fetch [--account <id>] [--source official|unofficial] [--json] [--force]
.\burndeck.exe statusline --account <id> [--chain "<명령>"]
.\burndeck.exe claude-setup --config-dir <폴더> --account <id> [--apply]
.\burndeck.exe --demo
.\burndeck.exe --self-test <폴더>
.\burndeck.exe --render-png <파일> --view rail|hover|panel|settings|settings-display|rail-slim
.\burndeck.exe --help
.\burndeck.exe --version
```

## 파일과 제거

- 설정은 `%APPDATA%\burndeck\config.toml`에 있습니다.
- `%LOCALAPPDATA%\burndeck\`에 계정 상태(`states\`), 조회 간격(`attempts\`), 8일 이력(`history.jsonl`), Claude 스냅샷(`claude\`), 창과 시작 설정(`ui.json`, `autostart.json`), 순환 로그(`burndeck.log`, `burndeck.log.1`)를 둡니다.
- `BURNDECK_HOME`을 지정하면 그 아래 `config\config.toml`과 `data\`를 씁니다. 저장소 안에서는 Git이 무시하는 `.burndeck-home\`을 사용할 수 있습니다. 이 변수는 공급자 로그인 폴더를 바꾸지 않습니다. 레일과 상태줄을 같은 환경에서 실행하세요.

제거할 때는 시작 시 실행을 끄고 레일을 종료합니다. 상태줄을 등록했다면 백업을 참고해 각 `settings.json`의 `statusLine`을 복원하세요. 실행 파일과 위 두 폴더를 지우고 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`에 `burndeck` 값이 남아 있으면 그 값만 삭제합니다.
