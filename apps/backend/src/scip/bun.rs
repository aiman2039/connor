//! The JavaScript indexers without Node (#795): a pinned Bun from upstream, and each
//! indexer installed by that Bun from a lockfile kept in this repo
//! (`bun install --frozen-lockfile --ignore-scripts`: every package version and sha512
//! is fixed), then started through a small launcher that runs it with that Bun.
//! The ACP adapters of the Claude and Codex CLI instances use the same install, without
//! their optional packages (the vendor's own CLI, which the user installs).

use std::path::Path;
use std::time::Duration;

use crate::process::{MAX_STREAM_BYTES, ProcessHelpers, ProcessRequest};
use crate::tools::{ArchiveKind, Downloader, PinnedTool, ToolAsset, ToolStore};

const INSTALL_TIMEOUT: Duration = Duration::from_mins(10);

/// The pinned Bun runtime (`scripts/tool-pins.sh` updates it). x64 builds are the
/// `baseline` ones, which run on CPUs without AVX2.
pub const BUN: PinnedTool = PinnedTool {
    name: "bun",
    version: "1.4.4",
    assets: &[
        ToolAsset {
            target: "macos-aarch64",
            url: "https://github.com/oven-sh/bun/releases/download/bun-v1.4.4/bun-darwin-aarch64.zip",
            sha256: "c240d7f0ccb90c263a849fcdb09b7ee62630d921348ed6aafda86b9d577bc510",
            kind: ArchiveKind::Zip,
            bin: "bun-darwin-aarch64/bun",
        },
        ToolAsset {
            target: "macos-x86_64",
            url: "https://github.com/oven-sh/bun/releases/download/bun-v1.4.4/bun-darwin-x64-baseline.zip",
            sha256: "d4a155adfbfd09155eb3ba05c9e3a544f39297d7a68616d3c7759f67ab5c47dc",
            kind: ArchiveKind::Zip,
            bin: "bun-darwin-x64-baseline/bun",
        },
        ToolAsset {
            target: "linux-x86_64",
            url: "https://github.com/oven-sh/bun/releases/download/bun-v1.4.4/bun-linux-x64-baseline.zip",
            sha256: "e0446eb55995772eb9894bebae9a6be368d985a8b9271ee124486f9946eedd76",
            kind: ArchiveKind::Zip,
            bin: "bun-linux-x64-baseline/bun",
        },
        ToolAsset {
            target: "linux-aarch64",
            url: "https://github.com/oven-sh/bun/releases/download/bun-v1.4.4/bun-linux-aarch64.zip",
            sha256: "baa6bb36f51d6e58561e02bbea825038a9df454f673d6d776e8bbf86f8c7850e",
            kind: ArchiveKind::Zip,
            bin: "bun-linux-aarch64/bun",
        },
        ToolAsset {
            target: "windows-x86_64",
            url: "https://github.com/oven-sh/bun/releases/download/bun-v1.4.4/bun-windows-x64-baseline.zip",
            sha256: "0f20ce6674d4f2dbcc8c5d59fdf99f7ba45f8c3b367e0f5781cbfa30a1c78d99",
            kind: ArchiveKind::Zip,
            bin: "bun-windows-x64-baseline/bun.exe",
        },
    ],
};

/// An npm program that Bun installs from a fixed lockfile and runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BunPackage {
    /// The program name: the launcher is `node_modules/.bin/<program>`, the install
    /// folder `~/.connor/tools/<program>/<version>/`.
    pub program: &'static str,
    /// The indexer's npm version, as pinned in `package_json` and `lock`.
    pub version: &'static str,
    pub package_json: &'static str,
    /// The `bun.lock` that fixes every package and its sha512.
    pub lock: &'static str,
    /// The script Bun runs, relative to `node_modules`.
    pub entry: &'static str,
    /// Installs no optional package (`--omit optional`).
    pub skip_optional: bool,
}

/// `@sourcegraph/scip-typescript` at [`super::SCIP_TYPESCRIPT_VERSION`].
pub const SCIP_TYPESCRIPT_BUN: BunPackage = BunPackage {
    program: "scip-typescript",
    version: super::SCIP_TYPESCRIPT_VERSION,
    package_json: "{\n  \"private\": true,\n  \"dependencies\": {\n    \"@sourcegraph/scip-typescript\": \"0.4.0\"\n  }\n}\n",
    lock: include_str!("bun_locks/scip-typescript.lock"),
    entry: "@sourcegraph/scip-typescript/dist/src/main.js",
    skip_optional: false,
};

/// `@sourcegraph/scip-python`: Pyright-based, so it needs no Python either (Connor
/// passes an empty environment).
pub const SCIP_PYTHON_BUN: BunPackage = BunPackage {
    program: "scip-python",
    version: "0.6.8",
    package_json: "{\n  \"private\": true,\n  \"dependencies\": {\n    \"@sourcegraph/scip-python\": \"0.6.8\"\n  }\n}\n",
    lock: include_str!("bun_locks/scip-python.lock"),
    entry: "@sourcegraph/scip-python/index.js",
    skip_optional: false,
};

/// The ACP adapter of the `claude-cli` driver. Its optional packages are the Claude Code
/// binaries: the adapter runs the user's own `claude` (`CLAUDE_CODE_EXECUTABLE`).
pub const CLAUDE_AGENT_ACP_BUN: BunPackage = BunPackage {
    program: "claude-agent-acp",
    version: "0.103.0",
    package_json: "{\n  \"private\": true,\n  \"dependencies\": {\n    \"@agentclientprotocol/claude-agent-acp\": \"0.103.0\"\n  }\n}\n",
    lock: include_str!("bun_locks/claude-agent-acp.lock"),
    entry: "@agentclientprotocol/claude-agent-acp/dist/index.js",
    skip_optional: true,
};

/// The ACP adapter of the `codex-cli` driver. Its optional packages are the Codex
/// binaries: the adapter runs the user's own `codex` (`CODEX_PATH`).
pub const CODEX_ACP_BUN: BunPackage = BunPackage {
    program: "codex-acp",
    version: "2.6.0",
    package_json: "{\n  \"private\": true,\n  \"dependencies\": {\n    \"@agentclientprotocol/codex-acp\": \"2.6.0\"\n  }\n}\n",
    lock: include_str!("bun_locks/codex-acp.lock"),
    entry: "@agentclientprotocol/codex-acp/dist/index.js",
    skip_optional: true,
};

impl BunPackage {
    /// The launcher in an install folder.
    pub fn launcher(&self, dir: &Path) -> std::path::PathBuf {
        #[cfg(windows)]
        let name = format!("{}.cmd", self.program);
        #[cfg(not(windows))]
        let name = self.program.to_string();
        dir.join("node_modules/.bin").join(name)
    }
}

/// Where a Bun package goes: `store` for `target`, installed with the Bun of `host`
/// (this machine). A normal fetch has one store and this machine's target.
pub struct ToolPlace<'a> {
    pub store: &'a ToolStore,
    pub target: &'a str,
    pub host: &'a ToolStore,
}

pub struct BunInstall;

impl BunInstall {
    /// Installs `package` into `prefix` (a folder of `place.store`: `<root>/<program>/<x>`)
    /// from its lockfile with the Bun of this machine (from `host`), and writes the
    /// launcher `node_modules/.bin/<program>`, which runs the Bun of `place.target` from
    /// the same store. Fetches both Buns when they are not there.
    pub fn install(
        place: &ToolPlace<'_>,
        prefix: &Path,
        package: &BunPackage,
        downloader: &dyn Downloader,
    ) -> Result<(), String> {
        place.store.install_for(&BUN, place.target, downloader)?;
        let bun = place.host.install(&BUN, downloader)?;
        let write = |name: &str, text: &str| {
            std::fs::write(prefix.join(name), text)
                .map_err(|err| format!("cannot write {name} in {}: {err}", prefix.display()))
        };
        write("package.json", package.package_json)?;
        write("bun.lock", package.lock)?;
        let omit: &[&str] = if package.skip_optional {
            &["--omit", "optional"]
        } else {
            &[]
        };
        let argv: Vec<String> = [
            bun.to_string_lossy().as_ref(),
            "install",
            "--frozen-lockfile",
            "--ignore-scripts",
            "--no-progress",
            "--no-summary",
        ]
        .iter()
        .chain(omit)
        .map(|arg| (*arg).to_string())
        .collect();
        let output = ProcessHelpers::run_blocking(ProcessRequest {
            argv: &argv,
            cwd: prefix,
            stdin: None,
            env: &[],
            timeout: INSTALL_TIMEOUT,
            max_stream_bytes: MAX_STREAM_BYTES,
        })
        .map_err(|err| format!("cannot run bun: {err}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let tail: Vec<&str> = stderr.lines().rev().take(3).collect();
            return Err(format!(
                "bun install failed ({}): {}",
                output.status,
                tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
            ));
        }
        if !prefix.join("node_modules").join(package.entry).is_file() {
            return Err(format!(
                "bun install made no `node_modules/{}`",
                package.entry
            ));
        }
        let target_bun = BUN
            .asset_for(place.target)
            .ok_or_else(|| format!("bun {} has no build for {}", BUN.version, place.target))?;
        Self::write_launcher(prefix, target_bun.bin, package)
    }

    /// `node_modules/.bin/<program>`: runs the entry script with the pinned Bun
    /// (`bun_bin`: its path in the Bun version folder). Both are found from the launcher's
    /// own place (four folders below the store root), so the store can move: a release
    /// bundle, a renamed install folder. Writes the POSIX launcher and the Windows `.cmd`
    /// launcher, so one bundle serves every target it is packed for.
    fn write_launcher(prefix: &Path, bun_bin: &str, package: &BunPackage) -> Result<(), String> {
        let bin_dir = prefix.join("node_modules/.bin");
        std::fs::create_dir_all(&bin_dir)
            .map_err(|err| format!("cannot create {}: {err}", bin_dir.display()))?;
        let launcher = bin_dir.join(package.program);
        let cmd_launcher = bin_dir.join(format!("{}.cmd", package.program));
        // Bun links the package's own bin here, which needs Node: replace it.
        let _ = std::fs::remove_file(&launcher);
        let _ = std::fs::remove_file(&cmd_launcher);
        let text = format!(
            "#!/bin/sh\n# Written by Connor: runs {} with the pinned Bun, no Node needed.\nhere=$(dirname \"$0\")\nexec \"$here/../../../../bun/{}/{bun_bin}\" \"$here/../{}\" \"$@\"\n",
            package.program, BUN.version, package.entry
        );
        std::fs::write(&launcher, text)
            .map_err(|err| format!("cannot write {}: {err}", launcher.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))
                .map_err(|err| format!("cannot make {} executable: {err}", launcher.display()))?;
        }
        let bun_win = bun_bin.replace('/', "\\");
        let entry_win = package.entry.replace('/', "\\");
        let cmd = format!(
            "@echo off\r\nrem Written by Connor: runs {} with the pinned Bun, no Node needed.\r\n\"%~dp0..\\..\\..\\..\\bun\\{}\\{}\" \"%~dp0..\\{}\" %*\r\n",
            package.program, BUN.version, bun_win, entry_win
        );
        std::fs::write(&cmd_launcher, cmd)
            .map_err(|err| format!("cannot write {}: {err}", cmd_launcher.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bun_has_an_archive_per_release_target_and_the_lock_pins_the_indexer() {
        for target in [
            "macos-aarch64",
            "macos-x86_64",
            "linux-x86_64",
            "linux-aarch64",
            "windows-x86_64",
        ] {
            let asset = BUN.asset_for(target).unwrap();
            assert!(
                asset.url.contains(&format!("bun-v{}", BUN.version)),
                "{target}"
            );
            assert_eq!(asset.sha256.len(), 64);
            let wants_exe = target.starts_with("windows");
            assert_eq!(asset.bin.ends_with("bun.exe"), wants_exe, "{target}");
            assert!(asset.bin.ends_with("/bun") || asset.bin.ends_with("/bun.exe"));
        }
        for (package, npm, at_least) in [
            (SCIP_TYPESCRIPT_BUN, "@sourcegraph/scip-typescript", 5),
            (SCIP_PYTHON_BUN, "@sourcegraph/scip-python", 40),
            (
                CLAUDE_AGENT_ACP_BUN,
                "@agentclientprotocol/claude-agent-acp",
                100,
            ),
            (CODEX_ACP_BUN, "@agentclientprotocol/codex-acp", 20),
        ] {
            let pin = format!("\"{npm}\": \"{}\"", package.version);
            assert!(package.package_json.contains(&pin), "{npm}");
            assert!(package.lock.contains(&pin), "{npm}");
            assert!(package.entry.starts_with(npm), "{npm}");
            // Every package of the lock carries its sha512.
            let packages = package.lock.matches("\"sha512-").count();
            assert!(packages >= at_least, "{npm}: {packages}");
        }
        assert_eq!(
            SCIP_TYPESCRIPT_BUN.version,
            super::super::SCIP_TYPESCRIPT_VERSION
        );
        // The vendor CLI binaries are optional packages of the adapters: never installed.
        for (adapter, vendor) in [
            (
                CLAUDE_AGENT_ACP_BUN,
                "\"@anthropic-ai/claude-agent-sdk-darwin-arm64\"",
            ),
            (CODEX_ACP_BUN, "\"@openai/codex-darwin-arm64\""),
        ] {
            assert!(adapter.skip_optional, "{}", adapter.program);
            let optional = adapter.lock.split("\"optionalDependencies\"").nth(1);
            assert!(
                optional.is_some_and(|rest| rest.split('}').next().unwrap().contains(vendor)),
                "{vendor}"
            );
        }
    }

    #[test]
    fn the_launcher_finds_bun_and_the_entry_from_its_own_place_after_a_move() {
        use std::os::unix::fs::PermissionsExt;
        let base = crate::scope::TestRepo::new("bun-launcher");
        let root = base.join("tools");
        let prefix = root.join("scip-typescript/0.4.0");
        let bun = root.join("bun").join(BUN.version).join("it's bun/bun");
        std::fs::create_dir_all(bun.parent().unwrap()).unwrap();
        std::fs::write(&bun, "#!/bin/sh\necho \"ran $1 $2\"\n").unwrap();
        std::fs::set_permissions(&bun, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(&prefix).unwrap();
        BunInstall::write_launcher(&prefix, "it's bun/bun", &SCIP_TYPESCRIPT_BUN).unwrap();
        // The whole store moves (a release bundle unpacked elsewhere): it still runs.
        let moved = base.join("moved tools");
        std::fs::rename(&root, &moved).unwrap();
        let launcher = moved.join("scip-typescript/0.4.0/node_modules/.bin/scip-typescript");
        let cmd = std::fs::read_to_string(
            moved.join("scip-typescript/0.4.0/node_modules/.bin/scip-typescript.cmd"),
        )
        .unwrap();
        assert!(cmd.starts_with("@echo off\r\n"), "{cmd}");
        assert!(cmd.contains("bun\\1.4.4\\it's bun\\bun"), "{cmd}");
        let out = std::process::Command::new(&launcher)
            .arg("index")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            stdout.trim(),
            format!(
                "ran {}/../@sourcegraph/scip-typescript/dist/src/main.js index",
                launcher.parent().unwrap().display()
            )
        );
    }
}
