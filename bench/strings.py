def run():
    parts = []
    for i in range(200000):
        parts.append(str(i))
    text = ",".join(parts)
    pieces = text.split(",")
    upper = 0
    for p in pieces:
        if p.startswith("1"):
            upper += len(p)
    return [len(text), upper]
print(run())
