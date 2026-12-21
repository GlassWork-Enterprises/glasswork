import sys, pathlib, unittest
from decimal import Decimal
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "src"))
from pyinvoice import line_total, subtotal, total, format_money


class LineTests(unittest.TestCase):
    def test_line_total(self):
        self.assertEqual(line_total(3, "19.99"), Decimal("59.97"))

    def test_subtotal(self):
        self.assertEqual(subtotal([(1, "10"), (2, "2.50")]), Decimal("15.00"))


class TotalTests(unittest.TestCase):
    def test_total_without_discount(self):
        self.assertEqual(total([(1, "100")], "0.08"), Decimal("108.00"))

    def test_discount_applies_before_tax(self):
        # (100 - 10) * 1.08 = 97.20
        self.assertEqual(total([(1, "100")], "0.08", discount="10"), Decimal("97.20"))

    def test_rounds_half_up(self):
        # 1.005 * 1 -> 1.01 (half up), not 1.00
        self.assertEqual(total([(1, "1.005")], "0"), Decimal("1.01"))


class FormatTests(unittest.TestCase):
    def test_positive(self):
        self.assertEqual(format_money("1234.5"), "$1,234.50")

    def test_negative_sign_before_dollar(self):
        self.assertEqual(format_money("-5"), "-$5.00")


if __name__ == "__main__":
    unittest.main()
