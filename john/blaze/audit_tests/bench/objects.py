class P:
    def __init__(self, x, y): self.x = x; self.y = y
    def norm1(self): return abs(self.x) + abs(self.y)
def run():
    ps = [P(i, -i) for i in range(300000)]
    s = 0
    for p in ps: s += p.norm1()
    return s
print(run())
