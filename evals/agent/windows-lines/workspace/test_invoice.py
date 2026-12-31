import unittest

from invoice import invoice


class InvoiceTest(unittest.TestCase):
    def test_total(self):
        self.assertIn("Total:     12.10", invoice(10))


if __name__ == "__main__":
    unittest.main()
