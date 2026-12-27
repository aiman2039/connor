"""Harbor adapter: runs `connor chat` as an installed agent in a task container.

    harbor run -a connor_harbor:Connor -m openrouter/<vendor>/<model> --ak package=<file> …

See README.md in this folder.
"""

import json
import re
import shlex
from pathlib import Path
from typing import Any, Literal, override

from pydantic import Field

from harbor.agents.agent_auth_resolution import (
    ModelConnectionSpec,
    require_model_api_key,
)
from harbor.agents.capabilities import AgentCapabilities
from harbor.agents.installed.base import (
    BaseInstalledAgent,
    PackageSpec,
    with_prompt_template,
)
from harbor.agents.options import InstalledAgentOptions
from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext
from harbor.models.model_api_format import ModelApiFormat

PROVIDERS = ("anthropic", "openai", "openrouter")
"""Connor's API providers; the names are the same in Harbor."""

INSTALL_DIR = "/opt/connor"
BINARY = f"{INSTALL_DIR}/connor"

# The probe Connor itself uses (`Sandbox::bubblewrap_works`).
BWRAP_PROBE = "bwrap --ro-bind / / --dev /dev --proc /proc --die-with-parent -- true"


class ConnorOptions(InstalledAgentOptions):
    package: str | None = Field(
        default=None,
        description="Linux build of Connor on this machine: a release archive "
        "(connor-<version>-<target>.tar.gz, with the indexers) or a bare binary. "
        "Required unless skip_install is set.",
    )
    max_steps: int = Field(
        default=500, gt=0, description="Model calls before Connor stops."
    )
    sandbox: Literal["off", "bwrap"] = Field(
        default="off",
        description="off: the task container is the only sandbox. bwrap: Connor's "
        "own sandbox; setup fails if bwrap cannot run in the container.",
    )
    price_input: float | None = Field(
        default=None, ge=0, description="USD per million input tokens."
    )
    price_output: float | None = Field(
        default=None, ge=0, description="USD per million output tokens."
    )
    price_cache_read: float | None = Field(
        default=None,
        ge=0,
        description="USD per million cached input tokens. Default: price_input.",
    )
    price_cache_write: float | None = Field(
        default=None,
        ge=0,
        description="USD per million cache write tokens. Default: price_input.",
    )


class Connor(BaseInstalledAgent):
    capabilities = AgentCapabilities(base_url=True, reasoning_effort=True)
    options_model = ConnorOptions
    options: ConnorOptions
    MODEL_CONNECTION = ModelConnectionSpec(
        default_api_format_by_provider={
            "anthropic": ModelApiFormat.ANTHROPIC_MESSAGES,
            "openai": ModelApiFormat.OPENAI_RESPONSES,
            "openrouter": ModelApiFormat.OPENAI_RESPONSES,
        },
        api_key_destination_names={p: f"{p.upper()}_API_KEY" for p in PROVIDERS},
        base_url_destination_names={p: f"{p.upper()}_BASE_URL" for p in PROVIDERS},
    )
    SYSTEM_PACKAGES = {
        **BaseInstalledAgent.SYSTEM_PACKAGES,
        "bubblewrap": PackageSpec(
            commands=("bwrap",),
            packages={m: ("bubblewrap",) for m in ("apt-get", "dnf", "yum", "apk")},
        ),
    }

    @staticmethod
    @override
    def name() -> str:
        return "connor"

    @classmethod
    @override
    def check_model_credentials(cls, connection, *, kwargs, env, explicit_env=None):
        require_model_api_key(connection, cls.name())

    @override
    def get_version_command(self) -> str | None:
        return f"{BINARY} --version"

    @override
    def parse_version(self, stdout: str) -> str:
        return stdout.strip().removeprefix("connor ")

    @override
    async def install(self, environment: BaseEnvironment) -> None:
        package = self._package()
        await self.ensure_system_dependencies(environment, ("git", "ca_certificates"))
        if self.options.sandbox == "bwrap":
            await self.ensure_system_dependencies(environment, ("bubblewrap",))
        await self.exec_as_root(environment, command=f"mkdir -p {INSTALL_DIR}")
        if package.name.endswith(".tar.gz"):
            archive = "/tmp/connor.tar.gz"
            await environment.upload_file(package, archive)
            unpack = f"tar -xzf {archive} -C {INSTALL_DIR} --strip-components=1"
            await self.exec_as_root(environment, command=f"{unpack} && rm {archive}")
        else:
            await environment.upload_file(package, BINARY)
        await self.exec_as_root(
            environment,
            command=f"chmod 755 {BINARY} && chmod -R a+rX {INSTALL_DIR}",
        )

    @override
    async def configure(self, environment: BaseEnvironment) -> None:
        await self._require_runs(
            environment,
            command=f"{BINARY} --version",
            problem="the Connor binary does not run in this image (another CPU, "
            "musl, or a glibc older than the one it was built on)",
        )
        if self.options.sandbox == "bwrap":
            await self._require_runs(
                environment,
                command=BWRAP_PROBE,
                problem="bwrap cannot run in this container, so Connor would run "
                "commands without its sandbox; use sandbox=off or allow user "
                "namespaces",
            )

    @with_prompt_template
    @override
    async def run(
        self, instruction: str, environment: BaseEnvironment, context: AgentContext
    ) -> None:
        connection = self.model_connection
        self._require_supported(connection.provider)
        if self.mcp_servers or self.skills_dir:
            self.logger.warning("Connor adapter: MCP servers and skills are not passed")

        chat = [
            BINARY,
            "chat",
            "--no-worktree",
            f"--max-steps={self.options.max_steps}",
            f"--provider={connection.provider}",
            f"--model={connection.model_id}",
        ]
        if self.options.reasoning_effort:
            chat.append(f"--effort={self.options.reasoning_effort}")
        # `--`: an instruction may start with a dash.
        chat += ["--", instruction]

        logs = self.environment_logs_dir
        # Only Connor's own errors go to Harbor: it searches the output for provider
        # errors, and the transcript holds model text and tool output. No input: a
        # question that is still asked is answered "deny" or "the agent decides".
        await self.exec_as_agent(
            environment,
            command=(
                f"{shlex.join(chat)} </dev/null >{logs}/connor.txt 2>{logs}/connor.err; "
                f"code=$?; cat {logs}/connor.err >&2; exit $code"
            ),
            env={
                **connection.env,
                "CONNOR_TRUST_REPO": "1",
                "CONNOR_PERMISSIONS": "auto",
                "CONNOR_SANDBOX": "off" if self.options.sandbox == "off" else "on",
                "CONNOR_FETCH_TOOLS": "off",
                "CONNOR_NOTIFY": "off",
                "CONNOR_FEEDBACK": "off",
                # One file per model call, written as it ends: a run that is cut off by
                # a timeout still has its usage. No keys or headers in it.
                "CONNOR_RECORD": f"{logs}/calls",
            },
        )

    @override
    def populate_context_post_run(self, context: AgentContext) -> None:
        usages, unreadable = self._recorded_usage()
        if unreadable:
            self.logger.warning(f"Connor: {unreadable} unreadable call record(s)")
        context.metadata = {
            "model_calls": len(usages),
            "unreadable_calls": unreadable,
            "step_limit": self._hit_step_limit(),
        }
        if not usages:
            return

        def total(key: str) -> int:
            return sum(usage[key] for usage in usages)

        cache_read = total("cache_read_tokens")
        cache_write = total("cache_write_tokens")
        fresh = total("input_tokens")
        # The Responses API counts cached tokens inside `input_tokens`, Anthropic
        # counts them apart (`Usage::fresh_input`).
        if self.model_connection.provider != "anthropic":
            fresh = max(fresh - cache_read, 0)
        output = total("output_tokens")

        context.n_input_tokens = fresh + cache_read + cache_write
        context.n_cache_tokens = cache_read
        context.n_output_tokens = output
        context.cost_usd = self._cost(fresh, cache_read, cache_write, output)

    def _package(self) -> Path:
        if not self.options.package:
            raise ValueError("Connor needs --ak package=<release .tar.gz or binary>")
        package = Path(self.options.package).expanduser()
        if not package.is_file():
            raise ValueError(f"Connor package not found: {package}")
        return package

    def _require_supported(self, provider: str | None) -> None:
        if provider not in PROVIDERS:
            raise ValueError(
                f"Connor has no provider '{provider}'; use one of {', '.join(PROVIDERS)}"
            )
        if self.options.reasoning_effort and provider != "anthropic":
            raise ValueError(
                f"Connor sends no reasoning effort to {provider}; omit reasoning_effort"
            )

    async def _require_runs(
        self, environment: BaseEnvironment, *, command: str, problem: str
    ) -> None:
        result = await environment.exec(command=command)
        if result.return_code != 0:
            output = f"{result.stdout or ''}{result.stderr or ''}".strip()
            raise RuntimeError(f"{problem}: {output}")

    def _recorded_usage(self) -> tuple[list[dict[str, Any]], int]:
        """The usage of each recorded call, and how many records cannot be read (the
        run was killed while Connor wrote one)."""
        usages, unreadable = [], 0
        for path in sorted((self.logs_dir / "calls").glob("*.json")):
            try:
                usages.append(json.loads(path.read_text())["response"]["usage"])
            except (ValueError, KeyError):
                unreadable += 1
        return usages, unreadable

    def _hit_step_limit(self) -> bool:
        transcript = self.logs_dir / "connor.txt"
        if not transcript.is_file():
            return False
        text = transcript.read_text(errors="replace")
        return bool(re.search(r"^! stopped after \d+ model calls;", text, re.MULTILINE))

    def _cost(
        self, fresh: int, cache_read: int, cache_write: int, output: int
    ) -> float | None:
        """`None` without prices: an unknown cost is never reported as 0."""
        price = self.options
        if price.price_input is None or price.price_output is None:
            return None

        def or_input(value: float | None) -> float:
            return price.price_input if value is None else value

        return (
            fresh * price.price_input
            + cache_read * or_input(price.price_cache_read)
            + cache_write * or_input(price.price_cache_write)
            + output * price.price_output
        ) / 1_000_000
