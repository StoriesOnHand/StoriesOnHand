export function parseSrt(raw:string){
 const blocks=raw.trim().replace(/\r\n?/g,'\n').split(/\n[ \t]*\n+/);
 if(blocks.length>48)return [];
 let previous='';
 const parsed=blocks.map(block=>{
   const match=block.match(/^\d+\n(\d\d:[0-5]\d:[0-5]\d,\d{3}) --> (\d\d:[0-5]\d:[0-5]\d,\d{3})\n([\s\S]+)$/);
   if(!match||match[1]>=match[2]||match[3].includes('-->'))return null;
   if(match[1]<previous||match[3].includes('\0'))return null;
   previous=match[1];
   // Strip formatting locally so tag attributes and positioning never reach the translator.
   const text=match[3].replace(/<br\s*\/?>/gi,'\n').replace(/<\/?(?:i|b|u|s|font|span|br|ruby|rt)\b[^<>]*>|\{\\[^{}]*\}/gi,'').trim();
   if(/<\/?[a-z!]|\\[a-z]+\(|\{\\/i.test(text))return null;
   return text&&text.length<=3000?{time:match[1]+' --> '+match[2],text}:null;
 });
 if(parsed.some(x=>!x)||parsed.reduce((n,x)=>n+(x?.text.length||0),0)>4500)return [];
 return parsed.map(x=>x!);
}
