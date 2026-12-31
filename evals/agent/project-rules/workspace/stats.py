__all__ = ["biggest", "spread"]


def biggest(values):
    if not values:
        raise ValueError("no values")
    return max(values)


def spread(values):
    if not values:
        raise ValueError("no values")
    return max(values) - min(values)
