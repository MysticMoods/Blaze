def run():
    d = {}
    for i in range(100000):
        d[i] = i * 2
    s = 0
    for i in range(100000):
        s += d[i]
    return s
print(run())
