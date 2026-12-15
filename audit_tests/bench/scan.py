s = "abcdefghij" * 10000
n = 0
i = 0
L = len(s)
while i < L:
    if s[i] == "e": n += 1
    i += 1
print(n)
