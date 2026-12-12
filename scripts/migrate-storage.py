#!/usr/bin/env python3
"""Move agent-stat storage and hooks to the rc-troll names.

Dry run by default. Pause Syncthing on both machines before --apply.
The old hosts link remains until all hooks already in flight finish.
This maintenance command requires Python 3.11. The stream helper requires Python 3.9.
"""

from __future__ import annotations

import argparse
import ctypes
import importlib.util
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import stat
import subprocess
import sys

if sys.version_info < (3, 11):
    raise SystemExit(
        "Migration requires Python 3.11 or later. "
        "Use a 3.11 interpreter, for example /opt/homebrew/bin/python3."
    )

import tomllib  # noqa: E402

REPO = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("rc_troll_install", REPO / "install.py")
INSTALL = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(INSTALL)
SCRIPTS = ("rc-troll-hook.sh", "rc-troll-run-end.sh")
OLD_SCRIPTS = ("agent-stat-hook.sh", "agent-stat-run-end.sh")
OLD_LOCATIONS = (".local/state/agent-stat", ".agents/agent-stat")
NEW_LOCATION = ".local/state/rc-troll"
PROTOCOL = 2
MARKER = "migration-complete.json"


class MigrationError(Exception):
    """Stop before overwriting storage or changing an unknown configuration."""


def atomic_swap(first: Path, second: Path) -> None:
    if sys.platform != "darwin":
        raise MigrationError("atomic migration requires macOS renamex_np")
    library = ctypes.CDLL(None, use_errno=True)
    operation = library.renamex_np
    operation.argtypes = (ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint)
    operation.restype = ctypes.c_int
    if operation(os.fsencode(first), os.fsencode(second), 2) != 0:
        raise MigrationError(
            f"atomic directory swap failed (errno {ctypes.get_errno()})"
        )


def config_paths(home: Path, pattern: str) -> list[Path]:
    paths = {path.resolve(strict=True) for path in home.glob(pattern) if path.is_file()}
    for path in paths:
        if not path.is_relative_to(home):
            raise MigrationError("a config profile points outside the selected home")
    return sorted(paths)


def replacements(home: Path, old: Path, new: Path) -> dict[str, str]:
    changes = {
        "AGENT_STAT_DIR": "RC_TROLL_DIR",
        "AGENT_STAT_ROUTES": "RC_TROLL_ROUTES",
        "AGENT_STAT_MEMORY": "RC_TROLL_MEMORY",
        "AGENT_STAT_BASE_MEMORY": "RC_TROLL_BASE_MEMORY",
        "AGENT_STAT_CHECK_DIR": "RC_TROLL_CHECK_DIR",
        "TMUX_SIDEBAR_STATE_DIR": "RC_TROLL_TMUX_STATE_DIR",
        ".config/agent-stat": ".config/rc-troll",
    }
    roots = {old}
    for location in OLD_LOCATIONS:
        roots.add(home / location)
    new_relative = new.relative_to(home)
    for root in roots:
        relative = root.relative_to(home)
        for prefix, target in (
            (str(root), str(new)),
            (f"~/{relative}", f"~/{new_relative}"),
            (f"$HOME/{relative}", f"$HOME/{new_relative}"),
            (f"${{HOME}}/{relative}", f"${{HOME}}/{new_relative}"),
        ):
            for old_name, new_name in zip(OLD_SCRIPTS, SCRIPTS):
                changes[f"{prefix}/bin/{old_name}"] = f"{target}/bin/{new_name}"
            for new_name in SCRIPTS:
                changes[f"{prefix}/bin/{new_name}"] = f"{target}/bin/{new_name}"
            changes[f"{prefix}/bin/stream-events.py"] = f"{target}/bin/stream-events.py"
            changes[prefix] = target
    return changes


def registered_handlers(document: dict):
    hooks = document.get("hooks", {})
    if not isinstance(hooks, dict):
        raise MigrationError("registered hooks must be an object")
    for event, groups in hooks.items():
        if not isinstance(groups, list):
            raise MigrationError("registered hook groups must be lists")
        yield from group_handlers(event, groups)


def group_handlers(event: str, groups: list):
    for group_index, group in enumerate(groups):
        if not isinstance(group, dict) or not isinstance(group.get("hooks", []), list):
            raise MigrationError("registered hook group has an invalid shape")
        for handler_index, handler in enumerate(group.get("hooks", [])):
            if not isinstance(handler, dict):
                raise MigrationError("registered hook handler must be an object")
            yield event, group_index, handler_index, group, handler


def migrate_json(path: Path, changes: dict) -> tuple[dict, bytes | None, bytes]:
    original = path.read_bytes()
    document = json.loads(original)
    if not isinstance(document, dict):
        raise MigrationError("configuration JSON must be an object")
    changed = False
    for _, _, _, _, handler in registered_handlers(document):
        command = handler.get("command")
        if not isinstance(command, str):
            continue
        updated = replace_command(command, changes)
        changed |= updated != command
        handler["command"] = updated
    content = (
        (json.dumps(document, indent=2, ensure_ascii=False) + "\n").encode()
        if changed
        else None
    )
    return document, content, original


def replace_command(command: str, changes: dict) -> str:
    for previous, current in changes.items():
        command = command.replace(previous, current)
    return re.sub(r"\bagentstat_dir\b", "state_dir", command)


def trust_blocks(hooks_path: Path, document: dict, new: Path) -> dict[str, str]:
    blocks = {}
    for event, group_index, handler_index, group, handler in registered_handlers(
        document
    ):
        command = handler.get("command", "")
        if not isinstance(command, str) or not any(
            str(new / "bin" / name) in command for name in SCRIPTS
        ):
            continue
        label = INSTALL.CODEX_LABELS.get(event, event)
        matcher = None if label in INSTALL.CODEX_NO_MATCHER else group.get("matcher")
        digest = INSTALL.codex_trusted_hash(label, matcher, handler)
        key = f"{hooks_path}:{label}:{group_index}:{handler_index}"
        blocks[key] = INSTALL.state_block(
            hooks_path, label, group_index, handler_index, digest
        )
    return blocks


def migrate_toml(path: Path, updates: dict[str, str]) -> tuple[bytes | None, bytes]:
    original_bytes = path.read_bytes()
    original = original_bytes.decode()
    tomllib.loads(original)
    remaining = dict(updates)
    blocks = []
    for block in INSTALL.split_toml_blocks(original):
        header = INSTALL.STATE_HEADER.match(block[0].rstrip("\n"))
        key = header.group("key") if header else None
        blocks.append(remaining.pop(key) if key in remaining else "".join(block))
    updated = "".join(blocks) + "".join(remaining.values())
    tomllib.loads(updated)
    return (updated.encode() if updated != original else None), original_bytes


def completed(new: Path) -> dict | None:
    marker = new / MARKER
    if not marker.is_file() or marker.is_symlink():
        return None
    state = json.loads(marker.read_text())
    if state.get("protocol") != PROTOCOL or state.get("new") != str(new):
        return None
    return state


class Plan:
    def __init__(self, home: Path, bridge_callers: tuple[Path, ...] = ()):
        self.home = home.resolve(strict=True)
        # Files outside the agent profiles that run the end bridge, such as an
        # orchestrator config. Each one gets the new bridge path too.
        self.bridge_callers = bridge_callers
        self.new = self.home / NEW_LOCATION
        self.host = os.uname().nodename.removesuffix(".local")
        self.edits: dict[Path, bytes] = {}
        self.originals: dict[Path, bytes] = {}
        self.config_count = 0
        self.trust_count = 0
        marker = completed(self.new)
        if marker is not None:
            old = Path(marker["old"])
            if not old.is_relative_to(self.home):
                raise MigrationError("completed migration names storage outside home")
            self.old = old
            self.done = True
            return
        sources = [
            self.home / location
            for location in OLD_LOCATIONS
            if (self.home / location).is_dir()
            and not (self.home / location).is_symlink()
        ]
        if len(sources) > 1:
            raise MigrationError("both old storage directories exist; keep one")
        self.old = sources[0] if sources else self.home / OLD_LOCATIONS[0]
        self.done = False
        self.preflight()

    def preflight(self) -> None:
        if not self.old.is_dir() or self.old.is_symlink():
            raise MigrationError("old storage must be a real directory")
        if self.new.is_symlink() or (
            self.new.exists() and not self.empty_destination()
        ):
            raise MigrationError(
                "new storage already exists without a completed migration"
            )
        old_config = self.home / ".config/agent-stat"
        new_config = self.home / ".config/rc-troll"
        if old_config.exists() and (new_config.exists() or new_config.is_symlink()):
            raise MigrationError(
                "both old and new config directories exist; merge them"
            )
        scripts = self.old / "bin"
        if not scripts.is_dir() or scripts.is_symlink():
            raise MigrationError("old scripts must be a real directory")
        hosts = self.old / "hosts"
        if not hosts.is_dir() or hosts.is_symlink():
            raise MigrationError("old hosts must be a real directory")
        if any(not path.is_file() or path.is_symlink() for path in hosts.iterdir()):
            raise MigrationError("old hosts must contain only regular files")
        if any(character in str(self.new) for character in "'\n\r"):
            raise MigrationError("storage path cannot contain quotes or line breaks")
        for script in (INSTALL.hook_script(), INSTALL.bridge_script()):
            INSTALL.preflight(script)
        if not (REPO / "scripts/stream-events.py").is_file():
            raise MigrationError("stream helper is missing")
        self.plan_configs()
        targets = list(self.edits) + [self.old / "bin" / name for name in OLD_SCRIPTS]
        if any(
            path.with_name(path.name + ".rc-troll-migration").exists()
            for path in targets
        ):
            raise MigrationError("a staging file from another migration already exists")

    def empty_destination(self) -> bool:
        """The doctor creates the state directory and an empty logs directory."""
        if not self.new.is_dir():
            return False
        for path in self.new.iterdir():
            if (
                path.name != "logs"
                or path.is_symlink()
                or not path.is_dir()
                or any(path.iterdir())
            ):
                return False
        return True

    def plan_configs(self) -> None:
        changes = replacements(self.home, self.old, self.new)
        paths = config_paths(self.home, ".claude*/settings.json")
        codex_paths = config_paths(self.home, ".codex*/hooks.json")
        trust = {}
        for path in sorted(set(paths + codex_paths)):
            document, content, original = migrate_json(path, changes)
            self.originals[path] = original
            if content is not None:
                self.edits[path] = content
            if path in codex_paths:
                trust.update(trust_blocks(path, document, self.new))
        for path in config_paths(self.home, ".codex*/config.toml"):
            content, original = migrate_toml(path, trust)
            self.originals[path] = original
            if content is not None:
                self.edits[path] = content
        for pattern in (".config/remote-come-troll/*.toml", ".config/rc-troll/*.toml"):
            for path in config_paths(self.home, pattern):
                if path in self.originals:
                    continue
                original = path.read_bytes()
                text = original.decode()
                updated = replace_command(text, changes)
                if updated != text:
                    self.originals[path] = original
                    self.edits[path] = updated.encode()
        self.config_count = len(set(paths + codex_paths))
        self.trust_count = len(trust)
        for caller in self.bridge_callers:
            caller = caller.expanduser()
            if not caller.is_absolute():
                caller = self.home / caller
            if not caller.is_file():
                raise MigrationError(f"bridge caller is not a file: {caller}")
            resolved = caller.resolve(strict=True)
            if not resolved.is_relative_to(self.home):
                raise MigrationError("a bridge caller points outside the selected home")
            original_bytes = resolved.read_bytes()
            self.originals[resolved] = original_bytes
            original = original_bytes.decode()
            updated = replace_command(original, changes)
            if updated != original:
                self.edits[resolved] = updated.encode()

    def apply(self) -> None:
        if self.done:
            return
        if sys.platform != "darwin" or not hasattr(ctypes.CDLL(None), "renamex_np"):
            raise MigrationError("atomic migration requires macOS renamex_np")
        self.assert_unchanged()
        self.new.mkdir(parents=True, mode=0o700, exist_ok=True)
        os.chmod(self.new, 0o700)
        archive = self.new / "archive"
        archive.mkdir(mode=0o700)
        shutil.copytree(self.old, archive / "pre-migration", symlinks=True)
        self.backup_configs(archive)
        self.move_config_directory(archive)
        for script in (
            INSTALL.hook_script(),
            INSTALL.bridge_script(),
            REPO / "scripts/stream-events.py",
        ):
            INSTALL.deploy_script(script, self.new, True)
        (self.new / "hosts").symlink_to(self.new / "hosts")
        atomic_swap(self.old / "hosts", self.new / "hosts")
        self.write_launchers()
        self.archive_remote(archive)
        self.assert_unchanged()
        for path, content in self.edits.items():
            if path.read_bytes() != self.originals[path]:
                raise MigrationError(
                    "a config changed after preflight; backups remain in the new archive"
                )
            atomic_write(path, content)
        marker = (
            json.dumps(
                {"old": str(self.old), "new": str(self.new), "protocol": PROTOCOL}
            )
            + "\n"
        )
        atomic_write(self.new / MARKER, marker.encode(), 0o600)

    def assert_unchanged(self) -> None:
        if any(
            path.read_bytes() != content for path, content in self.originals.items()
        ):
            raise MigrationError("a config changed after preflight; repeat the dry run")

    def backup_configs(self, archive: Path) -> None:
        for path in self.edits:
            destination = archive / "config" / path.relative_to(self.home)
            destination.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            destination.write_bytes(self.originals[path])
            os.chmod(destination, 0o600)

    def move_config_directory(self, archive: Path) -> None:
        old = self.home / ".config/agent-stat"
        new = self.home / ".config/rc-troll"
        if not old.exists():
            return
        if old.is_symlink() or not old.is_dir():
            raise MigrationError("old config must be a real directory")
        if new.exists() or new.is_symlink():
            raise MigrationError(
                "both old and new config directories exist; merge them"
            )
        destination = archive / "config" / old.relative_to(self.home)
        destination.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        shutil.copytree(old, destination, symlinks=True, dirs_exist_ok=True)
        old.rename(new)
        os.chmod(new, 0o700)
        for path in new.rglob("*"):
            if path.is_file() and not path.is_symlink():
                os.chmod(path, 0o600)

    def write_launchers(self) -> None:
        for old_name, new_name in zip(OLD_SCRIPTS, SCRIPTS):
            content = (
                "#!/bin/sh\n"
                f"export RC_TROLL_DIR={shlex.quote(str(self.new))}\n"
                f'exec {shlex.quote(str(self.new / "bin" / new_name))} "$@"\n'
            )
            atomic_write(self.old / "bin" / old_name, content.encode(), 0o755)

    def archive_remote(self, archive: Path) -> None:
        hosts = self.new / "hosts"
        os.chmod(hosts, 0o700)
        pattern = re.compile(re.escape(self.host) + r"-\d{4}-\d{2}-\d{2}\.jsonl\Z")
        remote = archive / "remote-hosts"
        remote.mkdir(mode=0o700)
        for path in hosts.iterdir():
            os.chmod(path, 0o600)
            if not pattern.fullmatch(path.name):
                path.rename(remote / path.name)

    def report(self) -> None:
        if self.done:
            print(f"Migration already complete: {self.new}")
            return
        print(f"Source: {self.old}")
        print(f"Destination: {self.new}")
        if (self.home / ".config/agent-stat").is_dir():
            print("Config directory: ~/.config/agent-stat -> ~/.config/rc-troll")
        print(f"Profiles checked: {self.config_count}")
        print(f"Config files to update: {len(self.edits)}")
        print(f"Exact Codex trust keys: {self.trust_count}")


def atomic_write(path: Path, content: bytes, mode: int | None = None) -> None:
    selected_mode = mode if mode is not None else stat.S_IMODE(path.stat().st_mode)
    staging = path.with_name(path.name + ".rc-troll-migration")
    descriptor = os.open(staging, os.O_WRONLY | os.O_CREAT | os.O_EXCL, selected_mode)
    try:
        with os.fdopen(descriptor, "wb") as stream:
            stream.write(content)
            stream.flush()
            os.fsync(stream.fileno())
        os.chmod(staging, selected_mode)
        os.replace(staging, path)
    finally:
        if staging.exists():
            staging.unlink()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--home", type=Path, default=Path.home())
    parser.add_argument("--apply", action="store_true")
    parser.add_argument(
        "--bridge-caller",
        type=Path,
        action="append",
        default=[],
        help="another file that runs the end bridge, such as an orchestrator config",
    )
    arguments = parser.parse_args()
    try:
        home = arguments.home.resolve(strict=True)
        old, new = home / OLD_LOCATIONS[0], home / NEW_LOCATION
        # The split-store import used a v1 event marker. It never moved
        # config files or hooks and must not be mistaken for a v2 directory swap.
        if (
            (old / "hosts").is_dir()
            and not (old / "hosts").is_symlink()
            and (new / "hosts").is_dir()
            and (new / "bin/rc-troll").is_file()
            and completed(new) is None
        ):
            if arguments.apply or arguments.bridge_caller:
                raise MigrationError(
                    "two live stores exist. Use merge-stores.py --verify and migrate registrations separately"
                )
            print(
                "Split stores detected. Checking retained events only. No settings or files will change.",
                flush=True,
            )
            return subprocess.run(
                [
                    sys.executable,
                    str(REPO / "scripts/merge-stores.py"),
                    "--old",
                    str(old),
                    "--new",
                    str(new),
                    "--verify",
                ]
            ).returncode
        plan = Plan(home, tuple(arguments.bridge_caller))
        plan.report()
        if arguments.apply:
            plan.apply()
            if plan.done:
                return 0
            print(
                "Migration complete. Leave the old hosts link until in-flight hooks finish."
            )
        elif not plan.done:
            print(
                "Dry run. No files changed. Pause Syncthing on both machines before --apply."
            )
    except (MigrationError, OSError, ValueError) as error:
        message = (
            str(error) if isinstance(error, MigrationError) else type(error).__name__
        )
        print(
            f"Migration failed: {message}. No further changes attempted.",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
