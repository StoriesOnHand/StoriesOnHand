'use strict';

const mihonError=()=>new Error('Choose a readable Mihon or Suwayomi .tachibk backup.');
const mihonText=new TextDecoder('utf-8',{fatal:true});

function* mihonFields(bytes){
  let offset=0;
  const varint=()=>{
    let value=0n;
    for(let index=0;index<10;index++){
      if(offset>=bytes.length)throw mihonError();
      const digit=bytes[offset++];
      if(index===9&&digit>1)throw mihonError();
      value|=BigInt(digit&127)<<BigInt(index*7);
      if(digit<128)return value;
    }
    throw mihonError();
  };
  while(offset<bytes.length){
    const tag=varint(),number=Number(tag>>3n),wire=Number(tag&7n);
    if(number<1||number>536870911)throw mihonError();
    if(wire===0){yield [number,varint()];continue;}
    const size=wire===2?Number(varint()):wire===1?8:wire===5?4:-1;
    if(size<0||size>bytes.length-offset)throw mihonError();
    if(wire===2)yield [number,bytes.subarray(offset,offset+size)];
    offset+=size;
  }
}

function mihonRecord(bytes,numbers){
  const values={};
  for(const [number,value] of mihonFields(bytes))
    if(numbers.includes(number)&&values[number]===undefined)values[number]=value;
  return values;
}

function mihonString(value,limit){
  if(!(value instanceof Uint8Array)||value.length>limit)return '';
  try{return mihonText.decode(value);}catch{return '';}
}

function mihonURL(url,source){
  if(!url||url.length>1000)return null;
  const bases={mangadex:'https://mangadex.org',toonily:'https://toonily.com',webtoon:'https://www.webtoons.com'};
  const normalized=String(source||'').trim().toLowerCase().replace(/[\s-]/g,'');
  const base=bases[normalized==='webtoons'?'webtoon':normalized];
  try{
    if(url.startsWith('/')&&!url.startsWith('//')){
      if(!base)return null;
      url=base+url;
    }
    const address=new URL(url);
    if(address.protocol!=='https:'||address.username||address.password||address.port||!Object.values(bases).includes(address.origin))return null;
    const path=address.pathname,host=address.hostname;
    if(host==='mangadex.org'){
      const match=/^\/title\/([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})(?:\/[^/]{0,200})?\/?$/i.exec(path);
      return match?bases.mangadex+'/title/'+match[1].toLowerCase():null;
    }
    if(host==='toonily.com'){
      const match=/^\/(?:serie|webtoon)\/([A-Za-z0-9_-]{1,200})(?:\/(?:chapter-[A-Za-z0-9_.-]+)?)?\/?$/.exec(path);
      return match?bases.toonily+'/serie/'+match[1]+'/':null;
    }
    const ids=address.searchParams.getAll('title_no');
    const match=/^\/en\/([a-z0-9_-]{1,80})\/([a-z0-9_-]{1,200})\/(?:[A-Za-z0-9_-]{1,200}\/)?(?:list|viewer)\/?$/.exec(path);
    return match&&ids.length===1&&/^[1-9]\d{0,9}$/.test(ids[0])?bases.webtoon+'/en/'+match[1]+'/'+match[2]+'/list?title_no='+ids[0]:null;
  }catch{return null;}
}

async function readMihonBackup(file){
  if(file.size>8*1024*1024)throw new Error('Choose a compressed backup under 8 MB.');
  if(typeof DecompressionStream!=='function')throw new Error('Try importing in a browser with gzip support.');
  const reader=file.stream().pipeThrough(new DecompressionStream('gzip')).getReader();
  const chunks=[];
  let size=0;
  try{
    for(;;){
      const {done,value}=await reader.read();
      if(done)break;
      size+=value.length;
      if(size>32*1024*1024){await reader.cancel();throw new Error('Expanded backup exceeds 32 MB.');}
      chunks.push(value);
    }
  }finally{reader.releaseLock();}
  const bytes=new Uint8Array(size);
  let offset=0;
  for(const chunk of chunks){bytes.set(chunk,offset);offset+=chunk.length;}
  const sources=new Map(),titles=[];
  for(const [field,value] of mihonFields(bytes)){
    if(!(value instanceof Uint8Array))continue;
    if(field===101){
      const row=mihonRecord(value,[1,2]);
      if(sources.size<5000&&typeof row[2]==='bigint')sources.set(row[2],mihonString(row[1],200));
    }else if(field===1){
      if(titles.length>=10000)throw new Error('Choose a backup with at most 10,000 series.');
      const row=mihonRecord(value,[1,2,3,100]);
      if(row[100]===0n)continue;
      titles.push({source:row[1],url:mihonString(row[2],1000),title:mihonString(row[3],500)});
    }
  }
  if(!titles.length)throw new Error('No saved series were found in this backup.');
  const known=new Map();
  let unsupported=0;
  for(const item of titles){
    const url=mihonURL(item.url,sources.get(item.source));
    if(!url){unsupported++;continue;}
    if(!known.has(url))known.set(url,{url,title:item.title||'Untitled series'});
  }
  return {items:[...known.values()],unsupported};
}
