function run() { const parts = []; for (let i = 0; i < 50000; i++) parts.push("abc"); return parts.join("").length; }
console.log(run());
