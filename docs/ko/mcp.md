# MCP 서버 (AI 도구)

[English](../mcp.md) | 한국어

Claude Code 같은 AI 도구가 데이터베이스를 둘러보고 조회할 수 있게 해 줍니다. 기본은 읽기 전용입니다.

```bash
claude mcp add qurry -- qurry-mcp                   # 읽기 전용 (기본)
claude mcp add qurry-rw -- qurry-mcp --allow-write  # execute 도구 추가
```

**AI 에게 보이는 Data Source** — Data Source 마다 **MCP** 설정이 있습니다 (GUI: Data Source › Options › MCP · TUI: Data Source 폼의 `MCP` 칸).
- **Off**: 목록에 없고, MCP 서버가 접속하지도 비밀번호를 읽지도 않습니다. 새 Data Source 는 여기서 시작합니다.
- **Read**: 둘러보기와 읽기 전용 쿼리.
- **Read & write**: `qurry-mcp` 를 `--allow-write` 로 띄우면 `execute` 도. 읽기 전용 Data Source 와 **Production** Data Source 는 쓰지 않고 Read 에 머뭅니다 (GUI 는 이 선택지를 회색으로 막고, TUI 는 read 로 저장합니다). AI 의 변경은 앱이 사람에게 묻는 바뀔 행 수 확인을 건너뛰기 때문입니다.

이 설정이 생기기 전에 만든 Data Source 는 예전처럼 동작합니다 (읽기, `--allow-write` 면 쓰기). **Production** 만은 MCP 를 켜 주기 전까지 보이지 않습니다.

| 도구 | 설명 |
|---|---|
| `list_data_sources` | MCP 에 보이는 연결 (종류, 호스트 — URI 안의 비밀번호는 뺌, 기본 데이터베이스, 읽기 전용, Production, MCP 권한, SSH, 그리고 `dba_report`: 그 연결에 `dba_report` 가 답하는지) |
| `list_databases` / `list_schemas` / `list_objects` | 트리 둘러보기 (Redis: 키와 타입, 5,000개까지. 더 있으면 `truncated: true`, 데이터베이스의 `total_keys`, 패턴으로 `redis_scan` 을 쓰라는 안내) |
| `describe_table` | 컬럼, 인덱스, 제약 조건 (Redis 는 안 됨: `redis_get` 을 쓰세요) |
| `get_erd` | 테이블과 그 기본 키, 테이블 사이의 외래 키를 JSON 과 Mermaid `erDiagram` 으로 (행 데이터는 없음). `schemas` 를 주지 않으면 PostgreSQL 은 `public`, MySQL 은 그 데이터베이스입니다. 외래 키가 가리키는 다른 스키마의 테이블도 함께 옵니다. 테이블은 200개까지: 넘으면 `note` 가 전체 개수를 알려 주고, 빠진 테이블로 가는 키는 뺍니다 |
| `get_ddl` | DDL (Redis: 키를 다시 만드는 명령 — `query` 로 통째로 읽을 수 있는 키만: 요소 1,000개, 4 MB 까지. 더 큰 키는 `redis_get`) |
| `search_objects` | 객체 이름으로 퍼지 검색 (Go to Database Object). Data Source 마다 기본 데이터베이스에서, `data_source` 를 주면 트리에 보이는 데이터베이스(최대 8개)나 지정한 `database` 에서. 모든 Data Source 를 찾을 때는 다른 데이터베이스에 로그인하지 않고 `notes` 에 그렇게 적습니다 (Redis: 이름에 검색어가 대소문자 상관없이 들어간 키, 데이터베이스마다 키 100,000개까지 `SCAN MATCH` 로. 끝까지 못 보면 `notes` 에 적습니다). 데이터베이스의 객체 목록은 앱이 Search Everywhere 용으로 저장해 두는 검색 캐시가 10분 안에 저장된 것이면 거기서 읽습니다. 그래서 그 사이에 만들거나 지운 객체는 빠지거나 아직 보일 수 있습니다. 아니면 카탈로그를 읽고 캐시를 저장합니다 |
| `query` | 읽기 전용 쿼리 (기본 100행, 최대 1000행). 64 KB 가 넘는 값은 잘려서 오고 `cut` 에 `[행, 열]` 로 적힙니다. 답 하나는 콘솔 한 페이지처럼 값 4 MB 까지입니다: 그 뒤의 행은 읽지 않고 (PostgreSQL, MySQL) 보내지 않으며, 답에 `truncated: true` 와 나머지를 받는 방법 (컬럼을 줄이거나 짧게, 또는 다음 행) 을 적은 `note` 가 붙습니다. 첫 행 하나만으로 4 MB 를 넘을 때만 컬럼을 줄이거나 긴 값의 일부만 조회하라는 안내와 함께 거부합니다. PostgreSQL · MySQL 에서는 서버도 행 제한에서 멈춥니다: `SELECT` 는 제한을 붙여 실행하므로 (`truncated` 가 행이 더 있음을 알립니다) `select * from big_table` 은 테이블 전체가 아니라 101행만 읽습니다. 테이블 전체가 필요한 정렬이나 필터는 그만큼 (최대 60초) 걸립니다 |
| `explain` | 실행 계획 (ANALYZE 선택). PostgreSQL 은 content 항목 두 개로 답합니다: 예전과 같은 계획 텍스트, 그리고 JSON `{"plan_analysis": …}` — 계획 트리와 단계마다 예상 비용에서 차지하는 몫, 자기 비용, 예상 행 수, 경고 (큰 테이블을 Seq Scan 으로 읽음, 정렬이나 해시가 디스크로 넘침 …). 분석은 ANALYZE 없이 따로 돌린 `EXPLAIN (FORMAT JSON)` 에서 나오므로, `analyze` 를 줘도 문장은 한 번만 실행되고 몫은 비용 기준입니다 (`"basis": "cost"`). 이 두 번째 실행이 실패하면 텍스트만 옵니다. MySQL 과 다른 종류는 예전처럼 항목 하나로 답합니다 |
| `full_text_search` | `schemas` (기본: 모든 사용자 스키마) 와 `tables` (`schema.table`) 의 테이블에서 값 찾기: 테이블마다 순차 스캔 한 번이라 한도가 있습니다. 호출 한 번은 최대 60초, 작은 테이블부터 최대 500개를 찾습니다. 추정 행 수가 1,000,000 을 넘거나 크기를 모르는 테이블 (뷰, 한 번도 분석하지 않은 테이블) 은 `tables` 에 이름을 줄 때만 찾고 (파티션 테이블은 파티션들의 행 수를 더합니다), 테이블 하나의 스캔은 15초에 멈춥니다. 답은 `{hits, tables_searched}` 이고, 끝까지 찾지 못한 테이블이 있으면 `timed_out`, `failed`, `skipped_big`, `not_searched` 에 그 테이블과 찾는 방법이 들어 있습니다: 이들은 "일치 없음" 이 아닙니다 |
| `dba_report` | Database Admin 리포트 하나를 id 로 (PostgreSQL / MySQL): `sessions`, `locks`, `slow_queries`, `table_sizes`, `table_bloat`, `index_bloat`, `fragmentation`, `unused_indexes`, `duplicate_indexes`, `fk_without_index`, `vacuum`, `vacuum_progress`, `wraparound`, `replication`, `server`, `settings`, `roles`, `grants` — 종류마다 있는 리포트가 다르고, 그 Data Source 에 없는 id 를 주면 있는 목록을 알려 줍니다. 행 (최대 1000행), 제목, 읽는 법을 돌려줍니다. 아래 참고 |
| `redis_scan` / `redis_get` | Redis 키 목록 / 키 상세: 문자열은 앞 64 KB, 컬렉션은 앞에서 `limit` 개 (기본 200), 4 MB 를 넘게 읽게 되면 그보다 적게. 64 KB 가 넘는 값은 `{"text": 앞부분, "size": 바이트}`, UTF-8 이 아닌 값은 `{"base64": …}` 로 옵니다. UTF-8 이 아닌 키 이름은 `redis_scan` 에서 `key_base64` 로 오고, `redis_get` 에 그대로 넘기면 됩니다. `redis_scan` 이 준 적 없는 cursor 는 거부합니다. 1,000 이 넘는 `count` (최대 5,000) 는 `SCAN … COUNT 1000` 여러 번으로 읽어서, 긴 `SCAN` 하나가 서버를 잡고 있지 않습니다 |
| `export_csv` | 읽기 전용 쿼리 결과를 `~/Downloads/qurry-exports` 에 CSV 로 저장 (파일 이름만, 덮어쓰지 않음, 최대 60초 · 512 MB: 어느 한도에서든 서버의 문장도 멈춥니다) |
| `list_rag_indexes` / `semantic_search` | 앱에서 만든 RAG 인덱스 / 질문과 뜻이 가장 가까운 행을 점수와 함께 |
| `execute` | `--allow-write` 이고 **Read & write** 로 둔 Data Source 만. 허용 목록 방식입니다: 항목 하나에 `INSERT` 하나, 또는 `WHERE` 있는 `UPDATE` / `DELETE` 하나 (PostgreSQL / MySQL 은 항목마다 prepared statement 로 실행해서 두 번째 문장은 서버가 거부합니다). MongoDB 는 `insertOne` / `insertMany` 와 조건이 있는 `updateOne` / `updateMany` / `replaceOne` / `deleteOne` / `deleteMany`, 벡터 DB 는 점 추가와 id 로 지우기, Redis 는 읽기와 만료 옵션 없는 키 하나 단위의 쓰기. 거부하는 것: 키를 비울 수 있는 지우기 — `HDEL` / `SREM` / `ZREM` / `XDEL` / `SMOVE` / `LPOP` / `RPOP` / `LREM`, 먼저 세어 보고 한 호출의 여러 항목에 나눠도 합쳐서 셉니다. 넉넉하게 세므로 리스트에 요소가 2개면 값과 상관없이 `LREM l 2 x` 도 거부합니다 — 잘라내기 (`MAXLEN` / `MINID` 가 있는 `XADD`, count 0 인 `LREM`), 그리고 다른 타입의 키에 쓰는 `SET` / `MSET` / `SETNX` / `GETSET` / `SETRANGE` / `APPEND` / `JSON.SET` (키를 통째로 바꿉니다. `SETNX` / `MSETNX` 는 바꾸지 않지만 안전한 쪽으로 거부합니다). `execute` 호출은 Data Source 마다 하나씩 (Redis 는 한 호출에 명령 100개까지) 확인하고 실행하지만, 서버의 다른 클라이언트가 확인과 실행 사이에 키를 바꾸는 것은 막지 못합니다. PostgreSQL / MySQL 은 모든 항목을 트랜잭션 하나로, 다른 종류는 하나씩 실행합니다. 그 밖 (DDL, `MERGE`, `TRUNCATE`, 스크립트, 컬렉션 지우기 …) 은 거부합니다 — 사용자에게 Qurry 에서 실행해 달라고 하세요. `WHERE` / 조건 규칙은 실수만 막습니다: `WHERE 1=1` 이나 `{$comment: "x"}` 도 모든 행에 맞으니, AI 가 바꿀 수 있는 범위는 데이터베이스 사용자 권한으로 제한하세요 |

**읽기 전용을 지키는 방법**
- PostgreSQL / MySQL: 정확히 한 문장, SELECT / WITH / VALUES / TABLE / SHOW / EXPLAIN / DESCRIBE 로 시작해야 하고, 60초 제한이 걸린 READ ONLY 트랜잭션 안에서 실행한 뒤 되돌립니다 (서버 자체 제한: MySQL `max_execution_time`, MariaDB `max_statement_time`. 세션에 이미 더 짧은 제한이 있으면 그대로 두고, 호출이 끝나면 세션의 값을 되돌려 놓습니다). 문장은 서버 자체의 주석 규칙으로 나눕니다 (MySQL `--x` 와 `/*! … */`, MariaDB `/*M! … */`, 백쿼트 이름, PostgreSQL 중첩 주석). MySQL 은 문장 하나만 받는 prepared-statement 프로토콜로 실행합니다. `COMMIT; DELETE …`, `WITH d AS (DELETE …) SELECT …`, `EXPLAIN ANALYZE DELETE`, `set_config(…read_only…)`, `SELECT … INTO OUTFILE`, 트랜잭션 밖에 영향을 주는 함수 (`pg_terminate_backend`, `pg_read_file`, `dblink`, `load_file`, `sleep`, …) 는 거부합니다. 다음도 거부합니다.
  - 행을 잠그는 읽기: `FOR UPDATE`, `FOR NO KEY UPDATE`, `FOR SHARE`, `FOR KEY SHARE` (`OF`, `NOWAIT`, `SKIP LOCKED` 포함) 와 `LOCK IN SHARE MODE`. MySQL 은 READ ONLY 트랜잭션에서도 `FOR SHARE` 를 받아 주고, 그 잠금 때문에 다른 세션의 쓰기가 기다립니다.
  - 계열로 막는 함수. 이름을 어떻게 쓰든 (스키마, 따옴표, 대소문자) 같습니다: 모든 advisory lock (`pg_advisory_*`, `pg_try_advisory_*`, MySQL `GET_LOCK` / `RELEASE_LOCK` / `RELEASE_ALL_LOCKS`), 통계 초기화 (`pg_stat_reset*`, `pg_stat_statements_reset` 과 그 밖의 `pg_…reset…`), 서버 파일 (`pg_read_*`, `pg_ls_*`, `pg_file_*`, `lo_import` / `lo_export`), 복제와 WAL (`pg_replication_*`, `pg_logical_*`, `pg_create_*`, `pg_drop_*`, `pg_copy_*`, `pg_switch_*`, `pg_backup_*`), 다른 서버와 문자열로 준 SQL (`dblink*`, `query_to_*`, `cursor_to_*`, `crosstab*`), 시퀀스와 트랜잭션 id (`nextval`, `setval`, `NEXT VALUE FOR`, `txid_current`, `pg_current_xact_id`), `pg_notify`, 지연과 대기 (`pg_sleep*`, `SLEEP`, `BENCHMARK`, `MASTER_POS_WAIT` / `SOURCE_POS_WAIT`).
  - MySQL 에서 사용자 변수 설정 (`@v := 1`, `SELECT … INTO @v`) 과 옵티마이저 힌트 `MAX_EXECUTION_TIME`, `SET_VAR` (다른 힌트는 실행합니다). MariaDB 의 `SET STATEMENT max_statement_time = … FOR` 는 `SET` 이라서 역시 거부합니다.

  60초는 Qurry 도 직접 지킵니다: 60초가 지나도 실행 중인 문장은 문장이나 설정이 뭐라고 하든 서버에서 취소합니다 (`pg_cancel_backend`, `KILL QUERY`). 읽기를 롤백하는 왕복에서 함수가 잡았을 수 있는 advisory lock 과 이름 있는 잠금도 풉니다 (`pg_advisory_unlock_all()`, `RELEASE_ALL_LOCKS()`. 10.5.2 이전 MariaDB 에는 `RELEASE_ALL_LOCKS()` 가 없어서 읽기마다 연결을 닫습니다). 그래서 다음 호출이 쓸 연결에 아무것도 남지 않습니다. 검사가 모르는 함수 (직접 만든 함수, 확장의 함수) 는 DB 사용자에게 권한이 있으면 여전히 실행됩니다.
- Redis: `database` 는 `db0`, `db1`, … 입니다 (다른 이름은 `db0` 으로 읽지 않고 거부합니다). 연결이 끊긴 읽기 (서버 재시작) 는 한 번 더 실행합니다. 읽기 명령만. `CONFIG` (비밀번호가 보일 수 있음) 와 `KEYS` (`redis_scan` 을 쓰세요) 는 안 됩니다. 명령 하나는 요소를 1,000개까지 읽습니다: `LRANGE 0 999` 나 `LRANGE -10 -1` 같은 범위, `ZRANGEBYSCORE … LIMIT`, `XRANGE … COUNT` (`LIMIT 0 1 LIMIT 0 -1` 처럼 같은 옵션을 두 번 쓰면 거부합니다: Redis 는 마지막 것을 씁니다). 키 하나를 통째로 읽는 명령 (`HGETALL`, `SMEMBERS`, `SUNION`, `LRANGE 0 -1`, `COUNT` 없는 `XRANGE`, …) 은 키의 요소가 1,000개 이하일 때만 실행합니다 — 그보다 크면 `HSCAN` / `SSCAN`, 범위를 정한 명령, 또는 `redis_get` 을 쓰세요. 명령 하나는 인자를 1,000개까지 받고 (`MGET`, `EXISTS`, `HMGET` …) 모두 합쳐 4 MB 까지 읽습니다: 실행 전에 읽을 크기를 서버에 묻고 (`STRLEN`, `HSTRLEN`, 또는 `MEMORY USAGE` 를 요청한 요소 수만큼 나눈 값. 음수 개수의 `SRANDMEMBER` / `HRANDFIELD` / `ZRANDMEMBER` 는 반복되는 요소까지 셉니다 — 요소가 10,000개 넘는 키는 표본으로 재므로 추정치), 넘으면 거부합니다 — 큰 문자열은 `GETRANGE` 로 나눠 읽으세요. `BITCOUNT` / `BITPOS` 도 똑같이 세므로 큰 문자열에는 바이트 범위를 주세요. 명령 하나가 돌려주지 않고 서버에서 훑는 요소는 10,000개까지입니다: `MEMORY USAGE … SAMPLES` 는 1 에서 10,000 까지 (`SAMPLES 0` 은 모든 요소를 훑습니다), 더 긴 리스트의 `LPOS` 는 10,000 이하의 `MAXLEN` 과 함께만, `SINTERCARD` 는 가장 작은 셋의 멤버가 10,000개 이하일 때만 (`LIMIT` 은 맞는 멤버가 적으면 훑기를 줄이지 못합니다), 멤버가 10,000개 넘는 키의 `GEOSEARCH` 는 `ANY` 와 함께만. `XPENDING` 은 1,000개까지 돌려주고, `LOLWUT` 은 옵션 없이만 실행합니다. 64 KB 가 넘는 값은 잘려서 오고, 그 `[행, 열]` 이 `cut` 에 있습니다. `SLOWLOG GET` 은 명령과 키만 보여 주고, Production Data Source 에서는 `dba_report` 처럼 이것과 `CLIENT LIST` 에 **AI tools can read admin reports** 가 필요합니다 ([MCP 위협 모델](mcp-security.md)). `DBTOOL.VIEW` (앱의 값 보기) 는 거부합니다: `redis_get` 을 쓰세요. `execute` 로 보낸 읽기 명령도 똑같이 확인합니다.
- 드라이버 Data Source (SQL Server, DuckDB, ClickHouse, MongoDB, 벡터 DB) 는 READ ONLY 트랜잭션이 없어서 더 엄격하게 봅니다: 한 문장만 (SQL Server 배치에 이어 쓴 두 번째 문장도 안 됨), `SELECT … INTO` 안 됨, 파일이나 다른 서버를 읽는 함수 (`OPENROWSET`, ClickHouse `url()` / `file()` / `remote()` …, DuckDB `read_text()` …) 안 됨, 벡터 DB 는 search / query / list 요청만, MongoDB 는 `$out` / `$merge` 안 됨. DuckDB 는 외부 접근을 끄고 열고, ClickHouse 읽기는 `readonly=2` 로 실행합니다 (사용자가 이미 읽기 전용이면 그대로). MCP 서버에만 해당하고, 앱에서 읽기 전용 DuckDB Data Source 는 내 컴퓨터의 파일을 읽을 수 있습니다.
- 그래도 MCP 서버에는 **최소 권한 DB 사용자** (읽기 전용 역할, superuser · FILE 권한 없음) 를 주세요. 위 검사는 두 번째 방어선이지 DB 권한을 대신하지 않습니다.

**Database Admin 리포트 (`dba_report`)** — 앱의 Database Admin 과 같은 리포트를 Qurry 가 쓴 그대로 실행합니다: 클라이언트가 보낸 SQL 은 실행하지 않습니다. 이것으로는 아무것도 바뀌지 않습니다: Cancel Query, Terminate Session, 생성 SQL 이 없어서, 리포트가 가리키는 해결책 (CREATE / DROP INDEX, VACUUM, REINDEX …) 은 사람이 Qurry 에서 실행할 텍스트로만 돌아옵니다.
- 문장 텍스트 (`sessions`, `locks`, `slow_queries`, `vacuum_progress`) 안의 문자열 · 숫자 리터럴은 모든 Data Source 에서 `?` 로 바꿉니다. `where email = 'a@b.c'` 는 `where email = ?` 로 보입니다. 이름, 주석, `$1` 자리표시자, MySQL 이 이미 쓴 `?` 는 그대로입니다.
- **Production** Data Source 에서는 사람이 Qurry 에서 그 Data Source 에 허용해 준 경우에만 답합니다. 처음에는 꺼져 있습니다. 리포트에는 누가 어디서 접속해 무엇을 실행하는지, 서버 설정, 역할과 권한이 나옵니다. MCP 에 보이는 다른 Data Source 는 따로 허용하지 않아도 답합니다. 예전 Qurry 가 그 Data Source 를 저장하면 이 허용이 빠져서, 사람이 다시 허용할 때까지 꺼집니다.

**취소한 호출과 동시에 실행하는 호출**
- 클라이언트가 호출을 취소하거나 (`notifications/cancelled`) 클라이언트가 사라지면 (stdin 을 닫거나, SIGTERM · SIGINT 로 서버를 멈추면) 호출이 멈춥니다. PostgreSQL · MySQL 에서 실행 중이던 `query`, `explain`, `export_csv`, `full_text_search` 문장은 약 2초 안에 서버에서 취소하고 그 연결을 닫습니다. 다른 도구는 문장을 더 보내지 않고, 이미 실행 중인 문장은 자기 제한에서 끝납니다 (`dba_report` 30초). 취소한 요청에는 답하지 않고, 취소한 `export_csv` 는 파일을 남기지 않습니다.
- `COMMIT` 전에 취소한 `execute` (PostgreSQL, MySQL) 는 서버에서 멈추고 롤백되며, 잠갔던 행은 바로 풀립니다. `COMMIT` 을 보낸 뒤에는 끝까지 실행하므로, 그 순간에 취소한 호출은 답 없이 커밋됐을 수 있습니다: 다시 실행하기 전에 데이터를 확인하세요.
- stdin 이 닫히면 실행 중인 호출은 2초 동안 답할 수 있고, 그 뒤에 취소하고 서버가 끝납니다. 요청을 파이프로 넣는 스크립트는 답을 다 읽을 때까지 stdin 을 열어 두어야 합니다.
- Data Source 하나에서 동시에 실행하는 호출은 4개까지이고 나머지는 차례를 기다립니다. 그래서 호출이 한꺼번에 몰려도 연결은 호출마다가 아니라 4개만 엽니다. 60초를 기다린 호출은 Data Source 가 바쁘다고 답합니다: 다른 호출이 끝난 뒤 다시 호출하세요. AI 클라이언트마다 자기 `qurry-mcp` 를 띄우고, 이 수는 프로세스마다 따로 셉니다.

**쓰지 않는 연결** — 자기 Auto-disconnect (Options) 가 없는 Data Source 는 15분 동안 쓰지 않으면 SSH · AWS SSM 터널과 함께 연결을 끊습니다. MCP 서버는 AI 클라이언트가 떠 있는 동안, 흔히 며칠씩 실행되기 때문입니다. 다음 호출은 다시 로그인합니다 (터널도 다시 엽니다). Data Source 에 Auto-disconnect 가 있으면 그것을 따르고, 앱은 그 설정으로만 끊습니다.

무엇을 막고 무엇을 막지 못하는지 (데이터를 통한 프롬프트 인젝션 포함): [MCP 위협 모델](mcp-security.md).

옵션: `--config-dir DIR` (다른 설정 폴더 사용), `--verbose` (엔진 로그를 stderr 로).

---

[← 사용설명서](README.md)
