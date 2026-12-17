# 시안 B 상세 사양: Burn Rail

> 설계 단계에서 만든 원문 사양(영문)입니다. 수치와 예시는 가상의 값이고, 구현 범위와 우선순위는 [../architecture.md](../architecture.md)가 정합니다.

```text
A 56px translucent always-on-top rail of seven "pace rings": each ring shows how much of the account is used versus how much of the window has elapsed, and colour appears only when there is something to do. / 색이 보이면 할 일이 있다 — 앰버는 "지금 태워라", 바이올렛은 "잠김/과속", 무색은 "그대로 두면 됨".

FORM: Borderless, always-on-top, translucent (acrylic) window, no taskbar button. Default dock: top-centre of the primary monitor, 8px below the screen edge (it does not fight the taskbar z-order). It can be dragged to any edge and snaps within 12px; on the left/right edge it rotates to a vertical rail.

Sizes per state:
- SLIM (optional idle mode): 304 x 40 px. Rings 26px, no captions, NEXT shown as one 26px chip.
- COLLAPSED (default, all-day state): 528 x 56 px horizontal, or 56 x 468 px vertical. Corner radius 16px.
- HOVER PEEK: collapsed rail plus a 300 x 172 px card, anchored under the hovered ring with a 6px gap (flips above when docked at the bottom).
- EXPANDED (click): 528 x 488 px in total. The rail stays as a 56px header and a 432px panel grows from it, away from the docked edge. Corner radius 16px.
- Toast: standard Windows notification, plus a 2-cycle halo pulse on the ring.

Opacity: 72% surface alpha when idle, 96% on hover or when expanded. Auto-hides when a fullscreen exclusive app is in the foreground. Optional click-through "유령 모드" (the rail ignores the mouse until the Ctrl+Alt+B hotkey).

HIERARCHY: 1. NEXT capsule (지금): the single account to use right now, with remaining % and time to its reset. It is the only text meant to be read at a glance. | 2. Amber on any ring: the hatched amber arc is quota that is behind the clock and will be wasted. More amber means more urgent. It is the only warm colour on the rail. | 3. Rank badges 1/2/3 on the top three rings: burn order, without re-sorting the fixed account positions. | 4. Outer ring arc against the time tick: long-window (weekly) percent used versus percent of the window elapsed. | 5. Violet or lock: the short window (5h) is exhausted or the account is over pace, so do not pick it now. The caption counts down to unlock. | 6. Data-trust texture: solid is live, dashed with a clock badge is stale, dotted with ? is unknown or manual, a red dot is sign-in needed. | 7. Caption under each ring (10px): time to the long-window reset, or data age, unlock countdown or '수동' when that matters more. | 8. Inner ring: 5-hour session usage and its own time tick. | 9. Satellite dot: an extra pool (per-model weekly, Antigravity, credits) that needs attention. | 10. Expanded panel only: exact percentages, absolute reset times, plan names, forecasts, data source and age, actions.

WIREFRAME:
COLLAPSED RAIL  528 x 56   (now = 목 14:20)
+------------------------------------------------------------------------------------------------+
| .지금-------------.  |   1                          L          2                   3          |
| | (B) > Claude B   | |  (A)   (B)   (C)c  |  (Cx)   |  (개)   (엔)?  |  (Gk)   :              |
| | 62% 남음 · 1일4h | |  2일6h 1일4h 5h전  |  42분   | 1일21h  수동   |  6일2h  :              |
| '-----------------'  |  ====Claude=====     =Codex=   ====Gemini===    =Grok=                 |
+------------------------------------------------------------------------------------------------+
   badges: 1/2/3 = burn order (B, 개, Gk)   c = clock (stale)   L = lock (5h 잠김)   ? = unknown/manual

ONE RING (34px), example Claude B: used 38%, elapsed 83%
              12시 = 창 시작/리셋
                  |
            . ####|#### .            # used arc (neutral)
          #'            '#           ~ surplus arc (amber, segmented) = behind the clock
         #    .-----.    #           . track
         ~    | (B) |    #           T time tick (elapsed 83%)
         ~    '-----'    #           inner ring = 5h window (here: empty solid track = real 0%)
          ~.            .#
            T ~~~~~~~~ '

TRUST TEXTURES
  (====)  solid arc + solid track        = live data
  (= = )  dashed arc + clock badge       = stale (last known), tick still live
  (....)  dotted track, no arc, "?"      = unknown / manual
  (    )  solid empty track + live tick  = real 0%
  (####)  full ring + check              = 완소 (goal reached)

HOVER PEEK  300 x 172 (under ring B)
+----------------------------------------------+
| (B) Claude B  [Max 5x]         4분 전 · OAuth |
| 주간  [######~~~~~~~~~~~~T....]  38%          |
|       금 18:20 리셋 (1일 4h)                  |
| 5시간 [.....................]   0% 미시작     |
| ! 이 속도면 리셋 때 54% 버려짐                |
|   5h 세션 5번 꽉 채워도 2% 남음 — 지금 시작   |
| [Claude B로 열기]  [새로고침]                 |
+----------------------------------------------+

EXPANDED  528 x 488 (rail + panel)
+------------------------------------------------------------------------------+
| [ rail as above, 56px ]                                                      |
+------------------------------------------------------------------------------+
| 지금 태울 순서                                                               |
| 1 (B)  Claude B     62% 남음 · 금 18:20 · 이 속도면 54% 버려짐       [열기]  |
| 2 (개) Gemini 개인  78% 남음 · 토 11:20 · 70% 버려짐 예상                    |
| 3 (Gk) Grok         94% 남음 · 수 16:20 · 54% 버려짐 예상 (급하지 않음)      |
| 제외: Codex 42분 뒤 풀림 · Claude A 페이스 맞음 · Claude C 5h 전 · 엔터 수동 |
|------------------------------------------------------------------------------|
|     계정            5시간        주간                리셋          상태      |
| (A) Claude A  20x   [###T.] 62%  [#######T...] 71%   토 20:20 2일6h 페이스맞음|
|       └ Fable 주간 44% · −24%p                                               |
| (B) Claude B  5x    [.....]  0%  [###~~~~~T..] 38%   금 18:20 1일4h 남는 중  |
| (C) Claude C  Pro   [- - -]  —   [= = =T.....] 55%   월 16:20 4일2h 5h8분 전 |
| (Cx) Codex    Plus  [####T]잠김  [#####VT....] 64%   일 23:20 3일9h 과속+12  |
| (개) Gemini 개인    [#.T..] 18%  [##~~~~~~T..] 22%   토 11:20 1일21h 남는 중 |
| (엔) Gemini 엔터    —            [...........] ?     —             수동 입력 |
| (Gk) Grok           창 없음      [#T.........]  6%   수 16:20 6일2h 여유     |
|------------------------------------------------------------------------------|
| 마지막 갱신 14:18 · 다음 14:26                  [새로고침] [핀] [유령] [설정]|
+------------------------------------------------------------------------------+

BURN: NORMALISATION. Every provider is reduced to the same record:
- `long` = { used u (0..1), resetAt, windowLength T }.
- optional `short` = the same fields for the 5h window.
- optional `extras[]` for named pools.
- `trust` = one of live, stale, ratelimited, signin, unknown, manual, plus an `asOf` timestamp.

Windows are classified by duration (300 min is short; 10080 or 43200 min is long), never by position. A remaining fraction becomes u = 1 - remaining. A rolling count becomes u = 1 - remaining/total, with resetAt = now + wait. A window whose resetAt has passed is shown as 0% and flagged "추정".

PER-ACCOUNT MATHS (long window):
- h = hours until resetAt.
- e = 1 - h/T (elapsed share of the window).
- pace gap d = u - e.
- burn rate b = 0.5 x (u / elapsed hours) + 0.5 x (change in u over the last 24h / 24), from the local poll history. The mockup uses u / elapsed hours.
- projected use at reset P = min(1, u + b x h).
- projected waste W = 1 - P.

Optional feasibility cap, once at least 3 full sessions have been observed: k = weekly %p consumed per full 5h session, sessions left = floor(h / 5), minimum unavoidable waste = max(0, 1 - u - k x sessions left).

STATUS BANDS:
- d < -5%p: "남는 중" (amber).
- -5%p to +10%p: "페이스 맞음" (no colour).
- d > +10%p: "과속" (violet), with exhaustion time = now + (1 - u) / b.
- u >= 100%: "완소" (green check). Hitting 100% before reset is the goal state here, so it is not an error.

NEXT-ACCOUNT SCORE: S = W(%p) / max(h, 6) x avail x conf.
- avail = 0 if the short window is at or above 95% used (locked), otherwise 1.
- conf = 1.0 live, 0.6 stale, 0 for unknown, manual or sign-in.

The highest S goes into the NEXT capsule, and the top three get badges 1/2/3. This is least-slack-first: the most waste per remaining hour wins. Optional setting: weight W by the plan's monthly price and show the waste in won.

WORKED EXAMPLE (now = 목 14:20):
- Claude B: u=38%, h=28, b=0.27%p/h, so P=45.6% and W=54.4%. S=1.94. Rank 1.
- Gemini 개인: u=22%, h=45, W=70%. S=1.56. Rank 2.
- Grok: u=6%, h=146, W=54%. S=0.37. Rank 3.
- Claude A: W=0, on pace.
- Codex: avail=0, locked for 42 minutes, and over pace.
- Claude C: W=0 on stale data.
- Gemini 엔터: excluded and listed as "수동".

VISUAL ENCODING:
1. Each outer ring is a clock of its own window. The neutral arc is usage, and the tick is "where usage should be by now". The gap between the arc end and the tick is drawn as a segmented amber arc. The length of the amber is the amount behind pace. A tick near 12 o'clock on the far side means the reset is close.
2. The NEXT capsule states it in words: "Claude B · 62% 남음 · 1일 4h".
3. Amber rank badges give the order without moving any account from its fixed position.
4. The hover and expanded views give the forecast sentence "이 속도면 리셋 때 54% 버려짐" and the catch-up sentence "남은 5h 세션 5번을 꽉 채워도 2% 남음".
5. The inner ring with a violet lock says "not now, back in 42분". Over-pace accounts show "토 15시쯤 소진" so the owner knows to shift load elsewhere.

Stale accounts keep a moving tick with a dashed arc and never enter rank 1 unless every live account has W = 0.

STYLE: PRINCIPLE: the rings are monochrome by default, and colour means action. Provider identity lives only in the centre initial and the group underline, so state colours and brand colours never compete.

SURFACE
- Dark: background rgba(28,28,30,0.72) with backdrop blur 24px and saturate 140%; border 1px rgba(255,255,255,0.08); shadow 0 8px 24px rgba(0,0,0,0.35); fg #F2F2F3; muted #9A9AA2; track rgba(255,255,255,0.14).
- Light: background rgba(250,250,251,0.80), same blur; border 1px rgba(0,0,0,0.08); shadow 0 8px 24px rgba(0,0,0,0.12); fg #1B1B1F; muted #6B6B76; track rgba(0,0,0,0.12).
- Follows the Windows app theme live. Every ring stroke has a 1px surface-colour halo so it survives busy wallpapers.

STATE COLOURS (dark / light)
- Burn / surplus amber: #FFB224 / #B86E00, always segmented, so it never relies on colour alone.
- Locked / over-pace violet: #B197FC / #6D4AE0, always solid.
- Done green (check badge only): #46D39A / #0E9F6E.
- Attention red (sign-in dot only): #FF5D5D / #D92D20.
- Stale and unknown use muted grey with dashed or dotted texture.
- Red is never used for high usage, because high usage is the goal.

PROVIDER CHIPS (initials, no logos; dark / light)
- Claude clay: #D98B66 / #B5623A — A, B, C.
- Codex teal: #4DB6AC / #0F8F78 — Cx.
- Gemini blue: #5AA9FF / #2F6FE4 — 개, 엔.
- Grok graphite: #C4C7CE / #4A4D55 — Gk.
- Chip background is the same colour at 22% alpha.

TYPOGRAPHY
- 'Segoe UI Variable Text', 'Pretendard', 'Malgun Gothic', sans-serif; font-variant-numeric: tabular-nums everywhere.
- Centre initial 10px/700 (9px for two characters). Caption 10px/600. NEXT title 13px/700, NEXT sub 10.5px/600. Panel body 12px/500. Section titles 11px/700 with 0.04em tracking. Pills 10.5px/600, 18px high, radius 9.

DENSITY AND MOTION
- Very dense on the rail (44px per account), comfortable in the panel (40px rows).
- Corner radius 16 (rail and panel), 12 (capsule and cards), 4 (bars).
- Arc changes ease over 400ms. Reset refill sweep 600ms. Amber halo pulse 1.2s x 2. Respects prefers-reduced-motion. No other idle animation.

PROS: Zero-click answer to the real question: the NEXT capsule and the amount of amber say which account to use right now, in peripheral vision. | One glyph carries both dimensions: the usage arc against the time tick makes 'behind the clock' a visible gap, not a number to compute. | Colour discipline: monochrome unless action is needed. Seven rings stay calm all day and a single amber arc stands out. | Semantics fit the goal: 100% used is a green success, unused quota is the warning. Ordinary usage monitors have this the other way round. | Honest data states: solid, dashed, dotted and real zero are told apart by texture, so they work for colour-blind users and in both themes. No value is invented. | Uniform across heterogeneous providers: weekly-only (Grok), 5h + weekly (Claude, Codex, Gemini app) and unknown (Gemini 엔터) all fit the same ring grammar. | Fixed positions with rank badges preserve muscle memory; nothing jumps around when the ranking changes. | Tiny footprint (528x56, or 304x40 slim) that works horizontally or vertically on any edge without fighting the taskbar. | Stale accounts still show a live time tick, so the reset deadline stays useful when usage cannot be refreshed.
CONS: The ring grammar (arc, tick, hatched gap, inner ring) has to be learned once. It needs a first-run legend, and the first day will involve hovering. | At 34px the inner 5h ring and the satellite dots are near the legibility limit, more so in slim mode at 26px and on 100% DPI scaling. | An always-on-top strip covers title bars or tabs of maximised windows when docked top-centre; some users will move it or use ghost mode, which reduces interactivity. | The recommendation depends on a burn-rate forecast built from sparse polls (5-15 minutes, and on-demand only for Gemini). Early in a window, or after stale periods, the waste figure is noisy. | Percent normalisation treats 1% of a Max 20x plan the same as 1% of Grok unless the owner enters plan prices for weighting. | Only one pool per account fits in the glyph. Per-model weekly limits, Antigravity pools and credits are reduced to a satellite dot and need a hover. | Acrylic translucency over bright or busy wallpapers can lower the contrast of the thin track and dotted textures, despite the stroke halos. | The feasibility line ('5 sessions still leaves 2%') needs a learned per-session ratio that will not exist for the first few days or for providers without a short window.
```
