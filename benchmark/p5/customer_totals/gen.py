"""Generate this program's seed-1 held-out cases."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from generate import generate, write


def cases(seed=1):
    return generate("customer_totals", seed)


if __name__ == "__main__":
    write("customer_totals")
