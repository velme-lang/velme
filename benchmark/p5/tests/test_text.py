"""Offline text-probe descriptor and lock-selected measurement regressions."""
import json
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from harness import PROGRAM_NAMES, ROOT, cases, data_folder, module, p1, program

scorer = module(Path(__file__).resolve().parents[1] / "score.py", "text_score")
b2runner = module(Path(__file__).resolve().parents[1] / "run_b2.py", "text_b2")


@pytest.mark.parametrize("base", ["expenses", "gradebook", "renewals"])
def test_text_descriptor_reuses_every_base_input_and_changes_live_source(base):
    name = base + "_text"
    assert name in PROGRAM_NAMES
    descriptor = program(name)
    assert descriptor["base_program"] == base
    assert data_folder(name) == data_folder(base)
    for filename in ["inputs.jsonl", "expected.jsonl", "kinds.jsonl"]:
        assert cases(name, filename) == cases(base, filename)
    assert b2runner.build_system(name) == b2runner.build_system(base)
    for key in ["goal", "args", "entry", "compare"]:
        assert descriptor[key] == program(base)[key]
    source = ROOT / descriptor["probe"] / descriptor["source"]
    assert source.read_text().startswith("language: velme/0.3\n")
    assert source.read_bytes() != (ROOT / program(base)["probe"] / program(base)["source"]).read_bytes()
    assert (source.parent / "velme.toml").read_bytes() == (ROOT / program(base)["probe"] / "velme.toml").read_bytes()


def store(build, bodies):
    artifacts = build / ".velme/artifacts"
    artifacts.mkdir(parents=True)
    lock = ""
    for i, ir in enumerate(bodies):
        lock += f'[[goal]]\nname = "G{i}"\nartifact = "b3:test{i}"\n'
        (artifacts / f"b3-test{i}.json").write_text(json.dumps(dict(ir=ir)))
    (build / "velme.lock").write_text(lock)
    (artifacts / "stale.json").write_text(json.dumps(dict(ir=dict(body=dict(kind="builtin", name="trim")))))


def literal(t, value):
    return dict(kind="literal", type=dict(t=t), value=value)


def builtin(name, *args):
    return dict(kind="builtin", name=name, args=list(args))


@pytest.mark.parametrize("name", ["split_csv", "at", "slice", "parse_number", "to_fixed", "trim",
                                  "lower", "upper", "replace", "starts_with", "ends_with", "join"])
def test_new_forms_include_every_builtin_and_nested_local_body_once(tmp_path, name):
    body = dict(kind="letfn", fns=[dict(params=[], body=builtin(name))], body=builtin(name))
    store(tmp_path, [dict(body=body), dict(body=literal("Number", 1))])
    assert scorer.new_forms_share(tmp_path) == (1, 2)


@pytest.mark.parametrize("body,inputs,types,used", [
    (builtin("round", literal("Number", 2), literal("Number", 1)), [], {}, 1),
    (builtin("round", literal("Number", 2)), [], {}, 0),
    (builtin("contains", literal("Text", "abc"), literal("Text", "b")), [], {}, 1),
    (builtin("contains", dict(kind="list", of=dict(t="Text"), items=[]), literal("Text", "b")), [], {}, 0),
    (dict(kind="binary", op="add", left=literal("Text", "a"), right=literal("Text", "b")), [], {}, 1),
    (dict(kind="binary", op="add", left=literal("Number", 1), right=literal("Number", 2)), [], {}, 0),
    (builtin("contains", dict(kind="input", name="text"), literal("Text", "b")), [["text", dict(t="Text")]], {}, 1),
    (builtin("contains", dict(kind="input", name="xs"), literal("Text", "b")), [["xs", dict(t="List", of=dict(t="Text"))]], {}, 0),
    (dict(kind="let", bind=[["text", literal("Text", "abc")]], body=builtin("contains", dict(kind="local", name="text"), literal("Text", "a"))), [], {}, 1),
    (dict(kind="map", list=dict(kind="input", name="rows"), fn=dict(param="r", body=builtin("contains", dict(kind="field", of=dict(kind="local", name="r"), field="name"), literal("Text", "a")))), [["rows", dict(t="List", of=dict(t="Record", name="Row"))]], {"Row": dict(fields=[["name", dict(t="Text")]])}, 1),
    (dict(kind="letfn", fns=[dict(params=[["s", dict(t="Text")]], body=dict(kind="binary", op="add", left=dict(kind="local", name="s"), right=literal("Text", "a")))], body=literal("Text", "")), [], {}, 1),
])
def test_text_overloads_and_round_places_are_distinguished(tmp_path, body, inputs, types, used):
    store(tmp_path, [dict(body=body, inputs=inputs, types=types)])
    assert scorer.new_forms_share(tmp_path) == (used, 1)


def test_encode_json_counts_only_through_text_overloads(tmp_path):
    encoded = builtin("encode_json", literal("Number", 42))
    contains = builtin("contains", encoded, literal("Text", "4"))
    add = dict(kind="binary", op="add", left=encoded, right=literal("Text", "!"))
    store(tmp_path, [dict(body=body) for body in (contains, add, encoded)])
    assert scorer.new_forms_share(tmp_path) == (2, 3)


@pytest.mark.parametrize("position", ["key", "value"])
@pytest.mark.parametrize("element_type,element,suffix,count", [("Text", "x", "!", 1), ("Number", 1, 2, 0)])
def test_dict_comprehension_binds_the_element_when_scoring(tmp_path, position, element_type, element, suffix, count):
    ref = dict(kind="local", name="v")
    add = dict(kind="binary", op="add", left=ref, right=literal(element_type, suffix))
    source = dict(kind="list", of=dict(t=element_type), items=[literal(element_type, element)])
    function = dict(param="v", key=ref, value=ref)
    function[position] = add
    store(tmp_path, [dict(body=dict(kind="to_map", list=source, fn=function))])
    assert scorer.new_forms_share(tmp_path) == (count, 1)


@pytest.mark.parametrize("source", ["literal", "input", "default", "to_map", "group_by"])
@pytest.mark.parametrize("operator", ["contains", "add"])
def test_text_overloads_behind_map_get(tmp_path, source, operator):
    key, value = literal("Text", "k"), literal("Text", "value")
    mapping = dict(kind="map_lit", key=dict(t="Text"), value=dict(t="Text"), entries=[[key, value]])
    fallback = builtin("encode_json", value)
    inputs = []
    if source in ("input", "default"):
        mapping = dict(kind="input", name="m")
    if source == "input":
        inputs = [["m", dict(t="Map", key=dict(t="Text"), value=dict(t="Text"))]]
    if source == "default":
        fallback = literal("Text", "")
    items = dict(kind="list", of=dict(t="Text"), items=[value])
    if source == "to_map":
        mapping = dict(kind="to_map", list=items, fn=dict(param="item", key=key, value=dict(kind="local", name="item")))
    if source == "group_by":
        fallback = builtin("keys", mapping)
        mapping = dict(kind="group_by", list=items, fn=dict(param="item", body=key))
    found = builtin("get", mapping, key, fallback)
    if source == "group_by":
        found, grouped = dict(kind="local", name="item"), found
    needle = literal("Text", "a")
    body = (builtin("contains", found, needle) if operator == "contains"
            else dict(kind="binary", op="add", left=found, right=needle))
    if source == "group_by":
        body = dict(kind="map", list=grouped, fn=dict(param="item", body=body))
    store(tmp_path, [dict(body=body, inputs=inputs)])
    assert scorer.new_forms_share(tmp_path) == (1, 1)


def test_new_forms_missing_stores_and_report_means_across_builds(tmp_path):
    assert scorer.new_forms_share(tmp_path / "missing") == (None, None)
    root = tmp_path / "runs"
    for trial, count in [(1, 2), (2, 4)]:
        path = root / f"expenses_text/velme/probe-lock/trial-{trial}"
        store(path / "build", [dict(body=builtin("trim")), dict(body=literal("Date", "2024-02-29"))]
              + [dict(body=literal("Number", 0))] * (count - 2))
        rows = [dict(id=r["id"], output={k: r[k] for k in ("outcome", "files")}, error=None)
                for r in cases("expenses_text", "expected.jsonl")]
        p1.write_trial(path, rows, dict(program="expenses_text", arm="velme", model="probe-lock", trial=trial, build_ok=True))
    text, records = scorer.report([root])
    assert "New-forms share | Date-forms share | Goals/build" in text
    assert text.count("| 2/6 | 2/6 | 3.00 |") == 2  # pooled and per program
    assert [r["new_forms_goals"] for r in records] == [1, 1]
    assert [r["date_forms_goals"] for r in records] == [1, 1]
    assert [r["goals"] for r in records] == [2, 4]
    assert all(r["passed"] == 100 for r in records)


@pytest.mark.parametrize("loop,expected", [(False, 1), (True, 0)])
def test_retained_lock_ir_distinguishes_scalar_calls_from_call_loops(tmp_path, loop, expected):
    body = builtin("contains", dict(kind="local", name="answer"), literal("Text", "a"))
    call = dict(kind="call", binding="answer", goal="G1", args=[])
    if loop:
        call["for"] = dict(item="#item", list=dict(kind="input", name="rows"))
    store(tmp_path, [dict(body=body, calls=[call]), dict(body=literal("Text", "abc"), output=dict(t="Text"))])
    # Retained builds have manifests and artifacts but no .velme source file.
    parent = tmp_path / ".velme/artifacts/b3-test0.json"
    artifact = json.loads(parent.read_text())
    artifact["manifest"] = dict(children=[dict(binding="answer", goal="G1")])
    parent.write_text(json.dumps(artifact))
    assert scorer.new_forms_share(tmp_path) == (expected, 2)


def test_apply_uses_declared_local_function_return_type(tmp_path):
    body = dict(kind="letfn", fns=[
        dict(name="label", params=[], output=dict(t="Text"), body=literal("Text", "hello")),
        dict(name="number", params=[], output=dict(t="Number"), body=literal("Number", 1)),
    ], body=dict(kind="binary", op="add", left=dict(kind="apply", fn="label", args=[]),
                 right=literal("Text", "!")))
    numeric = dict(body=dict(body, body=dict(body["body"], left=dict(kind="apply", fn="number", args=[]),
                                            right=literal("Number", 1))))
    store(tmp_path, [dict(body=body), numeric])
    assert scorer.new_forms_share(tmp_path) == (1, 2)


@pytest.mark.parametrize("unusable", ["missing-lock", "failed-build", "missing-artifact"])
def test_unusable_trial_does_not_erase_successful_trials_new_forms_share(tmp_path, unusable):
    for trial in range(1, 4):
        path = tmp_path / f"expenses_text/velme/probe-lock/trial-{trial}"
        if trial != 3 or unusable != "missing-lock":
            store(path / "build", [dict(body=builtin("split_csv")), dict(body=literal("Date", "2024-02-29"))])
        if trial == 3 and unusable == "missing-artifact":
            (path / "build/.velme/artifacts/b3-test0.json").unlink()
        p1.write_trial(path, [], dict(program="expenses_text", arm="velme", model="probe-lock",
                                      trial=trial, build_ok=not (trial == 3 and unusable == "failed-build")))
    text, records = scorer.report([tmp_path])
    assert text.count("| 2/4 | 2/4 | 2.00 |") == 2  # pooled and per program
    assert [r["new_forms_goals"] for r in records] == [1, 1, None]
    assert [r["date_forms_goals"] for r in records] == [1, 1, None]


def test_renewals_date_reuses_base_contract_and_heldout():
    name, base = "renewals_date", "renewals"
    assert data_folder(name) == data_folder(base)
    assert b2runner.build_system(name) == b2runner.build_system(base)
    for key in ["goal", "args", "entry", "compare"]:
        assert program(name)[key] == program(base)[key]
    for filename in ["inputs.jsonl", "expected.jsonl", "kinds.jsonl"]:
        assert cases(name, filename) == cases(base, filename)


def test_invoice_due_oracle_and_reference_match_all_cases():
    name = "invoice_due"
    folder = data_folder(name)
    oracle = module(folder / "oracle.py", "invoice_due_test_oracle")
    reference = module(folder / "reference.py", "invoice_due_test_reference")
    generator = module(folder / "gen.py", "invoice_due_test_gen")
    generated = generator.cases()
    for filename, rows in generated.items():
        assert cases(name, filename) == rows
    assert len(generated["inputs.jsonl"]) == 300
    assert [row["kind"] for row in generated["kinds.jsonl"]] == ["boundary"] * 180 + ["random"] * 120
    for case, expected in zip(cases(name), cases(name, "expected.jsonl"), strict=True):
        assert expected == dict(id=case["id"], **oracle.decide(case))
        assert expected == dict(id=case["id"], **reference.decide(case))
    for case in json.loads((folder / "examples.json").read_text()):
        assert case["expected"] == oracle.decide(case) == reference.decide(case)
    prompt = b2runner.build_system(name)
    assert all((folder / file).read_text() in prompt for file in ("requirements.md", "signatures.py", "examples.json"))
    assert "def run(today: str)" in prompt
    rows = b2runner.run_heldout(program(name), (folder / "reference.py").read_text(),
                               inputs=generated["inputs.jsonl"][:4])
    for row, expected in zip(rows, generated["expected.jsonl"][:4], strict=True):
        assert row["error"] is None
        assert dict(id=row["id"], **row["output"]) == expected


@pytest.mark.parametrize("name", ["date", "parse_date", "format_date", "add_days", "add_months",
                                  "add_years", "days_between", "months_between", "years_between",
                                  "weekday", "end_of_month"])
def test_date_forms_include_each_builtin_in_a_nested_body(tmp_path, name):
    d = dict(kind="input", name="d")
    number = literal("Number", 1)
    args, output = {
        "date": ([literal("Number", 2026), number, number], dict(t="Date")),
        "parse_date": ([literal("Text", "2026-01-01")], dict(t="Optional", of=dict(t="Date"))),
        "format_date": ([d, literal("Text", "%Y-%m-%d")], dict(t="Text")),
        **{op: ([d, number], dict(t="Date")) for op in ("add_days", "add_months", "add_years")},
        **{op: ([d, d], dict(t="Number")) for op in ("days_between", "months_between", "years_between")},
        "weekday": ([d], dict(t="Number")),
        "end_of_month": ([d], dict(t="Date")),
    }[name]
    function = dict(name="date_form", params=[], output=output, body=builtin(name, *args))
    nested = dict(kind="letfn", fns=[function], body=dict(kind="apply", fn="date_form", args=[]))
    store(tmp_path, [dict(body=nested, inputs=[["d", dict(t="Date")]], output=output),
                     dict(body=literal("Text", "2026-01-01"))])
    assert scorer.date_forms_share(tmp_path) == (1, 2)


@pytest.mark.parametrize("field", ["year", "month", "day"])
def test_date_forms_distinguish_calendar_fields_from_record_fields(tmp_path, field):
    body = dict(kind="field", of=dict(kind="input", name="d"), field=field)
    store(tmp_path, [
        dict(body=body, inputs=[["d", dict(t="Date")]]),
        dict(body=body, inputs=[["d", dict(t="Record", name="Row")]],
             types={"Row": dict(fields=[[field, dict(t="Number")]])}),
    ])
    assert scorer.date_forms_share(tmp_path) == (1, 2)


def test_date_forms_include_typed_literals_overloads_and_serialized_sort_key(tmp_path):
    date = dict(kind="input", name="d")
    dates = dict(kind="input", name="ds")
    inputs = [["d", dict(t="Date")], ["ds", dict(t="List", of=dict(t="Date"))]]
    sort = dict(kind="sort_by", list=dates, key=dict(param="d", body=dict(kind="local", name="d")),
                descending=False)
    bodies = [literal("Date", "2026-01-01"), builtin("to_text", date), builtin("minimum", dates),
              builtin("maximum", dates), sort, dict(kind="effect", op="today"), builtin("to_text", literal("Number", 1))]
    store(tmp_path, [dict(body=body, inputs=inputs) for body in bodies])
    assert scorer.date_forms_share(tmp_path) == (6, 7)


@pytest.mark.parametrize("kind", ["any", "all", "find", "sort_by"])
def test_date_forms_find_calendar_fields_inside_list_callbacks(tmp_path, kind):
    year = dict(kind="field", of=dict(kind="local", name="d"), field="year")
    body = dict(kind=kind, list=dict(kind="input", name="ds"))
    if kind == "sort_by":
        body.update(key=dict(param="d", body=year), descending=False)
    else:
        body["fn"] = dict(param="d", body=dict(kind="binary", op="eq", left=year,
                                               right=literal("Number", 2026)))
    store(tmp_path, [dict(body=body, inputs=[["ds", dict(t="List", of=dict(t="Date"))]])])
    assert scorer.date_forms_share(tmp_path) == (1, 1)
