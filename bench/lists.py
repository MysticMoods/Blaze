def run():
    xs = []
    for i in range(300000):
        xs.append(i * 2)
    total = 0
    for x in xs:
        total += x
    ys = [x + 1 for x in xs if x % 3 == 0]
    return [total, len(ys), sorted(ys, reverse=True)[0]]
print(run())
