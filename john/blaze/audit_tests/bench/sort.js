let x = 12345n; const xs = []
for (let i = 0; i < 500000; i++) { x = (x * 1103515245n + 12345n) % 2147483648n; xs.push(Number(x)) }
xs.sort((a, b) => a - b); console.log(xs[0], xs[250000], xs[xs.length - 1])
