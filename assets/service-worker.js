'use strict';
// No response caching: authenticated pages and private records stay on the server.
self.addEventListener('push',event=>{
  let data={};try{data=event.data?.json()||{};}catch{}
  event.waitUntil(self.registration.showNotification('Stories on Hand',{
    body:'You have a new private update.',icon:'/assets/stories-brand.svg#icon',
    tag:'stories-private-update',data:{url:'/notifications'}
  }));
});
self.addEventListener('notificationclick',event=>{
  event.notification.close();
  event.waitUntil((async()=>{
    const target=new URL('/notifications',self.location.origin).href;
    const windows=await self.clients.matchAll({type:'window',includeUncontrolled:true});
    const own=windows.find(client=>new URL(client.url).origin===self.location.origin);
    if(own){await own.navigate(target);await own.focus();}else await self.clients.openWindow(target);
  })());
});
