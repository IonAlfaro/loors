import unittest
from inventory import Inventory


class Hidden(unittest.TestCase):
    def setUp(self):
        self.inv = Inventory()
        self.inv.add("pen", 2.0, 200)

    def test_boundaries(self):
        self.assertEqual(self.inv.order_total("pen", 9), 18.0)
        self.assertEqual(self.inv.order_total("pen", 11), 19.8)
        self.assertEqual(self.inv.order_total("pen", 49), 88.2)
        self.assertEqual(self.inv.order_total("pen", 50), 80.0)
        self.assertEqual(self.inv.order_total("pen", 60), 96.0)


if __name__ == "__main__":
    unittest.main()
