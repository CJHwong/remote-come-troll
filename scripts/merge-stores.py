#!/usr/bin/env python3
"""Check or reconcile an existing pair of event stores, one host at a time.

Only the local host's seven retained days belong in the receiver's live store.
Leave older history and foreign caches in the archive. The default is a dry run.
Stop event writers before --apply. This command never edits agent registrations.
"""

from __future__ import annotations

import argparse
from contextlib import nullcontext
from datetime import date, timedelta
import fcntl
import json
import math
import os
from pathlib import Path
import tempfile

MARKER = "migration-complete.json"


def check_marker(root: Path, old: Path) -> None:
    path = root / MARKER
    if path.is_symlink():
        raise ValueError("refusing a linked migration marker")
    if not path.exists():
        return
    state = json.loads(path.read_bytes())
    if (
        not isinstance(state, dict)
        or state.get("protocol") != 1
        or state.get("new") != str(root)
        or (root != old and state.get("old") != str(old))
    ):
        raise ValueError("marker belongs to another migration")


def read_day(path: Path) -> tuple[bytes, list[tuple[float, bytes]]]:
    if path.is_symlink() or (path.exists() and not path.is_file()):
        raise ValueError("expected a regular daily log")
    raw = path.read_bytes() if path.exists() else b""
    if raw and not raw.endswith(b"\n"):
        raise ValueError("incomplete event line, retry when writers have finished")
    records = []
    for line in raw.splitlines():
        data = json.loads(line)
        if not isinstance(data, dict):
            raise ValueError("non-object event")
        ts = data.get("ts", 0)
        if not isinstance(ts, (float, int)) or not math.isfinite(ts):
            raise ValueError("invalid event timestamp")
        records.append((ts, line))
    return raw, records


def private_write(path: Path, content: bytes) -> None:
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as output:
        temp = Path(output.name)
        try:
            output.write(content)
            output.flush()
            os.fsync(output.fileno())
            os.replace(temp, path)
        finally:
            temp.unlink(missing_ok=True)


def reconcile(old: Path, new: Path, apply: bool = False) -> int:
    for root in (old, new):
        if (
            root.is_symlink()
            or (root / "hosts").is_symlink()
            or not (root / "hosts").is_dir()
        ):
            raise ValueError("expected separate real stores with hosts directories")
        check_marker(root, old)
    if old.samefile(new) or (old / "hosts").samefile(new / "hosts"):
        raise ValueError("old and new stores must differ")
    host = os.uname().nodename.removesuffix(".local")
    today = date.today()
    missing = checked = days = 0
    edits = []
    for age in reversed(range(7)):
        name = f"{host}-{today - timedelta(days=age)}.jsonl"
        source = old / "hosts" / name
        target = new / "hosts" / name
        if not source.exists() and not source.is_symlink():
            continue
        old_raw, previous = read_day(source)
        new_raw, current = read_day(target)
        days += 1
        checked += len(previous)
        seen = {line for _, line in current}
        extra = []
        for ts, line in previous:
            if line not in seen:
                extra.append((ts, line))
                seen.add(line)
        if extra:
            missing += len(extra)
            merged = sorted(extra + current, key=lambda item: item[0])
            edits.append(
                (
                    source,
                    old_raw,
                    target,
                    new_raw,
                    b"".join(line + b"\n" for _, line in merged),
                )
            )
    print(
        f"Retained local days: {days}  Old rows checked: {checked}  Missing distinct events: {missing}"
    )
    print("Older history and other hosts stay in the source archive.")
    if apply and edits:
        backup = Path(tempfile.mkdtemp(prefix="pre-merge-", dir=new))
        for _, _, target, content, _ in edits:
            if content:
                private_write(backup / target.name, content)
        for source, old_raw, target, new_raw, merged in edits:
            if read_day(source)[0] != old_raw or read_day(target)[0] != new_raw:
                raise ValueError(
                    "a log changed while preparing the import, stop all writers first"
                )
            private_write(target, merged)
        print(f"Previous logs backed up in {backup}")
        return reconcile(old, new)
    return missing


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    root = Path.home() / ".local/state"
    parser.add_argument("--old", type=Path, default=root / "agent-stat")
    parser.add_argument("--new", type=Path, default=root / "rc-troll")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--verify",
        action="store_true",
        help="exit nonzero if any retained events are missing",
    )
    mode.add_argument("--apply", action="store_true")
    args = parser.parse_args()
    old, new = (p.expanduser().absolute() for p in (args.old, args.new))
    try:
        guard = nullcontext()
        if args.apply:
            lock = new / ".state.lock"
            if new.is_symlink() or lock.is_symlink():
                raise ValueError("refusing linked state or lock")
            guard = open(lock, "ab", opener=lambda p, flags: os.open(p, flags, 0o600))
        with guard as handle:
            if handle:
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            missing = reconcile(old, new, args.apply)
        return int(bool(missing and (args.verify or args.apply)))
    except BlockingIOError:
        parser.error("the checkpoint writer is running, stop it before importing")
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    raise SystemExit(main())
