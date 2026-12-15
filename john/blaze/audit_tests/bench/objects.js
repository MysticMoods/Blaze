class P { constructor(x, y) { this.x = x; this.y = y } norm1() { return Math.abs(this.x) + Math.abs(this.y) } }
const ps = []; for (let i = 0; i < 300000; i++) ps.push(new P(i, -i))
let s = 0; for (const p of ps) s += p.norm1(); console.log(s)
