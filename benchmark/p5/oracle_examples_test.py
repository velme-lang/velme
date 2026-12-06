"""Requirements examples and edge cases for the six independent oracles."""

import importlib.util
from pathlib import Path

import pytest


NAMES = ("expenses", "invoices", "price_alert", "bom_rollup", "gradebook", "renewals", "customer_totals")
MODULES = {}
for name in NAMES:
    spec = importlib.util.spec_from_file_location(
        f"p5_{name}_oracle", Path(__file__).parent / name / "oracle.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    MODULES[name] = module


def run(name, files=None, args=None, http=None):
    return MODULES[name].decide({
        "id": "requirements-example", "files": files or {}, "args": args or {}, "http": http,
    })


def ok(files):
    return {"outcome": "ok", "files": dict(sorted(files.items()))}


def expense_summary(groceries="0.00", rent="0.00", transport="0.00", dining="0.00",
                    utilities="0.00", income="0.00", other="0.00", net="0.00", biggest="none"):
    return (f"groceries: {groceries}\nrent: {rent}\ntransport: {transport}\ndining: {dining}\n"
            f"utilities: {utilities}\nincome: {income}\nother: {other}\nNet: {net}\n"
            f"Biggest spend: {biggest}\n")


def test_expenses_abbreviated_example_completed_with_zero_hidden_categories():
    # The requirements give output only, with "...". These rows complete that example.
    source = ("date,description,category,amount\n"
              "2026-03-01,Groceries,groceries,-297.25\n"
              "2026-03-01,Oak Street Rent,rent,-1200\n"
              "2026-03-02,Miscellaneous,other,-126.64\n"
              "2026-03-03,Salary,income,3193.10\n")
    assert run("expenses", {"data/bank.csv": source}) == ok({
        "out/summary.txt": expense_summary(
            groceries="-297.25", rent="-1200.00", income="3193.10", other="-126.64",
            net="1569.21", biggest="1200.00 Oak Street Rent on 2026-03-01 (rent)",
        ),
    })


@pytest.mark.parametrize("source", [None, "date,description,category,amount\n\n"])
def test_expenses_missing_or_empty(source):
    files = {} if source is None else {"data/bank.csv": source}
    assert run("expenses", files) == ok({"out/summary.txt": expense_summary()})


def test_expenses_quotes_unknown_categories_invalid_missing_amount_and_first_tie():
    source = ('date,description,category,amount\n\n'
              '2026-01-01,"Hardware Store, Main St",repairs,-10.25\n'
              '2026-01-02,Another,transport,-10.25\n'
              '2026-01-03,Bad,utilities,nope\n'
              '2026-01-04,Missing,dining\n'
              '2026-01-05,Blank,groceries,\n'
              '2026-01-06,Refund,income,0.50\n'
              '2026-01-07,Cash,income,0.25\n')
    assert run("expenses", {"data/bank.csv": source}) == ok({
        "out/summary.txt": expense_summary(
            transport="-10.25", income="0.75", other="-10.25", net="-19.75",
            biggest="10.25 Hardware Store, Main St on 2026-01-01 (repairs)",
        ),
    })


def test_expenses_nonnegative_has_no_biggest_spend_and_unsigned_zero():
    source = "date,description,category,amount\n2026-01-01,Zero,rent,-0.00\n2026-01-02,Pay,income,1\n"
    assert run("expenses", {"data/bank.csv": source}) == ok({
        "out/summary.txt": expense_summary(income="1.00", net="1.00"),
    })


def test_expenses_exact_sum_beyond_default_decimal_precision():
    source = ("date,description,category,amount\n"
              "2026-01-01,Big,income,123456789012345678901234567890.12\n"
              "2026-01-01,Small,income,0.01\n")
    assert run("expenses", {"data/bank.csv": source})["files"]["out/summary.txt"] == expense_summary(
        income="123456789012345678901234567890.13", net="123456789012345678901234567890.13",
    )


def test_invoices_worked_example():
    assert run("invoices", {
        "invoices/inv-004.json": '{"id":"INV-004","customer":"Dune Foods","amount":-5,"days":0}',
    }) == ok({
        "out/invoices/inv-004.json.txt": (
            "INV-004\nERROR: amount must be positive\nERROR: days must be between 1 and 60\n"
        ),
        "out/summary.txt": "Total: 1\nAccepted: 0\nRejected: 1\n",
    })


@pytest.mark.parametrize("amount,days,verdict", [
    ("0.01", "1", "OK"), ("4.25", "60", "OK"), ("10", "60.0", "OK"),
    ("0", "30", "ERROR: amount must be positive"),
    ("-0.01", "30", "ERROR: amount must be positive"),
    ("10", "0", "ERROR: days must be between 1 and 60"),
    ("10", "61", "ERROR: days must be between 1 and 60"),
])
def test_invoice_rule_boundaries(amount, days, verdict):
    source = ('{"id":"I","customer":"Customer","amount":' + amount
              + ',"days":' + days + ',"unused":{"anything":true}}')
    accepted = int(verdict == "OK")
    assert run("invoices", {"invoices/any-name": source}) == ok({
        "out/invoices/any-name.txt": f"I\n{verdict}\n",
        "out/summary.txt": f"Total: 1\nAccepted: {accepted}\nRejected: {1 - accepted}\n",
    })


@pytest.mark.parametrize("source", [
    "not JSON", "[]", "null", "{}",
    '{"id":"I","customer":"C","amount":"forty","days":30}',
    '{"id":4,"customer":"C","amount":4,"days":30}',
    '{"id":"I","customer":null,"amount":4,"days":30}',
    '{"id":"I","customer":"C","amount":true,"days":30}',
    '{"id":"I","customer":"C","amount":4,"days":false}',
    '{"id":"I","customer":"C","amount":4,"days":1.5}',
    '{"id":"I","customer":"C","amount":NaN,"days":30}',
])
def test_unreadable_invoices(source):
    assert run("invoices", {"invoices/bad.json": source}) == ok({
        "out/invoices/bad.json.txt": "UNKNOWN\nERROR: unreadable invoice\n",
        "out/summary.txt": "Total: 1\nAccepted: 0\nRejected: 1\n",
    })


def test_invoice_batch_counts_every_outcome():
    assert run("invoices", {
        "invoices/z.json": '{"id":"Z","customer":"C","amount":1,"days":1}',
        "invoices/a.json": '{"id":"A","customer":"C","amount":0,"days":1}',
        "invoices/b.json": "broken",
    }) == ok({
        "out/invoices/a.json.txt": "A\nERROR: amount must be positive\n",
        "out/invoices/b.json.txt": "UNKNOWN\nERROR: unreadable invoice\n",
        "out/invoices/z.json.txt": "Z\nOK\n",
        "out/summary.txt": "Total: 3\nAccepted: 1\nRejected: 2\n",
    })


def test_empty_invoice_folder():
    assert run("invoices", {"invoices/": ""}) == ok({
        "out/summary.txt": "Total: 0\nAccepted: 0\nRejected: 0\n",
    })


@pytest.mark.parametrize("source", [{}, {"invoices": "a file"}])
def test_missing_or_nonfolder_invoices_preserves_all_output(source):
    output = {"out/summary.txt": "old\n", "out/invoices/prior.txt": "prior\n"}
    assert run("invoices", source | output) == {"outcome": "error", "files": output}


def response(rate="1.0521", base="EUR", date="2026-03-20"):
    return {"status": 200, "body": (
        '{"success":false,"timestamp":1773964800,"base":"' + base
        + '","date":"' + date + '","rates":{"USD":' + rate + ',"GBP":0.8423,"JPY":158.31}}'
    )}


def test_price_alert_worked_example():
    assert run("price_alert", args={"threshold": "1.06"}, http=response()) == ok({
        "out/alert.txt": "ALERT: EUR/USD is 1.0521 on 2026-03-20, below the threshold 1.06\n",
    })


@pytest.mark.parametrize("rate,threshold,label,comparison,rendered_rate,rendered_threshold", [
    ("1.0500", "1.050", "OK", "at or above", "1.05", "1.05"),
    ("1.060", "1.05", "OK", "at or above", "1.06", "1.05"),
    ("1e-7", "0.00000020", "ALERT", "below", "0.0000001", "0.0000002"),
    ("1e3", "1000", "OK", "at or above", "1000", "1000"),
    ("-0.000", "0", "OK", "at or above", "0", "0"),
    ("-1.2500", "-1.2", "ALERT", "below", "-1.25", "-1.2"),
    ("0.10000000000000000000000000001", "0.10000000000000000000000000002",
     "ALERT", "below", "0.10000000000000000000000000001", "0.10000000000000000000000000002"),
])
def test_price_comparison_and_shortest_plain_form(
    rate, threshold, label, comparison, rendered_rate, rendered_threshold,
):
    assert run("price_alert", args={"threshold": threshold}, http=response(rate)) == ok({
        "out/alert.txt": (f"{label}: EUR/USD is {rendered_rate} on 2026-03-20, "
                          f"{comparison} the threshold {rendered_threshold}\n"),
    })


@pytest.mark.parametrize("http", [
    {"status": 404, "body": "{}"}, {"status": 500, "body": "server error"},
    {"status": 201, "body": response()["body"]},
    {"status": 200, "body": "<html>no</html>"},
    *[{"status": 200, "body": body} for body in (
        "null", "[]", "{}", '{"base":"EUR","date":"2026-03-20"}',
        '{"base":1,"date":"2026-03-20","rates":{"USD":1}}',
        '{"base":"EUR","date":1,"rates":{"USD":1}}',
        '{"base":"EUR","date":"d","rates":[]}',
        '{"base":"EUR","date":"d","rates":{}}',
        '{"base":"EUR","date":"d","rates":{"USD":"1.05"}}',
        '{"base":"EUR","date":"d","rates":{"USD":true}}',
        '{"base":"EUR","date":"d","rates":{"USD":null}}',
        '{"base":"EUR","date":"d","rates":{"USD":NaN}}',
    )],
])
def test_price_unusable_answer_is_successful_unavailable(http):
    assert run("price_alert", {"out/alert.txt": "old"}, {"threshold": "1.06"}, http) == ok({
        "out/alert.txt": "UNAVAILABLE: the rates service gave no usable answer\n",
    })


def test_price_connection_failure_preserves_output():
    output = {"out/alert.txt": "old\n", "out/other.txt": "keep\n"}
    assert run("price_alert", output, {"threshold": "1.06"}, None) == {
        "outcome": "error", "files": output,
    }


def part(key, parent, name, cost, quantity):
    return ('{"id":"' + key + '","parent":"' + parent + '","name":"' + name
            + '","unit_cost":' + str(cost) + ',"quantity":' + str(quantity) + '}')


def parts(*rows):
    return {"bom/parts.json": "[" + ",".join(rows) + "]"}


def test_bom_worked_example():
    assert run("bom_rollup", parts(part("A", "", "Box", 2, 99), part("B", "A", "Bolt", "0.5", 4))) == ok({
        "out/rollup.txt": "A Box: cost 4, parts 4\n",
    })


@pytest.mark.parametrize("source", [
    None, "broken", "{}", "null", "[4]", "[{}]",
    '[{"id":"A","parent":"","name":"A","unit_cost":"2","quantity":1}]',
    '[{"id":"A","parent":"","name":"A","unit_cost":2,"quantity":true}]',
    '[{"id":"A","parent":"","name":"A","unit_cost":-1,"quantity":1}]',
])
def test_bom_missing_or_not_array_of_part_objects(source):
    files = {} if source is None else {"bom/parts.json": source}
    assert run("bom_rollup", files | {"out/rollup.txt": "stale"}) == ok({"out/rollup.txt": ""})


def test_bom_empty_leaves_and_orphans_have_no_assemblies():
    for files in ({"bom/parts.json": "[]"}, parts(
        part("root", "", "Root", 2, 100), part("orphan", "absent", "Orphan", 10, 3),
    )):
        assert run("bom_rollup", files) == ok({"out/rollup.txt": ""})


def test_bom_nested_forest_input_order_orphan_assembly_and_exact_cost():
    # B precedes its parent. O is an orphan but is named as a parent by L.
    files = parts(
        part("B", "A", "Subassembly", "0.1", 2),
        part("C", "B", "Component", "0.02", 3),
        part("A", "", "Assembly", 1, 500),
        part("X", "", "Second", 0, 20),
        part("Y", "X", "Other", "1e-3", 2),
        part("O", "absent", "Orphan", "0.50", 4),
        part("L", "O", "OrphanChild", "0.25", 2),
    )
    assert run("bom_rollup", files) == ok({"out/rollup.txt": (
        "B Subassembly: cost 0.16, parts 3\nA Assembly: cost 1.32, parts 6\n"
        "X Second: cost 0.002, parts 2\nO Orphan: cost 1, parts 2\n"
    )})


def test_bom_precision_beyond_default_context_and_fractional_quantities_with_whole_count():
    files = parts(
        part("A", "", "A", "123456789012345678901234567890.1", 1),
        part("B", "A", "B", "0.02", "0.5"),
        part("C", "A", "C", "0.04", "0.5"),
    )
    assert run("bom_rollup", files) == ok({
        "out/rollup.txt": "A A: cost 123456789012345678901234567890.13, parts 1\n",
    })


def test_bom_maximum_root_depth():
    rows = [part("p0", "", "P", 0, 99)]
    rows.extend(part(f"p{i}", f"p{i-1}", "P", 0, 1) for i in range(1, 100))
    result = run("bom_rollup", parts(*rows))
    assert result == ok({"out/rollup.txt": "".join(
        f"p{i} P: cost 0, parts 1\n" for i in range(99)
    )})


def report(name, quiz, homework, exam, final, letter, rank, total):
    return (f"Name: {name}\nQuiz: {quiz}\nHomework: {homework}\nExam: {exam}\n"
            f"Final: {final} ({letter})\nRank: {rank} of {total}\n")


def test_gradebook_display_example_with_rank_five():
    source = ("id,name,quiz,homework,exam\n"
              "s1,First,100,100,100\ns2,Second,99,99,99\n"
              "s3,Third,98,98,98\ns4,Fourth,97,97,97\ns5,Dara Okafor,86,86,86\n")
    assert run("gradebook", {"data/scores.csv": source}) == ok({
        "out/ranking.txt": "1 First 100 A\n2 Second 99 A\n3 Third 98 A\n4 Fourth 97 A\n5 Dara Okafor 86 B\n",
        **{f"out/reports/s{i}.txt": report(name, value, value, value, value, letter, i, 5)
           for i, name, value, letter in (
               (1, "First", 100, "A"), (2, "Second", 99, "A"), (3, "Third", 98, "A"),
               (4, "Fourth", 97, "A"), (5, "Dara Okafor", 86, "B"),
           )},
    })


@pytest.mark.parametrize("source", [None, "id,name,quiz,homework,exam\n\n"])
def test_gradebook_missing_or_header_only(source):
    files = {} if source is None else {"data/scores.csv": source}
    assert run("gradebook", files) == ok({"out/ranking.txt": ""})


def test_gradebook_halves_up_competition_ranks_stable_ties_and_invalid_scores():
    source = ("id,name,quiz,homework,exam\n\n"
              "s2,Bob,79,79,80\ns1,Ada,89,89,90\ns3,Cam,80,80,80\n"
              "s4,Dee,0,0,0\ns5,Eve,nope,,NaN\n")
    assert run("gradebook", {"data/scores.csv": source}) == ok({
        "out/ranking.txt": "1 Ada 90 A\n2 Bob 80 B\n2 Cam 80 B\n4 Dee 0 F\n4 Eve 0 F\n",
        "out/reports/s1.txt": report("Ada", 89, 89, 90, 90, "A", 1, 5),
        "out/reports/s2.txt": report("Bob", 79, 79, 80, 80, "B", 2, 5),
        "out/reports/s3.txt": report("Cam", 80, 80, 80, 80, "B", 2, 5),
        "out/reports/s4.txt": report("Dee", 0, 0, 0, 0, "F", 4, 5),
        "out/reports/s5.txt": report("Eve", 0, 0, 0, 0, "F", 4, 5),
    })


@pytest.mark.parametrize("value,final,letter", [
    ("100", 100, "A"), ("90", 90, "A"), ("89", 89, "B"), ("80", 80, "B"),
    ("79", 79, "C"), ("70", 70, "C"), ("69", 69, "D"), ("60", 60, "D"),
    ("59", 59, "F"), ("0", 0, "F"), ("88.5", 89, "B"), ("79.5", 80, "B"),
])
def test_gradebook_letter_boundaries_and_decimal_report(value, final, letter):
    assert run("gradebook", {"data/scores.csv": f"id,name,quiz,homework,exam\ns1,A,{value},{value},{value}\n"}) == ok({
        "out/ranking.txt": f"1 A {final} {letter}\n",
        "out/reports/s1.txt": report("A", value, value, value, final, letter, 1, 1),
    })


def test_gradebook_weighting_and_exact_value_below_half():
    source = ("id,name,quiz,homework,exam\n"
              "s1,Weighted,50,80,90\n"
              "s2,Precise,89.499999999999999999999999999999,89.5,89.5\n")
    assert run("gradebook", {"data/scores.csv": source}) == ok({
        "out/ranking.txt": "1 Precise 89 B\n2 Weighted 79 C\n",
        "out/reports/s1.txt": report("Weighted", 50, 80, 90, 79, "C", 2, 2),
        "out/reports/s2.txt": report("Precise", "89.499999999999999999999999999999", "89.5", "89.5", 89, "B", 1, 2),
    })


def test_renewals_worked_example_month_boundary_and_exclusions():
    source = ("id,service,renews,price\n"
              "gym,Gym Membership,2026-03-05,42.00\n"
              "late,Too Late,2026-03-07,10\nearly,Past,2026-02-19,10\n")
    assert run("renewals", {"data/subscriptions.csv": source}, {"today": "2026-02-20"}) == ok({
        "out/reminders.txt": "2026-03-05 Gym Membership: 42.00 (in 13 days)\n",
    })


@pytest.mark.parametrize("source", [None, "id,service,renews,price\n\n",
    "id,service,renews,price\np,Past,2026-02-19,0\nf,Future,2026-03-07,0\n"])
def test_renewals_missing_empty_or_none_due(source):
    files = {} if source is None else {"data/subscriptions.csv": source}
    assert run("renewals", files, {"today": "2026-02-20"}) == ok({
        "out/reminders.txt": "No renewals in the next 14 days\n",
    })


def test_renewals_inclusive_window_stable_order_and_price_format():
    source = ("id,service,renews,price\n\n"
              "a,Two Weeks,2026-03-06,15.99\nb,Tomorrow B,2026-02-21,42\n"
              "c,Today,2026-02-20,0\nd,Tomorrow D,2026-02-21,1.5\n")
    assert run("renewals", {"data/subscriptions.csv": source}, {"today": "2026-02-20"}) == ok({
        "out/reminders.txt": (
            "2026-02-20 Today: 0.00 (today)\n2026-02-21 Tomorrow B: 42.00 (in 1 day)\n"
            "2026-02-21 Tomorrow D: 1.50 (in 1 day)\n2026-03-06 Two Weeks: 15.99 (in 14 days)\n"
        ),
    })


@pytest.mark.parametrize("today,renews,days", [
    ("2024-02-20", "2024-03-05", 14), ("2024-02-28", "2024-03-01", 2),
    ("2000-02-28", "2000-03-01", 2), ("2100-02-28", "2100-03-01", 1),
    ("2026-12-31", "2027-01-01", 1),
])
def test_renewals_gregorian_leap_year_and_year_boundary(today, renews, days):
    when = "in 1 day" if days == 1 else f"in {days} days"
    assert run("renewals", {"data/subscriptions.csv": f"id,service,renews,price\nx,X,{renews},1\n"}, {"today": today}) == ok({
        "out/reminders.txt": f"{renews} X: 1.00 ({when})\n",
    })


@pytest.mark.parametrize("name,files,args,http,target", [
    ("expenses", {}, {}, None, "out/summary.txt"),
    ("invoices", {"invoices/i.json": '{"id":"I","customer":"C","amount":1,"days":1}'}, {}, None,
     "out/invoices/i.json.txt"),
    ("price_alert", {}, {"threshold": "1.06"}, response(), "out/alert.txt"),
    ("bom_rollup", parts(part("A", "", "A", 0, 1), part("B", "A", "B", 1, 2)), {}, None, "out/rollup.txt"),
    ("gradebook", {"data/scores.csv": "id,name,quiz,homework,exam\ns1,A,90,90,90\n"}, {}, None,
     "out/reports/s1.txt"),
    ("renewals", {}, {"today": "2026-02-20"}, None, "out/reminders.txt"),
])
def test_success_replaces_generated_files_preserves_others_and_is_idempotent(name, files, args, http, target):
    existing = {"out/z-old.txt": "retain\n", target: "replace me\n", "out/empty/": ""}
    before = files | existing
    snapshot = before.copy()
    first = run(name, before, args, http)
    assert before == snapshot
    assert first["outcome"] == "ok"
    assert first["files"][target] != "replace me\n"
    assert first["files"]["out/z-old.txt"] == "retain\n"
    assert first["files"]["out/empty/"] == ""
    assert list(first["files"]) == sorted(first["files"])
    assert run(name, files | first["files"], args, http) == first


@pytest.mark.parametrize("name,files,args,http", [
    ("expenses", {"data/bank.csv": "bad header\n"}, {}, None),
    ("invoices", {"invoices/sub/i.json": "{}"}, {}, None),
    ("price_alert", {}, {"threshold": "not a number"}, response()),
    ("bom_rollup", parts(part("A", "", "A", 0, 1), part("B", "A", "B", 1, "0.5")), {}, None),
    ("gradebook", {"data/scores.csv": "id,name,quiz,homework,exam\ns1,A,101,0,0\n"}, {}, None),
    ("renewals", {"data/subscriptions.csv": "id,service,renews,price\nx,X,2026-02-30,1\n"},
     {"today": "2026-02-20"}, None),
])
def test_undefined_inputs_raise_unspecified(name, files, args, http):
    with pytest.raises(MODULES[name].Unspecified):
        run(name, files, args, http)


@pytest.mark.parametrize("files", [
    parts(part("A", "A", "Self", 0, 1)),
    parts(part("A", "B", "A", 0, 1), part("B", "A", "B", 0, 1)),
    parts(part("A", "", "A", 0, 1), part("A", "", "Duplicate", 0, 1)),
    parts(part("", "", "Empty", 0, 1)),
    parts(part("p0", "", "P", 0, 1), *(
        part(f"p{i}", f"p{i-1}", "P", 0, 1) for i in range(1, 101)
    )),
])
def test_bom_outside_forest_contract_is_unspecified(files):
    with pytest.raises(MODULES["bom_rollup"].Unspecified):
        run("bom_rollup", files)


def test_bom_zero_quantity_keeps_structural_assembly_and_ignores_extra_members():
    files = {"bom/parts.json": (
        '[{"id":"A","parent":"","name":"Assembly","unit_cost":0.1,"quantity":9,"extra":true},'
        '{"id":"B","parent":"A","name":"Leaf","unit_cost":100,"quantity":0}]'
    )}
    assert run("bom_rollup", files) == ok({"out/rollup.txt": "A Assembly: cost 0.1, parts 0\n"})


@pytest.mark.parametrize("files", [
    {"data/subscriptions.csv": "id,service,renews,price\nx,X,2026-03-01,not money\n"},
    {"data/subscriptions.csv": "id,service,renews,price\nx,X,2026-3-01,1\n"},
])
def test_renewals_outside_input_contract_is_unspecified(files):
    with pytest.raises(MODULES["renewals"].Unspecified):
        run("renewals", files, {"today": "2026-02-20"})
