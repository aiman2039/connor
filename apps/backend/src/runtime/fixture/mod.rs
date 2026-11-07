//! Two fake modules for the trace tests. The tests map each folder to its own component
//! in a temp repo, so spans that cross from `alpha` into `beta` give runtime edges.

pub(crate) mod alpha;
pub(crate) mod beta;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::FmtSpan;

/// Component folder of a fixture module (`file!()` without `/mod.rs`).
pub(crate) fn folder(file: &str) -> String {
    file.trim_end_matches("/mod.rs").to_string()
}

/// A temp repo with `alpha` and `beta` as components at the paths `file!()` gives, plus
/// the crate manifest (for `target` mapping) and a root component.
pub(crate) fn repo(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("connor-runtime-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |rel: &str, text: &str| {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(".connor.jsonc", "{}");
    for file in [alpha::FILE, beta::FILE] {
        write(file, "// fixture\n");
        write(&format!("{}/.connor.jsonc", folder(file)), "{}");
    }
    let crate_dir = alpha::FILE.split("/src/").next().unwrap();
    write(
        &format!("{crate_dir}/Cargo.toml"),
        "[package]\nname = \"connor-backend\"\n",
    );
    dir
}

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl Write for Buffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Buffer {
    type Writer = Buffer;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Runs `alpha::outer` under a real `tracing_subscriber` JSON layer and returns its lines.
pub(crate) fn capture(with_file: bool, new_spans: bool) -> String {
    let buffer = Buffer::default();
    let subscriber = tracing_subscriber::fmt()
        .json()
        .with_span_list(true)
        .with_current_span(true)
        .with_file(with_file)
        .with_line_number(with_file)
        .with_span_events(if new_spans {
            FmtSpan::NEW
        } else {
            FmtSpan::NONE
        })
        .with_writer(buffer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, alpha::outer);
    String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap()
}

/// Writes `text` to `rel` in `root`.
pub(crate) fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}
