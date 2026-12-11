//! The log, read so that a tick costs what changed and not the size of the file (ADR 0059).
//!
//! The first read takes the newest [`READ_CAP`] bytes of each of the two files (the log keeps
//! between 4 and 8 MiB, so a log that ssoxy wrote is read whole; a bigger one is a file somebody
//! moved or joined, and its oldest lines are left unread, which the Log tab says). After that a
//! tick reads only the bytes appended since, and a file that was rotated, truncated or replaced is
//! read again from the start. Nothing here draws or keeps a cookie: the lines are turned into
//! [`Event`]s, which hold what the tabs show.
use crate::data::{DETAIL_LINES, Event};
use serde_json::Value;
use ssoxy_core::log::{self, Timestamp};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

/// How much of each of the two files is read at most: the size at which ssoxy sets the log aside,
/// and a line more.
pub const READ_CAP: u64 = log::MAX_BYTES + 64 * 1024;

/// How many bytes of a file identify it between two reads.
const PRINT: u64 = 32;

/// How many lines are kept at most. A log that ssoxy wrote has far fewer (it is set aside at 4 MiB);
/// this is for one that grows another way while the dashboard is open, which would otherwise grow
/// its memory with it.
pub const MAX_EVENTS: usize = 100_000;

pub type Stamp = Option<(u64, SystemTime)>;

pub fn stamp(path: &Path) -> Stamp {
    let m = std::fs::metadata(path).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// What the loader keeps of the log between ticks.
#[derive(Default)]
pub struct Cache {
    older: Stamp,
    main: Stamp,
    /// Where the next read of the log starts: just after the last line read.
    pos: u64,
    /// The bytes the first read of the log started at, and those just before `pos`: if they are
    /// not what the file has there, it is not the file that was read.
    first_print: Vec<u8>,
    last_print: Vec<u8>,
    start: u64,
    /// The lines, newest first.
    events: Arc<Vec<Arc<Event>>>,
    unreadable: usize,
    /// The bytes of the files that were not read, for being older than [`READ_CAP`] allows.
    cut: u64,
    /// The next line's place in the order of the files.
    seq: u64,
    primed: bool,
    /// How many lines are kept at most; 0 is [`MAX_EVENTS`].
    max: usize,
    /// Every byte read from the log files so far, for the test that a tick costs little.
    pub bytes_read: u64,
}

/// What a read of the log gives.
pub struct Log {
    pub events: Arc<Vec<Arc<Event>>>,
    pub unreadable: usize,
    pub cut: u64,
    /// Whether the lines changed since the read before.
    pub changed: bool,
}

impl Cache {
    /// A cache that keeps `max` lines at most.
    #[cfg(test)]
    pub fn capped(max: usize) -> Cache {
        Cache {
            max,
            ..Cache::default()
        }
    }

    /// The log at `path` and its older half, read again only as far as they changed.
    pub fn read(&mut self, path: &Path) -> Log {
        let older = stamp(&log::older(path));
        let main = stamp(path);
        // The stamp (length and time of change) says a file did not change when it was replaced by
        // one of the same length within the clock's step, which on Windows is coarse: the few bytes
        // that identify the file are read again every tick as well. They are not counted in
        // `bytes_read`, which counts what is parsed.
        let same = !self.primed || main.is_none() || self.looks_the_same(path);
        let changed = !self.primed || !same || (older, main) != (self.older, self.main);
        if changed && !self.append(path, older, main) {
            self.full(path);
        }
        self.older = older;
        self.main = main;
        self.primed = true;
        Log {
            events: self.events.clone(),
            unreadable: self.unreadable,
            cut: self.cut,
            changed,
        }
    }

    /// Takes in the lines appended to a log that is the one read before, and says whether it was.
    fn append(&mut self, path: &Path, older: Stamp, main: Stamp) -> bool {
        let (Some((len, _)), true) = (main, self.primed && older == self.older) else {
            return false;
        };
        let Ok(mut file) = File::open(path) else {
            return false;
        };
        let fresh = len.saturating_sub(self.pos);
        if len < self.pos || fresh > READ_CAP || !self.same_file(&mut file) {
            return false;
        }
        let mut bytes = vec![0; fresh as usize];
        if file.seek(SeekFrom::Start(self.pos)).is_err() || file.read_exact(&mut bytes).is_err() {
            return false;
        }
        self.bytes_read += fresh;
        let mut found = Vec::new();
        let used = parse(
            &bytes,
            true,
            DETAIL_LINES,
            &mut self.seq,
            &mut self.unreadable,
            &mut found,
        );
        self.pos += used as u64;
        self.last_print = print_before(&mut file, self.pos);
        self.merge(found);
        true
    }

    /// Whether the log at `path` still has the bytes it had where the read began and where it ended.
    fn looks_the_same(&self, path: &Path) -> bool {
        File::open(path).is_ok_and(|mut file| self.same_file(&mut file))
    }

    /// Whether the file is the one that was read: what it has where the read began, and just
    /// before where it ended, is what it had.
    fn same_file(&self, file: &mut File) -> bool {
        print_at(file, self.start) == self.first_print
            && print_before(file, self.pos) == self.last_print
    }

    /// Reads both files again from the newest [`READ_CAP`] bytes of each.
    fn full(&mut self, path: &Path) {
        *self = Cache {
            bytes_read: self.bytes_read,
            max: self.max,
            ..Cache::default()
        };
        let mut found = Vec::new();
        // The log first, so that the older half knows how many lines have their text already.
        for (file, is_log) in [(path.to_owned(), true), (log::older(path), false)] {
            let Ok(mut f) = File::open(&file) else {
                continue;
            };
            let len = f.metadata().map_or(0, |m| m.len());
            // Cut at a line: when the first byte kept does not follow a line break, the line it is
            // in began in the part that was left.
            let mut start = len.saturating_sub(READ_CAP);
            let mut skip = false;
            if start > 0 {
                self.cut += start;
                skip = print_at(&mut f, start - 1).first() != Some(&b'\n');
            }
            let mut bytes = vec![0; (len - start) as usize];
            if f.seek(SeekFrom::Start(start)).is_err() || f.read_exact(&mut bytes).is_err() {
                continue;
            }
            self.bytes_read += bytes.len() as u64;
            let mut from = 0;
            if skip {
                from = bytes
                    .iter()
                    .position(|b| *b == b'\n')
                    .map_or(bytes.len(), |i| i + 1);
                start += from as u64;
                self.cut += from as u64;
            }
            let budget = (DETAIL_LINES + DETAIL_SLACK).saturating_sub(found.len());
            let mut seq = if is_log { LOG_SEQ } else { 0 };
            let used = parse(
                &bytes[from..],
                is_log,
                budget,
                &mut seq,
                &mut self.unreadable,
                &mut found,
            );
            if is_log {
                self.seq = seq;
                self.start = start;
                self.pos = start + used as u64;
                self.first_print = print_at(&mut f, start);
                self.last_print = print_before(&mut f, self.pos);
            }
        }
        self.merge(found);
    }

    /// Puts `found` (the lines read, in the order of the files) among the lines, newest first. The
    /// log is written when a command ends, with the time it began, so a line can belong in the
    /// middle.
    fn merge(&mut self, mut found: Vec<Event>) {
        if found.is_empty() {
            return;
        }
        let new = found.len();
        let key = |e: &Event| (e.at.unwrap_or(Timestamp::MIN), e.seq);
        found.sort_by_key(|e| std::cmp::Reverse(key(e)));
        // Only the newest lines keep their text: the ones that have it now are the newest.
        let mut merged: Vec<Arc<Event>> = Vec::with_capacity(self.events.len() + new);
        let mut old = self.events.iter().peekable();
        for e in found {
            while old.peek().is_some_and(|o| key(o) > key(&e)) {
                merged.extend(old.next().cloned());
            }
            merged.push(Arc::new(e));
        }
        merged.extend(old.cloned());
        // The oldest go: the lines are newest first.
        merged.truncate(match self.max {
            0 => MAX_EVENTS,
            n => n,
        });
        let mut texts = 0;
        for e in &mut merged {
            if e.text.is_empty() {
                continue;
            }
            texts += 1;
            if texts > DETAIL_LINES {
                *e = Arc::new(Event {
                    text: String::new(),
                    ..Event::clone(e)
                });
            }
        }
        self.events = Arc::new(merged);
    }
}

/// Up to [`PRINT`] bytes of `file` from `at`.
fn print_at(file: &mut File, at: u64) -> Vec<u8> {
    let mut bytes = vec![0; PRINT as usize];
    if file.seek(SeekFrom::Start(at)).is_err() {
        return Vec::new();
    }
    let mut n = 0;
    while n < bytes.len() {
        match file.read(&mut bytes[n..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    bytes.truncate(n);
    bytes
}

/// The [`PRINT`] bytes of `file` that end at `pos`.
fn print_before(file: &mut File, pos: u64) -> Vec<u8> {
    print_at(file, pos.saturating_sub(PRINT))
        .into_iter()
        .take(pos.min(PRINT) as usize)
        .collect()
}

/// Turns the lines of `bytes` into events (the last `detail_lines` of them with their text), counting what is not a JSON object, and says how many bytes it used. A last line with no
/// line break is used when `unfinished` and it reads: the writer may be in the middle of it.
fn parse(
    bytes: &[u8],
    unfinished: bool,
    detail_lines: usize,
    seq: &mut u64,
    unreadable: &mut usize,
    out: &mut Vec<Event>,
) -> usize {
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at..].iter().position(|b| *b == b'\n') {
            Some(i) => {
                lines.push((at, at + i));
                at += i + 1;
            }
            None => {
                lines.push((at, bytes.len()));
                at = bytes.len();
            }
        }
    }
    let ends_at_break = bytes.last() == Some(&b'\n');
    let count = lines.len();
    let mut used = 0;
    for (n, (from, to)) in lines.into_iter().enumerate() {
        let line = bytes[from..to].trim_ascii();
        let last_unfinished = n + 1 == count && !ends_at_break && unfinished;
        if line.is_empty() {
            used = to + usize::from(to < bytes.len());
            continue;
        }
        match serde_json::from_slice::<Value>(line) {
            Ok(v) if v.is_object() => {
                // The lines that may be among the newest keep their text.
                let detail = count - n <= detail_lines;
                let mut e = Event::of(&v, detail);
                e.seq = *seq;
                *seq += 1;
                out.push(e);
            }
            // A line the writer has not finished is read when it has.
            _ if last_unfinished => return used,
            _ => *unreadable += 1,
        }
        used = to + usize::from(to < bytes.len());
    }
    used
}

/// Where the numbers of the lines of the log begin: past those of the older half.
const LOG_SEQ: u64 = 1 << 40;

/// How many lines more than [`DETAIL_LINES`] get their text when read, for the ones that sort
/// among the newest though they were written late.
const DETAIL_SLACK: usize = 1000;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn line(at: &str, host: &str) -> String {
        format!(
            r#"{{"event":"run","at":"2026-12-10T{at}Z","command":"run","host":"{host}","outcome":"done"}}"#
        )
    }

    fn append(path: &Path, text: &str) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    fn hosts(log: &Log) -> Vec<String> {
        log.events.iter().map(|e| e.host.clone()).collect()
    }

    #[test]
    fn a_tick_reads_what_was_appended_and_nothing_when_nothing_was() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        append(
            &path,
            &format!("{}\n{}\n", line("11:00:00", "a"), line("11:00:01", "b")),
        );
        let mut cache = Cache::default();
        let log = cache.read(&path);
        assert_eq!(hosts(&log), ["b", "a"]);
        let first = cache.bytes_read;
        assert!(log.changed && first > 0);
        // Nothing appended: nothing read.
        let log = cache.read(&path);
        assert!(!log.changed && cache.bytes_read == first);
        // One line appended: only its bytes are read, and it goes in front.
        let added = format!("{}\n", line("11:00:02", "c"));
        append(&path, &added);
        let log = cache.read(&path);
        assert_eq!(hosts(&log), ["c", "b", "a"]);
        assert_eq!(cache.bytes_read, first + added.len() as u64);
    }

    #[test]
    fn a_log_that_keeps_growing_keeps_only_the_newest_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        let mut cache = Cache::capped(5);
        for i in 0..12 {
            append(
                &path,
                &format!("{}\n", line(&format!("11:00:{i:02}"), &format!("h{i}"))),
            );
            let log = cache.read(&path);
            assert!(log.events.len() <= 5);
        }
        let log = cache.read(&path);
        assert_eq!(hosts(&log), ["h11", "h10", "h9", "h8", "h7"]);
        // The cap holds across a read from the start too.
        append(&path, "\n");
        std::fs::write(&path, &std::fs::read(&path).unwrap()[40..]).unwrap();
        assert!(cache.read(&path).events.len() <= 5);
        // The cap a log gets without asking is the one of the constant.
        assert_eq!(Cache::default().max, 0);
    }

    #[test]
    fn a_line_written_late_with_an_older_time_goes_where_its_time_puts_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        append(
            &path,
            &format!("{}\n{}\n", line("11:00:00", "a"), line("11:00:05", "b")),
        );
        let mut cache = Cache::default();
        cache.read(&path);
        // A command that began at 11:00:02 ends now, and its line says when it began.
        append(&path, &format!("{}\n", line("11:00:02", "late")));
        assert_eq!(hosts(&cache.read(&path)), ["b", "late", "a"]);
        // The same lines read from scratch come out the same.
        assert_eq!(hosts(&Cache::default().read(&path)), ["b", "late", "a"]);
    }

    #[test]
    fn a_line_the_writer_has_not_finished_is_read_when_it_has() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        let whole = line("11:00:01", "b");
        let (head, tail) = whole.split_at(30);
        append(&path, &format!("{}\n{head}", line("11:00:00", "a")));
        let mut cache = Cache::default();
        let log = cache.read(&path);
        assert_eq!(hosts(&log), ["a"]);
        assert_eq!(
            log.unreadable, 0,
            "an unfinished line is not an unreadable one"
        );
        append(&path, &format!("{tail}\n"));
        let log = cache.read(&path);
        assert_eq!(hosts(&log), ["b", "a"]);
        assert_eq!(log.unreadable, 0);
        // A last line with no line break that reads is a line, as it always was.
        append(&path, &line("11:00:02", "c"));
        assert_eq!(hosts(&cache.read(&path)), ["c", "b", "a"]);
        assert_eq!(hosts(&Cache::default().read(&path)), ["c", "b", "a"]);
    }

    #[test]
    fn a_rotated_truncated_or_replaced_log_is_read_again_from_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        append(
            &path,
            &format!("{}\n{}\n", line("11:00:00", "a"), line("11:00:01", "b")),
        );
        let mut cache = Cache::default();
        cache.read(&path);
        // Rotated: the log became the older half, and a new one began.
        std::fs::rename(&path, log::older(&path)).unwrap();
        append(&path, &format!("{}\n", line("11:00:02", "c")));
        assert_eq!(hosts(&cache.read(&path)), ["c", "b", "a"]);
        // Truncated and written again with other lines, longer than the ones before.
        std::fs::write(
            &path,
            format!("{}\n{}\n", line("11:00:09", "x"), line("11:00:10", "y")),
        )
        .unwrap();
        assert_eq!(hosts(&cache.read(&path)), ["y", "x", "b", "a"]);
        // Replaced by a file of the same size with other lines, and the same time of change: the
        // length and the time say nothing happened, as on a clock with a coarse step.
        let stamp = std::fs::metadata(&path).unwrap().modified().unwrap();
        let before = std::fs::metadata(&path).unwrap().len();
        let same = format!("{}\n{}\n", line("11:00:11", "p"), line("11:00:12", "q"));
        std::fs::write(&path, &same).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), before);
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), stamp);
        assert_eq!(hosts(&cache.read(&path)), ["q", "p", "b", "a"]);
        // Gone.
        std::fs::remove_file(&path).unwrap();
        assert_eq!(hosts(&cache.read(&path)), ["b", "a"]);
    }

    #[test]
    fn lines_that_are_not_objects_are_counted_and_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        append(
            &path,
            &format!(
                "{}\nnot json\n[1]\n\n{}\n",
                line("11:00:00", "a"),
                line("11:00:01", "b")
            ),
        );
        let mut cache = Cache::default();
        let log = cache.read(&path);
        assert_eq!(
            (hosts(&log), log.unreadable),
            (vec!["b".into(), "a".into()], 2)
        );
        append(&path, "{broken\n");
        assert_eq!(cache.read(&path).unreadable, 3);
    }

    #[test]
    fn only_the_newest_lines_keep_their_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        let n = DETAIL_LINES + 50;
        let text: String = (0..n)
            .map(|i| {
                format!(
                    "{}\n",
                    line(
                        &format!("{:02}:{:02}:{:02}", i / 3600, i / 60 % 60, i % 60),
                        &format!("h{i}")
                    )
                )
            })
            .collect();
        append(&path, &text);
        let mut cache = Cache::default();
        let with_text = |log: &Log| log.events.iter().filter(|e| !e.text.is_empty()).count();
        let log = cache.read(&path);
        assert_eq!(with_text(&log), DETAIL_LINES);
        assert!(!log.events[0].text.is_empty() && log.events[n - 1].text.is_empty());
        // New lines arrive: the ones that fall out of the newest lose their text.
        append(
            &path,
            &format!("{}\n{}\n", line("23:00:00", "n1"), line("23:00:01", "n2")),
        );
        let log = cache.read(&path);
        assert_eq!(with_text(&log), DETAIL_LINES);
        assert!(!log.events[0].text.is_empty() && log.events[DETAIL_LINES].text.is_empty());
    }

    /// The cost of a tick is bounded by what changed, not by the size of the log: a log far past
    /// what ssoxy keeps is read from its end, and a tick after that reads only what was appended.
    #[test]
    fn a_log_of_fifty_megabytes_is_read_from_its_end_and_a_tick_reads_only_what_was_added() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        let one = format!("{}\n", line("11:00:00", "www.example.com"));
        let lines = 50 * 1024 * 1024 / one.len();
        std::fs::write(&path, one.repeat(lines)).unwrap();
        let size = std::fs::metadata(&path).unwrap().len();
        let mut cache = Cache::default();
        let log = cache.read(&path);
        assert!(
            cache.bytes_read <= READ_CAP,
            "{} bytes read",
            cache.bytes_read
        );
        // What was left is all but the cap, and the part of the line the cap began in.
        assert!((size - READ_CAP..size - READ_CAP + one.len() as u64).contains(&log.cut));
        assert!(log.events.len() as u64 * one.len() as u64 <= READ_CAP);
        assert!(log.events.len() > 10_000, "{} lines", log.events.len());
        let read = cache.bytes_read;
        for _ in 0..10 {
            cache.read(&path);
        }
        assert_eq!(
            cache.bytes_read, read,
            "a tick with nothing new reads nothing"
        );
        append(&path, &one);
        let log = cache.read(&path);
        assert_eq!(cache.bytes_read, read + one.len() as u64);
        assert!(log.events.len() as u64 * one.len() as u64 <= READ_CAP + one.len() as u64);
    }

    #[test]
    fn the_lines_come_out_in_the_order_the_log_command_gives_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.jsonl");
        // The fixture, with lines of one second and one with no time at all.
        let text = format!(
            "{}{}\n{}\n{}\n",
            crate::data::tests::LOG,
            line("11:58:00", "tie1"),
            line("11:58:00", "tie2"),
            r#"{"event":"run","command":"run","host":"no-time","outcome":"done"}"#
        );
        std::fs::write(&path, text).unwrap();
        let mut ours = hosts(&Cache::default().read(&path));
        let mut theirs: Vec<String> = log::view::read(
            &path,
            &log::view::Filter {
                limit: 0,
                ..Default::default()
            },
        )
        .entries
        .iter()
        .map(|v| crate::data::Event::of(v, false).host)
        .collect();
        // The command lists the oldest first: the dashboard, the newest.
        theirs.reverse();
        ours.truncate(theirs.len());
        assert_eq!(ours, theirs);
    }
}
