//! The installed packages of the machine's package managers, one name each, for the Apps list: pacman, dpkg (what apt
//! installs), rpm (what dnf and zypper install), xbps and apk. A manager that is not installed is skipped. Enter on a
//! package shows what its manager says about it, in a terminal.

use std::process::{Command, Stdio};

/// One manager: the program, the arguments that print the names, the title of the list, and the command that describes
/// one package (`{}` is the name).
struct Pm {
    bin: &'static str,
    list: &'static [&'static str],
    title: &'static str,
    info: &'static str,
    parse: fn(&str) -> Vec<String>,
}

const MANAGERS: [Pm; 5] = [
    Pm { bin: "pacman", list: &["-Qq"], title: "pacman", info: "pacman -Qi {}", parse: lines },
    Pm { bin: "dpkg-query", list: &["-W", "-f=${Package}\\n"], title: "dpkg (apt)", info: "dpkg -s {}", parse: lines },
    Pm { bin: "rpm", list: &["-qa", "--qf", "%{NAME}\\n"], title: "rpm (dnf)", info: "rpm -qi {}", parse: lines },
    Pm { bin: "xbps-query", list: &["-l"], title: "xbps", info: "xbps-query -S {}", parse: xbps },
    Pm { bin: "apk", list: &["info"], title: "apk", info: "apk info -a {}", parse: lines },
];

/// A name that is safe to put into a shell command: what package names are made of, nothing else.
fn safe(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || "@._+-:".contains(c))
}

fn lines(out: &str) -> Vec<String> {
    out.lines().map(str::trim).filter(|n| safe(n)).map(String::from).collect()
}

/// `xbps-query -l`: `ii name-1.2_3 description`; the name is the second word without its version.
fn xbps(out: &str) -> Vec<String> {
    out.lines().filter_map(|l| l.split_whitespace().nth(1)).filter_map(|nv| nv.rsplit_once('-').map(|(n, _)| n)).filter(|n| safe(n)).map(String::from).collect()
}

type Rows = Vec<(&'static str, Vec<(String, String)>)>;

/// How long a list is reused: listing 1500 packages costs ~60 ms of `pacman`, too much to pay on every menu open.
const TTL: std::time::Duration = std::time::Duration::from_secs(120);
static CACHE: std::sync::Mutex<Option<(std::time::Instant, Rows)>> = std::sync::Mutex::new(None);

fn fresh() -> Option<Rows> {
    CACHE.lock().ok()?.as_ref().filter(|(at, _)| at.elapsed() < TTL).map(|(_, r)| r.clone())
}

/// For every manager that is installed and answers: its title and `(name, command)` per package, sorted, each name once.
/// Served from the cache while it is fresh; otherwise listed now.
pub fn installed() -> Rows {
    if let Some(r) = fresh() {
        return r;
    }
    let r = list();
    if let Ok(mut c) = CACHE.lock() {
        *c = Some((std::time::Instant::now(), r.clone()));
    }
    r
}

/// Refill a stale cache in the background (called when the menu opens), so entering Apps does not wait for the managers.
pub fn warm() {
    if fresh().is_none() {
        std::thread::spawn(|| {
            installed();
        });
    }
}

fn list() -> Rows {
    MANAGERS
        .iter()
        .filter_map(|pm| {
            // `timeout`: a database that is locked or slow must not hold the launcher
            let o = Command::new("timeout").arg("5").arg(pm.bin).args(pm.list).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
            if !o.status.success() {
                return None;
            }
            let mut names = (pm.parse)(&String::from_utf8_lossy(&o.stdout));
            names.sort();
            names.dedup();
            let rows: Vec<(String, String)> = names.into_iter().map(|n| (pm.info.replace("{}", &n), n)).map(|(cmd, n)| (n, format!("{cmd} | ${{PAGER:-less}}"))).collect();
            (!rows.is_empty()).then_some((pm.title, rows))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_second_call_comes_from_the_cache() {
        let a = installed();
        assert!(fresh().is_some());
        let t = std::time::Instant::now();
        let b = installed();
        assert_eq!(a, b);
        assert!(t.elapsed() < std::time::Duration::from_millis(30), "cached call took {:?}", t.elapsed());
    }

    #[test]
    fn one_name_per_line_and_nothing_a_shell_could_read() {
        assert_eq!(lines("bash\ngcc-libs\n\nlibstdc++\n$(reboot)\n-rf\nfoo bar\n"), ["bash", "gcc-libs", "libstdc++"]);
    }

    #[test]
    fn xbps_lists_the_name_without_the_version() {
        assert_eq!(xbps("ii bash-5.2.37_1  GNU Bourne Again shell\nii gcc-libs-14.2.1_2 Runtime\n"), ["bash", "gcc-libs"]);
    }

    #[test]
    fn a_missing_manager_is_skipped_and_the_rest_answer() {
        // every title is listed at most once, and nothing is empty
        let got = installed();
        assert!(got.iter().all(|(_, rows)| !rows.is_empty()));
        let mut titles: Vec<_> = got.iter().map(|g| g.0).collect();
        titles.dedup();
        assert_eq!(titles.len(), got.len());
    }
}
