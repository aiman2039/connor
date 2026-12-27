"""Tests of the Harbor adapter. No network, no model, no container.

    uv run --python 3.12 --with harbor==0.31.0 --with pytest pytest bench/harbor
"""

import asyncio
import json
import shlex
from pathlib import Path

import pytest
from harbor.environments.base import ExecResult
from harbor.models.agent.context import AgentContext

from connor_harbor import BINARY, BWRAP_PROBE, Connor

REPLAY = Path(__file__).parents[2] / "apps/backend/tests/fixtures/replay/edit_in_scope"
MODEL = "openrouter/deepseek/deepseek-v4.1-flash-1214"
KEY = {"OPENROUTER_API_KEY": "test-key"}


class FakeEnvironment:
    """Records what the adapter runs and uploads. A command in `fails` exits 1."""

    default_user = None

    def __init__(self, fails: str = "") -> None:
        self.fails = fails
        self.commands: list[str] = []
        self.envs: list[dict[str, str]] = []
        self.uploads: list[tuple[str, str]] = []

    async def exec(self, command, user=None, env=None, cwd=None, timeout_sec=None):
        self.commands.append(command)
        self.envs.append(env or {})
        failed = bool(self.fails) and self.fails in command
        return ExecResult(stdout="", stderr="boom" if failed else "", return_code=failed)

    async def upload_file(self, source, target):
        self.uploads.append((Path(source).name, str(target)))


@pytest.fixture(autouse=True)
def no_host_credentials(monkeypatch):
    for provider in ("ANTHROPIC", "OPENAI", "OPENROUTER"):
        monkeypatch.delenv(f"{provider}_API_KEY", raising=False)
        monkeypatch.delenv(f"{provider}_BASE_URL", raising=False)


def agent(tmp_path: Path, model: str = MODEL, env: dict | None = None, **kwargs):
    return Connor(logs_dir=tmp_path, model_name=model, extra_env=env or KEY, **kwargs)


def run(connor: Connor, instruction: str = "Fix it") -> tuple[list[str], dict]:
    environment = FakeEnvironment()
    asyncio.run(connor.run(instruction, environment, AgentContext()))
    command = environment.commands[-1]
    return shlex.split(command[command.index(BINARY) :]), environment.envs[-1]


def write_calls(logs: Path, usages: list[dict]) -> None:
    (logs / "calls").mkdir()
    for at, usage in enumerate(usages, 1):
        call = {"version": 1, "request": {}, "response": {"usage": usage}}
        (logs / "calls" / f"{at:04}.json").write_text(json.dumps(call))


def usage(fresh: int, output: int, read: int = 0, write: int = 0) -> dict:
    return {
        "input_tokens": fresh,
        "output_tokens": output,
        "cache_read_tokens": read,
        "cache_write_tokens": write,
    }


def test_chat_runs_unattended_in_the_task_tree(tmp_path):
    words, env = run(agent(tmp_path), "--fix 'this'; $(rm x)")
    assert words[1:3] == ["chat", "--no-worktree"]
    assert "--max-steps=500" in words
    assert "--provider=openrouter" in words
    assert "--model=deepseek/deepseek-v4.1-flash-1214" in words
    assert words[words.index("--") + 1] == "--fix 'this'; $(rm x)"
    assert "</dev/null" in words
    assert env["OPENROUTER_API_KEY"] == "test-key"
    assert env["CONNOR_TRUST_REPO"] == "1"
    assert env["CONNOR_PERMISSIONS"] == "auto"
    assert env["CONNOR_SANDBOX"] == "off"
    assert env["CONNOR_RECORD"] == "/logs/agent/calls"


def test_base_url_reaches_connor(tmp_path):
    _, env = run(agent(tmp_path, base_url="http://localhost:9/v1"))
    assert env["OPENROUTER_BASE_URL"] == "http://localhost:9/v1"


def test_effort_is_for_anthropic_only(tmp_path):
    key = {"ANTHROPIC_API_KEY": "k"}
    model = "anthropic/claude-haiku-5-5"
    words, _ = run(agent(tmp_path, model, key, reasoning_effort="low"))
    assert "--effort=low" in words
    with pytest.raises(ValueError, match="no reasoning effort"):
        run(agent(tmp_path, reasoning_effort="low"))


def test_other_providers_are_refused(tmp_path):
    with pytest.raises(ValueError, match="no provider 'groq'"):
        run(agent(tmp_path, "groq/some-model", {"GROQ_API_KEY": "k"}))


def test_install_unpacks_an_archive_and_copies_a_binary(tmp_path):
    archive = tmp_path / "connor-0.1.0-x86_64-unknown-linux-gnu.tar.gz"
    binary = tmp_path / "connor"
    for package, target in ((archive, "/tmp/connor.tar.gz"), (binary, BINARY)):
        package.touch()
        environment = FakeEnvironment()
        asyncio.run(agent(tmp_path, package=str(package)).install(environment))
        assert environment.uploads == [(package.name, target)]
        unpacked = any("tar -xzf" in command for command in environment.commands)
        assert unpacked == (package == archive)


def test_install_needs_a_package(tmp_path):
    with pytest.raises(ValueError, match="--ak package="):
        asyncio.run(agent(tmp_path).install(FakeEnvironment()))
    with pytest.raises(ValueError, match="not found"):
        asyncio.run(agent(tmp_path, package="/nope").install(FakeEnvironment()))


def test_setup_stops_when_the_binary_or_bwrap_cannot_run(tmp_path):
    with pytest.raises(RuntimeError, match="glibc.*boom"):
        asyncio.run(agent(tmp_path).configure(FakeEnvironment(fails="--version")))
    with pytest.raises(RuntimeError, match="bwrap cannot run"):
        connor = agent(tmp_path, sandbox="bwrap")
        asyncio.run(connor.configure(FakeEnvironment(fails=BWRAP_PROBE)))
    _, env = run(agent(tmp_path, sandbox="bwrap"))
    assert env["CONNOR_SANDBOX"] == "on"


def test_usage_reads_connors_recording_format(tmp_path):
    """The fixture is a real recording: a change of the format fails here."""
    (tmp_path / "calls").symlink_to(REPLAY)
    context = AgentContext()
    agent(tmp_path).populate_context_post_run(context)
    assert (context.n_input_tokens, context.n_output_tokens) == (360, 60)
    assert context.metadata["model_calls"] == 3


def test_cached_tokens_are_counted_once(tmp_path):
    write_calls(tmp_path, [usage(1000, 10), usage(2000, 20, read=1500)])
    context = AgentContext()
    prices = {"price_input": 1.0, "price_output": 10.0, "price_cache_read": 0.1}
    agent(tmp_path, **prices).populate_context_post_run(context)
    assert context.n_input_tokens == 3000
    assert context.n_cache_tokens == 1500
    # 1500 fresh, 1500 cached, 30 out.
    assert context.cost_usd == pytest.approx((1500 + 150 + 300) / 1_000_000)


def test_anthropic_counts_cached_tokens_apart(tmp_path):
    write_calls(tmp_path, [usage(100, 10, read=1000, write=500)])
    context = AgentContext()
    connor = agent(tmp_path, "anthropic/claude-haiku-5-5", {"ANTHROPIC_API_KEY": "k"})
    connor.populate_context_post_run(context)
    assert context.n_input_tokens == 1600
    assert context.cost_usd is None, "no prices: unknown, not 0"


def test_a_cut_off_run_keeps_the_usage_of_its_whole_records(tmp_path):
    write_calls(tmp_path, [usage(100, 10)])
    (tmp_path / "calls" / "0002.json").write_text('{"version": 1, "resp')
    (tmp_path / "connor.txt").write_text("text\n! stopped after 500 model calls; continue")
    context = AgentContext()
    agent(tmp_path).populate_context_post_run(context)
    assert context.n_input_tokens == 100
    assert context.metadata == {
        "model_calls": 1,
        "unreadable_calls": 1,
        "step_limit": True,
    }


def test_a_run_without_calls_reports_no_usage(tmp_path):
    context = AgentContext()
    agent(tmp_path).populate_context_post_run(context)
    assert context.n_input_tokens is None
    assert context.cost_usd is None
