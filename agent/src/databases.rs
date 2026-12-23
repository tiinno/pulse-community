mod endpoint;

use crate::Collector;
use endpoint::Endpoint;
use redis::{IntoConnectionInfo, RedisConnectionInfo};
use std::{fmt::Write, io};
use tokio::task::JoinSet;
use tokio_postgres::{Config, NoTls};

pub fn start(collectors: &mut Vec<Collector>, network: bool) -> io::Result<()> {
    let pg = Endpoint::postgres(network)?;
    let redis = Endpoint::redis(network)?;
    if let Some(pg) = pg {
        let mut config = Config::new();
        config
            .host(pg.host)
            .port(pg.port)
            .user(pg.user.as_deref().unwrap_or("pulse_monitor"))
            .dbname(pg.database.as_deref().unwrap_or("postgres"))
            .options("-c default_transaction_read_only=on -c statement_timeout=3000")
            .application_name("tiinno-pulse");
        if let Some(password) = pg.password {
            config.password(password);
        }
        collectors.push(Collector::start("postgres", 5, move || {
            postgres(config.clone())
        }));
    }
    if let Some(redis) = redis {
        let mut settings = RedisConnectionInfo::default().set_skip_set_lib_name();
        if let Some(user) = redis.user {
            settings = settings.set_username(user);
        }
        if let Some(password) = redis.password {
            settings = settings.set_password(password);
        }
        let addr = (redis.host, redis.port)
            .into_connection_info()
            .map_err(io::Error::other)?;
        let client =
            redis::Client::open(addr.set_redis_settings(settings)).map_err(io::Error::other)?;
        collectors.push(Collector::start("redis", 5, move || {
            redis_stats(client.clone())
        }));
    }
    Ok(())
}

const PG_STATS: &str = "SELECT numbackends::bigint, xact_commit, xact_rollback, deadlocks,
    blks_read, blks_hit, pg_catalog.pg_database_size(datid), datname::text,
    pg_catalog.pg_has_role('pg_read_all_stats', 'USAGE')
    FROM pg_catalog.pg_stat_database
    WHERE datname = pg_catalog.current_database()
    AND pg_catalog.current_setting('transaction_read_only') = 'on'";

const ACTIVITY: &str = "SELECT COALESCE(MAX(EXTRACT(EPOCH FROM
    pg_catalog.statement_timestamp() - xact_start)), 0)::float8
    FROM pg_catalog.pg_stat_activity
    WHERE datname = pg_catalog.current_database() AND pid <> pg_catalog.pg_backend_pid()";

async fn postgres(config: Config) -> Option<String> {
    let (client, connection) = config.connect(NoTls).await.ok()?;
    let mut driver = JoinSet::new();
    driver.spawn(connection);
    let row = client.query_one(PG_STATS, &[]).await.ok()?;
    let mut body = String::new();
    let database: &str = row.try_get(7).ok()?;
    let labels = format!("{{datname=\"{}\"}}", crate::escape(database));
    for (index, suffix) in [
        "connections",
        "commits_total",
        "rollbacks_total",
        "deadlocks_total",
        "blocks_read_total",
        "blocks_hit_total",
        "database_size_bytes",
    ]
    .iter()
    .enumerate()
    {
        let value: i64 = row.try_get(index).ok()?;
        metric(
            &mut body,
            "postgres",
            suffix,
            &labels,
            u64::try_from(value).ok()?,
        );
    }
    // PostgreSQL hides other users' xact_start from restricted accounts.
    let duration = if row.try_get::<_, bool>(8).ok()? {
        client
            .query_one(ACTIVITY, &[])
            .await
            .ok()
            .and_then(|row| row.try_get::<_, f64>(0).ok())
    } else {
        None
    };
    metric(
        &mut body,
        "postgres",
        "activity_up",
        &labels,
        u8::from(duration.is_some()),
    );
    if let Some(seconds) = duration {
        metric(
            &mut body,
            "postgres",
            "max_tx_duration_seconds",
            &labels,
            seconds.max(0.0),
        );
    }
    Some(body)
}

async fn redis_stats(client: redis::Client) -> Option<String> {
    let mut conn = client.get_multiplexed_async_connection().await.ok()?;
    let info: String = redis::cmd("INFO")
        .arg("clients")
        .arg("memory")
        .arg("stats")
        .arg("keyspace")
        .query_async(&mut conn)
        .await
        .ok()?;
    parse_info(&info)
}

fn parse_info(info: &str) -> Option<String> {
    let mut body = String::new();
    for (field, suffix) in [
        ("connected_clients", "connected_clients"),
        ("blocked_clients", "blocked_clients"),
        ("used_memory", "memory_used_bytes"),
        ("maxmemory", "memory_max_bytes"),
        ("total_commands_processed", "commands_processed_total"),
        ("keyspace_hits", "keyspace_hits_total"),
        ("keyspace_misses", "keyspace_misses_total"),
        ("evicted_keys", "evicted_keys_total"),
    ] {
        let value = info
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| *key == field)?
            .1
            .parse::<u64>()
            .ok()?;
        metric(&mut body, "redis", suffix, "", value);
    }
    let mut seen = std::collections::HashSet::new();
    for line in info.lines().filter_map(|s| s.strip_prefix("db")) {
        let (id, fields) = line.split_once(':')?;
        let db = id.parse::<u32>().ok()?;
        if !seen.insert(db) {
            return None;
        }
        let keys = fields
            .split(',')
            .find_map(|s| s.strip_prefix("keys="))?
            .parse::<u64>()
            .ok()?;
        if seen.len() == 1 {
            body.push_str("# TYPE tiinno_pulse_redis_db_keys gauge\n");
        }
        writeln!(body, "tiinno_pulse_redis_db_keys{{db=\"db{db}\"}} {keys}").unwrap();
    }
    Some(body)
}

fn metric(
    body: &mut String,
    service: &str,
    suffix: &str,
    labels: &str,
    value: impl std::fmt::Display,
) {
    let kind = if suffix.ends_with("_total") {
        "counter"
    } else {
        "gauge"
    };
    let name = format!("tiinno_pulse_{service}_{suffix}");
    writeln!(body, "# TYPE {name} {kind}\n{name}{labels} {value}").unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_exports_selected_numeric_fields() {
        let sample = "connected_clients:1\r\nblocked_clients:0\r\nused_memory:1024\r\ntotal_commands_processed:30\r\nkeyspace_hits:2\r\nkeyspace_misses:1\r\nevicted_keys:0\r\nother:private\r\n";
        assert!(parse_info(sample).is_none());
        let sample = &format!("{sample}maxmemory:0\r\n");
        let text = parse_info(sample).unwrap();
        assert!(text.contains("redis_memory_max_bytes 0\n"));
        assert!(!text.contains("redis_db_keys"));
        let multi =
            format!("{sample}# Keyspace\r\ndb0:keys=2,expires=0\r\ndb4:keys=9,expires=1\r\n");
        let text = parse_info(&multi).unwrap();
        assert!(text.contains("redis_db_keys{db=\"db4\"} 9\n"));
        assert_eq!(text.matches("# TYPE tiinno_pulse_redis_db_keys").count(), 1);
        assert!(parse_info(&multi.replace("db4", "db0")).is_none());
        assert!(parse_info(&multi.replace("keys=9", "keys=-1")).is_none());
        assert!(text.contains("tiinno_pulse_redis_memory_used_bytes 1024\n"));
        assert!(text.contains("keyspace_hits_total counter\n"));
        assert!(!text.contains("private"));
        assert!(parse_info(&sample.replace("1024", "-1")).is_none());
        assert!(parse_info("").is_none());
    }
}
