import unittest
from tally import count


class CountTests(unittest.TestCase):
    def test_counts(self):
        self.assertEqual(count("a b\nc\n"), (2, 3, 6))


if __name__ == "__main__":
    unittest.main()
