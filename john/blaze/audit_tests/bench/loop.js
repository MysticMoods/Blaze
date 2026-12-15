let t = 0
for (let i = 0; i < 10000000; i++) t = (t + i * i) % 1000003
console.log(t)
