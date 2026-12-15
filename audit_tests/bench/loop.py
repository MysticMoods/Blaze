t = 0
for i in range(10000000): t = (t + i * i) % 1000003
print(t)
