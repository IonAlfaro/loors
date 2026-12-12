import unittest
from inventory import Inventory, OutOfStock


class InventoryTest(unittest.TestCase):
    def setUp(self):
        self.inv = Inventory()
        self.inv.add("pen", 2.0, 100)

    def test_small_order_has_no_discount(self):
        self.assertEqual(self.inv.order_total("pen", 3), 6.0)

    def test_ten_units_get_ten_percent_off(self):
        self.assertEqual(self.inv.order_total("pen", 10), 18.0)

    def test_remove_more_than_stock_fails(self):
        with self.assertRaises(OutOfStock):
            self.inv.remove("pen", 101)


if __name__ == "__main__":
    unittest.main()
