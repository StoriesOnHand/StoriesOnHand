'use strict';
const assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path'),vm=require('node:vm'),{test}=require('node:test');
const context=vm.createContext({URL,TextDecoder});
vm.runInContext(fs.readFileSync(path.join(__dirname,'../storiesonhand_web/static/mihon-import.js'),'utf8'),context);
test('Mihon links are canonicalized before transmission, not just stripped of query tokens',()=>{
  const clean=context.mihonURL;
  const id='12345678-1234-1234-1234-123456789abc';
  assert.equal(clean('https://mangadex.org/title/'+id+'/fixture-private-slug?foo=ignored#ignored'), 'https://mangadex.org/title/'+id);
  assert.equal(clean('/webtoon/Fictional/chapter-4','Toonily'), 'https://toonily.com/serie/Fictional/');
  assert.equal(clean('https://www.webtoons.com/en/fantasy/fictional/chapter-detail/viewer?title_no=321&episode_no=17'),'https://www.webtoons.com/en/fantasy/fictional/list?title_no=321');
  assert.equal(clean('https://www.webtoons.com/en/profile/private?title_no=321'),null);
  assert.equal(clean('https://www.webtoons.com/en/fantasy/fictional/list?title_no=321&title_no=322'),null);
});
