# Claude 공식 경로

- `auth-status.mjs`는 CLI의 로그인 상태와 플랜을 점검합니다. 로그인 표시만으로 액세스 토큰의 유효성을 확인할 수 없습니다.
- `statusline-capture.mjs`는 표준 입력의 `rate_limits`를 읽어 스냅샷을 갱신합니다. `statusline-snapshot.mjs`는 마지막 관측 시각을 보존합니다.
- `usage-headless.mjs`는 CLI의 사용량 보고서를 읽습니다. 로그인하지 않은 환경에서는 정상 종료라도 사용량이 없을 수 있습니다.
- `headless-ping.mjs`는 실제 모델 호출이 발생할 수 있어 계정의 사용량을 소모할 수 있습니다.

프로필은 `CLAUDE_CONFIG_DIR`로 나눕니다. 계정 간 캐시가 섞이지 않도록 프로필별로 별도 설정과 스냅샷 경로를 사용하세요. 오프라인 검사는 `node probes/claude-official/test-statusline.mjs`로 실행합니다.
