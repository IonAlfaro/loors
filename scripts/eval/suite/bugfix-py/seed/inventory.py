"""Small inventory with bulk discounts."""


class OutOfStock(Exception):
    pass


class Inventory:
    def __init__(self):
        self.items = {}

    def add(self, sku, price, quantity):
        if price < 0 or quantity < 0:
            raise ValueError("price and quantity must be non-negative")
        current = self.items.get(sku)
        if current:
            current["quantity"] += quantity
            current["price"] = price
        else:
            self.items[sku] = {"price": price, "quantity": quantity}

    def remove(self, sku, quantity):
        item = self.items.get(sku)
        if item is None or item["quantity"] < quantity:
            raise OutOfStock(sku)
        item["quantity"] -= quantity

    def order_total(self, sku, quantity):
        """Price for `quantity` units: 10% off from 10 units, 20% off from 50 units."""
        price = self.items[sku]["price"] * quantity
        if quantity > 50:
            price *= 0.8
        elif quantity > 10:
            price *= 0.9
        return round(price, 2)
