# Runs on the selected SSH host. All path arguments arrive through standard input.
import base64
import json
import os
import sys

data = json.load(sys.stdin)
root = os.path.realpath(data["root"])


def resolve(path):
    full = os.path.realpath(os.path.join(root, path))
    if os.path.commonpath([root, full]) != root:
        return None, "outside"
    return (full, None) if os.path.isfile(full) else (None, "missing")


def response():
    if "paths" in data:
        return {"files": {p: resolve(p)[1] is None for p in data["paths"]}}
    path = data["path"]
    target, error = resolve(path)
    if error:
        return {"error": error}
    with open(target, "rb") as file:
        raw = file.read(data["limit"] + 1)
    if len(raw) > data["limit"]:
        return {"error": "too_large"}
    result = {"path": path, "relative": path, "size": len(raw)}
    if data["image"]:
        mime = data["image"]
        result.update(
            kind="image",
            mediaType=mime,
            dataUrl="data:" + mime + ";base64," + base64.b64encode(raw).decode("ascii"),
        )
    else:
        result.update(kind="text", text=raw.decode("utf-8", "replace"))
    return result


print(json.dumps(response()))
