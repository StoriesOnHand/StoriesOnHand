/* Local, opt-in audiobook data. Never store credentials or authenticated pages. */
'use strict';
const OfflineAudio=(()=>{
  const LIMIT=256*1024*1024,TOTAL=512*1024*1024,COUNT=24;
  const supported=typeof indexedDB!=='undefined'&&globalThis.isSecureContext;
  let opened;
  function db(){
    if(!supported)return Promise.reject(new Error('Use a secure browser to save audiobooks offline.'));
    if(!opened)opened=new Promise((resolve,reject)=>{
      const request=indexedDB.open('storiesonhand-offline-audio',1);
      request.onupgradeneeded=()=>request.result.createObjectStore('records');
      request.onsuccess=()=>resolve(request.result);
      request.onerror=()=>{opened=null;reject(request.error);};
    });
    return opened;
  }
  const read=request=>new Promise((resolve,reject)=>{
    request.onsuccess=()=>resolve(request.result);request.onerror=()=>reject(request.error);
  });
  async function transact(mode,fn){
    const tx=(await db()).transaction('records',mode);
    const settled=new Promise((resolve,reject)=>{
      tx.oncomplete=resolve;
      tx.onabort=()=>reject(tx.error||new Error('The offline library could not be updated.'));
    });
    try{
      const result=await fn(tx.objectStore('records'));
      await settled;
      return result;
    }catch(error){
      try{tx.abort();}catch{}
      await settled.catch(()=>{});
      throw error;
    }
  }
  const ownerOf=store=>read(store.get('owner'));
  async function account(owner){
    return transact('readwrite',async store=>{
      if((await ownerOf(store))===owner)return false;
      await read(store.clear());
      if(owner!==null)await read(store.put(owner,'owner'));
      return true;
    });
  }
  async function list(){
    return transact('readonly',async store=>{
      const owner=await ownerOf(store),rows=await read(store.getAll());
      return rows.filter(row=>row?.owner===owner&&typeof row.key==='string');
    });
  }
  async function putMany(entries){
    return transact('readwrite',async store=>{
      const owner=await ownerOf(store),keys=new Set(entries.map(row=>row.key));
      if(!entries.length||keys.size!==entries.length||entries.some(row=>row.owner!==owner))
        throw Error('The saved recording or signed-in account changed.');
      const rows=(await read(store.getAll())).filter(row=>row?.key);
      if(rows.some(row=>keys.has(row.key)&&row.dirty))
        throw Error('Sync or remove the existing offline progress before replacing these files.');
      const other=rows.filter(row=>!keys.has(row.key));
      const size=[...entries,...other].reduce((sum,row)=>sum+row.blob.size,0);
      if(entries.some(row=>row.blob.size>LIMIT)||size>TOTAL||entries.length+other.length>COUNT)
        throw Error('The recording exceeds the offline limits. Remove saved parts or choose fewer parts.');
      for(const row of entries)await read(store.put(row,row.key));
    });
  }
  function update(key,owner,change){
    return transact('readwrite',async store=>{
      if(await ownerOf(store)!==owner)return false;
      const row=await read(store.get(key));
      if(!row||row.owner!==owner||!change(row))return false;
      await read(store.put(row,key));
      return true;
    });
  }
  function remove(key,owner){
    return transact('readwrite',async store=>{
      if(await ownerOf(store)!==owner)return false;
      await read(store.delete(key));return true;
    });
  }
  return {supported,LIMIT,TOTAL,COUNT,account,list,putMany,update,remove};
})();
