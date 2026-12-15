let count = 0
for (let py = 0; py < 200; py++) for (let px = 0; px < 200; px++) {
  const cr = px / 100.0 - 1.5, ci = py / 100.0 - 1.0; let zr = 0, zi = 0, k = 0
  while (k < 100 && zr * zr + zi * zi < 4.0) { const t = zr * zr - zi * zi + cr; zi = 2 * zr * zi + ci; zr = t; k++ }
  if (k === 100) count++ }
console.log(count)
