# 아키텍처

대상은 Windows 10/11 전용, 목표는 상주 메모리 10~20MB와 대기 중 CPU 0%입니다. 실행 파일 하나로 배포합니다.

## 스택

- **언어**: Rust (stable, `x86_64-pc-windows-gnu` 툴체인. C++ 빌드 도구 없이 빌드됨)
- **UI**: Win32 창 + Direct2D/DirectWrite 직접 렌더링. UI 프레임워크, 웹뷰, 비동기 런타임을 쓰지 않음
- **의존성**: `windows`(Win32 바인딩), `serde`/`serde_json`, `toml`. C 컴파일러가 필요한 크레이트(`ring`, `openssl` 등)는 금지
- **HTTP**: 비공식 경로에서만 필요하며 OS 내장 WinHTTP를 사용
- **동시성**: UI 스레드 하나 + 수집 워커 스레드 하나. 워커가 결과를 공유 상태에 쓰고 `PostMessage`로 UI를 깨움

## 워크스페이스

```
Cargo.toml                 워크스페이스
crates/
  core/      burndeck-core     순수 로직. Win32 의존 없음, 단위 테스트 대상
  collect/   burndeck-collect  공급자별 수집기, 프로세스 실행, WinHTTP
  app/       burndeck          실행 파일. 레일 UI, 트레이, CLI 하위 명령
```

### burndeck-core

- **모델**: `Reading`(수집 1회 결과), `UsageWindow`(창 하나: 종류, 길이, 사용률 0..1, 리셋 시각), `FetchError`(분류: signin / expired / ratelimited / unsupported / network / parse / unknown), `Trust`(live / stale / ratelimited / signin / unknown / manual)
- **정규화**: 창은 위치가 아니라 길이로 분류한다. 300분 안팎은 short(5시간), 10080분 또는 43200분은 long(주간/월간). 리셋 시각이 지난 창은 0%로 보고 "추정"으로 표시
- **페이스 계산**: `docs/design/spec-b-edge-rail.md`의 BURN 절을 그대로 구현
  - 경과 비율 `e = 1 - h/T`, 페이스 차 `d = u - e`
  - 소진 속도 `b = 0.5·(u/경과시간) + 0.5·(최근 24시간 변화/24)`, 이력이 없으면 앞 항만
  - 리셋 시 예상 사용 `P = min(1, u + b·h)`, 예상 낭비 `W = 1 - P`
  - 상태 밴드: `d < -5%p` 남는 중, `-5..+10%p` 페이스 맞음, `> +10%p` 과속, `u ≥ 100%` 완소
- **순위**: `S = W(%p) / max(h, 6) × avail × conf`. short 창이 95% 이상이면 `avail = 0`, `conf`는 live 1.0 / stale 0.6 / 그 외 0. 장기 한도의 리셋 시각을 아는 양수 후보를 먼저 추천한다. 장기 한도를 소진하면 단기 잠금 해제 대신 완소로 표시한다. 상위 3개에 1·2·3 배지, 1위가 "지금" 캡슐
- **설정**: 기기별 `%APPDATA%\burndeck\config.toml`. 계정 목록, 계정별 `source`(`official` 기본 / `unofficial` / `official-then-unofficial`), 폴링 간격, 도킹 위치 및 표시 옵션(`density`, `caption`, `metric`, `theme`, `idle_opacity`, `show_capsule`, `show_rank_badges`, `hide_in_fullscreen`, `vertical_on_side`). 설정 창에서 저장할 때는 주석과 미지 키·계정별 확장 필드를 보존하며 최초 수정 전 `config.toml.bak`을 남긴다
- **저장**: `%LOCALAPPDATA%\burndeck\` 아래 계정별 최신 상태와 8일 이력(JSONL). 이력에는 로컬 별칭과 공급자·폴더·실행 경로의 해시, 시각, 사용률, 리셋 시각만 저장
- **문구**: 한국어 표시 문자열 생성(남은 시간, 캡션, 예측 문장)

### burndeck-collect

레일과 `fetch` 명령은 `burndeck_collect::fetch_report`로 조회 결과와 경로별 조회 제한 발생 여부를 받습니다. 계정의 `source` 설정에 따라 다음 경로를 선택합니다.

| 공급자 | official | unofficial |
|---|---|---|
| Claude | 상태줄 스냅샷, 필요 시 `claude -p "/usage"` | `api/oauth/usage` GET → CLI 캐시 |
| Codex | `codex app-server` JSON-RPC → 수치가 없으면 로컬 세션 기록(`local_fallback` 기본 켜짐) | `wham/usage` GET → rollout 로그 |
| Gemini (Antigravity) | `agy --log-file NUL usage --json` | 미지원 |
| Grok | `grok usage --json` → `grok agent stdio`의 `_x.ai/billing` | 과금 GET → CLI 로그 |

- 기본값은 공식 경로다. `official-then-unofficial`은 공식 조회가 실패하거나 숫자가 없을 때만 비공식 경로를 시도한다.
- `active_refresh`의 기본값은 Claude가 `true`, 나머지는 `false`다. Claude는 스냅샷이 없거나 오래됐을 때 CLI로 최신 값을 조회할 수 있다. 이때 CLI가 자기 로그인을 갱신할 수 있다. Claude에서 이 옵션을 끄면 공식 경로는 스냅샷만 읽는다.
- burndeck은 토큰을 직접 갱신하거나 CLI 자격 증명에 쓰지 않는다. 비공식 HTTP는 만료되지 않은 토큰을 메모리에서만 사용하고 발급사의 고정 HTTPS 호스트에 한 번만 전송한다. 리다이렉트와 재시도는 허용하지 않는다.
- 수집기 자식 프로세스는 일시 중단 상태로 만들어 Windows 작업 개체에 넣은 뒤 실행한다. 제한 시간 초과와 종료 시 해당 프로세스 트리만 종료한다.

### burndeck (app)

| 명령 | 동작 |
|---|---|
| `burndeck` | 세션당 한 번 레일 UI 실행 |
| `statusline --account <id> [--chain "<명령>"]` | stdin JSON 캡처. 기존 명령이 있으면 같은 바이트를 보내고 그 출력을 전달. 실패 시에도 기본 문구와 종료 코드 0 반환 |
| `fetch [--account <id>] [--source official\|unofficial] [--json] [--force]` | 일회성 진단. 정규화한 수치 또는 오류 분류 출력. 레일 상태와 이력은 변경하지 않음 |
| `doctor` | CLI 설치와 로그인 흔적, 설정, Claude 연결과 사용 가능한 스냅샷 점검. CLI나 네트워크 호출 없음 |
| `claude-setup --config-dir <폴더> --account <id> [--apply]` | 상태줄 설정과 로그인 안내 표시. 명시적으로 적용할 때만 기존 파일을 백업한 후 `settings.json`에 반영 |
| `--demo`, `--render-png`, `--self-test` | 가상 데이터로 레일 실행, 오프스크린 렌더링, 실제 창의 상호작용과 PNG 검증 |

#### 시작과 갱신

1. 설정이 없으면 `detect::detect` → `Config::default_for_detected` → `to_toml_with_help` 순으로 초기 파일을 만든다. 기존 설정 파일은 덮어쓰지 않는다. 시작 시에는 복구할 수 있는 항목을 살리고, 실행 중 다시 읽을 때는 전체 설정을 검증한다. 설정 오류는 내용을 인용하지 않고 트레이 설명과 로그에 종류만 표시한다.
2. `states/<id>.json`과 `history.jsonl`을 읽어 공유 모델을 만든다. 공급자와 실제 설정·실행 경로의 해시가 없거나 다르면 해당 별칭의 상태와 이력을 초기화한다. 창이 첫 보드를 그려 마지막 값을 보여 주고 `WM_MODEL`을 보내는 함수를 등록한 뒤 워커가 시작된다.
3. 워커는 `Shared::wait`의 조건 변수에서 다음 조회 시각, 수동 요청, 설정 즉시 리로드(`Wake::Reload`), 분 단위 틱 또는 종료 신호를 기다린다. UI의 분 단위 타이머는 외부 편집을 감지하고, 옵션 창 저장 시에는 즉시 리로드를 요청한다. 폴링 라운드 도중에도 계정 사이에서 보류 중인 리로드를 확인해 비활성화·삭제된 계정의 추가 조회를 즉시 중단한다. 변경된 설정이 검증에 실패하면 직전 설정과 스케줄을 유지한다. `rail.autostart` 값이 바뀌면 워커가 시작 프로그램을 변경하고 적용한 값을 `autostart.json`에 기록한다. 이후 메뉴 선택은 다음 설정 변경까지 유지한다.
4. 계정별 `poll_minutes_for`에 ±20% 지터를 적용한다. 기본 10분, Gemini는 기본 30분이다. 수동 새로고침도 직전 시도 후 60초(Gemini는 300초)를 기다려야 한다. 비공식 경로는 지정한 간격보다 자주 호출하지 않는다. 그 사이에는 혼합 경로에서도 공식 조회만 허용한다. 조회 전에 `attempts/`에 시도를 기록한다. 진단 명령도 비공식 조회 간격을 지킨다. 조회 제한이 이어지면 대기 시간을 두 배씩 늘리되 2시간과 설정 간격 중 큰 값을 상한으로 둔다. 조회 제한 중에는 수동 새로고침도 대기한다.
5. 워커는 모델 잠금을 풀고 한 번에 한 계정만 조회한다. `AccountState::apply` 후 값이 바뀌면 `History::record_recent`이 채택한 표본만 추가한다. 상태 저장 후 `Shared::update`로 UI를 깨운다. UI는 `Shared::snapshot`에서 `build_board`를 호출하고 표시가 달라질 때 그린다.
6. 종료 메뉴와 `WM_ENDSESSION`에서 워커의 자식 작업을 취소하고 대기를 깨운다. HTTP는 전체 15초 제한과 종료 신호를 함께 확인한다. 메시지 루프를 빠져나와 워커가 끝날 때까지 기다린다.

`BURNDECK_HOME`이 있으면 설정은 그 아래 `config/config.toml`, 데이터는 `data/`로 옮긴다. 공급자 홈은 바뀌지 않는다. 데이터 폴더에 계정 상태와 이력 외에 `claude/<id>.json`과 캡처 보조 파일, `ui.json`, `burndeck.log`를 둔다. 로그는 고정 이벤트와 UTC 시각만 담고 256 KiB에서 이전 파일 하나를 `burndeck.log.1`로 남긴다.

#### 창과 렌더링

- 레일은 `WS_POPUP` + `WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` 창. 작업 표시줄 단추가 없고 포커스를 빼앗지 않는다
- 옵션 창은 필요할 때만 생성하고 닫을 때 완전히 파괴하는 표준 Win32 창(DWM 다크/라이트 타이틀바, Direct2D 커스텀 UI + 네이티브 `EDIT` 한글 IME 입력 + `IFileOpenDialog` 폴더 선택)으로 구현해 대기 중 상주 메모리에 영향을 주지 않는다
- 공급자 아이콘은 Claude·OpenAI(Codex)·Google Antigravity(Gemini)·Grok 공식 24×24 벡터 로고를 Direct2D 경로로 직접 그리며, 동일 공급자 계정이 둘 이상일 때만 우하단 소형 구분 배지를 덧붙인다
- 32비트 DIB에 Direct2D DC 렌더 타깃(프리멀티플라이드 알파)으로 그린 뒤 `UpdateLayeredWindow`로 올린다. GPU 스왑체인을 만들지 않아 메모리가 가장 적다
- 다시 그리는 시점은 데이터 변경, 분 단위 틱(캡션의 남은 시간), 마우스 진입/이탈, 테마·DPI 변경뿐. 대기 중에는 타이머 하나만 돈다
- 표면은 반투명 단색(대기 투명도 기본 88%·60~100% 설정 가능, 호버·확장 97%). 배경 블러는 제외
- 둥근 모서리와 그림자는 비트맵 안에 직접 그린다
- Per-Monitor v2 DPI 인식. 텍스트는 DirectWrite 그레이스케일 안티에일리어싱

#### 상태와 상호작용

| 상태 | 크기(100% 배율) | 진입 |
|---|---|---|
| 접힘(표준 / 슬림 / 캡슐만) | 528×56 / 슬림 40px / 캡슐만 | 기본(좌·우 도킹 시 세로 레일 자동 전환) |
| 호버 카드 | +362×172 별도 팝업 (우상단 새로고침/설정 아이콘) | 링 위에 마우스 |
| 확장 | 608×488+ | 레일 클릭 |
| 옵션 창 | 800×600 독립 창 (닫으면 해제) | `설정...` 메뉴 · 패널 `설정` 버튼 |

- 드래그로 이동, 화면 가장자리 12px 안에서 스냅. 위치는 `ui.json`에 저장
- 우클릭과 트레이 아이콘에서 같은 메뉴: 지금 새로고침, 설정..., 표시 형태 전환(표준/슬림/캡슐만), 설정 파일 열기, 유령 모드, 시작 시 실행, 종료
- 옵션 창의 **계정 관리**에서 공급자 공식 CLI(`claude auth login --claudeai`, `codex login`, `agy login`, `grok login --oauth`)를 Windows 작업 개체 안에서 실행해 웹브라우저 OAuth 로그인과 Claude 상태줄 연결까지 에디터·터미널 없이 처리한다 (토큰은 직접 읽거나 쓰지 않음)
- 전체 화면 앱이 앞에 있으면 숨김 (AppBar 알림 사용, 폴링 없음, 옵션에서 끄기 가능)
- Windows 라이트/다크 테마를 따르거나 옵션에서 고정 가능

#### 아직 미루는 것

토스트 알림, 배경 블러, 요금 가중치.

## 여러 PC

- 설정과 상태는 기기마다 따로 둔다. 그 PC에서 발견된 로그인만 타일이 된다
- 배포는 GitHub Actions가 태그마다 `burndeck.exe`를 릴리스에 올리고, 각 PC에서 `gh release download`로 받는다
- 사용량 자체는 계정 단위로 서버에 있으므로 PC 간 동기화 없이도 값이 맞는다. Claude 상태줄 캡처는 해당 PC에서 대화할 때 갱신되고, 기본 설정에서는 쉬는 계정도 CLI가 조회한다

## 빌드 환경

- `rustup`의 `stable-x86_64-pc-windows-gnu` 툴체인만 있으면 빌드된다. Visual Studio C++ 빌드 도구가 필요 없다
- `windows` 크레이트는 **0.58로 고정**한다. 이후 버전은 raw-dylib 링크를 써서 GNU 툴체인에서 `dlltool`과 어셈블러를 요구하는데, rustup이 주는 자체 포함 MinGW에는 어셈블러가 없어 빌드가 실패한다. 0.58은 미리 만들어진 임포트 라이브러리를 써서 그대로 빌드된다.
- 같은 이유로 `windows-link`나 raw-dylib에 의존하는 크레이트를 추가하지 않는다. 의존성을 추가할 때 `cargo tree`로 확인한다
