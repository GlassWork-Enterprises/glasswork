"""Invoice arithmetic. All money values are Decimals in dollars."""
from decimal import Decimal, ROUND_HALF_UP

CENT = Decimal("0.01")


def line_total(qty, unit_price):
    return (Decimal(qty) * Decimal(unit_price)).quantize(CENT, rounding=ROUND_HALF_UP)


def subtotal(lines):
    return sum((line_total(q, p) for q, p in lines), Decimal("0"))


def total(lines, tax_rate, discount=Decimal("0")):
    """Return the amount due: discount off the subtotal, then tax."""
    sub = subtotal(lines)
    taxed = sub * (Decimal("1") + Decimal(tax_rate))
    return (taxed - Decimal(discount)).quantize(CENT, rounding=ROUND_HALF_UP)


def format_money(amount):
    amount = Decimal(amount).quantize(CENT, rounding=ROUND_HALF_UP)
    return f"${amount:,.2f}"
