//! Finding plugins without letting them harm the app. Scanning loads plugin code, which may crash
//! or hang, so it runs in a process of its own: the app started with [`SCAN_FLAG`].
//!
//! The scanner gets a list of targets and reports on each as soon as it is done. If it stops
//! before the end, the first target without a report is to blame, and another scanner goes on
//! after that one.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::format::{ScanTarget, ScannedPlugin, backend};

/// Makes the app a plugin scanner.
pub const SCAN_FLAG: &str = "--scan-plugins";

/// How long one target may take. macOS checks a plugin the first time it is loaded, which can
/// last several seconds.
const TARGET_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) type ScanResult = Result<Vec<ScannedPlugin>, String>;

#[derive(Serialize, Deserialize)]
struct Report {
    index: usize,
    result: ScanResult,
}

/// Scan `targets` with the scanner `exe`, or in this process without one. One result each.
pub(crate) fn scan(exe: Option<&Path>, targets: &[ScanTarget]) -> Vec<ScanResult> {
    match exe {
        Some(exe) => scan_in_processes(targets, TARGET_TIMEOUT, || {
            let mut command = Command::new(exe);
            command.arg(SCAN_FLAG);
            command
        }),
        None => targets.iter().map(scan_target).collect(),
    }
}

fn scan_target(target: &ScanTarget) -> ScanResult {
    backend(target.format)?.scan(&target.path)
}

fn scan_in_processes(
    targets: &[ScanTarget],
    timeout: Duration,
    scanner: impl Fn() -> Command,
) -> Vec<ScanResult> {
    let mut results = Vec::with_capacity(targets.len());
    while results.len() < targets.len() {
        let left = &targets[results.len()..];
        let error = match run_scanner(scanner(), left, timeout, &mut results) {
            Ok(()) => continue,
            Err(error) => error,
        };
        if let Some(target) = targets.get(results.len()) {
            let error = format!("{} {error}", target.path.display());
            eprintln!("[daw-host] plugin scan: {error}");
            results.push(Err(error));
        }
    }
    results
}

/// Append the results of `targets` until all are there. Fails at the first one that ends or
/// stalls the scanner.
fn run_scanner(
    mut command: Command,
    targets: &[ScanTarget],
    timeout: Duration,
    results: &mut Vec<ScanResult>,
) -> Result<(), String> {
    let request = serde_json::to_vec(targets).map_err(|e| e.to_string())?;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("was not scanned, as the scanner did not start: {e}"))?;

    // A scanner that is already gone shows in its missing reports.
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&request);
    }
    let (tx, reports) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut lines = BufReader::new(stdout).split(b'\n');
            while let Some(Ok(line)) = lines.next() {
                // Plugins may print something too.
                if let Ok(report) = serde_json::from_slice::<Report>(&line)
                    && tx.send(report).is_err()
                {
                    break;
                }
            }
        });
    }

    let mut outcome = Ok(());
    for index in 0..targets.len() {
        match reports.recv_timeout(timeout) {
            Ok(report) if report.index == index => results.push(report.result),
            Ok(_) => outcome = Err("confused the scanner".to_string()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                outcome = Err("took too long to scan and was skipped".to_string());
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                outcome = Err("crashed while it was scanned and was skipped".to_string());
            }
        }
        if outcome.is_err() {
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    outcome
}

/// Main function of the scanner process. Returns its exit code.
pub fn run_scanner_cli() -> i32 {
    let mut request = Vec::new();
    if std::io::stdin().read_to_end(&mut request).is_err() {
        return 1;
    }
    let Ok(targets) = serde_json::from_slice::<Vec<ScanTarget>>(&request) else {
        return 2;
    };
    for (index, target) in targets.iter().enumerate() {
        let result = scan_target(target);
        let Ok(line) = serde_json::to_string(&Report { index, result }) else {
            return 1;
        };
        // On a line of its own, whatever the plugin has printed.
        let mut stdout = std::io::stdout().lock();
        if writeln!(stdout, "\n{line}").and_then(|()| stdout.flush()).is_err() {
            return 1;
        }
    }
    0
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use daw_core::plugin::PluginFormat;

    fn targets(names: &[&str]) -> Vec<ScanTarget> {
        names
            .iter()
            .map(|name| ScanTarget {
                format: PluginFormat::Clap,
                path: name.into(),
            })
            .collect()
    }

    /// A scanner that reports the first target and runs `then` if it was asked for `bad` as well.
    fn scan_with(then: &str, timeout: Duration) -> Vec<ScanResult> {
        let script = format!(
            r#"input=$(cat)
            echo 'a plugin says hello'
            echo '{{"index":0,"result":{{"Ok":[]}}}}'
            case "$input" in *bad*) {then} ;; esac"#
        );
        scan_in_processes(&targets(&["good", "bad", "after"]), timeout, || {
            let mut command = Command::new("sh");
            command.args(["-c", &script]);
            command
        })
    }

    #[test]
    fn a_plugin_that_crashes_the_scanner_is_skipped() {
        let results = scan_with("kill -SEGV $$", Duration::from_secs(20));
        assert!(results[0].is_ok());
        assert!(results[1].as_ref().unwrap_err().contains("bad crashed"));
        assert!(results[2].is_ok(), "{:?}", results[2]);
    }

    #[test]
    fn a_plugin_that_hangs_the_scanner_is_skipped() {
        let results = scan_with("exec sleep 60", Duration::from_secs(1));
        assert!(results[1].as_ref().unwrap_err().contains("bad took too long"));
        assert!(results[2].is_ok(), "{:?}", results[2]);
    }

    #[test]
    fn without_a_scanner_nothing_is_loaded_into_the_app() {
        let results = scan(Some(Path::new("/no/such/scanner")), &targets(&["a", "b"]));
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(Result::is_err));
    }
}
