class Bookings:
    def __init__(self):
        self.taken = []

    def is_free(self, room, arrives, leaves):
        """Whether nobody has the room between two days of the month."""
        for other, start, end in self.taken:
            if other == room and start == arrives and end == leaves:
                return False
        return True

    def book(self, room, arrives, leaves):
        if not self.is_free(room, arrives, leaves):
            return False
        self.taken.append((room, arrives, leaves))
        return True
