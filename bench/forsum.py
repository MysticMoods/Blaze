def run():
    total = 0
    for i in range(3000000):
        total += i & 255
    return total
print(run())
