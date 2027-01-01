use super::{Rejected, Rule, Span};

macro_rules! hints {
    ($($name:ident = $value:literal;)*) => {
        $(pub(super) const $name: &str = $value;)*
        const EXTRA_HINTS: &[&str] = &[$($name),*];
    };
}

hints! {
SLICE_STEP_HINT = "no step, write `xs[a:b]`";
FSTRING_FORMAT_HINT = "only `{x:.2f}`-style `.Nf` is supported, otherwise build the text with `to_fixed` and `+`";
CSV_HINT = "`split_csv(line)` reads one CSV line";
STRIP_HINT = "`s.strip()` trims both ends";
LOWER_HINT = "use `s.lower()`";
FIND_HINT = "use `p in s` or `s.startswith(p)`";
TEXT_PADDING_HINT = "not in Velme";
QUANTIZE_HINT = "use `round(x, places, \"half_even\")`";

DEF_LIST_HINT = "write `list[T]`, never `List<T>` or `List[T]`, in a `def` header. Types are `Number`, `Text`, `Boolean`, `list[T]`, `T | None` or a record name; annotate every parameter and the result.";
RECORD_COLON_HINT = "no record type has this name: a record is `Type(field=value)`, with a type of this goal and each field once.";
BINDING_HINT = "use another name: `{name}` is a function, a call form or reserved.";
INPUT_BINDING_HINT = "use another name: `{name}` is an input, and a function can't have its name.";
DUPLICATE_BINDING_HINT = "use another name: `{name}` is here twice.";
CLOSURE_BINDING_HINT = "use another name for this assignment: a `def` reads `{name}`, which is an input or a call's result, so `{name}` can't be assigned here.";
ASSIGN_BRANCHES_HINT = "end every branch with `return`, or let every branch assign the same names in the same order, once each, and nothing else: `if c: x = 1`, `else: x = 2`, then go on";
MISSING_ELSE_HINT = "add an `else` that assigns `{name}`, or assign `{name}` before the `if`";
TUPLE_HINT = "write a list `[a, b]` (a record is `Type(field=value, …)`)";
DEF_HINT =
    "put every `def` first, at the top of the body, before any other line, and only for recursion";
CLASS_HINT = "write only the body, and inputs are read by their names";
IMPORT_HINT = "builtins need no import, write `floor(x)`, `reduce(…)`";
DECODE_HINT = "decode_json(text, Type)";
LEN_HINT = "len(x)";
UNWRAP_HINT = "unwrap_or(x, default)";
QUANTIFIER_HINT = "all(c for x in xs)";
SUM_HINT = "sum(e for x in xs); count the brackets; bind parts to names first. Keep the generator inside this call and give sum only one argument; put any starting value outside the sum call.";
LITERAL_NEWLINE_HINT = "the body holds literal `\\n` sequences; send real line breaks in the JSON string.";
LITERAL_NEWLINE_ALSO_HINT = "or, if the body holds literal `\\n` sequences, send real line breaks in the JSON string.";
NEXT_HINT = "next((x for x in xs if c), None); count the brackets; bind parts to names first. Parenthesize the generator, return its own variable, and pass the default as the second argument outside those parentheses.";
REDUCE_HINT = "reduce(lambda acc, x: e, xs, init); count the brackets; bind parts to names first. Keep the two-parameter lambda, list and initial value as three separate arguments, and close each nested call before the next argument.";
SORTED_HINT = "sorted(xs, key=lambda x: k, reverse=True)";
FUNCTION_ARGUMENTS_HINT = "a function's arguments are positional";
BUILTIN_ARGUMENTS_HINT = "a builtin's arguments are positional";
RECORD_HINT = "Type(field=value, …) with each field once";
MIN_MAX_HINT = "`max(a, b)` takes two values: for three write `max(max(a, b), c)`; `max(xs)` takes a list and is `None` for `[]`";
INT_HINT = "`round(x, 0, \"down\")`";
STR_HINT = "to_text(x) or an f-string";
PARSE_NUMBER_HINT = "`parse_number(s)` gives a Number or None: `unwrap_or(parse_number(s), 0)`";
POW_HINT = "pow(a, b)";
DIVMOD_HINT = "`a // b` and `a % b`";
COMPREHENSION_HINT = "write a comprehension";
DATE_NEEDS_04_HINT = "Dates need `language: velme/0.4`; this goal is velme/0.3";
DATE_CLOCK_03_HINT = "use `now_ms()` for the clock (it needs `clock`)";
DATE_DELTA_ORDER_HINT = "write the date first: `d + timedelta(days=n)`";
DATE_PARSE_HINT = "`parse_date(s)` gives a Date or None: `unwrap_or(parse_date(s), …)`";
DATE_CLOCK_HINT = "use `today()` for the date, `now_ms()` for the clock (both need `clock`)";
DATE_NO_TIME_HINT = "a Date has no time of day";
DATE_ISOWEEKDAY_HINT = "use `weekday(d) + 1`";
DATE_REPLACE_HINT = "use `date(d.year, d.month, 1)`";
DATE_MONTHRANGE_HINT = "use `end_of_month(date(y, m, 1)).day`";
DATE_MONTH_END_HINT = "use `end_of_month(d)`";
DATE_YEARS_BETWEEN_HINT = "use `years_between(a, b)`";
DATE_MONTHS_BETWEEN_HINT = "use `months_between(a, b)`";
DATE_PATTERN_HINT = "patterns take `%Y`, `%m`, `%d`, `%-m`, `%-d` in a literal; month names and times aren't in Velme";
DATE_STRPTIME_HINT = "add `.date()`: a Date has no time of day";
DATE_DELTA_POSITIONAL_HINT = "use `timedelta(days=7)`";
DATE_DELTA_COMPARE_HINT = "use `days_between(a, b) > 14`";
DATE_DELTA_SHAPE_HINT = "use one keyword: `timedelta(days=n)`, `timedelta(weeks=n)`, `relativedelta(months=n)` or `relativedelta(years=n)`";
DATE_TIMESTAMP_HINT = "use `parse_date(s.split(\"T\")[0])`";

}

impl Rule {
    /// The stable rule id.
    pub fn id(self) -> &'static str {
        match self {
            Self::Character => "notation-1",
            Self::Indentation => "notation-2",
            Self::Literal => "notation-3",
            Self::Statement => "notation-4",
            Self::Return => "notation-5",
            Self::Binding => "notation-6",
            Self::Operator => "notation-7",
            Self::Expression => "notation-8",
            Self::Shape => "notation-9",
            Self::PythonBuiltin => "notation-10",
            Self::ListType => "notation-11",
            Self::Limit => "notation-12",
            Self::Syntax => "notation-13",
            Self::Annotation => "notation-15",
        }
    }

    /// The words completing "the body …".
    pub fn words(self) -> &'static str {
        match self {
            Self::Character => "held a character the notation doesn't allow",
            Self::Indentation => "was indented to no open block",
            Self::Literal => "wrote a number or Text in a form the notation doesn't have",
            Self::Statement => "had a statement the notation doesn't have",
            Self::Return => "had a block that doesn't end in `return`",
            Self::Binding => "bound a name that can't be bound there",
            Self::Operator => "used an operator the notation doesn't have",
            Self::Expression => "used an expression form the notation doesn't have",
            Self::Shape => "wrote a form in the wrong shape",
            Self::PythonBuiltin => "called a Python built-in that isn't one of Velme's",
            Self::ListType => "had a list whose item type Velme couldn't tell",
            Self::Limit => "was too large or nested too deeply",
            Self::Syntax => "had a syntax error",
            Self::Annotation => "wrote a `def` without types",
        }
    }

    pub(super) fn reject(self, span: Span) -> Rejected {
        let hint = match self {
            Self::Character => "names are ASCII letters, digits and `_`; indent with spaces; no Markdown fences",
            Self::Indentation => "indent a block's lines alike, deeper than its `if`, `elif` or `else` line",
            Self::Literal => {
                "numbers are plain decimals such as `0.05`; Text is joined with `+` or an f-string `f\"{name}: {amount:.2f}\"`, a Number made Text with `to_text`; in an f-string, `{{` and `}}` are literal braces"
            }
            Self::Statement => {
                "a loop is a comprehension, `sum`, `all`, `any`, `next`, `sorted` or `reduce`, and an assignment is `x = x + 1`, never `x += 1`"
            }
            Self::Return => "end each block with `return <expression>`",
            Self::Binding => "",
            Self::Operator => "`**` is `pow(a, b)`",
            Self::Expression => "items are found with `next(…)` and picked with comprehensions",
            Self::Shape | Self::PythonBuiltin | Self::Syntax => "",
            Self::ListType => "return the list, put it in a record field, or compare it with a typed value",
            Self::Limit => "simplify it, or the plan may be too big for one goal",
            Self::Annotation => {
                "annotate every parameter and the result: `def f(n: Number) -> Number:`; types are `Number`, `Text`, `Boolean`, `list[T]`, `T | None` or a record name"
            }
        };
        Rejected {
            rule: self,
            span: if self == Self::Limit { Span::default() } else { span },
            hint: (!hint.is_empty()).then(|| hint.into()),
            text: None,
        }
    }
}

impl Rejected {
    pub(super) fn for_recipe(mut self, recipe: crate::recipe::Recipe) -> Self {
        if self.rule == Rule::Annotation && recipe == crate::recipe::Recipe::API {
            self.hint = Some("annotate every parameter and the result: `def f(n: Number) -> Number:`; types are `Number`, `Text`, `Boolean`, `Date`, `Instant`, `list[T]`, `dict[K, V]`, `T | None` or a record name".into());
        }
        self
    }
}

pub(crate) fn recipe(recipe: crate::recipe::Recipe) -> serde_json::Value {
    serde_json::json!({
        "rules": Rule::ALL.iter().map(|r| (r.id(), r.words(), r.reject(Span::default()).for_recipe(recipe).hint)).collect::<Vec<_>>(),
        "extra_hints": EXTRA_HINTS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipe_enumerates_every_rule_and_extra_hint() {
        // No wildcard: adding a rule must update this match. ALL is generated with the enum.
        for rule in Rule::ALL {
            let id = match rule {
                Rule::Character => "notation-1",
                Rule::Indentation => "notation-2",
                Rule::Literal => "notation-3",
                Rule::Statement => "notation-4",
                Rule::Return => "notation-5",
                Rule::Binding => "notation-6",
                Rule::Operator => "notation-7",
                Rule::Expression => "notation-8",
                Rule::Shape => "notation-9",
                Rule::PythonBuiltin => "notation-10",
                Rule::ListType => "notation-11",
                Rule::Limit => "notation-12",
                Rule::Syntax => "notation-13",
                Rule::Annotation => "notation-15",
            };
            assert_eq!(rule.id(), id);
        }
        let recipe = recipe(crate::recipe::Recipe::LEGACY);
        assert_eq!(recipe["rules"].as_array().expect("rules").len(), Rule::ALL.len());
        assert_eq!(
            recipe["extra_hints"].as_array().expect("hints").len(),
            EXTRA_HINTS.len()
        );
        assert!(!EXTRA_HINTS.is_empty());
    }
}
