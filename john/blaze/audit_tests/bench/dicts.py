d = {}
for i in range(300000): d[i] = i * 2
s = 0
for i in range(300000): s += d[i]
w = {}
for i in range(300000):
    k = "k" + str(i % 5000)
    w[k] = w.get(k, 0) + 1
print(s, len(w), w["k42"])
