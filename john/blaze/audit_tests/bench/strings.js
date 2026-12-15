const parts = []; for (let i = 0; i < 300000; i++) parts.push(String(i))
const text = parts.join(","); const pieces = text.split(",")
let n = 0; for (const p of pieces) if (p.includes("7")) n++
const cnt = (s, sub) => s.split(sub).length - 1
console.log(text.length, n, cnt(text.toUpperCase(), "9"), cnt(text.replaceAll("1", "one"), "one"))
