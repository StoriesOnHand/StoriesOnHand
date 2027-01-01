import assert from 'node:assert/strict';
import { test } from 'node:test';
import { calendarMonth, readRoute, routePath, pageRows } from '../src/navigation.ts';

const route = path => readRoute(new URL(path, 'http://localhost'));
test('saved title search stays in Watchlist', () => {
  const r=route('/watchlist?q=Wolf%27s&kind=tv');
  assert.equal(r.term,"Wolf's");
  assert.equal(r.kind,'tv');
  assert.equal(routePath(r).split('?')[0],'/watchlist');
  assert.deepEqual(route(routePath(r)),r);
});
test('page links, settings, search and detail survive browser history and reload', () => {
  for (const link of ['/', '/search?q=Two+Titles&kind=movie', '/library?kind=tv', '/library?q=John%27s&kind=movie', '/settings?tab=quality', '/requests', '/calendar', '/discover?title=42', '/issues?report=55']) {
    const original = route(link);
    assert.deepEqual(route(routePath(original)),original);
  }
  assert.equal(route('/discover?title=42').selected,'42');
  assert.equal(route('/settings?tab=quality').tab,'quality');
  assert.equal(route('/search?q=Two+Titles').term,'Two Titles');
  assert.equal(route('/discover?title=-3').selected,undefined);
  assert.equal(route('/library?kind=book').kind,'all');
  assert.equal(route('/unknown').view,'discover');
});

test('multi-kind Discover continues each stream separately and refreshes visible records', () => {
  const movie = {kind:'movie',catalogId:41,requestedGlobally:false};
  const series = {kind:'tv',catalogId:35};
  const refreshed = {...movie,requestedGlobally:true};
  const first = pageRows([], [{items:[movie],hasMore:true},{items:[series],hasMore:false}]);
  const next = pageRows(first.items,[{items:[refreshed],hasMore:false}]);
  assert.equal(first.hasMore,true);
  assert.equal(next.hasMore,false);
  assert.deepEqual(next.items,[refreshed,series]);
});

test('request status survives title search and back navigation', () => {
  const route=readRoute(new URL('https://video.test/requests?status=waiting&q=Dragon&kind=tv'));
  assert.equal(route.requestStatus,'waiting');
  assert.equal(routePath(route),'/requests?status=waiting&q=Dragon&kind=tv');
  assert.equal(readRoute(new URL('https://video.test/requests?status=unknown')).requestStatus,undefined);
});

test('request search retains the request page and type filter', () => {
  const route = readRoute(new URL('https://video.test/requests?q=Bob%E2%80%99s+Burgers&kind=tv'));
  assert.equal(route.requestTitle, 'Bob’s Burgers');
  assert.equal(routePath(route), '/requests?q=Bob%E2%80%99s+Burgers&kind=tv');
});

test('calendar keeps month and scope across navigation and ignores malformed dates', () => {
  const url=new URL('https://video.test/calendar?month=2028-02&scope=all');
  assert.equal(routePath(readRoute(url)),url.pathname+url.search);
  for(const month of ['2027-00','2027-13','9999-12','bad']){
    url.searchParams.set('month',month);
    assert.equal(readRoute(url).month,undefined);
  }
  assert.equal(calendarMonth('2028-02').days,29);
  assert.equal(calendarMonth('2027-12',1).key,'2028-01');
  assert.equal(calendarMonth('2028-01',-1).key,'2027-12');
});
