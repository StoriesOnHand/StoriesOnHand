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

test('demo notification read status stays within this visit',()=>{
  const a=createDemo(), b=createDemo();
  const list={unread:1,items:[{id:1,isRead:false}]};
  a.change('notifications/read',{id:1});
  assert.equal(a.apply('notifications?page=1',list).items[0].isRead,true);
  assert.equal(b.apply('notifications?page=1',list).unread,1);
});

test('issue replies and resolution are isolated to one demo visitor',()=>{
  const a=createDemo(), b=createDemo();
  const list={items:[{id:1,state:'open'}]};
  a.change('issues/1/comments',{body:'Caption check'});
  a.change('issues/1/state',{state:'resolved'});
  assert.equal(a.apply('issues/1',{}).comments[0].body,'Caption check');
  assert.equal(a.apply('issues?state=all',list).items[0].state,'resolved');
  assert.equal(b.apply('issues/1',{}).comments.length,0);
  assert.equal(b.apply('issues',list).items[0].state,'open');
});
