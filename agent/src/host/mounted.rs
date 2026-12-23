use super::{Capacity, render};
use std::{fs, io};

struct Cpu {
    total: u64,
    idle: u64,
}

impl Cpu {
    fn parse(stat: &str) -> Option<Self> {
        let mut fields = stat.lines().next()?.split_ascii_whitespace();
        if fields.next()? != "cpu" {
            return None;
        }
        // guest and guest_nice are already counted in user and nice.
        let mut ticks = [0u64; 8];
        for value in &mut ticks {
            *value = fields.next()?.parse().ok()?;
        }
        Some(Self {
            total: ticks.into_iter().try_fold(0u64, u64::checked_add)?,
            idle: ticks[3].checked_add(ticks[4])?,
        })
    }

    fn usage(&self, old: &Self) -> Option<f32> {
        let total = self.total.checked_sub(old.total)?;
        let idle = self.idle.checked_sub(old.idle)?;
        if total == 0 {
            return None;
        }
        Some(100.0 * total.checked_sub(idle)? as f32 / total as f32)
    }
}

fn memory(text: &str) -> Option<Capacity> {
    let bytes = |key: &str| {
        let mut fields = text
            .lines()
            .find_map(|line| line.strip_prefix(key))?
            .split_ascii_whitespace();
        let kb = fields.next()?.parse::<u64>().ok()?;
        if fields.next()? != "kB" {
            return None;
        }
        kb.checked_mul(1024)
    };
    Some(Capacity {
        total: bytes("MemTotal:")?,
        available: bytes("MemAvailable:")?,
    })
}

fn cpu() -> io::Result<Cpu> {
    Cpu::parse(&fs::read_to_string("/host/stat")?)
        .ok_or_else(|| io::Error::other("Invalid host CPU counters"))
}

pub(super) fn sampler() -> io::Result<Box<dyn FnMut() -> Option<String> + Send>> {
    let mut prev = cpu()?;
    fs::metadata("/host/meminfo")?;
    fs::metadata("/host/disk")?;
    Ok(Box::new(move || {
        let now = cpu().ok()?;
        let usage = now.usage(&prev);
        prev = now;
        let ram = memory(&fs::read_to_string("/host/meminfo").ok()?)?;
        let disk = fs2::statvfs("/host/disk").ok()?;
        render(
            usage?,
            ram,
            Capacity {
                total: disk.total_space(),
                available: disk.available_space(),
            },
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_guest_once_and_iowait_as_idle() {
        let old = Cpu::parse("cpu 10 0 10 60 0 0 0 0 4 0").unwrap();
        let new = Cpu::parse("cpu 15 0 15 65 5 0 0 0 8 0").unwrap();
        assert_eq!(new.usage(&old), Some(50.0));
        assert_eq!(old.usage(&new), None);
        assert_eq!(old.usage(&old), None);
        assert!(Cpu::parse("cpu0 1 2").is_none());
    }

    #[test]
    fn reads_available_not_free() {
        let m = memory("MemTotal: 100 kB\nMemFree: 1 kB\nMemAvailable: 50 kB").unwrap();
        assert_eq!((m.total, m.available), (102400, 51200));
        assert!(memory("MemTotal: 1 kB").is_none());
    }
}
