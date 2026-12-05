"""One isolated B2 invocation. Exceptions deliberately produce a nonzero exit."""
import json
import sys
from decimal import Decimal
from pathlib import Path

if __name__ == "__main__":
    sys.path.insert(0, sys.argv[1])
    import solution

    descriptor = json.loads(Path(sys.argv[2]).read_text())
    args = json.loads(Path(sys.argv[3]).read_text())
    values = {key: Decimal(args[key]) if mapping["type"] == "number" else args.get(key)
              for key, mapping in descriptor["args"].items()}
    getattr(solution, descriptor["entry"])(**values)
