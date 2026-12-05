"""Reference behaviour derived solely from gradebook/requirements.md."""

from decimal import Decimal, InvalidOperation, ROUND_HALF_UP, localcontext
import re


class Unspecified(Exception):
    """The requirements do not define this case."""


def score(text):
    try:
        value = Decimal(text)
    except InvalidOperation:
        return Decimal(0)
    if not value.is_finite():
        return Decimal(0)
    if not re.fullmatch(r"(?:0|[1-9][0-9]*)(?:\.[0-9]*[1-9])?", text) or not 0 <= value <= 100:
        raise Unspecified("Numeric scores must be canonical plain decimals from 0 to 100")
    return value


def plain(value):
    return format(value, "f")


def decide(case: dict) -> dict:
    files = case["files"]
    output = {path: text for path, text in files.items() if path.startswith("out/")}
    raw = files.get("data/scores.csv")
    if raw is None and any(path.startswith("data/scores.csv/") for path in files):
        raise Unspecified("The scores input is a directory")
    students = []
    ids = set()
    with localcontext() as context:
        context.prec = max(28, 2 * len(raw or ""))
        if raw is not None:
            lines = raw.split("\n")
            if not lines or lines[0] != "id,name,quiz,homework,exam":
                raise Unspecified("The input must start with the stated header")
            for line in lines[1:]:
                if line == "":
                    continue
                row = line.split(",")
                if len(row) != 5 or '"' in line:
                    raise Unspecified("Each student has five unquoted CSV fields")
                key, name, *texts = row
                if not re.fullmatch(r"[A-Za-z0-9]+", key) or key in ids:
                    raise Unspecified("Student ids must be unique filename-safe letters and digits")
                ids.add(key)
                quiz, homework, exam = map(score, texts)
                final = (Decimal("0.2") * quiz + Decimal("0.3") * homework
                         + Decimal("0.5") * exam).quantize(Decimal(1), rounding=ROUND_HALF_UP)
                letter = next((letter for minimum, letter in ((90, "A"), (80, "B"), (70, "C"), (60, "D"))
                               if final >= minimum), "F")
                students.append((key, name, quiz, homework, exam, final, letter))
        ordered = sorted(students, key=lambda student: -student[5])
        ranking = []
        previous = None
        for index, (key, name, quiz, homework, exam, final, letter) in enumerate(ordered, 1):
            if previous != final:
                rank = index
            previous = final
            ranking.append(f"{rank} {name} {final} {letter}\n")
            output[f"out/reports/{key}.txt"] = (
                f"Name: {name}\nQuiz: {plain(quiz)}\nHomework: {plain(homework)}\n"
                f"Exam: {plain(exam)}\nFinal: {final} ({letter})\nRank: {rank} of {len(students)}\n"
            )
    output["out/ranking.txt"] = "".join(ranking)
    return {"outcome": "ok", "files": dict(sorted(output.items()))}
