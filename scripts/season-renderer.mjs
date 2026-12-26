// Execute the shipped detail template with the actual Rust scanner regression payload.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';

const source = readFileSync(new URL('../assets/app.js', import.meta.url), 'utf8');
const start = source.indexOf('if(result.breakdown?.items?.length){');
const end = source.indexOf('\n    if(state.user.admin', start);
assert.ok(start >= 0 && end > start, 'missing detail template');
let html = '';
runInNewContext(source.slice(start, end), {
  result: { breakdown: JSON.parse(process.argv[2]) },
  escape: String,
  $: () => ({ insertAdjacentHTML: (_, value) => { html += value; } }),
});
assert.match(html, /31 of 40 episodes ready/);
assert.deepEqual([...html.matchAll(/>(\d+\/\d+)<\/span>/g)].map(m => m[1]), ['13/13', '18/18', '0/9']);
