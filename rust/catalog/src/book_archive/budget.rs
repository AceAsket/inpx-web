//! Snapshot taken *after* obtaining the large-decoder permit. Counters are
//! advisory, so leave a reserve for the rest of the server and kernel pages.
use super::*;

pub(super) fn available_kib() -> usize {
    #[cfg(target_os = "linux")]
    if let Some(bytes) = linux::available() {
        return (bytes.saturating_sub(48 << 20) / 1024).min(LARGE_DECODER_KIB as u64) as usize;
    }
    LARGE_DECODER_KIB
}

#[cfg(any(test, target_os = "linux"))]
mod linux {
    use super::*;
    #[derive(Debug)]
    struct Headroom {
        host_total: u64,
        ram: u64,
        swap: u64,
        combined: u64,
    }
    impl Headroom {
        fn bytes(&self) -> u64 {
            self.ram.saturating_add(self.swap).min(self.combined)
        }
        fn constrain(&mut self, dir: &Path, v2: bool) {
            let count = |file: &str| {
                fs::read_to_string(dir.join(file))
                    .ok()?
                    .trim()
                    .parse::<u64>()
                    .ok()
            };
            let left = |max: &str, used: &str| -> Option<u64> {
                Some(count(max)?.saturating_sub(count(used)?))
            };
            let (limit, current) = if v2 {
                ("memory.max", "memory.current")
            } else {
                ("memory.limit_in_bytes", "memory.usage_in_bytes")
            };
            if let Some(max) = count(limit) {
                let stat = fs::read_to_string(dir.join("memory.stat")).unwrap_or_default();
                let inactive = field(
                    &stat,
                    if v2 {
                        "inactive_file"
                    } else {
                        "total_inactive_file"
                    },
                )
                .unwrap_or(0);
                let used = count(current).unwrap_or(max).saturating_sub(inactive);
                self.ram = self.ram.min(max.saturating_sub(used));
                if !v2 {
                    // A v1 root without swap accounting commonly exposes a
                    // page-aligned LONG_MAX. It must not cancel host SwapFree
                    // or a child cgroup's explicit memsw allowance.
                    if let Some(free) =
                        left("memory.memsw.limit_in_bytes", "memory.memsw.usage_in_bytes")
                    {
                        self.combined = self.combined.min(free.saturating_add(inactive));
                    } else if max <= self.host_total {
                        self.combined = self.combined.min(self.ram);
                    }
                }
            }
            if v2 {
                if let Some(free) = left("memory.swap.max", "memory.swap.current") {
                    self.swap = self.swap.min(free);
                } else if fs::read_to_string(dir.join("memory.swap.max"))
                    .is_ok_and(|s| s.trim() != "max")
                {
                    self.swap = 0;
                }
            }
        }
    }
    fn field(s: &str, name: &str) -> Option<u64> {
        s.lines().find_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            if fields.next()? == name {
                fields.next()?.parse().ok()
            } else {
                None
            }
        })
    }
    #[cfg(target_os = "linux")]
    pub(super) fn available() -> Option<u64> {
        let info = fs::read_to_string("/proc/meminfo").ok()?;
        let mut budget = Headroom {
            host_total: field(&info, "MemTotal:").map_or(1 << 60, |kib| kib.saturating_mul(1024)),
            ram: field(&info, "MemAvailable:").or_else(|| field(&info, "MemFree:"))? * 1024,
            swap: field(&info, "SwapFree:").unwrap_or(0) * 1024,
            combined: u64::MAX,
        };
        let groups = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        for (root, v2) in [("/sys/fs/cgroup", true), ("/sys/fs/cgroup/memory", false)] {
            let root = Path::new(root);
            let name = if v2 {
                "cgroup.controllers"
            } else {
                "memory.limit_in_bytes"
            };
            if !root.join(name).exists() {
                continue;
            }
            let mut dir = root.to_owned();
            if let Some(group) = groups.lines().find_map(|line| {
                let mut parts = line.splitn(3, ':');
                parts.next()?;
                let controllers = parts.next()?;
                let found = if v2 {
                    controllers.is_empty()
                } else {
                    controllers.split(',').any(|s| s == "memory")
                };
                found.then(|| parts.next()).flatten()
            }) {
                for part in Path::new(group).components() {
                    if let std::path::Component::Normal(s) = part {
                        dir.push(s);
                    }
                }
            }
            loop {
                budget.constrain(&dir, v2);
                if dir == root || !dir.pop() {
                    break;
                }
            }
        }
        Some(budget.bytes())
    }
    #[test]
    fn v1_without_swap_accounting_distinguishes_real_limits_from_unlimited_roots() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path();
        let mut b = Headroom {
            host_total: 1024,
            ram: 400,
            swap: 512,
            combined: u64::MAX,
        };
        fs::write(dir.join("memory.usage_in_bytes"), "90").unwrap();
        for limit in ["9223372036854771712", "2048"] {
            fs::write(dir.join("memory.limit_in_bytes"), limit).unwrap();
            b.constrain(dir, false);
            assert_eq!(b.bytes(), 912);
        }
        fs::write(dir.join("memory.limit_in_bytes"), "256").unwrap();
        b.constrain(dir, false);
        assert_eq!(b.bytes(), 166);
    }

    #[test]
    fn host_swap_and_memsw_are_caps() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path();
        let set = |name: &str, n: &str| fs::write(dir.join(name), n).unwrap();
        set("memory.max", "256");
        set("memory.current", "90");
        set("memory.swap.max", "max");
        let mut b = Headroom {
            host_total: 1024,
            ram: 1000,
            swap: 0,
            combined: u64::MAX,
        };
        b.constrain(dir, true);
        assert_eq!(b.bytes(), 166);
        b.swap = 150;
        set("memory.swap.max", "80");
        set("memory.swap.current", "30");
        b.constrain(dir, true);
        assert_eq!(b.bytes(), 216);
        set("memory.limit_in_bytes", "256");
        set("memory.usage_in_bytes", "90");
        set("memory.memsw.limit_in_bytes", "300");
        set("memory.memsw.usage_in_bytes", "130");
        b.constrain(dir, false);
        assert_eq!(b.bytes(), 170);
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("memory.limit_in_bytes"),
            "9223372036854771712",
        )
        .unwrap();
        fs::write(root.path().join("memory.usage_in_bytes"), "800").unwrap();
        b.constrain(root.path(), false);
        assert_eq!(b.bytes(), 170);
    }
}
