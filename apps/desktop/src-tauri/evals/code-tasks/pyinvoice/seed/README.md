# pyinvoice

Tiny invoice calculator used by the billing team.

Rules:
- A discount is a flat amount taken off the subtotal **before** tax.
- Tax applies to the discounted subtotal.
- Totals round half-up to cents.
- Negative amounts print as `-$5.00`, never `$-5.00`.

Run the tests with `python3 -m unittest -v` (pytest also works if installed).
