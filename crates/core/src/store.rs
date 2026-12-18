//! Persistence: the usage history (JSONL) and per-account snapshots (JSON).
//!
//! Every path is supplied by the caller; this module does not know where
//! `%LOCALAPPDATA%` is. Nothing written here contains a token or an account
//! identifier beyond the config id the user chose.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::model::{AccountState, Reading};
use crate::normalize::clamp_unit;
use crate::pace::{Prior, MIN_TRAILING_SECS, TRAILING_TARGET_SECS};
use crate::time::{self, EpochSecs};

/// Samples older than this are dropped by [`History::prune`].
pub const RETENTION_SECS: i64 = 8 * time::DAY;
/// Two reset times closer than this are the same window (providers that
/// derive the reset from "seconds remaining" wobble by a few seconds).
pub const SAME_WINDOW_TOLERANCE_SECS: i64 = 30 * time::MINUTE;
/// An unchanged value is not sampled again within this time.
pub const MIN_UNCHANGED_GAP_SECS: i64 = 5 * time::MINUTE;
/// A sample dated more than this after "now" is from a wrong clock and is
/// dropped by [`History::prune`].
pub const FUTURE_TOLERANCE_SECS: i64 = 5 * time::MINUTE;

/// A failure reading or writing a store file.
#[derive(Debug)]
pub enum StoreError {
    Io(io::Error),
    /// The file exists but is not what it should be.
    Format(String),
}

impl core::fmt::Display for StoreError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            StoreError::Io(e) => write!(f, "io: {e}"),
            StoreError::Format(m) => write!(f, "format: {m}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        StoreError::Io(e)
    }
}

/// Write `bytes` to `path` so that a reader sees either the old file or the
/// new one, never a half-written one: the data goes to a temporary file in
/// the same directory, which is then renamed over the target. Missing parent
/// directories are created. The data is not fsynced; everything stored here
/// can be fetched again.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_checked(path, bytes, || Ok(()))
}

/// Validate the target after staging the bytes, immediately before each rename.
pub(crate) fn atomic_write_checked(
    path: &Path,
    bytes: &[u8],
    check: impl Fn() -> io::Result<()>,
) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir)?;
        }
    }
    let tmp = temp_path(path);
    let written = fs::File::create(&tmp).and_then(|mut f| f.write_all(bytes));
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    // On Windows the rename fails while another process holds the target
    // open without delete sharing; that is momentary, so try a few times.
    let mut attempt = 0;
    loop {
        if let Err(e) = check() {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 3 && e.kind() == io::ErrorKind::PermissionDenied => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
        }
    }
}

/// `name.ext` -> `name.ext.<pid>.tmp`, next to the target. The process id
/// keeps two burndeck processes (rail and statusline helper) apart.
fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    path.with_file_name(name)
}

/// Serialise `value` as pretty JSON and write it with [`atomic_write`].
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), StoreError> {
    let mut bytes =
        serde_json::to_vec_pretty(value).map_err(|e| StoreError::Format(e.to_string()))?;
    bytes.push(b'\n');
    atomic_write(path, &bytes)?;
    Ok(())
}

/// Read a JSON file. `Ok(None)` when the file does not exist. A leading
/// UTF-8 byte-order mark is ignored. An empty or damaged file is
/// [`StoreError::Format`].
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, StoreError> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    serde_json::from_slice(body)
        .map(Some)
        .map_err(|e| StoreError::Format(e.to_string()))
}

/// Save one account's snapshot (atomic).
pub fn save_state(path: &Path, state: &AccountState) -> Result<(), StoreError> {
    write_json_atomic(path, state)
}

/// Load one account's snapshot. `Ok(None)` when there is none yet;
/// `Err` when the file cannot be read or is not a snapshot (empty, torn,
/// written by a newer build in a shape this one cannot read). Use this
/// where the reason matters (`burndeck doctor`); the rail uses
/// [`load_state_or_new`].
pub fn load_state(path: &Path) -> Result<Option<AccountState>, StoreError> {
    read_json(path)
}

/// Load one account's snapshot, or start a new one.
///
/// Never fails: a missing, unreadable or damaged file, and a file that
/// holds another account's id, all give `AccountState::new(id)`. Everything
/// in a snapshot can be fetched again, so losing it costs one poll.
pub fn load_state_or_new(path: &Path, id: &str) -> AccountState {
    match load_state(path) {
        Ok(Some(state)) if state.id == id => state,
        _ => AccountState::new(id),
    }
}

/// Save a single reading (atomic). This is the file the Claude statusline
/// helper writes and the official Claude collector reads.
pub fn save_reading(path: &Path, reading: &Reading) -> Result<(), StoreError> {
    write_json_atomic(path, reading)
}

/// Load a single reading. `Ok(None)` when the file does not exist.
pub fn load_reading(path: &Path) -> Result<Option<Reading>, StoreError> {
    read_json(path)
}

/// File name for an account's snapshot: `<id>.json`, with every character
/// outside `[A-Za-z0-9_-]` replaced by `_`. Valid config ids pass unchanged.
pub fn state_file_name(id: &str) -> String {
    let safe: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{safe}.json")
}

/// One observation of an account's primary long window.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// When the value was true (`Reading::as_of`).
    pub t: EpochSecs,
    /// Fraction used, `0.0..=1.0`. JSON key `u`.
    #[serde(rename = "u")]
    pub used: f64,
    /// The window's reset time, which identifies the window. JSON key `r`.
    #[serde(rename = "r", default)]
    pub resets_at: Option<EpochSecs>,
}

impl Sample {
    /// The sample a reading contributes: its primary long window, if that
    /// window has a usage number. `primary_scope` is the account's
    /// `primary_scope` setting, so that the history follows the same window
    /// the ring shows.
    pub fn from_reading(reading: &Reading, primary_scope: Option<&str>) -> Option<Sample> {
        let long = reading.long(primary_scope)?;
        Some(Sample {
            t: reading.as_of,
            used: long.used?,
            resets_at: long.resets_at,
        })
    }
}

#[derive(Serialize)]
struct LineOut<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    fingerprint: Option<u64>,
    #[serde(flatten)]
    sample: &'a Sample,
}

#[derive(Deserialize)]
struct LineIn {
    id: String,
    #[serde(default)]
    fingerprint: Option<u64>,
    #[serde(flatten)]
    sample: Sample,
}

/// Usage samples per account, oldest first.
///
/// On disk this is one JSONL file, one sample per line:
/// `{"id":"claude-b","t":1797484800,"u":0.38,"r":1797585600}`.
/// Typical use: [`History::load`] at start, then after each fetch
/// [`History::record_reading`] and, if it returned a sample,
/// [`append_sample`]; once a day [`History::prune`] and [`History::save`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct History {
    by_account: BTreeMap<String, Vec<Sample>>,
    fingerprints: BTreeMap<String, u64>,
}

impl History {
    pub fn new() -> Self {
        History::default()
    }

    /// Start a new series if an alias has changed identity, including
    /// legacy samples with no provable origin. Returns the number removed.
    pub fn bind(&mut self, id: &str, fingerprint: u64) -> usize {
        if self.fingerprints.insert(id.to_owned(), fingerprint) == Some(fingerprint) {
            return 0;
        }
        self.by_account.remove(id).map_or(0, |v| v.len())
    }

    /// Samples of one account, oldest first. Empty for an unknown id.
    pub fn samples(&self, id: &str) -> &[Sample] {
        self.by_account.get(id).map_or(&[], Vec::as_slice)
    }

    /// Ids that have at least one sample.
    pub fn account_ids(&self) -> impl Iterator<Item = &str> {
        self.by_account.keys().map(String::as_str)
    }

    /// Total number of samples.
    pub fn len(&self) -> usize {
        self.by_account.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Add a sample in memory, keeping the list ordered by time. Samples
    /// may arrive out of order (a sample dated in the future by a wrong
    /// clock does not block later ones). Returns `false`, storing nothing,
    /// when
    /// - `used` is not a finite number,
    /// - the account already has a sample for the same instant, or
    /// - nothing changed (same usage, same reset) within
    ///   [`MIN_UNCHANGED_GAP_SECS`] of the sample just before it.
    pub fn record(&mut self, id: &str, sample: Sample) -> bool {
        let Some(used) = clamp_unit(sample.used) else {
            return false;
        };
        let sample = Sample { used, ..sample };
        let list = self.by_account.entry(id.to_string()).or_default();
        let at = list.partition_point(|s| s.t < sample.t);
        if list.get(at).is_some_and(|s| s.t == sample.t) {
            return false;
        }
        if let Some(previous) = at.checked_sub(1).map(|i| &list[i]) {
            let unchanged = (sample.used - previous.used).abs() < 1e-9
                && sample.resets_at == previous.resets_at;
            if unchanged && sample.t.saturating_sub(previous.t) < MIN_UNCHANGED_GAP_SECS {
                return false;
            }
        }
        list.insert(at, sample);
        true
    }

    /// [`Sample::from_reading`] + [`History::record`]. Returns the sample
    /// that was stored, which the caller then appends to the file.
    pub fn record_reading(
        &mut self,
        id: &str,
        reading: &Reading,
        primary_scope: Option<&str>,
    ) -> Option<Sample> {
        let sample = Sample::from_reading(reading, primary_scope)?;
        self.record(id, sample).then_some(sample)
    }

    /// Apply the same age bounds as pruning before admitting a new reading.
    pub fn record_recent(
        &mut self,
        id: &str,
        reading: &Reading,
        scope: Option<&str>,
        now: EpochSecs,
    ) -> Option<Sample> {
        if !(now.saturating_sub(RETENTION_SECS)..=now.saturating_add(FUTURE_TOLERANCE_SECS))
            .contains(&reading.as_of)
        {
            return None;
        }
        self.record_reading(id, reading, scope)
    }

    /// Drop samples older than [`RETENTION_SECS`] and samples dated more
    /// than [`FUTURE_TOLERANCE_SECS`] after `now` (taken while the clock was
    /// wrong). Returns how many went. Call it once after [`History::load`]
    /// and then about once a day.
    pub fn prune(&mut self, now: EpochSecs) -> usize {
        let oldest = now.saturating_sub(RETENTION_SECS);
        let newest = now.saturating_add(FUTURE_TOLERANCE_SECS);
        let before = self.len();
        for list in self.by_account.values_mut() {
            list.retain(|s| s.t >= oldest && s.t <= newest);
        }
        self.by_account.retain(|_, list| !list.is_empty());
        before - self.len()
    }

    /// Drop the samples of accounts for which `keep` returns false (accounts
    /// removed from the config). Returns how many samples went.
    pub fn retain_accounts(&mut self, mut keep: impl FnMut(&str) -> bool) -> usize {
        let before = self.len();
        self.by_account.retain(|id, _| keep(id));
        before - self.len()
    }

    /// The value "about 24 hours before the reading, in the same window".
    ///
    /// `as_of` is the `as_of` of the reading whose pace is being computed,
    /// **not** the current time: the trailing rate compares two
    /// observations, and a reading that has merely aged must not find its
    /// own sample as a prior.
    ///
    /// Candidates are the account's samples that
    /// - were taken at least [`MIN_TRAILING_SECS`] (6 h) before `as_of`,
    /// - lie inside the current window (`t >= resets_at - window`), and
    /// - carry a reset time within [`SAME_WINDOW_TOLERANCE_SECS`] of
    ///   `resets_at`.
    ///
    /// Of those, the one closest to 24 h before `as_of` is returned.
    pub fn prior(
        &self,
        id: &str,
        resets_at: EpochSecs,
        window_minutes: u32,
        as_of: EpochSecs,
    ) -> Option<Prior> {
        let window_start = resets_at.saturating_sub(i64::from(window_minutes) * time::MINUTE);
        let tolerance = SAME_WINDOW_TOLERANCE_SECS.unsigned_abs();
        self.samples(id)
            .iter()
            .filter(|s| {
                s.t >= window_start
                    && as_of.saturating_sub(s.t) >= MIN_TRAILING_SECS
                    && s.resets_at
                        .is_some_and(|r| r.abs_diff(resets_at) <= tolerance)
            })
            .min_by_key(|s| as_of.saturating_sub(s.t).abs_diff(TRAILING_TARGET_SECS))
            .map(|s| Prior {
                t: s.t,
                used: s.used,
            })
    }

    /// Read a history file. A missing file gives an empty history. The file
    /// is read as bytes and every line stands alone: blank lines, torn
    /// lines, lines that are not valid UTF-8 or not a sample are skipped,
    /// and a byte-order mark or NUL padding around a line is ignored.
    pub fn load(path: &Path) -> Result<History, StoreError> {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(History::new()),
            Err(e) => return Err(e.into()),
        };
        Ok(History::from_jsonl(&String::from_utf8_lossy(&bytes)))
    }

    /// Parse JSONL text (see [`History::load`]).
    pub fn from_jsonl(text: &str) -> History {
        let mut history = History::new();
        for line in text.lines() {
            let line =
                line.trim_matches(|c: char| c.is_whitespace() || c == '\0' || c == '\u{feff}');
            let Ok(entry) = serde_json::from_str::<LineIn>(line) else {
                continue;
            };
            let Some(used) = clamp_unit(entry.sample.used) else {
                continue;
            };
            if let Some(key) = entry.fingerprint {
                history.bind(&entry.id, key);
            } else if history.fingerprints.contains_key(&entry.id) {
                continue;
            }
            history
                .by_account
                .entry(entry.id)
                .or_default()
                .push(Sample {
                    used,
                    ..entry.sample
                });
        }
        for list in history.by_account.values_mut() {
            list.sort_by_key(|s| s.t);
            list.dedup_by_key(|s| s.t);
        }
        history
    }

    /// The whole history as JSONL text.
    pub fn to_jsonl(&self) -> String {
        let mut out = String::new();
        for (id, list) in &self.by_account {
            for sample in list {
                out.push_str(&sample_line(id, sample, self.fingerprints.get(id).copied()));
            }
        }
        out
    }

    /// Rewrite the history file from memory (atomic). Use after
    /// [`History::prune`] to compact the file.
    pub fn save(&self, path: &Path) -> Result<(), StoreError> {
        atomic_write(path, self.to_jsonl().as_bytes())?;
        Ok(())
    }
}

fn sample_line(id: &str, sample: &Sample, fingerprint: Option<u64>) -> String {
    // A struct of an i64, an f64 and strings cannot fail to serialise.
    let mut line = serde_json::to_string(&LineOut {
        id,
        sample,
        fingerprint,
    })
    .unwrap_or_default();
    line.push('\n');
    line
}

/// Append one sample line to the history file, creating the file and its
/// directory when needed. If the file does not end with a line break (a
/// crash tore the last line), one is written first so the new sample starts
/// on its own line.
pub fn append_sample(path: &Path, id: &str, sample: &Sample) -> Result<(), StoreError> {
    append_bound_sample(path, id, sample, None)
}

pub fn append_bound_sample(
    path: &Path,
    id: &str,
    sample: &Sample,
    fingerprint: Option<u64>,
) -> Result<(), StoreError> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir)?;
        }
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)?;
    let mut line = String::new();
    if file.seek(SeekFrom::End(0))? > 0 {
        let mut last = [0u8; 1];
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            line.push('\n');
        }
    }
    line.push_str(&sample_line(id, sample, fingerprint));
    file.write_all(line.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FetchError, SourceKind, UsageWindow};

    const NOW: EpochSecs = 1_797_484_800;
    const H: i64 = time::HOUR;
    const WEEK: u32 = 10_080;

    /// A fresh directory under the system temp dir, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicU32, Ordering};
            static SEQ: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "burndeck-core-test-{}-{}-{}",
                std::process::id(),
                tag,
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample(t: EpochSecs, used: f64, reset: EpochSecs) -> Sample {
        Sample {
            t,
            used,
            resets_at: Some(reset),
        }
    }

    #[test]
    fn atomic_write_creates_dirs_replaces_and_leaves_no_temp_file() {
        let dir = TempDir::new("atomic");
        let path = dir.path("nested/deeper/file.json");
        atomic_write(&path, b"one").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"one");
        atomic_write(&path, b"two, longer").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two, longer");
        atomic_write(&path, b"3").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"3");
        let names: Vec<String> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["file.json".to_string()]);
    }

    #[test]
    fn atomic_write_failure_keeps_the_old_file() {
        let dir = TempDir::new("atomic-fail");
        let path = dir.path("target");
        // The target is a directory: the rename must fail and clean up.
        fs::create_dir_all(path.join("child")).unwrap();
        assert!(atomic_write(&path, b"data").is_err());
        assert!(path.join("child").is_dir());
        let leftovers = fs::read_dir(&dir.0).unwrap().count();
        assert_eq!(leftovers, 1, "temp file removed");
    }

    #[test]
    fn state_snapshot_round_trip() {
        let dir = TempDir::new("state");
        let path = dir.path(&state_file_name("claude-b"));
        assert_eq!(load_state(&path).unwrap(), None);

        let mut state = AccountState::new("claude-b");
        let reading = Reading::new(SourceKind::Official, "statusline", NOW - 60)
            .with_plan("Max 5x")
            .with_window(
                UsageWindow::from_percent("주간", Some(WEEK), 38.0).with_resets_at(NOW + 28 * H),
            )
            .with_window(UsageWindow::from_percent("5시간", Some(300), 0.0));
        state.apply(Ok(reading), NOW);
        save_state(&path, &state).unwrap();
        assert_eq!(load_state(&path).unwrap(), Some(state.clone()));

        state.apply(Err(FetchError::network("timeout")), NOW + 600);
        save_state(&path, &state).unwrap();
        assert_eq!(load_state(&path).unwrap(), Some(state));
    }

    #[test]
    fn corrupt_snapshot_is_a_format_error() {
        let dir = TempDir::new("corrupt");
        let path = dir.path("x.json");
        fs::write(&path, "{ not json").unwrap();
        assert!(matches!(load_state(&path), Err(StoreError::Format(_))));
        fs::write(&path, "[1,2,3]").unwrap();
        let err = load_state(&path).unwrap_err();
        assert!(err.to_string().starts_with("format:"));
    }

    #[test]
    fn reading_file_round_trip() {
        let dir = TempDir::new("reading");
        let path = dir.path("claude-a.reading.json");
        assert_eq!(load_reading(&path).unwrap(), None);
        let reading = Reading::new(SourceKind::Official, "statusline", NOW)
            .with_window(UsageWindow::from_percent("주간", Some(WEEK), 71.0));
        save_reading(&path, &reading).unwrap();
        assert_eq!(load_reading(&path).unwrap(), Some(reading));
    }

    #[test]
    fn state_file_names_are_safe() {
        assert_eq!(state_file_name("claude-b"), "claude-b.json");
        assert_eq!(state_file_name("gemini_ent2"), "gemini_ent2.json");
        assert_eq!(state_file_name("../../x y"), "______x_y.json");
        assert_eq!(state_file_name("개인"), "__.json");
    }

    #[test]
    fn record_orders_and_thins() {
        let mut h = History::new();
        let reset = NOW + 28 * H;
        assert!(h.record("a", sample(NOW, 0.30, reset)));
        assert!(!h.record("a", sample(NOW, 0.31, reset)), "same instant");
        assert!(
            !h.record("a", sample(NOW + 60, 0.30, reset)),
            "unchanged, too soon"
        );
        assert!(h.record("a", sample(NOW + 60, 0.31, reset)), "changed");
        assert!(
            h.record("a", sample(NOW + 60 + 300, 0.31, reset)),
            "unchanged, 5 min later"
        );
        assert!(
            h.record("a", sample(NOW + 400, 0.31, reset + 7 * 24 * H)),
            "new window"
        );
        assert!(!h.record("a", sample(NOW + 900, f64::NAN, reset)));
        assert!(h.record("b", sample(NOW, 7.0, reset)));
        assert_eq!(h.samples("b")[0].used, 1.0, "clamped");
        assert_eq!(h.samples("a").len(), 4);
        // An older sample is slotted in where it belongs.
        assert!(h.record("a", sample(NOW - 5, 0.29, reset)), "older");
        assert_eq!(h.samples("a")[0].t, NOW - 5);
        assert!(
            !h.record("a", sample(NOW - 2, 0.29, reset)),
            "unchanged against the sample before it"
        );
        assert!(h.samples("a").windows(2).all(|w| w[0].t < w[1].t));
        assert_eq!(h.samples("a").len(), 5);
        assert_eq!(h.len(), 6);
        assert!(h.samples("nobody").is_empty());
        assert_eq!(h.account_ids().collect::<Vec<_>>(), vec!["a", "b"]);
        assert!(!h.is_empty());
    }

    #[test]
    fn record_reading_takes_the_primary_long_window() {
        let mut h = History::new();
        let reading = Reading::new(SourceKind::Official, "x", NOW)
            .with_window(UsageWindow::from_percent("5시간", Some(300), 90.0))
            .with_window(
                UsageWindow::from_percent("Fable 주간", Some(WEEK), 80.0)
                    .with_scope("fable")
                    .with_resets_at(NOW + H),
            )
            .with_window(
                UsageWindow::from_percent("주간", Some(WEEK), 38.0).with_resets_at(NOW + 28 * H),
            );
        let s = h.record_reading("a", &reading, None).unwrap();
        assert_eq!(
            s,
            Sample {
                t: NOW,
                used: 0.38,
                resets_at: Some(NOW + 28 * H)
            }
        );
        assert_eq!(
            h.record_reading("a", &reading, None),
            None,
            "same reading twice"
        );
        // With the per-model pool pinned, the history follows that pool.
        assert_eq!(
            Sample::from_reading(&reading, Some("fable")),
            Some(Sample {
                t: NOW,
                used: 0.80,
                resets_at: Some(NOW + H)
            })
        );

        // No long window, or a long window without a number: nothing to record.
        let short_only = Reading::new(SourceKind::Official, "x", NOW + 600)
            .with_window(UsageWindow::from_percent("5시간", Some(300), 90.0));
        assert_eq!(h.record_reading("a", &short_only, None), None);
        let blank = Reading::new(SourceKind::Official, "x", NOW + 600)
            .with_window(UsageWindow::new("주간", Some(WEEK)));
        assert_eq!(h.record_reading("a", &blank, None), None);
    }

    #[test]
    fn old_readings_cannot_repopulate_history_and_alias_changes_clear_it() {
        let mut h = History::new();
        h.bind("a", 1);
        let mut r = Reading::new(SourceKind::Official, "test", NOW - 90 * time::DAY)
            .with_window(UsageWindow::from_percent("주간", Some(WEEK), 30.0));
        assert!(h.record_recent("a", &r, None, NOW).is_none());
        r.as_of = NOW - RETENTION_SECS;
        h.record_recent("a", &r, None, NOW).unwrap();
        let mut restored = History::from_jsonl(&h.to_jsonl());
        assert_eq!(restored, h);
        assert_eq!(restored.bind("a", 2), 1);
        assert!(restored.is_empty());
    }

    #[test]
    fn prune_drops_samples_older_than_eight_days() {
        let mut h = History::new();
        let reset = NOW + H;
        h.record("a", sample(NOW - RETENTION_SECS - 1, 0.1, reset));
        h.record("a", sample(NOW - RETENTION_SECS, 0.2, reset));
        h.record("a", sample(NOW - H, 0.3, reset));
        h.record("gone", sample(NOW - 30 * time::DAY, 0.3, reset));
        assert_eq!(h.prune(NOW), 2);
        assert_eq!(h.samples("a").len(), 2);
        assert_eq!(h.samples("a")[0].used, 0.2);
        assert_eq!(h.account_ids().collect::<Vec<_>>(), vec!["a"]);
        assert_eq!(h.prune(NOW), 0);
    }

    #[test]
    fn prune_drops_samples_from_the_future() {
        let mut h = History::new();
        let reset = NOW + H;
        h.record("a", sample(NOW - H, 0.3, reset));
        h.record("a", sample(NOW + FUTURE_TOLERANCE_SECS, 0.31, reset));
        h.record("a", sample(NOW + FUTURE_TOLERANCE_SECS + 1, 0.32, reset));
        h.record("a", sample(NOW + 30 * time::DAY, 0.9, reset));
        h.record("b", sample(i64::MAX, 0.9, reset));
        assert_eq!(h.prune(NOW), 3);
        assert_eq!(h.samples("a").len(), 2);
        assert_eq!(h.account_ids().collect::<Vec<_>>(), vec!["a"]);
        // Extreme "now" values do not overflow.
        assert_eq!(h.clone().prune(i64::MAX), 2);
        assert_eq!(h.clone().prune(i64::MIN), 2);
    }

    #[test]
    fn prior_is_relative_to_the_reading_not_to_now() {
        let reset = NOW + 28 * H;
        let mut h = History::new();
        h.record("a", sample(NOW - 30 * H, 0.26, reset));
        h.record("a", sample(NOW - 9 * H, 0.36, reset));
        // For a reading taken 9 h ago, its own sample is 0 h old and the
        // 30 h sample is 21 h older than the reading.
        let p = h.prior("a", reset, WEEK, NOW - 9 * H).unwrap();
        assert_eq!(p.t, NOW - 30 * H);
        // Only the reading's own sample: nothing to compare with, however
        // long ago the reading was taken.
        let mut own = History::new();
        own.record("a", sample(NOW - 9 * H, 0.36, reset));
        assert_eq!(own.prior("a", reset, WEEK, NOW - 9 * H), None);
        // Samples newer than the reading are never priors.
        own.record("a", sample(NOW - H, 0.40, reset));
        assert_eq!(own.prior("a", reset, WEEK, NOW - 9 * H), None);
        // Extremes do not overflow.
        let _ = h.prior("a", i64::MIN, u32::MAX, i64::MAX);
        let _ = h.prior("a", i64::MAX, u32::MAX, i64::MIN);
    }

    #[test]
    fn retain_accounts_forgets_removed_ids() {
        let mut h = History::new();
        h.record("a", sample(NOW, 0.1, NOW + H));
        h.record("b", sample(NOW, 0.1, NOW + H));
        h.record("b", sample(NOW + 600, 0.2, NOW + H));
        assert_eq!(h.retain_accounts(|id| id == "a"), 2);
        assert_eq!(h.account_ids().collect::<Vec<_>>(), vec!["a"]);
    }

    #[test]
    fn prior_picks_the_sample_closest_to_24h_ago_in_the_same_window() {
        let reset = NOW + 28 * H; // window started 140 h ago
        let mut h = History::new();
        // Previous window (different reset), 150 h ago.
        h.record("a", sample(NOW - 150 * H, 0.95, reset - 168 * H));
        h.record("a", sample(NOW - 100 * H, 0.10, reset));
        h.record("a", sample(NOW - 30 * H, 0.26, reset));
        h.record("a", sample(NOW - 25 * H, 0.29, reset + 20)); // wobble inside tolerance
        h.record("a", sample(NOW - 22 * H, 0.31, reset));
        h.record("a", sample(NOW - 5 * H, 0.36, reset));
        h.record("a", sample(NOW - 600, 0.38, reset));

        let p = h.prior("a", reset, WEEK, NOW).unwrap();
        assert_eq!(
            p,
            Prior {
                t: NOW - 25 * H,
                used: 0.29
            }
        );

        // With only young samples there is no prior.
        let mut young = History::new();
        young.record("a", sample(NOW - 5 * H, 0.36, reset));
        young.record("a", sample(NOW - 600, 0.38, reset));
        assert_eq!(young.prior("a", reset, WEEK, NOW), None);

        // A sample exactly 6 h old qualifies when nothing better exists.
        let mut edge = History::new();
        edge.record("a", sample(NOW - 6 * H, 0.35, reset));
        assert_eq!(edge.prior("a", reset, WEEK, NOW).unwrap().used, 0.35);

        // Unknown account.
        assert_eq!(h.prior("zzz", reset, WEEK, NOW), None);
    }

    #[test]
    fn prior_never_crosses_a_reset() {
        let mut h = History::new();
        let old_reset = NOW - 10 * H;
        let new_reset = old_reset + 168 * H;
        // 24 h ago the previous window was still running at 90%.
        h.record("a", sample(NOW - 24 * H, 0.90, old_reset));
        // Even a mislabelled sample from before the window start is refused.
        h.record("a", sample(NOW - 12 * H, 0.92, new_reset));
        assert_eq!(h.prior("a", new_reset, WEEK, NOW), None);
        // Inside the new window and old enough: accepted.
        h.record("a", sample(NOW - 7 * H, 0.01, new_reset));
        assert_eq!(h.prior("a", new_reset, WEEK, NOW).unwrap().used, 0.01);
        // Samples without a reset time cannot be matched to a window.
        let mut loose = History::new();
        loose.record(
            "a",
            Sample {
                t: NOW - 24 * H,
                used: 0.2,
                resets_at: None,
            },
        );
        assert_eq!(loose.prior("a", NOW + 28 * H, WEEK, NOW), None);
    }

    #[test]
    fn jsonl_append_load_prune_save() {
        let dir = TempDir::new("history");
        let path = dir.path("sub/history.jsonl");
        assert!(History::load(&path).unwrap().is_empty());

        let reset = NOW + 28 * H;
        let mut mem = History::new();
        for (id, s) in [
            (
                "claude-b",
                sample(NOW - 10 * time::DAY, 0.05, reset - 168 * H),
            ),
            ("claude-b", sample(NOW - 24 * H, 0.30, reset)),
            ("codex", sample(NOW - 3 * H, 0.64, NOW + 81 * H)),
            ("claude-b", sample(NOW - 600, 0.38, reset)),
        ] {
            assert!(mem.record(id, s));
            append_sample(&path, id, &s).unwrap();
        }

        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 4);
        assert_eq!(
            text.lines().nth(1).unwrap(),
            format!(
                r#"{{"id":"claude-b","t":{},"u":0.3,"r":{}}}"#,
                NOW - 24 * H,
                reset
            )
        );

        let mut loaded = History::load(&path).unwrap();
        assert_eq!(loaded, mem);
        assert_eq!(
            loaded.prior("claude-b", reset, WEEK, NOW).unwrap().used,
            0.30
        );

        assert_eq!(loaded.prune(NOW), 1);
        loaded.save(&path).unwrap();
        let compact = History::load(&path).unwrap();
        assert_eq!(compact, loaded);
        assert_eq!(compact.len(), 3);
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 3);
    }

    #[test]
    fn load_skips_torn_and_foreign_lines() {
        let text = concat!(
            "{\"id\":\"a\",\"t\":200,\"u\":0.2,\"r\":900}\n",
            "\n",
            "garbage\n",
            "{\"id\":\"a\",\"t\":100,\"u\":0.1}\n",
            "{\"id\":\"a\",\"t\":300,\"u\":\"x\"}\n",
            "{\"id\":\"b\",\"t\":300,\"u\":2.5,\"r\":900,\"future\":1}\r\n",
            "{\"id\":\"a\",\"t\":400,\"u\":0.4,\"r\":9",
        );
        let h = History::from_jsonl(text);
        assert_eq!(h.len(), 3);
        // A byte-order mark, NUL padding and a repeated line.
        let odd = concat!(
            "\u{feff}{\"id\":\"a\",\"t\":100,\"u\":0.1}\n",
            "\0\0{\"id\":\"a\",\"t\":200,\"u\":0.2}\0\r\n",
            "{\"id\":\"a\",\"t\":200,\"u\":0.2}\n",
            "\u{fffd}\u{fffd}\n",
        );
        let ts: Vec<i64> = History::from_jsonl(odd)
            .samples("a")
            .iter()
            .map(|s| s.t)
            .collect();
        assert_eq!(ts, [100, 200]);
        // Sorted by time even though the file was not.
        assert_eq!(
            h.samples("a")[0],
            Sample {
                t: 100,
                used: 0.1,
                resets_at: None
            }
        );
        assert_eq!(h.samples("a")[1].t, 200);
        assert_eq!(h.samples("b")[0].used, 1.0);
        // Round trip of the cleaned history.
        assert_eq!(History::from_jsonl(&h.to_jsonl()), h);
    }
}
