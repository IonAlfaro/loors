from shop.rules import loyalty_rebate

def total_with_rules(subtotal):
    return loyalty_rebate(subtotal)
