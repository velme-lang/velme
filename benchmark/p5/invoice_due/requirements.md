# Invoice due dates

Run with a required `today` argument in YYYY-MM-DD. Read `data/invoices.csv` relative to the working directory.
The first line is `id,issue,term_days,monthly,birth`. Each following nonempty line is one invoice, in output order.
An absent file means no invoices. IDs are nonempty ASCII letters or digits, dates are valid Gregorian dates in
YYYY-MM-DD, terms are whole numbers from 0 to 365, and monthly is `yes` or `no`. The birth date is on or before
today. All date results fit in years 0001–9999. Inputs outside this contract are unspecified.

- Due date is the issue date plus term days.
- Overdue days are the number of calendar days from the due date to today, with a minimum of zero.
- For a monthly plan, the next date is the same day of the month after the issue date. Use the last day of the
  target month if it has fewer days. For example, January 31 becomes February 28 or 29. For other plans print `-`.
- The discount is 10 percent at age 65 or older as of today and zero otherwise. In non-leap years someone born
  on February 29 has their birthday on March 1. Someone born on 2000-02-29 turns one on 2001-03-01.

Write `out/invoice_due.txt`, replacing its previous contents and preserving other files. The first line is
`id|due|overdue_days|next_month|discount_percent`. Use the same field order and separator for each invoice, dates
in YYYY-MM-DD and numbers as plain integers. End each line with a newline. With no invoices write just the header.
