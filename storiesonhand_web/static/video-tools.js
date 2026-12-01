'use strict';

async function videoExplore(main,id){
  const preferences=await api('/api/preferences').catch(()=>({}));
  if(id!==state.renderId)return;
  main.innerHTML=intro('Explore movies & shows','Find something by genre, year, original language or streaming service.')+`<form id="explore-form" class="explore-form"><label>Category<select name="kind">${['movie','tv','anime'].filter(k=>availableKinds().includes(k)).map(k=>`<option value="${k}">${labels[k]}</option>`).join('')}</select></label><label>Genre<select name="genre"><option value="">Any genre</option></select></label><label>Order<select name="sort"><option value="popular">Popular</option><option value="rating">Highest rated</option><option value="newest">Newest</option><option value="oldest">Oldest</option></select></label><label>From year<input name="yearFrom" type="number" min="1870" max="2100" placeholder="Any"></label><label>To year<input name="yearTo" type="number" min="1870" max="2100" placeholder="Any"></label><label>Original language<select name="language"><option value="">Any language</option>${Object.entries(preferences.languages||{en:'English',ja:'Japanese',ko:'Korean',zh:'Chinese',es:'Spanish',fr:'French'}).map(([v,t])=>`<option value="${v}">${t}</option>`).join('')}</select></label><details class="explore-services"><summary>Service, studio or network</summary><div><label>Country code<input name="region" maxlength="2" pattern="[A-Za-z]{2}" value="US"></label><label>Streaming service<select name="provider"><option value="">Any service</option></select></label><label>Studio ID (optional)<input name="company" type="number" min="1" max="10000000"></label><label>Network ID · TV only<input name="network" type="number" min="1" max="10000000"></label></div><p class="subtle">TMDB studio and network identifiers. Streaming availability is supplied by JustWatch and may require payment.</p></details><button type="submit" class="secondary">Find titles</button></form><p id="explore-status" role="status"></p><div id="explore-results" class="grid"></div><div id="explore-pages" class="browse-more"></div>`;
  const form=$('#explore-form');let version=0,controller,page=1,timer;
  form.elements.region.value=preferences.discoveryRegion||'US';
  form.elements.language.value=preferences.discoveryLanguage||'';
  const setLanguageAvailability=()=>{form.elements.language.disabled=form.elements.kind.value==='anime';};
  setLanguageAvailability();
  async function options(){
    const kind=form.elements.kind.value,region=form.elements.region.value.toUpperCase();
    try{const data=await api('/api/explore/options?kind='+kind+'&region='+encodeURIComponent(region));if(!form.isConnected||kind!==form.elements.kind.value||region!==form.elements.region.value.toUpperCase())return;
      for(const [key,items] of [['genre',data.genres],['provider',data.providers]]){const select=form.elements[key],value=select.value;select.innerHTML='<option value="">Any '+(key==='genre'?'genre':'service')+'</option>'+items.map(item=>`<option value="${item.id}">${escape(item.name)}</option>`).join('');select.value=[...select.options].some(o=>o.value===value)?value:'';}
    }catch(e){if(form.isConnected)$('#explore-status').textContent=e.message;}
  }
  async function load(next=false){
    if(!form.reportValidity())return;const current=++version;controller?.abort();controller=new AbortController();if(!next)page=1;
    const query=new URLSearchParams([...new FormData(form)].filter(([,v])=>v));query.set('page',page);if(!form.elements.language.disabled)query.set('language',form.elements.language.value);query.set('region',form.elements.region.value.toUpperCase());$('#explore-status').textContent='Finding titles…';
    try{const data=await api('/api/explore?'+query,{signal:controller.signal});if(current!==version||id!==state.renderId)return;
      if(!next)$('#explore-results').replaceChildren();$('#explore-results').insertAdjacentHTML('beforeend',data.items.map(card).join(''));
      $('#explore-status').textContent=data.items.length?(state.demo?'Fictional demo selections.':'TMDB selections · your content settings apply.'):'No matching titles on this page. Try different filters or the next page.';
      $('#explore-pages').innerHTML=data.hasMore?'<button class="secondary" id="explore-more">Show more</button>':'<p class="subtle">End of these selections.</p>';
      if(data.hasMore)$('#explore-more').onclick=()=>{page++;load(true);};
    }catch(e){if(e.name!=='AbortError'&&current===version&&id===state.renderId)$('#explore-status').textContent=e.message;}
  }
  form.onsubmit=e=>{e.preventDefault();load();};
  form.onchange=e=>{setLanguageAvailability();if(['kind','region'].includes(e.target.name))options();clearTimeout(timer);timer=setTimeout(()=>load(),250);};
  await options();if(id===state.renderId)await load();
}

async function showEpisodes(identity,season,page=1,push=true,manual=false){
  const epoch=state.authEpoch,user=state.user?.id;
  const current=()=>version===dialogVersion&&epoch===state.authEpoch&&user===state.user?.id&&$('#detail-dialog').open;
  const version=beginDialog({push});$('#detail-content').innerHTML='<section class="season-picker"><p>Loading episodes…</p></section>';
  try{const data=await api('/api/catalog/'+identity+'/episodes?season='+season+'&page='+page);if(!current())return;
    $('#detail-content').innerHTML=`<section class="season-picker"><button class="close-dialog" data-close aria-label="Close episodes">${icon('close')}</button><span class="eyebrow">Season ${data.season}</span><h2>${escape(state.cards.get(identity)?.title)}</h2><p class="subtle">${data.total} episodes · Only monitored episodes are requested when they air.</p><div class="episode-list" data-title="${identity}" data-season="${season}" data-page="${page}" data-manual="${manual}">${data.items.map(ep=>`<article><div><span class="episode-number">${ep.number}</span><strong>${escape(ep.name||'Episode '+ep.number)}</strong><span class="status">${ep.inLibrary?'✓ In library':!ep.aired?'Not yet aired':ep.requestedByYou?'Requested by you':ep.requested?'Requested':'Not requested'}</span></div><small>${escape(ep.airDate||'Air date unknown')}${ep.runtime?' · '+ep.runtime+' min':''}</small>${data.canMonitor&&!state.demo?`<button type="button" class="secondary" data-episode-toggle="${ep.number}" data-monitored="${ep.requestedByYou}">${ep.requestedByYou?'Stop monitoring':'Monitor episode'}</button>`:''}${ep.description?`<details><summary>Description</summary><p>${escape(ep.description)}</p></details>`:''}</article>`).join('')||'<p>No episodes are listed yet.</p>'}</div><div class="notification-actions">${page>1?`<button class="secondary" id="episodes-previous" data-manual="${manual}" data-episodes-page="${page-1}" data-episode-title="${identity}" data-season="${season}">Previous</button>`:''}${data.hasMore?`<button class="secondary" id="episodes-next" data-manual="${manual}" data-episodes-page="${page+1}" data-episode-title="${identity}" data-season="${season}">Next</button>`:''}<button class="secondary" data-manual="${manual}" data-seasons="${identity}">Choose seasons</button></div><p id="episode-feedback" role="status"></p></section>`;

  }catch(e){if(current())$('#detail-content').innerHTML='<section class="season-picker"><h2>Episodes unavailable</h2><p>'+escape(e.message)+'</p><button class="secondary" data-close>Close</button></section>';}
}

async function showProviders(identity){
  const version=beginDialog({push:true});$('#detail-content').innerHTML='<section class="season-picker"><h2>Where to watch</h2><form id="provider-country"><label>Country code<input name="region" value="US" maxlength="2" pattern="[A-Za-z]{2}" required></label><button class="secondary">Check availability</button></form><div id="provider-offers" aria-live="polite"></div><button class="close-dialog" data-close aria-label="Close providers">'+icon('close')+'</button></section>';
  const form=$('#provider-country');let counter=0;
  async function load(){const n=++counter;$('#provider-offers').textContent='Checking availability…';try{const data=await api('/api/catalog/'+identity+'/providers?region='+encodeURIComponent(form.elements.region.value.toUpperCase()));if(version!==dialogVersion||n!==counter)return;
    $('#provider-offers').innerHTML=data.groups.map(group=>`<section><h3>${escape(group.label)}</h3><p>${group.names.map(escape).join(' · ')}</p></section>`).join('')+(data.groups.length?'':'<p>No offers listed in this country.</p>')+`<p class="subtle">${escape(data.attribution)}</p>${data.link?`<a class="secondary" href="${escape(data.link)}" target="_blank" rel="noopener noreferrer">See provider links on TMDB ↗</a>`:''}`;
  }catch(e){if(version===dialogVersion)$('#provider-offers').textContent=e.message;}}
  form.onsubmit=e=>{e.preventDefault();load();};
  const preferences=await api('/api/preferences').catch(()=>({}));
  if(version!==dialogVersion||!form.isConnected||counter)return;
  form.elements.region.value=preferences.discoveryRegion||'US';
  await load();
}

async function showPerson(identity,page=1,push=true){
  const version=beginDialog({push});$('#detail-content').innerHTML='<section class="collection-picker"><p>Finding filmography…</p></section>';
  try{const data=await api('/api/people/'+identity+'?page='+page);if(version!==dialogVersion||!$('#detail-dialog').open)return;
    $('#detail-content').innerHTML=`<section class="collection-picker"><button class="close-dialog" data-close aria-label="Close person">${icon('close')}</button><h2>${escape(data.name)}</h2>${data.biography?'<details><summary>About</summary><p>'+escape(data.biography)+'</p></details>':''}<h3>Movies & shows</h3><div class="collection-poster-grid">${data.items.map(card).join('')}</div><div class="notification-actions">${page>1?`<button class="secondary" id="person-previous" data-person-page="${page-1}" data-person-id="${identity}">Previous</button>`:''}${data.hasMore?`<button class="secondary" id="person-next" data-person-page="${page+1}" data-person-id="${identity}">Next</button>`:''}</div></section>`;

  }catch(e){if(version===dialogVersion)$('#detail-content').innerHTML='<section class="collection-picker"><p>'+escape(e.message)+'</p><button class="secondary" data-close>Close</button></section>';}
}

async function changeEpisodeMonitoring(button){
  const list=button.closest('.episode-list');
  if(!list||list.dataset.busy||!$('#detail-dialog').open)return;
  const version=dialogVersion,epoch=state.authEpoch,user=state.user?.id;
  const current=()=>list.isConnected&&version===dialogVersion&&epoch===state.authEpoch&&user===state.user?.id&&$('#detail-dialog').open;
  const identity=Number(list.dataset.title),season=Number(list.dataset.season),page=Number(list.dataset.page),manual=list.dataset.manual==='true';
  const episode=Number(button.dataset.episodeToggle),stopping=button.dataset.monitored==='true';
  const path=stopping?'/api/catalog/'+identity+'/episodes/unmonitor':'/api/requests';
  const body=stopping?{season,episode,page}:{catalogId:identity,manual,seasonSelection:{seasons:[],episodeSelection:{season,page,numbers:[episode]}}};
  list.dataset.busy='true';button.disabled=true;
  try{
    const result=await api(path,{method:'POST',body});if(!current())return;
    const dialog=$('#detail-dialog'),scroll=dialog.scrollTop;
    toast(result.message);await showEpisodes(identity,season,page,false,manual);
    if(dialogVersion===version+1&&state.authEpoch===epoch&&dialog.open)dialog.scrollTop=scroll;
  }catch(error){if(current())$('#episode-feedback').textContent=error.message;}
  finally{delete list.dataset.busy;button.disabled=false;}
}

document.addEventListener('click',event=>{
  const toggle=event.target.closest('[data-episode-toggle]');if(toggle){changeEpisodeMonitoring(toggle);return;}
  const episodePage=event.target.closest('[data-episodes-page]');if(episodePage){showEpisodes(Number(episodePage.dataset.episodeTitle),Number(episodePage.dataset.season),Number(episodePage.dataset.episodesPage),false,episodePage.dataset.manual==='true');return;}
  const personPage=event.target.closest('[data-person-page]');if(personPage){showPerson(Number(personPage.dataset.personId),Number(personPage.dataset.personPage),false);return;}
  const episodes=event.target.closest('[data-episodes]');if(episodes){event.preventDefault();showEpisodes(Number(episodes.dataset.episodes),Number(episodes.dataset.season),1,true,episodes.dataset.manual==='true');return;}
  const providers=event.target.closest('[data-watch-providers]');if(providers){setTimeout(()=>showProviders(Number(providers.dataset.watchProviders)),0);return;}
  const person=event.target.closest('[data-person]');if(person)showPerson(Number(person.dataset.person));
});
