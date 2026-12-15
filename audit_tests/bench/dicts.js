const d = new Map(); for (let i = 0; i < 300000; i++) d.set(i, i * 2)
let s = 0; for (let i = 0; i < 300000; i++) s += d.get(i)
const w = new Map(); for (let i = 0; i < 300000; i++) { const k = "k" + (i % 5000); w.set(k, (w.get(k) || 0) + 1) }
console.log(s, w.size, w.get("k42"))
