# Authoring benchmark: live run (P14b, D-378)

A model drafts a program from the requirements and a fixed signature, the program's oracle stands in for the user, the
same model builds the confirmed source, and the program runs on held-out cases. Method: [`README.md`](README.md) §Authoring
benchmark. Models: Haiku 5.5 and Sonnet 5.5. Total spend: $3.01 of a $5 cap.

**The bar is met since P14g:** Haiku passes 96.4% of the held-out cases over 80 trials, by a thin margin; the bar (D-378) is 95%.
The first live run (P14b) missed it with 89.5%, and Sonnet passed 99.6% there. [After P14g](#after-p14g) has the new numbers;
everything between here and there is P14b's run.

## Runs

| Run | Prompt | Model | Trials | Built | Held-out pass | Mean of programs |
|---|---|---|---|---|---|---|
| 1 | first | Haiku | 24 | 13/24 | 1894/2979 (63.6%) | 54.2% |
| 2 | built-in types, JSON records, `call:` forms | Haiku | 24 | 23/24 | 2678/2979 (89.9%) | 95.8% |
| 3 (final) | and narrower types, JSON's own names | Haiku | 40 | 35/40 | 4444/4965 (89.5%) | 86.9% |
| 3 (final) | the same | Sonnet | 22 | 22/22 | 2572/2583 (99.6%) | 99.5% |

Run 1 also had a reply limit of 16,000 tokens in the runner, which cut two replies; the later runs have 32,000. Two Sonnet
trials (`invoices`, `invoice_due`) weren't run: the most their builds could have cost would have passed the cap.
The prompt was changed twice after reading failures of these same programs, so runs 2 and 3 aren't a blind test. No
change names a program or a rule of one, and no held-out case was used for a change.

## Final run per program

| Program | Haiku built | Haiku pass | Sonnet built | Sonnet pass |
|---|---|---|---|---|
| expenses | 5/5 | 500/500 | 3/3 | 300/300 |
| invoices | 5/5 | 480/480 | 2/2 | 192/192 |
| price_alert | 4/5 | 388/485 | 3/3 | 291/291 |
| bom_rollup | 5/5 | 476/500 | 3/3 | 289/300 |
| gradebook | 4/5 | 400/500 | 3/3 | 300/300 |
| renewals | 4/5 | 400/500 | 3/3 | 300/300 |
| customer_totals | 3/5 | 300/500 | 3/3 | 300/300 |
| invoice_due | 5/5 | 1500/1500 | 2/2 | 600/600 |

## Drafting

- Every scored draft of the final run was accepted on the first reply (62 of 62); one of the two trials that weren't run
  needed a second. In run 1, 6 of 24 never were.
- No drafted answer of a main goal was wrong in the final run (0 of 296 the oracle could answer); 6 of 92 were in run 1.
  Another 340 examples belong to helper goals, which nobody judges, and at least one of them was wrong.
- No reply was refused by a cap (D-377, D-382) in any run. Drafts have 2.4 goals on Haiku and 1.6 on Sonnet.
- A draft costs about $0.006 on Haiku and $0.055 on Sonnet, its build $0.003 and $0.040.

## What failed in the final run

| Cause | Haiku trials | Cases lost | Sonnet trials | Cases lost |
|---|---|---|---|---|
| The build model wrote bodies that aren't valid (`customer_totals` twice, `renewals`) | 3 | 300 | 0 | 0 |
| A drafted check is false for an input its types allow (`gradebook`: a rank within an empty list; `price_alert`: a check that forgot the status) | 2 | 197 | 0 | 0 |
| Wrong answer from a program that built (`bom_rollup`) | 2 | 12 | 1 | 5 |
| Stopped with an error on an input outside its types (`bom_rollup`: a quantity of 0.5 and one of -1) | 1 | 2 | 3 | 6 |
| Out of fuel (`bom_rollup`, deep trees) | 1 | 10 | 0 | 0 |

One Sonnet trial is in two rows. The rows add up to the cases lost: 521 on Haiku, 11 on Sonnet.

- **A built program can be wrong without a sign.** Two Haiku drafts read a rule of `bom_rollup` the wrong way: they skip an assembly
  whose parent isn't in the list, which the requirements say to report. Both say so in a plan, and one also in an example of a
  helper goal. The oracle judges neither, so the build kept to them. A person who reads plans and helper examples could
  catch it; the page has to show both. One Sonnet program gets the top part of the deepest chains wrong, which no example reached.
- **Narrower types cut both ways.** The prompt now asks for a type that allows only whole numbers where only they make sense. It
  is meant to stop builds that fail on half a day, but every Sonnet draft of `bom_rollup` and one of Haiku's then refuse a quantity of
  0.5 or -1, which the requirements call a number and never rule out. They stop with an error (`VL0504`), not a wrong answer.
- One failed trial of `invoice_due` costs as much as three of another program: with 5 trials a program, 95% leaves room for two
  failed builds.

## What this doesn't show

The oracle knows every answer, and a person doesn't. Whether people notice a wrong example or a missing rule is for the study
with 8 new people (D-378). The signature was fixed here, and the page never fixes one.

## After P14g

P14g changed how a goal is built, not how it is drafted. Each candidate was measured alone. The programs drafted in P14b's final
run were built again, so drafting added no noise, and then the whole benchmark ran again. Spend: $5.48 of a $10 cap. Two of the
stored Haiku drafts hold a check that is false for an input its types allow. No build can pass it, so 38 of 40 is the most a run can build.

### Candidates, on P14b's Haiku drafts

| Candidate | Runs of 40 | Built | Goals right first try | Calls a goal | Kept |
|---|---|---|---|---|---|
| None (notation grammar 6) | 2 | 72/80 | 134/184 (72.8%) | 1.43 | |
| Up to three findings a retry, with the right form | 2 | 74/80 | 139/184 (75.5%) | 1.36 | no |
| Early stop only at the same place | 2 | 75/80 | 132/184 (71.7%) | 1.38 | yes |
| A retry from scratch after two alike | 2 | 74/80 | 134/183 (73.2%) | 1.37 | no |
| Shorter prompt, rewritten from nothing | 2 | 73/80 | 102/182 (56.0%) | 1.57 | no |
| Today's prompt plus what differs from Python | 4 | 151/160 | 306/367 (83.4%) | 1.19 | yes |
| That, three findings and the same-place stop | 2 | 76/80 | 151/184 (82.1%) | 1.23 | no |

- **The prompt is what helped.** It now says that Text has no index, that a builtin's name is taken, how to get the different values of a
  field, and that `is None` doesn't narrow, and its examples write text with f-strings. A shorter rewrite left out rules that the
  old text said plainly, and those then failed.
- The retry changes differ by less than the runs do among themselves. The same-place stop is kept for what it prevents: two of the
  four goals the first row lost for another reason than a false check had stopped early.
- Half of the runs with the kept prompt, and the run with all three, also had the repair of a body whose line breaks were escaped
  twice. Of 47 such rejected bodies it reads 9; 32 stay refused because a Text in them can be read two ways.
- Sonnet, 24 drafts: 24 built before and after; goals right first try 36 of 42 before, 39 of 42 after.

### A tested optional is its value (grammar 7), Haiku

The prompt no longer says that `is None` doesn't narrow, and a doubled `\\n` in a body escaped twice is read. The same stored drafts were
built again: 80 trials with each prompt, $0.22 for the new ones.

| Prompt | Trials built | Goals right first try | Held-out pass |
|---|---|---|---|
| Grammar 6 | 76/80 | 151/184 (82.1%) | 9458/9930 (95.2%) |
| Grammar 7 | 76/80 | 152/184 (82.6%) | 9488/9930 (95.5%) |

- The two can't be told apart: the change costs nothing here and shows no gain. Each lost the same two drafts in both of its runs, one
  `gradebook` and one `price_alert`, on a check of the draft that the replies kept failing.
- Fresh drafts weren't made, so these rows compare with each other and not with the table below.

### The whole benchmark again, Haiku

| Drafting prompt | Trials | Built | Held-out pass | Each half | Goals a draft | Items to confirm |
|---|---|---|---|---|---|---|
| Unchanged | 80 | 77/80 | 9574/9930 (96.4%) | 93.3%, 99.6% | 2.40 | 18.7 |
| "One goal when its plan can say it all, and split only when it can't" | 80 | 78/80 | 9695/9930 (97.6%) | 99.6%, 95.7% | 2.34 | 18.0 |

- One failed build costs about two points in 40 trials, so the halves differ a lot and the two rows can't be told apart. The softer
  wording hardly changed the number of goals, so it isn't used.
- What still fails: a drafted check that is false (`gradebook`), a goal whose retries ran out (`bom_rollup`, `price_alert`), and wrong
  answers in `bom_rollup`.
- The prompt was written after reading replies to these same programs. It names no program and no rule of one, but this isn't a
  blind test. Sonnet wasn't drafted again.
