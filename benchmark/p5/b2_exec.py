"""One isolated B2 invocation. Exit 0: the call returned. Exit 1 (traceback): the solution's call raised.
Exit GLUE_EXIT: the harness's own glue failed (import, entry lookup, argument binding or conversion)."""
import inspect
import json
import sys
from decimal import Decimal
from pathlib import Path

GLUE_EXIT = 97

if __name__ == "__main__":
    try:
        sys.path.insert(0, sys.argv[1])
        import solution

        descriptor = json.loads(Path(sys.argv[2]).read_text())
        args = json.loads(Path(sys.argv[3]).read_text())
        values = {key: Decimal(args[key]) if mapping["type"] == "number" else args.get(key)
                  for key, mapping in descriptor["args"].items()}
        entry = getattr(solution, descriptor["entry"])
        inspect.signature(entry).bind(**values)
    except BaseException:
        import traceback
        traceback.print_exc()
        sys.exit(GLUE_EXIT)
    entry(**values)
