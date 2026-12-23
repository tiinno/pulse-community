//! Alloy stores whole seconds. Reconcile only the imported second against Loki.
use super::*;
use std::collections::HashMap;

#[derive(serde::Deserialize)]
struct Page {
    status: String,
    data: Data,
}
#[derive(serde::Deserialize)]
struct Data {
    result: Vec<Stream>,
}
#[derive(serde::Deserialize)]
struct Stream {
    stream: BTreeMap<String, String>,
    values: Vec<[String; 2]>,
}

async fn query(addr: &str, name: &str, start: i64, end: i64) -> Result<Vec<Stream>, Error> {
    if !valid_name(name) {
        return Err("Invalid log target".into());
    }
    let path = format!(
        "/loki/api/v1/query_range?query=%7Bcontainer%3D%22{name}%22%7D&start={start}&end={end}&direction=forward&limit=5000"
    );
    let socket = TcpStream::connect(addr).await?;
    let (mut client, connection) = http1::handshake(TokioIo::new(socket)).await?;
    let mut drivers = JoinSet::new();
    drivers.spawn(connection);
    let response = client
        .send_request(
            Request::get(path)
                .header("host", addr)
                .body(Empty::<Bytes>::new())?,
        )
        .await?;
    if response.status() != 200 {
        return Err("Loki boundary unavailable".into());
    }
    let body = Limited::new(response.into_body(), 8 * 1024 * 1024)
        .collect()
        .await?
        .to_bytes();
    let page: Page = serde_json::from_slice(&body)?;
    if page.status != "success" {
        return Err("Incomplete Loki query".into());
    }
    Ok(page.data.result)
}

// Count occurrences so two identical messages at one timestamp remain two events.
type Counts = HashMap<(String, String, String), usize>;

fn subtract(streams: &mut Vec<Value>, mut seen: Counts) -> u64 {
    let mut left = 0;
    streams.retain_mut(|stream| {
        let labels = stream["stream"].to_string();
        let rows = stream["values"].as_array_mut().expect("decoded rows");
        rows.retain(|row| {
            let key = (
                labels.clone(),
                row[0].as_str().unwrap().into(),
                row[1].as_str().unwrap().into(),
            );
            if let Some(n) = seen.get_mut(&key)
                && *n > 0
            {
                *n -= 1;
                return false;
            }
            true
        });
        left += rows.len() as u64;
        !rows.is_empty()
    });
    left
}

pub(super) async fn remaining(
    addr: &str,
    name: &str,
    streams: &mut Vec<Value>,
) -> Result<u64, Error> {
    let (mut first, mut last) = (i64::MAX, 0);
    for stream in streams.iter() {
        for row in stream["values"].as_array().ok_or("Missing rows")? {
            let ts: i64 = row[0].as_str().ok_or("Missing timestamp")?.parse()?;
            first = first.min(ts);
            last = last.max(ts);
        }
    }
    if first <= 0 || last.saturating_sub(first) > 60_000_000_000 {
        return Err("Invalid boundary timestamp range".into());
    }
    let mut ranges = vec![(first, last.checked_add(1).ok_or("Timestamp overflow")?)];
    let mut seen = Counts::new();
    let mut bytes = 0;
    for _ in 0..31 {
        let Some((start, end)) = ranges.pop() else {
            break;
        };
        let page = query(addr, name, start, end).await?;
        if page.iter().map(|s| s.values.len()).sum::<usize>() >= 5000 {
            if end - start == 1 {
                return Err("Ambiguous Loki boundary".into());
            }
            let mid = start + (end - start) / 2;
            ranges.extend([(start, mid), (mid, end)]);
            continue;
        }
        for mut stream in page {
            for label in ["detected_level", "service_name", "__stream_shard__"] {
                stream.stream.remove(label);
            }
            let labels = serde_json::to_string(&stream.stream)?;
            for [ts, line] in stream.values {
                bytes += labels.len() + ts.len() + line.len();
                if bytes > 16 * 1024 * 1024 || seen.len() >= 65536 {
                    return Err("Boundary too large".into());
                }
                *seen.entry((labels.clone(), ts, line)).or_default() += 1;
            }
        }
    }
    if !ranges.is_empty() {
        return Err("Too many Loki pages".into());
    }
    Ok(subtract(streams, seen))
}

#[test]
fn keep_unseen_occurrences_and_distinct_streams() {
    let mut streams = vec![
        json!({"stream":{"container":"a"},"values":[["1","same"],["1","same"],["2","next"]]}),
        json!({"stream":{"container":"b"},"values":[["1","same"]]}),
    ];
    let seen = Counts::from([(
        (streams[0]["stream"].to_string(), "1".into(), "same".into()),
        1,
    )]);
    assert_eq!(subtract(&mut streams, seen), 3);
    assert_eq!(streams[0]["values"], json!([["1", "same"], ["2", "next"]]));
}
