//! Read Docker position files from a read-only Alloy snapshot.
//! Accept only the two discovery labels left by its labelkeep stage.
use super::{IMPORT, now, valid_id, valid_name};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
};

type Positions = BTreeMap<String, (String, i64)>;

pub(super) fn load() -> io::Result<Positions> {
    let mut positions = Positions::new();
    if super::policy().groups.is_empty() {
        return Ok(positions);
    }
    match fs::symlink_metadata(IMPORT) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(positions),
        Ok(m)
            if m.is_dir()
                && crate::read_only_mount(&fs::read_to_string("/proc/self/mountinfo")?, IMPORT)
                    .is_some() => {}
        _ => return Err(io::Error::other("Expected read-only Alloy snapshot")),
    }
    for group in super::policy().groups {
        let dir = format!("{IMPORT}/loki.source.docker.{group}");
        if !fs::symlink_metadata(&dir)?.is_dir() {
            return Err(invalid());
        }
        let mut text = String::new();
        crate::open_regular(format!("{dir}/positions.yml"))?
            .take(1048577)
            .read_to_string(&mut text)?;
        if text.len() > 1048576 {
            return Err(invalid());
        }
        parse(&text, &mut positions)?;
    }
    Ok(positions)
}

fn invalid() -> io::Error {
    io::Error::other("Invalid Alloy Docker checkpoint")
}

fn parse(text: &str, positions: &mut Positions) -> io::Result<()> {
    let mut lines = text.trim().lines();
    match lines.next() {
        Some("positions: {}") if lines.next().is_none() => return Ok(()),
        Some("positions:") if lines.clone().next().is_some() => {}
        _ => return Err(invalid()),
    }
    while let Some(path) = lines.next() {
        let id = path
            .trim()
            .strip_prefix("? path: cursor-")
            .filter(|s| valid_id(s))
            .ok_or_else(invalid)?;
        let prefix = format!(
            "labels: '{{__meta_docker_container_id=\"{id}\", __meta_docker_container_name=\"/"
        );
        let name = lines
            .next()
            .and_then(|s| s.trim().strip_prefix(&prefix))
            .and_then(|s| s.strip_suffix("\"}'"))
            .filter(|s| valid_name(s))
            .ok_or_else(invalid)?;
        let ts = lines
            .next()
            .and_then(|s| s.trim().strip_prefix(": \""))
            .and_then(|s| s.strip_suffix('"'))
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|s| *s > 0 && *s <= now())
            .ok_or_else(invalid)?;
        let entry = positions.entry(id.into()).or_insert((name.into(), ts));
        if entry.0 != name {
            return Err(invalid());
        }
        entry.1 = entry.1.min(ts);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_identity_and_keeps_earliest_cursor() {
        let id = "a".repeat(64);
        let data = format!(
            "positions:\n  ? path: cursor-{id}\n    labels: '{{__meta_docker_container_id=\"{id}\", __meta_docker_container_name=\"/demo\"}}'\n  : \"101\""
        );
        let mut result = Positions::new();
        parse(&data, &mut result).unwrap();
        parse(&data.replace("101", "99"), &mut result).unwrap();
        assert_eq!(result[&id], ("demo".into(), 99));
        for bad in [
            "",
            "positions:",
            &data.replace("demo", "other"),
            &data.replacen(&id, "bad", 1),
            &data.replace("101", "oops"),
        ] {
            assert!(parse(bad, &mut result).is_err())
        }
    }
}
