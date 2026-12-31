import unittest

from bookings import Bookings


class BookingsTest(unittest.TestCase):
    def test_the_same_days_twice(self):
        bookings = Bookings()
        self.assertTrue(bookings.book(1, 10, 12))
        self.assertFalse(bookings.book(1, 10, 12))
        self.assertTrue(bookings.book(2, 10, 12))


if __name__ == "__main__":
    unittest.main()
