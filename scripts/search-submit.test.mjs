import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {resolve} from 'node:path';
import {createRequire} from 'node:module';
import {after, before, test} from 'node:test';

// Already-installed tools; only the application document/assets and local fixtures are served.
const require = createRequire(import.meta.url);
const {chromium} = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const assets = resolve(process.env.SOH_ASSETS || 'assets');
const origin = 'http://soh-search.test';
const fullTitle = 'The Long Archive of the Midnight Train and the Disappearing Blue Door';
const item = (catalogId, kind = 'movie', fields = {}) => ({catalogId, kind,
  title: catalogId <= 2 ? fullTitle : `Midnight Archive entry ${catalogId}`,
  year: 2024, rating: 8.4, genres: ['Drama'], released: true,
  cover: `/api/catalog/${catalogId}/cover`, description: `Synthetic overview for edition ${catalogId}.`, ...fields});
const items = [item(1, 'movie', {year: 1984, inLibrary: true}), item(2, 'tv', {year: 2023, requestedGlobally: true}),
  item(3, 'anime', {year: 2020}), ...Array.from({length: 14}, (_, i) => item(i + 4, 'movie', {rating: 6, genres: ['Comedy']}))];
const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="40" height="60"><rect width="40" height="60" fill="teal"/></svg>';
let browser;
before(async () => {browser = await chromium.launch({executablePath: process.env.CHROME, args: ['--no-sandbox', '--disable-gpu', '--disable-background-networking']});});
after(async () => {await browser?.close();});

async function flow(fn, {touch = false, path = '/requests'} = {}) {
  const context = await browser.newContext({viewport: touch ? {width:390,height:844} : {width:1280,height:900},
    isMobile:touch, hasTouch:touch, reducedMotion:'reduce', serviceWorkers:'block'});
  const queries = [], details = [], forbidden = [], loaded = [], pageErrors = [];
  await context.route('**/*', async route => {
    const req = route.request(), url = new URL(req.url()), p = url.pathname;
    const json = (data, status = 200) => route.fulfill({status, json:data});
    if (url.origin !== origin || req.method() !== 'GET') {
      forbidden.push(`${req.method()} ${url}`); return route.abort();
    }
    if (req.resourceType() === 'document') return route.fulfill({path:resolve(assets,'index.html'),contentType:'text/html'});
    if (p.startsWith('/assets/')) {
      try {
        const body = await readFile(resolve(assets,p.slice('/assets/'.length)));
        loaded.push(p);
        return route.fulfill({body,contentType:p.endsWith('.css')?'text/css':p.endsWith('.js')?'text/javascript':'application/octet-stream'});
      } catch {return route.fulfill({status:404,body:'asset not found'});}
    }
    if (/^\/api\/catalog\/\d+\/cover$/.test(p) || p.startsWith('/brand-assets/')) {
      return route.fulfill({contentType:p.endsWith('.css')?'text/css':'image/svg+xml',body:p.endsWith('.css')?'':svg});
    }
    if (p === '/api/session') return json({user:{id:1,name:'Fixture user',admin:false},providers:[],downloadsEnabled:false});
    if (p === '/api/media-types') return json({visibleKinds:['movie','tv','anime']});
    if (p === '/api/search') {
      const q = url.searchParams.get('q'), flow = url.searchParams.get('flow'), since = url.searchParams.get('since');
      queries.push({q, flow, since});
      if (q === 'Delayed' || q === 'Old query') await new Promise(r=>setTimeout(r,700));
      if (q === 'Error query') return json({message:'Synthetic search error'},503);
      if (q === 'Empty query') return json({items:[],pending:false,revision:1});
      if (q === 'Old query') return json({items:[item(91,'movie',{title:'Stale old hit'})],pending:false,revision:1});
      if (q === 'Progressive' && !since) return json({items:items.slice(0,2),pending:true,revision:1,retryAfterMs:250});
      return json({items:q === 'Progressive' ? [item(18),...items] : items, pending:false,revision:2});
    }
    const detail = /^\/api\/catalog\/(\d+)$/.exec(p);
    if (detail) { const id = Number(detail[1]); details.push(id); return json({item:items.find(x=>x.catalogId===id)||item(id)}); }
    return json({items:[],collections:[],total:0,pages:1});
  });
  const page = await context.newPage(); page.setDefaultTimeout(2000);
  page.on('pageerror', e=>pageErrors.push(e.message));
  try {
    await page.goto(origin+path);
    try { await page.locator('#application').waitFor({state:'visible'}); }
    catch (error) { throw new Error(`${await page.locator('#login-error').textContent()} | ${pageErrors.join(' | ')} | ${forbidden.join(' | ')}`, {cause:error}); }
    for (const filename of ['app.js','cinema.js','search-page.js','search-core.js','search.css']) assert(loaded.includes('/assets/'+filename), filename+' must be loaded');
    await fn({page,queries,details});
    assert.deepEqual(forbidden, [], 'no outbound or write requests');
    assert.deepEqual(pageErrors, [], 'no uncaught application exceptions');
  } finally { await context.close(); }
}
const overlay = p=>p.locator('#cine-palette');
const input = p=>p.locator('#cine-palette-input');
const all = p=>overlay(p).getByRole('button',{name:'See all results',exact:true});
const options = p=>overlay(p).locator('[data-result][role="option"]');
async function open(p, touch=false) { const trigger=p.locator('#topbar-search'); await (touch?trigger.tap():trigger.click()); await input(p).waitFor(); }
async function resultPage(p,q) {
  assert.equal(new URL(p.url()).pathname,'/search');
  assert.equal(new URL(p.url()).searchParams.get('q'),q);
  await p.waitForFunction(value => document.querySelector('#sx-page-input')?.value === value, q, {timeout:2000});
  assert.equal(await p.locator('#sx-page-input').inputValue(),q);
  assert.equal(await overlay(p).evaluate(d=>d.open),false);
  assert.equal(await p.evaluate(()=>document.documentElement.classList.contains('soh-search-open')),false);
}

test('plain Enter with populated suggestions opens full search, not the first title', () => flow(async ({page:p,details})=>{
  await open(p); await input(p).fill('Midnight'); await options(p).first().waitFor();
  assert.equal(await options(p).count(),12);
  await input(p).press('Enter'); await resultPage(p,'Midnight');
  await p.locator('#sx-results [data-result="17"]').waitFor();
  assert.equal(await p.locator('#sx-results [data-result]').count(),17); assert.deepEqual(details,[]);
}));

test('native Enter before debounce keeps the exact query and supports Back and reload',()=>flow(async ({page:p,queries})=>{
  const q='  MiDnight + é & ?  ';
  await open(p); await input(p).evaluate((el,q)=>{el.value=q;el.dispatchEvent(new InputEvent('input',{bubbles:true}));el.form?.requestSubmit();},q);
  await resultPage(p,q); await p.locator('#sx-results [data-result="1"]').waitFor();
  assert.deepEqual(queries.map(x=>x.q),[q.trim()]);
  await p.reload(); await resultPage(p,q); await p.goBack();
  assert.equal(new URL(p.url()).pathname,'/requests'); assert.equal(await overlay(p).evaluate(d=>d.open),false);
},{touch:true}));

for (const [q,heading] of [['Delayed',''],['Empty query','No results'],['Error query','Search could not finish']]) {
  test(`Enter opens full search when overlay response is ${q}`,()=>flow(async ({page:p})=>{
    await open(p); await input(p).fill(q);
    if(q==='Delayed') await p.waitForRequest(r=>new URL(r.url()).searchParams.get('q')===q);
    else await p.locator(q==='Error query'?'#cine-palette-status':'#cine-palette-heading').filter({hasText:q==='Error query'?/error|503/i:/No results/i}).waitFor();
    await input(p).press('Enter'); await resultPage(p,q);
    if(heading) await p.locator('#sx-results h2').filter({hasText:heading}).waitFor();
    else await p.locator('#sx-results [data-result="17"]').waitFor();
    assert.doesNotMatch(await p.locator('#sx-count').innerText(),/checking other sources/);
  }));
}

test('Tab reaches See all results; the link to all results is outside the suggestions scroll',()=>flow(async ({page:p})=>{
  await open(p); await input(p).fill('Midnight'); await options(p).first().waitFor();
  await input(p).press('Tab'); assert.equal(await all(p).evaluate(b=>document.activeElement===b),true);
  assert.equal(await all(p).evaluate(el=>el.closest('#cine-palette-list')===null),true);
  await p.keyboard.press('Enter'); await resultPage(p,'Midnight');
}));

test('desktop click uses the current input even before results load',()=>flow(async ({page:p,details})=>{
  await open(p); await input(p).fill('Delayed');
  await all(p).click(); await resultPage(p,'Delayed');
  assert.deepEqual(details,[]);
}));

test('390px touch can open all results and compare full titles in poster and list views',()=>flow(async ({page:p})=>{
  await open(p,true); await input(p).fill('Midnight'); await options(p).first().waitFor();
  const box=await all(p).boundingBox(); assert(box && box.height>=44 && box.x>=0 && box.x+box.width<=390);
  assert(await all(p).evaluate(el=>{const r=el.getBoundingClientRect();return el.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2));}));
  await all(p).tap(); await resultPage(p,'Midnight');
  for (const layout of ['Poster','List']) {
    if(layout==='List') await p.getByRole('button',{name:'List',exact:true}).tap();
    const result=p.locator('#sx-results [data-result="1"]');
    const title=result.getByText(fullTitle,{exact:true}); await title.waitFor();
    const styles=await title.evaluate(el=>{const s=getComputedStyle(el), r=document.createRange();r.selectNodeContents(el);return [s.whiteSpace,s.textOverflow,r.getClientRects().length];});
    assert.deepEqual(styles.slice(0,2),['normal','clip']); if(layout==='Poster') assert(styles[2]>1);
    await result.locator('img').scrollIntoViewIfNeeded(); await p.waitForFunction(()=>document.querySelector('#sx-results [data-result="1"] img')?.naturalWidth>0);
    assert.match(await result.innerText(),/1984.*Movie/s); assert.match(await result.innerText(),/In library/);
    assert.match(await result.innerText(),/Synthetic overview for edition 1/);
    assert.match(await p.locator('#sx-results [data-result="2"]').innerText(),/2023.*TV.*Requested|Requested.*2023.*TV/s);
    assert.match(await p.locator('#sx-results [data-result="3"]').innerText(),/Anime/);
    assert.equal(await p.locator('#sx-results [data-result]').count(),17);
    assert(await p.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  }
},{touch:true}));

test('deliberate arrow selection survives progressive repaint and opens only that title',()=>flow(async ({page:p,details})=>{
  await open(p); await input(p).fill('Progressive'); await options(p).first().waitFor();
  await input(p).press('ArrowDown');
  const current=()=>input(p).evaluate(el=>document.getElementById(el.getAttribute('aria-activedescendant'))?.dataset.result);
  assert.equal(await current(),'1');
  await overlay(p).locator('[data-result="18"]').waitFor(); assert.equal(await current(),'1');
  await input(p).press('Enter'); await p.locator('#detail-dialog[open] h2').waitFor();
  assert.deepEqual(details,[1]); assert.equal(new URL(p.url()).pathname,'/requests');
  assert.equal(await p.evaluate(()=>document.documentElement.classList.contains('soh-search-open')),false);
}));

test('a direct touch on a suggestion opens its own details',()=>flow(async ({page:p,details})=>{
  await open(p,true); await input(p).fill('Midnight');
  await overlay(p).locator('[data-result="1"] strong').tap(); await p.locator('#detail-dialog[open] h2').waitFor();
  assert.deepEqual(details,[1]); assert.equal(new URL(p.url()).pathname,'/requests');
},{touch:true}));

test('a stale overlay response cannot open an old title after an input edit',()=>flow(async ({page:p,details,queries})=>{
  await open(p); await input(p).fill('Old query');
  await p.waitForRequest(r=>new URL(r.url()).searchParams.get('q')==='Old query');
  await input(p).fill('Midnight'); await options(p).first().waitFor();
  assert.notEqual(queries[0].flow,queries[1].flow,'different query lifetimes cannot reuse progressive server state');
  await input(p).press('Enter'); await resultPage(p,'Midnight');
  await p.locator('#sx-results [data-result="17"]').waitFor(); await p.waitForTimeout(750);
  assert.equal(await p.locator('[data-result="91"]').count(),0); assert.deepEqual(details,[]);
  assert(queries.every(x=>['Old query','Midnight'].includes(x.q)));
}));

test('leaving the full page during its debounce cannot replace the Back destination',()=>flow(async ({page:p})=>{
  await open(p); await input(p).fill('Midnight'); await input(p).press('Enter'); await resultPage(p,'Midnight');
  await p.locator('#sx-page-input').fill('Old query'); await p.goBack();
  await p.waitForTimeout(800);
  assert.equal(new URL(p.url()).pathname,'/requests');
  assert.equal(await p.locator('#sx-page-input').count(),0);
}));

test('deep link filters are real, retained on overlay submit, and restored by browser Back',()=>flow(async ({page:p})=>{
  const rows=p.locator('#sx-results [data-result]'); await rows.first().waitFor();
  assert.equal(await rows.count(),1); assert.equal(await rows.first().getAttribute('data-result'),'2');
  assert.equal(await p.locator('[name="sx-kind"][value="tv"]').isChecked(),true);
  await open(p); await input(p).fill('Midnight Again'); await input(p).press('Enter'); await resultPage(p,'Midnight Again');
  await rows.first().waitFor(); assert.equal(await rows.count(),1);
  for (const [key,value] of Object.entries({kind:'tv',genre:'drama',decade:'2020',rating:'8',availability:'requested',sort:'year',view:'list'})) {
    assert.equal(new URL(p.url()).searchParams.get(key),value);
  }
  await p.locator('button[data-sx-remove="kind"]').click(); await p.goBack();
  assert.equal(new URL(p.url()).searchParams.get('kind'),'tv');
  await p.goBack(); await resultPage(p,'Midnight'); await rows.first().waitFor();
  assert.equal(await rows.count(),1);
  await rows.first().getByRole('button',{name:fullTitle,exact:true}).press('Enter');
  await p.locator('#detail-dialog[open] h2').waitFor();
},{path:'/search?q=Midnight&kind=tv&genre=drama&decade=2020&rating=8&availability=requested&sort=year&view=list'}));
