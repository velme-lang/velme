"""In-memory adapters for the unchanged comparison programs' filesystem and HTTP."""
import io
from pathlib import PurePosixPath


def execute(main, namespace, case, name):
    files = dict(case["files"])
    directories = {"."}
    for key in files:
        path = PurePosixPath(key)
        directories.update(str(parent) for parent in path.parents)
        if key.endswith("/"):
            directories.add(str(path))
    files = {key: value for key, value in files.items() if not key.endswith("/")}

    class MemoryPath:
        def __init__(self, path):
            self.path = str(path)

        def __str__(self):
            return self.path

        def __lt__(self, other):
            return self.path < other.path

        def __truediv__(self, other):
            return MemoryPath(str(PurePosixPath(self.path) / other))

        @property
        def parent(self):
            return MemoryPath(str(PurePosixPath(self.path).parent))

        def exists(self):
            return self.path in files or self.path in directories

        def read_text(self):
            if self.path in directories:
                raise IsADirectoryError(self.path)
            if self.path not in files:
                raise FileNotFoundError(self.path)
            return files[self.path]

        def open(self):
            return io.StringIO(self.read_text())

        def mkdir(self, parents=False, exist_ok=False):
            if self.path in files or self.path in directories and not exist_ok:
                raise FileExistsError(self.path)
            if str(self.parent) not in directories and not parents:
                raise FileNotFoundError(str(self.parent))
            directories.add(self.path)
            if parents:
                directories.update(str(parent) for parent in PurePosixPath(self.path).parents)

        def write_text(self, text):
            if str(self.parent) not in directories:
                raise FileNotFoundError(str(self.parent))
            if self.path in directories:
                raise IsADirectoryError(self.path)
            files[self.path] = text

        def iterdir(self):
            if not self.exists():
                raise FileNotFoundError(self.path)
            if self.path in files:
                raise NotADirectoryError(self.path)
            prefix = self.path + "/"
            names = {key[len(prefix):].split("/")[0] for key in set(files) | directories if key.startswith(prefix)} - {""}
            return iter(MemoryPath(prefix + key) for key in sorted(names))

    namespace["Path"] = MemoryPath
    if name == "price_alert":
        def fetch_quote(_):
            response = case.get("http")
            if response is None:
                raise ConnectionRefusedError("fixture connection refused")
            return namespace["usable_quote"](response["status"], response["body"])

        namespace["fetch_quote"] = fetch_quote
    outcome = "ok"
    try:
        if name in ("renewals", "invoice_due"):
            main(case["args"].get("today", ""))
        elif name == "price_alert":
            main("fixture", float(case["args"]["threshold"]))
        else:
            main()
    except Exception:
        outcome = "error"
    output = {key: value for key, value in files.items() if key.startswith("out/")}
    for directory in directories:
        if directory == "out" or directory.startswith("out/"):
            prefix = directory + "/"
            if not any(path.startswith(prefix) for path in set(files) | directories):
                output[prefix] = ""
    return dict(outcome=outcome, files=dict(sorted(output.items())))
