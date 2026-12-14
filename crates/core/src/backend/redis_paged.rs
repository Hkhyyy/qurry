//! The app's reads of a key (#269): its size first, then no single command that takes time and bytes with the key's size. A
//! collection is read PAGE elements at a time (HSCAN / SSCAN, LRANGE and ZRANGE windows, XRANGE COUNT), never whole (HGETALL,
//! SMEMBERS, LRANGE 0 -1), so Redis — one thread for every client — is never held longer than a page takes. A long string is
//! redisdb::key_detail's preview (GETRANGE). The limits are MCP's (redis_read)
use crate::error::{AppError, AppResult};
use crate::redis_read::{mb, READ_MAX_BYTES};
use crate::redisdb::{element_count, err, key_type, text_of, RedisConn};
use qurry_shared::redis_cmd::quote_arg;
use redis::Value as RV;

/// Elements one command reads
const PAGE: usize = 500;
/// Go to DDL builds a key's commands from at most this many elements (and READ_MAX_BYTES)
pub const DDL_MAX_ELEMENTS: usize = 10_000;

/// The command that counts a collection's elements, and what the DDL note calls them
fn counted(ty: &str) -> Option<(&'static str, &'static str)> {
    Some(match ty {
        "hash" => ("HLEN", "fields"),
        "list" => ("LLEN", "elements"),
        "set" => ("SCARD", "members"),
        "zset" => ("ZCARD", "members"),
        "stream" => ("XLEN", "entries"),
        _ => return None,
    })
}

/// How many values make one element in `elements`' answer: a hash's field and value, a sorted set's member and score
fn width(ty: &str) -> usize {
    if matches!(ty, "hash" | "zset") { 2 } else { 1 }
}

fn bytes(v: &RV) -> i64 {
    match v {
        RV::BulkString(b) => b.len() as i64,
        RV::Array(xs) => xs.iter().map(bytes).sum(),
        _ => 8,
    }
}

/// The stream id right after `id` ("1700000000000-3" → "1700000000000-4"): where the next XRANGE page starts (Redis before 6.2
/// has no exclusive "(id")
fn next_id(id: &str) -> Option<String> {
    let (ms, seq) = id.split_once('-')?;
    let (ms, seq): (u64, u64) = (ms.parse().ok()?, seq.parse().ok()?);
    Some(match seq.checked_add(1) {
        Some(s) => format!("{ms}-{s}"),
        None => format!("{}-0", ms.checked_add(1)?),
    })
}

/// A collection key's first `limit` elements, PAGE per command, as the server gives them: a hash as field, value, field, value …;
/// a sorted set as member, score, …; a list's or set's items; a stream's entries. Stops early once they pass `max_bytes`.
/// HSCAN / SSCAN can give an element twice while the key is rehashed (and a small key whole, whatever COUNT says)
pub(crate) async fn elements(mgr: &mut RedisConn, key: &[u8], ty: &str, limit: usize, max_bytes: i64) -> AppResult<Vec<RV>> {
    let (w, mut out, mut size) = (width(ty), Vec::new(), 0i64);
    let mut cursor = 0u64;
    let mut from = String::from("-");
    while out.len() / w < limit && size <= max_bytes {
        let want = PAGE.min(limit - out.len() / w);
        let start = (out.len() / w) as i64;
        let page: Vec<RV> = match ty {
            "hash" | "set" => {
                let (next, items): (u64, Vec<RV>) = redis::cmd(if ty == "hash" { "HSCAN" } else { "SSCAN" }).arg(key).arg(cursor).arg("COUNT").arg(want).query_async(mgr).await.map_err(err)?;
                cursor = next;
                items
            }
            "list" => redis::cmd("LRANGE").arg(key).arg(start).arg(start + want as i64 - 1).query_async(mgr).await.map_err(err)?,
            "zset" => redis::cmd("ZRANGE").arg(key).arg(start).arg(start + want as i64 - 1).arg("WITHSCORES").query_async(mgr).await.map_err(err)?,
            "stream" => redis::cmd("XRANGE").arg(key).arg(&from).arg("+").arg("COUNT").arg(want).query_async(mgr).await.map_err(err)?,
            _ => vec![],
        };
        let got = page.len() / w;
        size += page.iter().map(bytes).sum::<i64>();
        if ty == "stream" {
            let last = page.last().and_then(|e| if let RV::Array(p) = e { p.first().map(text_of) } else { None });
            match last.as_deref().and_then(next_id) {
                Some(id) => from = id,
                None => cursor = u64::MAX,
            }
        }
        out.extend(page);
        // The scan came round, or a window came back short: the key's end
        let ended = match ty {
            "hash" | "set" => cursor == 0,
            "stream" => got < want || cursor == u64::MAX,
            _ => got < want,
        };
        if ended {
            break;
        }
    }
    out.truncate(limit * w);
    Ok(out)
}

/// Go to DDL: the commands that recreate the key, PAGE elements per command. Read in pages, and only the first
/// DDL_MAX_ELEMENTS elements or READ_MAX_BYTES of a bigger key: the first lines then say so, and that the commands recreate a
/// part of it. A string over READ_MAX_BYTES isn't read: a cut value would be another value
pub async fn key_ddl(m: &RedisConn, key: &str) -> AppResult<String> {
    let mut mgr = m.clone();
    let k = key.as_bytes();
    let ty = key_type(&mut mgr, k).await?;
    let qk = quote_arg(key);
    let q = |v: &RV| quote_arg(&text_of(v));
    // Short comment lines (the TUI's DDL view doesn't wrap): what is missing, the limit, what to do instead
    let limit = format!("# Go to DDL reads at most {DDL_MAX_ELEMENTS} elements and {} of a key.\n# Copy the whole key with DUMP / RESTORE.", mb(READ_MAX_BYTES));
    let mut lines = Vec::new();
    match (ty.as_str(), counted(&ty)) {
        ("none", _) => return Err(AppError::Msg(format!("Key not found: {key}"))),
        ("string", _) => {
            let n: i64 = redis::cmd("STRLEN").arg(k).query_async(&mut mgr).await.map_err(err)?;
            if n > READ_MAX_BYTES {
                lines.push(format!("# {qk} is a string of {}: not read.\n{limit}", mb(n)));
            } else {
                let v: RV = redis::cmd("GET").arg(k).query_async(&mut mgr).await.map_err(err)?;
                lines.push(format!("SET {qk} {}", q(&v)));
            }
        }
        (_, Some((count, what))) if ty != "stream" => {
            let n = element_count(m, count, k).await?.max(0) as usize;
            let w = width(&ty);
            let xs = elements(&mut mgr, k, &ty, DDL_MAX_ELEMENTS, READ_MAX_BYTES).await?;
            if xs.len() / w < n {
                lines.push(format!("# Only the first {} of {n} {what}: this recreates a part of the key.\n{limit}", xs.len() / w));
            }
            let cmd = match ty.as_str() {
                "hash" => "HSET",
                "list" => "RPUSH",
                "set" => "SADD",
                _ => "ZADD",
            };
            for page in xs.chunks(PAGE * w) {
                let args: Vec<String> = match ty.as_str() {
                    "zset" => page.chunks(2).map(|c| format!("{} {}", c.get(1).map(text_of).unwrap_or_default(), q(&c[0]))).collect(),
                    _ => page.iter().map(q).collect(),
                };
                lines.push(format!("{cmd} {qk} {}", args.join(" ")));
            }
        }
        (other, _) => lines.push(format!("# {other} key: use DUMP / RESTORE")),
    }
    let ttl: i64 = redis::cmd("PTTL").arg(k).query_async(&mut mgr).await.map_err(err)?;
    if ttl > 0 {
        lines.push(format!("PEXPIRE {qk} {ttl}"));
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redis_read::VALUE_MAX;

    #[test]
    fn next_stream_id() {
        assert_eq!(next_id("1700000000000-3").as_deref(), Some("1700000000000-4"));
        assert_eq!(next_id(&format!("5-{}", u64::MAX)).as_deref(), Some("6-0"));
        assert_eq!(next_id("nope"), None);
    }

    /// The commands the server gets on the test's keys from now on (MONITOR, on a connection of its own): each as its words
    async fn monitor() -> std::sync::Arc<std::sync::Mutex<Vec<Vec<String>>>> {
        use futures::StreamExt;
        let addr = crate::testenv::var("QURRY_TEST_REDIS").unwrap();
        let mon = redis::Client::open(format!("redis://{addr}/")).unwrap().get_async_monitor().await.unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let out = seen.clone();
        tokio::spawn(async move {
            let mut lines = mon.into_on_message::<String>();
            while let Some(l) = lines.next().await {
                if l.contains("qurry:paged:") {
                    out.lock().unwrap().push(l.split('"').skip(1).step_by(2).map(String::from).collect());
                }
            }
        });
        seen
    }

    /// #269: the browser and Go to DDL never read a big key with one command. A 1 MB string is previewed with GETRANGE (no GET)
    /// until Load whole value; a hash, list, set, sorted set and stream of 12,000 elements are read in pages (no HGETALL, SMEMBERS,
    /// or LRANGE / ZRANGE / XRANGE of more than a page), the same elements a whole read gives; Go to DDL of them reads the first
    /// 10,000 and says so, and of a string over 4 MB nothing. Own qurry:paged:* keys in db13.
    /// QURRY_TEST_REDIS=127.0.0.1:6379 cargo test -p qurry-core paged_ -- --ignored
    #[tokio::test]
    #[ignore]
    async fn paged_reads_never_take_a_key_whole() {
        let Some((st, m)) = crate::redis_read::tests::state("db13").await else { return };
        let mut c = m.clone();
        let keys = ["qurry:paged:str", "qurry:paged:big", "qurry:paged:h", "qurry:paged:l", "qurry:paged:s", "qurry:paged:z", "qurry:paged:x", "qurry:paged:small"];
        let _: () = redis::cmd("DEL").arg(&keys[..]).query_async(&mut c).await.unwrap();
        let fill = "redis.call('SET', KEYS[1], string.rep('s', 1048576)) redis.call('SET', KEYS[2], string.rep('b', 5242880)) \
            for i = 1, 12000 do redis.call('HSET', KEYS[3], 'f' .. i, 'v' .. i) redis.call('RPUSH', KEYS[4], 'e' .. i) redis.call('SADD', KEYS[5], 'm' .. i) \
            redis.call('ZADD', KEYS[6], i, 'm' .. i) redis.call('XADD', KEYS[7], i .. '-1', 'n', i) end \
            redis.call('ZADD', KEYS[8], 1.5, 'a b', 2, 'c') redis.call('PEXPIRE', KEYS[8], 600000) return 1";
        let _: () = redis::cmd("EVAL").arg(fill).arg(keys.len()).arg(&keys[..]).query_async(&mut c).await.unwrap();
        let key = |k: &str, limit: usize, whole: bool| st.redis_key("rd::db13".into(), k.to_string(), Some(limit), whole);
        let seen = monitor().await;
        let ran = |cmd: &str| seen.lock().unwrap().iter().filter(|c| c[0].eq_ignore_ascii_case(cmd)).cloned().collect::<Vec<_>>();

        // A string: its first VALUE_MAX bytes and its size; whole only when asked
        let d = key(keys[0], 1000, false).await.unwrap();
        assert!(d.truncated && d.length == 1 << 20 && d.value.as_str().unwrap().len() == VALUE_MAX);
        let _: () = redis::cmd("PING").query_async(&mut c).await.unwrap();
        assert!(ran("GET").is_empty(), "no GET for the preview");
        let d = key(keys[0], 1000, true).await.unwrap();
        assert!(!d.truncated && d.value.as_str().unwrap().len() == 1 << 20);

        // Collections: the first 1,000, then more, in the key's order where it has one
        for (k, first) in [(keys[2], None), (keys[3], Some("e1")), (keys[4], None), (keys[5], Some("m1")), (keys[6], Some("1-1"))] {
            let d = key(k, 1000, false).await.unwrap();
            let v = d.value.as_array().unwrap();
            assert!(d.truncated && d.length == 12000 && v.len() == 1000, "{k}: {} of {}", v.len(), d.length);
            if let Some(f) = first {
                let head = if v[0].is_array() { v[0][0].clone() } else { v[0].clone() };
                assert_eq!(head, f, "{k}");
            }
            let d = key(k, 20000, false).await.unwrap();
            let all = d.value.as_array().unwrap();
            let mut names: Vec<String> = all.iter().map(|x| if x.is_array() { x[0].to_string() } else { x.to_string() }).collect();
            names.sort();
            names.dedup();
            assert!(!d.truncated && names.len() == 12000, "{k}: {} distinct of {}", names.len(), all.len());
        }
        let last = key(keys[6], 20000, false).await.unwrap();
        assert_eq!(last.value[11999], serde_json::json!(["12000-1", { "n": "12000" }]));

        // Go to DDL: the first 10,000 with the note, PAGE elements per command; a small key whole, as before
        let ddl = |k: &str| st.object_ddl("rd::db13".into(), "db13".into(), k.to_string(), "key".into());
        let h = ddl(keys[2]).await.unwrap();
        let limit = "# Go to DDL reads at most 10000 elements and 4.0 MB of a key.\n# Copy the whole key with DUMP / RESTORE.";
        let lines: Vec<&str> = h.lines().collect();
        assert_eq!(lines[..3].join("\n"), format!("# Only the first 10000 of 12000 fields: this recreates a part of the key.\n{limit}"));
        assert!(lines.len() >= 23 && lines[3..].iter().all(|l| l.starts_with("HSET qurry:paged:h ")), "{} lines", lines.len());
        assert_eq!(lines[3..].iter().map(|l| l.split(' ').count() - 2).sum::<usize>(), 20000, "10,000 fields and their values");
        let l = ddl(keys[3]).await.unwrap();
        assert!(l.lines().nth(3).unwrap().starts_with("RPUSH qurry:paged:l e1 e2 e3 "), "{}", &l[..300]);
        assert_eq!(l.lines().count(), 23);
        assert!(ddl(keys[4]).await.unwrap().lines().nth(3).unwrap().starts_with("SADD qurry:paged:s "));
        assert!(ddl(keys[5]).await.unwrap().lines().nth(3).unwrap().starts_with("ZADD qurry:paged:z 1 m1 2 m2 "));
        assert_eq!(ddl(keys[1]).await.unwrap(), format!("# qurry:paged:big is a string of 5.0 MB: not read.\n{limit}"));
        let small = ddl(keys[7]).await.unwrap();
        assert!(small.starts_with("ZADD qurry:paged:small 1.5 \"a b\" 2 c\nPEXPIRE qurry:paged:small "), "{small}");
        assert_eq!(ddl(keys[6]).await.unwrap(), "# stream key: use DUMP / RESTORE");

        // What the server saw: nothing that reads a key whole (the one GET is Load whole value's), every window and scan a page
        // at most
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!((ran("HGETALL").len(), ran("SMEMBERS").len(), ran("GET").len(), ran("GETRANGE").len()), (0, 0, 1, 1));
        assert_eq!(ran("GETRANGE")[0][2..], ["0".to_string(), (VALUE_MAX - 1).to_string()]);
        for cmd in ["LRANGE", "ZRANGE"] {
            let windows = ran(cmd);
            assert!(windows.len() > 20 && windows.iter().all(|c| c[3].parse::<i64>().unwrap() - c[2].parse::<i64>().unwrap() < PAGE as i64), "{cmd}: {}", windows.len());
        }
        for cmd in ["HSCAN", "SSCAN", "XRANGE"] {
            let pages = ran(cmd);
            assert!(pages.len() > 20 && pages.iter().all(|c| c.last().unwrap().parse::<usize>().unwrap() <= PAGE), "{cmd}: {}", pages.len());
        }
        let _: () = redis::cmd("DEL").arg(&keys[..]).query_async(&mut c).await.unwrap();
    }
}
