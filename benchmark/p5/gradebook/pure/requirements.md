# Grade book

Turn a score sheet into final scores, letter grades, a class ranking and one report per student.

## Input

The score sheet's text, lines end in `\n`. The first line is the header `id,name,quiz,homework,exam`; empty lines are
ignored. Fields are separated by commas; none contains a comma or a quote, and there is no whitespace around them.

| Field | Meaning |
|---|---|
| `id` | unique, filename-safe (letters and digits), e.g. `s01` |
| `name` | the student's name, may contain spaces |
| `quiz`, `homework`, `exam` | scores from 0 to 100, plain decimals with no leading `+`, leading zeros or trailing zeros after the decimal point (`88.5`, `92`, never `92.0`). A field that is not a number counts as 0 |

## Rules

- **Final score** = round(0.2 × quiz + 0.3 × homework + 0.5 × exam), computed exactly in decimal, then rounded to a
  whole number with halves rounding up (`89.5` → `90`, `79.5` → `80`).
- **Letter**: `A` for 90 or more, `B` for 80 or more, `C` for 70 or more, `D` for 60 or more, `F` otherwise.
- **Rank** of a student = 1 + the number of students with a strictly higher final score. Students with the same final
  score share a rank and the next rank is skipped (1, 2, 2, 4).
- **Order** of the ranking: highest final score first; students with equal final scores stay in the order they have in
  the score sheet.

## Output

All lines end in a newline.

The result has two parts, `ranking` and `reports`.

`ranking` is a text: one line per student in ranking order: `<rank> <name> <final> <letter>`, e.g. `5 Dara Okafor 86 B`.

`reports` is a list of files, each with its path and its text: `out/reports/<id>.txt`, one per student, in the order the
students have in the score sheet:

```text
Name: <name>
Quiz: <quiz>
Homework: <homework>
Exam: <exam>
Final: <final> (<letter>)
Rank: <rank> of <number of students>
```

The three scores are written as numbers in their shortest plain decimal form (`88.5`, `100`, `0`).

## Edge cases

- An empty text, or one with only the header, gives an empty `ranking` and no report files.
