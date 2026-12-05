"""Pollard's rho for the discrete logarithm (Teske's 16-way additive walk): ~sqrt(pi*n/2) group operations."""
import random

def solve(curve, G, n, Q):
    rnd = random.Random(1)
    for _ in range(50):
        table = []
        for _ in range(16):
            a, b = rnd.randrange(n), rnd.randrange(n)
            table.append((a, b, curve.add(curve.mul(a, G), curve.mul(b, Q))))
        def step(P, a, b):
            if P is None:
                return None, a, b
            i = P[0] % 16
            da, db, M = table[i]
            return curve.add(P, M), (a + da) % n, (b + db) % n
        a0, b0 = rnd.randrange(n), rnd.randrange(n)
        P = curve.add(curve.mul(a0, G), curve.mul(b0, Q))
        # Distinguished points (Van Oorschot-Wiener) find a collision without Floyd's 3x cost.
        seen, a, b = {}, a0, b0
        mask = max(1, int(n ** 0.5) // 8)
        for _ in range(int(40 * n ** 0.5) + 100):
            P, a, b = step(P, a, b)
            if P is not None and P[0] % mask == 0:
                if P in seen and seen[P] != (a, b):
                    a2, b2 = seen[P]
                    db = (b2 - b) % n
                    if db:
                        k = (a - a2) * pow(db, -1, n) % n
                        if curve.mul(k, G) == Q:
                            return k
                    break
                seen[P] = (a, b)
    return None
