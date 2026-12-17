# 공급자별 사용량 프로브

각 공급자의 응답 형식과 수집기를 독립적으로 점검하기 위한 개발 도구입니다. 앱 빌드에는 Node.js가 필요하지 않습니다.

| 공급자 | 기본 경로 | 추가 경로 |
| --- | --- | --- |
| [Claude](claude-official/NOTES.md) | 상태줄, 사용량 보고서 | [로컬 캐시 및 OAuth](claude-unofficial/NOTES.md) |
| [Codex](codex/NOTES.md) | app-server | 세션 로그, WHAM |
| [Grok](grok/NOTES.md) | CLI, ACP | 로그, HTTP |
| [Antigravity](antigravity/NOTES.md) | agy usage | 상태줄 |

## 샘플과 테스트

저장소의 샘플은 문서에 나온 예시와 합성 데이터입니다. 파일 이름의 `redacted`는 이전 참조와의 호환을 위해 유지합니다. 실제 계정 응답으로 덮어쓰지 마세요. 동일한 입력을 사용하는 Rust 테스트 데이터는 `crates/collect/tests/fixtures`에 있습니다.

다음 검사는 실제 계정 없이 실행할 수 있습니다.

```powershell
node probes/grok/selftest.mjs
node probes/claude-official/test-statusline.mjs
```

실제 프로브는 로그인한 CLI나 계정 파일을 읽고 네트워크 요청을 보낼 수 있습니다. 공급자에 따라 CLI가 자체적으로 계정 상태, 로그, 캐시를 변경합니다. 자세한 진단 출력은 로컬에서만 확인하고 인증 정보, 경로, 계정 식별자, 사용량과 결제 내용을 외부에 공유하지 마세요.
