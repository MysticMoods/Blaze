def mandel():
    count = 0
    for py in range(200):
        for px in range(200):
            cr = px / 100.0 - 1.5; ci = py / 100.0 - 1.0
            zr = 0.0; zi = 0.0; k = 0
            while k < 100 and zr * zr + zi * zi < 4.0:
                t = zr * zr - zi * zi + cr; zi = 2.0 * zr * zi + ci; zr = t; k += 1
            if k == 100: count += 1
    return count
print(mandel())
