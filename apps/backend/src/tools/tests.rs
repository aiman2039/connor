use std::cell::Cell;
use std::io::{Read, Write};

use super::*;
use crate::scope::TestRepo;

/// Serves fixed bytes for any URL and counts the calls. No network.
struct FakeDownloader {
    bytes: Vec<u8>,
    calls: Cell<u32>,
}

impl FakeDownloader {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            calls: Cell::new(0),
        }
    }
}

impl Downloader for FakeDownloader {
    fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
        self.calls.set(self.calls.get() + 1);
        Ok(self.bytes.clone())
    }
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// A tool whose only archive is for this process's target.
fn tool(url: &str, bytes: &[u8], kind: ArchiveKind, bin: &str) -> PinnedTool {
    let asset = ToolAsset {
        target: leak(PinnedTool::current_target()),
        url: leak(url.to_string()),
        sha256: leak(hex(&Sha256::digest(bytes))),
        kind,
        bin: leak(bin.to_string()),
    };
    PinnedTool {
        name: "demo",
        version: "1.2.3",
        assets: Box::leak(vec![asset].into_boxed_slice()),
    }
}

fn gz(content: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(content).unwrap();
    encoder.finish().unwrap()
}

fn tar_gz(path: &str, content: &[u8]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(content.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    builder.append_data(&mut header, path, content).unwrap();
    gz(&builder.into_inner().unwrap())
}

fn zip_of(path: &str, content: &[u8]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer
        .start_file(path, zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(content).unwrap();
    writer.finish().unwrap().into_inner()
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o111 != 0
}

#[test]
fn each_archive_kind_installs_an_executable_program() {
    let cases = [
        (
            ArchiveKind::Gz,
            gz(b"gz-program"),
            "demo",
            b"gz-program".as_slice(),
        ),
        (
            ArchiveKind::TarGz,
            tar_gz("demo", b"tar-program"),
            "demo",
            b"tar-program".as_slice(),
        ),
        (
            ArchiveKind::Zip,
            zip_of("demo-darwin/demo", b"zip-program"),
            "demo-darwin/demo",
            b"zip-program".as_slice(),
        ),
    ];
    for (kind, archive, bin, content) in cases {
        let home = TestRepo::new("tools-kinds");
        let store = ToolStore::under_home(&home);
        let tool = tool("https://example.invalid/demo", &archive, kind, bin);
        assert_eq!(store.installed(&tool), None);
        let program = store.install(&tool, &FakeDownloader::new(archive)).unwrap();
        assert_eq!(
            program,
            home.join(".connor/tools/demo/1.2.3").join(bin),
            "{kind:?}"
        );
        assert_eq!(std::fs::read(&program).unwrap(), content, "{kind:?}");
        assert!(is_executable(&program), "{kind:?}");
        assert_eq!(store.installed(&tool), Some(program));
    }
}

#[test]
fn a_wrong_checksum_installs_nothing() {
    let home = TestRepo::new("tools-sha");
    let store = ToolStore::under_home(&home);
    let tool = tool(
        "https://example.invalid/demo",
        &gz(b"good"),
        ArchiveKind::Gz,
        "demo",
    );
    let err = store
        .install(&tool, &FakeDownloader::new(gz(b"tampered")))
        .unwrap_err();
    assert!(err.contains("expected"), "{err}");
    assert_eq!(store.installed(&tool), None);
    assert!(!store.dir(&tool).exists());
}

#[test]
fn a_second_install_downloads_nothing_and_leaves_no_temp_folder() {
    let home = TestRepo::new("tools-rerun");
    let store = ToolStore::under_home(&home);
    let archive = gz(b"program");
    let tool = tool(
        "https://example.invalid/demo",
        &archive,
        ArchiveKind::Gz,
        "demo",
    );
    let downloader = FakeDownloader::new(archive);
    let first = store.install(&tool, &downloader).unwrap();
    assert_eq!(store.install(&tool, &downloader).unwrap(), first);
    assert_eq!(downloader.calls.get(), 1);
    let left: Vec<_> = std::fs::read_dir(store.root().join("demo"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(left, ["1.2.3"]);
}

#[test]
fn an_archive_without_the_program_or_escaping_its_folder_installs_nothing() {
    let home = TestRepo::new("tools-escape");
    let store = ToolStore::under_home(&home);
    let missing = tar_gz("other", b"x");
    let tool_missing = tool(
        "https://example.invalid/m",
        &missing,
        ArchiveKind::TarGz,
        "demo",
    );
    let err = store
        .install(&tool_missing, &FakeDownloader::new(missing))
        .unwrap_err();
    assert!(err.contains("has no"), "{err}");
    assert!(!store.dir(&tool_missing).exists());
    let escaping = gz(b"x");
    let tool_escaping = tool(
        "https://example.invalid/e",
        &escaping,
        ArchiveKind::Gz,
        "../evil",
    );
    assert!(
        store
            .install(&tool_escaping, &FakeDownloader::new(escaping))
            .is_err()
    );
    assert!(!home.join(".connor/tools/demo/evil").exists());
    assert!(!store.dir(&tool_escaping).exists());
}

#[test]
fn a_missing_target_and_a_decline_are_reported() {
    let home = TestRepo::new("tools-target");
    let store = ToolStore::under_home(&home);
    let none = PinnedTool {
        name: "demo",
        version: "1.2.3",
        assets: &[],
    };
    let err = store
        .install(&none, &FakeDownloader::new(Vec::new()))
        .unwrap_err();
    assert!(err.contains("has no build for"), "{err}");
    assert!(!store.declined(&none));
    store.decline(&none).unwrap();
    assert!(store.declined(&none));
}

#[test]
fn the_http_downloader_reads_a_served_file() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let body = gz(b"served");
    let served = body.clone();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0u8; 1024];
        let _ = stream.read(&mut request).unwrap();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            served.len()
        );
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(&served).unwrap();
    });
    let url = format!("http://127.0.0.1:{port}/demo.gz");
    assert_eq!(HttpDownloader.get(&url).unwrap(), body);
    server.join().unwrap();
}

#[test]
fn the_current_target_names_os_and_arch() {
    let target = PinnedTool::current_target();
    assert!(
        [
            "macos-aarch64",
            "macos-x86_64",
            "linux-x86_64",
            "linux-aarch64",
            "windows-x86_64"
        ]
        .contains(&target.as_str()),
        "{target}"
    );
}

#[test]
fn release_triples_name_the_targets() {
    assert_eq!(
        PinnedTool::target_of("aarch64-apple-darwin"),
        Some("macos-aarch64")
    );
    assert_eq!(
        PinnedTool::target_of("x86_64-unknown-linux-gnu"),
        Some("linux-x86_64")
    );
    assert_eq!(
        PinnedTool::target_of("linux-aarch64"),
        Some("linux-aarch64")
    );
    assert_eq!(
        PinnedTool::target_of("x86_64-pc-windows-msvc"),
        Some("windows-x86_64")
    );
    assert_eq!(
        PinnedTool::target_of("windows-x86_64"),
        Some("windows-x86_64")
    );
    assert!(PinnedTool::target_of(&PinnedTool::current_target()).is_some());
}

#[test]
fn another_targets_build_installs_beside_this_machines() {
    let home = TestRepo::new("tools-cross");
    let store = ToolStore::under_home(&home);
    let archive = gz(b"other");
    let mut demo = tool(
        "https://example.invalid/demo",
        &archive,
        ArchiveKind::Gz,
        "demo",
    );
    let mut asset = demo.assets[0];
    asset.target = if asset.target == "linux-x86_64" {
        "macos-aarch64"
    } else {
        "linux-x86_64"
    };
    demo.assets = Box::leak(vec![asset].into_boxed_slice());
    assert!(
        store
            .install(&demo, &FakeDownloader::new(archive.clone()))
            .is_err()
    );
    let program = store
        .install_for(&demo, asset.target, &FakeDownloader::new(archive))
        .unwrap();
    assert_eq!(store.installed_for(&demo, asset.target), Some(program));
    assert_eq!(store.installed(&demo), None, "not this machine's build");
}
