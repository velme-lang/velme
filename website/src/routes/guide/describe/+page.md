# From a chore to a shared app

Describing a program and sharing it as an app come with the next playground release.

You have a small rule that you apply again and again, such as a late fee. Here you describe it in your own words,
check what comes back, and end with a form that someone else can use. You don't write code.

## Describe it

Open the [playground](https://play.velme.dev/). Under "Describe what you need", answer "What should the program do?".
For this walkthrough:

> A library charges a late fee. A book up to 3 days late costs nothing. After that the fee is 0.50 for every day late,
> counting the first 3. Nobody pays more than 10.

You can also add a sample file. The page then shows an excerpt of it, which you can edit or remove.

Press "Make the prompt". A prompt is the text you give to an AI assistant. It holds your description, the sample
excerpt if you added one, and fixed instructions from Velme. The page sends nothing itself. You press "Copy prompt",
paste it into an assistant you choose, and copy its reply. That assistant's own terms apply to what you paste. Put the
reply in "Assistant reply" and press "Make the draft".

If Velme refuses the reply, press "Copy retry prompt" and send that to the same chat.

## Confirm each card

"Your draft" shows one card for each part. There are three kinds:

- A **goal** is one job for Velme: what goes in, and what should come out.
- A **check** is something that must be true of every answer.
- An **example** is one input together with the answer you expect for it.

Only what you confirm is written into the program, one card at a time. Read the goal first and press "Confirm". Then
press "Confirm" on each check, and "Yes" on each example that is right. You can also press "Reject".

Read the answers with care. Suppose one card says a book 4 days late costs 0.50. The assistant counted only the day past
the first 3, but your rule counts every day, so the fee is 2. Press "Change", type 2 as the expected answer, press
"Save change", then press "Yes".

Confirming is your own reading. Velme doesn't check that the draft says what you meant, and a wrong example that you
confirm is what the program must match.

## Build it

When every goal is confirmed and has a confirmed example, press "Build". Without an AI key, press "Paste prompt". This
is a second paste: press "Copy prompt", send it to your assistant, put the reply in "Assistant reply" and press
"Verify reply". Velme tests the reply against your examples and checks, and also against inputs it makes up. The rules
of the language decide whether it passes, never the assistant.

## Answer the questions

If a part of a check was never tested, the page says "Built, but not everything was tested" and names it. Adding an
example that tests that part fixes this. The examples in this program test all three checks, so you shouldn't see that
notice here.

The page may then ask up to three times "Is this answer right?". Each time it is about an input that makes the program
do something none of your examples makes it do. It may well ask nothing here, and that doesn't prove anything is right.
Suppose it does ask about a book 30 days late and the program answered 10.

- "Yes" adds that answer as an example.
- "No, correct it" lets you type the right answer. Press "Save and build again". The program gave a different answer,
  so the page asks for another paste.
- "Not sure" skips the question.

Answers you said yes to are saved after the last question. Press "Save my answers". The program is built again, and if it
still passes you don't need to paste anything.

## Use the form

Open the "Run" tab. Type a number of days and press "Run". For 12 days the answer is 6.

## Share it as an app

Press "Share" (on a phone, "•••" first) and then "Copy app link". If the page asks for a check first, press "Check".
You can share a goal as an app only when it and every goal it calls are built and have no effects. An effect is
something like reading a file or sending a message.

The person who opens the link sees: "This app runs in your browser. Nothing you enter is sent. Velme didn't write it."
They get the form, "Run" and the result, and can press "See how it works" to open the project. The link holds the whole
project, including your program, your examples and the input values you entered. Don't share a link that holds private
data.

## The program

This is what you could end up with: the examples you confirmed, and one more for 30 days, as if you had answered "Yes"
to that question. The assistant's version may differ in names and wording.

Save this as `late_fee.velme`.

```velme
language: velme/0.4

type Days = Number where value >= 0

goal LateFee(days_late: Days) -> Number:
    plan: "No fee up to 3 days late. After that, 0.50 for every day late, counting the first 3, at most 10."
    check:
        - result >= 0
        - result <= 10
        - if days_late <= 3 then result == 0
    examples:
        - LateFee(0) == 0
        - LateFee(3) == 0
        - LateFee(4) == 2
        - LateFee(19) == 9.5
        - LateFee(30) == 10
```

```sh
velme check late_fee.velme
```

A program that is accepted gave the answer in every example, and passed your checks on a limited set of inputs. It
isn't proven right.
[What "accepted" means](https://github.com/velme-lang/velme/blob/main/docs/spec/reference/91-accepted.md) says what that
promises and what it doesn't.
