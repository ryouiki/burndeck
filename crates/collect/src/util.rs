//! Small shared helpers: the clock, bounded file reads, token expiry.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use burndeck_core::normalize;
use burndeck_core::time::EpochSecs;

/// Bounded interprocess exclusion. The OS releases the lock even on a crash.
/// The empty file is deliberately kept so all contenders lock the same inode.
pub fn file_lock(path: &Path, timeout: std::time::Duration) -> io::Result<File> {
    use std::fs::TryLockError;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    let start = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if start.elapsed() < timeout => {
                std::thread::sleep(std::time::Duration::from_millis(3))
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Largest credential / settings file a collector will read.
pub const MAX_SMALL_FILE: u64 = 1024 * 1024;

/// A stored token counts as expired this many seconds before its stated
/// expiry, so that a request cannot outlive the token.
pub const EXPIRY_SKEW_SECS: i64 = 60;

/// The system clock as epoch seconds.
pub fn now_epoch() -> EpochSecs {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as EpochSecs)
        .unwrap_or(0)
}

/// Epoch seconds of a file time.
pub fn epoch_of(time: SystemTime) -> Option<EpochSecs> {
    let secs = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
    normalize::sane_epoch(EpochSecs::try_from(secs).ok()?)
}

/// Why a small file could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// The file (or its folder) does not exist.
    Missing,
    /// It exists but is larger than the cap.
    TooLarge,
    /// Any other I/O failure (locked, access denied).
    Io,
    /// Not UTF-8 or not the expected JSON.
    Format,
}

impl ReadError {
    /// A short fixed phrase for a [`FetchError`] detail (no path, no content).
    pub fn phrase(self) -> &'static str {
        match self {
            ReadError::Missing => "file not found",
            ReadError::TooLarge => "file too large",
            ReadError::Io => "file not readable",
            ReadError::Format => "file format not recognised",
        }
    }
}

/// Read a whole file as bytes, refusing anything larger than `max` bytes.
/// The file is opened read-only and shared, so a CLI writing to it is never
/// blocked.
pub fn read_capped(path: &Path, max: u64) -> Result<Vec<u8>, ReadError> {
    let file = File::open(path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => ReadError::Missing,
        _ => ReadError::Io,
    })?;
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| ReadError::Io)?;
    if bytes.len() as u64 > max {
        return Err(ReadError::TooLarge);
    }
    Ok(bytes)
}

/// Read a small UTF-8 text file (BOM ignored).
pub fn read_text_capped(path: &Path, max: u64) -> Result<String, ReadError> {
    let bytes = read_capped(path, max)?;
    let text = String::from_utf8(bytes).map_err(|_| ReadError::Format)?;
    Ok(match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_string(),
        None => text,
    })
}

/// Read a small JSON file into `T`. Use a struct that names only the fields
/// it needs (and `serde::de::IgnoredAny` for secrets it must merely detect)
/// so that nothing else from the file is kept in memory.
pub fn read_json_capped<T: serde::de::DeserializeOwned>(
    path: &Path,
    max: u64,
) -> Result<T, ReadError> {
    let text = read_text_capped(path, max)?;
    serde_json::from_str(&text).map_err(|_| ReadError::Format)
}

/// The `exp` claim of a JWT, in epoch seconds, without verifying anything.
/// `None` when the text is not a JWT or carries no sane `exp`.
pub fn jwt_exp(token: &str) -> Option<EpochSecs> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64url_decode(payload)?;
    #[derive(serde::Deserialize)]
    struct Claims {
        exp: Option<serde_json::Value>,
    }
    let claims: Claims = serde_json::from_slice(&bytes).ok()?;
    normalize::epoch_from_json(&claims.exp?)
}

/// True when a token with this expiry must not be sent any more.
pub fn is_expired(expires_at: EpochSecs, now: EpochSecs) -> bool {
    expires_at.saturating_sub(now) < EXPIRY_SKEW_SECS
}

/// Decode base64url (also accepts the standard alphabet and padding).
pub fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    // A single leftover sextet cannot encode a byte.
    (text.trim_end_matches('=').len() % 4 != 1).then_some(out)
}

/// Block size of [`scan_lines_backward`].
pub const BACKWARD_CHUNK: u64 = 256 * 1024;

/// Feed the lines of a file to `visit` from the END, newest first, without
/// reading more than about `max_scan` bytes: the way to find the latest
/// entry of a large append-only log. Empty lines are skipped; the line break
/// is not part of a line (a `\r` before it is). Stops when `visit` returns
/// true. `size` is the file length.
pub fn scan_lines_backward(
    file: &mut (impl Read + Seek),
    size: u64,
    max_scan: u64,
    visit: &mut dyn FnMut(&[u8]) -> bool,
) {
    let mut pos = size;
    let mut tail: Vec<u8> = Vec::new();
    let mut scanned: u64 = 0;
    while pos > 0 && scanned < max_scan {
        let n = BACKWARD_CHUNK.min(pos);
        pos -= n;
        let mut buffer = vec![0u8; n as usize];
        if file.seek(SeekFrom::Start(pos)).is_err() || file.read_exact(&mut buffer).is_err() {
            return;
        }
        scanned += n;
        buffer.extend_from_slice(&tail);
        let mut end = buffer.len();
        while let Some(newline) = buffer[..end].iter().rposition(|b| *b == b'\n') {
            if end - newline > 1 && visit(&buffer[newline + 1..end]) {
                return;
            }
            end = newline;
        }
        buffer.truncate(end);
        tail = buffer;
    }
    if pos == 0 && !tail.is_empty() {
        visit(&tail);
    }
}

/// Text of a child's output: lossy UTF-8, BOM dropped, trimmed.
pub fn lossy_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_start_matches('\u{feff}')
        .trim()
        .to_string()
}

/// The first JSON value in a child's output. Tolerates a BOM, banner lines
/// before the JSON and trailing text after it.
pub fn first_json(text: &str) -> Option<serde_json::Value> {
    let text = text.trim_start_matches('\u{feff}');
    for (start, ch) in text.char_indices() {
        if ch != '{' && ch != '[' {
            continue;
        }
        let mut stream =
            serde_json::Deserializer::from_str(&text[start..]).into_iter::<serde_json::Value>();
        if let Some(Ok(value)) = stream.next() {
            return Some(value);
        }
    }
    None
}

#[cfg(test)]
pub(crate) use tests::fake_jwt;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn b64url(bytes: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n = chunk.iter().fold(0u32, |acc, b| (acc << 8) | u32::from(*b))
                << (8 * (3 - chunk.len()));
            for i in 0..=chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            }
        }
        out
    }

    /// A syntactically valid, obviously fake JWT with the given payload.
    pub(crate) fn fake_jwt(payload: &str) -> String {
        format!(
            "{}.{}.{}",
            b64url(br#"{"alg":"none"}"#),
            b64url(payload.as_bytes()),
            b64url(b"sig")
        )
    }

    #[test]
    fn base64url_round_trip() {
        for sample in [
            &b""[..],
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            &[0xfb, 0xff, 0xfe][..],
        ] {
            assert_eq!(base64url_decode(&b64url(sample)).as_deref(), Some(sample));
        }
        assert_eq!(base64url_decode("Zm9v").as_deref(), Some(&b"foo"[..]));
        assert_eq!(base64url_decode("Zm8=").as_deref(), Some(&b"fo"[..]));
        assert_eq!(base64url_decode("-_-_"), base64url_decode("+/+/"));
        assert_eq!(base64url_decode("Zm9v!"), None);
        assert_eq!(base64url_decode("Z"), None);
    }

    #[test]
    fn jwt_exp_reads_only_the_expiry() {
        let jwt = fake_jwt(r#"{"exp":1798222800,"sub":"nobody"}"#);
        assert_eq!(jwt_exp(&jwt), Some(1_798_222_800));
        assert_eq!(jwt_exp(&fake_jwt(r#"{"sub":"nobody"}"#)), None);
        assert_eq!(jwt_exp(&fake_jwt(r#"{"exp":0}"#)), None);
        assert_eq!(jwt_exp(&fake_jwt("not json")), None);
        assert_eq!(jwt_exp("opaque-token"), None);
        assert_eq!(jwt_exp(""), None);
    }

    #[test]
    fn expiry_has_a_safety_margin() {
        assert!(is_expired(1_000, 1_000));
        assert!(is_expired(1_000, 2_000));
        assert!(is_expired(1_059, 1_000));
        assert!(!is_expired(1_060, 1_000));
        assert!(!is_expired(i64::MAX, i64::MIN));
    }

    #[test]
    fn first_json_skips_banners() {
        let v = first_json("\u{feff}warning: something\n{\"a\":1}\ntrailing").unwrap();
        assert_eq!(v["a"], 1);
        assert_eq!(first_json("[1,2]").unwrap()[1], 2);
        assert!(first_json("no json here").is_none());
        // A stray brace before the real document is skipped.
        assert_eq!(first_json("note {x\n{\"ok\":true}").unwrap()["ok"], true);
    }

    #[test]
    fn backward_scan_yields_lines_newest_first_across_chunks() {
        let text = "first\nsecond\n\nthird";
        let mut seen: Vec<String> = Vec::new();
        scan_lines_backward(
            &mut Cursor::new(text),
            text.len() as u64,
            u64::MAX,
            &mut |l| {
                seen.push(String::from_utf8(l.to_vec()).unwrap());
                false
            },
        );
        assert_eq!(seen, ["third", "second", "first"]);

        let filler = "x".repeat(1000);
        let mut big = String::new();
        for i in 0..700 {
            big.push_str(&format!("{{\"n\":{i},\"pad\":\"{filler}\"}}\n"));
        }
        assert!(big.len() as u64 > 2 * BACKWARD_CHUNK);
        let mut numbers: Vec<u64> = Vec::new();
        scan_lines_backward(
            &mut Cursor::new(&big),
            big.len() as u64,
            u64::MAX,
            &mut |l| {
                let v: serde_json::Value =
                    serde_json::from_slice(l).expect("a whole line, never a fragment");
                numbers.push(v["n"].as_u64().unwrap());
                false
            },
        );
        assert_eq!(numbers.len(), 700);
        assert!(numbers.windows(2).all(|p| p[0] == p[1] + 1));

        // The scan limit stops the walk early.
        let mut count = 0;
        scan_lines_backward(
            &mut Cursor::new(&big),
            big.len() as u64,
            BACKWARD_CHUNK,
            &mut |_| {
                count += 1;
                false
            },
        );
        assert!(count > 0 && count < 700);
    }

    #[test]
    fn capped_reads() {
        let dir = std::env::temp_dir().join(format!("bd-util-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("small.json");
        std::fs::write(&file, "\u{feff}{\"n\": 7}").unwrap();

        #[derive(serde::Deserialize)]
        struct Doc {
            n: u32,
        }
        assert_eq!(read_json_capped::<Doc>(&file, 64).unwrap().n, 7);
        assert_eq!(
            read_json_capped::<Doc>(&file, 4).err(),
            Some(ReadError::TooLarge)
        );
        assert_eq!(
            read_json_capped::<Doc>(&dir.join("missing.json"), 64).err(),
            Some(ReadError::Missing)
        );
        std::fs::write(&file, "{ not json").unwrap();
        assert_eq!(
            read_json_capped::<Doc>(&file, 64).err(),
            Some(ReadError::Format)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
