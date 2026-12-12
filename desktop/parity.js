// Usage: node desktop/parity.js <desktop-report.json> <powershell-report.json>
// Compares the Rust report with the PowerShell one: what the dashboard shows and what it may delete.
const fs = require('fs');
const [a, b] = process.argv.slice(2).map((f) => JSON.parse(fs.readFileSync(f, 'utf8')));
const flat = (n, out = new Map()) => { out.set(`${n.p.toLowerCase()}|${n.n}`, n); (n.c || []).forEach((k) => flat(k, out)); return out; };
const ta = flat(a.tree), tb = flat(b.tree);
let diffs = 0, sizeDrift = 0;
const report = (m) => { if (diffs++ < 25) console.log('  ' + m); };
for (const [k, x] of ta) {
  const y = tb.get(k);
  if (!y) { if (x.s >= 0.1) report(`only in A: ${k} ${x.s}`); continue; }
  for (const f of ['v', 'w', 'f', 'd', 'g', 'o']) if (String(x[f] ?? '') !== String(y[f] ?? '')) report(`${f} differs at ${k}: ${x[f]} vs ${y[f]}`);
  if (Math.abs(x.s - y.s) > 0.02) sizeDrift++;
}
for (const [k, y] of tb) if (!ta.has(k) && y.s >= 0.1) report(`only in B: ${k} ${y.s}`);
const items = (r) => new Map(r.items.map((i) => [i.id, i]));
const ia = items(a), ib = items(b);
for (const id of new Set([...ia.keys(), ...ib.keys()])) {
  const x = ia.get(id), y = ib.get(id);
  if (!x || !y) { report(`item ${id} only in ${x ? 'A' : 'B'}`); continue; }
  for (const f of ['label', 'verdict', 'why', 'act', 'mode', 'count']) if (x[f] !== y[f]) report(`item ${id}.${f}: ${x[f]} vs ${y[f]}`);
  const pa = new Map(x.paths.map((p) => [p.p.toLowerCase(), p.d])), pb = new Map(y.paths.map((p) => [p.p.toLowerCase(), p.d]));
  for (const [p, d] of pa) if (pb.has(p) && pb.get(p) !== d) report(`item ${id} action at ${p}: ${d} vs ${pb.get(p)}`);
}
for (const f of ['drive', 'isSystem', 'isAdmin', 'totalGb', 'buildCommand', 'appCommand']) if (JSON.stringify(a[f]) !== JSON.stringify(b[f])) report(`${f}: ${JSON.stringify(a[f]).slice(0, 80)} vs ${JSON.stringify(b[f]).slice(0, 80)}`);
console.log(`nodes A ${ta.size}, B ${tb.size}; items A ${ia.size}, B ${ib.size}; files A ${a.files}, B ${b.files}; counted ${a.countedGb} vs ${b.countedGb} GB`);
console.log(`sizes that moved more than 20 MB between the two scans: ${sizeDrift}`);
console.log(diffs ? `${diffs} difference(s)` : 'MATCH: same folders, verdicts, reasons and delete actions');
process.exit(diffs ? 1 : 0);
