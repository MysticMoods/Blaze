function run() { const d = new Map(); for (let i = 0; i < 100000; i++) d.set(i, i * 2); let s = 0; for (let i = 0; i < 100000; i++) s += d.get(i); return s; }
console.log(run());
