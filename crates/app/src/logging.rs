use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing_subscriber::EnvFilter;

/// When the log grows past this, it is moved to `revu.log.old` at start-up.
const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;

/// Log to `<cache dir>/revu/revu.log`: the terminal belongs to the TUI.
/// Returns the log path, or why logging couldn't be set up.
pub fn init() -> Result<PathBuf, String> {
    let dir = dirs::cache_dir()
        .ok_or("no cache directory for this user")?
        .join("revu");
    let (path, file) = open_log(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let value = std::env::var("REVU_LOG").ok();
    let (filter, understood) = filter(value.as_deref());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(Mutex::new(file))
        .with_ansi(false)
        .try_init()
        .map_err(|error| error.to_string())?;
    report(value.as_deref(), understood);
    Ok(path)
}

/// A `REVU_LOG` value that wasn't understood is said in the log, the first
/// place you look: an empty log would read as "nothing happened".
fn report(value: Option<&str>, understood: bool) {
    if !understood {
        tracing::warn!(
            REVU_LOG = value.unwrap_or_default(),
            "REVU_LOG isn't a level (off, error, warn, info, debug, trace) or a filter \
             such as debug,h2=debug: logging at info"
        );
    }
}

/// The filter for `REVU_LOG`'s value (`info` without one), and whether the
/// value was understood: see [`directives`]. A mistake falls back to
/// `info`: a value that isn't a filter, or a part of it that is a single
/// word but not a level (`debgu`, `debgu,h2=debug`), which would otherwise
/// be read as the name of code to log, matching none: revu's lines would
/// all be dropped.
fn filter(value: Option<&str>) -> (EnvFilter, bool) {
    let default = || EnvFilter::new(directives(None));
    let directives = directives(value);
    let stray_word = directives
        .split(',')
        .map(str::trim)
        .any(|part| !part.is_empty() && !part.contains('=') && !is_level(part));
    if stray_word {
        return (default(), false);
    }
    match EnvFilter::try_new(directives) {
        Ok(filter) => (filter, true),
        Err(_) => (default(), false),
    }
}

/// Whether `word` is a level, in any case.
fn is_level(word: &str) -> bool {
    ["off", "error", "warn", "info", "debug", "trace"]
        .iter()
        .any(|level| word.eq_ignore_ascii_case(level))
}

/// A bare level, such as `debug`, is for revu's own code: libraries (the
/// HTTP client, HTTP/2, the connection pool) stay at warnings, or quieter,
/// as their debug output buries revu's (about 6 lines of theirs for every
/// one of revu's). `revu` covers every revu crate, as targets match by
/// prefix (`revu_github::client`). Any other value is a full filter, used as
/// written: `debug,h2=debug` for everything.
fn directives(value: Option<&str>) -> String {
    let value = value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("info");
    let level = value.to_ascii_lowercase();
    let libraries = match level.as_str() {
        "off" | "error" => level.as_str(),
        "warn" | "info" | "debug" | "trace" => "warn",
        _ => return value.to_owned(),
    };
    format!("{libraries},revu={level}")
}

/// The log names private repositories and quotes GitHub errors, so on Unix
/// only the user can read it: the directory is 0700 and the file 0600, even
/// if an older version created them with looser permissions.
fn open_log(dir: &Path) -> io::Result<(PathBuf, File)> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    restrict(dir, 0o700)?;

    let path = dir.join("revu.log");
    if fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_LOG_BYTES) {
        fs::rename(&path, dir.join("revu.log.old"))?;
    }

    let mut options = File::options();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(&path)?;
    restrict(&path, 0o600)?;
    Ok((path, file))
}

#[cfg(unix)]
fn restrict(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn restrict(_: &Path, _: u32) -> io::Result<()> {
    // Windows: the per-user cache directory is already private to the user.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn log_is_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("revu");
        // Simulate files left by an older version with default permissions.
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join("revu.log"), "old").unwrap();
        fs::set_permissions(dir.join("revu.log"), fs::Permissions::from_mode(0o644)).unwrap();

        let (path, _file) = open_log(&dir).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn a_bare_level_is_for_revus_own_code() {
        assert_eq!(directives(Some("debug")), "warn,revu=debug");
        assert_eq!(directives(Some(" TRACE ")), "warn,revu=trace");
        assert_eq!(directives(None), "warn,revu=info");
        assert_eq!(directives(Some("")), "warn,revu=info");
        // Quieter than warnings: libraries too.
        assert_eq!(directives(Some("error")), "error,revu=error");
        assert_eq!(directives(Some("off")), "off,revu=off");
        // A full filter is used as written.
        assert_eq!(directives(Some("debug,h2=debug")), "debug,h2=debug");
        assert_eq!(directives(Some("revu_github=trace")), "revu_github=trace");
    }

    /// Whether `filter` understood `value`, and the filter it chose.
    fn read(value: Option<&str>) -> (String, bool) {
        let (filter, understood) = filter(value);
        (filter.to_string(), understood)
    }

    #[test]
    fn a_level_or_a_filter_is_understood() {
        for value in [
            None,
            Some(""),
            Some("debug"),
            Some(" TRACE "),
            Some("off"),
            Some("debug,h2=debug"),
            // A level in a filter, in any case.
            Some("DEBUG,h2=debug"),
            Some("revu_github=trace"),
        ] {
            assert!(read(value).1, "{value:?}");
        }
    }

    /// A misspelled level would be read as the name of code to log, which
    /// matches none: the log would stay empty, warnings included.
    #[test]
    fn a_mistake_falls_back_to_info_and_says_so() {
        let info = read(None).0;
        for value in [
            "debgu",
            "verbose",
            "1",
            "revu_github[",
            "debug,=,[",
            // A stray word in a filter drops revu's lines just the same.
            "debgu,h2=debug",
            "debgu,",
            "h2=debug, Debgu ",
        ] {
            assert_eq!(read(Some(value)), (info.clone(), false), "{value}");
        }
        assert!(
            kept(Some("debgu")).contains("revu warn"),
            "warnings still logged"
        );
    }

    /// As `init` does it: the warning only for a mistake, and it passes the
    /// very filter it falls back to.
    #[test]
    fn a_mistake_is_named_in_the_log() {
        let as_init =
            |value: &str| captured(Some(value), || report(Some(value), filter(Some(value)).1));
        let log = as_init("debgu,h2=debug");
        assert!(
            log.contains("REVU_LOG isn't a level") && log.contains("REVU_LOG=\"debgu,h2=debug\""),
            "{log}"
        );
        assert_eq!(as_init("debug"), "");
    }

    /// The lines `filter` lets through, of a debug and a warning line from
    /// one of revu's crates and from a library.
    fn kept(value: Option<&str>) -> String {
        captured(value, || {
            tracing::debug!(target: "revu_github::client", "revu debug");
            tracing::warn!(target: "revu_github::client", "revu warn");
            tracing::debug!(target: "h2::codec::framed_write", "library debug");
            tracing::warn!(target: "h2::codec::framed_write", "library warn");
        })
    }

    /// What `log` writes, through `filter`'s choice for `value`.
    fn captured(value: Option<&str>, log: impl FnOnce()) -> String {
        use std::sync::Arc;
        let out = Arc::new(Mutex::new(Vec::new()));
        let writer = {
            let out = out.clone();
            move || Sink(out.clone())
        };
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(filter(value).0)
            .with_writer(writer)
            .with_ansi(false)
            .without_time()
            .finish();
        tracing::subscriber::with_default(subscriber, log);
        let bytes = out.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    struct Sink(std::sync::Arc<Mutex<Vec<u8>>>);

    impl io::Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn debug_shows_revus_lines_and_only_the_libraries_warnings() {
        let debug = kept(Some("debug"));
        assert!(
            debug.contains("revu debug") && debug.contains("revu warn"),
            "{debug}"
        );
        assert!(debug.contains("library warn"), "{debug}");
        assert!(!debug.contains("library debug"), "{debug}");
        // Asked for in full, the libraries' debug lines are there.
        let everything = kept(Some("debug,h2=debug"));
        assert!(everything.contains("library debug"), "{everything}");
        // By default: info for revu, warnings for all.
        let default = kept(None);
        assert!(
            !default.contains("revu debug") && default.contains("library warn"),
            "{default}"
        );
    }

    #[test]
    fn a_large_log_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let big = File::create(dir.join("revu.log")).unwrap();
        big.set_len(MAX_LOG_BYTES + 1).unwrap();

        let (path, _file) = open_log(dir).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), 0);
        assert!(dir.join("revu.log.old").exists());
    }
}
