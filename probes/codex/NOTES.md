# Codex

`probe.mjs`는 `codex app-server`를 실행합니다. 표준 입출력으로 초기화 후 `account/rateLimits/read`를 요청합니다. 알림과 서버 요청이 섞일 수 있어 요청 ID로 응답을 구분합니다. CLI 자체가 시작하면서 로컬 상태를 변경할 수 있습니다.

- `primary`와 `secondary`의 순서 대신 창 길이로 한도를 분류합니다. 주간 창 하나만 있는 응답도 처리합니다.
- `probe-rollout.mjs`는 선택한 프로필의 세션 로그에서 최근 한도 이벤트를 찾습니다. 다른 기기의 사용 내역은 지연될 수 있습니다.
- `probe-wham.mjs`는 인증 정보를 사용해 비공식 HTTP 요청을 보냅니다. 공식 조회 및 로컬 기록 조회와 별도로 동작합니다.
- `sample.normalised.json`에 합성 출력 예시가 있습니다. `schema-0.177.3`은 해당 CLI 버전의 참조 스키마입니다.

`auth-meta.mjs`의 인증 메타데이터와 진단 출력은 로컬에서만 확인하세요.
