//! Write-stability detection and debouncing for watch sessions (SPEC module
//! A/B): a file is handed to Lightroom only once its size and modification
//! time have stopped changing, so a half-copied RAW is never imported.
//!
//! Pure logic with an injected clock and `stat` function, driven by a tick
//! every [`TICK`]; see `session.rs` for the I/O side.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// How often the session loop polls pending files.
pub const TICK: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// A file is ready once size and mtime have not changed for this long.
    pub stable_for: Duration,
    /// Folder must be quiet (no new events) this long before a flush.
    /// SPEC: 800–1500 ms.
    pub quiet_for: Duration,
    /// Under a steady stream of events (tethering, a long copy), still flush
    /// files that have been ready for this long.
    pub max_wait: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            stable_for: Duration::from_millis(800),
            quiet_for: Duration::from_millis(800),
            max_wait: Duration::from_secs(3),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStat {
    pub len: u64,
    pub modified: Option<SystemTime>,
}

pub fn stat(path: &Path) -> Option<FileStat> {
    let m = std::fs::metadata(path).ok()?;
    m.is_file().then(|| FileStat { len: m.len(), modified: m.modified().ok() })
}

#[derive(Debug)]
struct Pending {
    last: Option<FileStat>,
    changed_at: Instant,
    ready_since: Option<Instant>,
}

#[derive(Debug)]
pub struct Tracker {
    timing: Timing,
    pending: BTreeMap<PathBuf, Pending>,
    /// Files already handed over, with the stat they had: a later event with
    /// the same stat (e.g. a metadata touch) is not sent again.
    sent: HashMap<PathBuf, FileStat>,
    last_event: Option<Instant>,
}

impl Tracker {
    pub fn new(timing: Timing) -> Self {
        Tracker { timing, pending: BTreeMap::new(), sent: Default::default(), last_event: None }
    }

    /// Paths from a file-system event (already filtered to supported images).
    pub fn touch(&mut self, path: PathBuf, now: Instant) {
        self.last_event = Some(now);
        let p = self.pending.entry(path).or_insert(Pending { last: None, changed_at: now, ready_since: None });
        // Any event restarts the stability clock.
        p.changed_at = now;
        p.ready_since = None;
    }

    /// Mark files the initial scan already sent, so their events are ignored
    /// until they really change.
    pub fn mark_sent(&mut self, path: PathBuf, stat: FileStat) {
        self.sent.insert(path, stat);
    }

    /// A sync of this file failed: allow it to be sent again.
    pub fn unsend(&mut self, path: &Path) {
        self.sent.remove(path);
    }

    pub fn forget(&mut self, path: &Path) {
        self.pending.remove(path);
        self.sent.remove(path);
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Poll every pending file; returns the files to sync now (sorted).
    pub fn tick(&mut self, now: Instant, stat: impl Fn(&Path) -> Option<FileStat>) -> Vec<PathBuf> {
        let t = self.timing;
        let mut gone = Vec::new();
        for (path, p) in self.pending.iter_mut() {
            match stat(path) {
                None => gone.push(path.clone()),
                Some(s) => {
                    if p.last != Some(s) {
                        p.last = Some(s);
                        p.changed_at = now;
                        p.ready_since = None;
                    } else if s.len > 0 && p.ready_since.is_none() && now.duration_since(p.changed_at) >= t.stable_for {
                        p.ready_since = Some(now);
                    }
                }
            }
        }
        for path in gone {
            // Deleted or renamed away before it settled (e.g. a temp file).
            self.pending.remove(&path);
        }

        let quiet = self.last_event.map(|e| now.duration_since(e) >= t.quiet_for).unwrap_or(true);
        let overdue = self
            .pending
            .values()
            .filter_map(|p| p.ready_since)
            .any(|r| now.duration_since(r) >= t.max_wait);
        if !quiet && !overdue {
            return Vec::new();
        }

        let ready: Vec<PathBuf> = self
            .pending
            .iter()
            .filter(|(_, p)| p.ready_since.is_some())
            .map(|(path, _)| path.clone())
            .collect();
        let mut out = Vec::new();
        for path in ready {
            let p = self.pending.remove(&path).expect("present");
            let s = p.last.expect("ready files have a stat");
            if self.sent.get(&path) == Some(&s) {
                continue; // unchanged since we last sent it
            }
            self.sent.insert(path.clone(), s);
            out.push(path);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashSet;

    struct Fs(RefCell<HashMap<PathBuf, FileStat>>);
    impl Fs {
        fn new() -> Self {
            Fs(RefCell::new(HashMap::new()))
        }
        fn set(&self, p: &str, len: u64) {
            self.0.borrow_mut().insert(PathBuf::from(p), FileStat { len, modified: None });
        }
        fn rm(&self, p: &str) {
            self.0.borrow_mut().remove(Path::new(p));
        }
        fn stat(&self) -> impl Fn(&Path) -> Option<FileStat> + '_ {
            |p| self.0.borrow().get(p).copied()
        }
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Run ticks every 200 ms from `from` to `to` (inclusive), collecting output.
    fn run(tr: &mut Tracker, fs: &Fs, t0: Instant, from: u64, to: u64) -> Vec<(u64, PathBuf)> {
        let mut out = Vec::new();
        let mut t = from;
        while t <= to {
            for p in tr.tick(t0 + ms(t), fs.stat()) {
                out.push((t, p));
            }
            t += 200;
        }
        out
    }

    #[test]
    fn a_finished_copy_is_flushed_within_about_a_second() {
        let fs = Fs::new();
        let mut tr = Tracker::new(Timing::default());
        let t0 = Instant::now();
        fs.set("/w/a.jpg", 1000);
        tr.touch("/w/a.jpg".into(), t0);
        let out = run(&mut tr, &fs, t0, 0, 3000);
        assert_eq!(out.len(), 1);
        assert!(out[0].0 <= 1200, "flushed at {} ms", out[0].0);
    }

    #[test]
    fn a_growing_file_waits_until_it_stops_growing() {
        let fs = Fs::new();
        let mut tr = Tracker::new(Timing::default());
        let t0 = Instant::now();
        tr.touch("/w/big.ARW".into(), t0);
        let mut flushed_at = None;
        for step in 0..30u64 {
            let t = step * 200;
            if t <= 2000 {
                fs.set("/w/big.ARW", 1 + t * 1000); // still being written
            }
            if !tr.tick(t0 + ms(t), fs.stat()).is_empty() {
                flushed_at = Some(t);
                break;
            }
        }
        let at = flushed_at.expect("flushed once stable");
        assert!(at >= 2800, "must not flush while growing (flushed at {at})");
    }

    #[test]
    fn empty_and_vanished_files_are_never_sent() {
        let fs = Fs::new();
        let mut tr = Tracker::new(Timing::default());
        let t0 = Instant::now();
        fs.set("/w/zero.jpg", 0);
        fs.set("/w/temp.jpg", 10);
        tr.touch("/w/zero.jpg".into(), t0);
        tr.touch("/w/temp.jpg".into(), t0);
        fs.rm("/w/temp.jpg");
        assert!(run(&mut tr, &fs, t0, 0, 4000).is_empty());
        assert_eq!(tr.pending_count(), 1, "zero-byte file stays pending, temp file dropped");
    }

    #[test]
    fn a_burst_is_sent_as_one_batch_after_the_folder_goes_quiet() {
        let fs = Fs::new();
        let mut tr = Tracker::new(Timing::default());
        let t0 = Instant::now();
        let mut out = Vec::new();
        for i in 0..5u64 {
            let p = format!("/w/{i}.jpg");
            fs.set(&p, 10);
            tr.touch(p.into(), t0 + ms(i * 200));
            out.extend(tr.tick(t0 + ms(i * 200), fs.stat()));
        }
        assert!(out.is_empty());
        let rest = run(&mut tr, &fs, t0, 1000, 3000);
        let times: HashSet<u64> = rest.iter().map(|(t, _)| *t).collect();
        assert_eq!(rest.len(), 5);
        assert_eq!(times.len(), 1, "one flush for the whole burst");
    }

    #[test]
    fn a_steady_stream_still_flushes_after_max_wait() {
        let fs = Fs::new();
        let mut tr = Tracker::new(Timing::default());
        let t0 = Instant::now();
        fs.set("/w/first.jpg", 10);
        tr.touch("/w/first.jpg".into(), t0);
        let mut first_at = None;
        for step in 0..40u64 {
            let t = step * 200;
            // a new file every 400 ms keeps the folder from going quiet
            if step % 2 == 0 {
                let p = format!("/w/n{step}.jpg");
                fs.set(&p, 10);
                tr.touch(p.into(), t0 + ms(t));
            }
            if tr.tick(t0 + ms(t), fs.stat()).iter().any(|p| p == Path::new("/w/first.jpg")) {
                first_at = Some(t);
                break;
            }
        }
        let at = first_at.expect("flushed despite constant events");
        assert!((3000..=4400).contains(&at), "flushed at {at}");
    }

    #[test]
    fn unchanged_files_are_not_sent_twice_but_changed_ones_are() {
        let fs = Fs::new();
        let mut tr = Tracker::new(Timing::default());
        let t0 = Instant::now();
        fs.set("/w/a.jpg", 10);
        tr.mark_sent("/w/a.jpg".into(), FileStat { len: 10, modified: None });
        tr.touch("/w/a.jpg".into(), t0);
        assert!(run(&mut tr, &fs, t0, 0, 3000).is_empty(), "same stat as the initial scan");

        fs.set("/w/a.jpg", 20);
        tr.touch("/w/a.jpg".into(), t0 + ms(4000));
        assert_eq!(run(&mut tr, &fs, t0, 4000, 7000).len(), 1, "rewritten file is sent again");
    }
}
