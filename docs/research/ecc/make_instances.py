"""Builds instances.json: toy curves y^2 = x^3 + ax + b over F_p with a generator G of PRIME order n.
Point counting is the naive O(p) sum, so keep the bit sizes small (it is done once)."""
import json, random, sys
from ecc import Curve

def is_prime(n):
    if n < 2: return False
    for q in (2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37):
        if n % q == 0: return n == q
    d, s = n - 1, 0
    while d % 2 == 0: d //= 2; s += 1
    for a in (2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37):
        x = pow(a, d, n)
        if x in (1, n - 1): continue
        for _ in range(s - 1):
            x = x * x % n
            if x == n - 1: break
        else:
            return False
    return True

def next_prime(n):
    n |= 1
    while not is_prime(n): n += 2
    return n

def count_points(p, a, b):
    squares = {}
    for y in range(p): squares[y * y % p] = squares.get(y * y % p, 0) + 1
    return 1 + sum(squares.get((x * x * x + a * x + b) % p, 0) for x in range(p))

def sqrt_mod(n, p):   # p = 3 mod 4 only
    r = pow(n, (p + 1) // 4, p)
    return r if r * r % p == n % p else None

def largest_prime_factor(n):
    best, d = 1, 2
    while d * d <= n:
        while n % d == 0: best, n = d, n // d
        d += 1
    return n if n > 1 else best

def build(bits, seed):
    rnd = random.Random(seed)
    while True:
        p = next_prime(rnd.getrandbits(bits) | (1 << (bits - 1)))
        if p % 4 != 3: continue
        a, b = rnd.randrange(p), rnd.randrange(p)
        if (4 * a ** 3 + 27 * b * b) % p == 0: continue
        N = count_points(p, a, b)
        n = largest_prime_factor(N)
        if n < N // 8 or n < 2 ** (bits - 3): continue
        c = Curve(p, a, b)
        while True:
            x = rnd.randrange(p)
            y = sqrt_mod((x ** 3 + a * x + b) % p, p)
            if y is None: continue
            G = c.mul(N // n, (x, y))
            if G is not None: break
        assert c.mul(n, G) is None
        return {"bits": bits, "p": p, "a": a, "b": b, "n": n, "G": list(G)}

if __name__ == "__main__":
    sizes = [int(s) for s in (sys.argv[1:] or ["14", "16", "18", "20", "22", "24"])]
    out = [build(bits, 1000 * bits + i) for bits in sizes for i in range(2)]
    json.dump(out, open("instances.json", "w"), indent=1)
    print(len(out), "instances", [(i["bits"], i["n"].bit_length()) for i in out])
