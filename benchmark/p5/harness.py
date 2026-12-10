"""P5 descriptors and P1's shared accounting and provider implementation."""
import importlib.util
import json
import os
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
NAMES = ("expenses", "invoices", "price_alert", "bom_rollup", "gradebook", "renewals", "customer_totals")

TEXT_PROGRAMS = ("expenses_text", "gradebook_text", "renewals_text")
DATE_PROGRAMS = ("renewals_date", "invoice_due")
PROGRAM_NAMES = NAMES + TEXT_PROGRAMS + DATE_PROGRAMS


def module(path, name):
    spec = importlib.util.spec_from_file_location(name, path)
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)
    return loaded


p1 = module(HERE.parent / "p1/common.py", "p5_p1_common")
# P1's runners import their sibling common by its original name.
_previous = sys.modules.get("common")
sys.modules["common"] = p1
try:
    b2 = module(HERE.parent / "p1/run_b2.py", "p5_p1_b2")
    velme = module(HERE.parent / "p1/run_velme.py", "p5_p1_velme")
finally:
    if _previous is None:
        del sys.modules["common"]
    else:
        sys.modules["common"] = _previous


def program(name):
    if name not in PROGRAM_NAMES:
        raise ValueError(f"unknown program: {name}")
    return json.loads((HERE / name / "program.json").read_text())


def data_folder(name):
    """Alternate probes share their base program's requirements, oracle and held-out bytes."""
    descriptor = program(name)
    return HERE / descriptor.get("base_program", name)


def cases(name, filename="inputs.jsonl"):
    return p1.read_jsonl(data_folder(name) / "heldout" / filename)


def clean_env():
    """Execution children get no provider credentials or inherited Python injection."""
    return {key: value for key, value in os.environ.items()
            if key in {"PATH", "SYSTEMROOT", "TMPDIR", "LANG", "LC_ALL"}} | {
                "PYTHONDONTWRITEBYTECODE": "1", "TZ": "UTC"}


def metadata(name, arm, model, trial):
    return dict(program=name, arm=arm, model=model, trial=trial, build_ok=False,
                calls=0, tokens_in=0, tokens_out=0, cache_read=0, cache_write=0)
