//! Which browser answered each site, kept across runs: a site that turned ssoxy's own profile
//! away goes straight to the user's browser next time, without being asked again first.
use crate::browser::Via;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Default)]
pub struct Memory {
    path: Option<PathBuf>,
    hosts: Mutex<BTreeMap<String, Via>>,
}

impl Memory {
    /// What the file at `path` remembers: nothing when it is missing or unreadable.
    pub fn load(path: PathBuf) -> Memory {
        let hosts = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        Memory {
            path: Some(path),
            hosts: Mutex::new(hosts),
        }
    }

    pub fn get(&self, host: &str) -> Option<Via> {
        lock(&self.hosts).get(host).copied()
    }

    /// Notes that `via` answered for `host`. Only the user's browser is written down: ssoxy's
    /// own profile is what every site gets first.
    pub fn note(&self, host: &str, via: Via) {
        let mut hosts = lock(&self.hosts);
        let changed = match via {
            Via::User => hosts.insert(host.to_owned(), via) != Some(via),
            Via::Dedicated => hosts.remove(host).is_some(),
        };
        if changed && let Some(path) = &self.path {
            // Best effort: a memory that fails to save only costs a retry next run.
            let text = serde_json::to_string_pretty(&*hosts).unwrap_or_default();
            let tmp = path.with_extension("tmp");
            let _ = path
                .parent()
                .map(std::fs::create_dir_all)
                .unwrap_or(Ok(()))
                .and_then(|()| std::fs::write(&tmp, text))
                .and_then(|()| std::fs::rename(&tmp, path));
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_the_user_browser_across_runs() {
        let dir =
            std::env::temp_dir().join(format!("ssoxy-webtools-memory-{}", std::process::id()));
        let path = dir.join("browsers.json");
        let m = Memory::load(path.clone());
        m.note("www.google.com", Via::User);
        m.note("example.com", Via::Dedicated);
        assert_eq!(
            Memory::load(path.clone()).get("www.google.com"),
            Some(Via::User)
        );
        assert_eq!(Memory::load(path.clone()).get("example.com"), None);
        m.note("www.google.com", Via::Dedicated);
        assert_eq!(Memory::load(path).get("www.google.com"), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
