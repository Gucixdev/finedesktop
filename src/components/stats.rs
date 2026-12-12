//! Resource numbers for the bar: swap and every real disk (cpu, ram, gpu, vram are sampled in `widgets`), and the one
//! rule that colours them all: normal below 60 %, the theme's `warn` (yellow) from 60 %, `err` (red) from 90 %.
//! Pure parsing here; the sampler thread in `widgets` calls it, the bar draws the result.

use super::theme::{Rgb, Theme};

/// From this percentage a value turns yellow.
pub const WARN_AT: u32 = 60;
/// From this percentage a value turns red.
pub const HOT_AT: u32 = 90;

/// `normal` below 60 %, `warn` from 60 %, `err` from 90 %.
pub fn level_color(p: u32, normal: Rgb, t: &Theme) -> Rgb {
    if p >= HOT_AT {
        t.err
    } else if p >= WARN_AT {
        t.warn
    } else {
        normal
    }
}

/// Swap used in percent from the text of /proc/meminfo; None when the machine has no swap.
pub fn parse_swap(meminfo: &str) -> Option<u32> {
    let get = |k: &str| meminfo.lines().find(|l| l.starts_with(k))?.split_whitespace().nth(1)?.parse::<u64>().ok();
    let (total, free) = (get("SwapTotal:")?, get("SwapFree:")?);
    (total > 0).then(|| ((total - free.min(total)) * 100 / total) as u32)
}

pub fn read_swap() -> Option<u32> {
    parse_swap(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Disk {
    /// the physical disk the partitions sit on (`sda`, `nvme0n1`); empty = show the mount point
    pub name: String,
    pub mount: String,
    pub total: u64,
    pub free: u64,
}

impl Disk {
    pub fn used_pct(&self) -> u32 {
        (self.total.saturating_sub(self.free.min(self.total)) * 100 / self.total.max(1)) as u32
    }

    /// The disk name (`sda`, `sdb`); without one the mount point: `/` stays `/`, `/data` becomes `data`, `/run/media/x/USB` becomes `USB`.
    pub fn label(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        match self.mount.rsplit('/').find(|s| !s.is_empty()) {
            Some(s) => s.to_string(),
            None => "/".into(),
        }
    }
}

/// /proc/mounts escapes space, tab, newline and backslash as octal (`\040`).
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            out.push(((b[i + 1] - b'0') << 6) | ((b[i + 2] - b'0') << 3) | (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Mount points of the real disks in /proc/mounts: block devices only (no loop, no tmpfs, no bind of a pseudo fs), and a
/// device mounted several times (btrfs subvolumes) counts once, under its shortest mount point. Order of first appearance.
pub fn parse_mounts(text: &str) -> Vec<String> {
    parse_mount_devs(text).into_iter().map(|(_, m)| m).collect()
}

/// `/dev/sda2` -> `sda`, `/dev/nvme0n1p3` -> `nvme0n1`, `/dev/mmcblk0p1` -> `mmcblk0`; device-mapper names stay whole.
pub fn disk_name(dev: &str) -> String {
    let n = dev.strip_prefix("/dev/").unwrap_or(dev);
    if n.starts_with("mapper/") || n.starts_with("dm-") || !n.ends_with(|c: char| c.is_ascii_digit()) {
        return n.to_string();
    }
    let t = n.trim_end_matches(|c: char| c.is_ascii_digit());
    match t.strip_suffix('p') {
        Some(base) if base.ends_with(|c: char| c.is_ascii_digit()) => base.to_string(),
        _ if t.is_empty() || t.ends_with('-') => n.to_string(),
        _ => t.to_string(),
    }
}

/// Like `parse_mounts`, with the device of each entry.
pub fn parse_mount_devs(text: &str) -> Vec<(String, String)> {
    let mut seen: Vec<(String, String)> = Vec::new();
    for l in text.lines() {
        let mut f = l.split_whitespace();
        let (Some(dev), Some(mnt)) = (f.next(), f.next()) else { continue };
        if !dev.starts_with("/dev/") || dev.starts_with("/dev/loop") || dev.starts_with("/dev/zram") {
            continue;
        }
        let mnt = unescape(mnt);
        match seen.iter_mut().find(|(d, _)| d == dev) {
            Some((_, m)) => {
                if mnt.len() < m.len() {
                    *m = mnt;
                }
            }
            None => seen.push((dev.to_string(), mnt)),
        }
    }
    seen
}

/// One entry per physical disk: the partitions of `sda` add up to one `sda`.
pub fn read_disks() -> Vec<Disk> {
    let text = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    group_disks(parse_mount_devs(&text).into_iter().filter_map(|(dev, m)| super::widgets::read_disk(&m).map(|(total, free)| (disk_name(&dev), m, total, free))).collect())
}

fn group_disks(parts: Vec<(String, String, u64, u64)>) -> Vec<Disk> {
    let mut out: Vec<Disk> = Vec::new();
    for (name, mount, total, free) in parts {
        match out.iter_mut().find(|d| d.name == name) {
            Some(d) => {
                d.total += total;
                d.free += free;
            }
            None => out.push(Disk { name, mount, total, free }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_steps_at_60_and_90() {
        let t = Theme::default();
        let n = [1, 2, 3];
        assert_eq!(level_color(0, n, &t), n);
        assert_eq!(level_color(59, n, &t), n);
        assert_eq!(level_color(60, n, &t), t.warn);
        assert_eq!(level_color(89, n, &t), t.warn);
        assert_eq!(level_color(90, n, &t), t.err);
        assert_eq!(level_color(100, n, &t), t.err);
    }

    #[test]
    fn swap_percent_and_no_swap() {
        assert_eq!(parse_swap("SwapTotal: 1000 kB\nSwapFree: 250 kB\n"), Some(75));
        assert_eq!(parse_swap("SwapTotal: 0 kB\nSwapFree: 0 kB\n"), None);
        assert_eq!(parse_swap("MemTotal: 1 kB\n"), None);
    }

    #[test]
    fn many_disks_one_entry_per_device() {
        let m = "proc /proc proc rw 0 0\n/dev/sda2 / btrfs rw 0 0\n/dev/sda2 /home btrfs rw 0 0\n/dev/sda1 /boot vfat rw 0 0\n/dev/loop3 /snap/x squashfs ro 0 0\ntmpfs /tmp tmpfs rw 0 0\n/dev/sdb1 /data btrfs rw 0 0\n/dev/sda2 /srv btrfs rw 0 0\n/dev/sdc1 /run/media/me/My\\040USB vfat rw 0 0\n";
        assert_eq!(parse_mounts(m), vec!["/", "/boot", "/data", "/run/media/me/My USB"]);
    }

    #[test]
    fn partitions_become_one_disk_named_like_the_device() {
        assert_eq!(disk_name("/dev/sda2"), "sda");
        assert_eq!(disk_name("/dev/sdb"), "sdb");
        assert_eq!(disk_name("/dev/nvme0n1p3"), "nvme0n1");
        assert_eq!(disk_name("/dev/mmcblk0p1"), "mmcblk0");
        assert_eq!(disk_name("/dev/mapper/vg1"), "mapper/vg1");
        assert_eq!(disk_name("/dev/dm-0"), "dm-0");
        let g = group_disks(vec![("sda".into(), "/".into(), 100, 40), ("sda".into(), "/boot".into(), 10, 5), ("sdb".into(), "/data".into(), 200, 100)]);
        assert_eq!(g.len(), 2);
        assert_eq!((g[0].label(), g[0].total, g[0].free, g[0].used_pct()), ("sda".to_string(), 110, 45, 59));
        assert_eq!(g[1].label(), "sdb");
    }

    #[test]
    fn disk_labels_and_percent() {
        let d = |m: &str| Disk { name: String::new(), mount: m.into(), total: 200, free: 50 };
        assert_eq!(d("/").label(), "/");
        assert_eq!(d("/data").label(), "data");
        assert_eq!(d("/run/media/me/My USB").label(), "My USB");
        assert_eq!(d("/").used_pct(), 75);
    }
}
