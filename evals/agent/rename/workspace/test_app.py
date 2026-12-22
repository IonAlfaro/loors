import unittest
from app.core import compute_total
from app.report import report

class App(unittest.TestCase):
    def test_total(self):
        self.assertEqual(compute_total([(2, 3), (1, 1)]), 7)

    def test_report(self):
        self.assertEqual(report([(2.5, 2)]), "Total: 5.00")

if __name__ == "__main__":
    unittest.main()
