def run():
    parts = []
    for i in range(50000):
        parts.append("abc")
    s = "".join(parts)
    return len(s)
print(run())
