"""Baby-step giant-step: ~2*sqrt(n) group operations and sqrt(n) memory."""
import math

def solve(curve, G, n, Q):
    m = math.isqrt(n) + 1
    baby, P = {}, None
    for j in range(m):
        baby.setdefault(P, j)
        P = curve.add(P, G)
    step = curve.neg(P)            # -m*G
    R = Q
    for i in range(m + 1):
        if R in baby:
            return (i * m + baby[R]) % n
        R = curve.add(R, step)
    return None
