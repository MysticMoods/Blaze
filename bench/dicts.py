def run():
    counts = {}
    for i in range(300000):
        key = "k" + str(i % 1000)
        counts[key] = counts.get(key, 0) + 1
    return [len(counts), counts["k7"]]
print(run())
