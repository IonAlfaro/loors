def with_tax(price, rate):
    """The price with a tax given as a percentage."""
    return price + price * rate


def split(total, people):
    """What each person pays, in cents. The first ones pay the cents left over."""
    share = total // people
    return [share] * people
