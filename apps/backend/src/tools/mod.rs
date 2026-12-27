//! Pinned tool binaries that Connor downloads into `~/.connor/tools/<tool>/<version>/`
//! (#792): one upstream archive per target, checked against its pinned sha256, unpacked
//! in a temp folder and renamed into place, so a failed or interrupted fetch never
//! leaves a copy that looks usable. Whether to fetch is the caller's decision (the
//! `tools.fetch` policy); this module only downloads what it is told to.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

#[cfg(test)]
mod tests;

/// The largest archive Connor downloads.
const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_mins(10);

/// How an archive is packed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveKind {
    /// One gzip-compressed file: the program itself.
    Gz,
    /// A gzip-compressed tar.
    TarGz,
    Zip,
}

/// The archive of one target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolAsset {
    /// `<os>-<arch>` as in `std::env::consts`: `macos-aarch64`, `linux-x86_64`.
    pub target: &'static str,
    pub url: &'static str,
    /// Lowercase hex sha256 of the archive.
    pub sha256: &'static str,
    pub kind: ArchiveKind,
    /// The program's path inside the unpacked archive (for [`ArchiveKind::Gz`], the name
    /// the program is written to).
    pub bin: &'static str,
}

/// A tool at a pinned version, with its archive per target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinnedTool {
    pub name: &'static str,
    pub version: &'static str,
    pub assets: &'static [ToolAsset],
}

impl PinnedTool {
    /// The target of this process: `macos-aarch64`, `linux-x86_64`.
    pub fn current_target() -> String {
        format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
    }

    /// The archive for `target`, when upstream publishes one.
    pub fn asset_for(&self, target: &str) -> Option<&'static ToolAsset> {
        self.assets.iter().find(|asset| asset.target == target)
    }

    /// The archive for this process's target.
    pub fn asset(&self) -> Option<&'static ToolAsset> {
        self.asset_for(&Self::current_target())
    }

    /// The target of a Rust release triple (`aarch64-apple-darwin` -> `macos-aarch64`);
    /// a target name is returned as it is.
    pub fn target_of(name: &str) -> Option<&'static str> {
        const TARGETS: [(&str, &str); 5] = [
            ("aarch64-apple-darwin", "macos-aarch64"),
            ("x86_64-apple-darwin", "macos-x86_64"),
            ("x86_64-unknown-linux-gnu", "linux-x86_64"),
            ("aarch64-unknown-linux-gnu", "linux-aarch64"),
            ("x86_64-pc-windows-msvc", "windows-x86_64"),
        ];
        TARGETS
            .iter()
            .find(|(triple, target)| *triple == name || *target == name)
            .map(|(_, target)| *target)
    }
}

/// Gets the bytes of a URL. The real one uses HTTPS; tests may serve files locally.
pub trait Downloader {
    fn get(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// HTTPS with a time limit and a size limit, on its own thread and runtime, so it can be
/// called from sync code and from inside an async task alike.
pub struct HttpDownloader;

impl Downloader for HttpDownloader {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        let url = url.to_string();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|err| format!("cannot start a runtime: {err}"))?;
            runtime.block_on(Self::fetch(&url))
        })
        .join()
        .map_err(|_| "the download thread panicked".to_string())?
    }
}

impl HttpDownloader {
    async fn fetch(url: &str) -> Result<Vec<u8>, String> {
        use futures_util::StreamExt;
        let client = reqwest::Client::builder()
            .timeout(DOWNLOAD_TIMEOUT)
            .user_agent(concat!("connor/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|err| format!("cannot build the HTTP client: {err}"))?;
        let response = client
            .get(url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|err| format!("cannot download {url}: {err}"))?;
        if response
            .content_length()
            .is_some_and(|len| len > MAX_ARCHIVE_BYTES)
        {
            return Err(format!("{url} is larger than {MAX_ARCHIVE_BYTES} bytes"));
        }
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|err| format!("cannot download {url}: {err}"))?;
            body.extend_from_slice(&chunk);
            if body.len() as u64 > MAX_ARCHIVE_BYTES {
                return Err(format!("{url} is larger than {MAX_ARCHIVE_BYTES} bytes"));
            }
        }
        Ok(body)
    }
}

/// The tools folder: `~/.connor/tools`.
#[derive(Clone, Debug)]
pub struct ToolStore {
    root: PathBuf,
}

impl ToolStore {
    /// The store under a home folder.
    pub fn under_home(home: &Path) -> Self {
        Self::new(home.join(".connor/tools"))
    }

    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The folder of the pinned version.
    pub fn dir(&self, tool: &PinnedTool) -> PathBuf {
        self.root.join(tool.name).join(tool.version)
    }

    /// The fetched program for this target, when it is there.
    pub fn installed(&self, tool: &PinnedTool) -> Option<PathBuf> {
        self.installed_for(tool, &PinnedTool::current_target())
    }

    /// The program of `target`'s build, when it is there.
    pub fn installed_for(&self, tool: &PinnedTool, target: &str) -> Option<PathBuf> {
        let asset = tool.asset_for(target)?;
        Some(self.dir(tool).join(asset.bin)).filter(|bin| bin.is_file())
    }

    /// True when the user said no to fetching this version.
    pub fn declined(&self, tool: &PinnedTool) -> bool {
        self.declined_file(tool).is_file()
    }

    /// Remembers a no, so later runs do not ask again.
    pub fn decline(&self, tool: &PinnedTool) -> Result<(), String> {
        let file = self.declined_file(tool);
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
        }
        std::fs::write(&file, "declined; delete this file to be asked again\n")
            .map_err(|err| format!("cannot write {}: {err}", file.display()))
    }

    fn declined_file(&self, tool: &PinnedTool) -> PathBuf {
        self.root
            .join(tool.name)
            .join(format!("declined-{}", tool.version))
    }

    /// Downloads, checks and unpacks the archive of this target; returns the program.
    /// A no-op when it is already there.
    pub fn install(
        &self,
        tool: &PinnedTool,
        downloader: &dyn Downloader,
    ) -> Result<PathBuf, String> {
        self.install_for(tool, &PinnedTool::current_target(), downloader)
    }

    /// [`Self::install`] for another target's build (a release bundle).
    pub fn install_for(
        &self,
        tool: &PinnedTool,
        target: &str,
        downloader: &dyn Downloader,
    ) -> Result<PathBuf, String> {
        let asset = tool
            .asset_for(target)
            .ok_or_else(|| format!("{} {} has no build for {target}", tool.name, tool.version))?;
        self.install_asset(tool, asset, downloader)
    }

    fn install_asset(
        &self,
        tool: &PinnedTool,
        asset: &ToolAsset,
        downloader: &dyn Downloader,
    ) -> Result<PathBuf, String> {
        let dir = self.dir(tool);
        let bin = dir.join(asset.bin);
        if bin.is_file() {
            return Ok(bin);
        }
        let bytes = downloader.get(asset.url)?;
        let actual = hex(&Sha256::digest(&bytes));
        if actual != asset.sha256 {
            return Err(format!(
                "{} has sha256 {actual}, expected {}: not installed",
                asset.url, asset.sha256
            ));
        }
        let parent = self.root.join(tool.name);
        std::fs::create_dir_all(&parent)
            .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
        let tmp = parent.join(format!("{}.{}.tmp", tool.version, std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)
            .map_err(|err| format!("cannot create {}: {err}", tmp.display()))?;
        let installed = Archive::unpack(asset, &bytes, &tmp)
            .and_then(|()| Archive::make_executable(&tmp.join(asset.bin)))
            .and_then(|()| match std::fs::rename(&tmp, &dir) {
                Ok(()) => Ok(()),
                // Another process installed it first.
                Err(_) if bin.is_file() => Ok(()),
                Err(err) => Err(format!(
                    "cannot move the install to {}: {err}",
                    dir.display()
                )),
            });
        let _ = std::fs::remove_dir_all(&tmp);
        installed.map(|()| bin)
    }
}

/// Unpacking, never outside the destination folder.
struct Archive;

impl Archive {
    fn unpack(asset: &ToolAsset, bytes: &[u8], dest: &Path) -> Result<(), String> {
        let bad = |err: &dyn std::fmt::Display| format!("cannot unpack {}: {err}", asset.url);
        match asset.kind {
            ArchiveKind::Gz => {
                let out = Self::inside(dest, asset.bin)?;
                let mut program = Vec::new();
                flate2::read::GzDecoder::new(bytes)
                    .take(MAX_ARCHIVE_BYTES * 4)
                    .read_to_end(&mut program)
                    .map_err(|err| bad(&err))?;
                std::fs::write(&out, program).map_err(|err| bad(&err))
            }
            ArchiveKind::TarGz => {
                let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
                archive.set_preserve_permissions(true);
                // `unpack` refuses entries that would land outside `dest`.
                archive.unpack(dest).map_err(|err| bad(&err))
            }
            ArchiveKind::Zip => {
                let mut archive =
                    zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|err| bad(&err))?;
                // `extract` refuses entries that would land outside `dest`.
                archive.extract(dest).map_err(|err| bad(&err))
            }
        }
    }

    /// `dest/<relative>` when `relative` stays inside `dest`.
    fn inside(dest: &Path, relative: &str) -> Result<PathBuf, String> {
        let path = Path::new(relative);
        let plain = path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)));
        if !plain || relative.is_empty() {
            return Err(format!("`{relative}` is not a plain relative path"));
        }
        Ok(dest.join(path))
    }

    fn make_executable(bin: &Path) -> Result<(), String> {
        if !bin.is_file() {
            return Err(format!("the archive has no `{}`", bin.display()));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(bin)
                .map_err(|err| format!("cannot read {}: {err}", bin.display()))?
                .permissions();
            perms.set_mode(perms.mode() | 0o755);
            std::fs::set_permissions(bin, perms)
                .map_err(|err| format!("cannot make {} executable: {err}", bin.display()))?;
        }
        Ok(())
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{byte:02x}"));
    }
    out
}
