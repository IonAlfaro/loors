def loyalty_rebate(amount):
    """Orders above 100 get 10% off."""
    if amount > 100:
        return round(amount * 0.9, 2)
    return amount

def shipping_fee(amount):
    return 0 if amount > 50 else 4.95
