parts = [str(i) for i in range(300000)]
text = ",".join(parts)
pieces = text.split(",")
n = 0
for p in pieces:
    if "7" in p: n += 1
print(len(text), n, text.upper().count("9"), text.replace("1", "one").count("one"))
