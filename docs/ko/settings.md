# 설정

[English](../settings.md) | 한국어

GUI **Settings** (`⌘,`, 또는 맨 왼쪽 워크스페이스 막대 아래의 ⚙ 버튼) 는 DataGrip 처럼 왼쪽 트리에 쪽을 보여 줍니다: **Appearance** (그 아래 **Console**, **Data grid**, **Editor tabs**), **Updates**, **Keymap**, **Passwords**. 쪽을 누르거나, 트리에 포커스를 두고 아래 키를 씁니다. Settings 는 마지막에 본 쪽으로 열립니다. GUI 와 TUI 가 함께 쓰는 설정은 설정 폴더의 `settings.json` 에 저장됩니다 ([폴더 위치](getting-started.md#설정이-저장되는-곳)). TUI 에는 설정 창이 없습니다: 옵션은 `⌃k` (Find Action) 에 있고, 글꼴은 터미널의 글꼴을 씁니다 ([터미널에서 쓰는 TUI › 글꼴](tui.md#글꼴) 참고).

| 키 | 쪽 트리에서 |
|---|---|
| `↑` `↓` | 이전 / 다음 쪽 |
| `→` | 하위 쪽 펼치기. 펼쳐져 있으면 첫 하위 쪽으로 |
| `←` | 펼친 쪽 접기. 하위 쪽이면 상위 쪽으로 |
| `Home` / `End` | 첫 / 마지막 쪽 |

0.3.3 까지는 Appearance, Updates, Channel 이 모두 한 쪽에 있었습니다. 설정마다 이름, 값, `settings.json` 의 키는 그대로이고, 놓인 쪽만 바뀌었습니다.

## Appearance

| 설정 | 하는 일 | TUI 와 공유 |
|---|---|---|
| Theme | Dark, Light, High contrast, Dracula, One Dark, Solarized Dark, Solarized Light 또는 사용자 테마, 또는 어두운 테마와 밝은 테마를 하나씩 고르는 **Sync with OS** ([아래](#테마)). 빠른 전환: `` ⌃` `` | 예 (TUI **⌃k › Theme…**) |
| Editor font | 쿼리 콘솔 편집기의 글꼴과 크기. 크기 8–32 px (기본 13). `⌃⇧.` / `⌃⇧,` 로도 바꿀 수 있고, Settings 에 바뀐 크기가 보입니다 | 아니요 (TUI 는 터미널 글꼴을 씀) |
| Grid font | 결과 · 테이블 그리드의 글꼴과 크기. 크기 9–16 px (기본 12): 행 높이는 그대로라 더 크면 글자가 잘립니다. 크기에 맞춰 열이 넓어집니다 | 아니요 (TUI 는 터미널 글꼴을 씀) |

### 테마

기본 테마는 일곱 가지입니다: **Dark**, **Light**, **High contrast**, 그리고 **Dracula**, **One Dark**, **Solarized Dark**, **Solarized Light**. 테마 하나가 모든 색을 정합니다: 패널, 편집기 (SQL, 그리고 Value Editor 의 JSON), 결과 표와 그 안의 고친 · 추가한 · 지울 행, 찾기 결과, NULL, Data Source 배경색과 운영 (Production) 띠, 그리고 TUI. 기본 테마는 모두 글자와 코드 (주석 포함) 가 4.5:1 이상, 흐린 글자 · NULL · 아이콘 · 강조색이 3:1 이상의 대비 (WCAG) 를, 그 색이 그려지는 모든 바탕에서 지킵니다: 편집기와 그 현재 줄, 패널, 결과 표의 홀수 행, 마우스를 올린 곳, 선택, 운영 배경색. 원래 팔레트가 이를 못 지키는 곳 (Solarized 의 글자와 흐린 글자, Dracula 와 One Dark 의 흐린 글자, High contrast 를 뺀 모든 테마의 주석, 일부 상태 색) 은 같은 색조에서 조금 밝게 또는 어둡게 바꿨습니다.

**Settings › Appearance › Theme**, **Quick Switch Theme** (`` ⌃` ``, 사용자 테마도 나옵니다), 또는 Find Action (`Theme: …`) 에서 고릅니다. **Sync with OS** 를 켜면 시스템이 어두운 모드일 때의 테마와 밝은 모드일 때의 테마를 고르는 칸이 둘 더 나옵니다 (어두운 · 고대비 테마 중 하나와 밝은 테마 중 하나, 사용자 테마 포함). 시스템이 바뀌면 Qurry 도 바뀝니다. 어느 앱에서도 테마를 고르기 전에는 GUI 는 Dark, TUI 는 Sync with OS (터미널은 밝을 수도 어두울 수도 있으므로) 로 그립니다. 한쪽에서 고르면 두 앱 모두 그 테마를 씁니다.

테마는 설정 폴더의 `settings.json` 에 저장되고 (`"theme"`, `"themeSync"`, `"customThemes"`), TUI 도 같은 테마를 씁니다 (**⌃k › Theme…**. TUI 의 Sync with OS 는 터미널 배경을 따릅니다. [TUI › 테마](tui.md#테마) 참고). 0.3.1 까지 GUI 는 테마를 앱 안에 따로 보관했습니다: 0.3.2 를 처음 켤 때 그 테마를 `settings.json` 으로 옮깁니다. 단, TUI 가 이미 저장한 테마가 있으면 그것을 씁니다. 옮기지 못하면 상태 표시줄에 알려 주고 그번 실행에서는 그 테마를 씁니다. Settings 에서 다시 고르면 저장됩니다.

**Edit Colors…** 로 사용자 테마를 만듭니다. **Based on** 에서 아무 테마로나 시작합니다 (기본 테마, 또는 고칠 사용자 테마). 기본 색 (배경, 패널, 글자, 흐린 글자, 강조색, 선택, 문법 색, 운영 배경색) 이 먼저 나오고, **Advanced colors** 에 나머지 (행 번호, 테두리, 아이콘, 표의 상태 색, 초록 배경색, 운영 띠, 상태 색) 가 있습니다. 운영 배경색과 띠는 **Red** 로 칠한 Data Source 에, 초록 배경색은 **Green** 으로 칠한 Data Source 에 쓰이고, 다른 Data Source 색은 테마의 패널 색에 섞어 씁니다. 색마다 이름, 색 고르기 창, `#rrggbb` 값이 한 줄에 있고 (입력 중인 값은 색이 되는 순간 적용되며, 색이 아니면 표시만 하고 적용하지 않습니다), ↺ 는 기반 테마의 색으로 되돌립니다. 미리보기가 나머지 폭을 씁니다. 고치는 동안 창 전체가 새 색으로 그려지고, 미리보기에는 탐색기, 탭, 콘솔, 모든 상태의 결과 표, JSON 값, 알림이 나옵니다. 색 이름에 마우스를 올리면 그 색이 무엇을 칠하는지 미리보기 위에 나오고, 그 색을 쓰는 곳에 테두리가 표시됩니다. 그려지는 바탕 중 어디에서든 대비 기준에 못 미치는 색은 이름 아래에 가장 많이 못 미치는 바탕과 함께 (`⚠ 2.1:1 on Background`. 마우스를 올리면 기준과 맞추는 법이 나옵니다), 그리고 위쪽 제목에 경고가 나오고, 저장하면 고른 그대로 저장됩니다: 대신 바꾸지 않습니다. **Save as new theme** 은 입력한 이름으로 추가하고 그 테마로 바꾸며 (다른 테마, 기본 테마를 포함해, 이미 쓰는 이름이면 이유와 함께 저장하지 않습니다) (Sync with OS 가 켜져 있었으면 꺼지고, 알림에 그렇게 나옵니다), **Save** 는 시작한 사용자 테마를 덮어쓰고 (Sync with OS 는 켜진 채로 둡니다), **Delete** 는 지웁니다 (그 테마를 고른 곳은, Sync with OS 를 포함해, 기반 테마로 돌아갑니다). **OK** 는 DataGrip 의 OK 처럼 바꾼 것 (색, 이름, 바탕 테마, 그림) 을 저장합니다: 시작한 사용자 테마 위에, 또는 기본 테마에서 시작했다면 입력한 이름 (없으면 *Dark custom*, *Dark custom 2* …) 의 새 사용자 테마로 저장하고 그 테마를 고릅니다. 저장에 실패하면 Settings 가 열린 채로 이유를 보여 줍니다. 다른 방법 (Esc, ×, Appearance 로 돌아가기) 으로 나갈 때 저장하지 않은 것이 있으면 먼저 묻고, 그 색을 바꿔 버리는 **Based on** 변경과 **Import…** 도 먼저 묻습니다.

**Images** (미리보기 위) 는 사용자 테마에 그림을 두 장까지 붙입니다. 둘 다 선택입니다: **Background** 는 모든 콘솔과 테이블 탭의 SQL 편집기와 결과 표, Redis 탭의 키 목록 · 값 · Terminal 뒤에 흐리게 그려지고 (DataGrip 의 Set Background Image 처럼) **Opacity** (기본 15%), **Fill** (Cover, Contain, Tile, Center), **Span** (*Whole editor area* 가 기본: 나뉜 창 전체 뒤에 그림 한 장. *Each pane*: 콘솔과 테이블마다 한 장씩, 0.3.5-beta.1 과 같음. 그 버전의 테마는 전체 영역으로 읽힙니다), **Placement** 를 정합니다. **Corner** 는 창 한 구석에 작게, 창 앞에 그려지지만 메뉴 · 대화상자 · 토스트 · 팝업 아래에 있고, **Position**, **Size** (창 높이의 10–40%), **Opacity** 를 정합니다. 클릭은 그 아래로 지나갑니다. **Choose…** 는 PNG, JPEG, GIF, WebP (SVG 는 안 됨) 를 받고, 크기는 4 MB, 움직이는 그림은 8 MB 까지이며 (움직이는 PNG 도 움직이는 그림입니다. 움직이는 그림은 모든 프레임을 원래 크기로, 픽셀당 4 바이트로 풀었을 때 64 MB 를 넘을 수 없어서, 큰 프레임이 많은 파일은 풀면 몇 MB 인지와 함께 거부됩니다), 설정 폴더 (`theme-images`) 에 복사합니다. 테마는 그 복사본의 이름만 가지며, 어느 테마도 쓰지 않는 복사본은 테마를 저장하거나 지울 때 지워집니다. 움직이는 GIF · WebP · PNG 는 재생되고, 슬롯마다 있는 **Play** (그 슬롯의 그림이 움직일 때 보임) 가 언제 재생할지 정합니다: 기본값 *While focused* 는 Qurry 가 활성 창이 아닐 때 첫 프레임에서 멈추고 (배터리 절약), *Always* 는 계속 재생합니다. 시스템의 동작 줄이기가 켜져 있으면 두 슬롯 모두 첫 프레임만 보입니다. Background 는 그림을 그대로 그리므로 대비를 깎습니다: Opacity 슬라이더의 표시가 모든 색이 그림의 가장 밝은 · 어두운 픽셀 위에서 최소 대비를 지키는 한계를 보여 주고 (대부분의 기본 테마에서 0–3%), 그보다 높이면 기준 밑으로 떨어지는 색의 수가 나오며 Opacity 의 ⓘ 에 이름이 나옵니다. 색은 바뀌지 않습니다. 그림은 Settings 뒤의 창에 바로 나타납니다: **Peek** 을 누르고 있으면 (또는 그 위에서 Space) Settings 가 흐려져 창을 볼 수 있습니다. TUI 는 테마의 그림을 `settings.json` 에 그대로 두고 그리지는 않습니다 (터미널은 글자를 그립니다. 배경 그림은 터미널 자체에서 정하세요). **먼저 이 컴퓨터의 Qurry 앱을 모두 업데이트하세요** (GUI, 그리고 TUI · MCP 서버는 `brew upgrade qurry` 또는 ⌃k › Update Qurry & Restart): 이전 버전은 `settings.json` 을 저장할 때 (테마 고르기, Sync with OS, 테마 저장) 모든 사용자 테마의 그림을 지웁니다.

**Export…** 는 테마를 JSON 파일로 쓰고, **Import…** 는 파일을 편집기로 읽어 옵니다 (확인한 뒤 저장하세요). 그림이 없는 테마는 지금처럼 버전 1 로, 그림이 있는 테마는 버전 2 로 쓰며 그림을 파일 안에 담습니다 (base64 와 설정. 내 파일 이름이나 경로는 담지 않음). 그림은 항상 함께 들어가므로, 빼고 공유하려면 먼저 지우세요. Qurry 0.3.5-beta.1 이하는 버전 2 파일을 거부합니다 ("Not a Qurry theme"). 가져올 때는 그림마다 **Choose…** 와 같은 검사 (앞 바이트로 PNG, JPEG, GIF, WebP 확인, SVG 는 안 됨. 4 MB, 움직이는 그림은 8 MB 와 풀었을 때 64 MB) 를 거쳐 설정 폴더에 복사하고, 통과하지 못한 그림은 빼고 어느 그림을 왜 뺐는지 메시지로 알려 줍니다. 색과 다른 그림은 그대로 들어옵니다:

```json
{ "qurryTheme": 1, "name": "Night shift", "base": "dracula", "colors": { "bg": "#1d1e26", "accent": "#9580ff" } }
```

`base` 는 기본 테마, `colors` 는 그 테마에서 바꾼 색만, 이 이름들로 씁니다 (편집기 순서: `bg`, `panel`, `panel2`, `odd`, `hover`, `border`, `borderStrong`, `text`, `muted`, `nullText`, `icon`, `accent`, `link`, `onAccent`, `sel`, `keyword`, `string`, `number`, `comment`, `function`, `jsonKey`, `gridNum`, `changed`, `added`, `deleted`, `match`, `prodTint`, `prodStripe`, `tint`, `ok`, `warn`, `danger`). 16 KB 보다 크거나, 이 JSON 이 아니거나, 다른 키, 모르는 색 이름이나 기반 테마, `#rrggbb` 가 아닌 색이 있는 파일은 이유와 함께 거절합니다.

0.3.2 에서 Dark, Light, High contrast 는 대비 기준에 못 미치던 곳만 조금 바뀌었습니다: 강조색 위의 글자 (주 버튼. High contrast 는 이제 검정), 운영 띠, Dark 의 흐린 글자와 NULL 회색, Light 의 강조색 · 링크 파랑, NULL 회색, 운영 · 초록 배경색, Light 의 오류 빨강.

0.3.5 에서 High contrast 를 뺀 기본 테마의 주석 색이 나머지 코드처럼 4.5:1 에 닿도록 밝아졌고 (밝은 테마는 어두워졌고), 주석의 대비 기준도 3:1 에서 4.5:1 로 올랐습니다. 주석 색을 따로 정하지 않은 사용자 테마는 새 색을 받고, 4.5:1 에 못 미치는 주석 색을 정한 사용자 테마는 이제 편집기와 **Import…** 뒤에 경고가 나옵니다: 아무것도 바꾸거나 거부하지 않으니, 더 또렷한 주석 색을 고르거나 ↺ 로 기반 테마의 색으로 되돌리면 됩니다.

### 글꼴

글꼴은 바꾸는 즉시 열려 있는 모든 콘솔과 그리드에 적용됩니다.

**글꼴 이름**: 이 컴퓨터에 설치된 글꼴 목록에서 고릅니다. **Monospaced only** (기본으로 켜짐) 는 고정폭이 아닌 글꼴을 숨깁니다. 끄면 설치된 어떤 글꼴이든 고를 수 있습니다. 입력하면 목록을 검색하고 (닫힌 입력란에서 입력해도 열립니다), `↑` `↓` 로 움직이고, `↩` 로 고르고, `⎋` 로 목록을 닫습니다. 입력란의 글자는 고른 글꼴로 보입니다. 목록 맨 위의 **Default monospace** 는 JetBrains Mono, 없으면 Menlo 입니다. 목록은 열 때마다 다시 읽으므로, Qurry 가 켜져 있는 동안 설치한 글꼴도 다시 시작하지 않고 바로 보입니다. macOS 와 Linux (`fc-list`) 에서는 설치된 글꼴을 보여 주고, 그 밖에서는 기본 글꼴과 저장된 글꼴만 나옵니다.

저장된 글꼴이 설치되어 있지 않아도 (그 뒤에 지웠거나 다른 컴퓨터에서 고른 글꼴) 화면이 깨지지 않습니다: Qurry 는 기본 고정폭 글꼴을 쓰고, 입력란과 목록 맨 위에 `<이름> (not installed)` 로 보여 줍니다. 다른 글꼴을 고르면 바뀝니다.

**Add Font File…** (목록 맨 아래, DataGrip 에는 없음) 는 컴퓨터에 설치하지 않고 글꼴 파일을 씁니다: 20 MB 이하의 `.ttf`, `.otf`, `.woff`, `.woff2` 파일을 고르면 Qurry 가 설정 폴더 안의 `fonts` 폴더로 복사하고 그 입력란의 글꼴로 고릅니다. 복사본 이름은 파일 이름을 따릅니다 (글자, 숫자, `-`, `_` 는 그대로, 나머지는 공백). 같은 이름의 글꼴을 이미 추가했다면 덮어쓰지 않고 ` 2`, ` 3`… 을 붙입니다. 실제로 글꼴이 아닌 파일 (확장자가 아니라 파일 앞부분을 봅니다) 이나 글꼴로 불러올 수 없는 파일 (손상되었거나 덜 받은 파일) 은 이유와 함께 거절합니다. 추가한 글꼴은 두 입력란 모두에서 **Default monospace** 바로 다음에 `custom` 표시와 함께 나오고, **Monospaced only** 가 켜져 있어도 보입니다. 설치된 글꼴과 이름이 같으면 목록에서 그 글꼴 대신 나옵니다. 그 줄의 `−` 버튼은 (확인을 받은 뒤) 글꼴을 지웁니다: 복사본만 지우고 원래 파일은 그대로 두며, 그 글꼴을 쓰던 입력란은 **Default monospace** 로 돌아갑니다 (같은 이름의 글꼴이 설치되어 있으면 그대로 두고 설치된 글꼴로 보입니다). 추가한 글꼴은 Qurry 를 켤 때마다 불러옵니다. TUI 는 터미널 글꼴을 쓰므로 추가한 글꼴이 적용되지 않습니다.

글꼴은 이 컴퓨터의 GUI 가 따로 보관합니다 (설정 폴더가 아님. 추가한 글꼴 파일만 그 안의 `fonts` 폴더에 복사됩니다). 그래서 TUI 에는 영향이 없습니다.

## Appearance › Console

| 설정 | 하는 일 | TUI 와 공유 |
|---|---|---|
| Keyword case | 콘솔에서 입력할 때와 **Reformat Code** 에서 SQL 키워드를 **Off** (기본), **UPPER**, **lower** 중 무엇으로 쓸지 ([아래](#키워드-대소문자와-reformat-code)) | 예 (TUI **⌃k › Keyword Case…**) |
| Result tabs | 콘솔마다 둘 고정하지 않은 결과 탭 수, 기본 10 ([아래](#result-tabs)) | 예 (TUI **⌃k › Result Tabs…**) |

### 키워드 대소문자와 Reformat Code

**Reformat Code** (GUI `⌘⌥l`, TUI `⌥⇧F` 또는 **⌃k › Reformat Code**) 는 선택한 부분을, 선택이 없으면 커서가 있는 문장을 정리합니다: 절마다 한 줄, 그 안의 항목은 4칸 들여쓰기. 문자열, 주석, 따옴표로 감싼 이름은 쓴 그대로 둡니다. 실행 취소 한 번 (`⌘z`, TUI `⌃u`) 이면 원래대로 돌아갑니다. GUI 와 TUI 가 같은 포매터를 쓰므로 같은 문장은 두 앱에서 똑같이 정리됩니다. Redis, MongoDB, 벡터 DB 콘솔은 정리하지 않습니다.

**Keyword case** 는 SQL 키워드 (`SELECT`, `FROM`, `WHERE`, `JOIN`, `AND`, `IN` …) 의 대소문자를 정합니다:

- **Off** (기본): 입력한 그대로 두고, Reformat Code 는 0.3.2 이전처럼 키워드를 대문자로 씁니다.
- **UPPER** 또는 **lower**: 키워드를 다 쓰고 공백, 줄바꿈, 구두점 (`,` `(` `;` …) 을 치면 그 자리에서 그 대소문자로 바뀌고, Reformat Code 도 키워드를 그렇게 씁니다. 문자열, 주석, 따옴표로 감싼 이름 (`"order"`, `` `order` ``) 안의 키워드와, 점 앞뒤의 이름 (`t.order`, `order.id`) 은 그대로 둡니다. 테이블이 컬럼 이름으로 흔히 쓰는 단어 (`user`, `name`, `type`, `key`, `value` …) 와 함수 이름 (`count`, `coalesce` …) 은 바꾸지 않습니다. 입력할 때는 이름으로 거의 쓰이지 않는 키워드만 바꾸고, 문장 전체에 실행하는 Reformat Code 는 `FUNCTION`, `RETURNS`, `ROWS`, `UNBOUNDED`, `NATURAL` 같은 나머지 키워드도 바꿉니다. TUI 에서 `⌃u` 는 먼저 대소문자 변경을, 그다음 입력한 글자를 되돌립니다.

설정은 `settings.json` 에 `"keywordCase"` (`"off"`, `"upper"`, `"lower"`) 로 저장됩니다. TUI 는 시작할 때와 **⌃k › Keyword Case…** 를 열 때 읽으므로, GUI 에서 바꾼 뒤에는 그 명령을 열거나 TUI 를 다시 시작하세요.

TUI 의 `keymap.json` 이 이미 `⌥⇧F` 를 다른 명령에 주었다면 그 명령이 키를 그대로 갖고 Reformat Code 에는 키가 없습니다: TUI 를 시작할 때 상태 줄이 알려 줍니다. `F1` 창에서 Reformat Code 에 키를 주세요 (또는 `⌃k` 에서 실행).

### Result tabs

콘솔이 실행한 문장마다 결과 탭이 하나씩 생기고, 스크립트를 고치면 탭이 그 문장을 따라갑니다 ([시작하기](getting-started.md)). **Result tabs** 는 콘솔마다 둘 고정하지 않은 탭 수입니다 (기본 10, 1 이상). 넘으면 가장 오래 보지 않은 탭이 닫히고, 보고 있는 탭은 닫히지 않습니다. 고정한 탭은 세지 않습니다. 남은 탭마다 행을 메모리에 두므로, 수를 줄이면 덜 씁니다.

0.3.4 전에는 실행하면 콘솔의 고정하지 않은 결과 탭이 모두 바뀌었습니다. 직접 비우려면 결과 탭 메뉴의 **Close All Unpinned** 를 쓰세요. TUI 에서 이 설정은 **⌃k › Result Tabs…** 입니다. 설정은 `settings.json` 에 `"resultTabs"` 로 저장되고, TUI 는 시작할 때와 그 명령을 열 때 읽습니다. 결과는 워크스페이스에 저장되지 않으므로 저장된 것은 바뀌지 않습니다.

## Appearance › Data grid

| 설정 | 하는 일 | TUI 와 공유 |
|---|---|---|
| Alignment | 결과 표에서 칸 안의 값을 어디에 둘지, 값 종류마다 (아래) | 예 (TUI **⌃k › Grid Alignment…**) |
| Long values | PostgreSQL · MySQL 결과에서 긴 텍스트, JSON, XML 값을 자를 글자 수: 기본 4,096, 0 = 자르지 않음 ([아래](#긴-값-long-values)) | 예 (TUI **⌃k › Grid Long Values…**) |
| Status bar | 포커스가 있는 그리드에 대해 상태 표시줄이 보여 줄 항목: Position, Shown columns, Not null, Sum, Avg, Min, Max, Size ([아래](#상태-표시줄-항목)) | 예 (TUI **⌃k › Status Bar Items…**) |

### 결과 표의 정렬 (Alignment)

칸은 담긴 값의 종류에 따라 정렬됩니다. 종류마다 **Left**, **Center**, **Right** 를 고릅니다 (NULL 은 **Column type** 도 있습니다).

| 종류 | 어떤 값 | 기본값 |
|---|---|---|
| String | 글자, `uuid`, enum, 배열, range, Qurry 가 모르는 타입 | Left |
| Number | 정수, `numeric` / `decimal`, 부동소수점 (Oracle `BINARY_FLOAT` / `BINARY_DOUBLE` 도), `money`, `oid` (드라이버가 글자로 보내도) | Right |
| Date / time | `date`, `time`, `timestamp`, `interval`, `datetime` | Left |
| Boolean | `bool` / `boolean` | Left |
| NULL | `<null>` (추가 중인 행의 `<default>` 도) | Column type |
| JSON / binary | `json` / `jsonb`, `bytea`, `blob`, `binary` / `varbinary` | Left |

기본값인 **Column type** 에서는 `NULL` 이 그 컬럼의 값과 같은 쪽에 놓입니다. 글자, 날짜 / 시간, boolean, JSON 컬럼에서는 왼쪽, 숫자 컬럼에서는 오른쪽이라 위아래 값과 줄이 맞습니다. 타입이 없는 컬럼 (`sum(x)` 같은 SQLite 식, MongoDB) 은 처음 나오는 `NULL` 아닌 값을 따릅니다. 그 종류의 정렬을 바꿨다면 `NULL` 도 따라갑니다. **Left** 나 **Right** 를 고르면 컬럼과 상관없이 모든 `NULL` 이 그쪽에 놓입니다. 0.3.0 에서는 모든 `NULL` 이 오른쪽이었습니다. 그대로 쓰려면 **NULL** 을 **Right** 로 바꾸세요. 0.3.0 전에는 왼쪽 (**Left**) 이었습니다.

JSON 칸 (`json`, `jsonb` 와 다른 드라이버의 JSON 타입) 은 DataGrip 처럼 색으로 구분됩니다: 키, 문자열, 숫자, `true` / `false` / `null`, 구두점. 한 줄로 보이는 것은 같습니다. 바이너리 칸은 색이 없습니다. TUI 도 터미널 색으로 똑같이 칠하고, `NO_COLOR` 에서는 칠하지 않습니다.

TUI 결과 표도 같은 종류와 같은 설정을 씁니다. TUI 에서는 **⌃k › Grid Alignment…** 에서 바꿉니다 (종류를 고른 뒤 Left, Center, Right. NULL 은 Column type 도). TUI 는 켤 때와 **⌃k › Grid Alignment…** 를 열 때 `settings.json` 을 읽으므로, GUI 에서 정렬을 바꾼 뒤에는 그 명령을 열거나 TUI 를 다시 켜면 반영됩니다. `settings.json` 에는 바꾼 종류만 저장됩니다 (예: `"gridAlign": { "null": "right" }`). 기본값으로 되돌린 종류는 지워집니다. 0.3.0 이 저장한 `"null": "left"` (또는 `"center"`) 는 그대로 적용됩니다. Right 는 0.3.0 의 기본값이라 저장되지 않았으므로, Right 를 쓰던 분은 **Right** 를 다시 고르세요.

### 결과 표의 컬럼 너비

컬럼은 처음에 이름과 앞쪽 값들이 들어갈 만큼 (상한까지) 넓어서, 긴 값은 `…` 로 잘립니다. 너비를 바꾸려면:

- 컬럼 헤더의 오른쪽 가장자리를 **드래그** 합니다. 가장자리를 **더블클릭** 하면 내용에 맞춥니다: 컬럼 이름과 지금까지 불러온 행 중 가장 긴 값. 맞춘 컬럼의 가장자리를 다시 더블클릭하면 맞추기 전 너비로 돌아갑니다 (TUI: `=` 를 다시).
- 컬럼 헤더를 **오른쪽 클릭**: **Fit Column**, **Fit All Columns**, **Reset Widths** (모든 컬럼을 계산된 너비로), **Narrow Column**, **Widen Column**.
- 셀이나 컬럼 헤더를 고른 상태에서 `⌃⌥←` / `⌃⌥→` 는 현재 컬럼을 4 글자씩 좁히고 / 넓힙니다 (**Settings › Keymap** 의 *Data grid* 에서 키를 바꿀 수 있습니다).

TUI 에서는 `<` / `>` 가 현재 컬럼을 좁히고 / 넓히고 `=` 가 내용에 맞춥니다 (키 안내 줄에 나오고, `F1` 창의 *Data grid keys* 에서 바꿀 수 있습니다). **⌃k › Fit All Columns** 와 **⌃k › Reset Column Widths** 는 모든 컬럼에 적용됩니다.

테이블 탭은 너비를 테이블마다 (데이터 소스 · 데이터베이스 · 스키마 · 테이블) `settings.json` 의 `"columnWidths"` 에 기억하므로, GUI 와 TUI 가 같은 너비를 보여 줍니다. 단위는 글자 수이고, GUI 는 그리드 글꼴로, TUI 는 그만큼의 칸으로 그립니다. 넓은 문자 (한글, 한자, 일본어, 이모지) 는 터미널이 그리듯 2 글자로 세므로, 내용에 맞춘 컬럼은 두 앱 모두에서 값 전체를 보여 줍니다. 테이블 탭은 열 때마다 저장된 너비를 읽으므로, 다른 앱에서 바꾼 너비는 그 테이블을 다시 열면 보입니다. 너비를 바꾸지 않은 컬럼은 계산된 너비 그대로이고, **Reset Widths** 는 그 테이블의 너비를 지웁니다. 설정 파일에 쓸 수 없으면 새 너비는 탭을 닫을 때까지 적용됩니다. 콘솔 결과는 다시 실행할 때까지 너비를 유지하고, 이름이 같은 컬럼 (조인의 `id` 컬럼 두 개) 은 각각 따로 너비가 바뀝니다. 전치 보기 (**View as › Transpose**) 는 자기 레이아웃을 그대로 씁니다.

컬럼을 숨기거나 고정하려면 컬럼 헤더를 오른쪽 클릭합니다: **Hide Column**; **Pin Column** 은 컬럼을 왼쪽, 먼저 고정한 컬럼들 뒤로 옮기고, 표를 옆으로 스크롤해도 그 자리에 둡니다 (**Unpin Column** 은 원래 자리로 돌려놓습니다); 컬럼 헤더로 여러 컬럼을 선택하고 (클릭, ⇧-클릭, ⌘-클릭) 그중 하나를 오른쪽 클릭하면 선택한 컬럼 모두에 적용되고 (**Pin 3 Columns** 는 보이는 순서대로 고정하고, 일부만 고정된 선택에는 나머지를 고정하는 Pin 과 고정된 것을 푸는 Unpin 이 함께 나오며, Hide 는 컬럼을 하나는 항상 남깁니다), 선택 밖의 컬럼을 오른쪽 클릭하면 그 컬럼에만 적용됩니다. 셀, 범위, 행 선택은 언제나 오른쪽 클릭한 컬럼에만 적용되고, Hide Column 과 Pin Column 단축키도 같은 규칙으로 커서의 컬럼에 적용됩니다; **Columns…** 는 모든 컬럼을 체크박스와 검색 칸으로 보여 주고, **Show All** 은 숨긴 컬럼을 모두 다시 보여 줍니다. 상태 표시줄이 숨긴 개수를 알려 주고 (`cols 3–8 of 14 · 2 hidden`), 옵션 메뉴 (⚙) 의 **Reset View** 는 모든 컬럼을 보이고 고정을 풉니다. 테이블 탭은 숨기고 고정한 컬럼을 테이블마다 `settings.json` 의 `"columnLayout"` 에 기억하고, TUI 도 이것을 읽습니다. 그 뒤로 이름이 바뀌거나 지워진 컬럼은 무시됩니다. 콘솔 결과는 그 탭이 열려 있는 동안 기억합니다. Copy, Copy with Headers, Copy as IN List 와 다른 데이터 추출기는 선택 영역의 보이는 컬럼을 고정한 컬럼부터 차례로 복사하고, **Export Data…** 는 결과 전체를 모든 컬럼과 함께 씁니다. 전치 보기와 차트는 모든 컬럼을 보여 줍니다.

### 긴 값 (Long values)

큰 JSON 이나 텍스트 문서가 든 행 한 페이지는 몇 MB 가 될 수 있고, SSH 터널을 거치면 오래 걸립니다. 그래서 PostgreSQL · MySQL 콘솔 결과와 테이블 데이터에서 **Long values** (기본 4,096 글자) 보다 긴 텍스트, JSON, XML 값은 잘려 옵니다: 그리드는 앞부분을 보여 주고 끝에 흐린 `…` 가 붙으며, 마우스를 올리면 어디서 잘렸는지 나옵니다. PostgreSQL 에서는 서버가 출력하는 텍스트 그대로 보여 주는 타입 (배열, range, composite, `tsvector` …) 의 값도 같습니다. 0 이면 자르지 않습니다. 다른 타입 (바이너리, 숫자, 날짜 …) 과 다른 데이터베이스는 늘 값 전체가 옵니다. 한 페이지는 값이 4 MB 쯤에 이르면 일찍 멈추기도 합니다: 그러면 500 행보다 적게 오고, 나머지는 스크롤을 이어 가면 다음 페이지로 옵니다.

값 전체는 필요할 때 결과의 기본 키로 읽습니다: **Value Editor** (`⇧↩`) 가 보여 주고, 복사는 전체를 복사하고, 편집은 전체 값에서 시작합니다 (잘린 값을 그대로 저장하는 일은 없습니다). 결과가 테이블 하나에서 왔고 그 기본 키가 모두 들어 있을 때, 곧 [결과를 고칠 수 있을](getting-started.md#gui) 때 됩니다. 키가 없으면 (조인의 열, 계산한 열, `GROUP BY`, 기본 키가 없는 테이블) 잘린 값은 잘린 채 읽기 전용입니다: 복사는 잘린 글자를 복사하고 상태 표시줄이 그렇다고 알려 줍니다. 그런 값을 전부 보려면 한도를 올리거나 (또는 0) 다시 실행하세요.

**Export** 는 그리드를 쓰지 않으므로 늘 값 전체를 읽습니다. MCP 서버의 `query` 에는 따로 한도가 있습니다 ([MCP](mcp.md)).

Qurry 가 자체 표시 형식을 갖지 않은 PostgreSQL 타입 (배열, `interval`, range, composite, 확장 타입 …) 은 `psql` 처럼 서버가 출력하는 텍스트 그대로 보입니다. 서버가 쿼리 안에서 텍스트로 써 주므로, 값을 읽으려고 값을 서버로 되돌려 보내는 일은 없습니다. 쿼리 하나가 아닌 결과 (변경의 `RETURNING`, 한 번에 실행한 여러 문장) 와, Long values 가 0 일 때 단순 읽기가 아닌 쿼리 (`nextval` 같은 부작용 있는 함수를 부르거나 행을 잠그는 쿼리: 그 때문에 한 번 더 실행하지 않습니다) 는 그렇게 읽을 수 없습니다: 거기서도 PostgreSQL 내장 타입은 텍스트로 보이지만, 나중에 만든 타입 (enum 배열, composite, 확장의 타입) 의 값은 타입 이름 `<my_type>` 으로 보이고 Output 에 경고가 남습니다. 그 값은 따로 쿼리로 조회하거나 text 로 캐스트하세요.

설정은 `settings.json` 에 `"gridCutChars"` 로 저장되고 TUI (**⌃k › Grid Long Values…**) 와 공유합니다. 실행할 때와 행을 더 불러올 때마다 읽으므로, 어느 앱에서 바꿔도 다음 실행부터 적용됩니다.

### 상태 표시줄 항목

상태 표시줄 오른쪽에는 포커스가 있는 결과 · 테이블 그리드의 항목이 하나씩 따로 나옵니다. **Position** 과 **Shown columns** 는 기본으로 켜져 있고, 나머지는 필요할 때 켭니다.

| 항목 | 보여 주는 것 |
|---|---|
| Position | 현재 셀 (`Row 3, Col 4`), 또는 선택한 행과 열: `Rows 5–26 (22) · Col 4`, `Rows 3–42 (40) · Cols 5–7`, 행이 한 범위가 아니면 (⌘-클릭) `22 rows · Col 3` |
| Shown columns | 모든 컬럼이 다 보이지 않을 때 보이는 컬럼 (`cols 3–8 of 14`) |
| Not null | 선택한 셀 중 값이 있는 셀 (NULL 은 빼고) |
| Sum, Avg, Min, Max | 선택한 셀 (2 개 이상) 중 숫자들의 합 · 평균 · 최솟값 · 최댓값 |
| Size | 셀 하나: 크기를 바이트와 글자 수로 (`Size: 11 bytes (7 chars)`, 바이너리는 길이), 테이블 메타데이터가 알려 주면 컬럼에 선언된 한도도: `varchar(8): up to 8 chars (32 bytes in UTF-8)`, MySQL 은 `up to 8 chars (32 bytes in utf8mb4)`, `char(8): always 8 chars (padded)`, `varbinary(16): up to 16 bytes`, `blob: up to 65,535 bytes`, `bytea: no limit (up to 1 GB)`. 숫자, 날짜 / 시간, boolean 에는 나오지 않습니다 |

**Settings › Appearance › Data grid › Status bar** 에서 고르거나, **상태 표시줄을 오른쪽 클릭** (또는 항목 하나를 클릭) 하면 같은 체크리스트가 열립니다. 항목을 켜고 끄는 동안 열려 있습니다 (`↑` `↓` 이동, `Space` 나 `↩` 켜고 끄기, `⎋` 닫기). **Restore Defaults** 는 Position 과 Shown columns 로 되돌립니다. 고른 항목은 `settings.json` 의 `"statusBarItems"` (켜진 항목들) 에 저장되고 TUI 와 공유됩니다. TUI 에서는 **⌃k › Status Bar Items…** 에서 바꿉니다 ([TUI 상태 줄](tui.md#상태-줄)). 두 앱 모두 시작할 때와 체크리스트를 열 때 읽으므로, 다른 앱에서 바꾼 것이 그때 보입니다.

Size 는 Qurry 가 보내는 값의 바이트 수를 UTF-8 로 셉니다. 다른 문자 집합의 컬럼 (MySQL `latin1`) 에는 더 적은 바이트로 저장될 수 있고, 한도는 컬럼 자신의 문자 집합으로 말합니다. 테이블 탭은 컬럼의 한도를 알고, 콘솔 결과는 그 컬럼이 테이블의 컬럼일 때만 압니다 (키가 있는 한 테이블의 결과, 또는 조인에서 테이블의 컬럼). 그 밖에는 바이트만 나옵니다. 그리드가 받는 64 바이트보다 긴 바이너리 값은 `over 64 bytes` 로 나옵니다.

창이 좁으면 상태 글이 먼저 (짧은 너비까지) 줄고, 그다음 UTF-8, 컬럼 한도, Max, Min, Avg, Sum, Not null, Size, Shown columns 순서로 빠집니다. Position 과 Read-only 는 항상 남습니다.

## Appearance › Editor tabs

| 설정 | 하는 일 | TUI 와 공유 |
|---|---|---|
| Tab limit | 기본은 꺼짐: 어떤 탭도 저절로 닫히지 않습니다. 켜고 수를 정하면 (처음 켤 때 10, 1 이상) 분할 창 (pane) 하나에 그보다 많은 탭이 있을 때 가장 오래 쓰지 않은 고정하지 않은 탭이 닫힙니다. DataGrip 의 **Tab limit** 과 같습니다. 고정한 탭은 세지 않고, 워크스페이스와 함께 복원되어 아직 보지 않은 탭은 가장 오래 쓰지 않은 탭으로 칩니다 | 아니요 (TUI 에는 탭 수 제한이 없습니다) |

0.3.5 까지 GUI 는 분할 창의 탭이 10 개를 넘으면 항상 가장 오래 쓰지 않은 탭을 닫았습니다. 이 설정은 글꼴처럼 이 컴퓨터의 GUI 가 저장합니다.

## Updates

| 설정 | 하는 일 | TUI 와 공유 |
|---|---|---|
| Updates | 앱을 켤 때 새 버전 확인, **Check Now** | — |
| Channel | stable 또는 beta 릴리스 ([업데이트](updates.md)) | 예 |

**Check Now** 옆의 GitHub 버튼은 프로젝트 페이지 https://github.com/Hkhyyy/qurry 를 브라우저로 엽니다. TUI 에서는 **⌃k › Open GitHub** 가 같은 페이지를 열고, 상태 줄에 주소를 보여 줍니다 (SSH 에서는 브라우저가 열리지 않을 수 있습니다).

## Keymap

GUI 단축키 전체와 바꾼 키: [GUI 단축키](shortcuts-gui.md). 바꾼 단축키는 `keymap.json` 에 저장됩니다. TUI 키는 TUI 의 `F1` 창에서 바꿉니다.

## Passwords

저장된 비밀번호의 키를 어디에 둘지 (설정 폴더 또는 시스템 키체인): [시작하기 › 설정이 저장되는 곳](getting-started.md#설정이-저장되는-곳).

---

[← 사용설명서](README.md)
