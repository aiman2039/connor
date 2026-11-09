//! `/copy`: puts text on the clipboard with an OSC 52 escape (the terminal sets the
//! clipboard; works over SSH where allowed) and with the first native tool found
//! (`pbcopy`, `wl-copy` under Wayland, `xclip` under X11). The report says which worked.

use std::io::Write as _;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;

/// A native tool that takes longer is killed, and `/copy` goes on with OSC 52.
const PIPE_TIMEOUT: Duration = Duration::from_secs(3);
const PIPE_POLL: Duration = Duration::from_millis(10);

/// The system calls `/copy` needs, so tests can use a fake.
pub trait ClipboardBackend {
    /// Writes the OSC 52 escape for `text` to the terminal.
    fn osc52(&self, text: &str) -> Result<(), String>;
    /// True when `program` is on `PATH`.
    fn has(&self, program: &str) -> bool;
    fn env(&self, key: &str) -> Option<String>;
    /// Runs `argv` with `text` on stdin.
    fn pipe(&self, argv: &[&str], text: &str) -> Result<(), String>;
}

/// A native clipboard tool and the display variable it needs.
struct NativeTool {
    argv: &'static [&'static str],
    needs_env: Option<&'static str>,
}

const NATIVE_TOOLS: &[NativeTool] = &[
    NativeTool {
        argv: &["pbcopy"],
        needs_env: None,
    },
    NativeTool {
        argv: &["wl-copy"],
        needs_env: Some("WAYLAND_DISPLAY"),
    },
    NativeTool {
        argv: &["xclip", "-selection", "clipboard"],
        needs_env: Some("DISPLAY"),
    },
];

pub struct ClipboardHelpers;

impl ClipboardHelpers {
    /// Copies `text`; `Ok` names what worked, `Err` says why nothing did.
    pub fn copy(backend: &dyn ClipboardBackend, text: &str) -> Result<String, String> {
        let native = Self::native_tool(backend);
        let native_result = native.map(|tool| backend.pipe(tool.argv, text));
        let osc = backend.osc52(text);
        let mut worked = Vec::new();
        let mut failed = Vec::new();
        match (native, native_result) {
            (Some(tool), Some(Ok(()))) => worked.push(tool.argv[0].to_string()),
            (Some(tool), Some(Err(reason))) => {
                failed.push(format!("{} failed: {reason}", tool.argv[0]));
            }
            _ => failed.push("no pbcopy, wl-copy or xclip found".to_string()),
        }
        match osc {
            Ok(()) => worked.push("OSC 52".to_string()),
            Err(reason) => failed.push(format!("OSC 52 failed: {reason}")),
        }
        if worked.is_empty() {
            return Err(format!("could not copy: {}", failed.join("; ")));
        }
        let mut line = format!("with {}", worked.join(" and "));
        if worked == ["OSC 52"] {
            line.push_str(&format!(
                " only (the terminal must allow clipboard writes; {})",
                failed.join("; ")
            ));
        }
        Ok(line)
    }

    /// The first native tool that is installed and has its display.
    fn native_tool(backend: &dyn ClipboardBackend) -> Option<&'static NativeTool> {
        NATIVE_TOOLS.iter().find(|tool| {
            backend.has(tool.argv[0])
                && tool
                    .needs_env
                    .is_none_or(|key| backend.env(key).is_some_and(|v| !v.is_empty()))
        })
    }
}

/// The real terminal and programs.
pub struct SystemClipboard;

impl ClipboardBackend for SystemClipboard {
    fn osc52(&self, text: &str) -> Result<(), String> {
        let encoded = base64::engine::general_purpose::STANDARD.encode(text);
        let mut out = std::io::stdout();
        write!(out, "\x1b]52;c;{encoded}\x07")
            .and_then(|()| out.flush())
            .map_err(|err| err.to_string())
    }

    fn has(&self, program: &str) -> bool {
        std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|d| d.join(program).is_file()))
    }

    fn env(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }

    fn pipe(&self, argv: &[&str], text: &str) -> Result<(), String> {
        Self::pipe_with_timeout(argv, text, PIPE_TIMEOUT)
    }
}

impl SystemClipboard {
    /// The text is written from a thread: a tool that does not read its stdin must not
    /// block `/copy`.
    fn pipe_with_timeout(argv: &[&str], text: &str, timeout: Duration) -> Result<(), String> {
        let (program, args) = argv.split_first().ok_or("no program")?;
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| err.to_string())?;
        let writer = child.stdin.take().map(|mut stdin| {
            let text = text.to_string();
            std::thread::spawn(move || stdin.write_all(text.as_bytes()))
        });
        let status = Self::wait_with_timeout(&mut child, timeout)?;
        if !status.success() {
            return Err(format!("exit {status}"));
        }
        match writer {
            // A forked helper can keep the pipe open: do not wait for an unfinished write.
            Some(writer) if writer.is_finished() => writer
                .join()
                .map_err(|_| "stdin writer panicked".to_string())?
                .map_err(|err| err.to_string()),
            _ => Ok(()),
        }
    }

    /// Kills the child when it runs past `timeout`.
    fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Result<ExitStatus, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = child.try_wait().map_err(|err| err.to_string())? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("timed out after {timeout:?}"));
            }
            std::thread::sleep(PIPE_POLL);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use std::sync::Mutex;

    use super::*;

    /// A fake system: which programs exist, the environment, and what ran.
    #[derive(Default)]
    pub struct FakeClipboard {
        pub programs: Vec<&'static str>,
        pub env: Vec<(&'static str, &'static str)>,
        pub osc_fails: bool,
        pub pipe_fails: bool,
        pub ran: Mutex<Vec<String>>,
    }

    impl ClipboardBackend for FakeClipboard {
        fn osc52(&self, text: &str) -> Result<(), String> {
            self.ran.lock().unwrap().push(format!("osc52 {text}"));
            if self.osc_fails {
                Err("no tty".into())
            } else {
                Ok(())
            }
        }

        fn has(&self, program: &str) -> bool {
            self.programs.contains(&program)
        }

        fn env(&self, key: &str) -> Option<String> {
            self.env
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }

        fn pipe(&self, argv: &[&str], text: &str) -> Result<(), String> {
            self.ran
                .lock()
                .unwrap()
                .push(format!("{} {text}", argv.join(" ")));
            if self.pipe_fails {
                Err("exit 1".into())
            } else {
                Ok(())
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_tool_is_killed_at_the_timeout() {
        let started = Instant::now();
        let big = "x".repeat(1 << 20);
        let err =
            SystemClipboard::pipe_with_timeout(&["sleep", "30"], &big, Duration::from_millis(100))
                .unwrap_err();
        assert!(err.starts_with("timed out"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[test]
    fn a_tool_that_exits_reports_its_status() {
        let long = Duration::from_secs(10);
        SystemClipboard::pipe_with_timeout(&["cat"], "hello", long).unwrap();
        let err = SystemClipboard::pipe_with_timeout(&["false"], "", long).unwrap_err();
        assert!(err.starts_with("exit"), "{err}");
    }

    #[test]
    fn picks_the_first_tool_that_can_run_and_reports_what_worked() {
        let mac = FakeClipboard {
            programs: vec!["pbcopy", "xclip"],
            ..FakeClipboard::default()
        };
        assert_eq!(
            ClipboardHelpers::copy(&mac, "hi").unwrap(),
            "with pbcopy and OSC 52"
        );
        assert_eq!(*mac.ran.lock().unwrap(), ["pbcopy hi", "osc52 hi"]);

        // wl-copy needs Wayland; xclip needs X11.
        let x11 = FakeClipboard {
            programs: vec!["wl-copy", "xclip"],
            env: vec![("DISPLAY", ":0")],
            ..FakeClipboard::default()
        };
        ClipboardHelpers::copy(&x11, "x").unwrap();
        assert_eq!(x11.ran.lock().unwrap()[0], "xclip -selection clipboard x");

        let bare = FakeClipboard::default();
        let line = ClipboardHelpers::copy(&bare, "x").unwrap();
        assert!(line.starts_with("with OSC 52 only"), "{line}");
        assert!(line.contains("no pbcopy, wl-copy or xclip found"));

        let broken = FakeClipboard {
            programs: vec!["pbcopy"],
            osc_fails: true,
            pipe_fails: true,
            ..FakeClipboard::default()
        };
        assert_eq!(
            ClipboardHelpers::copy(&broken, "x").unwrap_err(),
            "could not copy: pbcopy failed: exit 1; OSC 52 failed: no tty"
        );
    }
}
