"""Materialize UTF-8 cases; snapshots include files and explicit empty directories."""
from pathlib import Path, PurePosixPath


def materialize(case, root):
    root = Path(root)
    root.mkdir(parents=True, exist_ok=True)
    for relative, text in case["files"].items():
        path = PurePosixPath(relative)
        if path.is_absolute() or ".." in path.parts or not path.parts:
            raise ValueError(f"unsafe case path: {relative}")
        target = root / path
        if relative.endswith("/"):
            if text != "":
                raise ValueError("directory entries must have empty text")
            target.mkdir(parents=True, exist_ok=True)
        else:
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(text, encoding="utf-8", newline="")


def snapshot(root, subtree="out"):
    root = Path(root)
    start = root / subtree if subtree else root
    if not start.exists():
        return {}
    output = {}
    for path in sorted([start, *start.rglob("*")]):
        if path.is_symlink():
            raise ValueError(f"output symlink: {path.relative_to(root)}")
        relative = path.relative_to(root).as_posix()
        if path.is_file():
            output[relative] = path.read_bytes().decode("utf-8")
        elif path != root and not any(path.iterdir()):
            output[relative + "/"] = ""
    return output
