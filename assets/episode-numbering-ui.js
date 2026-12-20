/* Reviewed alternate release numbers; library names always remain canonical. */
async function showEpisodeNumbering(identity){
  const version=beginDialog({push:true}),epoch=state.authEpoch,user=state.user?.id;
  $('#detail-content').innerHTML='<section class="release-picker" id="episode-numbering"><p>Loading canonical episodes…</p></section>';
  const root=$('#episode-numbering'),current=()=>root.isConnected&&version===dialogVersion&&epoch===state.authEpoch&&user===state.user?.id;
  let season=null,page=1,sequence=0,data;
  const base='/api/admin/catalog/'+identity+'/numbering';
  const groups=state.demo?Promise.resolve({items:[]}):api(base+'/groups').catch(()=>({items:[]}));
  async function load(){
    const request=++sequence;
    try{
      if(state.demo){root.innerHTML='<h2>Episode numbering</h2><p>The demo cannot change episode matching. In your own installation, review canonical TMDB episodes against alternate season or absolute numbers.</p>';return;}
      const params=new URLSearchParams({page});if(season!==null)params.set('season',season);
      const [result,list]=await Promise.all([api(base+'?'+params),groups]);
      if(!current()||request!==sequence)return;data=result;page=data.page;season=data.season;
      root.innerHTML=`<button class="close-dialog" data-close aria-label="Close episode numbering">${icon('close')}</button><h2>Episode numbering</h2><p>${escape(data.title)}</p><p class="subtle">Files and folders keep TMDB season and episode numbers. When alternate season numbers are saved, downloads use that order exclusively. Episodes without a saved alternate number wait for review. Season lengths never invent anime absolute numbers.</p><label>Canonical season<select id="numbering-season">${data.seasons.map(row=>`<option value="${row.number}" ${row.number===season?'selected':''}>${escape(row.name)}</option>`).join('')}</select></label>${list.items.length?`<details><summary>Preview a catalog episode group</summary><label>Episode group<select id="numbering-group">${list.items.map(row=>`<option value="${escape(row.id)}">${escape(row.name)}${row.type===2?' · Absolute':''}</option>`).join('')}</select></label><button class="secondary" type="button" id="numbering-preview">Preview this page</button><p class="subtle">A catalog group is a proposal. Review its numbers before saving. Daily matching requires an individually reviewed air date; duplicate dates cannot be saved.</p></details>`:''}<form id="numbering-form"><div class="numbering-list">${data.items.map(row=>{const mapping=row.mapping||{};return `<details class="numbering-row" data-numbering-episode="${row.number}"><summary>S${String(season).padStart(2,'0')}E${String(row.number).padStart(2,'0')} · ${escape(row.name)}</summary><div class="default-grid"><label>Alternate season<input data-field="sceneSeason" type="number" min="0" max="1000" value="${mapping.scene?.season??''}" ${row.canMap?'':'disabled'}></label><label>Alternate episode<input data-field="sceneEpisode" type="number" min="1" max="10000" value="${mapping.scene?.episode??''}" ${row.canMap?'':'disabled'}></label><label>Anime absolute number<input data-field="absolute" type="number" min="1" max="10000" value="${mapping.absolute??''}" ${row.canMap?'':'disabled'}></label><label class="inline-check"><input data-field="date" type="checkbox" ${mapping.airDate?'checked':''} ${row.airDate?'':'disabled'}>Use ${escape(row.airDate||'no catalog date')} for daily releases</label></div></details>`;}).join('')}</div><label class="inline-check"><input type="checkbox" id="numbering-reviewed" required>I reviewed these numbers against the canonical episodes.</label><button class="primary" type="submit">Save reviewed numbers</button></form><p role="status" id="numbering-status"></p><nav class="pagination" aria-label="Episode mapping pages"><button class="secondary" type="button" data-numbering-page="${page-1}" ${page<=1?'disabled':''}>Previous</button><span>Page ${page} of ${data.totalPages} · ${data.total} episodes</span><button class="secondary" type="button" data-numbering-page="${page+1}" ${page>=data.totalPages?'disabled':''}>Next</button></nav><a href="/help#episode-numbering" target="_blank" rel="noopener">Episode numbering help ↗</a>`;
      root.querySelector('#numbering-season').addEventListener('change',event=>{season=Number(event.target.value);page=1;load();});
      root.querySelector('#numbering-preview')?.addEventListener('click',async event=>{
        const button=event.currentTarget;button.disabled=true;
        try{
          const result=await api(base+'/preview?'+new URLSearchParams({season,page}),{method:'POST',body:{groupId:root.querySelector('#numbering-group').value}});
          if(!current()||request!==sequence)return;
          for(const row of result.items){const fields=root.querySelector('[data-numbering-episode="'+row.episode+'"]');if(fields)for(const key of ['sceneSeason','sceneEpisode','absolute'])fields.querySelector('[data-field="'+key+'"]').value=row[key]??'';}
          root.querySelector('#numbering-reviewed').checked=false;root.querySelector('#numbering-status').textContent=result.message+' '+result.items.length+' episodes proposed.';
        }catch(error){if(current()&&request===sequence)root.querySelector('#numbering-status').textContent=error.message;}
        finally{if(current()&&request===sequence)button.disabled=false;}
      });
      root.querySelector('#numbering-form').addEventListener('submit',async event=>{
        event.preventDefault();if(!current()||request!==sequence)return;
        const button=event.currentTarget.querySelector('button');button.disabled=true;
        const mappings=[...root.querySelectorAll('[data-numbering-episode]')].map(row=>({episode:Number(row.dataset.numberingEpisode),date:row.querySelector('[data-field="date"]').checked,...Object.fromEntries(['sceneSeason','sceneEpisode','absolute'].map(key=>{const value=row.querySelector('[data-field="'+key+'"]').value;return [key,value===''?null:Number(value)];}))}));
        try{const result=await api(base+'?'+new URLSearchParams({season,page}),{method:'POST',body:{revision:data.revision,mappings}});if(current()&&request===sequence){data.revision=result.revision;root.querySelector('#numbering-status').textContent=result.message;}}
        catch(error){if(current()&&request===sequence)root.querySelector('#numbering-status').textContent=error.message;}
        finally{if(current()&&request===sequence)button.disabled=false;}
      });
    }catch(error){if(current()&&request===sequence)root.textContent=error.message;}
  }
  root.addEventListener('click',event=>{const button=event.target.closest('[data-numbering-page]');if(button&&current()){page=Number(button.dataset.numberingPage);load();}});
  await load();
}
document.addEventListener('click',event=>{const button=event.target.closest('[data-episode-numbering]');if(button&&state.user?.admin)showEpisodeNumbering(Number(button.dataset.episodeNumbering));});
