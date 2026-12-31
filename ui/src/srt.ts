export function parseSrt(raw:string){
 const blocks=raw.trim().replace(/\r\n?/g,'\n').split(/\n[ \t]*\n+/);
 if(blocks.length>48)return [];
 const parsed=blocks.map(block=>{
   const match=block.match(/^\d+\n(\d\d:[0-5]\d:[0-5]\d,\d{3}) --> (\d\d:[0-5]\d:[0-5]\d,\d{3})\n([\s\S]+)$/);
   if(!match||match[1]>=match[2]||match[3].includes('-->'))return null;
   const text=match[3].trim();
   return text&&text.length<=3000&&!text.includes('\0')?{time:match[1]+' --> '+match[2],text}:null;
 });
 if(parsed.some(x=>!x)||parsed.reduce((n,x)=>n+(x?.text.length||0),0)>4500)return [];
 return parsed.map(x=>x!);
}
