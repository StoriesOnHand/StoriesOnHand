export type Mapping = {
  episode:number; sceneSeason:number|null; sceneEpisode:number|null; absolute:number|null; date:boolean;
};

export function mapRange(rows:Mapping[], first:number, last:number, season:number|null, start:number) {
  const valid=(n:number)=>Number.isInteger(n)&&n>=1&&n<=10000;
  if(!valid(first)||!valid(last)||last<first||!valid(start)||!valid(start+last-first))
    throw new Error('Check the episode range and starting number.');
  if(season!==null&&(!Number.isInteger(season)||season<0||season>1000))
    throw new Error('Choose a release season between 0 and 1000.');
  const affected=rows.filter(row=>row.episode>=first&&row.episode<=last);
  if(affected.length!==last-first+1||affected.some((row,i)=>row.episode!==first+i))
    throw new Error('Choose consecutive episodes on this page. Split the range at any gap.');
  const result=rows.map(row=>{
    if(row.episode<first||row.episode>last)return row;
    const number=start+row.episode-first;
    return season===null?{...row,absolute:number}:{...row,sceneSeason:season,sceneEpisode:number};
  });
  const destinations=result.map(row=>season===null?row.absolute:
    row.sceneEpisode===null?null:row.sceneSeason+'-'+row.sceneEpisode).filter(n=>n!==null);
  if(new Set(destinations).size!==destinations.length)
    throw new Error('Two episodes would share a number. Check existing mappings.');
  return result;
}
