import {test} from 'node:test';
import assert from 'node:assert/strict';
import {createDemo} from '../src/demo.ts';

test('demo trials are isolated and never submit account or configuration changes',()=>{
  const a=createDemo(), b=createDemo();
  const title={catalogId:2,kind:'movie',title:'Example'};
  a.apply('catalog/2',{item:title});
  a.change('catalog/2/watchlist',{enabled:true});
  a.change('requests',{catalogId:2});
  for(const route of ['watchlist','requests']){
    assert.equal(a.apply(route,{items:[]}).items.length,1);
    assert.equal(b.apply(route,{items:[]}).items.length,0);
  }
  assert.equal(a.apply('requests?status=downloading',{items:[]}).items.length,0);
  assert.throws(()=>a.change('admin/connections/example',{}),/disabled/);
  assert.throws(()=>a.change('requests',{catalogId:999}),/disabled/);
});
