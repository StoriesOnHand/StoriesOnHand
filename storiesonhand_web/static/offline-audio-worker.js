/* Cache the public offline player only. No application or API response is cached. */
'use strict';
const CACHE='storiesonhand-offline-player-ASSET_REVISION';
const SHELL='/offline-audiobooks/';
const FILES=[SHELL,'/assets/offline-audio-store.js','/assets/offline-audio-player.js','/assets/offline-audio.css'];
self.addEventListener('install',event=>event.waitUntil((async()=>{
  const cache=await caches.open(CACHE);
  await cache.addAll(FILES.map(path=>new Request(path,{credentials:'omit',redirect:'error',cache:'reload'})));
  await self.skipWaiting();
})()));
self.addEventListener('activate',event=>event.waitUntil((async()=>{
  for(const key of await caches.keys()){
    if(key.startsWith('storiesonhand-offline-player-')&&key!==CACHE)await caches.delete(key);
  }
  await self.clients.claim();
})()));
self.addEventListener('fetch',event=>{
  const url=new URL(event.request.url);
  if(event.request.method!=='GET'||url.origin!==self.location.origin||url.search||!FILES.includes(url.pathname))return;
  event.respondWith((async()=>{
    const cache=await caches.open(CACHE);
    return await cache.match(url.pathname)||await fetch(event.request);
  })());
});
