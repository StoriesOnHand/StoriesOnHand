'use strict';
const $ = (selector) => document.querySelector(selector);
const escape = (value) => String(value ?? '').replace(/[&<>"']/g, (character) => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[character]));
const readerSettings = new StoriesReaderSettings({api,escape,toast,current:id=>id===state.renderId,refresh:()=>render()});
const paths = {
  search:'<circle cx="10.5" cy="10.5" r="6.5"/><path d="m16 16 4.5 4.5"/>',
  library:'<path d="M4 3v18M9 3v18M14 3v18M18 4l3 16"/>',
  home:'<path d="m3 10 9-7 9 7v10H3z"/><path d="M9 20v-7h6v7"/>',
  movie:'<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M7 4v16M17 4v16M3 9h4M3 15h4M17 9h4M17 15h4"/>',
  tv:'<rect x="3" y="6" width="18" height="13" rx="2"/><path d="m8 2 4 4 4-4M8 22h8"/>',
  book:'<path d="M3 4c4-1 7 0 9 2 2-2 5-3 9-2v16c-4-1-7 0-9 2-2-2-5-3-9-2zM12 6v16"/>',
  audiobook:'<path d="M4 14v-3a8 8 0 0 1 16 0v3M4 12H3v8h4v-8zM20 12h1v8h-4v-8zM10 10v7l5-3.5z"/>',
  manga:'<rect x="4" y="3" width="16" height="18" rx="2"/><path d="M14 3v18M4 11h10M14 14h6M7 6h4M7 15l4 3M7 18l4-3"/>',
  manhwa:'<rect x="6" y="2" width="12" height="20" rx="2"/><path d="M6 9h12M6 16h12M9 5h6M9 12h3M12 19h3"/>',
  comic:'<path d="M3 4h18v13H10l-5 4v-4H3zM7 8h4M7 12h7M17 7v4M17 13v1"/>',
  webtoon:'<path d="M5 2h14v17H9l-4 3zM5 8h14M5 14h14M9 5h6M9 11h6M10 17h5"/>',
  requests:'<rect x="5" y="4" width="14" height="17" rx="2"/><path d="M9 4V2h6v2M9 10h6M9 14h6M9 18h3"/>',
  calendar:'<rect x="3" y="5" width="18" height="16" rx="2"/><path d="M3 10h18M8 3v4M16 3v4"/>',
  wanted:'<circle cx="12" cy="12" r="8"/><circle cx="12" cy="12" r="3"/><path d="M12 2v3M12 19v3M2 12h3M19 12h3"/>',
  list:'<path d="M8 6h13M8 12h13M8 18h13"/><circle cx="4" cy="6" r="1"/><circle cx="4" cy="12" r="1"/><circle cx="4" cy="18" r="1"/>',
  backups:'<path d="M4 7c0-2 4-3 8-3s8 1 8 3-4 3-8 3-8-1-8-3z"/><path d="M4 7v10c0 2 4 3 8 3s8-1 8-3V7M4 12c0 2 4 3 8 3s8-1 8-3"/>',
  settings:'<path d="M12 3v3M12 18v3M3 12h3M18 12h3M5.6 5.6l2.2 2.2M16.2 16.2l2.2 2.2M5.6 18.4l2.2-2.2M16.2 7.8l2.2-2.2"/><circle cx="12" cy="12" r="5"/>',
  close:'<path d="m6 6 12 12M18 6 6 18"/>',
  shield:'<path d="M12 3 3 7v5c0 5 9 10 9 10s9-5 9-10V7z"/><path d="m8 12 3 3 5-6"/>',
  spark:'<path d="m12 3 2.5 6.5L21 12l-6.5 2.5L12 21l-2.5-6.5L3 12l6.5-2.5z"/>',
  more:'<circle cx="6" cy="12" r="1.6"/><circle cx="12" cy="12" r="1.6"/><circle cx="18" cy="12" r="1.6"/>',
  cloud:'<path d="M6 18a5 5 0 1 1 0-10 7 7 0 0 1 13 2 4 4 0 0 1-1 8z"/>',
  help:'<circle cx="12" cy="12" r="9"/><path d="M9.5 9a2.5 2.5 0 1 1 3.5 2.3c-.8.4-1 .9-1 1.7V14"/><path d="M12 17h.01"/>',
};
const icon = (name) => `<svg class="icon" viewBox="0 0 24 24" aria-hidden="true">${paths[name] || paths.book}</svg>`;
const labels = {all:'Everything',movie:'Movies',tv:'TV Shows',anime:'Anime',book:'Books',audiobook:'Audiobooks',manga:'Manga',manhwa:'Manhwa',comic:'Comics',webtoon:'Webtoons'};
const singular = {movie:'Movie',tv:'TV',anime:'Anime',book:'Book',audiobook:'Audio',manga:'Manga',manhwa:'Manhwa',comic:'Comic',webtoon:'Webtoon'};
const state = {authEpoch:0,sharedLibrary:false,contentPolicy:null,visibleMediaKinds:null,csrf:null,user:null,providers:[],authMethods:{},loginProvider:'local',view:'home',kind:'all',query:'',cards:new Map(),renderId:0,guides:null,profileData:null,guideFilter:'all',downloadsEnabled:false,requestTimer:null,releaseRequest:null,releaseJob:null,libraryViewMode:'table',libraryFilter:null,librarySelection:new Set()};

const availableKinds=()=>(state.contentPolicy?.visibleKinds??state.contentPolicy?.allowedKinds??Object.keys(labels).filter(kind=>kind!=='all')).filter(kind=>!state.visibleMediaKinds||state.visibleMediaKinds.includes(kind));
const hasReading=()=>availableKinds().some(kind=>['book','manga','manhwa','comic','webtoon'].includes(kind));
const freeLabel=()=>availableKinds().includes('book')?(availableKinds().includes('movie')?'Free books & films':'Free books'):'Free films';
const hasFree=()=>availableKinds().some(kind=>['book','movie'].includes(kind));
let searchTimer, searchController;
const searchFlow=crypto.randomUUID?.()||Array.from(crypto.getRandomValues(new Uint8Array(16)),value=>value.toString(16).padStart(2,'0')).join('');
let homeObserver;
let dialogVersion=0,dialogStack=[],lastTitle=null;
function beginDialog({push=false,reset=false,title=false}={}) {
  const dialog=$('#detail-dialog');
  if(reset || !dialog.open)dialogStack=[];
  else if(push&&dialog.open)dialogStack.push({html:$('#detail-content').innerHTML,classes:dialog.className,scroll:dialog.scrollTop,description:$('.detail-description')?.scrollTop||0});
  dialog.classList.toggle('title-view',title);$('#dialog-back').hidden=dialogStack.length===0;
  if(!dialog.open)dialog.showModal();
  dialog.scrollTop=0;
  return ++dialogVersion;
}
function backInDialog(){
  const previous=dialogStack.pop();++dialogVersion;
  if(!previous){$('#detail-dialog').close();return;}
  $('#detail-content').innerHTML=previous.html;$('#detail-dialog').className=previous.classes;$('#detail-dialog').scrollTop=previous.scroll;
  if($('.detail-description'))$('.detail-description').scrollTop=previous.description;
  const shelf=$('#detail-content [data-shelf-select]');
  if(shelf)readingShelves(Number(shelf.dataset.shelfTitle)||null,Number(shelf.dataset.shelfCurrent)||0);
  $('#dialog-back').hidden=dialogStack.length===0;if(!$('#dialog-back').hidden)$('#dialog-back').focus({preventScroll:true});
}
function updateCarousel(row){
  const wrapper=row.closest('.carousel');if(!wrapper)return;
  const overflow=row.scrollWidth>row.clientWidth+2;
  wrapper.querySelector('[data-carousel-direction="-1"]').disabled=!overflow||row.scrollLeft<2;
  wrapper.querySelector('[data-carousel-direction="1"]').disabled=!overflow||row.scrollLeft+row.clientWidth>=row.scrollWidth-2;
  wrapper.classList.toggle('has-overflow',overflow);
}
function cancelSearch() {
  clearTimeout(searchTimer);
  searchController?.abort();
  searchController=null;
  $('#search-form')?.removeAttribute('aria-busy');
}

async function api(path, options = {}) {
  const epoch=state.authEpoch, userId=state.user?.id??null;
  const headers = {'Accept':'application/json',...options.headers};
  if (options.body !== undefined) {
    headers['Content-Type'] = 'application/json';
    headers['X-CSRF-Token'] = state.csrf;
    options.body = JSON.stringify(options.body);
  }
  const response = await fetch(path,{...options,headers,credentials:'same-origin'});
  const data = await response.json();
  if(epoch!==state.authEpoch || userId!==(state.user?.id??null))throw new DOMException('The signed-in account changed.','AbortError');
  if (!response.ok) {
    if (response.status === 401 && path !== '/api/login') showLogin();
    const reference=/^SOH-[0-9a-f]{16}$/.test(data.reference||'')?data.reference:null;
    throw Object.assign(new Error((data.message || 'Please try again in a moment.')+(reference?' Reference: '+reference:'')),{reference,status:response.status,needsConfirmation:!!data.needsConfirmation});
  }
  return data;
}

let toastTimer;
let updateTimer,updateRequest=0;
function toast(message) {
  clearTimeout(toastTimer);
  $('#toast').textContent = message;
  $('#toast').hidden = false;
  toastTimer = setTimeout(() => { $('#toast').hidden = true; },6000);
}

function showLogin() {
  $('#local-invitation-form').hidden=true;
  $('#local-invitation-form').reset();
  $('#login-form').hidden=false;
  clearTimeout(updateTimer);updateRequest++;
  $('#application').hidden = true;
  cancelSearch();clearTimeout(state.requestTimer);++dialogVersion;dialogStack=[];lastTitle=null;
  const keep={csrf:state.csrf,providers:state.providers,loginProvider:state.loginProvider,demo:state.demo,authMethods:state.authMethods,authEpoch:state.authEpoch+1,renderId:state.renderId+1};
  for(const key of Object.keys(state)){const value=state[key];if(value instanceof Map||value instanceof Set)value.clear();delete state[key];}
  Object.assign(state,{sharedLibrary:false,contentPolicy:null,visibleMediaKinds:null,user:null,view:'home',kind:'all',query:'',cards:new Map(),guides:null,profileData:null,guideFilter:'all',downloadsEnabled:false,requestTimer:null,releaseRequest:null,releaseJob:null},keep);
  window.dispatchEvent(new CustomEvent('storiesonhand:account-changed'));
  $('#detail-dialog').close();$('#detail-content').replaceChildren();$('#main').replaceChildren();
  $('#sidebar').replaceChildren();$('#mobile-nav').replaceChildren();$('#account-menu').replaceChildren();
  $('#toast').hidden=true;
  $('#login').hidden = false;
  const name=state.loginProvider==='emby'?'Emby':state.loginProvider==='jellyfin'?'Jellyfin':'Stories on Hand';
  const external=state.loginProvider==='emby'||state.loginProvider==='jellyfin';
  $('#login-method-label').textContent='Sign in with your '+name+' account';
  $('#username-label').textContent=external?name+' username':'Username';
  $('#password-label').textContent=external?name+' password':'Password';
  $('#login-submit').textContent=external?'Sign in with '+name:'Sign in';
  $('#oidc-login').hidden=!state.authMethods?.singleSignOn;
  $('#login-provider-note').hidden=!external;
  $('#login-provider-note').textContent=external?'Use your existing '+name+' server account. No separate Stories on Hand account needed.':'';
  $('#username').autocomplete='section-'+state.loginProvider+' username';
  $('#password').autocomplete='section-'+state.loginProvider+' current-password';
  $('#password').maxLength=external?1024:256;
  const buttons=$('#media-login-buttons');
  $('#media-login-options').hidden=!state.providers.length;
  buttons.innerHTML=state.providers.map(provider=>`<button type="button" class="media-login ${provider}" data-media-login="${provider}" aria-label="Continue with ${provider==='plex'?'Plex':provider==='emby'?'Emby':'Jellyfin'}" title="Continue with ${provider==='plex'?'Plex':provider==='emby'?'Emby':'Jellyfin'}" ${state.loginProvider===provider?'aria-pressed="true"':'aria-pressed="false"'}><img src="/assets/providers/${provider}.svg" alt="" width="68" height="22"></button>`).join('')+
    (state.loginProvider!=='local'?'<button type="button" class="text-button" data-media-login="local">Use Stories on Hand account</button>':'');
  $('#username').focus();
}

function appVersionText() {
  const version=state.release?.version;
  return version && version!=='development' ? 'Beta · '+version : 'Beta · Development';
}
function paintAppVersion() {
  document.querySelectorAll('[data-app-version]').forEach(node=>{node.textContent=appVersionText();node.title='Stories on Hand '+appVersionText();});
}
async function loadAppVersion() {
  try { state.release=await api('/api/version');paintAppVersion();paintUpdateStatus();if(state.view==='updates')paintUpdatesPanel(); } catch { /* Account changes and temporary network failures keep the beta label usable. */ }
}

function updateLabel(info=state.updateInfo) {
  if(info?.status==='update')return info.severity==='security'?'Security update available':info.severity==='important'?'Important update available':'Update available';
  return info?.status==='current'?'Up to date':info?.status==='ahead'?'Newer than latest release':info?.checking?'Checking for updates…':info?.checkFailed?'Couldn’t check for updates':info?.status==='unknown'&&!info?.checkedAt?'Update checks not configured':'Update status unavailable';
}
function paintUpdateStatus() {
  const button=$('#app-release'),info=state.updateInfo;
  if(!button)return; /* the version chip lives in the account menu and Settings now */
  button.dataset.updateStatus=info?.status||'unknown';button.dataset.updateSeverity=info?.severity||'';
  button.title=appVersionText()+' · '+updateLabel(info);button.setAttribute('aria-label',button.title+'. Open version and updates');
}
async function checkUpdates(refresh=false,poll=0) {
  clearTimeout(updateTimer);const generation=++updateRequest;
  try {
    const data=await api('/api/updates'+(refresh?'?refresh=1':''));
    if(generation!==updateRequest||!state.user)return;
    state.updateInfo=data;paintUpdateStatus();
    if(state.view==='updates')paintUpdatesPanel();
    if(data.checking&&poll<20)updateTimer=setTimeout(()=>checkUpdates(false,poll+1),1500);
    else if(!data.checking)updateTimer=setTimeout(()=>checkUpdates(),6*60*60*1000);
  } catch(error) {
    if(generation!==updateRequest||error.name==='AbortError')return;
    const previous=state.updateInfo||{};
    state.updateInfo={...previous,status:previous.status==='update'?'update':'unknown',checking:false,checkFailed:true};paintUpdateStatus();
    if(state.view==='updates')paintUpdatesPanel();
    updateTimer=setTimeout(()=>checkUpdates(),60000);
  }
}
function paintUpdatesPanel() {
  const panel=$('#updates-panel');if(!panel)return;
  const info=state.updateInfo||{},changes=info.changes||[],history=info.history||[],caps=info.capabilities||{},admin=!!state.user?.admin;
  const notes=rows=>rows.map(row=>`<article class="release-note"><h3>${escape(row.version)} <small>${escape(row.date)}</small></h3>${row.severity!=='normal'?`<span class="release-importance">${row.severity==='security'?'Security fixes':'Important fixes'}</span>`:''}<ul>${row.changes.map(change=>`<li>${escape(change)}</li>`).join('')}</ul></article>`).join('');
  const canInstall=admin&&info.status==='update'&&caps.installSupported&&!info.checking;
  const canRestart=admin&&caps.restartSupported;
  const installed=info.installComplete;
  const actions=`<div class="update-actions">${canInstall?`<button id="install-update" type="button" class="secondary">Install ${escape(info.latest)}</button>`:''}${canRestart?`<button id="restart-app" type="button" class="secondary">Restart app</button>`:''}<button id="check-updates" type="button" class="secondary" ${info.checking?'disabled':''}>${info.checking?'Checking…':'Check now'}</button></div>`;
  const guide=admin
    ? (installed?`Update ${escape(installed.installed)} was installed. Restart Stories on Hand to finish switching to it.`
      :caps.installSupported?'In-app installation uses the update helper configured by this deployment. You will be asked to confirm before anything is installed or restarted.'
      :caps.container?'This container cannot modify its own files. Pull the latest image and recreate this stack in your container manager, or configure an approved update helper.'
      :'In-app installation is not configured. Pull the latest image or configure an approved update helper, then restart with your service manager.')
    :'Your administrator installs application updates.';
  panel.innerHTML=`<section class="setup-panel"><div class="panel-body update-summary" data-update-status="${escape(info.status||'unknown')}" data-update-severity="${escape(info.severity||'')}"><div><span class="update-status-label"><span class="update-dot" aria-hidden="true"></span>${escape(updateLabel(info))}</span><p>Installed <strong>${escape(appVersionText())}</strong>${info.latest?` · Latest <strong>${escape(info.latest)}</strong>`:''}</p><small class="subtle">${info.checkedAt?'Last checked '+escape(new Date(info.checkedAt).toLocaleString()):'Release checks run quietly in the background.'}${info.checkFailed?' The last check failed; any known update is kept visible.':''}</small></div>${actions}</div></section>${changes.length?`<section class="updates-notes"><h2>Changes since your version</h2>${notes(changes)}</section>`:''}${history.length?`<section class="updates-notes"><h2>What’s new in this version</h2>${notes(history.slice(0,1))}${history.length>1?`<details class="release-history"><summary>Earlier releases</summary>${notes(history.slice(1))}</details>`:''}</section>`:''}<p class="subtle update-instructions">${guide} <a href="/help#version-and-updates" target="_blank" rel="noopener">Update guide ↗</a></p>`;
  $('#check-updates').addEventListener('click',()=>checkUpdates(true));
  $('#install-update')?.addEventListener('click',installUpdate);
  $('#restart-app')?.addEventListener('click',restartApp);
}
async function installUpdate() {
  const info=state.updateInfo||{};
  if(!window.confirm(`Install Stories on Hand ${info.latest||'update'}? Existing data and settings are kept.`))return;
  const button=$('#install-update');if(button)button.disabled=true;
  try {
    const result=await api('/api/admin/updates/install',{method:'POST',body:{confirm:true,version:info.latest}});
    toast(result.message);state.updateInfo={...info,installComplete:result};paintUpdatesPanel();
  } catch(error) { toast(error.message); paintUpdatesPanel(); }
}
async function restartApp() {
  if(!window.confirm('Restart Stories on Hand now? Downloads and background jobs resume after it starts.'))return;
  const button=$('#restart-app');if(button)button.disabled=true;
  try { const result=await api('/api/admin/updates/restart',{method:'POST',body:{confirm:true}}); toast(result.message); }
  catch(error) { toast(error.message); if(button)button.disabled=false; }
}
function updatesPage(main) {
  main.innerHTML=settingsPage('Version & updates','Release status and changes for Stories on Hand.','<div id="updates-panel" aria-live="polite"></div>');
  paintUpdatesPanel();checkUpdates();
}

function showApp() {
  state.authEpoch++;
  setTimeout(notificationBadge,0);
  document.body.classList.toggle('is-demo',!!state.demo);
  if(state.demo&&!$('#demo-banner')){
    const banner=document.createElement('div');banner.id='demo-banner';banner.className='demo-banner';
    banner.innerHTML='<strong>Read-only demo</strong><span>Sample library · No downloads or connected accounts</span><a href="https://storiesonhand.com">About the project</a>';document.body.append(banner);
  }
  $('#login').hidden = true;
  $('#application').hidden = false;
  window.dispatchEvent(new CustomEvent('storiesonhand:account-changed'));
  loadAppVersion();
  checkUpdates();
  const accountButton=$('#account-button');
  if(accountButton){
    const initial=state.user.name.slice(0,1).toUpperCase();
    const avatar=accountButton.querySelector('.account-avatar'),nameField=accountButton.querySelector('[data-account-name]');
    if(avatar)avatar.textContent=initial;else accountButton.textContent=initial;
    if(nameField){nameField.textContent=state.user.name;nameField.hidden=false;}
    accountButton.setAttribute('aria-label','Account menu for '+state.user.name);
    accountButton.title=state.user.name;
  }
  $('#account-menu').innerHTML=`<div class="account-menu-identity" role="presentation"><strong>${escape(state.user.name)}</strong><small>${state.user.admin?'Administrator':'Member'}</small></div>${state.user.admin?`<button type="button" role="menuitem" data-account-action="admin">${icon('shield')}Admin settings</button>`:''}<button type="button" role="menuitem" data-account-action="notifications">${icon('requests')}Notifications <span id="notification-count" class="notification-count" hidden></span></button><div class="account-menu-divider" role="separator"></div><button type="button" role="menuitem" data-account-action="logout" class="account-signout">Sign out</button>`;
  $('#account-menu').insertAdjacentHTML('beforeend',`<button type="button" class="account-menu-release" data-account-action="updates" data-app-version>${escape(appVersionText())}</button>`);
  if(typeof OfflineAudioUI!=='undefined')OfflineAudioUI.menu();
  paintAppVersion();
  closeAccountMenu();
  document.querySelectorAll('[data-icon]').forEach(node => { node.innerHTML = icon(node.dataset.icon); });
  if(state.setupRequired&&state.user.admin)navigate('setup',{replace:true});else readLocation();
}

/* ---------------- One navigation model: sidebar, mobile bar, breadcrumb, top bar ---------------- */
const SETTINGS_VIEWS=['account','server','downloads','profiles','libraries','recycle-bin','subtitles','subtitle-tools','audiobooks','users','migration','arr-migration','activity','blocklist','policies','tags','api-keys','notifications-admin','notification-settings','instance','updates','setup','lists','backups','metadata-profiles','metadata-tools','webhooks','indexers','library-maintenance','automation'];
const NAV_MODEL={
  primary:[
    {view:'home',label:'Discover',glyph:'spark'},
    {view:'library',label:'Library',glyph:'library'},
    {view:'requests',label:'Requests',glyph:'requests'},
    {view:'calendar',label:'Calendar',glyph:'calendar'},
    {view:'wanted',label:'Wanted',glyph:'wanted'},
    {view:'watchlist',label:'Watchlist',glyph:'book'},
  ],
  more:[
    {view:'free',label:()=>freeLabel(),glyph:()=>availableKinds().includes('book')?'book':'movie',when:hasFree},
    {view:'issues',label:'Issues',glyph:'shield'},
  ],
  admin:[
    {view:'activity',label:'Activity',glyph:'cloud'},
    {view:'library-tools',label:'Bulk library',glyph:'library'},
    {view:'lists',label:'Import lists',glyph:'list'},
    {view:'backups',label:'Backups',glyph:'backups'},
    {view:'settings',label:'Settings',glyph:'settings'},
  ],
  kinds:['movie','tv','anime','book','audiobook','manga','manhwa','comic','webtoon'],
  mobile:['home','library','requests','calendar'],
};
const navCanViewRequests=()=>typeof canManage==='function'?canManage('requests.view'):!!state.user?.admin;
const navEntries=group=>{
  if(group==='admin'&&!state.user?.admin)return [];
  return (NAV_MODEL[group]||[]).filter(item=>(!item.when||item.when())&&(item.view!=='wanted'||navCanViewRequests()));
};
const navItem=view=>['primary','more','admin'].map(group=>NAV_MODEL[group].find(item=>item.view===view)).find(Boolean)||null;
const navLabel=item=>typeof item.label==='function'?item.label():item.label;
const navGlyph=item=>typeof item.glyph==='function'?item.glyph():item.glyph;
const navKinds=()=>NAV_MODEL.kinds.filter(kind=>availableKinds().includes(kind));
/* Search overlay shortcuts come from the same model, so labels never drift. */
function navPaletteEntries(){
  return ['primary','more','admin'].flatMap(group=>navEntries(group).map(item=>[item.view,navLabel(item)]));
}
function rememberLibraryKind(kind){
  try{
    if(kind&&kind!=='all')localStorage.setItem('soh-library-kind',kind);
    else localStorage.removeItem('soh-library-kind');
  }catch{/* storage may be unavailable */}
}
/* Keep the selected tab visible in the horizontally scrolling tab strip. */
function revealActiveLibraryTab(){
  const strip=document.querySelector('.library-tabs');if(!strip)return;
  const active=strip.querySelector('.library-tab.active');if(!active)return;
  const stripRect=strip.getBoundingClientRect(),activeRect=active.getBoundingClientRect();
  strip.scrollLeft+=activeRect.left-stripRect.left-(strip.clientWidth-activeRect.width)/2;
}
/* One canonical URL per destination. */
function navHref(view, kind){
  if(view==='home')return '/';
  if(view==='library')return kind&&kind!=='all'?'/library/'+kind:'/library';
  if(view==='browse')return '/browse/'+(kind&&kind!=='all'?kind:'movie');
  if(view==='search')return '/search';
  if(view==='settings')return '/settings';
  if(SETTINGS_VIEWS.includes(view))return '/settings/'+view;
  return '/'+view;
}
function navActive(view){
  if(view==='home')return ['home','browse','charts','explore'].includes(state.view);
  if(view==='requests')return state.view==='requests';
  if(view==='settings')return state.view==='settings'||(SETTINGS_VIEWS.includes(state.view)&&!['activity','lists','backups'].includes(state.view));
  return state.view===view;
}
function navLink(item, href){
  const view=item.view, active=navActive(view), url=href||navHref(view);
  const count=view==='requests'?'<span class="nav-count" data-request-count hidden></span>':'';
  return `<a class="nav-link${active?' active':''}" href="${url}" data-nav="${view}" ${active?'aria-current="page"':''}>${icon(navGlyph(item))}<span>${escape(navLabel(item))}</span>${count}</a>`;
}
/* Media kinds are tabs inside Library, never separate navigation items. */
function libraryKindTabs(){
  const kinds=navKinds()||[];
  const tab=(kind,label)=>{const active=state.kind===kind;return `<a class="library-tab${active?' active':''}" href="${navHref('library',kind)}" data-library-kind="${kind}" ${active?'aria-current="page"':''}>${escape(label)}</a>`;};
  return `<nav class="library-tabs" aria-label="Library by media type">${tab('all','All')}${kinds.map(kind=>tab(kind,labels[kind])).join('')}</nav>`;
}
function navSettingsTitle(view){
  for(const [,sections] of settingsSections()){const found=sections.find(([id])=>id===view);if(found)return found[1];}
  return null;
}
function navBreadcrumb(){
  const link=(label,href)=>`<a href="${href}" data-nav="${href.replace(/^\//,'').split('/')[0]||'home'}">${escape(label)}</a>`;
  const parts=[];
  if(state.view==='library')parts.push(link('Library','/library'),labels[state.kind]&&state.kind!=='all'?`<span>${escape(labels[state.kind])}</span>`:'');
  else if(state.view==='browse'||state.view==='charts')parts.push(link('Discover','/'),labels[state.kind]?`<span>${escape(labels[state.kind])}</span>`:'');
  else if(state.view==='settings')parts.push('<span>Settings</span>');
  else if(SETTINGS_VIEWS.includes(state.view))parts.push(link('Settings','/settings'),`<span>${escape(navSettingsTitle(state.view)||state.view)}</span>`);
  else if(state.view==='search')parts.push('<span>Search</span>');
  else if(state.view==='notifications')parts.push('<span>Notifications</span>');
  else if(state.view==='home')return '';
  else{const item=navItem(state.view);parts.push(`<span>${escape(item?navLabel(item):state.view)}</span>`);}
  return parts.filter(Boolean).join('<i aria-hidden="true">/</i>');
}
function renderNavigation(){
  const primary=navEntries('primary'), more=navEntries('more'), admin=navEntries('admin');
  $('#sidebar').innerHTML=
    primary.map(item=>navLink(item)).join('')+
    (more.length?`<div class="nav-divider"></div><p class="nav-section">More</p>`+more.map(item=>navLink(item)).join(''):'')+
    (admin.length?`<div class="nav-divider"></div><p class="nav-section">Admin</p>`+admin.map(item=>navLink(item)).join(''):'')+
    `<div class="sidebar-footer">`+
      (state.user?.admin?'':`<a class="nav-link${navActive('settings')?' active':''}" href="/settings" data-nav="settings">${icon('settings')}<span>Settings</span></a>`)+
      `<button type="button" class="nav-link sidebar-help" id="sidebar-help">${icon('help')}<span>Help</span></button>`+
      `<p class="sidebar-note">${state.downloadsEnabled?'Requests enabled':'New downloads paused'}</p></div>`;
  const crumb=$('#nav-breadcrumb');if(crumb){const html=navBreadcrumb();crumb.innerHTML=html;crumb.hidden=!html;}
  const dock=NAV_MODEL.mobile.map(view=>primary.find(item=>item.view===view)).filter(Boolean);
  const moreActive=more.concat(admin).some(item=>navActive(item.view))||(!state.user?.admin&&navActive('settings'));
  $('#mobile-nav').innerHTML=dock.map(item=>{const active=navActive(item.view);return `<a href="${navHref(item.view)}" class="nav-link${active?' active':''}" data-nav="${item.view}" ${active?'aria-current="page"':''}>${icon(navGlyph(item))}<span>${escape(navLabel(item))}</span></a>`;}).join('')+
    `<button type="button" id="mobile-more" class="mobile-more-button${moreActive?' active':''}" aria-haspopup="dialog" aria-controls="mobile-more-sheet" aria-pressed="${moreActive?'true':'false'}">${icon('more')}<span>More</span></button>`;
  const sheet=$('#mobile-more-links');
  if(sheet){
    const rest=primary.filter(item=>!NAV_MODEL.mobile.includes(item.view));
    sheet.innerHTML=`<nav aria-label="More places">`+
      rest.map(item=>navLink(item)).join('')+
      (more.length?`<p class="mobile-more-label">More</p>`+more.map(item=>navLink(item)).join(''):'')+
      (admin.length?`<p class="mobile-more-label">Admin</p>`+admin.map(item=>navLink(item)).join(''):'')+
      (state.user?.admin?'':`<p class="mobile-more-label">Account</p><a class="nav-link" href="/settings" data-nav="settings">${icon('settings')}<span>Settings</span></a>`)+
      `<p class="mobile-more-label">Help</p><button type="button" class="nav-link" id="mobile-sheet-help">${icon('help')}<span>Help</span></button></nav>`;
  }
}

function navigate(view, options = {}) {
  window.SOHSearchOverlay?.close();
  window.SohSearchPage?.unmount();
  cancelSearch();
  state.requestPage=Math.max(1,Number(options.page)||1);
  let target=view, kind=options.kind;
  if(labels[target]&&target!=='all'&&!['library','browse','search'].includes(target)){kind=target;target='browse';}
  if(target==='library'){kind=(labels[kind]&&kind!=='all')?kind:'all';rememberLibraryKind(kind);}
  if(target==='browse')kind=(labels[kind]&&kind!=='all')?kind:'movie';
  state.kind = kind || (labels[view] && view !== 'all' ? view : 'all');
  state.query = options.query ?? state.query;
  state.view = target;
  if(state.view==='charts'&&state.kind==='all')state.kind='movie';
  state.region=options.region??state.region??'world';
  const url=locationUrl(options.searchFilters);
  if(options.replace) history.replaceState(null,'',url);
  else if(options.push !== false) history.pushState(null,'',url);
  else if(url!==location.pathname+location.search && !(state.view==='search'&&location.pathname==='/search')) history.replaceState(null,'',url);
  const inlineSearchField=$('#search-input'),inlineSearchClear=$('#search-clear');
  if (inlineSearchField && !options.keepSearchInput) inlineSearchField.value = state.query;
  if (inlineSearchClear) inlineSearchClear.hidden = !(inlineSearchField ? inlineSearchField.value : state.query);
  renderNavigation();
  render();
  window.scrollTo({top:0,behavior:'instant'});
}

/* One canonical URL for every destination and browser history entry. */
function locationUrl(searchFilters){
  const {view,kind,query,region}=state;
  if(view==='home')return '/';
  if(view==='library')return navHref('library',kind);
  if(view==='browse')return navHref('browse',kind);
  if(view==='charts')return '/charts?kind='+(kind&&kind!=='all'?kind:'movie')+'&region='+encodeURIComponent(region||'world');
  if(view==='search'){
    if(window.SOHSearch)return SOHSearch.writeQuery({query,filters:searchFilters||(kind==='all'?{}:{kind})});
    return '/search?q='+encodeURIComponent(query||'')+'&kind='+(kind||'all');
  }
  if(view==='settings'||SETTINGS_VIEWS.includes(view))return navHref(view);
  if(['requests','watchlist','issues','notifications'].includes(view)){
    const params=new URLSearchParams();
    if(kind&&kind!=='all')params.set('kind',kind);
    if(state.requestPage>1)params.set('page',String(state.requestPage));
    const search=params.toString();return search?'/'+view+'?'+search:'/'+view;
  }
  return navHref(view);
}

function readLocation() {
  const url = new URL(location.href);
  const path=url.pathname.replace(/\/+$/,'')||'/';
  const segments=path.split('/').filter(Boolean);
  const kindParam=url.searchParams.get('kind');
  const kindOf=value=>value&&value!=='all'&&labels[value]?value:null;
  let view='home', kind='all';
  if(/^\/(?:login|discover)(?:\/|$)/.test(url.pathname))view='home';
  else if(segments[0]==='settings')view=segments[1]||'settings';
  else if(segments[0]==='library'){view='library';kind=kindOf(segments[1])||'all';}
  else if(segments[0]==='browse'){view='browse';kind=kindOf(segments[1])||kindOf(kindParam)||'movie';}
  else if(!segments.length){view=kindOf(kindParam)?'browse':'home';if(view==='browse')kind=kindOf(kindParam);}
  else if(segments.length===1&&kindOf(segments[0])){view='browse';kind=segments[0];}
  else{view=segments[0];kind=kindOf(kindParam)||'all';}
  navigate(view,{kind,query:url.searchParams.get('q')||'',region:url.searchParams.get('region')||'world',page:url.searchParams.get('page'),push:false});
}

function posterOwnership(item) {
  if (!item.inLibrary) return '';
  const partial = item.availability === 'partial';
  return `<span class="poster-ownership${partial ? ' partial' : ''}" aria-hidden="true">${partial ? 'Partly in library' : 'In library'}</span>`;
}

function card(item) {
  state.cards.set(item.catalogId,item);
  const recovery=['book','audiobook'].includes(item.kind)&&Number.isSafeInteger(Number(item.catalogId))?'/api/catalog/'+Number(item.catalogId)+'/cover':null;
  const cover=item.cover || recovery;
  const fallback=`<div class="poster-fallback" aria-hidden="true">${icon(item.kind==='anime'?'spark':item.kind)}<strong>${escape(item.title)}</strong>${item.authors?.length?`<small>${escape(item.authors[0])}</small>`:''}</div>`;
  const image = fallback+(cover && (/^https:\/\//.test(cover)||/^\/api\/catalog\/\d+\/cover$/.test(cover)) ? `<img src="${escape(cover)}" ${recovery?`data-cover-recovery="${escape(recovery)}"`:''} alt="" loading="lazy" referrerpolicy="no-referrer">` : '');
  return `<button class="media-card" data-title="${item.catalogId}" aria-label="View ${escape(item.title)}${item.inLibrary?item.availability==='partial'?' · Partly in library':' · In library':item.requestedGlobally?' · Requested':''}">
    <div class="poster">${image}<span class="media-kind">${escape((item.categories?.length?item.categories.map(kind=>singular[kind]||kind).join(' · '):singular[item.kind]||item.kind).toUpperCase())}</span>${posterOwnership(item)}${state.view==='charts'&&item.chartRank?`<span class="chart-rank">#${Number(item.chartRank)}</span>`:''}</div>
    <div class="card-title">${escape(item.title)}</div><div class="card-meta">${escape(item.year || (item.authors || []).slice(0,1).join(''))}${item.rating ? ' · '+Number(item.rating).toFixed(1) : ''}${state.view==='library'&&labels[item.kind]?' · '+escape(labels[item.kind]):''}${item.requestedGlobally?'<span class="requested-badge">Requested</span>':''}</div></button>`;
}

// Failed artwork leaves the title/author fallback visible, never a broken-image icon.
document.addEventListener('load',event=>{if(event.target instanceof HTMLImageElement&&event.target.parentElement?.classList.contains('poster'))event.target.hidden=false;},true);
document.addEventListener('error',event=>{
  const image=event.target;if(!(image instanceof HTMLImageElement)||!image.parentElement?.classList.contains('poster'))return;
  image.hidden=true;image.loading='eager';const recovery=image.dataset.coverRecovery;
  if(!recovery){image.remove();return;}
  if(image.getAttribute('src')!==recovery){image.src=recovery;return;}
  const retries=Number(image.dataset.coverRetries||0);
  if(retries>=2){image.remove();return;}
  image.dataset.coverRetries=String(retries+1);const epoch=state.authEpoch;
  const retry=()=>{if(!image.isConnected||state.authEpoch!==epoch)return;if(document.hidden){const resume=()=>{if(!document.hidden){document.removeEventListener('visibilitychange',resume);retry();}};document.addEventListener('visibilitychange',resume);return;}image.src=recovery;};
  setTimeout(retry,65000*(retries+1));
},true);


function libraryFilterQuery(){
  const params=new URLSearchParams({page:String(state.requestPage||1)});
  if(state.kind!=='all')params.set('kind',state.kind);
  const f=state.libraryFilter;
  if(f?.type==='saved')params.set('filterId',String(f.value));
  else if(f?.type==='preset')params.set('preset',String(f.value));
  else {
    const facets=state.libraryFacets||{};
    const filter={};
    if(facets.kind)filter.kind=facets.kind;
    if(facets.availability==='available')filter.state='available';
    else if(facets.availability==='unreleased')filter.state='unreleased';
    else if(facets.availability==='searching')filter.state=['searching','queued','downloading','importing','waiting'];
    else if(facets.availability==='missing')filter.availability='missing';
    if(facets.genre)filter.genre=facets.genre;
    if(facets.decade)filter.decade=facets.decade;
    if(facets.runtime==='under100')filter.runtimeMax=100;
    else if(facets.runtime==='100-140'){filter.runtimeMin=100;filter.runtimeMax=140;}
    else if(facets.runtime==='over140')filter.runtimeMin=140;
    if(facets.quality)filter.profile=Number(facets.quality);
    if(Object.keys(filter).length)params.set('filter',JSON.stringify(filter));
  }
  return params;
}
function updateLibrarySelectionBar(){
  const bar=$('#library-selection-bar');if(!bar)return;
  const count=state.librarySelection?.size||0;
  bar.hidden=!count;
  if(!count)return;
  bar.innerHTML=`<strong>${count} selected</strong><button type="button" class="secondary" data-library-mass-preview>Preview changes</button><button type="button" class="secondary" data-library-rescan-selected>Rescan selected</button><button type="button" class="text-button" data-library-clear-selection>Clear selection</button>`;
}
async function renderLibrary(main,id){
  const facets=state.libraryFacets||(state.libraryFacets={availability:'',kind:'',genre:'',decade:'',runtime:'',quality:''});
  state.libraryViewMode=state.libraryViewMode||'table';
  try{
    const [viewData,filterData,profileData]=await Promise.all([api('/api/library/view'),api('/api/library/filters'),state.user?.admin?api('/api/admin/profiles').catch(()=>({profiles:[]})):Promise.resolve({profiles:[]})]);
    if(id!==state.renderId)return;
    const storedView=String(viewData?.viewMode||'').toLowerCase();
    if(storedView==='poster'||storedView==='banner')state.libraryViewMode='poster';
    else if(storedView==='table')state.libraryViewMode='table';
    state.libraryPresets=filterData.presets||[];state.librarySavedFilters=filterData.filters||[];
    state.qualityProfiles=(profileData.profiles||[]).filter(p=>(p.mediaTypes||[]).some(k=>['movie','tv','anime'].includes(k)));
  }catch(error){if(id===state.renderId)toast(error.message);}
  const availability=[['','All titles'],['available','In library'],['unreleased','Not yet released'],['searching','Searching'],['missing','Missing']];
  const genres=[['','Any genre'],['Drama','Drama'],['Science Fiction','Sci-Fi'],['Comedy','Comedy'],['Animation','Animation'],['Action','Action'],['Crime','Crime']];
  const decades=[['','Any decade'],['2020s','2020s'],['2010s','2010s'],['2000s','2000s'],['1990s','1990s']];
  const runtimes=[['','Any length'],['under100','Under 100m'],['100-140','100–140m'],['over140','Over 140m']];
  const qualities=[['','Any quality'],...(state.qualityProfiles||[]).map(p=>[String(p.id),p.name])];
  const facet=(key,title,options)=>`<fieldset class="hx-facet"><legend>${escape(title)}</legend>
    <select class="compact-facet" data-library-facet="${key}" aria-label="${escape(title)}">${options.map(([value,text])=>`<option value="${escape(value)}"${facets[key]===value?' selected':''}>${escape(text)}</option>`).join('')}</select>
    ${options.map(([value,text])=>`<label class="hx-opt${facets[key]===value?' on':''}"><input type="radio" name="hx-${key}" value="${escape(value)}" data-library-facet="${key}"${facets[key]===value?' checked':''}><span>${escape(text)}</span></label>`).join('')}</fieldset>`;
  const mode=state.libraryViewMode==='poster'?'poster':'table';
  main.innerHTML=`<div class="hx-page-head"><div class="hx-title"><h1>Library</h1><span class="hx-sub" id="library-count"></span></div><div class="hx-head-actions"><div class="hx-view-toggle" role="group" aria-label="Library view"><button type="button" data-library-view="table" aria-pressed="${mode==='table'}"${mode==='table'?' class="on"':''}>Table</button><button type="button" data-library-view="poster" aria-pressed="${mode==='poster'}"${mode==='poster'?' class="on"':''}>Poster</button></div><button class="primary" type="button" data-nav="search">New request</button></div></div>
    ${libraryKindTabs()}
    <div class="hx-library">
      <div class="hx-rail" role="group" aria-label="Filter library">
        ${facet('availability','Availability',availability)}
        ${facet('genre','Genre',genres)}
        ${facet('decade','Decade',decades)}
        ${facet('runtime','Runtime',runtimes)}
        ${state.qualityProfiles?.length?facet('quality','Quality',qualities):''}
      </div>
      <div class="hx-library-main">
        <div id="library-selection-bar" class="library-selection-bar" hidden></div>
        <div id="library-content"><p class="subtle">Loading your library…</p></div>
      </div>
    </div>`;
  revealActiveLibraryTab();
  try{
    const data=await api('/api/library?'+libraryFilterQuery().toString());if(id!==state.renderId)return;
    state.requestCollections=data.collections||[];
    for(const item of data.items)state.cards.set(Number(item.catalogId),item);
    const count=$('#library-count');
    if(count)count.textContent=Number.isInteger(data.total)?`${data.total.toLocaleString()} ${data.total===1?'title':'titles'}`:'';
    $('#library-content').innerHTML=state.libraryViewMode==='poster'?libraryContents(data):libraryTableContents(data);
    if(data.items.length)$('#library-content').insertAdjacentHTML('beforeend',requestPagination(data));
    applyLibrarySort();
    updateLibrarySelectionBar();
  }catch(error){if(id===state.renderId)sectionError($('#library-content'),error);}
}

function applyLibrarySort(){
  const sort=state.librarySort||{key:'',dir:1};
  const body=$('.hx-table tbody');if(!body)return;
  const rows=[...body.querySelectorAll('tr[data-library-row]')];
  if(sort.key){
    const read=(row,key)=>row.dataset['sort'+key.charAt(0).toUpperCase()+key.slice(1)]||'';
    const numeric=['year','runtime','rating'].includes(sort.key);
    rows.sort((a,b)=>{
      const av=read(a,sort.key),bv=read(b,sort.key);
      const cmp=numeric?((parseFloat(av)||0)-(parseFloat(bv)||0)):av.localeCompare(bv,undefined,{numeric:true,sensitivity:'base'});
      return cmp*(sort.dir||1);
    });
    rows.forEach(row=>body.appendChild(row));
  }
  document.querySelectorAll('.hx-table th[data-sort-col]').forEach(th=>{
    const active=th.dataset.sortCol===sort.key;
    th.setAttribute('aria-sort',active?(sort.dir===1?'ascending':'descending'):'none');
    th.querySelector('button')?.classList.toggle('on',active);
  });
}

function libraryStatus(item){
  if(item.inLibrary&&item.availability!=='partial')return ['ok','In library'];
  if(item.availability==='partial')return ['info','Partly ready'];
  // Release state comes from the server (release_dates::detail), same as the
  // queue gate. A requested movie that is not released in-region yet is
  // waiting for release — never "Requested" (t_d89bdc4d).
  const release=item.release?.status;
  if(item.state==='unreleased'||release?.state==='unreleased')return ['warn','Not yet released'];
  const parked=['saved','retrying','waiting','requested'].includes(item.state);
  if(release&&!release.released&&release.state==='unknown'&&(parked||item.requestedGlobally))return ['warn','Waiting for release'];
  if(item.state==='available')return ['ok','In library'];
  if(item.state==='searching')return ['info','Searching'];
  if(item.state==='queued'||item.state==='downloading'||item.state==='importing')return ['info',requestStates[item.state]||'Queued'];
  if(item.state==='waiting')return ['warn','Waiting'];
  if(item.requestedGlobally||item.state==='saved')return ['mute','Requested'];
  return ['mute',requestStates[item.state]||item.state||'Requested'];
}

function libraryTableContents(data){
  if(!data.items.length&&!data.collections?.length)return libraryEmpty();
  const groups=data.collections||[];
  const rows=data.items.map(item=>{
    const [tone,label]=libraryStatus(item);
    const cover=item.cover && (/^https:\/\//.test(item.cover)||/^\/api\/catalog\/\d+\/cover$/.test(item.cover))?`<img src="${escape(item.cover)}" alt="" loading="lazy" referrerpolicy="no-referrer">`:`<span class="hx-thumb-fallback" aria-hidden="true">${icon(item.kind==='anime'?'spark':item.kind)}</span>`;
    return `<tr data-library-row="${Number(item.catalogId)}" data-sort-title="${escape(item.title||'')}" data-sort-year="${escape(String(item.year||''))}" data-sort-runtime="${item.runtime?Number(item.runtime):''}" data-sort-rating="${item.rating?Number(item.rating).toFixed(2):''}" data-sort-status="${escape(label)}">
      <td class="hx-col-title"><div class="hx-cell-title">${state.user?.admin?`<label class="library-select"><input type="checkbox" data-library-select="${Number(item.catalogId)}" ${state.librarySelection?.has(Number(item.catalogId))?'checked':''} aria-label="Select ${escape(item.title)}"></label>`:''}<button type="button" class="hx-thumb" data-title="${Number(item.catalogId)}" aria-label="Open ${escape(item.title)}">${cover}</button><div class="hx-cell-copy"><button type="button" class="hx-row-title" data-title="${Number(item.catalogId)}">${escape(item.title)}</button><span class="hx-row-sub">${escape(labels[item.kind]||item.kind||'')}${item.quality?` · ${escape(item.quality)}`:''}${item.ready&&item.total?` · ${Number(item.ready)}/${Number(item.total)} ready`:''}</span></div></div></td>
      <td class="hx-col-year">${escape(item.year||'—')}</td>
      <td class="hx-col-runtime">${item.runtime?Number(item.runtime)+'m':'—'}</td>
      <td class="hx-col-rating">${item.rating?Number(item.rating).toFixed(1):'—'}</td>
      <td class="hx-col-status"><span class="hx-chip ${tone}">${escape(label)}</span></td>
      <td class="hx-col-actions"><div class="hx-row-actions"><button type="button" class="hx-link" data-title="${Number(item.catalogId)}">Details</button><details class="hx-row-more"><summary aria-label="More actions for ${escape(item.title)}">⋯</summary><div class="hx-row-menu" role="menu"><button type="button" role="menuitem" data-title="${Number(item.catalogId)}">Open details</button><button type="button" role="menuitem" data-watch-title="${Number(item.catalogId)}" data-watch-enabled="true">Save for later</button><button type="button" role="menuitem" data-request-options="${Number(item.catalogId)}">Request options</button>${state.user?.admin&&item.inLibrary?`<button type="button" role="menuitem" class="danger-text" data-remove-library="${Number(item.catalogId)}">Delete from library…</button>`:''}</div></details></div></td>
    </tr>`;
  }).join('');
  const collections=groups.length?`<section class="library-section" aria-label="Collections"><h2>Collections</h2><div class="library-collections">${groups.map(group=>`<button class="library-collection" data-view-collection="${Number(group.id)}"><span class="library-collection-icon">${icon(group.kind==='movie'?'movie':group.kind==='tv'?'tv':'book')}</span><span class="library-collection-copy"><strong>${escape(group.title)}</strong><small>${escape(group.message)}</small></span><span aria-hidden="true">›</span></button>`).join('')}</div></section>`:'';
  if(!data.items.length)return collections;
  const sortHeader=(key,label,cls)=>`<th scope="col" class="${cls}" data-sort-col="${key}" aria-sort="none"><button type="button" class="hx-sort" data-library-sort="${key}">${label}<span class="hx-sort-arrow" aria-hidden="true">↕</span></button></th>`;
  return collections+`<div class="hx-table-wrap"><table class="hx-table"><thead><tr>${sortHeader('title','Title','hx-col-title')}${sortHeader('year','Year','hx-col-year')}${sortHeader('runtime','Runtime','hx-col-runtime')}${sortHeader('rating','Rating','hx-col-rating')}${sortHeader('status','Status','hx-col-status')}<th scope="col" class="hx-col-actions"><span class="sr-only">Actions</span></th></tr></thead><tbody>${rows}</tbody></table></div>`;
}

function massEditDialog(){
  let dialog=$('#library-mass-dialog');
  if(dialog)return dialog;
  dialog=document.createElement('dialog');dialog.id='library-mass-dialog';dialog.className='mass-edit-dialog';
  dialog.innerHTML=`<section class="confirm-dialog"><button class="close-dialog" type="button" data-mass-close aria-label="Close mass editor">${icon('close')}</button><h2>Mass edit library</h2><p class="subtle">Preview changes before applying. Every preview and apply is recorded in the audit journal.</p><form id="library-mass-form">
    <label>Monitor policy<select name="monitorPolicy"><option value="">Keep current</option><option value="all">All</option><option value="future">Future</option><option value="missing">Missing</option><option value="existing">Existing</option><option value="recent">Recent</option><option value="pilot">Pilot</option><option value="first">First</option><option value="last">Last</option><option value="none">None</option></select></label>
    <label>New episodes / seasons<select name="monitorNew"><option value="">Keep current</option><option value="all">All</option><option value="new">New</option><option value="none">None</option></select></label>
    <label>Root folder<select name="rootFolderId"><option value="">Keep current</option></select></label>
    <label>Quality profile<select name="qualityProfileId"><option value="">Keep current</option></select></label>
    <label>Tags (comma separated, use +/- to add/remove)<input name="tags" placeholder="vip, anime" autocomplete="off"></label>
    <label class="inline-check"><input type="checkbox" name="delete"> Remove selected titles from the library</label>
    <div class="dialog-actions"><button type="button" class="secondary" data-mass-close>Cancel</button><button type="button" class="secondary" data-mass-preview>Preview</button><button type="button" class="danger" data-mass-apply>Apply changes</button></div>
    <p class="subtle" role="status" id="mass-edit-status"></p><div id="mass-edit-result"></div></form></section>`;
  document.body.append(dialog);
  dialog.addEventListener('click',event=>{if(event.target.closest('[data-mass-close]'))dialog.close();});
  (async()=>{
    try{
      const data=await api('/api/admin/profiles');
      const folders=data.folders||[],profiles=data.profiles||[];
      dialog.querySelector('[name=rootFolderId]').innerHTML='<option value="">Keep current</option>'+folders.map(f=>`<option value="${Number(f.id)}">${escape(f.name)} · ${escape(labels[f.kind]||f.kind)}</option>`).join('');
      dialog.querySelector('[name=qualityProfileId]').innerHTML='<option value="">Keep current</option>'+profiles.map(p=>`<option value="${Number(p.id)}">${escape(p.name)}${p.mediaTypes?.length?' · '+escape(p.mediaTypes.map(k=>labels[k]||k).join(', ')):''}</option>`).join('');
    }catch(error){const status=dialog.querySelector('#mass-edit-status');if(status)status.textContent=error.message;}
  })();
  return dialog;
}
function massEditChanges(dialog){
  const form=dialog.querySelector('#library-mass-form'),changes={};
  const monitorPolicy=form.elements.monitorPolicy.value;if(monitorPolicy)changes.monitorPolicy=monitorPolicy;
  const monitorNew=form.elements.monitorNew.value;if(monitorNew)changes.monitorNew=monitorNew;
  if(form.elements.rootFolderId?.value)changes.rootFolderId=Number(form.elements.rootFolderId.value);
  if(form.elements.qualityProfileId?.value)changes.qualityProfileId=Number(form.elements.qualityProfileId.value);
  const tags=form.elements.tags.value.split(',').map(v=>v.trim()).filter(Boolean);if(tags.length)changes.tags=tags;
  if(form.elements.delete.checked)changes.delete=true;
  return changes;
}
async function runMassEdit(action){
  const dialog=massEditDialog(),status=dialog.querySelector('#mass-edit-status'),result=dialog.querySelector('#mass-edit-result');
  const ids=[...(state.librarySelection||[])];if(!ids.length){toast('Select at least one library title.');return;}
  const changes=massEditChanges(dialog);if(!Object.keys(changes).length){toast('Choose at least one change.');return;}
  status.textContent=action==='apply'?'Applying changes…':'Previewing changes…';
  try{
    const data=await api('/api/admin/library/mass-edit/'+action,{method:'POST',body:{catalogIds:ids,changes}});
    if(action==='apply'){toast(data.message||`Updated ${data.affected||ids.length} titles.`);dialog.close();state.librarySelection=new Set();render();return;}
    status.textContent=`${Number(data.affected||0)} ${Number(data.affected||0)===1?'title':'titles'} will change.`;
    result.innerHTML=`<pre class="mass-edit-preview">${escape(JSON.stringify(data.items||[],null,2))}</pre>`;
  }catch(error){status.textContent=error.message;}
}
async function rescanLibrary(scope,body){
  try{const data=await api('/api/admin/library/inventory/refresh?scope='+scope,{method:'POST',body:body||{}});toast(data.message||'Rescan complete.');return data;}catch(error){toast(error.message);throw error;}
}
document.addEventListener('change',event=>{
  if(event.target.matches('[data-library-facet]')){
    const key=event.target.dataset.libraryFacet;
    state.libraryFacets=state.libraryFacets||{availability:'',kind:'',genre:'',decade:'',runtime:'',quality:''};
    state.libraryFacets[key]=event.target.value;
    state.libraryFilter=null;state.requestPage=1;render();return;
  }
  if(event.target.matches('[data-library-view-mode]')){
    const mode=event.target.value;state.libraryViewMode=mode;
    document.querySelectorAll('.library-grid').forEach(grid=>{grid.classList.remove('library-view-table','library-view-poster','library-view-banner');grid.classList.add('library-view-'+mode);});
    api('/api/library/view',{method:'POST',body:{viewMode:mode}}).catch(error=>toast(error.message));return;
  }
  if(event.target.matches('[data-library-select]')){
    const id=Number(event.target.dataset.librarySelect);
    if(!state.librarySelection)state.librarySelection=new Set();
    if(event.target.checked)state.librarySelection.add(id);else state.librarySelection.delete(id);
    updateLibrarySelectionBar();return;
  }
  if(event.target.matches('[data-library-preset]')){
    const value=event.target.value;state.libraryFilter=value?{type:'preset',value}:null;
    const saved=document.querySelector('[data-library-filter-saved]');if(saved)saved.value='';
    navigate('library',{kind:state.kind,page:1});return;
  }
  if(event.target.matches('[data-library-filter-saved]')){
    const value=event.target.value;state.libraryFilter=value?{type:'saved',value:Number(value)}:null;
    const preset=document.querySelector('[data-library-preset]');if(preset)preset.value='';
    navigate('library',{kind:state.kind,page:1});return;
  }
});
document.addEventListener('click',async event=>{
  const sortButton=event.target.closest('[data-library-sort]');
  if(sortButton){
    const key=sortButton.dataset.librarySort;
    const current=state.librarySort||{key:'',dir:1};
    state.librarySort=current.key===key?{key,dir:-current.dir}:{key,dir:1};
    applyLibrarySort();return;
  }
  const viewButton=event.target.closest('[data-library-view]');
  if(viewButton){state.libraryViewMode=viewButton.dataset.libraryView;render();api('/api/library/view',{method:'POST',body:{viewMode:state.libraryViewMode}}).catch(()=>{});return;}
  if(event.target.closest('[data-library-mass-preview]')){runMassEdit('preview');return;}
  if(event.target.closest('[data-mass-preview]')){runMassEdit('preview');return;}
  if(event.target.closest('[data-mass-apply]')){if(window.confirm('Apply these mass edit changes to the selected library titles?'))runMassEdit('apply');return;}
  if(event.target.closest('[data-library-clear-selection]')){state.librarySelection=new Set();document.querySelectorAll('[data-library-select]').forEach(input=>{input.checked=false;});updateLibrarySelectionBar();return;}
  if(event.target.closest('[data-library-rescan-selected]')){
    const ids=[...(state.librarySelection||[])];if(!ids.length)return;
    let scanned=0;
    for(const catalogId of ids){try{await rescanLibrary('item',{catalogId});scanned++;}catch(error){break;}}
    if(scanned)toast(`Rescanned ${scanned} selected ${scanned===1?'item':'items'}.`);return;
  }
  if(event.target.closest('[data-library-rescan-filter]')){
    const f=state.libraryFilter,body=f?.type==='saved'?{filterId:Number(f.value)}:f?.type==='preset'?{preset:f.value}:{kind:state.kind};
    rescanLibrary('filter',body).catch(()=>{});return;
  }
});
function libraryEmpty(){
  const params=libraryFilterQuery();
  const filtered=['filter','filterId','preset'].some(key=>params.has(key));
  const kind=state.kind==='all'?'titles':(labels[state.kind]||'titles').toLowerCase();
  return `<div class="empty"><h2>${filtered?'Nothing matches these filters':`No ${escape(kind)} yet`}</h2><p>${filtered?'Clear a facet or choose another title in Search or Discover.':'Choose a title in Search or Discover to add it to your library.'}</p><button class="primary" type="button" data-nav="search">Find a title</button></div>`;
}
function libraryContents(data) {
  if(!data.items.length&&!data.collections?.length)return libraryEmpty();
  const groups=data.collections||[];
  const collections=groups.length?`<section class="library-section" aria-label="Collections"><h2>Collections</h2><div class="library-collections">${groups.map(group=>`<button class="library-collection" data-view-collection="${Number(group.id)}"><span class="library-collection-icon">${icon(group.kind==='movie'?'movie':group.kind==='tv'?'tv':'book')}</span><span class="library-collection-copy"><strong>${escape(group.title)}</strong><small>${escape(group.message)}</small></span><span aria-hidden="true">›</span></button>`).join('')}</div></section>`:'';
  const titles=data.items.length?`<section class="library-section" aria-label="Individual titles">${groups.length?'<h2>Titles</h2>':''}<div class="grid library-grid library-view-${escape(state.libraryViewMode||'poster')}">${data.items.map(item=>`<div class="library-entry">${state.user?.admin?`<label class="library-select"><input type="checkbox" data-library-select="${Number(item.catalogId)}" ${state.librarySelection?.has(Number(item.catalogId))?'checked':''} aria-label="Select ${escape(item.title)}"></label>`:''}${card(item)}${item.ready?`<span class="library-progress">${escape(item.ready+' of '+item.total+' ready')}</span>`:''}</div>`).join('')}</div></section>`:!groups.length?'<div class="empty"><h2>Your library starts here</h2><p>Choose a title in Search or Discover and add it. Series stay together as their chapters arrive.</p><button class="primary" data-nav="search">Find a title</button></div>':'';
  return collections+titles;
}

const skeleton = (count=8) => Array.from({length:count},()=>'<div class="skeleton" aria-hidden="true"></div>').join('');
const notice = () => `<div class="notice">${icon('shield')}<span>${state.downloadsEnabled?'New files are verified before they appear in your library. Existing files are kept.':'New searches and downloads are paused. Saved requests can be started when an admin resumes them.'}</span></div>`;
const cardSizeKey = 'storiesonhand:card-size';
const cardSize = () => document.documentElement.dataset.cardSize === 'compact' ? 'compact' : 'standard';
function applyCardSize(value) {
  document.documentElement.dataset.cardSize = value === 'compact' ? 'compact' : 'standard';
}
try { applyCardSize(localStorage.getItem(cardSizeKey)); } catch { /* Storage may be unavailable. */ }
function chooseCardSize(value) {
  applyCardSize(value);
  try { localStorage.setItem(cardSizeKey, cardSize()); } catch { /* Still applies for this visit. */ }
  document.querySelectorAll('[data-card-size]').forEach(button => { if (button.tagName==='BUTTON') button.setAttribute('aria-pressed', String(button.dataset.cardSize===cardSize())); });
  document.querySelectorAll('#main .card-row').forEach(updateCarousel);
}
document.addEventListener('click', (event) => {
  const button = event.target.closest('button[data-card-size]');
  if (!button) return;
  chooseCardSize(button.dataset.cardSize);
});
const cardSizeControl = () => `<div class="card-size-control" role="group" aria-label="Card size"><button type="button" data-card-size="standard" aria-pressed="${cardSize()==='standard'}">Regular</button><button type="button" data-card-size="compact" aria-pressed="${cardSize()==='compact'}">Compact</button></div>`;
const cardSizeViews = new Set(['browse','charts','search','library','watchlist','free']);
const intro = (title, description) => `<div class="page-intro ${cardSizeViews.has(state.view)?'page-intro-with-card-size':''}"><div><h1>${escape(title)}</h1><p>${escape(description)}</p></div>${cardSizeViews.has(state.view)?cardSizeControl():''}</div>`;

function chips(selected='all', purpose='filter') {
  return `<div class="chips" role="group" aria-label="Media type">${Object.entries(labels).filter(([value])=>(value==='all'&&purpose!=='chart')||availableKinds().includes(value)).map(([value,label]) => `<button class="chip ${selected===value?'active':''}" data-${purpose}="${value}" aria-pressed="${selected===value}">${label}</button>`).join('')}</div>`;
}

function sectionError(node,error) {
  node.innerHTML = `<div class="section-error" role="status"><strong>Couldn’t load this shelf</strong><p>${escape(error.message || error)}</p><button class="text-button" data-retry-view>Try again</button></div>`;
}

async function render() {
  clearTimeout(state.requestTimer);
  homeObserver?.disconnect();homeObserver=null;
  const id = ++state.renderId;
  const main = $('#main');
  try{const media=await api('/api/media-types');if(id!==state.renderId)return;state.visibleMediaKinds=media.visibleKinds;renderNavigation();}catch(error){if(id===state.renderId)sectionError(main,error);return;}
  if ((['browse','charts','search'].includes(state.view)&&state.kind!=='all'&&!availableKinds().includes(state.kind))||(state.view==='free'&&!hasFree())||(state.view==='explore'&&!availableKinds().some(kind=>['movie','tv','anime'].includes(kind)))){main.innerHTML=intro('Media type unavailable','The administrator controls which types are shown, alongside your content access settings.')+'<button class="secondary" data-nav="home">Back to Discover</button>';return;}
  if (['server','profiles','libraries','recycle-bin','subtitles','subtitle-tools','audiobooks','users','migration','arr-migration','activity','blocklist','policies','notifications-admin','instance','setup','metadata-profiles','metadata-tools','webhooks','indexers','library-maintenance','automation'].includes(state.view) && !state.user.admin) { navigate('settings',{replace:true}); return; }
  if(state.view==='free'){
    main.innerHTML=intro(freeLabel(),'Public-domain and openly licensed stories. No ads or subscriptions.')+`<form id="free-filter" class="free-filter" role="search"><label><span class="sr-only">Search titles or authors</span><input id="free-query" type="search" maxlength="150" placeholder="Search titles or authors" autocomplete="off"></label><label><span class="sr-only">Catalog</span><select id="free-kind">${state.demo?'<option value="featured">Featured sources</option>':(availableKinds().includes('book')?'<option value="standard">Books · Standard Ebooks</option><option value="gutenberg">Books · Project Gutenberg</option>':'')+(availableKinds().includes('movie')?'<option value="archive">Films · Internet Archive</option>':'')+'<option value="featured">Featured sources</option>'}</select></label></form><p id="free-catalog-status" class="free-catalog-status" aria-live="polite"></p><div id="free-results" class="free-shelf" aria-live="polite"></div><div id="free-more" class="browse-more"></div><details class="free-source-note"><summary>About these sources</summary><p>Only public-domain and openly licensed catalogs are included. A source’s copyright declaration can require checking for your country. Open a title for its source and license; books and films are not automatically downloaded to your server.</p><p>Project Gutenberg catalog metadata is provided by Gutendex. If a catalog is unavailable, you can use the others.</p><a href="/disclaimer" target="_blank" rel="noopener">Legal & responsible use</a></details>`;
    state.freeOffers=new Map();let version=0,timer,controller,page=1,hasMore=false;
    const freeFallback = item => `<div class="poster-fallback free-cover-fallback">${icon(item.kind==='book'?'book':'movie')}<span>${escape(item.title)}</span></div>`;
    const renderCards = rows => rows.map(item => {
      const status = item.inLibrary ? (item.availability === 'partial' ? 'Partly in library' : 'In library') : item.requestedGlobally ? 'Requested' : '';
      // The fallback always sits under the cover: the shared poster error handler
      // removes a failed image and leaves this placeholder visible.
      const fallback = freeFallback(item);
      const cover = item.cover && /^(?:\/api\/free-cover\?|\/assets\/free-covers\/|https:\/\/(?:standardebooks\.org|archive\.org)\/)/.test(item.cover)
        ? fallback + `<img class="free-cover-img" src="${escape(item.cover)}" alt="" loading="lazy" decoding="async">`
        : fallback;
      return `<button class="media-card free-shelf-card" data-free-title="${escape(item.id)}" aria-label="View ${escape(item.title)}${status?' · '+status:''}"><div class="poster">${cover}${posterOwnership(item)}<span class="free-cover-action">View title ${icon('arrow')}</span></div><span class="card-title">${escape(item.title)}</span><span class="cine-card-status">${status && !item.inLibrary?`<span class="cine-pill cine-pill-${item.inLibrary?'available':'requested'}"><span class="cine-dot" aria-hidden="true"></span>${status}</span>`:''}</span><span class="card-meta">${escape(item.kind==='book'?item.authors[0]||'':item.year)}</span><span class="free-publisher">${escape(item.source)}</span></button>`;
    }).join('');
    const load=async(next=false)=>{
      const generation=++version;controller?.abort();controller=new AbortController();
      if(!next){page=1;state.freeOffers.clear();$('#free-results').innerHTML=skeleton(6);}
      $('#free-more').innerHTML='';$('#free-catalog-status').textContent='Searching the catalog…';
      try{
        const source=$('#free-kind').value,query=$('#free-query').value.trim();
        const data=state.demo?await api('/api/free-sources?q='+encodeURIComponent(query)):await api('/api/free-catalog?'+new URLSearchParams({source,q:query,page:String(page)}),{signal:controller.signal});
        if(id!==state.renderId||generation!==version)return;
        const fresh=data.items.filter(item=>availableKinds().includes(item.kind)&&!state.freeOffers.has(item.id));fresh.forEach(item=>state.freeOffers.set(item.id,item));
        if(!next)$('#free-results').innerHTML='';$('#free-results').insertAdjacentHTML('beforeend',renderCards(fresh));hasMore=!!data.hasMore;
        $('#free-catalog-status').textContent=(Number.isInteger(data.total)?Number(data.total).toLocaleString()+' source results · ':'')+(data.source||'Featured publishers')+(data.sourceId==='gutenberg'?' · public domain in the US':'')+' · '+state.freeOffers.size+' shown';
        if(!state.freeOffers.size)$('#free-results').innerHTML='<p class="subtle">No titles match this page and your content settings.</p>';
        if(hasMore)$('#free-more').innerHTML='<button type="button" class="secondary" id="load-more-free">Show more titles</button>';
      }catch(error){if(id!==state.renderId||generation!==version||error.name==='AbortError')return;$('#free-catalog-status').textContent='This catalog is unavailable right now. Try another source.';if(!next)$('#free-results').innerHTML='';$('#free-more').innerHTML='<button type="button" class="secondary" id="retry-free">Try again</button>';}
    };
    $('#free-query').addEventListener('input',()=>{clearTimeout(timer);timer=setTimeout(()=>load(),450)});
    $('#free-kind').addEventListener('change',()=>{clearTimeout(timer);load()});$('#free-filter').addEventListener('submit',event=>{event.preventDefault();clearTimeout(timer);load()});
    $('#free-more').addEventListener('click',event=>{if(event.target.closest('#load-more-free')&&hasMore){page++;load(true)}else if(event.target.closest('#retry-free'))load()});
    await load();return;
  }
  if (state.view==='home') {
    const allKinds=availableKinds();const groupKinds={all:allKinds,watch:['movie','tv','anime'],read:['book','manga','manhwa','comic','webtoon'],listen:['audiobook']};if(state.homeGroup&&state.homeGroup!=='all'&&!allKinds.some(kind=>(groupKinds[state.homeGroup]||[]).includes(kind)))state.homeGroup='all';const kinds=allKinds.filter(kind=>(groupKinds[state.homeGroup||'all']||allKinds).includes(kind));
    main.innerHTML=intro('Discover','Find your next read, watch, or listen.')+`<nav class="discovery-switch" aria-label="Browse your interests">${[['all','All stories'],['watch','Watch'],['read','Read'],['listen','Listen']].filter(([key])=>key==='all'||allKinds.some(kind=>(groupKinds[key]||[]).includes(kind))).map(([key,label])=>`<button data-home-group="${key}" class="${(state.homeGroup||'all')===key?'active':''}" aria-pressed="${(state.homeGroup||'all')===key}">${label}</button>`).join('')}</nav><div id="featured"></div>`+
      kinds.map((kind,index)=>`<section class="row-section" data-home-row="${kind}"><div class="section-heading"><h2 id="heading-${kind}">${labels[kind]}</h2><div class="shelf-actions">${index===0?cardSizeControl():''}<button class="text-button" data-top-kind="${kind}">Top 50</button><button class="text-button" data-nav="${kind}">View all</button></div></div><div class="carousel"><button class="carousel-arrow previous" data-carousel="row-${kind}" data-carousel-direction="-1" aria-label="Previous ${labels[kind]}" disabled>‹</button><div class="card-row" id="row-${kind}" role="group" tabindex="0" aria-label="${labels[kind]} recommendations">${skeleton()}</div><button class="carousel-arrow next" data-carousel="row-${kind}" data-carousel-direction="1" aria-label="Next ${labels[kind]}" disabled>›</button></div></section>`).join('')+(kinds.length?'':'<p class="subtle">No categories are enabled for this account. Ask an administrator to review your content settings.</p>');
    const load=async kind=>{
      try{
        const data=await api('/api/discover?kind='+kind+'&page=1&per_page=40');if(id!==state.renderId)return;
        $('#heading-'+kind).innerHTML=escape(labels[kind])+(data.personalized?'<span class="personal-label">For you</span>':'');
        $('#row-'+kind).innerHTML=data.items.length?data.items.slice(0,40).map(card).join(''):'<p class="subtle">No recommendations are available within your current content settings yet.</p>';
        updateCarousel($('#row-'+kind));
        if(kind==='movie'&&data.items[0]?.backdrop){const item=data.items[0];$('#featured').innerHTML=`<section class="hero"><img src="${escape(item.backdrop)}" alt="" referrerpolicy="no-referrer"><div class="hero-copy"><h2>${escape(item.title)}</h2><p>${escape(item.description)}</p><button class="primary" data-title="${item.catalogId}">View title</button></div></section>`;}
      }catch(error){if(id===state.renderId)sectionError($('#row-'+kind),error);}
    };
    const observer=new IntersectionObserver(entries=>{for(const entry of entries)if(entry.isIntersecting){observer.unobserve(entry.target);if(id===state.renderId)load(entry.target.dataset.homeRow);}}, {rootMargin:'400px'});
    homeObserver=observer;document.querySelectorAll('[data-home-row]').forEach(row=>observer.observe(row));
  } else if (state.view==='browse') {
    state.browsePage=0;state.browseIds=new Set();
    main.innerHTML = intro(labels[state.kind],({manhwa:'Korean comics, from romance and drama to action and fantasy.',webtoon:'Scrolling digital comics, including series from creators around the world.'})[state.kind]||'Find more to love, with picks from across your interests.') + `<div class="browse-heading-actions">${['movie','tv','anime'].includes(state.kind)?'<a class="secondary" href="/explore" data-nav="explore">Filters</a>':''}<button class="secondary" data-top-kind="${state.kind}">Top 50</button></div>`+chips(state.kind,'browse') + `<div class="grid" id="results">${skeleton(12)}</div><div class="browse-footer" id="browse-footer" aria-live="polite"></div>`;
    await loadBrowsePage(id);
  } else if (state.view==='charts') {
    main.innerHTML=intro('Top 50 · '+(labels[state.kind]||'Movies'),'Community charts, with clear sources and rankings.')+chips(state.kind,'chart')+`<div class="charts-controls"><label>Country of origin<select id="chart-region" aria-label="Country of origin"><option value="world">Worldwide</option></select></label><button class="text-button" data-nav="${state.kind}">Back to ${labels[state.kind]}</button></div><p id="chart-source" class="chart-source" role="status">Loading the chart…</p><div class="grid" id="results">${skeleton(12)}</div><div id="chart-footer" class="browse-footer"></div>`;
    await loadChart(id);
  } else if (state.view==='search') {
    if (window.SohSearchPage) { await SohSearchPage.mount(main, id); }
    else {
    main.innerHTML = intro('Search','Find a title, author or series. Open the search overlay with Ctrl-K (⌘K) or the search icon; the filters below refine the results.') + `<p class="search-refine"><button class="secondary" type="button" data-open-search>${icon('search')}Search everything</button></p>` + (availableKinds().some(kind=>['movie','tv','anime'].includes(kind))?'<a class="free-discover-link" href="/explore" data-nav="explore">Explore video filters</a>':'') + (hasReading()&&state.nativeReadingSources?.length?'<button class="secondary" type="button" data-native-series-link>Add a series link</button>':'') + chips(state.kind) + '<p id="search-status" class="search-status" role="status" aria-live="polite"></p><div id="provider-status"></div>' + `<div class="grid" id="results" aria-busy="${state.query.length>=2}">${state.query.length>=2?skeleton(12):''}</div>` + '<form id="external-id-form" class="external-id-form"><label>Add by external ID<select name="provider" aria-label="External ID provider"><option value="isbn">ISBN</option><option value="asin">ASIN</option><option value="goodreads">Goodreads</option><option value="tmdb">TMDb</option><option value="imdb">IMDb</option><option value="tvdb">TVDb</option><option value="anilist">AniList</option><option value="musicbrainz">MusicBrainz</option></select><input name="externalId" placeholder="e.g. isbn:9780140328721 or tmdb:603" maxlength="160" autocomplete="off"></label><button class="secondary" type="submit">Look up</button><p id="external-id-status" class="subtle" role="status" aria-live="polite"></p></form><div class="grid" id="external-id-results"></div>';
    if (state.query.length < 2) {
      $('#results').outerHTML = `<div id="results" class="empty">${icon('search')}<h2>${state.query?'Keep typing':'What are you looking for?'}</h2><p>Open the search overlay (Ctrl-K) and type at least two letters — results appear as you type.</p></div>`;
      $('#search-input')?.focus({preventScroll:true}); return;
    }
    const controller = new AbortController();searchController=controller;
    $('#search-form')?.setAttribute('aria-busy','true');
    $('#search-status').textContent='Searching for “'+state.query+'”…';
    let revision=null, signature='', shown=0, providers=[];
    try {
      do {
        const result = await api('/api/search?q='+encodeURIComponent(state.query)+'&kind='+state.kind+'&progressive=1&flow='+searchFlow+(revision===null?'':'&since='+revision),{signal:controller.signal});
        if (id!==state.renderId||controller.signal.aborted) return;
        revision=result.revision??null;
        if(!result.unchanged){
          shown=result.items.length;providers=result.providers||[];
          result.items.forEach(item=>state.cards.set(item.catalogId,item));
          const next=JSON.stringify(result.items);
          if(next!==signature&&(shown||!result.pending)){
            signature=next;
            const focused=document.activeElement?.dataset.title;
            $('#results').innerHTML = shown ? result.items.map(card).join('') : '<div class="empty"><h2>No matching titles</h2><p>Try a different title or media type.</p></div>';
            if(focused)$('#results').querySelector('[data-title="'+Number(focused)+'"]')?.focus({preventScroll:true});
          }
        }
        $('#results').setAttribute('aria-busy',String(!!result.pending&&!shown));
        const message=shown+' '+(shown===1?'result':'results')+' for “'+state.query+'”'+(result.pending?' · More sources loading…':'');
        if($('#search-status').textContent!==message)$('#search-status').textContent=message;
        const unavailable=providers.filter(provider=>!provider.available),filtered=providers.filter(provider=>provider.filter==='family');
        $('#provider-status').innerHTML=(result.pending?'<p class="subtle">Searching '+escape((result.pendingProviders||[]).join(', '))+'… You can open results now.</p>':'')+
          (filtered.length?'<p class="source-notice">'+escape(filtered.map(provider=>provider.name).join(', '))+' is using family-mode filtering. Some titles are excluded.</p>':'')+
          (unavailable.length?`<p class="subtle">${escape(unavailable.map(provider=>provider.name).join(', '))} ${unavailable.length===1?'is':'are'} temporarily unavailable. Other results are shown below.</p>`:'');
        if(!result.pending)break;
        await new Promise(resolve=>{const finish=()=>{clearTimeout(timer);controller.signal.removeEventListener('abort',finish);resolve();};const timer=setTimeout(finish,Math.min(1200,Math.max(250,result.retryAfterMs||500)));controller.signal.addEventListener('abort',finish,{once:true});});
      }while(id===state.renderId&&!controller.signal.aborted);
    } catch(error) { if (id===state.renderId&&error.name!=='AbortError'){ $('#results').setAttribute('aria-busy','false');$('#search-status').textContent=shown?'Some sources did not finish. Your results are ready to use.':'Search could not finish.';if(!shown)sectionError($('#results'),error); } }
    finally { if(searchController===controller){searchController=null;$('#search-form').removeAttribute('aria-busy');} }
    }
  } else if(['watchlist','issues','activity','blocklist'].includes(state.view)){
    await communityPage(main,id);
  } else if (state.view==='library') {
    await renderLibrary(main,id);
  } else if (state.view==='requests') {
    main.innerHTML=intro('Requests','Follow your requests, find a different version, or tidy up your list.')+notice()+chips(state.kind)+'<div class="request-toolbar" id="request-toolbar">'+(!state.user.admin?'<label class="request-owner-filter"><span>Show</span><select id="request-scope" aria-label="Request visibility"><option value="shared">Everyone’s requests</option><option value="mine">My requests</option></select></label>':'')+(state.user.admin?'<label class="request-owner-filter"><span>Requested by</span><select id="request-owner" aria-label="Requested by"><option value="">All users</option></select></label>':'')+'<label class="request-owner-filter"><span>Tag</span><select id="request-tag" aria-label="Filter by tag"><option value="">All tags</option></select></label><span class="request-count" id="request-count" role="status" aria-live="polite"></span></div>'+'<h2 class="sr-only">Request list</h2><div id="request-results"><p class="subtle">Loading requests…</p></div>';
    await refreshRequests(id);
    await loadRequestTags(id);
  } else if (state.view==='updates') {
    updatesPage(main);
  } else if (state.view==='settings') {
    settingsOverview(main);
    if(state.user.admin) await loadSettingsValues(main,id);
  } else if (state.view==='account') {
    await personalSettings(main,id);
  } else if (state.view==='explore') {
    await videoExplore(main,id);
  } else if (state.view==='notifications') {
    await notificationInbox(main,id);
  } else if (['notification-settings','notifications-admin'].includes(state.view)) {
    await notificationSettings(main,id);
  } else if (state.view==='instance') {
    await instanceSettings(main,id);
  } else if (state.view==='policies') {
    await requestPolicySettings(main,id);
  } else if (state.view==='tags') {
    await tagSettings(main,id);
  } else if (state.view==='api-keys') {
    await apiKeySettings(main,id);
  } else if (state.view==='profiles') {
    await qualityProfiles(main,id);
  } else if (state.view==='setup') {
    await mountOnboarding(main,id);
  } else if (state.view==='audiobooks') {
    await mountAudiobooks(main,id);
  } else if (state.view==='subtitles') {
    await mountSubtitles(main,id);
  } else if (state.view==='recycle-bin') {
    await recycleSettings(main,id);
  } else if (state.view==='libraries') {
    await librarySettings(main,id);
  } else if (state.view==='users') {
    await userSettings(main,id);
  } else if (state.view==='server') {
    await connectionSettings(main,id,'connections');
  } else if (state.view==='downloads') {
    await connectionSettings(main,id,'downloads');
  } else if (state.view==='arr-migration') {
    await arrMigrationSettings(main);
  } else if (state.view==='migration') {
    await migrationSettings(main,id);
  }
}

async function loadBrowsePage(id=state.renderId){
  const page=state.browsePage+1,footer=$('#browse-footer');if(!footer)return;
  footer.innerHTML='<p>Finding more titles…</p>';
  try{
    const data=await api('/api/discover?kind='+state.kind+'&page='+page+'&per_page=48');if(id!==state.renderId)return;
    const fresh=data.items.filter(item=>!state.browseIds.has(item.catalogId));fresh.forEach(item=>state.browseIds.add(item.catalogId));
    if(page===1)$('#results').innerHTML='';$('#results').insertAdjacentHTML('beforeend',fresh.map(card).join(''));state.browsePage=page;
    footer.innerHTML=`<p>${state.browseIds.size?state.browseIds.size+' titles to explore.':'No titles are available within your current content settings.'}</p>${data.hasMore?'<button class="secondary" id="load-more-browse">Show more recommendations</button>':'<p>You’ve reached the end of these picks. Try the Top 50 or another category for a different selection.</p><button class="text-button" data-top-kind="'+state.kind+'">Explore the Top 50</button>'}`;
  }catch(error){if(id===state.renderId){if(page===1)$('#results').innerHTML='';footer.innerHTML=`<p>${escape(error.message)}</p><button class="secondary" id="load-more-browse">Try again</button>`;}}
}

async function loadChart(id){
  try{
    const [data,regions]=await Promise.all([api('/api/charts?kind='+state.kind+'&region='+encodeURIComponent(state.region)),api('/api/charts/regions')]);
    if(id!==state.renderId)return;
    $('#chart-region').innerHTML='<option value="world">Worldwide</option>'+regions.items.map(row=>`<option value="${escape(row.code)}" ${state.region===row.code?'selected':''}>${escape(row.name)}</option>`).join('');
    const where=data.region==='world'?'Worldwide':regions.items.find(row=>row.code===data.region)?.name||data.region;
    $('#chart-source').textContent=(data.title||'Popular titles')+' · '+where+(data.source?' · '+data.source:'')+(data.note?'. '+data.note:'');
    // Chart rows come straight from the metadata catalog and carry no local catalogId; resolve
    // each against /api/catalog/lookup so the cards open their detail drawer instead of a dead click.
    if(data.items.some(it=>it.catalogId==null&&it.provider&&it.providerId)){
      await Promise.all(data.items.map(async it=>{
        if(it.catalogId!=null||!it.provider||!it.providerId)return;
        try{
          const found=await api('/api/catalog/lookup?provider='+encodeURIComponent(it.provider)+'&id='+encodeURIComponent(it.providerId));
          const match=(found.items||[]).find(x=>x.provider===it.provider&&String(x.providerId)===String(it.providerId))||(found.items||[])[0];
          if(match&&match.catalogId!=null){it.catalogId=match.catalogId;if(match.inLibrary!=null)it.inLibrary=match.inLibrary;if(match.availability)it.availability=match.availability;if(match.requestedGlobally!=null)it.requestedGlobally=match.requestedGlobally;}
        }catch{}
      }));
      if(id!==state.renderId)return;
    }
    $('#results').innerHTML=data.items.map(card).join('');
    $('#chart-footer').innerHTML=`<p>${data.items.length} ${data.items.length===1?'title':'titles'} shown${data.items.length<50?' · the chart may contain fewer eligible titles for this category, country or your content settings.':'.'}</p><button class="secondary" data-nav="${state.kind}">More ${labels[state.kind]}</button>`;
  }catch(error){if(id===state.renderId){$('#chart-source').textContent='This chart is temporarily unavailable.';sectionError($('#results'),error);}}
}

const requestStates={pending:'Awaiting approval',unreleased:'Not released yet',declined:'Declined',imported:'Imported',requested:'Requested',manual:'Choose a version',saved:'Not started',queued:'Queued',retrying:'Trying another copy',searching:'Finding a copy',expanding:'Checking episodes',expanded:'Scheduled',downloading:'Downloading',importing:'Checking files',available:'Ready',partial:'Partly ready',waiting:'Waiting for a match',monitoring:'Monitoring series',blocked:'Needs attention',failed:'Download failed',uncertain:'Check download client',submitting:'Sending to client',paused:'Paused',removed:'Removed from library'};
function requestTone(status){
  if(['available','imported'].includes(status))return 'ready';
  if(['downloading','importing','searching','submitting','expanding','partial','retrying'].includes(status))return 'active';
  if(['failed','blocked','uncertain','declined'].includes(status))return 'attention';
  return ['pending','requested','queued','manual','waiting','monitoring'].includes(status)?'waiting':'quiet';
}
const humanClock=new Intl.DateTimeFormat('en-US',{year:'numeric',month:'short',day:'numeric',hour:'numeric',minute:'2-digit',hour12:true,timeZoneName:'short'});
function requestTimestamp(value){
  if(!value)return '';
  const date=new Date(value);if(Number.isNaN(date.getTime()))return '';
  const label=humanClock.format(date);
  // Keep the clock and timezone together so a narrow card never wraps "CST"
  // onto its own line: "Requested Dec 23, 2026, 9:48 PM CST".
  const match=/^(.*?\d{4}),\s*(.+)$/.exec(label);
  const body=match?`${escape(match[1])}, <span class="request-clock">${escape(match[2])}</span>`:escape(label);
  return `<time class="request-timestamp" datetime="${escape(date.toISOString())}">Requested ${body}</time>`;
}
function requestPagination(data){
  const page=data.page||1,pages=Number.isInteger(data.totalPages)?Math.max(1,data.totalPages):null,total=Number.isInteger(data.total)?data.total:null;
  const picker=pages&&pages<=200?`<select data-request-page-select aria-label="Choose page">${Array.from({length:pages},(_,i)=>`<option value="${i+1}" ${page===i+1?'selected':''}>Page ${i+1} of ${pages}</option>`).join('')}</select>`:`<span>Page ${page}${pages?' of '+pages:''}</span>`;
  return page>1||data.hasMore||total!==null?`<nav class="request-pagination" aria-label="${state.view==='library'?'Library':'Request'} pages"><div class="pagination-controls"><button class="secondary" data-request-page="${page-1}" ${page===1?'disabled':''}>Previous</button>${picker}<button class="secondary" data-request-page="${page+1}" ${!data.hasMore?'disabled':''}>Next</button></div>${total!==null?`<p class="subtle pagination-count">${total?'Showing '+((page-1)*data.perPage+1).toLocaleString()+'–'+Math.min(page*data.perPage,total).toLocaleString()+' of '+total.toLocaleString()+' '+(state.view==='requests'?('request'+(total===1?'':'s')+(state.user?.admin&&(state.requestScope||'shared')!=='mine'?' from all users':'')):'entries'):(state.view==='requests'?'No requests':'No entries')}</p>`:''}</nav>`:'';
}
document.addEventListener('change',event=>{if(event.target.matches('[data-request-page-select]'))navigate(state.view,{kind:state.kind,page:Number(event.target.value)});});
// Request card "More" menu: when the row sits low on a phone screen, open the
// panel upward so its actions stay above the sticky bottom navigation.
document.addEventListener('toggle',event=>{
  const menu=event.target;
  if(!(menu instanceof HTMLDetailsElement)||!menu.matches('.request-menu'))return;
  if(!menu.open){delete menu.dataset.placement;return;}
  const summary=menu.querySelector(':scope > summary');
  const panel=menu.querySelector(':scope > div');
  if(!summary||!panel)return;
  menu.dataset.placement='down';
  const rect=summary.getBoundingClientRect();
  const panelHeight=panel.getBoundingClientRect().height||panel.scrollHeight||200;
  const nav=document.querySelector('.mobile-nav');
  const navStyle=nav?getComputedStyle(nav):null;
  const navTop=nav&&navStyle&&navStyle.display!=='none'&&navStyle.visibility!=='hidden'?nav.getBoundingClientRect().top:window.innerHeight;
  const boundary=Math.min(navTop,window.innerHeight);
  const roomBelow=boundary-rect.bottom;
  panel.style.removeProperty('translate');
  if(roomBelow<panelHeight+16&&rect.top>panelHeight+16){
    menu.dataset.placement='up';
    // More can wrap to the start of a new row on narrow cards. A panel
    // aligned to its right edge would then extend past the left viewport.
    const left=panel.getBoundingClientRect().left;
    if(left<8)panel.style.translate=`${8-left}px 0`;
  }
},true);
function requestTransfer(item) {
  return (item.transfers || []).map(renderTransferBar).join('');
}
function requestRowActions(item, opened) {
  const key=item.id==null?'catalog-'+Number(item.catalogId):'request-'+Number(item.id);
  const retry=item.canManage!==false&&(item.retryImport||['saved','waiting','blocked','failed','paused'].includes(item.state));
  const retryLabel=item.retryImport?'Retry import':item.state==='saved'?'Start request':'Retry search';
  const primary=[
    retry?`<button class="primary request-start" data-start-request="${item.id}">${retryLabel}</button>`:'',
    canManage('requests.approve')&&item.state==='pending'?`<button class="primary request-start" data-request-decision="${item.id}" data-decision="approved">Approve</button><button class="text-button request-inline" data-request-decision="${item.id}" data-decision="declined">Decline</button>`:''
  ].join('');
  const failing=['failed','blocked','retrying','waiting','paused','manual','uncertain'].includes(item.state)||item.retryImport;
  const remove=item.canDelete!==false&&item.canManage!==false?`<button class="remove-request request-menu-danger" data-delete-request="${item.id}" data-request-name="${escape(item.title)}" aria-label="Delete request for ${escape(item.title)}">${icon('close')}<span>Delete request</span></button>`:'';
  const secondary=[
    item.canManage!==false&&failing?`<button class="text-button" data-request-remediate="${item.id}" data-remediate-action="retry">Retry now</button><button class="text-button" data-request-remediate="${item.id}" data-remediate-action="search">Manual search</button>`:'',
    item.canOpenFiles!==false&&item.canManage!==false&&['available','partial'].includes(item.state)?`<button class="text-button" data-request-files="${item.id}">Open files</button>`:'',
    canManage('requests.manage')?`<button class="text-button" data-releases="${item.id}">Choose version</button>`:'',
    item.canManage!==false&&['movie','tv','anime'].includes(item.kind)?`<button class="text-button" data-request-options="${item.catalogId||item.catalog_id||''}" data-request-identity="${item.id}">Request options</button>`:'',
    item.canManage!==false&&failing?`<button class="text-button" data-request-remediate="${item.id}" data-remediate-action="remove-blocklist">Remove &amp; blocklist</button>`:'',
    item.canManage!==false?`<button class="text-button" data-edit-request-tags="${item.id}">Tags</button>`:'',
    !(item.canDelete!==false&&item.canManage!==false)?`<button class="text-button" data-title="${item.catalogId}">View title</button>`:'',
    remove
  ].join('');
  const menu=secondary?`<details class="request-menu" data-request-menu="${key}" ${opened.has(key)?'open':''}><summary>More</summary><div>${secondary}</div></details>`:'';
  return `<div class="request-actions"><span class="status request-status" data-tone="${requestTone(item.state)}">${escape(requestStates[item.state]||item.state)}</span><div class="request-action-row">${primary?`<div class="request-primary-actions">${primary}</div>`:''}${menu}</div></div>`;
}
function requestCollectionCard(group){
  group={...group,message:requestStatusCopy(group)};
  const poster=group.cover?`<img class="request-cover" src="${escape(group.cover)}" alt="" loading="lazy">`:`<div class="request-cover request-cover-empty" aria-hidden="true">${icon(group.kind||'movie')}</div>`;
  const meta=[labels[group.kind]||'', 'Collection'];
  if(state.user.admin&&group.owner)meta.push('Requested by '+group.owner);
  const approve=canManage('requests.approve')&&group.state==='pending'?`<button class="primary request-start" data-group-decision="${group.id}" data-decision="approved">Approve</button><button class="text-button request-inline" data-group-decision="${group.id}" data-decision="declined">Decline</button>`:'';
  const menuEntries=[
    `<button class="text-button" data-view-collection="${group.id}">View titles</button>`,
    group.canDelete!==false?`<button class="remove-request request-menu-danger" data-delete-collection="${group.id}">${icon('close')}<span>Delete collection request</span></button>`:''
  ].join('');
  return `<article class="request-row">${poster}<div class="request-copy"><h3>${escape(group.title)}</h3><p class="request-meta">${escape(meta.filter(Boolean).join(' · '))}</p>${group.message?`<small class="request-message">${escape(group.message)}</small>`:''}${requestTimestamp(group.created_at)}</div><div class="request-actions"><span class="status request-status" data-tone="${requestTone(group.state)}">${escape(requestStates[group.state]||group.state)}</span><div class="request-action-row">${approve?`<div class="request-primary-actions">${approve}</div>`:''}<details class="request-menu"><summary>More</summary><div>${menuEntries}</div></details></div></div></article>`;
}
function requestPoster(item){
  return item.cover?`<img class="request-cover" src="${escape(item.cover)}" alt="" loading="lazy" referrerpolicy="no-referrer">`:`<div class="request-cover request-cover-empty" aria-hidden="true">${icon(item.kind||'movie')}</div>`;
}
function requestMetaLine(item){
  const parts=[item.destination||labels[item.kind]||''];
  if(state.user.admin&&item.owner)parts.push('Requested by '+item.owner);
  const quality=item.variant?(item.variant==='4k'?'4K':'HD'):'';
  const chips=(quality?`<span class="request-chip">${quality}</span>`:'')+(item.editionName?`<span class="request-chip">${escape(item.editionName)}</span>`:'');
  return `<p class="request-meta">${escape(parts.filter(Boolean).join(' · '))}${chips}</p>`;
}
function requestStatusCopy(item){
  const message=item.message||'';
  // Status is already carried by the pill and the action button; drop the
  // redundant "Not started yet. Use Start request to begin." instruction line.
  if(item.state==='saved'&&/^Not started yet/i.test(message))return '';
  if(message.trim().replace(/\.$/,'').toLowerCase()===requestStates[item.state]?.toLowerCase())return '';
  if(item.state==='pending'&&/^Waiting for administrator approval\.?$/i.test(message))return '';
  if(item.state==='declined'&&/^This request was declined by an administrator\.?$/i.test(message))return '';
  if(item.state==='unreleased'&&(/^Waiting for a confirmed release date(?: in [A-Z]+)?\.?$/i.test(message)||(/^Not released yet — releases /.test(message)&&item.release?.summary)))return '';
  if(['waiting','retrying'].includes(item.state)&&/^No new eligible release found\. Stories on Hand will retry automatically\.$/.test(message))return 'Retries automatically.';
  return formatReleaseText(message);
}
function requestCard(item, opened){
  const message=requestStatusCopy(item);
  return `<article class="request-row${item.transfers?.length?' has-transfers':''}">${requestPoster(item)}<div class="request-copy"><h3>${escape(item.title)}</h3>${requestMetaLine(item)}${(item.tags||[]).length?`<span class="request-tags">${item.tags.map(tag=>`<span class="tag-chip">${escape(tag)}</span>`).join('')}</span>`:''}${message?`<small class="request-message">${escape(message)}</small>`:''}${releaseLine(item.release)}${item.seasonSelection?`<small class="request-season-scope">${item.seasonSelection.mode==='all'?'All seasons'+(item.seasonSelection.includeSpecials?' + specials':''):'Seasons '+item.seasonSelection.seasons.map(n=>n===0?'Specials':n).join(', ')+(item.seasonSelection.futureSeasons?' + future seasons':'')}</small>`:''}${item.chapterRanges?.length?`<small>Chapters ${escape(item.chapterRanges.map(([first,last])=>first===last?String(first):first+'–'+last).join(', '))}</small>`:''}${requestTimestamp(item.requested_at||item.created_at)}${Number(item.progress)>0&&!['available','saved','pending','declined'].includes(item.state)?`<div class="request-transfer"><small>${Math.round(Number(item.progress))}% complete</small><progress max="100" value="${Math.round(Number(item.progress))}" aria-label="Request progress"></progress></div>`:''}${requestTransfer(item)}</div>${requestRowActions(item,opened)}</article>`;
}
function renderTransferBar(transfer) {
  const percent=Math.min(100,Math.max(0,Math.round(Number(transfer.percent)||0)));
  const seconds=transfer.secondsLeft;
  let timing='Time remaining unavailable';
  if (Number.isFinite(seconds) && seconds>0) {
    const minutes=Math.ceil(seconds/60);
    timing=seconds<60?'Less than a minute left':minutes<60?'About '+minutes+' min left':'About '+Math.floor(minutes/60)+' hr'+(minutes%60?' '+(minutes%60)+' min':'')+' left';
  }
  const label=escape(transfer.label || 'Download');
  return `<div class="request-transfer"><small>${label} · ${percent}% · ${timing}</small><progress max="100" value="${percent}" aria-label="${label} progress"></progress></div>`;
}
async function refreshRequests(id) {
  try{
    const query=new URLSearchParams({page:String(state.requestPage||1)});if(state.kind!=='all')query.set('kind',state.kind);if(canManage('requests.view')&&state.requestScope!=='mine'){query.set('scope','all');if(state.requestOwner)query.set('owner',state.requestOwner);}if(state.requestTag)query.set('tag',state.requestTag);
    const shared=!canManage('requests.view')&&state.requestScope!=='mine';
    const result=await api((shared?'/api/requests/shared?':'/api/requests?')+query);
    if(id!==state.renderId||state.view!=='requests')return;
    state.downloadsEnabled=result.downloadsEnabled;state.sharedLibrary=!!result.sharedLibrary;
    state.requestCollections=result.collections||[];
    state.requestItems=result.items||[];
    for(const item of result.items||[])if(item.catalogId)state.cards.set(item.catalogId,item);
    if($('#request-scope'))$('#request-scope').value=state.requestScope||'shared';
    if(state.user.admin&&$('#request-owner')){const control=$('#request-owner');const options='<option value="">All users</option>'+(result.requesters||[]).map(user=>`<option value="${Number(user.id)}" ${String(user.id)===state.requestOwner?'selected':''}>${escape(user.name)}</option>`).join('');if(control.innerHTML!==options)control.innerHTML=options;}
    const focused=document.activeElement;
    const focusedMenu=focused?.closest('#request-results .request-menu');
    const focusAction=focusedMenu && [...focusedMenu.querySelectorAll('summary,button')].includes(focused)
      ? {menu:focusedMenu.dataset.requestMenu,tag:focused.tagName,action:JSON.stringify(focused.dataset)} : null;
    const focusedPrimary=focused?.closest('#request-results .request-primary-actions button');
    const focusPrimary=focusedPrimary?JSON.stringify(focusedPrimary.dataset):null;
    const opened=new Set([...document.querySelectorAll('#request-results .request-menu[open]')].map(menu=>menu.dataset.requestMenu));
    const activeItems=result.items.filter(item=>item.transfers?.length);
    const orderedItems=activeItems.length ? [...activeItems,...result.items.filter(item=>!item.transfers?.length)] : result.items;
    $('#request-results').innerHTML=result.items.length?`<div class="request-list">${orderedItems.map(item=>requestCard(item,opened)).join('')}</div>`:`<div class="empty">${icon('requests')}<h2>Nothing requested yet</h2><p>Find a movie, show, or book and choose Request.</p><button class="primary" data-nav="search">Find something</button></div>`;
    const totalCount=(Number.isInteger(result.total)?result.total:result.items.length)+(state.requestCollections.length||0);
    const countNode=$('#request-count');
    if(countNode)countNode.textContent=totalCount?`${totalCount.toLocaleString()} ${totalCount===1?'request':'requests'}${state.kind!=='all'?' in '+labels[state.kind]:''}`:'No requests yet';
    if(state.requestCollections.length){if(!result.items.length)$('#request-results').innerHTML='';$('#request-results').insertAdjacentHTML('afterbegin','<div class="request-list collection-request-list">'+state.requestCollections.map(group=>requestCollectionCard(group)).join('')+'</div>');}
    if(focusPrimary){
      [...document.querySelectorAll('#request-results .request-primary-actions button')].find(node=>JSON.stringify(node.dataset)===focusPrimary)?.focus({preventScroll:true});
    }else if(focusAction){
      const menu=[...document.querySelectorAll('#request-results .request-menu')].find(node=>node.dataset.requestMenu===focusAction.menu);
      const control=menu && [...menu.querySelectorAll('summary,button')].find(node=>node.tagName===focusAction.tag && JSON.stringify(node.dataset)===focusAction.action);
      (control || menu?.querySelector('summary'))?.focus({preventScroll:true});
    }
    state.requestTimer=setTimeout(()=>refreshRequests(id),10000);
    $('#request-results').insertAdjacentHTML('beforeend',requestPagination(result));
  }catch(error){if(id===state.renderId)sectionError($('#request-results'),error);}
}

async function loadRequestTags(id){
  const control=$('#request-tag');if(!control)return;
  try{
    const data=await api('/api/tags');
    if(id!==state.renderId||state.view!=='requests')return;
    const options='<option value="">All tags</option>'+(data.tags||[]).map(tag=>`<option value="${escape(tag.name)}" ${state.requestTag===tag.name?'selected':''}>${escape(tag.name)} (${Number(tag.count)})</option>`).join('');
    if(control.innerHTML!==options)control.innerHTML=options;
    control.value=state.requestTag||'';
  }catch{}
}
async function tagSettings(main,id){
  main.innerHTML=settingsPage('Tags','Label requests so you and other administrators can filter them.','<div id="tag-settings-content" aria-live="polite"><p class="subtle">Loading tags…</p></div>');
  await refreshTagSettings(id);
}
let tagRefresh=0;
async function refreshTagSettings(id){
  const generation=++tagRefresh;
  try{
    const data=await api('/api/admin/tags');
    if(generation!==tagRefresh||id!==state.renderId||state.view!=='tags')return;
    const tags=data.tags||[];
    $('#tag-settings-content').innerHTML=`<section class="setup-panel"><div class="panel-heading"><div><h2>Tags</h2><p>Attach tags to a request from the Requests page (More → Tags). Deleting a tag removes it from every request.</p></div></div><div class="panel-body"><div id="tag-list">${tags.length?tags.map(tag=>`<article class="cf-item" data-tag-id="${tag.id}"><div><strong>${escape(tag.name)}</strong> <span class="subtle">${Number(tag.count)} request${Number(tag.count)===1?'':'s'}${tag.color?` · <span class="tag-chip" style="--tag-color:${escape(tag.color)}">${escape(tag.color)}</span>`:''}</span></div><div class="cf-actions"><button type="button" class="text-button" data-edit-tag="${tag.id}" data-tag-name="${escape(tag.name)}" data-tag-color="${escape(tag.color||'')}">Edit</button><button type="button" class="text-button" data-delete-tag="${tag.id}">Delete</button></div></article>`).join(''):'<p class="subtle">No tags yet. Create one below.</p>'}</div>
    <form id="tag-form" data-tag-id=""><h3 id="tag-form-title">New tag</h3><input type="hidden" name="id" value=""><label>Name<input name="name" maxlength="40" required></label><label>Colour (optional)<input name="color" placeholder="#336699" maxlength="7" pattern="#[0-9A-Fa-f]{6}"></label><div class="dialog-actions"><button type="button" class="secondary" data-cancel-tag-edit hidden>Cancel edit</button><button type="submit" class="primary">Save tag</button></div></form></div></section>`;
  }catch(error){if(id===state.renderId&&state.view==='tags')sectionError($('#tag-settings-content'),error);}
}
document.addEventListener('click',event=>{
  const editTag=event.target.closest('[data-edit-tag]');
  if(editTag){
    const form=$('#tag-form');if(!form)return;
    form.elements.id.value=editTag.dataset.editTag;form.elements.name.value=editTag.dataset.tagName||'';form.elements.color.value=editTag.dataset.tagColor||'';
    $('#tag-form-title').textContent='Edit tag';form.querySelector('[data-cancel-tag-edit]').hidden=false;form.scrollIntoView({block:'nearest'});return;
  }
  if(event.target.closest('[data-cancel-tag-edit]')){const form=$('#tag-form');if(form){form.reset();form.elements.id.value='';$('#tag-form-title').textContent='New tag';form.querySelector('[data-cancel-tag-edit]').hidden=true;}return;}
  const delTag=event.target.closest('[data-delete-tag]');
  if(delTag){
    if(!window.confirm('Delete this tag? It is removed from every request that carries it.'))return;
    delTag.disabled=true;
    const id=state.renderId;
    api('/api/admin/tags/'+Number(delTag.dataset.deleteTag),{method:'DELETE',body:{}}).then(async result=>{toast(result.message);await refreshTagSettings(id);}).catch(error=>{toast(error.message);delTag.disabled=false;});
    return;
  }
  const rotateKey=event.target.closest('[data-rotate-key]');
  if(rotateKey){
    if(!window.confirm('Rotate this key? The current key stops working immediately.'))return;
    rotateKey.disabled=true;
    api('/api/admin/api-keys/'+Number(rotateKey.dataset.rotateKey)+'/rotate',{method:'POST',body:{}}).then(async result=>{await refreshApiKeys(state.renderId);showApiToken(result.token);toast(result.message);}).catch(error=>{toast(error.message);rotateKey.disabled=false;});
    return;
  }
  const revokeKey=event.target.closest('[data-revoke-key]');
  if(revokeKey){
    if(!window.confirm('Revoke this API key? Integrations using it stop working immediately.'))return;
    revokeKey.disabled=true;
    const id=state.renderId;
    api('/api/admin/api-keys/'+Number(revokeKey.dataset.revokeKey),{method:'DELETE',body:{}}).then(async result=>{toast(result.message);await refreshApiKeys(id);}).catch(error=>{toast(error.message);revokeKey.disabled=false;});
    return;
  }
  const editRequestTags=event.target.closest('[data-edit-request-tags]');
  if(editRequestTags){
    const item=(state.requestItems||[]).find(row=>String(row.id)===editRequestTags.dataset.editRequestTags);
    if(!item)return;
    beginDialog({push:true});
    $('#detail-content').innerHTML=`<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Close tags">${icon('close')}</button><h2>Tags for ${escape(item.title)}</h2><p class="subtle">Separate tag names with commas. A new name creates a new tag. Up to 10 tags per request.</p><form id="request-tags-form" data-identity="${Number(item.id)}"><label>Tags<input name="tags" autocomplete="off" maxlength="400" value="${escape((item.tags||[]).join(', '))}"></label><div class="dialog-actions"><button type="button" class="secondary" data-close>Cancel</button><button type="submit" class="primary">Save tags</button></div></form></section>`;
    return;
  }
});
document.addEventListener('submit',async event=>{
  const form=event.target;
  if(form.matches('#tag-form')){
    event.preventDefault();const button=form.querySelector('button[type="submit"]');if(button.disabled)return;button.disabled=true;
    try{
      const id=form.elements.id.value;
      const body={name:form.elements.name.value,color:form.elements.color.value};
      const result=id?await api('/api/admin/tags/'+id,{method:'PUT',body}):await api('/api/admin/tags',{method:'POST',body});
      toast(result.message);await refreshTagSettings(state.renderId);
    }catch(error){toast(error.message);}finally{button.disabled=false;}
    return;
  }
  if(form.matches('#api-key-form')){
    event.preventDefault();const button=form.querySelector('button[type="submit"]');if(button.disabled)return;button.disabled=true;
    try{
      const body={name:form.elements.name.value,scope:form.elements.scope.value};
      const result=await api('/api/admin/api-keys',{method:'POST',body});
      form.reset();await refreshApiKeys(state.renderId);showApiToken(result.token);toast(result.message);
    }catch(error){toast(error.message);}finally{button.disabled=false;}
    return;
  }
  if(form.matches('#request-tags-form')){
    event.preventDefault();const button=form.querySelector('button[type="submit"]');if(button.disabled)return;button.disabled=true;
    try{
      const tags=form.elements.tags.value.split(',').map(value=>value.trim()).filter(Boolean);
      const result=await api('/api/requests/'+Number(form.dataset.identity)+'/tags',{method:'POST',body:{tags}});
      $('#detail-dialog').close();toast(result.message);
      const id=state.renderId;await refreshRequests(id);await loadRequestTags(id);
    }catch(error){toast(error.message);}finally{button.disabled=false;}
  }
});

function showApiToken(token){
  const box=$('#api-key-token-result');if(!box)return;
  box.hidden=false;box.innerHTML=`<h3>New API key — copy it now</h3><p class="subtle">This is the only time the full key is shown. Send it as <code>X-Api-Key</code> or <code>?apikey=</code>.</p><code id="api-key-token-value">${escape(token)}</code>`;
}
let apiKeyRefresh=0;
async function apiKeySettings(main,id){
  main.innerHTML=settingsPage('API keys','Let scripts and integrations call the Stories on Hand API with an X-Api-Key header.','<div id="api-key-settings-content" aria-live="polite"><p class="subtle">Loading API keys…</p></div>');
  await refreshApiKeys(id);
}
async function refreshApiKeys(id){
  const generation=++apiKeyRefresh;
  try{
    const data=await api('/api/admin/api-keys');
    if(generation!==apiKeyRefresh||id!==state.renderId||state.view!=='api-keys')return;
    const keys=data.keys||[];
    $('#api-key-settings-content').innerHTML=`<section class="setup-panel"><div class="panel-heading"><div><h2>API keys</h2><p>Keys authenticate the versioned API at <code>/api/v1</code> (library, requests, wanted, queue, calendar, tags, jobs, backups). Admin keys can change data; read-only keys can only list it. Revoking or rotating takes effect on the next request.</p></div></div><div class="panel-body"><div id="api-key-token-result" class="api-token-result" hidden></div><div id="api-key-list">${keys.length?keys.map(key=>`<article class="cf-item" data-api-key-id="${key.id}"><div><strong>${escape(key.name)}</strong> <code>${escape(key.prefix)}…</code> <span class="subtle">${escape(key.scope)} key${key.revoked?' · revoked':key.lastUsed?' · last used '+new Date(Number(key.lastUsed)*1000).toLocaleString():' · never used'}</span></div><div class="cf-actions">${key.revoked?'':`<button type="button" class="text-button" data-rotate-key="${key.id}">Rotate</button><button type="button" class="text-button" data-revoke-key="${key.id}">Revoke</button>`}</div></article>`).join(''):'<p class="subtle">No API keys yet. Create one below.</p>'}</div>
    <form id="api-key-form"><h3>New API key</h3><label>Name<input name="name" maxlength="60" required placeholder="e.g. Home automation"></label><label>Scope<select name="scope"><option value="admin">Admin — read and change</option><option value="read">Read only</option></select></label><div class="dialog-actions"><button type="submit" class="primary">Create key</button></div></form></div></section>`;
  }catch(error){if(id===state.renderId&&state.view==='api-keys')sectionError($('#api-key-settings-content'),error);}
}
async function arrMigrationSettings(main){
  main.innerHTML=settingsPage('Import Sonarr or Radarr settings','Review naming, list exclusions and quality profiles without replacing your defaults.',`
    <section class="automation-settings" data-keep-expanded><h3>1. Connect the old app</h3>
      <p class="subtle">Stories on Hand only reads settings. The address and key are not saved.</p>
      <form id="arr-preview-form" class="migration-form">
        <label>App<select name="source"><option value="sonarr">Sonarr · TV and anime</option><option value="radarr">Radarr · Movies</option></select></label>
        <label>Server address<input name="url" required autocomplete="off" inputmode="url" maxlength="500" placeholder="http://sonarr:8989"></label>
        <label>API key<input name="apiKey" type="password" required autocomplete="off" maxlength="128"></label>
        <small>Find the key under Settings → General in the old app.</small>
        <button type="submit" class="primary" ${state.demo?'disabled':''}>Compare settings</button>
      </form>
      ${state.demo?'<p class="subtle">Connecting another service is disabled in the public demo.</p>':''}
    </section>
    <div id="arr-review" aria-live="polite"></div>
    <section class="automation-settings" data-keep-expanded><h3>Import history</h3><p class="subtle">Undo keeps later naming edits and removes only exclusions added by that import.</p><div id="arr-history" aria-live="polite"></div></section>`);
  await refreshArrHistory($('#arr-history'));
}
const arrPaths={movie:'Movie',episode:'Episode',daily:'Daily show',anime:'Anime',special:'Special',multiple:'Multi-episode'};
function renderArrReview(target,data){
  const type=data.source==='radarr'?['movie']:Object.keys(arrPaths).filter(k=>k!=='movie');
  const paths=type.filter(k=>data.examples.before[k]!==data.examples.after[k]);
  const counts=[data.profileCount==null?'Quality profiles could not be read.':`${data.profileCount} quality profiles found.`,data.exclusionCount==null?'List exclusions could not be read.':`${data.exclusionCount} list exclusions found.`];
  target.innerHTML=`<section class="automation-settings" data-keep-expanded><h3>2. Review changes</h3>
    <p class="subtle">${escape(counts.join(' '))} Imported profiles won't be assigned to any defaults, folders or requests.</p>
    ${data.skipped.length?`<ul class="subtle">${data.skipped.map(note=>`<li>${escape(note)}</li>`).join('')}</ul>`:''}
    ${paths.length?`<details class="setup-panel arr-examples"><summary>See sample paths with all changes selected</summary>
      <dl>${paths.map(k=>`<dt>${arrPaths[k]}</dt><dd><small>Before</small> <code>${escape(data.examples.before[k])}</code></dd><dd><small>After</small> <code>${escape(data.examples.after[k])}</code></dd>`).join('')}</dl></details>`:''}
    ${data.planId?`<form id="arr-apply-form" data-plan="${escape(data.planId)}">
      <fieldset class="arr-diff"><legend>Choose what to apply</legend>
        ${data.changes.map(row=>`<label><input type="checkbox" name="field" value="${escape(row.id)}"><span><strong>${escape(row.label)}</strong>
          <small>Before <code>${escape(arrValue(row.before))}</code></small><small>After <code>${escape(arrValue(row.after))}</code></small></span></label>`).join('')}
        ${data.newExclusions?`<label><input type="checkbox" name="exclusions"><span><strong>Add ${Number(data.newExclusions)} list exclusions</strong><small>Applies only to new requests from automatic import lists. People can still request these titles manually.</small></span></label>`:''}
      </fieldset>
      ${arrQualityPreview(data.qualityProfiles)}
      <p class="subtle">${data.changes.length?'Pause new downloads and let active jobs finish if applying naming changes. ':''}This doesn't change existing files, requests or the old apps.</p>
      <button class="primary" type="submit">Apply selected changes</button>
    </form>`:`${arrQualityPreview(data.qualityProfiles,false)}<p>No new profiles, exclusions or compatible naming changes to apply.</p>`}</section>`;
}
const arrValue=value=>typeof value==='boolean'?(value?'On':'Off'):String(value);
function arrProfileRules(profile){
  return `<p class="subtle">Highest priority first. Qualities in the same group share a rank.</p>
    <ol class="arr-quality-tiers">${profile.tiers.map(tier=>`<li><strong>${escape(tier.name)}</strong> <small>${tier.allowed?'Allowed':'Disabled'}</small>
      ${tier.items?.length?`<small>${escape(tier.items.join(' · '))}</small>`:''}</li>`).join('')}</ol>
    <p class="subtle">Minimum format score ${Number(profile.minimumScore)}${profile.cutoff?' · Cutoff '+escape(profile.cutoff):''}</p>
    ${profile.scores.length?`<dl class="arr-score-list">${profile.scores.map(format=>`<div><dt>${escape(format.name)}</dt><dd>${format.score>0?'+':''}${Number(format.score)}</dd></div>`).join('')}</dl>`:'<p class="subtle">No custom-format scores.</p>'}
    ${profile.issues.length?`<ul class="subtle">${profile.issues.map(issue=>`<li>${escape(issue)}</li>`).join('')}</ul>`:''}`;
}
function arrQualityPreview(items=[],canApply=true){
  if(!items.length)return '';
  return `<fieldset class="arr-quality-review"><legend>Quality profiles</legend>
      ${items.map(profile=>`<div class="arr-quality-preview">
        <label>${canApply&&!profile.duplicate?`<input type="checkbox" name="profile" value="${Number(profile.id)}">`:''}
          <span><strong>${escape(profile.name)}</strong><small>${profile.duplicate?'Already imported':profile.ready?'Ready to assign after import':'Review-only draft · unsupported rules'}</small></span></label>
        <details><summary>Preview quality order and scores</summary>${arrProfileRules(profile)}</details>
      </div>`).join('')}</fieldset>`;
}
async function refreshArrHistory(target){
  if(!target)return;
  if(state.demo){target.textContent='No imports in the public demo.';return;}
  try{
    const data=await api('/api/admin/migration/arr');if(!target.isConnected)return;
    target.innerHTML=data.items.map(item=>`<div class="arr-history-row"><div><strong>${item.source==='sonarr'?'Sonarr':'Radarr'} · ${escape(new Date(item.created*1000).toLocaleDateString())}</strong><small>${escape(item.fields.join(', '))}</small></div>
      ${item.status==='applied'?`<details class="arr-undo"><summary class="secondary">Undo import</summary><p class="subtle">Restore matching naming settings and remove only the exclusions and unused, unedited profiles this import added. Default assignments and existing files stay as they are.</p><button type="button" class="secondary" data-arr-undo="${escape(item.id)}">Confirm undo</button></details>`:'<span class="subtle">Undo reviewed</span>'}</div>`).join('')||'<p class="subtle">No imports yet.</p>';
  }catch(error){if(target.isConnected)target.textContent=error.message;}
}
async function submitArrMigration(form){
  const target=$('#arr-review'),history=$('#arr-history'),button=form.querySelector('button[type=submit]');
  if(!target||button.disabled)return;
  const preview=form.id==='arr-preview-form',params=new FormData(form);
  const body=preview?Object.fromEntries(params):{fields:params.getAll('field'),exclusions:params.has('exclusions'),profiles:params.getAll('profile').map(Number)};
  if(!preview&&!body.fields.length&&!body.exclusions&&!body.profiles.length){toast('Select at least one change.');return;}
  if(preview){form.elements.apiKey.value='';target.textContent='Reading the old app settings…';}
  const endpoint=preview?'preview':encodeURIComponent(form.dataset.plan)+'/apply';
  button.disabled=true;
  try{
    const result=await api('/api/admin/migration/arr/'+endpoint,{method:'POST',body});
    if(!target.isConnected)return;
    if(preview)renderArrReview(target,result);
    else{target.textContent=result.message;await refreshArrHistory(history);}
  }catch(error){if(target.isConnected){if(preview)target.textContent=error.message;else toast(error.message);}}
  finally{button.disabled=false;}
}

async function migrationSettings(main,id){
  main.innerHTML=settingsPage('Import from Seerr','Review account matches, requests, lists and video rules from your old server.',`<section class="automation-settings"><h3>Connect your old server</h3><p class="subtle">Use its existing address or IP, including the port if needed. Your current services keep running.</p><form id="migration-form" class="migration-form"><label>Old Seerr address<input name="url" required autocomplete="off" inputmode="url" placeholder="192.168.1.50:5055 or https://seerr.example.com"></label><label>Administrator API key<input name="apiKey" type="password" required autocomplete="off" maxlength="4096"></label><small>Find this in Seerr → Settings → General. The key is used to read the preview and is not saved.</small><button class="secondary" type="submit">Preview import</button></form></section><section id="migration-preview" aria-live="polite"></section><section id="migration-progress" aria-live="polite"></section><section class="settings-note"><h3>What comes across</h3><p>Request owners, original dates, statuses, requested seasons and 4K choices. Accounts match by their existing Plex, Jellyfin or Emby server identity, never names or email addresses.</p><p>Available watchlists can be copied into matched accounts. Importing Seerr’s manually blocked titles is optional and affects everyone here. Video request rules can be applied separately to verified members. Passwords, sessions, administrator roles and files are not imported. Existing requests stay intact. Importing history starts no downloads.</p><p>Connect the same media servers and sync Users & access first. Unmatched accounts or unavailable title metadata are reported for review. Repeat imports skip records already imported.</p></section>`);
  try{const data=await api('/api/admin/migration/seerr');if(id!==state.renderId)return;const active=data.items.find(item=>['running','interrupted','completed'].includes(item.status));if(active){state.migrationPlan=active.planId;await pollMigration(id);}}catch(error){if(id===state.renderId)$('#migration-progress').textContent=error.message;}
}
async function pollMigration(id=state.renderId){
  if(!state.migrationPlan||state.view!=='migration')return;
  const plan=state.migrationPlan;
  try{
    const data=await api('/api/admin/migration/seerr/'+encodeURIComponent(plan));if(id!==state.renderId||plan!==state.migrationPlan||!$('#migration-progress'))return;
    const result=data.result||{};
    $('#migration-progress').innerHTML=`<section class="automation-settings" data-keep-expanded><h3>${data.status==='completed'?'History imported':data.status==='interrupted'?'Import paused safely':data.status==='ready'?'Preview ready':'Importing history'}</h3>${data.status==='running'?`<progress max="100" value="${Number(data.progress)||0}" aria-label="Import progress"></progress><p>${Number(data.progress)||0}% · Titles are checked before requests are added.</p>`:''}${data.status==='completed'||data.status==='interrupted'?`<p>${Number(result.importedRecords)||0} source records imported · ${Number(result.newRequests)||0} new title requests · ${Number(result.alreadyImported)||0} already imported.</p><p>${Number(result.watchlistAdded)||0} saved titles added · ${Number(result.blocksAdded)||0} title blocks added · ${Number(result.listSkipped)||0} list entries skipped or already present.</p>${result.policiesAdded||result.policiesSkipped?`<p>${Number(result.policiesAdded)||0} video policies applied · ${Number(result.policiesSkipped)||0} skipped.</p>`:'' }${result.unmatchedRecords||result.metadataUnavailable||result.invalidRecords?`<p class="source-notice">${Number(result.unmatchedRecords)||0} unmatched records · ${Number(result.metadataUnavailable)||0} titles need metadata · ${Number(result.invalidRecords)||0} invalid source records. Resolve these and preview again to retry.</p>`:''}<p class="subtle">No downloads were started. Requested seasons and original dates were preserved.</p>`:''}${data.status==='interrupted'?'<button class="secondary" id="start-history-import">Retry safely</button>':''}</section>`;
    if(data.status==='running')state.requestTimer=setTimeout(()=>pollMigration(id),1500);
  }catch(error){if(id===state.renderId&&$('#migration-progress'))$('#migration-progress').textContent=error.message;}
}
function importedVideoPolicySummary(policy){
  if(!policy)return '';
  const captions={auto:'No extra approval',review:'Approval required',blocked:'Not allowed'};
  return ['movie','series'].map(kind=>{
    const modes=policy.modes[kind],quota=policy.quotas[kind];
    return (kind==='movie'?'Movies':'TV and anime')+' · HD: '+captions[modes.standard]+' · 4K: '+captions[modes['4k']]+' · '+(quota.limit?quota.limit+(kind==='series'?' seasons':' movies')+(quota.days?' per '+quota.days+' days':' lifetime'):'No extra limit')+(quota.sourceUsed?' · '+quota.sourceUsed+' already used on Seerr':'');
  }).map(line=>'<small>'+escape(line)+'</small>').join('');
}
async function previewMigration(form){
  const id=state.renderId;
  const button=form.querySelector('button');button.disabled=true;$('#migration-preview').textContent='Reading old requests and matching accounts…';$('#migration-progress').innerHTML='';
  try{
    const result=await api('/api/admin/migration/seerr/preview',{method:'POST',body:{url:form.elements.url.value.trim(),apiKey:form.elements.apiKey.value}});
    form.elements.apiKey.value='';
    if(id!==state.renderId||state.view!=='migration'||!$('#migration-preview'))return;
    clearTimeout(state.requestTimer);state.migrationPlan=result.planId;
    const warnings=(result.warnings||[]).map(warning=>`<li>${escape(warning)}</li>`).join('');
    $('#migration-preview').innerHTML=`<section class="automation-settings" data-keep-expanded><h3>Review the import</h3><p>${result.requests} request records · ${result.matchedRequests} verified · ${result.unmatchedRequests} unmatched.</p>
      <div class="migration-accounts">${result.accounts.map(account=>`<label class="inline-check">${account.matched?`<input type="checkbox" name="seerr-source-account" value="${account.sourceId}" checked>`:''}<span><strong>${escape(account.sourceName)}</strong><small>${account.matched?' → '+escape(account.targetName):' · No verified account match'} · ${account.requests} requests · ${account.watchlist||0} saved titles</small>${importedVideoPolicySummary(account.videoPolicy)}</span></label>`).join('')}</div>
      ${result.accounts.some(a=>a.videoPolicy)?'<label class="inline-check"><input type="checkbox" id="seerr-include-permissions">Apply the displayed video request rules to selected members</label><p class="subtle">These rules add restrictions to your local policy. Displayed lifetime usage carries over. Older requests aren’t individually charged again, and rolling Seerr usage isn’t imported.</p>':''}
      ${result.watchlist?`<label class="inline-check"><input type="checkbox" id="seerr-include-watchlist" checked>Include watchlists for selected accounts</label>`:''}
      ${result.blocklist?`<label class="inline-check"><input type="checkbox" id="seerr-include-blocklist">Import ${result.blocklist} manually blocked titles for everyone</label>`:''}
      ${result.unmatchedRequests?'<p class="source-notice">Unmatched requests will be skipped. Connect the same media server and sync users to resolve them. Matching names is not enough.</p>':''}
      ${warnings?`<ul class="source-notice">${warnings}</ul>`:''}<p class="subtle">${escape(result.message)}</p>
      <button class="primary" id="start-history-import" ${!result.accounts.some(a=>a.matched)&&!result.blocklist?'disabled':''}>Import selected records</button></section>`;
  }catch(error){if($('#migration-preview'))$('#migration-preview').textContent=error.message;}
  finally{form.elements.apiKey.value='';button.disabled=false;}
}
async function connectionSettings(main,id,mode='connections'){
  const downloadsMode=mode==='downloads';
  main.innerHTML=settingsPage(downloadsMode?'Downloads':'Connections',downloadsMode?'Control how requests turn into downloads, where files are sent and when completed copies are removed.':'Connect Prowlarr, download clients and your media servers. Metadata, subtitles, playback, reading and requests are built in.','<div id="settings-content"><p class="subtle">Loading…</p></div>');
  try{
    const [result,controlsData]=await Promise.all([api('/api/admin/settings'),api('/api/admin/download-controls').catch(()=>({controls:{}}))]);
    if(id!==state.renderId)return;
    const dc=controlsData.controls||{};
    state.downloadsEnabled=result.downloadsEnabled;state.sharedLibrary=!!result.sharedLibrary;
    const engineSection=`<section class="automation-settings"><div class="automation-heading"><div><h2>Automatic requests</h2><p>${result.downloadsEnabled?'Finds a matching copy and downloads it automatically.':'New searches and downloads are paused.'}</p></div><button class="secondary" data-engine-enabled="${!result.downloadsEnabled}" ${result.engineConfigured?'':'disabled'}>${result.downloadsEnabled?'Pause':'Resume'}</button></div><label class="download-preference">Preferred download route<select id="download-preference"><option value="usenet-first" ${result.downloadPreference!=='torrent-first'?'selected':''}>Usenet first · torrents as fallback</option><option value="torrent-first" ${result.downloadPreference==='torrent-first'?'selected':''}>Torrents first · Usenet as fallback</option></select></label><details><summary>Release waiting periods</summary>
      <form id="release-delay-form"><p class="subtle">Set how old a release must be before it downloads automatically. Zero means download as soon as it qualifies.</p>
      ${['usenet','torrent'].map(protocol=>`<label>${protocol==='usenet'?'Usenet':'Torrent'} age in minutes<input type="number" name="${protocol}" required min="0" max="10080" step="1" value="${Number(result.releaseDelays?.[protocol]??0)}"></label>`).join('')}
      <button type="submit" class="secondary">Save waiting periods</button></form>
      <form id="movie-window-form"><label>Movie release preference<select name="window">
        ${[['announced','As soon as a copy qualifies'],['cinema','After theatrical or home release'],['home','After digital or physical release']].map(([k,v])=>`<option value="${k}" ${(result.movieWindow?.window||'home')===k?'selected':''}>${v}</option>`).join('')}</select></label>
      <label>Release country<input name="country" required pattern="[A-Za-z]{2}" maxlength="2" value="${escape(result.movieWindow?.country||'US')}"></label>
      <p class="subtle">Automatic requests and downloads still wait for the confirmed physical or streaming (home) release, whatever preference is saved here.</p>
      <button type="submit" class="secondary">Save movie release window</button></form></details><p class="settings-note">Up to two downloads at a time. Files are checked before import.</p><div class="automation-heading release-feed-setting"><div><h3>New-release monitoring</h3><p>Watch Prowlarr’s latest releases for missing requests. Existing library copies are kept.</p><p class="settings-note">${escape(result.releaseFeedEnabled?(result.releaseFeedStatus?.message||'Waiting for the first feed check.'):'Off · scheduled searches still run.')}${result.releaseFeedEnabled&&!result.downloadsEnabled?' · Automatic requests are paused.':''}</p></div><button class="secondary" data-feed-enabled="${!result.releaseFeedEnabled}" ${result.searchConnector?.configured?'':'disabled'}>${result.releaseFeedEnabled?'Pause monitoring':'Enable monitoring'}</button></div></section>`;
    const routingSection=`<section class="automation-settings" id="download-controls-section"><div class="automation-heading"><div><h3>Routing &amp; retention</h3><p>Categories, client overrides and seeding limits for new downloads. Existing queue items keep their own settings.</p></div></div><details><summary>Edit routing &amp; retention</summary><form id="download-controls-form"><div class="default-grid"><label>Usenet category<input name="sabCategory" maxlength="64" value="${escape(dc.sabCategory||'gather')}" placeholder="gather"></label><label>Usenet priority<select name="sabPriority">${[[-100,'Default'], [0,'Normal'], [1,'High'], [2,'Force']].map(([value,label])=>`<option value="${value}" ${Number(dc.sabPriority??-100)===value?'selected':''}>${label}</option>`).join('')}</select></label><label>Torrent category<input name="qbCategory" maxlength="64" value="${escape(dc.qbCategory||'gather')}" placeholder="gather"></label><label>Usenet client<select name="usenetClient">${[['','Automatic'],['sabnzbd','SABnzbd'],['nzbget','NZBGet']].map(([value,label])=>`<option value="${value}" ${(dc.usenetClient||'')===value?'selected':''}>${label}</option>`).join('')}</select></label><label>Torrent client<select name="torrentClient">${[['','Automatic'],['qbittorrent','qBittorrent'],['transmission','Transmission'],['deluge','Deluge'],['rtorrent','rTorrent']].map(([value,label])=>`<option value="${value}" ${(dc.torrentClient||'')===value?'selected':''}>${label}</option>`).join('')}</select></label><label>Torrent retention (seed ratio)<input name="seedRatio" type="number" min="0" max="100" step="0.1" value="${Number(dc.seedRatio||0)}"></label><label>Remove completed from client<select name="removeCompleted"><option value="false" ${!dc.removeCompleted?'selected':''}>Keep entry</option><option value="true" ${dc.removeCompleted?'selected':''}>Remove after import</option></select></label></div><p class="subtle">Automatic prefers SABnzbd then NZBGet, and qBittorrent then Transmission.</p><button type="submit" class="primary">Save download routing</button></form></details><div class="automation-heading" style="margin-top:22px"><div><h3>Download queue</h3><p class="subtle">Only jobs Stories on Hand started are shown.</p></div><button type="button" class="secondary" id="refresh-download-queue">Refresh queue</button></div><div id="download-queue"><p class="subtle">Loading download queue…</p></div></section>`;
    const servicesSection=`<div class="section-heading"><h2>Services</h2><button class="text-button" id="refresh-connections">Refresh status</button></div><div id="connection-health"><p class="subtle">Checking connections…</p></div>`;
    const legacySection=`<section class="automation-settings" id="legacy-import-section"><div class="automation-heading"><div><h3>Import from old stack</h3><p>Read Prowlarr, download clients, media servers and subtitle settings from the old stack already on this server. Existing values are kept.</p></div><button type="button" class="secondary" id="legacy-import-check">Check old stack</button></div><div id="legacy-import-report"><p class="subtle">Nothing checked yet. Existing connections are never overwritten.</p></div></section>`;
    $('#settings-content').innerHTML=downloadsMode?(engineSection+routingSection):(servicesSection+legacySection);
    if(downloadsMode){
      for(const [selector,endpoint] of [['#movie-window-form','movie-window'],['#release-delay-form','release-delays']]){
        const form=$(selector);
        form.onsubmit=async event=>{
          event.preventDefault();
          const button=form.querySelector('button');
          button.disabled=true;
          try{
            const body=Object.fromEntries(new FormData(form));
            if(endpoint==='release-delays'){body.usenet=Number(body.usenet);body.torrent=Number(body.torrent);}
            const result=await api('/api/admin/'+endpoint,{method:'POST',body});
            if(id===state.renderId)toast(result.message);
          }catch(error){if(id===state.renderId)toast(error.message);}
          finally{button.disabled=false;}
        };
      }
      $('#download-controls-form').onsubmit=async event=>{
        event.preventDefault();const form=event.target,button=form.querySelector('button[type="submit"]');button.disabled=true;
        try{
          const body={sabCategory:form.elements.sabCategory.value,qbCategory:form.elements.qbCategory.value,sabPriority:Number(form.elements.sabPriority.value),usenetClient:form.elements.usenetClient.value,torrentClient:form.elements.torrentClient.value,seedRatio:Number(form.elements.seedRatio.value),removeCompleted:form.elements.removeCompleted.value==='true'};
          const saved=await api('/api/admin/download-controls',{method:'POST',body});
          if(id===state.renderId)toast(saved.message);
        }catch(error){if(id===state.renderId)toast(error.message);}finally{button.disabled=false;}
      };
      $('#refresh-download-queue').onclick=()=>loadDownloadQueue(id);
      await loadDownloadQueue(id);
    }else{
      $('#settings-content').insertAdjacentHTML('beforeend','<section id="reader-account-defaults" class="setup-panel" hidden></section>');
      $('#settings-content').insertAdjacentHTML('beforeend','<section id="native-source-settings" class="setup-panel"></section>');
      $('#legacy-import-check').onclick=()=>loadLegacyImport(id);
      await Promise.all([loadConnections(id),readerSettings.defaults($('#reader-account-defaults'),id),nativeReadingSettings($('#native-source-settings'),id)]);
    }
  }catch(error){if(id===state.renderId)sectionError($('#settings-content'),error);}
}
async function loadConnections(id){
  try{
    const healthPromise=api('/api/admin/connections').catch(()=>null);
    const configuration=await api('/api/admin/connections/configuration');
    if(id!==state.renderId||!$('#connection-health'))return;
    state.connectionConfiguration=configuration.items;
    const groups=[...new Set(['Search','Downloads','Catalogs','Subtitles','Accounts & libraries','Reading sources','Library apps',...configuration.items.map(item=>item.group)])];
    const role={kavita:'Books, manga and webtoon reading',prowlarr:'All indexers, one connector',sabnzbd:'Usenet downloads',nzbget:'Usenet downloads',qbittorrent:'Torrent downloads',transmission:'Torrent downloads',tmdb:'Movie and TV metadata',hardcover:'Book series and author collections',opensubtitles:'Movie and TV subtitles',subdl:'Movie and TV subtitles',libretranslate:'Text subtitle translation',speech:'Speech-to-SRT transcription',plex:'Plex users and library',emby:'Emby users and library',jellyfin:'Jellyfin users and library',suwayomi:'Manga, manhwa, and webtoons',grimmory:'Reading library',audiobookshelf:'Audiobooks',bazarr:'Subtitles'};
    $('#connection-health').innerHTML=groups.map(group=>{
      const list=configuration.items.filter(item=>item.group===group);
      if(!list.length)return '';
      return `<section class="connection-group"><h3>${escape(group)}</h3><div class="connection-grid">${list.map(item=>{
        const status=item.configured?'configured':'missing';
        const label=status==='connected'?'Connected':status==='configured'?'Configured':status==='missing'?'Not connected':'Needs attention';
        return `<article class="connection-card" data-connection-card="${item.id}"><div class="connection-summary"><div><strong>${escape(item.name)}</strong><p>${role[item.id]||''}</p><span class="connection-status ${status}">${label}</span></div><button class="secondary" data-edit-connection="${item.id}">${item.configured?'Edit':'Connect'}</button></div><small class="connection-error" hidden></small></article>`;
      }).join('')}</div></section>`;
    }).join('');
    const data=await healthPromise;if(id!==state.renderId||!$('#connection-health'))return;
    for(const health of data?.items||[]){
      const card=$('[data-connection-card="'+health.id+'"]');if(!card)continue;
      const status=card.querySelector('.connection-status');status.className='connection-status '+health.status;status.textContent=health.status==='connected'?'Connected':health.status==='configured'?'Configured':health.status==='missing'?'Not connected':'Needs attention';
      const note=card.querySelector('.connection-error');note.hidden=health.status!=='error';note.textContent=health.status==='error'?health.message||'Check this connection.':'';
    }
  }catch(error){if(id===state.renderId&&$('#connection-health'))sectionError($('#connection-health'),error);}
}
function legacyImportStatus(value){
  const map={imported:['connected','Imported'],would_import:['configured','Ready to import'],unchanged:['configured','Kept'],skipped:['missing','Skipped'],failed:['error','Needs attention'],reported:['unsupported','Reported']};
  return map[value]||['configured',value];
}
function legacyImportReport(result){
  if(!result||!result.available)return `<p class="subtle">${escape(result?.message||'The old stack is not mounted at the expected path.')}</p>`;
  const summary=result.summary||{};
  const items=result.items||[];
  const cards=items.map(item=>{
    const [cls,label]=legacyImportStatus(item.status);
    const fields=(item.fields||[]).map(field=>`<small><strong>${escape(field.field)}</strong> · ${escape(field.detail)}</small>`).join('');
    const notes=(item.notes||[]).filter(note=>!String(fieldDetail(item)).includes(note)).map(note=>`<small>${escape(note)}</small>`).join('');
    return `<article class="connection-card" data-legacy-item="${escape(item.id)}"><div class="connection-summary"><div><strong>${escape(item.service||item.id)}</strong><p>${escape(item.source||'')}</p></div><span class="connection-status ${cls}">${escape(label)}</span></div>${fields}${notes}<small>${escape(item.message||'')}</small></article>`;
  }).join('');
  const action=!result.applied&&Number(summary.wouldImport||0)>0?`<div class="dialog-actions"><button type="button" class="primary" id="run-legacy-import">Import ${Number(summary.wouldImport)} connection${Number(summary.wouldImport)===1?'':'s'}</button></div>`:'';
  return `<p class="subtle">${escape(result.message||'')}${result.applied?'':' Nothing is changed until you import.'}</p><div class="connection-grid legacy-import-grid">${cards}</div>${action}`;
}
function fieldDetail(item){return (item.fields||[]).map(field=>field.detail||'').join(' ');}
async function loadLegacyImport(id){
  const report=$('#legacy-import-report');if(!report)return;
  const button=$('#legacy-import-check');if(button)button.disabled=true;
  report.innerHTML='<p class="subtle">Reading the old stack configuration…</p>';
  try{
    const result=await api('/api/admin/connections/legacy-import');
    if(id!==state.renderId||!$('#legacy-import-report'))return;
    report.innerHTML=legacyImportReport(result);
    const run=$('#run-legacy-import');
    if(run)run.onclick=()=>applyLegacyImport(id,run);
  }catch(error){if(id===state.renderId&&$('#legacy-import-report'))report.innerHTML=`<p class="source-notice">${escape(error.message)}</p>`;}
  finally{if(button&&button.isConnected)button.disabled=false;}
}
async function applyLegacyImport(id){
  const report=$('#legacy-import-report');const run=$('#run-legacy-import');if(!report)return;
  if(run)run.disabled=true;
  report.insertAdjacentHTML('beforeend','<p class="subtle" id="legacy-import-progress">Verifying each legacy connection…</p>');
  try{
    const result=await api('/api/admin/connections/legacy-import',{method:'POST',body:{}});
    if(id!==state.renderId||!$('#legacy-import-report'))return;
    report.innerHTML=legacyImportReport(result);
    toast(result.message||'Old-stack import finished.');
    await loadConnections(id);
  }catch(error){if(id===state.renderId&&$('#legacy-import-report'))report.innerHTML=`<p class="source-notice">${escape(error.message)}</p>`;}
}
function editConnection(key){
  const item=state.connectionConfiguration?.find(row=>row.id===key);if(!item)return;
  const fields=Object.entries(item.fields).map(([name,value])=>`<label>${name==='url'?'Server address':name==='model'?'Speech model ID':name==='public_url'?'Address users open in their browser':name==='save_path'?'Stories on Hand category folder in the client':name==='remote_download_root'?'Completed-download parent in the download client':name==='local_download_root'?'Same completed-download parent inside Stories on Hand':'Username'}<input name="${name}" value="${escape(value)}" ${['url','public_url'].includes(name)?'type="url"':''} autocomplete="off" required ${['tmdb','hardcover','opensubtitles','subdl'].includes(key)&&name==='url'?'readonly':''}></label>`).join('');
  $('#detail-content').innerHTML=`<section class="connection-editor"><button class="close-dialog" data-close aria-label="Close connection">${icon('close')}</button><h2>${escape(item.name)}</h2><p class="subtle">Test the connection before saving.</p><form id="connection-form" data-connection="${key}">${fields}${item.credentialField?`<label>${item.credentialField==='password'?'Password':key==='plex'?'Plex owner token':key==='tmdb'?'TMDB API key or API Read Access Token':'API key'}<input name="credential" type="password" value="" autocomplete="new-password" placeholder="${item.credentialConfigured?'Saved · leave blank to keep':['libretranslate','speech'].includes(key)?'Optional for self-hosting':'Required'}" ${item.credentialConfigured||['libretranslate','speech'].includes(key)?'':'required'}></label><small>Saved credentials are never displayed.</small>`:''}<p id="connection-result" class="subtle" role="status"></p><div class="dialog-actions"><button type="button" class="secondary" id="test-connection">Test connection</button><button type="submit" class="primary">Save</button></div></form></section>`;
  const dialog=$('#detail-dialog');if(!dialog.open)dialog.showModal();
  if(key==='speech')$('#connection-form').insertAdjacentHTML('afterbegin','<p class="subtle">Use the API base URL of an SRT-capable local speech server, including /v1 when required. Stories on Hand sends only a clip you explicitly select.</p>');
  if(key==='opensubtitles')$('#connection-form').insertAdjacentHTML('afterbegin','<p class="subtle">Sign into OpenSubtitles.com and create an API consumer named Stories on Hand. Paste its API key below, then test and save. <a href="https://www.opensubtitles.com/consumers" target="_blank" rel="noopener noreferrer">Get an OpenSubtitles key ↗</a></p>');
  if(key==='tmdb')$('#connection-form').insertAdjacentHTML('afterbegin','<p class="subtle">Required for movie, TV and anime search and posters. Sign into TMDB, open Settings → API, and request API access if needed. Copy your API Read Access Token or API key below. <a href="https://www.themoviedb.org/settings/api" target="_blank" rel="noopener noreferrer">Get a TMDB key ↗</a></p>');
  if(['sabnzbd','nzbget','qbittorrent','transmission'].includes(key))$('#connection-result').insertAdjacentHTML('beforebegin','<p class="subtle">These two parent paths must refer to the same completed files. Client examples: /data/downloads or D:\\Downloads. App example: /downloads. Sources remain read-only; existing files are never moved.</p>');
  if(key==='kavita')$('#connection-result').insertAdjacentHTML('beforebegin',`<label class="reading-check"><input name="invitation_logging_safe" type="checkbox" ${item.invitationLoggingSafe?'checked':''}>This Kavita version omits account setup links from its logs</label><p class="subtle">Required for automatic accounts. Leave it unchecked if you have not verified this; existing accounts can still be linked.</p>`);
}
async function submitConnection(save){
  const form=$('#connection-form');if(!form||!form.reportValidity())return;
  const buttons=[...form.querySelectorAll('button')];buttons.forEach(button=>button.disabled=true);
  const result=$('#connection-result');result.textContent=save?'Verifying and saving…':'Testing connection…';
  try{
    const body=Object.fromEntries(new FormData(form));
    if(form.dataset.connection==='kavita')body.invitation_logging_safe=form.elements.invitation_logging_safe.checked;
    const response=await api('/api/admin/connections/'+form.dataset.connection+(save?'':'/test'),{method:'POST',body});
    if(!form.isConnected)return;
    result.textContent=response.message;
    if(save){form.reset();$('#detail-dialog').close();toast(response.message);await render();}
  }catch(error){if(result.isConnected)result.textContent=error.message;}
  finally{buttons.forEach(button=>{if(button.isConnected)button.disabled=false;});}
}

let releaseLoad=0,releaseSearch=0;
function releaseOwner(node,version,epoch,userId){
  return node.isConnected&&$('#detail-dialog').open&&dialogVersion===version&&state.authEpoch===epoch&&state.user?.id===userId;
}
async function showReleases(requestId,jobId){
  const switching=state.releaseRequest===requestId&&!!$('#detail-content .release-picker');
  const version=beginDialog({push:!switching}),load=++releaseLoad,epoch=state.authEpoch,userId=state.user?.id;
  ++releaseSearch;
  state.releaseRequest=requestId;state.releaseJob=null;state.releaseItems=[];
  if(!switching)state.releaseFilter='matching';
  const dialog=$('#detail-dialog');
  $('#detail-content').innerHTML='<div class="release-picker"><h2>Choose a version</h2><p class="subtle">Loading this request…</p></div>';
  const owner=$('#detail-content .release-picker'),current=()=>load===releaseLoad&&releaseOwner(owner,version,epoch,userId);
  try{
    const data=await api('/api/requests/'+requestId+'/releases'+(jobId?'?jobId='+jobId:''));
    if(!current())return;
    state.releaseJob=data.selectedJob;state.releaseBusy=data.jobs.some(job=>job.id===data.selectedJob&&['downloading','importing'].includes(job.state));
    const selectedJob=data.jobs.find(job=>job.id===data.selectedJob);
    state.releaseSelected=selectedJob&&['downloading','importing','available'].includes(selectedJob.state)?selectedJob.selected_release:null;
    state.releasePreference=data.downloadPreference||'usenet-first';
    $('#detail-content').innerHTML=`<section class="release-picker"><button class="close-dialog" data-close aria-label="Close versions">${icon('close')}</button><div class="eyebrow">REQUEST MANAGEMENT</div><h2>Choose a version</h2><p class="subtle">Choose another quality or edition. Wrong titles and failed copies cannot be selected.</p>${data.jobs.length?`<div class="release-toolbar"><label>Title / episode<select id="release-job">${data.jobs.map(job=>`<option value="${job.id}" ${job.id===data.selectedJob?'selected':''}>${escape(job.label||(job.unit_key==='title'?'Full title':job.unit_key.toUpperCase()))} · ${escape(requestStates[job.state]||job.state)}</option>`).join('')}</select></label><button class="primary" id="search-releases">Search versions</button></div><div id="release-results"></div>`:`<p class="subtle">${data.preparing?'Stories on Hand is checking the aired episodes. Refresh this list in a moment.':'Start this request first to compare available versions.'}</p><button class="secondary" data-releases="${requestId}">Refresh list</button>`}</section>`;
    if(data.jobs.length){
      if(state.user.admin&&data.readingEdition!==null&&data.readingEdition!==undefined){const p=data.readingEdition,locked=data.jobs.some(j=>['submitting','uncertain','downloading','importing','available'].includes(j.state));$('#release-results').insertAdjacentHTML('beforebegin',`<details class="setup-panel"><summary>Edition preferences</summary><form data-edition-request="${requestId}" class="panel-body"><p class="subtle">Optional. Limit this request to an ISBN${data.kind==='audiobook'?', narrator or recording type':''}. This does not change other users’ requests or replace existing files.</p><label>ISBN (optional)<input name="isbn" value="${escape((p.isbn||[]).join(', '))}" maxlength="150" placeholder="ISBN-10 or ISBN-13"></label>${data.kind==='audiobook'?`<label>Narrators (optional)<input name="narrators" value="${escape((p.narrators||[]).join(', '))}" maxlength="1000" placeholder="Separate names with commas"></label><label>Recording<select name="production"><option value="">Use audiobook profile</option>${[['standard','Standard narration'],['dramatized','Dramatized / full cast'],['any','Either recording type']].map(([v,t])=>`<option value="${v}" ${p.production===v?'selected':''}>${t}</option>`).join('')}</select></label>`:''}<button type="submit" class="secondary" ${locked?'disabled':''}>Save edition preference</button>${locked?'<p class="profile-help">This copy is already active or available. Its edition is kept.</p>':''}</form></details>`);}
      if(selectedJob?.state==='uncertain')$('#release-results').insertAdjacentHTML('beforebegin',`<section class="setup-panel"><h3>Check this download</h3><p class="subtle">The client did not confirm the original submission. Check for that job before selecting another version.</p><button class="secondary" data-recover-job="${selectedJob.id}">Check download client</button></section>`);
      $('#search-releases').textContent=state.demo?'Fictional results':'Refresh versions';
      $('#search-releases').disabled=!!state.demo;
      $('#release-results').insertAdjacentHTML('beforebegin',`<div class="release-controls"><label>Show<select id="release-filter"><option value="matching">Matching titles</option><option value="recommended">Meets my profile</option><option value="unavailable">Unavailable copies</option><option value="all">All search results</option></select></label><button class="text-button" data-auto-request="${requestId}" ${state.demo?'disabled':''}>Let Stories on Hand choose</button></div>`);
      $('#release-filter').value=state.releaseFilter;
      renderReleases(data.items);if(!state.demo&&!data.items.some(item=>item.assessment.selectable??item.assessment.identityMatches))await searchVersions();
    }
  }catch(error){if(!current())return;$('#detail-content').innerHTML=`<div class="release-picker"><button class="close-dialog" data-close aria-label="Close versions">${icon('close')}</button><p class="subtle">${escape(error.message)}</p></div>`;}
}
async function searchVersions(){
  const jobId=state.releaseJob,button=$('#search-releases'),owner=$('#detail-content .release-picker');if(!jobId||!button||!owner)return;
  const sequence=++releaseSearch,version=dialogVersion,epoch=state.authEpoch,userId=state.user?.id;
  const current=()=>sequence===releaseSearch&&state.releaseJob===jobId&&releaseOwner(owner,version,epoch,userId);
  button.disabled=true;button.textContent='Finding versions…';
  if(!state.releaseItems?.length)$('#release-results').innerHTML='<p class="subtle" role="status">Searching your providers for matching copies…</p>';
  try{
    const result=await api('/api/admin/jobs/'+jobId+'/search',{method:'POST',body:{}});
    if(current()){state.releasePreference=result.downloadPreference||state.releasePreference;renderReleases(result.items);}
  }catch(error){if(current())sectionError($('#release-results'),error);}
  finally{if(current()){button.disabled=false;button.textContent='Refresh versions';}}
}

function renderReleases(items){
  const target=$('#release-results');if(!target)return;
  state.releaseItems=items;
  const selectable=item=>item.assessment.selectable??item.assessment.identityMatches;
  const shown=items.filter(item=>state.releaseFilter==='all'||(state.releaseFilter==='unavailable'?!selectable(item):state.releaseFilter==='recommended'?item.assessment.eligible:item.assessment.identityMatches));
  const count=items.filter(item=>item.assessment.eligible).length;
  const preference=state.releasePreference==='torrent-first'?'Torrents preferred':'Usenet preferred';
  const first=items.find(item=>item.assessment.eligible);
  const differences={protocol:'The first choice uses your preferred download type.',quality:'The first choice has a higher quality rank in your profile.',
    'custom-format':'The first choice has a higher custom-format score.',preferences:'The first choice scored higher on your request and profile preferences.',
    revision:'The first choice is a newer correction of a release.',tie:'Tied with the first choice on the ranking rules.'};
  const firstReasons={protocol:'Your preferred download type put this copy first.',quality:'This copy has the highest quality rank among the top choices.',
    'custom-format':'A higher custom-format score put this copy first.',preferences:'This copy scored highest on the applicable request and profile preferences.',
    revision:'A newer release correction put this copy first.',tie:'This copy tied with the next eligible result and is listed first.',
    'only-eligible':'This is the only result that passed every automatic download check.'};
  target.innerHTML=`<p class="subtle">${count} meet your profile · ${shown.length} shown · ${preference}</p>`+(shown.length?`<div class="release-list">${shown.map(item=>{
    const a=item.assessment,canSelect=selectable(item),current=item.id===state.releaseSelected;
    const decision=item.decision?.status||(item===first?'first':a.eligible?'alternative':canSelect?'manual':'unavailable');
    const labels={first:'First choice',alternative:'Meets profile',manual:'Manual choice only',unavailable:'Unavailable'};
    const reasons=(a.reasons||[]).filter(Boolean);
    const protocol=item.protocol==='usenet'?'Usenet':item.protocol==='torrent'?'Torrent · '+(Number(item.seeders)||0)+' seeders':item.protocol==='chapters'?'Chapters':'Source';
    const summary=decision==='first'?(firstReasons[item.decision?.basis]||'First in the current automatic search order. Your profile and download preference were used.'):
      decision==='alternative'?(differences[item.decision?.basis]||'Another eligible copy in the current results.'):
      reasons[0]||'This release did not pass every check.';
    const details=a.eligible?[a.quality|| (a.resolution?`${Number(a.resolution)}p`:''),a.qualityRank>0?`Quality rank ${Number(a.qualityRank)}`:'',Number.isFinite(a.customFormatScore)?`Custom-format score ${a.customFormatScore}`:''].filter(Boolean):reasons.slice(1);
    return `<article class="release-option release-decision" data-decision="${escape(decision)}"><div>
      <div class="release-tags">${current?'<span>Current version</span>':''}<span>${labels[decision]||'Review'}</span></div>
      <strong>${escape(item.title)}</strong>
      <div class="release-meta">${a.resolution?`<span>${Number(a.resolution)}p</span>`:''}<span>${item.size?(item.size/1024**3).toFixed(2)+' GB':'Size unknown'}</span><span>${escape(item.provider)}</span><span>${protocol}</span></div>
      <p>${escape(summary)}</p>
      ${details.length?`<details><summary>${a.eligible?'Ranking details':'Other checks'}</summary><ul>${details.map(detail=>`<li>${escape(detail)}</li>`).join('')}</ul></details>`:''}
      </div><div class="release-option-actions"><button class="secondary" data-select-release="${item.id}" ${!canSelect||current||state.demo?'disabled':''}>${current?'Current version':!canSelect?'Unavailable':a.eligible?'Get this version':'Choose anyway'}</button>${state.user.admin&&!state.demo&&!a.releaseBlocked?`<button class="text-button" data-block-release="${item.id}" type="button">Block…</button>`:''}</div></article>`;
  }).join('')}</div>`:`<div class="empty compact"><h3>${items.length?'No copies match this filter':'No copies found yet'}</h3><p>${items.length?'Choose All search results to see the other copies and their checks.':'Refresh versions to check your configured providers again.'}</p></div>`);
}

async function userSettings(main,id){
  main.innerHTML=settingsPage('Users & access','Manage members, linked sign-ins and content permissions.','<div id="user-directory"><p class="subtle">Loading server users…</p></div>');
  try{
    const data=await api('/api/admin/users');if(id!==state.renderId)return;
    state.directoryData=data;
    if(data.syncRunning)state.requestTimer=setTimeout(()=>{if(state.view==='users')render();},2500);
    $('#user-directory').innerHTML=`<section class="engine-banner"><div><div class="eyebrow">SERVER MEMBERS</div><h2>${data.items.length} Stories on Hand profiles · ${data.items.reduce((sum,user)=>sum+user.accounts.length,0)} server sign-ins</h2><p>Server members are added automatically. Linked sign-ins share requests, recommendations and settings. Matching names or emails never combine accounts without confirmation.</p></div><button class="secondary" id="sync-users" ${data.syncAvailable?'':'disabled'}>${data.syncRunning?'Sync in progress':'Sync server users'}</button></section><div class="directory-sources">${data.sources.map(source=>`<span class="connection-status ${source.ok?'connected':'error'}">${source.provider==='plex'?'Plex':source.provider==='emby'?'Emby':'Jellyfin'} · ${source.user_count} users${source.ok?'':' · sync needs attention'}</span>`).join('')}</div>${data.suggestions.length?`<section class="account-matches"><h2>Possible matches</h2><p class="subtle">Review these before linking. A matching email alone does not prove ownership.</p>${data.suggestions.map(group=>`<article class="account-match"><strong>${group.users.map(user=>escape(user.name)).join(' + ')}</strong><button class="text-button" data-review-users="${group.users.map(user=>user.id).join(',')}">Review match</button></article>`).join('')}</section>`:''}<div class="user-list">${data.items.map(user=>`<article class="user-card"><div class="user-card-heading"><div class="user-avatar">${escape(user.display_name.slice(0,1).toUpperCase())}</div><div><h3>${escape(user.display_name)}</h3><p>${user.disabled?'Disabled':user.is_admin?'Stories on Hand administrator':'Member'}${user.accounts.length?'':' · local account'}</p></div></div><div class="linked-identities">${user.accounts.map(account=>`<div class="linked-identity"><img src="/assets/providers/${account.provider}.svg" alt="${account.provider}" width="62" height="23"><div><strong>${escape(account.name||user.display_name)}</strong>${account.email?`<small>${escape(account.email)}</small>`:''}</div><span class="identity-status">${account.active?'Connected':'Inactive on server'}</span></div>`).join('')}</div>${user.id!==1&&user.id!==state.user.id?`<button class="text-button" data-edit-access="${user.id}">Role & access</button>`:''}<div class="user-content-summary"><span>${user.contentPolicy?.age!=null?'Age '+user.contentPolicy.age+' · '+escape(user.contentPolicy.movieRating||'Unrestricted')+' / '+escape(user.contentPolicy.tvRating||'Unrestricted'):'No age limit set'}</span><button class="text-button" data-edit-content="${user.id}">Content settings</button></div>${data.items.length>1?`<button class="text-button" data-link-user="${user.id}">Link another server account</button>`:''}</article>`).join('')}</div><p class="subtle">Sync checks the server lists every hour. Linking changes Stories on Hand only; server accounts and passwords stay as they are. The primary profile keeps its Stories on Hand role.</p>`;
    mountLocalInvitations($('#user-directory'));
    await mountDelegatedAccess($('#user-directory'));
  }catch(error){if(id===state.renderId)sectionError($('#user-directory'),error);}
}
function editContentPolicy(identity){
  const user=state.directoryData?.items.find(user=>user.id===identity);if(!user)return;
  const policy=user.contentPolicy||{age:null,allowedKinds:Object.keys(labels).filter(kind=>kind!=='all'),movieRating:null,tvRating:null,matureSources:false};
  const options=(values,current)=>'<option value="">Use age preset / no limit</option>'+values.map(value=>`<option value="${value}" ${value===current?'selected':''}>${value}</option>`).join('');
  $('#detail-content').innerHTML=`<section class="content-editor"><button class="close-dialog" data-close aria-label="Close content settings">${icon('close')}</button><h2>Content settings</h2><p class="subtle">${escape(user.display_name)}</p><form id="content-policy-form" data-user="${identity}"><label>Age<input type="number" name="age" min="0" max="100" value="${policy.age??''}" placeholder="No age limit"></label><div class="rating-controls"><label>Maximum movie rating<select name="movieRating">${options(['G','PG','PG-13','R','NC-17'],policy.movieRating)}</select></label><label>Maximum TV / anime rating<select name="tvRating">${options(['TV-G','TV-Y','TV-Y7','TV-PG','TV-14','TV-MA'],policy.tvRating)}</select></label></div><fieldset><legend>Visible categories</legend><div class="category-checks">${Object.entries(labels).filter(([kind])=>kind!=='all').map(([kind,label])=>`<label><input type="checkbox" name="kind" value="${kind}" ${policy.allowedKinds.includes(kind)?'checked':''}>${label}</label>`).join('')}</div></fieldset><label class="inline-check"><input type="checkbox" name="matureSources" ${policy.matureSources?'checked':''}>Allow mature reading sources for this user (turns Toonily family mode off for them only)</label><p class="subtle">US ratings apply to movies and television. For age-limited accounts, unrated video and reading titles without an administrator audience review are hidden. Hiding a category also blocks direct links and requests.</p><div class="dialog-actions"><button type="button" class="secondary" data-close>Cancel</button><button class="primary" type="submit">Save content settings</button></div></form></section>`;
  $('#detail-dialog').showModal();
  readerSettings.policy($('#content-policy-form'),identity);
  if(!user.is_admin&&!user.disabled&&(policy.movieRating||policy.tvRating)){
    const providers=[...new Set((user.accounts||[]).map(a=>a.provider))].filter(p=>p==='jellyfin'||p==='emby');
    if(providers.length)$('#content-policy-form').insertAdjacentHTML('afterend',
      `<section class="audience-handoff"><h3>Send saved rating limits</h3><p class="subtle">Save changes here first. Connectors only tighten linked video-account settings. They don’t copy individual title overrides.</p>${providers.map(p=>`<button class="secondary" type="button" data-audience-sync="/api/admin/users/${identity}/audience/sync/${p}">Preview ${p==='emby'?'Emby':'Jellyfin'}</button>`).join('')}</section>`);
  }
}
async function saveContentPolicy(form){
  const body={age:form.elements.age.value===''?null:Number(form.elements.age.value),movieRating:form.elements.movieRating.value||null,tvRating:form.elements.tvRating.value||null,matureSources:form.elements.matureSources.checked,allowedKinds:[...form.querySelectorAll('input[name=kind]:checked')].map(input=>input.value)};
  const button=form.querySelector('button[type=submit]');button.disabled=true;
  try{const grants=readerSettings.collectPolicy(form);if(grants)body.readerLibraries=grants;}catch(error){toast(error.message);button.disabled=false;return;}
  try{const result=await api('/api/admin/users/'+form.dataset.user+'/content-policy',{method:'POST',body});if(Number(form.dataset.user)===state.user.id){state.contentPolicy=result.contentPolicy;renderNavigation();}$('#detail-dialog').close();toast(result.message);render();}catch(error){toast(error.message);button.disabled=false;}
}
function audienceText(value){
  if(!value)return '';
  const maturity={safe:'Provider category: Safe',suggestive:'Suggestive classification',adult:'Mature content'};
  const evidence=[value.certification?`${value.certification} (${value.ratingRegion||'US'}${value.ratingSource?' · '+value.ratingSource:''})`:'',
    maturity[value.sourceMaturity]?`${maturity[value.sourceMaturity]} (${value.sourceMaturityProvider||'Source'})`:'',
    Number.isInteger(value.minimumAge)?`Reviewed for ages ${value.minimumAge}+`:''].filter(Boolean);
  return evidence.join(' · ')||'Not rated or reviewed';
}
async function editTitleAudience(identity){
  const version=beginDialog({push:true}),content=$('#detail-content');
  content.innerHTML='<section class="content-editor"><p role="status">Checking audience information…</p></section>';
  try{
    const value=await api('/api/admin/catalog/'+identity+'/audience');
    if(version!==dialogVersion||!$('#detail-dialog').open)return;
    const item=state.cards.get(identity),video=['movie','tv','anime'].includes(item?.kind);
    content.innerHTML=`<section class="content-editor"><button class="close-dialog" data-close aria-label="Close audience review">${icon('close')}</button><h2>Audience rating</h2><p>${escape(audienceText(value))}</p>${value.comicInfoRatings?.length?`<p class="subtle">Local ComicInfo labels for review · ${escape(value.comicInfoRatings.join(' · '))}</p>`:''}<p class="subtle">${video?'The reviewed age can make Stories on Hand more restrictive. It does not replace the official rating or change parental controls in another app.':'Source classifications are not precise age ratings. Restricted profiles need an administrator review.'}</p><form id="audience-form" data-identity="${identity}"><label>Reviewed minimum age<input name="minimumAge" type="number" min="0" max="21" value="${value.titleMinimumAge??''}" placeholder="No local review"></label>${!video&&item?.seriesRef?'<label class="inline-check"><input type="checkbox" name="series">Apply to this verified book series</label>':''}<div class="dialog-actions"><button class="primary" type="submit">Save audience review</button></div></form>${video&&value.certification?`<section class="audience-handoff"><h3>Share the official rating</h3><p class="subtle">This does not send the local age review or change a server account.</p>${value.plexConnected?`<button class="secondary" type="button" data-audience-sync="/api/admin/catalog/${identity}/audience/sync/plex">Preview Plex handoff</button>`:''} <a class="secondary" href="/api/admin/catalog/${identity}/audience/nfo" download>Download Jellyfin rating metadata</a></section>`:''}</section>`;
  }catch(error){if(version===dialogVersion)content.innerHTML='<section class="content-editor"><p class="subtle">'+escape(error.message)+'</p></section>';}
}

async function previewAudienceSync(path){
  if(!/^\/api\/admin\/(?:catalog|users)\/\d+\/audience\/sync\/(?:plex|jellyfin|emby)$/.test(path))return;
  const version=beginDialog({push:true}),content=$('#detail-content');
  content.innerHTML='<section class="content-editor"><p role="status">Checking the connected server…</p></section>';
  try{
    const preview=await api(path),change=preview.changes;
    if(version!==dialogVersion||!$('#detail-dialog').open)return;
    const summary='rating' in change
      ? `Title rating · ${change.currentRating||'Not rated'} → ${change.rating}`
      : `Server rating ceiling · ${change.currentCeiling??'No ceiling'} → ${change.ceiling}. Block unrated · ${change.blockUnrated.join(', ')}`;
    const scope='rating' in change?'This affects the title on that server, not any account settings.':'This ceiling may hide more than the separate Stories on Hand caps. Local audience reviews, category rules and other permissions stay separate.';
    content.innerHTML=`<section class="content-editor"><button class="close-dialog" data-close aria-label="Close handoff">${icon('close')}</button><h2>${escape(preview.server)} audience handoff</h2><p>${escape(summary)}</p><p class="subtle">${scope}</p>${change.alreadyApplied?'<p>Already matches. Nothing needs to be sent.</p>':'<button type="button" class="primary" data-apply-audience>Confirm and send</button>'}<p data-audience-result role="status"></p></section>`;
    const apply=content.querySelector('[data-apply-audience]');
    if(apply)apply.addEventListener('click',async()=>{
      apply.disabled=true;
      try{
        const result=await api(path,{method:'POST',body:{preview:preview.preview}});
        if(version===dialogVersion)content.querySelector('[data-audience-result]').textContent=result.message;
      }catch(error){if(version===dialogVersion)content.querySelector('[data-audience-result]').textContent=error.message;}
    });
  }catch(error){
    if(version===dialogVersion&&$('#detail-dialog').open)content.innerHTML=`<section class="content-editor"><button class="close-dialog" data-close aria-label="Close handoff">${icon('close')}</button><h2>Handoff unavailable</h2><p>${escape(error.message)}</p></section>`;
  }
}

function reviewUsers(ids){
  const users=state.directoryData.items.filter(user=>ids.includes(user.id));
  const target=users.find(user=>user.id===1)||users[0];const others=users.filter(user=>user.id!==target.id);
  const all=state.directoryData.items.filter(user=>user.id!==target.id&&user.id!==1);
  $('#detail-content').innerHTML=`<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Cancel linking">${icon('close')}</button><div class="eyebrow">ADMINISTRATION</div><h2>Link sign-ins for the same person</h2><p>Keep <strong>${escape(target.display_name)}</strong> as the primary Stories on Hand profile.</p><label class="merge-label">Account to link<select id="merge-source">${all.map(user=>`<option value="${user.id}" ${others.some(other=>other.id===user.id)?'selected':''}>${escape(user.display_name)} · ${user.accounts.map(account=>account.provider).join(', ')}</option>`).join('')}</select></label><p class="subtle">Both sign-ins will share their private requests, feedback and settings. Only link accounts you know belong to this person. Existing library files and server passwords stay unchanged. The primary profile keeps its current permissions.</p><div class="dialog-actions"><button class="secondary" data-close>Keep separate</button><button class="primary" data-merge-target="${target.id}">Confirm and link</button></div></section>`;
  $('#detail-dialog').showModal();
}

function editAccess(identity){
  const user=state.directoryData.items.find(item=>item.id===identity);if(!user)return;
  beginDialog({push:true});$('#detail-content').innerHTML=`<section class="issue-dialog"><button class="close-dialog" data-close aria-label="Close account access">${icon('close')}</button><span class="eyebrow">Administration</span><h2>${escape(user.display_name)}</h2><form id="account-access-form" data-identity="${identity}"><label class="inline-check"><input type="checkbox" name="isAdmin" ${user.is_admin?'checked':''}>Stories on Hand administrator</label><p class="subtle">Administrators can manage users, private requests, settings and library connections.</p><label class="inline-check"><input type="checkbox" name="canRequest" ${user.can_request?'checked':''}>Allow requests</label><label class="inline-check"><input type="checkbox" name="disabled" ${user.disabled?'checked':''}>Disable this Stories on Hand account</label><p class="subtle">Server accounts, passwords, request history and library files are kept. Changes take effect on the next request.</p><button class="primary" type="submit">Save access</button></form></section>`;
}

/* Settings has five sections; the 30 views are grouped, never a flat list. */
function settingsSections(){
  const sections=[
    ['Account',[
      ['account','Account & preferences','settings','Sign-ins, language and recommendations.'],
      ['notification-settings','Notifications','requests','Choose the updates you receive.'],
      ['users','Users & access','shield','Members, linked accounts and permissions.'],
      ['api-keys','API keys','shield','Keys for integrations and the /api/v1 API.'],
      ['webhooks','Inbound webhooks','requests','Trigger actions from Plex or other tools.']]],
    ['Library',[
      ['libraries','Library folders','library','Destinations, imports and folder overrides.'],
      ['library-maintenance','Library maintenance','library','Unmapped files and reviewed bulk renames.'],
      ['audiobooks','Audiobooks','audiobook','Connect and sync audiobook libraries.'],
      ['recycle-bin','Recycle bin','library','Restore files or choose deletion retention.'],
      ['backups','Backups','cloud','Schedules, location and retention for application backups.'],
      ['migration','Import from Seerr','requests','Bring over existing request history.'],
      ['arr-migration','Import from Sonarr / Radarr','requests','Compare naming, lists and quality profiles before applying.']]],
    ['Downloads & Indexers',[
      ['server','Connections','cloud','Services, download clients, media servers and subtitle providers.'],
      ['indexers','Indexers','cloud','Add, edit, test and delete Newznab/Torznab indexers.'],
      ['downloads','Download automation','requests','Queue, routing, waiting periods and release monitoring.'],
      ['lists','Import lists','requests','Monitor lists and turn new entries into requests.'],
      ['automation','Automation & monitoring','requests','Policies, exclusions and bulk grabs.']]],
    ['Quality & Profiles',[
      ['profiles','Quality profiles','movie','Formats, sizes and quality preferences.'],
      ['metadata-profiles','Metadata profiles','book','Rules that gate which titles can be added.'],
      ['metadata-tools','Metadata & sidecars','book','Import metadata, Calibre and sidecar writes.'],
      ['subtitles','Subtitles','tv','Languages, providers and automatic subtitles.'],
      ['subtitle-tools','Subtitle processing','tv','Output layout, captcha, hooks and translation.'],
      ['policies','Request policies','shield','Approvals and request limits.'],
      ['blocklist','Blocklists & release history','shield','Review grabs and manage blocked releases or titles.'],
      ['tags','Tags','requests','Label requests and filter your lists.']]],
    ['System',[
      ['instance','Instance & diagnostics','settings','Media types, general settings and recent errors.'],
      ['activity','Activity & maintenance','settings','Jobs, maintenance and troubleshooting.'],
      ['notifications-admin','Administrator alerts','requests','Delivery settings for server alerts.'],
      ['updates','Version & updates','cloud','Installed version, update status and changes.'],
      ['setup','Setup guide','cloud','Walk through the first-run configuration.']]],
  ];
  if(state.user?.admin)return sections;
  return sections.slice(0,1);
}
function settingsTabs() {
  const groups=settingsSections();
  const links=sections=>sections.map(([view,title,glyph])=>`<a href="${navHref(view)}" data-nav="${view}" class="${state.view===view?'active':''}" ${state.view===view?'aria-current="page"':''}>${icon(glyph)}<span>${escape(title)}</span></a>`).join('');
  return `<nav class="settings-menu" aria-label="Settings"><div class="settings-menu-title">Settings</div><button class="settings-menu-toggle" type="button" aria-expanded="false" aria-controls="settings-sections">${icon('settings')}<span>Browse settings</span><span class="settings-chevron" aria-hidden="true">⌄</span></button><label class="settings-filter">${icon('search')}<input id="settings-filter" type="search" placeholder="Search settings" aria-label="Search settings" autocomplete="off"></label><nav id="settings-sections" aria-label="Settings sections"><a class="settings-overview-link ${state.view==='settings'?'active':''}" href="/settings" data-nav="settings" ${state.view==='settings'?'aria-current="page"':''}>${icon('settings')}<span>Overview</span></a>${groups.map(([name,sections])=>`<div class="settings-nav-group" data-settings-group="${escape(name)}"><p class="settings-nav-title">${escape(name)}</p><div>${links(sections)}</div></div>`).join('')}</nav></nav>`;
}
function settingsPage(title,description,body) {
  const admin=!['settings','account','notification-settings','updates'].includes(state.view);
  return `<section class="settings-workspace"><div class="settings-breadcrumb"><a href="/settings" data-nav="settings">Settings</a>${state.view!=='settings'?'<span aria-hidden="true">/</span><span>'+escape(title)+'</span>':''}</div><div class="settings-layout">${settingsTabs()}<div class="settings-body"><header class="settings-heading"><div><h1>${escape(title)}</h1><p>${escape(description)}</p></div>${admin?'<span class="admin-scope">'+icon('shield')+'Admin only</span>':''}${state.view==='settings'?'':`<button class="help-context-button" type="button" data-help-context aria-label="Help with these settings">${icon('help')}<span>Help</span></button>`}</header>${body}<footer class="settings-release" data-app-version>${escape(appVersionText())}</footer></div></div></section>`;
}
function settingsOverview(main){
  const groups=settingsSections();
  const descriptions={'Account':'Your sign-ins, access and integrations.','Library':'Folders, imports, retention and migration.','Downloads & Indexers':'How requests reach services and become files.','Quality & Profiles':'Formats, rules and size limits for video and reading.','System':'Diagnostics, updates, alerts and maintenance.'};
  const row=([view,title,glyph,description])=>`<a href="${navHref(view)}" data-nav="${view}" class="settings-row hx-srow" data-settings-label="${escape((title+' '+description).toLowerCase())}"><span class="settings-row-copy hx-srow-label"><strong>${escape(title)}</strong><small>${escape(description)}</small></span><span class="settings-row-meta hx-srow-value"><b class="settings-row-state" data-setting-value="${view}"></b><span class="settings-row-action hx-edit">Edit</span></span></a>`;
  const sections=groups.map(([name,items])=>
    `<section class="hx-sgroup" aria-labelledby="hx-sgroup-${escape(name.toLowerCase().replace(/[^a-z]+/g,'-'))}"><header class="hx-sgroup-head"><h2 id="hx-sgroup-${escape(name.toLowerCase().replace(/[^a-z]+/g,'-'))}">${escape(name)}</h2><span>${escape(descriptions[name]||'')}</span></header><div class="settings-rows hx-srows">${items.map(row).join('')}</div></section>`).join('');
  main.innerHTML=settingsPage('Settings',state.user?.admin?'Five sections. Search or choose a section.':'Manage your account and preferences.',`<div class="settings-overview v2-overview hx-settings">${sections}</div>`);
}
document.addEventListener('input',event=>{if(event.target.id==='settings-filter')filterSettingsMenu(event.target.value);});
function filterSettingsMenu(value){
  const query=String(value||'').trim().toLowerCase();
  document.querySelectorAll('.settings-menu .settings-nav-group').forEach(group=>{
    let hits=0;
    group.querySelectorAll('a[data-nav]').forEach(link=>{
      const match=!query||link.textContent.toLowerCase().includes(query);
      link.hidden=!match;
      if(match)hits++;
    });
    group.hidden=!!query&&!hits;
  });
  const overview=document.querySelector('.v2-overview');
  if(overview){
    let visible=0;
    overview.querySelectorAll('.hx-sgroup').forEach(group=>{
      let groupHits=0;
      group.querySelectorAll('.settings-row').forEach(row=>{
        const match=!query||(row.dataset.settingsLabel||row.textContent.toLowerCase()).includes(query);
        row.hidden=!match;
        if(match)groupHits++;
      });
      group.hidden=!!query&&!groupHits;
      if(match)visible+=groupHits;
    });
    let empty=overview.querySelector('.settings-row-empty');
    if(query&&!visible){
      if(!empty){empty=document.createElement('div');empty.className='settings-row-empty';empty.textContent='No settings match “'+query+'”. Try a different word.';overview.append(empty);}
    }else if(empty){empty.remove();}
  }
}

async function loadSettingsValues(main,id){
  try {
    const data=await api('/api/admin/settings/overview');
    if(id!==state.renderId || state.view!=='settings')return;
    const values={libraries:data.libraryImports?'Imports enabled':'Scan only',
      server:data.configuredServices+' configured',
      'recycle-bin':data.retentionDays===0?'Delete immediately':data.retentionDays+(data.retentionDays===1?' day':' days')};
    main.querySelectorAll('[data-setting-value]').forEach(node=>{node.textContent=values[node.dataset.settingValue];});
  } catch {
    if(id===state.renderId && state.view==='settings')main.querySelectorAll('[data-setting-value]').forEach(node=>{node.textContent='Unavailable';});
  }
}

let recycleGeneration=0;
async function recycleSettings(main,id,offset=0){
  const generation=++recycleGeneration,epoch=state.authEpoch,user=state.user?.id,current=()=>generation===recycleGeneration&&id===state.renderId&&epoch===state.authEpoch&&user===state.user?.id&&state.view==='recycle-bin';
  main.innerHTML=settingsPage('Recycle bin','Recover library files and control how long deleted files are kept.','<div id="recycle-content" aria-live="polite"><p class="subtle">Loading retained files…</p></div>');
  try{
    const data=await api('/api/admin/library/recycle-bin?offset='+offset);
    if(!current())return;
    state.recycleItems=new Map(data.items.map(item=>[item.id,item]));
    $('#recycle-content').innerHTML=`<section class="setup-panel"><div class="panel-heading"><h2>Deletion retention</h2></div><form id="recycle-policy-form" class="panel-body"><label>Keep deleted library files<select name="retentionDays">${Array.from({length:31},(_,days)=>`<option value="${days}" ${data.retentionDays===days?'selected':''}>${days===0?'Delete immediately (no restore)':days+' '+(days===1?'day':'days')}</option>`).join('')}</select></label><p class="subtle">Applies to all library removals. Shortening retention also expires older files already here. Background cleanup permanently deletes expired files; restore is available until they are deleted.</p><label class="inline-check"><input type="checkbox" name="confirmed" required>I understand that expired files are permanently deleted.</label><button class="primary" type="submit">Save retention</button><p id="recycle-policy-status" class="subtle" role="status"></p></form></section><section class="setup-panel"><div class="panel-heading"><h2>Retained files</h2><button type="button" class="secondary" data-recycle-page="${offset}">Refresh</button></div><div class="panel-body">${data.items.length?data.items.map(item=>`<article class="recycle-item"><div><h3>${escape(item.title)}</h3><p class="subtle">${Number(item.fileCount)} files · ${(item.bytes/1024**3).toFixed(2)} GiB · ${escape(item.state==='recycled'?'Ready to restore':item.state==='review'?'Interrupted removal — review and restore':item.state==='purging'?'Permanent cleanup in progress':'Operation interrupted')}</p><p class="subtle">Deleted ${escape(new Date(item.deletedAt*1000).toLocaleString())}<br>Expires ${escape(new Date(item.expiresAt*1000).toLocaleString())}</p></div><div class="dialog-actions"><button type="button" class="secondary" data-recycle-id="${escape(item.id)}" data-recycle-action="restore" ${item.state==='purging'?'disabled':''}>Restore</button><button type="button" class="secondary danger-text" data-recycle-id="${escape(item.id)}" data-recycle-action="purge" ${!['recycled','purging'].includes(item.state)?'disabled':''}>Delete permanently</button></div></article>`).join(''):'<p class="subtle">The recycle bin is empty. Downloads, recommendations and request history are kept separately.</p>'}${offset||data.hasMore?`<div class="dialog-actions"><button type="button" class="secondary" data-recycle-page="${Math.max(0,offset-50)}" ${offset?'':'disabled'}>Previous</button><button type="button" class="secondary" data-recycle-page="${offset+50}" ${data.hasMore?'':'disabled'}>Next</button></div>`:''}</div></section>`;
  }catch(error){if(current())sectionError($('#recycle-content'),error);}
}

document.addEventListener('click',event=>{
  const page=event.target.closest('[data-recycle-page]');
  if(page){recycleSettings($('#main'),state.renderId,Number(page.dataset.recyclePage));return;}
  const button=event.target.closest('[data-recycle-action]');if(!button)return;
  const item=state.recycleItems?.get(button.dataset.recycleId);if(!item)return;
  const purge=button.dataset.recycleAction==='purge';beginDialog({push:true});
  $('#detail-content').innerHTML=`<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Close confirmation">${icon('close')}</button><h2>${purge?'Permanently delete':'Restore'} ${escape(item.title)}</h2><p>${purge?'This permanently deletes only these retained files. They cannot be restored afterwards.':'Files return to their original library folders. Existing filenames are never overwritten. Restore does not resume acquisition.'}</p><form id="recycle-action-form" data-identity="${escape(item.id)}" data-operation="${purge?'purge':'restore'}" data-title="${escape(item.title)}"><label>Type the title to confirm<input name="confirmation" autocomplete="off" required></label><div class="dialog-actions"><button type="button" class="secondary" data-dialog-back>Cancel</button><button type="submit" class="${purge?'danger':'primary'}">${purge?'Delete permanently':'Restore files'}</button></div><p class="subtle" role="status" id="recycle-action-status"></p></form></section>`;
});

document.addEventListener('submit',async event=>{
  const form=event.target;if(!form.matches('#recycle-policy-form,#recycle-action-form'))return;
  const epoch=state.authEpoch,user=state.user?.id,renderId=state.renderId,version=dialogVersion;
  const current=()=>epoch===state.authEpoch&&user===state.user?.id&&renderId===state.renderId&&form.isConnected&&(form.id==='recycle-policy-form'||version===dialogVersion&&$('#detail-dialog').open);
  event.preventDefault();const button=form.querySelector('[type="submit"]');button.disabled=true;
  const status=form.querySelector('[role="status"]');
  try{
    if(form.id==='recycle-policy-form'){
      const result=await api('/api/admin/library/recycle-bin/policy',{method:'POST',body:{retentionDays:Number(form.elements.retentionDays.value)}});
      if(!current())return;
      toast(result.message);await recycleSettings($('#main'),renderId);
    }else{
      if(form.elements.confirmation.value!==form.dataset.title)throw new Error('Type the title exactly to confirm.');
      const result=await api('/api/admin/library/recycle-bin/'+form.dataset.identity+'/'+form.dataset.operation,{method:'POST',body:{confirmation:form.elements.confirmation.value}});
      if(!current())return;
      status.textContent='Checking retained files in the background…';
      let task;
      do{
        await new Promise(resolve=>setTimeout(resolve,750));
        if(!current())return;
        task=await api('/api/admin/library/operations/'+result.taskId);
        if(!current())return;
      }while(['queued','running'].includes(task.state));
      status.textContent=task.result.message||'Review the current recycle-bin status.';
      if(task.state==='complete'){toast(status.textContent);if(state.view==='recycle-bin')await recycleSettings($('#main'),renderId);}
    }
  }catch(error){if(current())status.textContent=error.message;}finally{if(current())button.disabled=false;}
});

async function personalSettings(main,id) {
  main.innerHTML=settingsPage('Your account','Your sign-ins and personal discovery preferences.','<div id="personal-settings"><p class="subtle">Loading your preferences…</p></div>');
  try {
    const [preferences,signins]=await Promise.all([api('/api/preferences'),api('/api/account/sign-ins')]);
    if(id!==state.renderId)return;
    $('#personal-settings').innerHTML=`<section class="setup-panel account-summary"><div class="panel-body"><div class="account-identity"><span class="user-avatar">${escape(state.user.name.slice(0,1).toUpperCase())}</span><div><strong>${escape(state.user.name)}</strong><span class="account-caption">${state.user.admin?'Administrator':'Member'}</span></div></div>${signins.items.length?`<div class="personal-signins" aria-label="Linked sign-ins">${signins.items.map(account=>`<img src="/assets/providers/${account.provider}.svg" alt="${account.provider}" width="68" height="24" title="${escape(account.name||account.provider)}">`).join('')}</div>`:''}</div></section>
    <section class="setup-panel"><div class="panel-heading"><div><h2>Language & recommendations</h2></div></div><form id="preferences-form" class="panel-body"><label class="request-language-label">Request language<select name="preferredLanguage" aria-label="Request language"><option value="auto">Browser language (automatic)</option>${Object.entries(preferences.languages||{en:"English"}).map(([code,name])=>`<option value="${escape(code)}" ${preferences.preferredLanguage===code?"selected":""}>${escape(name)}</option>`).join('')}</select></label><label class="request-language-label">Foreign movies & shows<select name="foreignAudio" aria-label="Foreign movies & shows"><option value="dual" ${(preferences.foreignAudio||"dual")==="dual"?"selected":""}>Original + my language audio when available</option><option value="original" ${preferences.foreignAudio==="original"?"selected":""}>Original audio with my subtitles</option><option value="dubbed" ${preferences.foreignAudio==="dubbed"?"selected":""}>Prefer audio in my language</option></select><small>Subtitles use your request language. If dual audio is unavailable, original audio with matching subtitles remains the fallback.</small></label><label class="request-language-label">Explore original language<select name="discoveryLanguage"><option value="">Any language</option>${Object.entries(preferences.languages||{}).map(([code,name])=>`<option value="${escape(code)}" ${preferences.discoveryLanguage===code?'selected':''}>${escape(name)}</option>`).join('')}</select></label><label class="request-language-label">Streaming country<input name="discoveryRegion" value="${escape(preferences.discoveryRegion||'US')}" pattern="[a-zA-Z]{2}" maxlength="2" required><small>Two-letter country code used for Explore and Where to watch.</small></label><label class="toggle-row"><span><strong>Personal recommendations</strong><small>Use your requests and feedback.</small></span><input type="checkbox" name="recommendationsEnabled" ${preferences.recommendationsEnabled?'checked':''}></label><label class="toggle-row"><span><strong>Hide titles you’ve already requested</strong><small>Leave requested titles out of discovery.</small></span><input type="checkbox" name="hideRequested" ${preferences.hideRequested?'checked':''}></label><button class="primary" type="submit">Save preferences</button></form></section><p class="settings-note"><a class="soh-brand soh-brand-small" href="/" aria-label="Stories on Hand home"><img src="/brand-assets/stories-mark.png" alt="" width="24" height="16"><span>Stories on Hand</span></a> · AGPL-3.0-only · <a href="/license" target="_blank" rel="noopener">License & no-warranty terms</a> · <a href="/disclaimer" target="_blank" rel="noopener">Legal & responsible use</a> · <a href="/api/source">Source for this build</a></p>`;
    $('#personal-settings > .settings-note').insertAdjacentHTML('beforebegin','<section id="own-reader-accounts" class="setup-panel" hidden></section>');
    $('#personal-settings > .settings-note').insertAdjacentHTML('beforebegin','<section id="plex-watchlist-settings" class="setup-panel"></section>');
    if(!state.demo&&availableKinds().includes('book'))$('#personal-settings > .settings-note').insertAdjacentHTML('beforebegin','<section id="reading-devices" class="setup-panel"></section>');
    await Promise.all([readerSettings.own($('#own-reader-accounts'),id),plexWatchlistSettings($('#plex-watchlist-settings'),id),readingDevices($('#reading-devices'),id)]);
  } catch(error) {if(id===state.renderId)sectionError($('#personal-settings'),error);}
}

async function readingDevices(panel,id,created=null) {
  if(!panel)return;
  try{
    const data=await api('/api/account/reading-devices');
    if(id!==state.renderId||!panel.isConnected)return;
    panel.innerHTML=`<div class="panel-heading"><h2>Phone reading apps</h2></div><div class="panel-body reading-devices"><p>Use this OPDS catalog in a compatible reader to browse and download matched EPUB, PDF and CBZ files. Available formats depend on the reader. Reading position in another app is not synced.</p>${data.enabled?`<label>Catalog address<input readonly value="${escape(data.url)}"></label><form><label>Device name<input name="label" maxlength="64" placeholder="My phone" required></label><button class="secondary" type="submit">Create device sign-in</button></form>`:'<p class="subtle">Open Stories on Hand at its HTTPS address to add a device.</p>'}${created?`<div class="book-device-key"><strong>Enter these details in your reader</strong><p>Keep them private. The password is shown once and expires in 90 days.</p><label>Device username<input readonly autocomplete="off" value="${escape(created.username)}"></label><label>Device password<input readonly autocomplete="off" value="${escape(created.password)}"></label><button class="text-button" type="button" data-dismiss-device>Hide sign-in details</button></div>`:''}<ul>${data.items.map(device=>`<li><span>${escape(device.label)}</span><button type="button" class="text-button" data-revoke-device="${escape(device.id)}">Disconnect</button></li>`).join('')}</ul></div>`;
    panel.querySelector('form')?.addEventListener('submit',async (event)=>{
      event.preventDefault();
      const form=event.currentTarget, button=form.querySelector('button');
      button.disabled=true;
      try{const credential=await api('/api/account/reading-devices',{method:'POST',body:{label:form.elements.label.value}});await readingDevices(panel,id,credential);}
      catch(error){if(id===state.renderId&&panel.isConnected)toast(error.message);}
      finally{button.disabled=false;}
    });
    panel.querySelector('[data-dismiss-device]')?.addEventListener('click',()=>panel.querySelector('.book-device-key')?.remove());
    for(const button of panel.querySelectorAll('[data-revoke-device]'))button.addEventListener('click',async ()=>{
      const device=button.dataset.revokeDevice;
      if(!window.confirm('Disconnect this reading app? It will need a new device sign-in to reconnect.'))return;
      button.disabled=true;
      try{await api('/api/account/reading-devices',{method:'DELETE',body:{id:device}});await readingDevices(panel,id);}
      catch(error){if(id===state.renderId&&panel.isConnected)toast(error.message);}
      finally{button.disabled=false;}
    });
  }catch(error){
    if(id===state.renderId&&panel.isConnected)panel.innerHTML='<div class="panel-body"><p class="subtle">'+escape(error.message)+'</p></div>';
  }
}

function profileOptions(kind, selected, inherit=false) {
  if(!['movie','tv','anime'].includes(kind))return '<option value="">Original format</option>';
  const data=state.profileData;
  const current=data.profiles.find(profile=>profile.id===data.defaults[kind]);
  return (inherit?`<option value="">Use ${escape(labels[kind])} default${current?' · '+escape(current.name):''}</option>`:'')+
    data.profiles.filter(profile=>profile.mediaTypes.includes(kind)&&(!profile.definition?.arrMigration||profile.definition.acquisitionReady)).map(profile=>`<option value="${profile.id}" ${profile.id===selected?'selected':''}>${escape(profile.name)}</option>`).join('');
}
function profileSummary(kind){
  const p=state.profileData.profiles.find(row=>row.id===state.profileData.defaults[kind]);if(!p)return 'Choose a profile';
  const d=p.definition;
  if(d.source){
    if(!d.acquisitionReady)return 'Draft · review and activate before downloading';
    return d.profile.items.filter(row=>row.allowed).slice(0,2).map(row=>row.name).join(' / ')+' · '+Number(d.maxSizeGB)+' GB maximum';
  }
  return (d.preferredResolution===2160?'4K':Number(d.preferredResolution)+'p')+' preferred'+(d.targetSizeGB?' · '+Number(d.targetSizeGB.at(-1))+' GB maximum':d.allowedResolutions?' · '+d.allowedResolutions.filter(n=>n!==d.preferredResolution).map(n=>n+'p').join(' / ')+' fallback':'');
}

async function qualityProfiles(main,id) {
  main.innerHTML=settingsPage('Quality profiles','Choose quality, formats and size preferences for watching and reading.',notice()+'<div id="profile-content"><p class="subtle">Loading profiles…</p></div>');
  try {
    const [data,formatsData,releaseData,qualityData,graceData,scopeData]=await Promise.all([
      api('/api/admin/profiles'),api('/api/admin/custom-formats'),
      api('/api/admin/release-profiles').catch(()=>({profiles:[]})),
      api('/api/admin/quality-definitions').catch(()=>({definitions:[]})),
      api('/api/admin/release-grace-hours').catch(()=>({hours:0})),
      api('/api/admin/tag-scopes').catch(()=>({releaseDelays:[]})),
    ]);
    if(id!==state.renderId)return;state.profileData=data;state.customFormats=formatsData.formats||[];
    state.releaseProfiles=releaseData.profiles||[];state.qualityDefinitions=qualityData.definitions||[];
    state.releaseGrace=Number(graceData.hours??graceData.graceHours??0);state.tagDelays=scopeData.releaseDelays||[];
    $('#profile-content').innerHTML=`<section class="setup-panel"><div class="panel-heading"><div><h2>Your defaults</h2><p>These apply to new searches. Changes save automatically. Existing files are kept.</p></div></div><div class="panel-body default-grid">${['movie','tv','anime'].map(kind=>`<label>${labels[kind]}<span class="profile-help">${escape(profileSummary(kind))}</span><select data-default-profile="${kind}" aria-label="${labels[kind]} default profile">${profileOptions(kind,data.defaults[kind])}</select></label>`).join('')}</div></section>
      <section class="setup-panel"><div class="panel-heading"><div><h2>Books & audiobooks</h2><p>Match the work and language first, then prefer your chosen format. Existing files are kept. Series catalogs are checked every six hours while requests are enabled.</p></div></div><div class="panel-body default-grid">${Object.entries(data.reading||{}).map(([kind,p])=>`<form data-reading-profile="${kind}"><h3>${labels[kind]}</h3><label>Preferred format<select name="format">${(kind==='book'?['epub','pdf']:['m4b','mp3','flac']).map(f=>`<option value="${f}" ${p.formats[0]===f?'selected':''}>${f.toUpperCase()}</option>`).join('')}</select></label><label>Maximum size (GB)<input name="maximumGB" type="number" min="0.01" max="32" step="0.01" value="${Number(p.maximumGB)}" required></label>${kind==='audiobook'?`<label>Recording<select name="production">${[['standard','Standard narration'],['dramatized','Dramatized / full cast'],['any','Either recording type']].map(([v,t])=>`<option value="${v}" ${p.production===v?'selected':''}>${t}</option>`).join('')}</select></label><label class="reading-check"><input name="abridged" type="checkbox" ${p.allowAbridged?'checked':''}> Allow abridged recordings</label><label class="reading-check"><input name="convertM4b" type="checkbox" ${p.convertM4b?'checked':''}> Combine verified MP3 or FLAC parts into M4B when that is the preferred format</label><p class="profile-help">Off by default. Conversion keeps the source and uses one encoder thread. Multiple parts need clear track numbers.</p>`:'<p class="profile-help">EPUB preferred by default; PDF remains a fallback.</p>'}<button class="secondary" type="submit">Save ${kind==='book'?'books':'audiobooks'}</button></form>`).join('')}</div></section>
      <section class="setup-panel video-profile-section"><div class="panel-heading"><h2>Your video profiles</h2><button class="secondary" id="browse-guides">Browse TRaSH Guides</button></div>
      <div class="profile-grid">${data.profiles.map(profile=>`<article class="profile-card"><div class="eyebrow">${profile.mediaTypes.map(kind=>labels[kind]).join(' · ')}</div><h3>${escape(profile.name)}</h3><p>${escape(profile.description)}</p><div class="profile-card-footer"><span class="subtle">${profile.definition.arrMigration?(profile.definition.acquisitionReady?'Imported profile · available':'Imported profile · review only'):profile.definition.source?(profile.definition.acquisitionReady?'Imported guide · active':'Imported guide · draft'):'Stories on Hand preference'}</span><button class="text-button" data-own-profile="${profile.id}">View profile</button></div></article>`).join('')}</div>
      </section>${customFormatsPanel()}${decisioningPanel()}<div id="profilarr-mount"></div><section id="guide-catalog" class="guide-catalog setup-panel" hidden><div class="section-heading"><h2>TRaSH Guides catalog</h2></div><p class="subtle">Official profiles, available offline. Review quality, scores and file limits before activating.</p><div id="guide-catalog-content"></div></section>
      <p class="subtle">Want a different profile for one folder? Set an override under <a href="/settings/libraries" data-nav="libraries">Libraries</a>. Folders without an override follow your defaults above.</p>`;
    if(window.ProfilarrUI)window.ProfilarrUI.mount(document.getElementById('profilarr-mount'));
  } catch(error) {if(id===state.renderId)sectionError($('#profile-content'),error);}
}

function profileSizeMarkup(estimate){
  if(!estimate?.items?.length)return '<p class="profile-size-note">Size estimate unavailable for this profile.</p>';
  return '<div class="profile-size-estimates">'+estimate.items.map(row=>`<div><strong>~${Number(row.minimumGB).toLocaleString(undefined,{maximumFractionDigits:1})}–${Number(row.maximumGB).toLocaleString(undefined,{maximumFractionDigits:1})} GB</strong><span>${escape(row.label)}${row.minutes?' · '+row.minutes+' min':''}</span></div>`).join('')+'</div><p class="profile-size-note">'+escape(estimate.note)+'</p>';
}
function renderGuideCatalog() {
  const profiles=state.guides.profiles.filter(profile=>state.guideFilter==='all'||profile.application===state.guideFilter);
  $('#guide-catalog-content').innerHTML=`<div class="chips">${[['all','All profiles'],['radarr','Movies'],['sonarr','TV & anime']].map(([value,label])=>`<button class="chip ${value===state.guideFilter?'active':''}" data-guide-filter="${value}">${label}</button>`).join('')}</div><div class="profile-grid">${profiles.map(profile=>`<article class="profile-card"><div class="eyebrow">${profile.application==='radarr'?'MOVIES':'TV & ANIME'}</div><h3>${escape(profile.name)}</h3><p>${escape(profile.description)}</p>${profileSizeMarkup(profile.sizeEstimate)}<div class="quality-list">${(profile.qualities||[]).slice(0,4).map(value=>`<span class="quality-badge">${escape(value)}</span>`).join('')}</div><div class="profile-card-footer"><span class="subtle">${profile.formatCount||0} custom formats</span><button class="text-button" data-guide-profile="${escape(profile.path)}" ${profile.available?'':'disabled'}>View profile</button></div></article>`).join('')}</div>`;
}

document.addEventListener('submit',event=>{if(event.target.id==='guide-profile-form')event.preventDefault();});
document.addEventListener('input',event=>{
  const form=event.target.closest('#guide-profile-form');if(!form||!state.guideReview)return;
  state.guideReview.needsReview=true;form.querySelector('[data-import-profile]').disabled=true;$('#guide-review-needed').hidden=false;
});
document.addEventListener('click',event=>{
  if(!event.target.closest('[data-guide-zero]')||!state.guideReview)return;
  const form=$('#guide-profile-form');
  for(const row of state.guideReview.customFormats)if(row.guideScore===null&&form.elements['score-'+row.id].value==='')form.elements['score-'+row.id].value='0';
  state.guideReview.needsReview=true;form.querySelector('[data-import-profile]').disabled=true;$('#guide-review-needed').hidden=false;
});
function guideReviewValues(){
  const form=$('#guide-profile-form'),scores={};
  for(const row of state.guideReview.customFormats){
    const input=form.elements['score-'+row.id];if(input.value==='')continue;
    const value=Number(input.value);if(!Number.isInteger(value)||Math.abs(value)>1000000)throw new Error('Use whole-number scores between −1,000,000 and 1,000,000.');
    if(value!==row.guideScore)scores[row.id]=value;
  }
  return {maxSizeGB:Number(form.elements.maxSizeGB.value),scores};
}
async function showGuideProfile(path,options={}) {
  const dialog=$('#detail-dialog'),version=beginDialog({reset:true});
  $('#detail-content').innerHTML='<div class="profile-dialog"><p class="subtle">Loading the official profile…</p></div>';
  try {
    const result=await api('/api/admin/guides/preview',{method:'POST',body:{path,revision:state.guides.revision,...options}});
    if(!dialog.open||version!==dialogVersion)return;
    state.guideReview={...result,path,needsReview:false};
    const summary=state.guides.profiles.find(profile=>profile.path===path);
    const unscored=result.customFormats.filter(row=>row.score===null).length;
    const visibleBlockers=result.blockers.filter(value=>!value.startsWith('No explicit ')&&!(unscored&&value==='A custom format needs a bounded explicit score.'));
    $('#detail-content').innerHTML=`<article class="profile-dialog"><button class="close-dialog" data-close aria-label="Close profile">${icon('close')}</button><div class="eyebrow">OFFICIAL TRASH GUIDES PROFILE</div><h2>${escape(result.name)}</h2><p class="subtle">${escape(summary?.description || '')}</p>${profileSizeMarkup(result.sizeEstimate)}<div class="quality-list">${result.qualities.filter(item=>item.allowed).map(item=>`<span class="quality-badge">${escape(item.name)}</span>`).join('')}</div><p class="subtle">${result.customFormats.length} custom formats · minimum score ${Number(result.minFormatScore||0)} · revision ${escape(result.revision.slice(0,8))}</p>
      <form id="guide-profile-form"><label class="guide-size-limit">Maximum file size (GB)<input type="number" name="maxSizeGB" min="0.1" max="500" step="0.1" value="${Number(result.maxSizeGB)}" required></label><p class="subtle">A download limit, separate from the planning estimate. Existing files are kept.</p>
      ${result.customFormats.some(row=>row.score===null)?'<p class="subtle">Some formats have no published score. Choose your own scores below, or give those formats no weight.</p><button type="button" class="secondary" data-guide-zero>Use 0 for unscored formats</button>':''}
      <details class="guide-score-list"><summary>Custom formats & scores${result.customFormats.some(row=>row.score===null)?' · scores needed':''}</summary><p class="subtle">Published scores use the profile’s score set, then the guide default. Enter a score where the guide has none; 0 gives that format no weight.</p>${result.customFormats.map(row=>`<label><span>${escape(row.name)}<small>${row.guideScore===null?'No published score':row.scoreSet==='operator'?'Your override':'Guide score: '+Number(row.guideScore)}</small></span><input aria-label="Score for ${escape(row.name)}" type="number" name="score-${escape(row.id)}" min="-1000000" max="1000000" step="1" value="${row.score===null?'':Number(row.score)}" placeholder="Required score"></label>`).join('')}</details>
      ${result.defaultGroups.length?`<details class="guide-default-groups"><summary>Included default groups</summary><ul>${result.defaultGroups.map(name=>`<li>${escape(name)}</li>`).join('')}</ul></details>`:''}
      ${visibleBlockers.length?`<div class="guide-blockers"><p>Resolve these before importing:</p><ul>${visibleBlockers.map(value=>`<li>${escape(value)}</li>`).join('')}</ul></div>`:''}<p id="guide-review-needed" class="subtle" hidden>Review your changes before importing.</p><div class="dialog-actions"><button type="button" class="secondary" data-review-guide="${escape(path)}">Review changes</button><button type="button" class="primary" data-import-profile="${escape(path)}" ${result.ready?'':'disabled'}>Activate profile</button></div></form></article>`;
  } catch(error) {if(dialog.open&&version===dialogVersion)$('#detail-content').innerHTML=`<div class="profile-dialog"><button class="close-dialog" data-close aria-label="Close profile">${icon('close')}</button><p>${escape(error.message)}</p></div>`;}
}

function routingTagChoices(kind){
  const genre=kind==='movie'?[[28,'Action'],[35,'Comedy'],[18,'Drama'],[10751,'Family'],[27,'Horror'],[878,'Science Fiction']]:[[10759,'Action & Adventure'],[16,'Animation'],[35,'Comedy'],[18,'Drama'],[10751,'Family'],[10765,'Sci-Fi & Fantasy']];
  const choices=[...genre.map(([id,name])=>['genre:'+id,name]),['origin:KR','Origin · South Korea'],['origin:JP','Origin · Japan'],['origin:US','Origin · United States'],['spoken:en','Spoken · English'],['spoken:ko','Spoken · Korean'],['spoken:ja','Spoken · Japanese']];
  return '<option value="">Choose a common tag…</option>'+choices.map(([value,label])=>`<option value="${value}">${escape(label)}</option>`).join('');
}

async function librarySettings(main,id) {
  main.innerHTML=settingsPage('Library folders','Choose destinations and inherit a default profile, or set a folder override.',notice()+'<div id="libraries-content"><p class="subtle">Loading library settings…</p></div>');
  try {
    const [data,inventory]=await Promise.all([api('/api/admin/profiles'),api('/api/admin/library/inventory')]);
    if(id!==state.renderId)return;state.profileData=data;
    $('#libraries-content').innerHTML=`<section class="setup-panel"><div class="panel-heading"><div><h2>Existing library matching</h2><p>Checks your library without changing its files.</p></div><button class="secondary" id="refresh-inventory">Refresh matches</button></div><div class="panel-body">${(inventory.items||[]).length?inventory.items.map(row=>`<p class="subtle">${escape(row.source)} · ${row.ok?Number(row.files)+' matched files':'Refresh unavailable; previous matches kept'}</p>`).join(''):'<p class="subtle">Waiting for the first configured library refresh.</p>'}</div></section><section class="setup-panel"><div class="panel-heading"><div><h2>Library folders</h2><p>Each category uses its matching folder automatically. Video folders can inherit a quality profile; reading folders keep the original format.</p></div></div><div class="panel-body">${data.folders.length?data.folders.map(folder=>`<div class="provider-row"><div><strong>${escape(folder.name)}</strong><small>${escape(folder.path)}</small><p class="subtle">${labels[folder.kind]} · ${folder.scanOnly?'Scan only · protected from file changes':'New imports enabled'} · ${escape(folder.effectiveProfile)}${['movie','tv','anime'].includes(folder.kind)?(folder.profileMode==='default'?' · follows default':' · folder override'):''}</p>${folder.routingTags?.length?`<p class="subtle">Matches ${folder.routingTags.map(tag=>`<code>${escape(tag)}</code>`).join(' · ')}</p>`:''}</div><button class="secondary" data-edit-folder="${folder.id}">Edit</button></div>`).join(''):'<p class="subtle">No folders configured yet. Add your first folder below.</p>'}</div></section>
      <section class="setup-panel"><div class="panel-heading"><div><h2 id="folder-form-title">Add a library folder</h2><p>Choose a type and keep its default profile, or choose a separate profile.</p></div></div><form id="folder-form" class="panel-body folder-form"><input type="hidden" name="identity" value=""><label>Name<input name="name" placeholder="Kids Movies" required maxlength="100"></label><label>Folder path<input name="path" placeholder="/library/video/movies-kids" required maxlength="500"></label><label>Media type<select name="kind" id="folder-kind">${Object.keys(labels).filter(kind=>kind!=='all').map(kind=>`<option value="${kind}">${labels[kind]}</option>`).join('')}</select></label><label>Quality profile<select name="profileId" id="folder-profile">${profileOptions('movie',null,true)}</select></label><details class="catalog-routing-fields"><summary>Automatic routing by catalog tags</summary><p class="subtle">All listed tags must match. Leave blank for a normal library folder. Applies to new imports only.</p><label>Add a common tag<select name="routingTagPreset">${routingTagChoices('movie')}</select></label><label>Routing tags<input name="routingTags" aria-describedby="routing-tags-help" placeholder="genre:878, language:en" maxlength="200"></label><div id="routing-tags-help" class="subtle">Examples <code>genre:878</code> (science fiction movies), <code>genre:10765</code> (sci-fi and fantasy TV), <code>origin:KR</code>, or <code>production:KR</code>. Find exact codes in the title’s Catalog tags.</div></details><div><button class="primary" type="submit">Save folder</button></div></form></section>`;
    mountFolderProfileEditor($('#libraries-content'),data,id);
    $('#libraries-content').insertAdjacentHTML('beforeend','<div id="naming-content" aria-live="polite"></div>');
    loadNaming(id);
    await mountLibrarySetup($('#libraries-content'),async()=>{if(id===state.renderId)await librarySettings(main,id);});if(window.mountReadingAccess)await mountReadingAccess($('#libraries-content'));await mountInventorySettings($('#libraries-content'));await mountVideoLibraryActions($('#libraries-content'));
    if(state.demo)$('#libraries-content').querySelectorAll('[data-inventory-mappings] input,[data-inventory-mappings] select,[data-inventory-mappings] button,[data-video-file-policies] input,[data-video-file-policies] button').forEach(control=>control.disabled=true);
  } catch(error) {if(id===state.renderId)sectionError($('#libraries-content'),error);}
}

let namingPreviewTimer,namingPreviewVersion=0;

function mountFolderProfileEditor(host,data,renderId){
  const folders=data.folders.filter(folder=>['movie','tv','anime'].includes(folder.kind));
  if(state.demo || folders.length<2)return;
  const panel=document.createElement('details');
  panel.className='setup-panel folder-profile-editor';
  panel.innerHTML=`<summary>Change profiles for several folders</summary>
    <form class="panel-body"><fieldset><legend>Video folders</legend><div class="folder-profile-choices">
    ${folders.map(f=>`<label><input type="checkbox" name="folder" value="${Number(f.id)}"><span>${escape(f.name)}<small>${escape(f.path)} · ${f.scanOnly?'Scan only':'Imports enabled'}</small></span></label>`).join('')}
    </div></fieldset><label>Quality profile<select name="profile"></select></label>
    <button type="submit" class="secondary">Preview changes</button>
    <div class="folder-profile-review" aria-live="polite"></div></form>`;
  const list=host.querySelector('[data-edit-folder]')?.closest('.setup-panel');
  if(list)list.after(panel);else host.append(panel);
  const form=panel.querySelector('form'), select=form.elements.profile;
  const review=form.querySelector('.folder-profile-review'), previewButton=form.querySelector('[type=submit]');
  let sequence=0, preview=null;
  const selected=()=>[...form.querySelectorAll('[name=folder]:checked')].map(box=>Number(box.value));
  function changed(){
    sequence++;preview=null;review.replaceChildren();
    const ids=selected(), kinds=new Set(folders.filter(f=>ids.includes(f.id)).map(f=>f.kind)), old=select.value;
    const compatible=data.profiles.filter(p=>[...kinds].every(k=>p.mediaTypes.includes(k)) &&
      (!p.definition?.source || (p.definition.acquisitionReady && p.definition.implementationStatus==='custom-formats-v1')));
    select.innerHTML='<option value="">Use each category’s default</option>'+compatible.map(p=>`<option value="${Number(p.id)}">${escape(p.name)}</option>`).join('');
    if(compatible.some(p=>String(p.id)===old))select.value=old;
    previewButton.disabled=!ids.length || ids.length>100;
    if(ids.length>100)review.textContent='Choose up to 100 folders at a time.';
  }
  form.onchange=changed;changed();
  const current=version=>panel.isConnected && state.renderId===renderId && version===sequence;
  form.onsubmit=async event=>{
    event.preventDefault();
    const version=++sequence;
    preview=null;previewButton.disabled=true;review.textContent='Checking folders…';
    try{
      const result=await api('/api/admin/folders/profiles/preview',{method:'POST',body:{
        folderIds:selected(),profileId:select.value?Number(select.value):null}});
      if(!current(version))return;
      preview=result.previewId;
      const label=(name,inherited)=>escape(name)+(inherited?' (default)':' (override)');
      review.innerHTML=`<ul>${result.folders.map(f=>`<li><strong>${escape(f.name)}</strong> · ${label(f.before,f.beforeInherited)}${f.changed?' → '+label(f.after,f.afterInherited):' · already set'}</li>`).join('')}</ul>
        ${result.changeCount?`<button type="button" class="primary" data-apply>Apply to ${result.changeCount} ${result.changeCount===1?'folder':'folders'}</button>`:'These folders already use the selected setting.'}`;
    }catch(error){if(current(version))review.textContent=error.message;}
    finally{if(current(version))previewButton.disabled=false;}
  };
  review.onclick=async event=>{
    if(!event.target.closest('[data-apply]') || !preview)return;
    const version=++sequence, previewId=preview;
    preview=null;
    for(const field of form.elements)field.disabled=true;
    review.textContent='Updating folder profiles…';
    try{
      const result=await api('/api/admin/folders/profiles/apply',{method:'POST',body:{previewId,confirm:true}});
      if(current(version)){toast(result.message);render();}
    }catch(error){
      if(current(version)){
        for(const field of form.elements)field.disabled=false;
        changed();review.textContent=error.message;
      }
    }
  };
}
function namingBody(form){
  return Object.fromEntries([...form.elements].filter(e=>e.name).map(e=>[e.name,e.type==='checkbox'?e.checked:e.value]));
}
function namingExamples(data){
  const labels={movie:'Movie',episode:'Episode',daily:'Daily show',anime:'Anime',special:'Special',multiple:'Multiple episodes'};
  return `<div class="naming-examples">${Object.entries(data.paths).map(([key,path])=>`<div><strong>${labels[key]||escape(key)}</strong><code>${escape(path)}</code></div>`).join('')}</div><p class="subtle">${escape(data.note)}</p>${data.missingMetadata.length?`<p class="subtle">Not present in these examples: ${data.missingMetadata.map(escape).join(', ')}.</p>`:''}`;
}
async function loadNaming(id){
  try{
    const data=await api('/api/admin/naming');if(id!==state.renderId||!$('#naming-content'))return;
    const s=data.settings;
    const field=(key,label)=>`<label>${label}<input name="${key}" value="${escape(s[key])}" maxlength="500" spellcheck="false" required></label>`;
    const toggle=(key,label)=>`<label class="naming-toggle"><input type="checkbox" name="${key}" ${s[key]?'checked':''}><span>${label}</span></label>`;
    $('#naming-content').innerHTML=`<section class="setup-panel naming-panel"><div class="panel-heading"><div><h2>Folders & naming</h2><p>Predictable names for Plex, Emby and Jellyfin. Changes apply to new imports.</p></div></div><form id="naming-form" class="panel-body"><fieldset ${data.readOnly?'disabled':''}><div class="naming-switches">${toggle('renameMovies','Rename new movie files')}${toggle('renameEpisodes','Rename new episode files')}${toggle('renameBooks','Rename new book files (Title - Author)')}${toggle('replaceIllegalCharacters','Replace illegal characters')}${toggle('createMissingFolders','Create missing category folders within mounted libraries')}</div><div class="naming-tabs" role="tablist" aria-label="Naming formats"><button type="button" role="tab" aria-selected="true" aria-controls="naming-movies" data-naming-tab="movies">Movies</button><button type="button" role="tab" aria-selected="false" aria-controls="naming-episodes" data-naming-tab="episodes">Shows & anime</button></div><div id="naming-movies" role="tabpanel">${field('movieFolder','Movie folder')}${field('movieFile','Movie filename')}</div><div id="naming-episodes" role="tabpanel" hidden>${field('seriesFolder','Series folder')}${field('seasonFolder','Season folder')}${field('specialsFolder','Specials folder')}<label>Television filename style<select name="tvFormat"><option value="standard" ${s.tvFormat==='standard'?'selected':''}>Season & episode</option><option value="daily" ${s.tvFormat==='daily'?'selected':''}>Daily · include verified air date</option></select></label>${field('episodeFile','Standard episode filename')}${field('dailyFile','Daily episode filename')}${field('animeFile','Anime episode filename')}<label>Multi-episode style<select name="multiEpisodeStyle"><option value="prefixed-range" ${s.multiEpisodeStyle==='prefixed-range'?'selected':''}>S01E01-E03 · prefixed range</option><option value="range" ${s.multiEpisodeStyle==='range'?'selected':''}>S01E01-03 · range</option></select></label></div><label>Replace colons with<select name="colonReplacement">${[['smart','Space – dash – space'],['dash','Dash'],['delete','Remove']].map(([value,label])=>`<option value="${value}" ${s.colonReplacement===value?'selected':''}>${label}</option>`).join('')}</select></label><details class="naming-help"><summary>Available template tokens</summary><p class="subtle">Use braces around a token. Optional groups such as <code>{imdb-{ImdbId}}</code> disappear when their metadata is unavailable.</p><dl>${Object.entries(data.tokens).map(([token,description])=>`<div><dt><code>${escape('{'+token+'}')}</code></dt><dd>${escape(description)}</dd></div>`).join('')}</dl></details><div id="naming-validation" role="status"></div><button class="primary" type="submit">Save naming</button></fieldset>${data.readOnly?'<p class="subtle">The public demo is read-only. These are example defaults.</p>':''}</form><div class="panel-body naming-preview"><h3>Examples</h3><p class="subtle">Fictional metadata only. Previewing never creates folders or changes files.</p><div id="naming-examples">${namingExamples(data.preview)}</div></div></section>`;
  }catch(error){if(id===state.renderId&&$('#naming-content'))sectionError($('#naming-content'),error);}
}
document.addEventListener('click',event=>{
  const tab=event.target.closest('[data-naming-tab]');if(!tab)return;
  for(const button of document.querySelectorAll('[data-naming-tab]'))button.setAttribute('aria-selected',String(button===tab));
  $('#naming-movies').hidden=tab.dataset.namingTab!=='movies';$('#naming-episodes').hidden=tab.dataset.namingTab!=='episodes';
});
document.addEventListener('input',event=>{
  const form=event.target.closest('#naming-form');if(!form||form.querySelector('fieldset').disabled)return;
  clearTimeout(namingPreviewTimer);const version=++namingPreviewVersion;
  namingPreviewTimer=setTimeout(async()=>{try{
    const data=await api('/api/admin/naming/preview',{method:'POST',body:namingBody(form)});
    if(version!==namingPreviewVersion||!form.isConnected)return;
    $('#naming-examples').innerHTML=namingExamples(data);$('#naming-validation').textContent='';
  }catch(error){if(version===namingPreviewVersion&&form.isConnected)$('#naming-validation').textContent=error.message;}},300);
});
document.addEventListener('submit',async event=>{
  if(event.target.id!=='naming-form')return;event.preventDefault();const form=event.target,button=form.querySelector('[type=submit]');button.disabled=true;
  try{const data=await api('/api/admin/naming',{method:'POST',body:namingBody(form)});if(form.isConnected){$('#naming-examples').innerHTML=namingExamples(data.preview);$('#naming-validation').textContent='';}toast(data.message);}
  catch(error){if(form.isConnected)$('#naming-validation').textContent=error.message;}finally{button.disabled=false;}
});

async function showCollections(identity){
  const version=beginDialog({push:true});
  state.collectionRoot=identity;
  $('#detail-content').innerHTML='<section class="collection-picker"><h2>Collections</h2><p class="subtle">Finding verified series and collections…</p></section>';
  const dialog=$('#detail-dialog');if(!dialog.open)dialog.showModal();
  try{
    const data=await api('/api/catalog/'+identity+'/collections');if(!dialog.open||version!==dialogVersion)return;
    $('#detail-content').innerHTML=`<section class="collection-picker"><button class="close-dialog" data-close aria-label="Close collections">${icon('close')}</button><h2>Series & collections</h2><p class="subtle">Open a collection and choose the titles you want.</p><div class="collection-options">${data.items.map(item=>`<button class="collection-choice" data-preview-collection="${escape(item.ref)}"><strong>${escape(item.title)}</strong><span>${item.type==='book_series'?'Main series':item.type==='author'?'Author collection':'Movie collection'}${item.expectedCount?' · '+item.expectedCount+' titles':''}</span><span>View titles →</span></button>`).join('')||'<p class="subtle">This catalog does not list a verified collection for the selected title.</p>'}</div></section>`;
  }catch(error){if(version!==dialogVersion||!$('#detail-dialog').open)return;$('#detail-content').innerHTML=`<section class="collection-picker"><button class="close-dialog" data-close aria-label="Close collections">${icon('close')}</button><h2>Collections</h2><p class="subtle">${escape(error.message)}</p></section>`;}
}
async function previewCollection(reference){
  const version=beginDialog({push:true});
  $('#detail-content').innerHTML='<section class="collection-picker"><h2>Checking the collection</h2><p class="subtle">Loading every catalog page and checking the total…</p></section>';
  try{
    const plan=await api('/api/catalog/'+state.collectionRoot+'/collections/preview?ref='+encodeURIComponent(reference));
    if(!$('#detail-dialog').open||version!==dialogVersion)return;
    state.collectionPlan=plan;
    for(const item of plan.items)state.cards.set(item.catalogId,item);
    const available=plan.items.filter(item=>item.inLibrary).length;
    const heading=plan.complete?plan.knownCount+' titles':plan.knownCount+' known titles'+(plan.expectedCount?' · '+plan.expectedCount+' expected':'');
    $('#detail-content').innerHTML=`<section class="collection-picker rich-collection"><button class="close-dialog" data-close aria-label="Close collection">${icon('close')}</button><header><span class="eyebrow">${plan.type==='movie_collection'?'Movie collection':plan.type==='book_series'?'Book series':'Author collection'}</span><h2>${escape(plan.title)}</h2><p class="subtle">${heading}${available?' · '+available+' in your library':''}</p></header>${!plan.complete?`<p class="collection-warning">${escape(plan.reason)}</p>`:''}${plan.restricted?'<p class="subtle">Only titles within your content settings are shown.</p>':''}<form id="collection-scope-form"><div class="collection-select-list">${plan.items.map(item=>`<div class="collection-select-row"><label><input type="checkbox" name="member" value="${Number(item.catalogId)}"><span><strong>${escape(item.title)}</strong><small>${escape(item.year||'')}${item.inLibrary?' · In your library':item.requestedGlobally?' · Requested':''}</small></span></label><button class="text-button" type="button" data-title="${Number(item.catalogId)}" aria-label="Details for ${escape(item.title)}">Details</button></div>`).join('')}</div><footer class="collection-request-bar"><button class="secondary" type="button" data-request-collection="${escape(plan.ref)}" data-known-only="${!plan.complete}" ${plan.restricted||!plan.items.length?'disabled':''}>${plan.complete?'Request whole collection':'Request all known titles'}</button><button class="primary" type="submit" disabled>Request selected</button></footer></form>${plan.diagnostics?.length?`<details><summary>Catalog notes</summary>${collectionDiagnostics(plan)}</details>`:''}</section>`;
    const form=$('#collection-scope-form');
    const selected=()=>[...form.querySelectorAll('[name=member]:checked')].map(input=>Number(input.value));
    const button=form.querySelector('[type=submit]');
    form.addEventListener('change',()=>{const count=selected().length;button.disabled=!count;button.textContent=count?'Request selected · '+count:'Request selected';});
    form.onsubmit=async event=>{
      event.preventDefault();
      const catalogIds=selected();if(!catalogIds.length)return;
      button.disabled=true;
      try{
        const result=await api('/api/catalog/'+state.collectionRoot+'/collections/request',{method:'POST',body:{ref:plan.ref,catalogIds}});
        if(version===dialogVersion&&$('#detail-dialog').open){$('#detail-dialog').close();toast(result.message);navigate('requests');}
      }catch(error){if(version===dialogVersion){toast(error.message);button.disabled=false;}}
    };
  }catch(error){if(version!==dialogVersion||!$('#detail-dialog').open)return;$('#detail-content').innerHTML=`<section class="collection-picker"><button class="close-dialog" data-close aria-label="Close collections">${icon('close')}</button><p class="subtle">${escape(error.message)}</p></section>`;}
}
function viewCollectionRequest(identity){
  const group=state.requestCollections?.find(group=>group.id===identity);if(!group)return;
  $('#detail-content').innerHTML=`<section class="collection-picker"><button class="close-dialog" data-close aria-label="Close collection titles">${icon('close')}</button><h2>${escape(group.title)}</h2><p class="subtle">${escape(group.message)}</p><div class="collection-titles">${group.items.map(item=>`<div>${item.cover?`<img src="${escape(item.cover)}" alt="" loading="lazy">`:'<span class="collection-cover-placeholder"></span>'}<div><strong>${escape(item.title)}</strong><small>${escape(requestStates[item.state]||item.state)}</small>${item.message?`<small>${escape(item.message)}</small>`:''}</div><div class="collection-item-actions">${item.canOpenFiles!==false&&item.canManage!==false&&['available','partial'].includes(item.state)?`<button class="text-button" data-request-files="${item.id}">Open files</button>`:''}${canManage('requests.manage')?`<button class="text-button" data-releases="${item.id}">Versions</button>`:''}</div></div>`).join('')}</div></section>`;
  const dialog=$('#detail-dialog');if(!dialog.open)dialog.showModal();
  if(group.canManage!==false&&group.monitor&&typeof group.monitor.enabled==='number')$('#detail-content .collection-picker>p').insertAdjacentHTML('afterend',`<div class="collection-monitor"><p class="subtle">${group.monitor.enabled?'Monitoring this series or author for missing and newly listed titles.':'Catalog monitoring is paused.'} ${escape(group.monitor.message||'')}</p><button class="secondary" data-monitor-collection="${group.id}" data-enable="${group.monitor.enabled?'false':'true'}">${group.monitor.enabled?'Pause monitoring':'Resume monitoring'}</button></div>`);
}

async function showChapters(identity,page=1,push=page===1){
  const known=state.cards.get(identity);if(!known)return;
  const version=beginDialog({push});
  const dialog=$('#detail-dialog');if(!dialog.open)dialog.showModal();
  $('#detail-content').innerHTML='<section class="chapter-browser"><p class="subtle">Checking available chapters…</p></section>';
  try{
    const data=await api('/api/catalog/'+identity+'/chapters?page='+page);if(!dialog.open||version!==dialogVersion)return;
    if(data.noSourceMatch){$('#detail-content').innerHTML=`<section class="chapter-browser"><button class="close-dialog" data-close aria-label="Close chapters">${icon('close')}</button><h2>${escape(known.title)}</h2><div class="empty"><h3>No matching source</h3><p>${escape(data.message)}</p></div></section>`;return;}
    $('#detail-content').innerHTML=`<section class="chapter-browser"><button class="close-dialog" data-close aria-label="Close chapters">${icon('close')}</button><h2>${escape(known.title)}</h2><p class="subtle">${escape(data.source)} · ${data.total===null?'Public source chapters':data.total+' listed chapters'}</p><p class="subtle">${escape(data.message)}</p>${Array.isArray(data.chapterRanges)?nativeChapterControls(identity,data):`<button class="primary" data-request="${identity}">Add series to library</button>`}<div class="chapter-list">${data.items.map(chapter=>`<div><span>${chapter.number}</span><strong>${escape(chapter.name)}</strong></div>`).join('')}</div><div class="chapter-pagination">${data.page>1?`<button class="secondary" data-chapter-page="${data.page-1}" data-chapter-title="${identity}">Previous</button>`:''}<span>Page ${data.page}</span>${data.hasNext?`<button class="secondary" data-chapter-page="${data.page+1}" data-chapter-title="${identity}">Next</button>`:''}</div></section>`;
  }catch(error){if(version!==dialogVersion||!$('#detail-dialog').open)return;$('#detail-content').innerHTML=`<section class="chapter-browser"><button class="close-dialog" data-close aria-label="Close chapters">${icon('close')}</button><h2>Source unavailable</h2><p class="subtle">${escape(error.message)}</p></section>`;}
}

function catalogTagDetails(item){
  if(item.provider!=='tmdb')return '';
  const tags=[];
  for(const [index,id] of (item.genreIds||[]).entries())tags.push([item.genres?.[index]||'Genre', 'genre:'+id]);
  if(item.language)tags.push(['TMDB original language','language:'+item.language]);
  for(const id of item.originCountries||[])tags.push(['Origin','origin:'+id]);
  for(const id of item.productionCountries||[])tags.push(['Production','production:'+id]);
  for(const id of item.spokenLanguages||[])tags.push(['Spoken language','spoken:'+id]);
  for(const id of item.keywordIds||[])tags.push([item.keywordNames?.[id]||'Keyword','keyword:'+id]);
  const route=Object.hasOwn(item,'automaticFolder')?`<p class="subtle">${item.automaticFolder?'Automatic folder · '+escape(item.automaticFolder):'Automatic folder not confirmed yet.'}</p>`:'';
  return tags.length?`<details class="title-catalog-tags"><summary>Catalog tags · TMDB</summary>${route}<ul>${tags.map(([label,code])=>`<li>${escape(label)} <code>${escape(code)}</code></li>`).join('')}</ul></details>`:'';
}

function updateSeasonChoice(){
  const form=$('#season-request-form');if(!form)return;
  const selected=[...form.querySelectorAll('[name=season]:checked:not(:disabled)')];
  const button=form.querySelector('[type=submit]');button.disabled=!selected.length;
  button.textContent=selected.length?'Request '+selected.length+' season'+(selected.length===1?'':'s'):'Choose a season';
  $('#season-selection-count').textContent=selected.length+' selected';
  const options=[...form.querySelectorAll('[name=season][data-regular]:not(:disabled)')];
  const all=$('#select-all-seasons');all.checked=options.length>0&&options.every(input=>input.checked);all.indeterminate=options.some(input=>input.checked)&&!all.checked;
}

async function showSeasonPicker(identity,manual=false){
  const item=state.cards.get(identity);if(!item)return;
  const version=beginDialog({push:true});
  $('#detail-content').innerHTML='<section class="season-picker"><p class="subtle">Checking seasons and your library…</p></section>';
  try{
    const data=await api('/api/catalog/'+identity+'/seasons');if(version!==dialogVersion||!$('#detail-dialog').open)return;
    const scope=data.selection;
    const includes=n=>scope?.mode==='all'?n>0||scope.includeSpecials:scope?.seasons?.includes(n)||false;
    $('#detail-content').innerHTML=`<section class="season-picker"><button class="close-dialog" data-close aria-label="Close season selection">${icon('close')}</button><header class="season-picker-heading"><span class="eyebrow">${manual?'Choose versions':'Request a show'}</span><h2>${escape(item.title)}</h2><p>Pick seasons, or open Episodes to make a smaller request.</p></header><form id="season-request-form" data-identity="${identity}" data-manual="${manual}"><div class="season-toolbar"><label><input type="checkbox" id="select-all-seasons"> Select all regular seasons</label><span id="season-selection-count" aria-live="polite"></span></div><div class="season-options">${data.items.map(season=>{
      const scoped=scope?.episodes?.[season.number]?.length||0,excluded=scope?.excludedEpisodes?.[season.number]?.length||0;
      const ownsSeason=!!data.requestId&&(includes(season.number)||scope?.futureSeasons&&season.number>scope.knownMax||!scope&&season.number>0);
      const own=ownsSeason&&!excluded;
      const monitored=ownsSeason?Math.max(0,season.episodeCount-excluded):scoped;
      const selected=own;
      return `<div class="season-option ${season.number===0?'season-specials':''}"><label class="season-select"><input aria-label="Select ${escape(season.name||'Season '+season.number)}" type="checkbox" name="season" value="${season.number}" ${season.number>0?'data-regular':''} ${selected?'checked':''} ${own?'disabled':''}></label>${season.cover?`<img src="${escape(season.cover)}" alt="" loading="lazy" referrerpolicy="no-referrer">`:`<span class="season-cover">${season.number===0?'+':season.number}</span>`}<span class="season-option-title"><strong>${escape(season.name||'Season '+season.number)}</strong><small>${season.episodeCount} episodes${season.airDate?' · '+escape(season.airDate.slice(0,4)):''}${season.number===0?' · Optional extras':''}</small><button class="text-button" type="button" data-episodes="${identity}" data-season="${season.number}" data-manual="${manual}">Episodes →</button></span><span class="season-status ${season.availableEpisodes?'has-episodes':''}">${season.availableEpisodes>=season.episodeCount?'✓ In library':season.availableEpisodes?season.availableEpisodes+' in library':own?'Requested by you':monitored?monitored+' monitored':season.requested?'Requested':'Not requested'}</span></div>`;
    }).join('')||'<p class="subtle">No verified seasons are listed yet. Try again when the show’s catalog is available.</p>'}</div><footer class="season-picker-footer">${data.ongoing?`<label class="future-seasons"><input type="checkbox" name="futureSeasons" ${scope?.futureSeasons?'checked':''}><span>Include future seasons<small>New episodes within your selected seasons stay monitored.</small></span></label>`:'<p class="subtle">Only aired episodes are downloaded. Specials are optional.</p>'}<div class="season-submit"><span class="subtle">${escape(item.destination)} · ${state.downloadsEnabled?'Automatic approval':'Requests are paused'}</span><button class="primary" type="submit">Request seasons</button></div></footer></form></section>`;
    updateSeasonChoice();
  }catch(error){if(version===dialogVersion&&$('#detail-dialog').open)$('#detail-content').innerHTML=`<section class="season-picker"><button class="close-dialog" data-close aria-label="Close season selection">${icon('close')}</button><h2>Seasons unavailable</h2><p class="subtle">${escape(error.message)}</p></section>`;}
}

async function showReadingTitle(identity){
  const version=beginDialog({push:true});$('#detail-content').innerHTML='<section class="reading-picker"><p class="subtle">Finding your reader…</p></section>';
  try{
    const data=await api('/api/catalog/'+identity+'/readers');if(version!==dialogVersion||!$('#detail-dialog').open)return;
    const books=(data.books||[]).filter(book=>/^[0-9a-f]{64}$/.test(book.edition));
    const comics=(data.comics||[]).filter(comic=>/^[0-9a-f]{64}$/.test(comic.edition));
    const pdfs=(data.pdfs||[]).filter(pdf=>/^[0-9a-f]{64}$/.test(pdf.edition));
    const audio=(data.audio||[]).filter(part=>/^[0-9a-f]{64}$/.test(part.edition));
    const native=books.length||comics.length||pdfs.length||audio.length;
    const resumeAudio=audio.find(part=>part.resume)||audio[0];
    const audioButton=part=>`<button class="secondary" type="button"
      data-native-audio-title="${Number(identity)}" data-native-audio-edition="${part.edition}" data-native-audio-name="${escape(data.title)}"
      data-native-audio-label="${escape(part.label)}"><strong>${part.resume?'Resume listening':'Listen in Stories on Hand'}</strong><small>${escape(part.label)}</small></button>`;
    const audioOptions=resumeAudio?`<div class="book-editions">${audioButton(resumeAudio)}</div>${audio.length>1?
      `<details><summary>Other audio files (${audio.length-1})</summary><div class="book-editions">${audio.filter(part=>part!==resumeAudio).map(audioButton).join('')}</div></details>`:''}`:'';
    const comicOptions=comics.length?`<div class="book-editions">${comics.map(comic=>`<button class="secondary" type="button" data-comic-title="${identity}" data-comic-edition="${comic.edition}"><strong>Read comic in Stories on Hand</strong><small>${escape(comic.label)}</small></button>`).join('')}</div>`:'';

    const pdfOptions=pdfs.length?`<div class="book-editions">${pdfs.map(pdf=>`<button class="secondary" type="button" data-pdf-title="${identity}" data-pdf-edition="${pdf.edition}"><strong>Read PDF in Stories on Hand</strong><small>${escape(pdf.label)}</small></button>`).join('')}</div>`:'';
    $('#detail-content').innerHTML=`<section class="reading-picker"><button class="close-dialog" data-close aria-label="Close reading choices">${icon('close')}</button><span class="eyebrow">Read</span><h2>${escape(data.title||state.cards.get(identity)?.title)}</h2>${books.length?`<div class="book-editions">${books.map((book,index)=>`<button class="secondary" type="button" data-book-choice="${index}"><strong>${book.chapter||book.offset?'Resume reading':'Read in Stories on Hand'}</strong>${books.length>1?`<small>${escape(book.label)}</small>`:''}</button>`).join('')}</div>`:''}${comicOptions}${pdfOptions}${audioOptions}${data.libraries?.length||data.items.length?`<details class="book-other-readers" ${native?'':'open'}><summary>Other reading apps</summary><div class="reading-library-links">${(data.libraries||[]).map(reader=>`<a class="secondary" href="${escape(reader.url)}" target="_blank" rel="noopener noreferrer">Open ${escape(reader.name)} ↗</a>`).join('')}</div><div class="reading-chapters">${data.items.map(reader=>`<a href="${escape(reader.url)}" target="_blank" rel="noopener noreferrer"><span>${escape(reader.label)}</span><span aria-hidden="true">${reader.progressId?'Listen':'Read'} ↗</span></a>${reader.progressId&&!state.demo?`<button class="secondary" type="button" data-audiobook-progress="${escape(reader.progressId)}" data-audiobook-catalog="${identity}">Listening progress…</button>`:''}`).join('')}</div></details>`:native?'':'<p class="subtle">No matching file is available for in-app reading or listening.</p>'}</section>`;
    if(books.length&&!state.demo)mountReadingTransfer($('#detail-content .reading-picker'),identity,books);
    // Delegated in the main click handler so dialog Back can restore this picker.
    for(const button of $('#detail-content').querySelectorAll('[data-book-choice]')){
      const book=books[Number(button.dataset.bookChoice)];
      Object.assign(button.dataset,{bookTitle:identity,bookEdition:book.edition,bookChapter:book.chapter,bookOffset:book.offset});
    }
  }catch(error){if(version===dialogVersion)$('#detail-content').innerHTML='<section class="reading-picker"><p class="subtle">'+escape(error.message)+'</p></section>';}
}

let bookPositionWrites=Promise.resolve();
const readerSizes=['sm','md','lg','xl'];
function readReaderPrefs(){
  let theme='night',size='md';
  try{
    const saved=JSON.parse(localStorage.getItem('storiesonhand:reader')||'{}');
    if(saved.theme==='paper'||saved.theme==='night')theme=saved.theme;
    if(readerSizes.includes(saved.size))size=saved.size;
  }catch{/* Storage may be unavailable. */}
  return {theme,size};
}
function writeReaderPrefs(prefs){
  try{localStorage.setItem('storiesonhand:reader',JSON.stringify({theme:prefs.theme,size:prefs.size}));}catch{/* Still applies for this visit. */}
}
async function readBook(identity,edition,chapter,offset=0,push=false) {
  if(!/^[0-9a-f]{64}$/.test(edition)||!Number.isSafeInteger(identity)||!Number.isSafeInteger(chapter)||chapter<0)return;
  const version=beginDialog({push}), content=$('#detail-content');
  const chapterUrl=(number)=>`/api/catalog/${identity}/book/${edition}/${number}`;
  content.innerHTML='<section class="reading-picker"><button class="close-dialog" data-close aria-label="Close reader">×</button><p role="status">Opening book…</p></section>';
  try {
    const page=await api(chapterUrl(chapter));
    if(version!==dialogVersion||!$('#detail-dialog').open)return;
    const pageCount=Number(page.chapters), current=chapter+1;
    const article = [];
    const list = [];
    let listTag = '';
    function flushList(){
      if(list.length)article.push(`<${listTag}>${list.splice(0).join('')}</${listTag}>`);
      listTag='';
    }
    for(const [index,block] of page.blocks.entries()){
      if(['ol','ul'].includes(block.kind)){
        if(listTag!==block.kind){flushList();listTag=block.kind;}
        list.push(`<li>${escape(block.text)}</li>`);
        continue;
      }
      flushList();
      if(block.kind==='image'){
        if(/^[0-9a-f]{64}$/.test(block.asset)){
          const caption=page.blocks[index+1]?.kind==='caption'?page.blocks[index+1].text:'';
          article.push(`<figure><img src="/api/catalog/${identity}/book/${edition}/image/${block.asset}" alt="${escape(block.text)}" loading="lazy" decoding="async">${caption?`<figcaption>${escape(caption)}</figcaption>`:''}</figure>`);
        }
        continue;
      }
      if(block.kind==='caption'&&page.blocks[index-1]?.kind==='image')continue;
      const tag=block.kind==='heading'?'h3':block.kind==='quote'?'blockquote':'p';
      article.push(`<${tag}>${escape(block.text)}</${tag}>`);
    }
    flushList();
    const blocks=article.join('')||'<p class="subtle">This section has no readable text.</p>';
    const toc=new Map((page.contents||[]).filter(entry=>Number.isSafeInteger(entry.chapter)).map(entry=>[entry.chapter,entry.title]));
    const heading=page.blocks.find(block=>block.kind==='heading'&&block.text);
    const sectionLabel=heading?`Section ${current} of ${pageCount} · ${escape(heading.text)}`:`Section ${current} of ${pageCount}`;
    const prefs=readReaderPrefs();
    content.innerHTML=`<section class="book-reader" data-reader-theme="${prefs.theme}" data-reader-size="${prefs.size}"><header><div class="book-reader-bar"><button class="close-dialog" data-close aria-label="Close reader">${icon('close')}</button><div class="book-reader-tools"><button class="secondary" type="button" data-reader-size="-1" aria-label="Smaller text">A-</button><button class="secondary" type="button" data-reader-size="1" aria-label="Larger text">A+</button><button class="secondary" type="button" data-reader-theme aria-pressed="${prefs.theme==='paper'}">${prefs.theme==='paper'?'Night':'Paper'}</button></div></div><h2>${escape(page.title)}</h2><p>${sectionLabel}</p></header><article tabindex="0" aria-label="Book text" class="book-text">${blocks}</article><nav aria-label="Book sections"><button class="secondary" type="button" data-book-step="-1" ${chapter===0?'disabled':''}>Previous</button><label>${toc.size?'Contents':'Go to section'} <select data-book-jump>${Array.from({length:pageCount},(_,n)=>`<option value="${n}" ${chapter===n?'selected':''}>${escape(toc.get(n)||'Section '+(n+1))}</option>`).join('')}</select></label><button class="secondary" type="button" data-book-step="1" ${current>=pageCount?'disabled':''}>Next</button></nav><p data-book-save role="status"></p></section>`;
    const view=content.querySelector('.book-reader'), text=view.querySelector('.book-text'), notice=view.querySelector('[data-book-save]');
    const epoch=state.authEpoch;
    let timer=0;
    const extent=()=>Math.max(0,text.scrollHeight-text.clientHeight);
    const save=(value)=>{
      bookPositionWrites=bookPositionWrites.catch(()=>{}).then(()=>{
        if(state.authEpoch!==epoch)return;
        return api(chapterUrl(chapter),{method:'POST',body:{offset:value}}).then(
          ()=>{if(view.isConnected)notice.textContent='';},
          ()=>{if(view.isConnected)notice.textContent='Reading position could not be saved.';});
      });
    };
    const position=()=>extent()>0?Math.round(10000*text.scrollTop/extent()):0;
    text.scrollTop=extent()*Math.min(10000,Math.max(0,offset))/10000;
    text.addEventListener('scroll',()=>{clearTimeout(timer);const value=position();timer=setTimeout(()=>save(value),500);},{passive:true});
    // Flush before hiding/closing, while the chapter still has a measured scroll position.
    view.addEventListener('click',event=>{
      const sizeButton=event.target.closest('button[data-reader-size]');
      if(sizeButton){
        const next=readReaderPrefs();
        const order=['sm','md','lg','xl'];
        const index=Math.min(order.length-1,Math.max(0,order.indexOf(next.size)+Number(sizeButton.dataset.readerSize)));
        next.size=order[index];writeReaderPrefs(next);view.dataset.readerSize=next.size;return;
      }
      const themeButton=event.target.closest('button[data-reader-theme]');
      if(themeButton){
        const next=readReaderPrefs();
        next.theme=next.theme==='paper'?'night':'paper';
        writeReaderPrefs(next);view.dataset.readerTheme=next.theme;
        themeButton.setAttribute('aria-pressed',String(next.theme==='paper'));
        themeButton.textContent=next.theme==='paper'?'Night':'Paper';
        return;
      }
      const button=event.target.closest('[data-book-step],[data-close]');
      if(!button)return;
      clearTimeout(timer);save(position());
      if(button.dataset.bookStep)void readBook(identity,edition,chapter+Number(button.dataset.bookStep));
    });
    view.querySelector('[data-book-jump]').addEventListener('change',event=>{
      clearTimeout(timer);save(position());
      void readBook(identity,edition,Number(event.target.value));
    });
    window.mountReaderAnnotations?.(view, {identity,edition,chapter,position,jump:(section,offset)=>{
      clearTimeout(timer);save(position());void readBook(identity,edition,section,offset);
    }});
    save(position());
  }catch(error){
    if(version===dialogVersion&&$('#detail-dialog').open)content.innerHTML=`<section class="reading-picker"><button class="close-dialog" data-close aria-label="Close reader">×</button><h2>Couldn’t open the book</h2><p>${escape(error.message)}</p>${chapter?`<button class="secondary" type="button" data-book-title="${identity}" data-book-edition="${edition}" data-book-chapter="0" data-book-offset="0">Start from the beginning</button>`:''}</section>`;
  }
}

const activityFilters={status:'current',kind:'',q:'',page:1};
let activityVersion=0,activitySearchTimer;
document.addEventListener('input',event=>{
  if(event.target.id!=='activity-search')return;
  activityFilters.q=event.target.value;activityFilters.page=1;++activityVersion;
  clearTimeout(activitySearchTimer);activitySearchTimer=setTimeout(refreshActivityJobs,220);
});
function activityUrl(){return '/api/admin/activity?'+new URLSearchParams(activityFilters);}
const jobStateWords={queued:'Queued',requested:'Requested',waiting:'Waiting',searching:'Searching',expanding:'Preparing',
  submitting:'Sending to client',downloading:'Downloading',importing:'Checking files',downloaded:'Downloaded',monitoring:'Monitoring',
  paused:'Paused',manual:'Choose a release',retrying:'Retry scheduled',blocked:'Needs attention',uncertain:'Check the client',
  error:'Needs attention',failed:'Failed',available:'In library',ready:'In library'};
function activityDuration(value){
  if(!Number.isFinite(value)||value<=0)return '';
  if(value<60)return 'Under a minute left';
  const minutes=Math.ceil(value/60),hours=Math.floor(minutes/60);
  return hours?`${hours}h ${minutes%60}m left`:`${minutes}m left`;
}
function activityDetailMarkup(data){
  const pct=value=>Math.max(0,Math.min(100,Math.round(Number(value)||0)));
  const observation={missing:'Client did not list the download',unreachable:'Client status unavailable'};
  return `<div class="workbench-detail-head"><strong>Individual jobs</strong><button class="text-button" type="button" data-job-page="${data.page}">Refresh status</button></div>
    <ul class="workbench-job-details">${data.items.map(job=>`<li><div class="workbench-detail-title"><strong>${escape(job.label)}</strong><span>${escape([jobStateWords[job.state]||'Needs review',job.client].filter(Boolean).join(' · '))}</span><small>Job #${Number(job.id)}</small></div>
      ${['downloading','importing'].includes(job.state)?`<div class="workbench-job-progress"><progress max="100" value="${pct(job.percent)}" aria-label="${escape(job.label)} transfer progress"></progress><span>${pct(job.percent)}%${job.observation?' last seen':activityDuration(job.secondsLeft)?' · '+escape(activityDuration(job.secondsLeft)):''}</span></div>`:''}
      ${job.message||job.observation?`<p>${escape(job.message||observation[job.observation]||'')}</p>`:''}</li>`).join('')||'<li>No tracked jobs for this title.</li>'}</ul>
    ${data.pages>1?`<nav class="activity-pagination" aria-label="Individual job pages"><span>Page ${data.page} of ${data.pages} · ${data.total} jobs</span><div><button type="button" class="secondary" data-job-page="${data.page-1}" ${data.page<=1?'disabled':''}>Previous</button><button type="button" class="secondary" data-job-page="${data.page+1}" ${data.page>=data.pages?'disabled':''}>Next</button></div></nav>`:''}`;
}
async function loadActivityDetail(row,page=1){
  const result=row.querySelector('.workbench-detail-results'),id=Number(row.dataset.activityTitle);
  if(!Number.isInteger(id)||id<1||!result||result.dataset.busy==='yes')return;
  result.dataset.busy='yes';result.setAttribute('aria-busy','true');
  try{
    const data=await api(`/api/admin/activity/${id}?page=${encodeURIComponent(page)}`);
    if(!row.isConnected)return;
    result.innerHTML=activityDetailMarkup(data);
    row.dataset.loaded='yes';
    row.dataset.page=String(data.page);
  }catch(error){
    if(row.isConnected)result.innerHTML=`<p role="alert">${escape(error.message)}</p><button type="button" class="secondary" data-job-page="${Number(page)}">Try again</button>`;
  }finally{delete result.dataset.busy;result.removeAttribute('aria-busy');}
}
document.addEventListener('toggle',event=>{
  const row=event.target;
  if(row instanceof HTMLDetailsElement&&row.matches('[data-activity-title]')&&row.open&&row.dataset.loaded!=='yes'){
    void loadActivityDetail(row,Number(row.dataset.page)||1);
  }
},true);
function activityJobsMarkup(data){
  const group=data.jobGroups||{items:[],page:1,pages:1,total:0},jobs=group.items;
  const statusLabels={active:'In progress',attention:'Needs attention',ready:'Ready',monitoring:'Monitoring',waiting:'Waiting'};
  const date=value=>{const parsed=new Date(value);return value&&!Number.isNaN(parsed.valueOf())?parsed.toLocaleString(undefined,{month:'short',day:'numeric',hour:'numeric',minute:'2-digit'}):'';};
  return `<div class="activity-job-list">${jobs.map(job=>{
    const summary=[`${job.ready} of ${job.total} ready`,job.active?`${job.active} in progress`:'',job.waiting?`${job.waiting} waiting`:'',job.attention?`${job.attention} need attention`:'',job.monitoring?'Checking for new releases':''].filter(Boolean).join(' · ');
    return `<details class="workbench-title" data-activity-title="${Number(job.catalog_id)}"><summary class="activity-job-row"><span class="workbench-title-icon" aria-hidden="true">${icon(['movie','tv','anime'].includes(job.kind)?'movie':'book')}</span><span class="workbench-title-label"><strong>${escape(job.title)}</strong><small>${escape(labels[job.kind]||job.kind)} · ${escape(summary)}</small><time datetime="${escape(job.updated)}">Updated ${escape(date(job.updated))}</time></span><span class="activity-state ${Object.hasOwn(statusLabels,job.state)?job.state:'waiting'}">${statusLabels[job.state]||'Waiting'}</span><span class="workbench-row-chevron" aria-hidden="true">›</span></summary><div class="workbench-detail-results" aria-live="polite"><p>Loading jobs…</p></div></details>`;
  }).join('')||`<div class="activity-empty">${icon('requests')}<h3>${activityFilters.q||activityFilters.kind?'No matching titles':activityFilters.status==='current'?'You’re all caught up':'No titles in this view'}</h3><p>${activityFilters.q||activityFilters.kind?'Try a different search or media type.':'Use the status filter to browse completed jobs or other activity.'}</p></div>`}</div>
    <nav class="activity-pagination" aria-label="Job pages"><span>${group.total?`${(group.page-1)*group.pageSize+1}–${Math.min(group.page*group.pageSize,group.total)} of ${group.total} titles`:'0 titles'}</span><div><button class="secondary" data-activity-page="${group.page-1}" ${group.page<=1?'disabled':''} aria-label="Previous job page">←</button><span>Page ${group.page} of ${group.pages}</span><button class="secondary" data-activity-page="${group.page+1}" ${group.page>=group.pages?'disabled':''} aria-label="Next job page">→</button></div></nav>`;
}
async function refreshActivityJobs(keepOpen=false){
  clearTimeout(activitySearchTimer);
  const version=++activityVersion,renderId=state.renderId,target=$('#activity-results');if(!target||state.view!=='activity')return;
  target.setAttribute('aria-busy','true');
  try{
    const data=await api(activityUrl());if(version!==activityVersion||renderId!==state.renderId||state.view!=='activity')return;
    const open=keepOpen?new Map(Array.from(target.querySelectorAll('[data-activity-title][open]'), row=>[row.dataset.activityTitle,row.dataset.page||'1'])):new Map();
    activityFilters.page=data.jobGroups.page;target.innerHTML=activityJobsMarkup(data);
    const metrics=$('#activity-metrics');if(metrics)metrics.innerHTML=activityMetrics(data);
    for(const row of target.querySelectorAll('[data-activity-title]')){
      if(open.has(row.dataset.activityTitle)){row.dataset.page=open.get(row.dataset.activityTitle);row.open=true;}
    }
  }catch(error){if(version===activityVersion&&renderId===state.renderId)toast(error.message);}
  finally{if(version===activityVersion)target.removeAttribute('aria-busy');}
}
function activityMetrics(data){
  const states=new Map((data.states||[]).map(row=>[row.state,Math.max(0,Number(row.count)||0)]));
  const count=keys=>keys.reduce((total,key)=>total+(states.get(key)||0),0);
  const metrics=[['In progress',count(['searching','expanding','submitting','downloading','downloaded','importing']),'active'],['Waiting',count(['requested','queued','waiting','paused','manual','retrying','monitoring']),'waiting'],['Ready',count(['available','ready']),'ready'],['Needs attention',count(['failed','error','blocked','uncertain']),'attention']];
  return metrics.map(([label,value,kind])=>`<div class="activity-metric ${kind}"><span>${label}</span><strong>${value.toLocaleString()}</strong></div>`).join('');
}
function activityMarkup(data){
  activityFilters.page=data.jobGroups?.page||1;
  const date=value=>{const parsed=new Date(value);return value&&!Number.isNaN(parsed.valueOf())?parsed.toLocaleString(undefined,{month:'short',day:'numeric',hour:'numeric',minute:'2-digit'}):'';};
  const actions=data.recentActions||[],enabled=!!data.downloadsEnabled;
  return `<div class="activity-page workbench-page"><div class="workbench-tools"><a class="secondary" href="/settings/blocklist" data-nav="blocklist">Release history</a><button class="secondary" type="button" data-activity-refresh>Refresh jobs</button></div>
    <section class="activity-engine" aria-label="Download engine status">
      <div><span class="activity-running ${enabled?'is-running':'is-paused'}">${enabled?'Downloads enabled':'New downloads paused'}</span><p>${enabled?'Requests are being matched to your quality and language preferences.':'Existing downloads and your library stay in place.'}</p></div>
      <button class="secondary" data-engine-toggle="${!enabled}">${enabled?'Pause new downloads':'Resume downloads'}</button>
    </section>
    <div id="activity-metrics" class="activity-metrics" aria-label="Job summary">${activityMetrics(data)}</div>
    <div class="activity-columns">
      <section class="activity-panel activity-recent"><header><h2>Download activity</h2><span>Open a title to see its jobs</span></header>
        <div class="activity-filters"><label>Show<select id="activity-status">${Object.entries({current:'Current jobs',active:'In progress',waiting:'Waiting / monitoring',attention:'Needs attention',completed:'Completed',all:'All jobs'}).map(([key,label])=>`<option value="${key}" ${activityFilters.status===key?'selected':''}>${label}</option>`).join('')}</select></label><label>Media type<select id="activity-kind"><option value="">All media</option>${Object.entries(labels).filter(([key])=>key!=='all').map(([key,label])=>`<option value="${key}" ${activityFilters.kind===key?'selected':''}>${label}</option>`).join('')}</select></label><label class="activity-search">Find a title or job #<input id="activity-search" type="search" maxlength="150" placeholder="Search jobs…" value="${escape(activityFilters.q)}"></label></div>
        <div id="activity-results" aria-live="polite">${activityJobsMarkup(data)}</div>
      </section>
      <section class="activity-panel activity-maintenance"><header><h2>Maintenance</h2></header>
        <div class="activity-maintenance-item"><div class="activity-action-icon">${icon('book')}</div><h3>Library status</h3><p>Check your connected libraries and update which titles are already available.</p><button class="secondary" id="refresh-inventory">Refresh library matches</button></div>
        <div class="activity-maintenance-item"><div class="activity-action-icon">${icon('search')}</div><h3>Catalog cache <span>${Math.max(0,Number(data.cacheEntries)||0).toLocaleString()} entries</span></h3><p>Fetch fresh title information on the next visit. The first search afterward may take longer.</p><button class="secondary" id="clear-catalog-cache">Clear catalog cache</button></div>
        <p class="activity-preservation">These actions keep your media files and request history.</p>
      </section>
    </div>
    <details class="activity-history"><summary><span>Administrative history</span><span>${actions.length?'Recent changes':'No changes yet'}</span></summary><div>${actions.slice(0,12).map(action=>`<div class="activity-history-row"><span>${escape(String(action.event||'Change').replaceAll('-',' '))}</span><time>${escape(date(action.created_at))}</time></div>`).join('')||'<p class="subtle">Administrative changes will be recorded here.</p>'}</div></details>
  </div>`;
}

async function communityPage(main,id){
  const view=state.view;
  const title={watchlist:'Saved for later',issues:'Issues',activity:'Activity & maintenance',blocklist:'Blocklists & release history'}[view];
  const shell=content=>['activity','blocklist'].includes(view)?settingsPage(title,view==='activity'?'Follow requests and keep your library up to date.':'Keep unwanted titles and specific releases out of future searches.',content):intro(title,view==='watchlist'?'Your private watchlist. Saving a title does not request it.':'Report a problem and follow replies. Only you and authorized issue managers see your reports.')+content;
  main.innerHTML=shell('<p class="subtle">Loading…</p>');
  try{
    const data=await api(view==='watchlist'?'/api/watchlist?page='+(state.requestPage||1):view==='issues'?'/api/issues?state='+(state.issueFilter||'open')+'&page='+(state.requestPage||1):view==='activity'?activityUrl():'/api/admin/'+view);if(id!==state.renderId)return;
    if(view==='watchlist')main.innerHTML=shell((!state.demo&&availableKinds().some(k=>['book','audiobook','manga','manhwa','comic','webtoon'].includes(k))?'<button class="secondary" data-reading-shelves="">My reading shelves</button>':'')+(data.items.length?'<div class="grid">'+data.items.map(card).join('')+'</div>':'<div class="empty"><h2>Keep a few ideas for later</h2><p>Open a title and choose Save for later.</p></div>')+requestPagination(data));
    if(view==='issues')main.innerHTML=shell('<div class="chips">'+['open','resolved','all'].map(value=>`<button class="chip ${(state.issueFilter||'open')===value?'active':''}" data-issue-filter="${value}">${value==='open'?'Open':value==='resolved'?'Resolved':'All issues'}</button>`).join('')+'</div>'+((data.items||[]).map(item=>`<button class="issue-row" data-issue="${item.id}"><span><strong>${escape(item.title)}</strong><small>${escape(data.types[item.type]||item.type)}${state.user.admin&&item.owner?' · '+escape(item.owner):''}</small><span>${escape(item.body.slice(0,160))}</span></span><span class="status">${item.state==='open'?'Open':'Resolved'}</span></button>`).join('')||'<p class="subtle">No issues in this view.</p>')+requestPagination(data));
    if(view==='blocklist')main.innerHTML=shell((data.items||[]).map(item=>`<div class="blocked-row"><span><strong>${escape(item.title)}</strong><small>${labels[item.kind]}</small></span><button class="secondary" data-unblock="${item.id}">Unblock</button></div>`).join('')||'<p class="subtle">No titles are blocked. Administrators can block a title from its details.</p>');
    if(view==='blocklist'){
      const content=main.querySelector('.settings-body')||main;
      if(content.querySelector('.blocked-row'))content.querySelector('.blocked-row').insertAdjacentHTML('beforebegin','<h2>Blocked titles</h2>');
      const panel=document.createElement('section');panel.className='setup-panel';content.insertBefore(panel,content.querySelector(':scope > .settings-release'));void mountReleaseManagement(panel);
    }
    if(view==='activity')main.innerHTML=shell(activityMarkup(data));
  }catch(error){if(id===state.renderId)main.innerHTML=shell('<p class="subtle">'+escape(error.message)+'</p>');}
}

async function showIssue(identity){
  const version=beginDialog({push:true});$('#detail-content').innerHTML='<section class="issue-dialog"><p>Loading replies…</p></section>';
  try{
    const data=await api('/api/issues/'+identity);if(!$('#detail-dialog').open||version!==dialogVersion)return;
    $('#detail-content').innerHTML=`<section class="issue-dialog"><button class="close-dialog" data-close aria-label="Close issue">${icon('close')}</button><span class="eyebrow">${data.issue.state==='open'?'Open issue':'Resolved issue'}</span><h2>${escape(data.title)}</h2><p class="issue-body">${escape(data.issue.body)}</p><div class="issue-comments">${data.comments.map(comment=>`<div><small>${escape(comment.author||(comment.byYou?'You':'Private reply'))} · ${escape(new Date(comment.created_at).toLocaleString())}</small><p>${escape(comment.body)}</p></div>`).join('')}</div><form id="issue-comment-form" data-identity="${identity}"><label>Add a reply<textarea name="body" required minlength="3" maxlength="3000" rows="3" ${data.canReply===false?'disabled':''}></textarea></label><div class="dialog-actions"><button class="primary" type="submit" ${data.canReply===false?'disabled':''}>Send reply</button>${data.canResolve||data.issue.state==='resolved'?`<button class="secondary" type="button" data-issue-state="${data.issue.state==='open'?'resolved':'open'}" data-identity="${identity}">${data.issue.state==='open'?'Mark resolved':'Reopen issue'}</button>`:''}</div></form></section>`;
  }catch(error){$('#detail-content').innerHTML='<section class="issue-dialog"><p>'+escape(error.message)+'</p></section>';}
}
function reportIssue(identity){
  beginDialog({push:true});$('#detail-content').innerHTML=`<section class="issue-dialog"><button class="close-dialog" data-close aria-label="Close issue report">${icon('close')}</button><span class="eyebrow">Report an issue</span><h2>${escape(state.cards.get(identity)?.title)}</h2><form id="issue-report-form" data-identity="${identity}"><label>What needs attention?<select name="type">${Object.entries({video:'Picture / video',audio:'Audio',subtitles:'Subtitles',missing:'Missing content',reading:'Reading / pages',metadata:'Title / metadata',other:'Something else'}).map(([value,label])=>`<option value="${value}">${label}</option>`).join('')}</select></label><label>What happened?<textarea name="body" required minlength="3" maxlength="3000" rows="5" placeholder="Which episode or chapter? What looks wrong?"></textarea></label><p class="subtle">Only you and administrators can read this report. Keep passwords and keys out of it.</p><button class="primary" type="submit">Report issue</button></form></section>`;
}

async function showDetails(identity,nested=false) {
  // Queue rows can reference titles outside the current view's card cache.
  if (!Number.isSafeInteger(identity) || identity <= 0) return;
  const version=beginDialog({reset:!nested,push:nested,title:true});lastTitle=identity;
  const dialog = $('#detail-dialog');
  $('#detail-content').innerHTML = '<div class="detail"><p class="subtle">Loading title details…</p></div>';
  dialog.showModal();
  try {
    const result = await api('/api/catalog/'+identity);
    if (!dialog.open||version!==dialogVersion) return;
    const item = result.item;
    if (typeof item.seasons === 'string' && /^\d+$/.test(item.seasons)) item.seasons=Number(item.seasons);
    state.cards.set(identity,item);
    const requestLanguage=result.requestLanguage;
    const languageName=requestLanguage?(result.languageNames?.[requestLanguage.language]||requestLanguage.language):'';
    const video=['movie','tv','anime'].includes(item.kind);
    const summary=result.requestSummary||{};
    const total=Number(summary.total||0),ready=Number(summary.ready||0);
    const inLibrary=!!item.inLibrary;
    const inLibraryReady=inLibrary&&(item.availability==='available'||summary.state==='available'||(total>0&&ready>=total));
    const requested=!!result.requested||(!!item.requestedGlobally&&!inLibrary);
    // One status model: the eyebrow chip is the source (In library | Requested)
    // and the Status fact is the stage (Ready | partly ready | request stage).
    const factStatus=inLibrary?(inLibraryReady?'Ready':'Partly ready'):requested?(summary.state?(requestStates[summary.state]||summary.state):'Pending'):'Not requested';
    const eyebrowChip=inLibrary?'<span class="detail-requested detail-library">In library</span>':requested?'<span class="detail-requested">Requested</span>':'';
    const factRows = [
      ['Status', factStatus],
      item.destination ? ['Destination', item.destination] : null,
      languageName ? ['Language', languageName] : null,
      (item.sourceBindings||[]).length ? ['Sources', (item.sourceBindings||[]).map(source=>source.name).join(', ')] : null,
    ].filter(Boolean);
    $('#detail-content').innerHTML = `<article class="detail hx-detail ${item.kind==='book'?'hx-detail-book':''} ${item.backdrop?'with-backdrop':''}">
      <div class="hx-masthead" aria-hidden="true">${item.backdrop?`<img src="${escape(item.backdrop)}" alt="" referrerpolicy="no-referrer">`:''}<div class="hx-masthead-scrim"></div></div>
      <button class="detail-save" data-watch-title="${identity}" data-watch-enabled="${!result.watchlisted}" aria-label="${result.watchlisted?'Remove from saved titles':'Save for later'}" title="${result.watchlisted?'Saved':'Save for later'}">${result.watchlisted?'✓':icon('book')}</button><button class="close-dialog" data-close aria-label="Close details">${icon('close')}</button>
      <div class="hx-detail-grid">
      <div class="detail-cover hx-detail-cover">${item.cover ? `<img class="detail-poster" src="${escape(item.cover)}" alt="" referrerpolicy="no-referrer">` : ''}</div>
      <div class="detail-heading hx-detail-head"><div class="eyebrow">${escape(labels[item.kind])}${eyebrowChip}</div><h2>${escape(item.title)}</h2><div class="detail-facts">${[item.year,item.certification,item.runtime?item.runtime+' min':'',item.seasons?item.seasons+(item.seasons===1?' season':' seasons'):'',item.rating?'★ '+Number(item.rating).toFixed(1):''].filter(Boolean).map(v=>`<span>${escape(v)}</span>`).join('')}</div><div class="detail-meta">${escape((item.genres || item.subjects || []).slice(0,4).join(' · '))}${(item.authors||[]).length?'<br>'+escape(item.authors.join(', ')):''}</div>${item.tagline?`<p class="detail-tagline">${escape(item.tagline)}</p>`:''}<div class="detail-primary-actions">${(result.nativeBook||result.readers?.length)?`<button class="primary" data-reading-title="${identity}">${['manga','manhwa','webtoon'].includes(item.kind)?'Read chapters':item.kind==='audiobook'?'Listen now':'Read now'}</button>`:['tv','anime'].includes(item.kind)?(result.requestId&&inLibraryReady?`<button class="primary" data-request-files="${result.requestId}">Open files</button>`:`<button class="primary" data-request-options="${identity}" ${result.acquisitionPaused?'disabled':''}>${result.acquisitionPaused?'Acquisition paused':result.requested?'Manage request':'Request'}</button>`):result.requestId?(result.requestSummary?.ready||result.requestSummary?.state==='available'?`<button class="primary" data-request-files="${result.requestId}">${['manga','manhwa','webtoon'].includes(item.kind)?'View chapters':'Open files'}</button>`:`<button class="primary" data-request-options="${identity}" data-request-identity="${result.requestId}">Manage request</button>`):video?`<button class="primary" data-request-options="${identity}" ${result.acquisitionPaused?'disabled':''}>${result.acquisitionPaused?'Acquisition paused':'Request'}</button>`:`<button class="primary" data-request="${identity}" ${result.requested||result.acquisitionPaused?'disabled':''}>${result.acquisitionPaused?'Acquisition paused':result.requested?'Requested':item.requestedGlobally&&!item.inLibrary?'Follow request':['manga','manhwa','webtoon'].includes(item.kind)?'Add series to library':'Add to library'}</button>`}${['manga','manhwa','webtoon'].includes(item.kind)?`<button class="secondary" data-chapters="${identity}">Browse chapters</button>`:''}${video?'':`<button class="secondary" data-request-options="${identity}">Request options</button>`}${result.collectionAvailable?`<button class="secondary" data-collections="${identity}">${item.kind==='movie'?'Collection':'Series & author'}</button>`:''}<div class="detail-more-wrap"><button class="secondary detail-more-button" id="detail-more-toggle" aria-haspopup="menu" aria-expanded="false" aria-controls="detail-more-menu" aria-label="More title actions">•••</button><div id="detail-more-menu" class="detail-more-menu" role="menu" hidden>${result.requestId&&(result.requestSummary?.ready||result.requestSummary?.state==='available')?`<button role="menuitem" data-request-files="${result.requestId}">Download / open files</button>`:''}${video&&(item.provider==='tmdb'||state.demo)?`<button role="menuitem" data-watch-providers="${identity}">Where to watch</button>`:''}<button role="menuitem" data-help-topic="title-details">Help with this title</button><button role="menuitem" data-report-title="${identity}">Report an issue</button><button role="menuitem" data-feedback="1" data-feedback-title="${identity}">Recommend more like this</button><button role="menuitem" data-feedback="-1" data-feedback-title="${identity}">Show fewer like this</button>${state.user.admin?`<div class="detail-menu-label">Administration</div>${video?`<button role="menuitem" data-organize-library="${item.catalogId}">Organize existing video files…</button><button role="menuitem" data-move-library="${item.catalogId}" data-media-kind="${escape(item.kind)}">Move video files…</button><button role="menuitem" data-subtitles-title="${item.catalogId}">Find subtitles</button><button role="menuitem" data-subtitles-queue="${item.catalogId}">Queue missing subtitles</button><button role="menuitem" data-subtitles-title="${item.catalogId}" data-subtitles-upgrade>Find alternate subtitles…</button><button role="menuitem" data-adjust-local-subtitle="${item.catalogId}">Adjust or export subtitles…</button><a role="menuitem" href="/settings/subtitles?title=${item.catalogId}">Subtitle preferences</a>`:''}<button role="menuitem" data-request-for="${identity}">Request for a member…</button>${item.provider==='suwayomi'&&!item.nativeMigration?`<button role="menuitem" data-native-migration="${identity}">Review built-in source…</button>`:''}<button role="menuitem" data-manual-request="${identity}" ${result.requestId?'data-existing-request="'+result.requestId+'"':''}>Choose a different version</button><button role="menuitem" data-audience-title="${identity}">Audience rating</button><button role="menuitem" data-release-override="${identity}">Release timing…</button>${item.inLibrary?`<button role="menuitem" class="danger-text" data-remove-library="${identity}">Delete from library…</button>`:''}${result.acquisitionPaused?`<button role="menuitem" data-resume-title="${identity}" data-resume-title-name="${escape(item.title)}">Resume acquisition…</button>`:''}<button role="menuitem" data-block-title="${identity}">Block title</button>`:''}</div></div></div></div>
      <div class="detail-description hx-detail-story" tabindex="0" aria-label="Description"><p>${escape(item.description || 'Further details are not available from this catalog yet.')}</p>${item.trailer?`<a class="secondary detail-trailer" href="${escape(item.trailer)}" target="_blank" rel="noopener noreferrer">▶ Watch trailer</a>`:''}${item.cast?.length?`<div class="detail-cast"><h3>Cast</h3><div>${item.cast.map(person=>`<button class="cast-person" type="button" ${Number.isInteger(person.id)?`data-person="${person.id}"`:'disabled'}>${person.image?`<img src="${escape(person.image)}" alt="" loading="lazy" referrerpolicy="no-referrer">`:'<span class="cast-placeholder"></span>'}<strong>${escape(person.name)}</strong><small>${escape(person.character)}</small></button>`).join('')}</div></div>`:''}</div>
      <div class="hx-facts" role="group" aria-label="Title details">${factRows.map(([key,value])=>`<div class="hx-fact"><span class="k">${escape(key)}</span><span class="v">${escape(value)}</span></div>`).join('')}</div>
      <footer class="detail-footer hx-detail-footer"><div class="detail-sources">${(item.sourceBindings||[]).map(source=>`<span>${escape(source.name)}${source.familyOnly&&!state.contentPolicy?.matureSources?' · Family mode':''}</span>`).join('')}</div><div class="detail-destination"><strong>${escape(item.destination)}</strong>${languageName?`<span class="detail-language">${escape(languageName)}${video&&item.language&&item.language!==requestLanguage?.language?' · Original + preferred audio/subtitles':''}</span>`:''}</div>${!state.downloadsEnabled?'<small class="detail-paused">New requests are paused.</small>':''}</footer>
      </div></article>`;
    if(!state.demo&&['book','audiobook','manga','manhwa','comic','webtoon'].includes(item.kind))$('#detail-more-menu').insertAdjacentHTML('afterbegin',`<button role="menuitem" data-reading-shelves="${identity}">Save to reading shelf</button>`);
    if(result.audience)$('#detail-content .detail-description')?.insertAdjacentHTML('afterbegin',`<p class="subtle item-audience"><strong>Audience</strong> · ${escape(audienceText(result.audience))}</p>`);
    if(result.release)$('#detail-content .detail-description')?.insertAdjacentHTML('afterend',releaseBlock(result.release,item.kind));
    if(video)$('#detail-content .hx-detail-footer')?.insertAdjacentHTML('afterbegin',catalogTagDetails(item));
    if(result.breakdown?.items?.length){
      const b=result.breakdown,unit=b.breakdownType==='volumes'?'Volume':'Season';
      const readyCount=Number(b.summary?.available||0);
      const summaryText=b.breakdownType==='seasons'&&b.summary?.total===null
        ? `${readyCount} ${readyCount===1?'episode':'episodes'} ready · total unknown`
        : `${readyCount} of ${Number(b.summary?.total||0)} ${b.breakdownType==='volumes'?'chapters':'episodes'} ready`;
      $('#detail-content .hx-detail-footer')?.insertAdjacentHTML('afterbegin',`<section class="detail-breakdown"><h3>${unit} status</h3><p class="subtle">${summaryText}</p><ul>${b.items.map(row=>{const total=Number(row.episodeCount??row.chapterCount??0),ready=Number(row.availableEpisodes??row.availableChapters??0);return `<li><span>${escape(row.name||(unit+' '+(row.season??row.volume)))}</span><span class="cine-pill cine-pill-${row.status==='complete'?'available':row.status==='partial'?'requested':'failed'}">${ready}/${total||'?'}</span></li>`}).join('')}</ul></section>`);
    }
    if(state.user.admin&&['tv','anime'].includes(item.kind))$('#detail-more-menu').insertAdjacentHTML('beforeend',`<button role="menuitem" data-episode-numbering="${item.catalogId}">Episode numbering…</button>`);
  } catch(error) {if(version!==dialogVersion||!$('#detail-dialog').open)return;
    $('#detail-content').innerHTML = `<div class="detail"><button class="close-dialog" data-close aria-label="Close details">${icon('close')}</button><p class="subtle">${escape(error.message)}</p></div>`;
  }
}

async function showLibraryRemoval(identity){
  const version=beginDialog({push:true});const dialog=$('#detail-dialog');if(!dialog.open)dialog.showModal();
  $('#detail-content').innerHTML='<section class="library-removal"><h2>Review library removal</h2><p class="subtle">Finding matched files and checking their writable folders…</p></section>';
  try{
    const plan=await api('/api/admin/catalog/'+identity+'/removal-preview',{method:'POST',body:{}});
    if(version!==dialogVersion||!dialog.open)return;
    $('#detail-content').innerHTML=`<section class="library-removal"><button class="close-dialog" data-close aria-label="Cancel library removal">${icon('close')}</button><h2>${plan.retentionDays?'Move to recycle bin':'Permanently delete from library'}</h2><h3>${escape(plan.title)}</h3><p class="removal-warning">These are shared library files. Removing them affects every app using those files. Another media manager may download them again unless its monitoring is handled separately.</p><button type="button" class="help-context-button" data-help-topic="running-alongside-other-managers">? Help with shared folders</button><div class="removal-summary"><strong>${plan.fileCount} matched ${plan.fileCount===1?'file':'files'}</strong><span>${(plan.bytes/1024**3).toFixed(2)} GiB in this library</span><small>${plan.retentionDays?'Recoverable for '+plan.retentionDays+' days. Space is reclaimed after permanent deletion.':'Immediate deletion · cannot be restored. Estimated reclaimable: '+(plan.estimatedReclaimedBytes/1024**3).toFixed(2)+' GiB; shared hardlinks may reclaim less.'}</small></div><p class="subtle">${escape(plan.message)}</p>${plan.activeDownloads?'<p class="removal-warning">This title has an active download or import. Wait for it to finish, then preview again.</p>':''}${!plan.fileCount?'<p class="subtle">No matched files are available for removal. Check the library connection and refresh matches.</p>':''}<details class="removal-file-list"><summary>Review exact files</summary><ul>${plan.files.map(file=>`<li><code>${escape(file.name)}</code>${file.sharedLink?'<small>Shared hardlink · other copies stay intact</small>':''}</li>`).join('')}</ul></details><form id="library-removal-form" data-identity="${identity}" data-plan="${escape(plan.planId)}" data-title="${escape(plan.title)}"><label>Type the title to confirm<input name="confirmation" autocomplete="off" spellcheck="false" required ${plan.canDelete?'':'disabled'}></label><div class="dialog-actions"><button class="secondary" type="button" data-dialog-back>Keep library files</button><button class="danger" type="submit" data-allowed="${plan.canDelete}" disabled>${plan.retentionDays?'Move to recycle bin':'Permanently delete files'}</button></div><p class="subtle" role="status" id="library-removal-result">${plan.retentionDays?'Restore is available in Settings → Recycle bin until retention expires.':'The admin has selected immediate deletion. These files will not be recoverable from Stories on Hand.'} Request history and recommendation signals are kept. Automatic acquisition will stay off until an admin resumes it.</p></form></section>`;
  }catch(error){if(version===dialogVersion&&dialog.open)$('#detail-content').innerHTML=`<section class="library-removal"><button class="close-dialog" data-close aria-label="Close">${icon('close')}</button><h2>Library files kept</h2><p>${escape(error.message)}</p><button class="secondary" data-dialog-back>Back to title</button></section>`;}
}
document.addEventListener('click',event=>{
  if(event.target.closest('[data-dialog-back]')){backInDialog();return;}
  const remove=event.target.closest('[data-remove-library]');if(remove){showLibraryRemoval(Number(remove.dataset.removeLibrary));return;}
  const resume=event.target.closest('[data-resume-title]');if(resume){
    beginDialog({push:true});$('#detail-content').innerHTML=`<section class="library-removal"><button class="close-dialog" data-close aria-label="Cancel">${icon('close')}</button><h2>Resume acquisition?</h2><p class="subtle">Existing requests for this title can search and download again. Type the title to confirm.</p><form id="resume-title-form" data-identity="${resume.dataset.resumeTitle}" data-title="${escape(resume.dataset.resumeTitleName)}"><label>${escape(resume.dataset.resumeTitleName)}<input name="confirmation" required autocomplete="off"></label><div class="dialog-actions"><button type="button" class="secondary" data-dialog-back>Keep paused</button><button class="primary" type="submit">Resume acquisition</button></div></form></section>`;
  }
});
document.addEventListener('input',event=>{
  const form=event.target.closest('#library-removal-form');if(!form)return;
  const button=form.querySelector('[type=submit]');button.disabled=button.dataset.allowed!=='true'||form.elements.confirmation.value!==form.dataset.title;
});
document.addEventListener('submit',async event=>{
  if(!['library-removal-form','resume-title-form'].includes(event.target.id))return;
  event.preventDefault();const form=event.target,button=form.querySelector('[type=submit]');button.disabled=true;
  try{
    const result=await api('/api/admin/catalog/'+form.dataset.identity+(form.id==='library-removal-form'?'/remove-library':'/resume-acquisition'),{method:'POST',body:{planId:form.dataset.plan,confirmation:form.elements.confirmation.value}});
    $('#detail-dialog').close();toast(result.message);render();
  }catch(error){toast(error.message);if(form.isConnected){button.disabled=false;if($('#library-removal-result'))$('#library-removal-result').textContent=error.message;}}
});

document.addEventListener('click',async event=>{
  const homeGroup=event.target.closest('[data-home-group]');if(homeGroup){state.homeGroup=homeGroup.dataset.homeGroup;render();return;}
  const activityPage=event.target.closest('[data-activity-page]');if(activityPage){activityFilters.page=Number(activityPage.dataset.activityPage);await refreshActivityJobs();return;}
  const jobPage=event.target.closest('button[data-job-page]');if(jobPage){const row=jobPage.closest('[data-activity-title]');if(row)await loadActivityDetail(row,Number(jobPage.dataset.jobPage));return;}
  if(event.target.closest('[data-activity-refresh]')){await refreshActivityJobs(true);return;}
  const monitor=event.target.closest('[data-monitor-collection]');if(monitor){monitor.disabled=true;try{const enabled=monitor.dataset.enable==='true';const result=await api('/api/collection-requests/'+monitor.dataset.monitorCollection+'/monitor',{method:'POST',body:{enabled}});const group=state.requestCollections?.find(g=>g.id===Number(monitor.dataset.monitorCollection));if(group){group.monitor.enabled=enabled?1:0;group.monitor.message='';viewCollectionRequest(group.id);}toast(result.message);}catch(error){toast(error.message);}finally{monitor.disabled=false;}return;}
  const reading=event.target.closest('[data-reading-title]');if(reading){await showReadingTitle(Number(reading.dataset.readingTitle));return;}
  const pdf=event.target.closest('[data-pdf-edition]');if(pdf){await window.openPdfReader?.(Number(pdf.dataset.pdfTitle),pdf.dataset.pdfEdition);return;}
  const comic=event.target.closest('[data-comic-edition]');if(comic){await window.openComicReader?.(Number(comic.dataset.comicTitle),comic.dataset.comicEdition);return;}
  const book=event.target.closest('[data-book-edition]');if(book){await readBook(Number(book.dataset.bookTitle),book.dataset.bookEdition,Number(book.dataset.bookChapter),Number(book.dataset.bookOffset),true);return;}
  const more=event.target.closest('#detail-more-toggle');
  if(more){
    const menu=$('#detail-more-menu');
    menu.hidden=!menu.hidden;
    more.setAttribute('aria-expanded',String(!menu.hidden));
    if(!menu.hidden){
      const bounds=$('#detail-dialog').getBoundingClientRect();
      const anchor=more.parentElement.getBoundingClientRect();
      const above=anchor.top-Math.max(0,bounds.top)-20;
      const below=Math.min(innerHeight,bounds.bottom)-anchor.bottom-20;
      menu.style.top=below>above?'calc(100% + 10px)':'auto';
      menu.style.bottom=below>above?'auto':'calc(100% + 10px)';
      menu.style.maxHeight=`${Math.min(430,Math.max(above,below))}px`;
      menu.querySelector('button').focus({preventScroll:true});
    }
    return;
  }
  if($('#detail-more-menu')&&!event.target.closest('.detail-more-wrap')){$('#detail-more-menu').hidden=true;$('#detail-more-toggle').setAttribute('aria-expanded','false');}
  const activeTitleMenu=$('#detail-more-menu');if(activeTitleMenu&&event.target.closest('#detail-more-menu button')){activeTitleMenu.hidden=true;$('#detail-more-toggle')?.setAttribute('aria-expanded','false');}
  const access=event.target.closest('[data-edit-access]');if(access){editAccess(Number(access.dataset.editAccess));return;}
  const watch=event.target.closest('[data-watch-title]');if(watch){watch.disabled=true;try{const enabled=watch.dataset.watchEnabled==='true',result=await api('/api/catalog/'+watch.dataset.watchTitle+'/watchlist',{method:'POST',body:{enabled}});watch.dataset.watchEnabled=String(!enabled);if(watch.classList.contains('detail-save')){watch.innerHTML=enabled?'✓':icon('book');watch.setAttribute('aria-label',enabled?'Remove from saved titles':'Save for later');watch.title=enabled?'Saved':'Save for later';}else watch.textContent=enabled?'✓ Saved':'Save for later';toast(result.message);}catch(error){toast(error.message);}finally{watch.disabled=false;}return;}
  const report=event.target.closest('[data-report-title]');if(report){reportIssue(Number(report.dataset.reportTitle));return;}
  const issue=event.target.closest('[data-issue]');if(issue){await showIssue(Number(issue.dataset.issue));return;}
  const issueFilter=event.target.closest('[data-issue-filter]');if(issueFilter){state.issueFilter=issueFilter.dataset.issueFilter;render();return;}
  const issueState=event.target.closest('[data-issue-state]');if(issueState){try{await api('/api/issues/'+issueState.dataset.identity+'/state',{method:'POST',body:{state:issueState.dataset.issueState}});$('#detail-dialog').close();navigate('issues');}catch(error){toast(error.message);}return;}
  const block=event.target.closest('[data-block-title]');if(block){beginDialog({push:true});$('#detail-content').innerHTML=`<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Cancel blocking">${icon('close')}</button><h2>Block this title?</h2><p class="subtle">It will be hidden from discovery and new acquisition. Existing files and downloads already running in your client are kept.</p><button class="primary" data-confirm-block="${block.dataset.blockTitle}">Block title</button></section>`;return;}
  const blockAction=event.target.closest('[data-confirm-block],[data-unblock]');if(blockAction){blockAction.disabled=true;try{const identity=blockAction.dataset.confirmBlock||blockAction.dataset.unblock,result=await api('/api/admin/catalog/'+identity+'/block',{method:'POST',body:{enabled:!!blockAction.dataset.confirmBlock}});toast(result.message);$('#detail-dialog').close();render();}catch(error){toast(error.message);blockAction.disabled=false;}return;}
  if(event.target.closest('#clear-catalog-cache')){try{const result=await api('/api/admin/cache/clear',{method:'POST',body:{}});toast(result.message);render();}catch(error){toast(error.message);}return;}
  const engineToggle=event.target.closest('[data-engine-toggle]');if(engineToggle){engineToggle.disabled=true;try{const result=await api('/api/admin/engine',{method:'POST',body:{enabled:engineToggle.dataset.engineToggle==='true'}});toast(result.message);render();}catch(error){toast(error.message);engineToggle.disabled=false;}return;}
  const seasons=event.target.closest('[data-seasons]');if(seasons){await showSeasonPicker(Number(seasons.dataset.seasons),seasons.dataset.manual==='true');return;}
  if(event.target.closest('[data-request-page]')){navigate(state.view,{kind:state.kind,page:Number(event.target.closest('[data-request-page]').dataset.requestPage)});return;}
  const arrUndo=event.target.closest('[data-arr-undo]');
  if(arrUndo){
    arrUndo.disabled=true;
    try{const result=await api('/api/admin/migration/arr/'+encodeURIComponent(arrUndo.dataset.arrUndo)+'/undo',{method:'POST',body:{confirmed:true}});toast(result.message);await refreshArrHistory(arrUndo.closest('#arr-history'));}
    catch(error){toast(error.message);}finally{arrUndo.disabled=false;}
    return;
  }
  if(event.target.closest('#start-history-import')){const button=event.target.closest('#start-history-import');button.disabled=true;const preview=button.closest('#migration-preview');const body=preview?{sourceAccounts:[...preview.querySelectorAll('[name="seerr-source-account"]:checked')].map(input=>Number(input.value)),watchlist:!!preview.querySelector('#seerr-include-watchlist')?.checked,blocklist:!!preview.querySelector('#seerr-include-blocklist')?.checked,permissions:!!preview.querySelector('#seerr-include-permissions')?.checked}:{};try{await api('/api/admin/migration/seerr/'+encodeURIComponent(state.migrationPlan)+'/start',{method:'POST',body});if($('#migration-preview'))$('#migration-preview').innerHTML='';await pollMigration();}catch(error){toast(error.message);button.disabled=false;}return;}
  if(event.target.closest('#refresh-inventory')){try{const result=await api('/api/admin/library/inventory/refresh',{method:'POST',body:{}});toast(result.message);}catch(error){toast(error.message);}return;}
  if(event.target.closest('#load-more-browse')){event.target.closest('button').disabled=true;await loadBrowsePage();return;}
  const chart=event.target.closest('[data-top-kind]');if(chart){navigate('charts',{kind:chart.dataset.topKind,region:state.region||'world'});return;}
  const chartKind=event.target.closest('[data-chart]');if(chartKind){navigate('charts',{kind:chartKind.dataset.chart,region:state.region});return;}
  const carousel=event.target.closest('[data-carousel]');if(carousel){const row=document.getElementById(carousel.dataset.carousel);row.scrollBy({left:Number(carousel.dataset.carouselDirection)*Math.max(180,row.clientWidth*.8),behavior:matchMedia('(prefers-reduced-motion:reduce)').matches?'instant':'smooth'});return;}
  const settingsMenu=event.target.closest('.settings-menu-toggle');
  if(settingsMenu){const open=settingsMenu.getAttribute('aria-expanded')!=='true';settingsMenu.setAttribute('aria-expanded',String(open));settingsMenu.closest('.settings-menu').classList.toggle('open',open);return;}
  const chapters=event.target.closest('[data-chapters]');if(chapters){await showChapters(Number(chapters.dataset.chapters));return;}
  const chapterPage=event.target.closest('[data-chapter-page]');if(chapterPage){await showChapters(Number(chapterPage.dataset.chapterTitle),Number(chapterPage.dataset.chapterPage));return;}
  if(event.target.closest('[data-retry-view]')){render();return;}
  if(event.target.closest('#sync-users')){const button=$('#sync-users');button.disabled=true;try{const result=await api('/api/admin/users/sync',{method:'POST',body:{}});toast(result.message);setTimeout(()=>{if(state.view==='users')render();},2500);}catch(error){toast(error.message);button.disabled=false;}return;}
  const review=event.target.closest('[data-review-users]');
  if(review){reviewUsers(review.dataset.reviewUsers.split(',').map(Number));return;}
  const link=event.target.closest('[data-link-user]');
  if(link){reviewUsers([Number(link.dataset.linkUser)]);return;}
  const content=event.target.closest('[data-edit-content]');
  if(content){editContentPolicy(Number(content.dataset.editContent));return;}
  const audience=event.target.closest('[data-audience-title]');
  if(audience){editTitleAudience(Number(audience.dataset.audienceTitle));return;}
  const audienceHandoff=event.target.closest('[data-audience-sync]');
  if(audienceHandoff){await previewAudienceSync(audienceHandoff.dataset.audienceSync);return;}
  const merge=event.target.closest('[data-merge-target]');
  if(merge){merge.disabled=true;try{const result=await api('/api/admin/users/merge',{method:'POST',body:{targetId:Number(merge.dataset.mergeTarget),sourceIds:[Number($('#merge-source').value)],confirmed:true}});toast(result.message);$('#detail-dialog').close();render();}catch(error){toast(error.message);merge.disabled=false;}return;}
  const collections=event.target.closest('[data-collections]');
  if(collections){const identity=Number(collections.dataset.collections),item=state.cards.get(identity);if(item?.movieCollection){state.collectionRoot=identity;await previewCollection('tmdb:collection:'+item.movieCollection.id);}else await showCollections(identity);return;}
  const preview=event.target.closest('[data-preview-collection]');
  if(preview){await previewCollection(preview.dataset.previewCollection);return;}
  const requestCollection=event.target.closest('[data-request-collection]');
  if(requestCollection){requestCollection.disabled=true;try{const result=await api('/api/catalog/'+state.collectionRoot+'/collections/request',{method:'POST',body:{ref:requestCollection.dataset.requestCollection,knownOnly:requestCollection.dataset.knownOnly==='true'}});$('#detail-dialog').close();toast(result.message);navigate('requests');}catch(error){toast(error.message);requestCollection.disabled=false;}return;}
  const viewCollection=event.target.closest('[data-view-collection]');
  if(viewCollection){viewCollectionRequest(Number(viewCollection.dataset.viewCollection));return;}
  const deleteCollection=event.target.closest('[data-delete-collection]');
  if(deleteCollection){$('#detail-content').innerHTML=`<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Cancel">${icon('close')}</button><h2>Delete this collection request?</h2><p class="subtle">Requests created only for this collection are removed. Pre-existing individual requests, files, seeding and client downloads stay in place.</p><div class="dialog-actions"><button class="secondary" data-close>Keep collection</button><button class="danger" data-confirm-delete-collection="${deleteCollection.dataset.deleteCollection}">Delete collection</button></div></section>`;$('#detail-dialog').showModal();return;}
  const confirmCollection=event.target.closest('[data-confirm-delete-collection]');
  if(confirmCollection){confirmCollection.disabled=true;try{const result=await api('/api/collection-requests/'+confirmCollection.dataset.confirmDeleteCollection,{method:'DELETE',body:{}});$('#detail-dialog').close();toast(result.message);render();}catch(error){toast(error.message);confirmCollection.disabled=false;}return;}
  const requestFor=event.target.closest('[data-request-for]');
  if(requestFor){
    const catalogId=Number(requestFor.dataset.requestFor),epoch=state.authEpoch;
    const content=$('#detail-content');
    content.innerHTML=`<form class="confirm-dialog" id="request-member-form"><button type="button" class="close-dialog" data-close aria-label="Close">${icon('close')}</button><h2>Request for a member</h2><p>Their content limits, category allowance and approval settings apply. This requests the full title.</p><label>Find member<input type="search" name="search"></label><label>Member<select name="member" required></select></label><p role="status"></p><button class="primary" type="submit" disabled>Save request</button></form>`;
    const form=content.firstElementChild, status=form.querySelector('[role=status]'),submit=form.querySelector('[type=submit]');
    let generation=0,timer,saving=false;
    const active=()=>epoch===state.authEpoch&&form.isConnected&&$('#detail-dialog').open;
    async function members(){
      const sequence=++generation;submit.disabled=true;
      try{
        const result=await api('/api/admin/request-members?'+new URLSearchParams({q:form.elements.search.value}));
        if(!active()||sequence!==generation)return;
        form.elements.member.replaceChildren(new Option('Choose a member',''),...result.items.map(member=>new Option(member.name,String(member.id))));
        status.textContent=result.more?'Type a name to narrow the list.':result.items.length?'':'No eligible members found.';
        submit.disabled=saving||!result.items.length;
      }catch(error){if(active()&&sequence===generation)status.textContent=error.message;}
    }
    form.elements.search.oninput=()=>{generation++;submit.disabled=true;clearTimeout(timer);timer=setTimeout(members,200);};
    form.onsubmit=async e=>{
      e.preventDefault();if(!active()||saving||submit.disabled||!form.elements.member.value)return;
      saving=true;submit.disabled=true;form.elements.search.disabled=true;form.elements.member.disabled=true;
      try{
        const result=await api('/api/admin/catalog/'+catalogId+'/request-for',{method:'POST',body:{memberId:Number(form.elements.member.value)}});
        if(active()){$('#detail-dialog').close();toast(result.message);}
      }catch(error){if(active()){status.textContent=error.message;submit.disabled=false;}}
      finally{saving=false;if(active()){form.elements.search.disabled=false;form.elements.member.disabled=false;}}
    };
    await members();return;
  }
  const manual=event.target.closest('[data-manual-request]');
  if(manual){const identity=Number(manual.dataset.manualRequest);if(['tv','anime'].includes(state.cards.get(identity)?.kind)&&!manual.dataset.existingRequest){await showSeasonPicker(identity,true);return;}manual.disabled=true;try{let requestId=Number(manual.dataset.existingRequest)||null;if(!requestId){const result=await api('/api/requests',{method:'POST',body:{catalogId:identity,manual:true}});requestId=result.id;}await showReleases(requestId);}catch(error){toast(error.message);manual.disabled=false;}return;}
  const remove=event.target.closest('[data-delete-request]');
  if(remove){
    const dialog=$('#detail-dialog');
    $('#detail-content').innerHTML=`<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Cancel">${icon('close')}</button><h2>Delete this request?</h2><p>${escape(remove.dataset.requestName)}</p><p class="subtle">This removes it from Stories on Hand. Library files, seeding, and downloads already running in your client are kept. Stories on Hand stops taking further action for this request.</p><div class="dialog-actions"><button class="secondary" data-close>Keep request</button><button class="danger" data-confirm-delete="${remove.dataset.deleteRequest}">Delete request</button></div></section>`;dialog.showModal();return;
  }
  const confirmed=event.target.closest('[data-confirm-delete]');
  if(confirmed){confirmed.disabled=true;try{const result=await api('/api/requests/'+confirmed.dataset.confirmDelete,{method:'DELETE',body:{}});$('#detail-dialog').close();toast(result.message);render();}catch(error){toast(error.message);confirmed.disabled=false;}return;}
  const start=event.target.closest('[data-start-request]');
  if(start){start.disabled=true;try{const result=await api('/api/requests/'+start.dataset.startRequest+'/start',{method:'POST',body:{}});toast(result.message);render();}catch(error){toast(error.message);start.disabled=false;}return;}
  const remediate=event.target.closest('[data-request-remediate]');
  if(remediate){
    const action=remediate.dataset.remediateAction;
    if(action==='remove-blocklist'&&!window.confirm('Remove this request and blocklist its failed release? Existing library files are kept.'))return;
    remediate.disabled=true;
    try{const result=await api('/api/requests/'+Number(remediate.dataset.requestRemediate)+'/remediate',{method:'POST',body:{action}});toast(result.message);render();}
    catch(error){toast(error.message);remediate.disabled=false;}
    return;
  }
  const releases=event.target.closest('[data-releases]');
  if(releases){showReleases(Number(releases.dataset.releases));return;}
  if(event.target.closest('#search-releases')){await searchVersions();return;}
  const recover=event.target.closest('[data-recover-job]');
  if(recover){recover.disabled=true;try{const result=await api('/api/admin/jobs/'+recover.dataset.recoverJob+'/recover',{method:'POST',body:{confirmAbsent:recover.dataset.confirmAbsent==='true'}});if(result.needsConfirmation){const panel=recover.closest('section.setup-panel');panel.innerHTML=`<h3>No matching download found</h3><p class="subtle">${escape(result.message)}</p><button class="secondary" data-recover-job="${recover.dataset.recoverJob}" data-confirm-absent="true">I checked: no download is running</button>`;}else{toast(result.message);await showReleases(state.releaseRequest,state.releaseJob);render();}}catch(error){toast(error.message);recover.disabled=false;}return;}
  const automatic=event.target.closest('[data-auto-request]');
  if(automatic){automatic.disabled=true;try{const result=await api('/api/requests/'+automatic.dataset.autoRequest+'/start',{method:'POST',body:{}});$('#detail-dialog').close();toast(result.message);render();}catch(error){automatic.disabled=false;toast(error.message);}return;}
  const edit=event.target.closest('[data-edit-connection]');
  if(edit){editConnection(edit.dataset.editConnection);return;}
  if(event.target.closest('#test-connection')){await submitConnection(false);return;}
  const blockRelease=event.target.closest('[data-block-release]');
  if(blockRelease){const jobId=Number(state.releaseJob),releaseId=Number(blockRelease.dataset.blockRelease),requestId=state.releaseRequest;await reviewReleaseBlock(['candidate',jobId,releaseId],()=>showReleases(requestId,jobId));return;}
  const selectRelease=event.target.closest('[data-select-release]');
  if(selectRelease){
    if(state.releaseBusy){$('#release-results').innerHTML=`<div class="confirm-dialog"><h3>Switch this download?</h3><p class="subtle">Stories on Hand stops its current download and keeps its files before starting this version. Torrents managed by other apps cannot be stopped here, and completed copies keep seeding.</p><div class="dialog-actions"><button class="secondary" data-releases="${state.releaseRequest}">Keep current version</button><button class="primary" data-confirm-version="${selectRelease.dataset.selectRelease}">Switch version</button></div></div>`;return;}
    selectRelease.disabled=true;
    try{const result=await api('/api/admin/jobs/'+state.releaseJob+'/select',{method:'POST',body:{releaseId:Number(selectRelease.dataset.selectRelease)}});toast(result.message);$('#detail-dialog').close();render();}catch(error){selectRelease.disabled=false;if(error.needsConfirmation){state.releaseBusy=true;selectRelease.click();}else toast(error.message);}return;
  }
  const switchVersion=event.target.closest('[data-confirm-version]');
  if(switchVersion){switchVersion.disabled=true;try{const result=await api('/api/admin/jobs/'+state.releaseJob+'/select',{method:'POST',body:{releaseId:Number(switchVersion.dataset.confirmVersion),replace:true}});toast(result.message);$('#detail-dialog').close();render();}catch(error){toast(error.message);switchVersion.disabled=false;}return;}
  const files=event.target.closest('[data-request-files]');
  if(files){
    try{const data=await api('/api/requests/'+files.dataset.requestFiles+'/files');$('#detail-content').innerHTML=`<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Close files">${icon('close')}</button><h2>Your files</h2><p class="subtle">Open these in your preferred reader or player.</p><div class="file-links">${data.items.map(file=>`<a class="secondary" href="${escape(file.url)}">${escape(file.name)}</a>`).join('')||'<p>No files are ready yet.</p>'}</div></section>`;$('#detail-dialog').showModal();}catch(error){toast(error.message);}return;
  }
  const feedButton=event.target.closest('[data-feed-enabled]');if(feedButton){feedButton.disabled=true;try{const result=await api('/api/admin/release-feed',{method:'POST',body:{enabled:feedButton.dataset.feedEnabled==='true'}});toast(result.message);render();}catch(error){toast(error.message);feedButton.disabled=false;}return;}
  const engineButton=event.target.closest('[data-engine-enabled]');
  if(engineButton){engineButton.disabled=true;try{const result=await api('/api/admin/engine',{method:'POST',body:{enabled:engineButton.dataset.engineEnabled==='true'}});state.downloadsEnabled=result.downloadsEnabled;state.sharedLibrary=!!result.sharedLibrary;toast(result.message);renderNavigation();render();}catch(error){toast(error.message);engineButton.disabled=false;}return;}
  if(event.target.closest('#refresh-connections')){const button=$('#refresh-connections');button.disabled=true;await loadConnections(state.renderId);button.disabled=false;return;}
  if(event.target.closest('#oidc-login')){location.assign('/api/auth/oidc/start');return;}
  const mediaButton=event.target.closest('[data-media-login]');
  if(mediaButton){
    const provider=mediaButton.dataset.mediaLogin;
    if(provider==='plex'){
      mediaButton.disabled=true;
      try{const result=await api('/api/auth/plex/start',{method:'POST',body:{}});location.assign(result.authorizationUrl);}catch(error){toast(error.message);$('#login-error').textContent=error.message;$('#login-error').hidden=false;mediaButton.disabled=false;}
    }else{
      const changed=state.loginProvider!==provider;state.loginProvider=provider;
      if(changed){$('#username').value='';$('#password').value='';}
      $('#login-error').hidden=true;
      showLogin();
    }return;
  }
  const feedback=event.target.closest('[data-feedback]');
  if(feedback){
    try{const result=await api('/api/feedback',{method:'POST',body:{catalogId:Number(feedback.dataset.feedbackTitle),value:Number(feedback.dataset.feedback)}});toast(result.message);}catch(error){toast(error.message);}return;
  }
  if(event.target.closest('#sidebar-help, #mobile-sheet-help')){$('#help-open')?.click();$('#mobile-more-sheet')?.close();return;}
  if(event.target.closest('#mobile-more')){const sheet=$('#mobile-more-sheet');if(sheet&&!sheet.open)sheet.showModal();return;}
  if(event.target.closest('[data-close-more]')){$('#mobile-more-sheet')?.close();return;}
  const libraryTab=event.target.closest('[data-library-kind]');
  if (libraryTab) { event.preventDefault(); navigate('library',{kind:libraryTab.dataset.libraryKind,query:''}); return; }
  const nav=event.target.closest('[data-nav]');
  if (nav) { event.preventDefault(); $('#mobile-more-sheet')?.close(); navigate(nav.dataset.nav,{query:'',...(nav.dataset.kind?{kind:nav.dataset.kind}:{})}); return; }
  const filter=event.target.closest('[data-filter]');
  if (filter) { navigate(state.view,{kind:filter.dataset.filter,query:state.query}); return; }
  const browse=event.target.closest('[data-browse]');
  if (browse) { navigate(browse.dataset.browse==='all'?'home':browse.dataset.browse,{query:''}); return; }
  const title=event.target.closest('[data-title]');
  if (title) { showDetails(Number(title.dataset.title),!!title.closest('.collection-poster-grid')); return; }
  if (event.target.closest('[data-close]')) { $('#detail-dialog').close(); return; }
  const requestButton=event.target.closest('[data-request]');
  if (requestButton) {
    const identity=Number(requestButton.dataset.request);if(['tv','anime'].includes(state.cards.get(identity)?.kind)){await showSeasonPicker(identity);return;}
    requestButton.disabled=true;
    try { const result=await api('/api/requests',{method:'POST',body:{catalogId:Number(requestButton.dataset.request)}}); requestButton.textContent='Added';toast(result.message);$('#detail-dialog').close();navigate('library'); }
    catch(error) { requestButton.disabled=false; toast(error.message); }
    return;
  }
  const ownProfile=event.target.closest('[data-own-profile]');
  if(ownProfile){
    const profile=state.profileData.profiles.find(item=>item.id===Number(ownProfile.dataset.ownProfile));
    const definition=profile.definition;
    const qualities=definition.profile?.items?.filter(item=>item.allowed).map(item=>item.name)||[definition.preferredResolution+'p'];
    $('#detail-content').innerHTML=`<article class="profile-dialog"><button class="close-dialog" data-close aria-label="Close profile">${icon('close')}</button><div class="eyebrow">${profile.mediaTypes.map(kind=>labels[kind]).join(' · ')}</div><h2>${escape(profile.name)}</h2><p class="subtle">${escape(profile.description)}</p><div class="quality-list">${qualities.map(value=>`<span class="quality-badge">${escape(value)}</span>`).join('')}</div>${definition.targetSizeGB?`<p class="subtle">Target movie size: ${definition.targetSizeGB.join('–')} GB</p>`:''}<p class="subtle">Choose this profile as a default, or assign it to individual library folders. Your administrator controls when automatic acquisition is enabled.</p></article>`;
    const panel=$('#detail-content .profile-dialog');
    if(definition.arrMigration){
      if(!definition.acquisitionReady)panel.lastElementChild.textContent='Review-only draft. Unsupported rules are not used to download.';
      panel.insertAdjacentHTML('beforeend',`<details class="arr-quality-preview"><summary>Imported quality order and scores</summary>${arrProfileRules({tiers:definition.profile.items,scores:definition.arrFormatScores,issues:definition.arrIssues,cutoff:definition.profile.cutoff,minimumScore:definition.profile.minFormatScore})}</details>`);
    }
    if(!definition.arrMigration||definition.acquisitionReady){
      if(!definition.arrMigration)panel.insertAdjacentHTML('beforeend',profileQualityEditor(profile));
      panel.insertAdjacentHTML('beforeend',videoPolicyForm(profile)+profileDelaysForm(profile)+profileFormatsForm(profile));
      mountProfileQualityEditor(panel);
    }
    $('#detail-dialog').showModal();return;
  }
  const guideFilter=event.target.closest('[data-guide-filter]');
  if(guideFilter){state.guideFilter=guideFilter.dataset.guideFilter;renderGuideCatalog();return;}
  const guideProfile=event.target.closest('[data-guide-profile]');
  if(guideProfile){showGuideProfile(guideProfile.dataset.guideProfile);return;}
  const reviewGuide=event.target.closest('[data-review-guide]');
  if(reviewGuide){try{const values=guideReviewValues();showGuideProfile(reviewGuide.dataset.reviewGuide,values);}catch(error){toast(error.message);}return;}
  const importProfile=event.target.closest('[data-import-profile]');
  if(importProfile){
    importProfile.disabled=true;
    try {
      if(!state.guideReview||state.guideReview.needsReview||state.guideReview.path!==importProfile.dataset.importProfile)throw new Error('Review the current profile before importing.');
      const result=await api('/api/admin/profiles/import',{method:'POST',body:{path:state.guideReview.path,revision:state.guideReview.revision,digest:state.guideReview.digest,maxSizeGB:state.guideReview.maxSizeGB,scores:state.guideReview.scores}});
      toast(result.message);$('#detail-dialog').close();render();
    }catch(error){toast(error.message);importProfile.disabled=false;}return;
  }
  if(event.target.closest('#browse-guides')){
    const container=$('#guide-catalog');container.hidden=false;
    const section=container.closest('.mobile-settings-section');if(section){section.hidden=false;section.open=true;}
    $('#guide-catalog-content').innerHTML='<p class="subtle">Loading official profile descriptions…</p>';
    try {
      state.guides=state.guides||await api('/api/admin/guides');
      if($('#guide-catalog-content')){renderGuideCatalog();container.scrollIntoView({behavior:'smooth',block:'start'});}
    }catch(error){if($('#guide-catalog-content'))sectionError($('#guide-catalog-content'),error);}return;
  }
  const editFolder=event.target.closest('[data-edit-folder]');
  if(editFolder){
    const folder=state.profileData.folders.find(item=>item.id===Number(editFolder.dataset.editFolder));
    const form=$('#folder-form');form.elements.identity.value=folder.id;form.elements.name.value=folder.name;form.elements.path.value=folder.path;form.elements.kind.value=folder.kind;form.elements.routingTags.value=(folder.routingTags||[]).join(', ');form.elements.routingTagPreset.innerHTML=routingTagChoices(folder.kind);form.querySelector('.catalog-routing-fields').open=!!folder.routingTags?.length;form.querySelector('.catalog-routing-fields').hidden=!['movie','tv','anime'].includes(folder.kind);
    $('#folder-profile').innerHTML=profileOptions(folder.kind,folder.profile_id,true);$('#folder-profile').value=folder.profile_id??'';
    $('#folder-form-title').textContent='Edit '+folder.name;form.scrollIntoView({behavior:'smooth',block:'center'});return;
  }
});

document.addEventListener('change',async event=>{
  if(event.target.id==='activity-status'||event.target.id==='activity-kind'){activityFilters[event.target.id==='activity-status'?'status':'kind']=event.target.value;activityFilters.page=1;await refreshActivityJobs();return;}
  if(event.target.id==='select-all-seasons'){for(const input of document.querySelectorAll('[name=season][data-regular]:not(:disabled)'))input.checked=event.target.checked;updateSeasonChoice();return;}
  if(event.target.matches('[name=season]')){updateSeasonChoice();return;}
  if(event.target.id==='request-scope'){state.requestScope=event.target.value;state.requestPage=1;clearTimeout(state.requestTimer);refreshRequests(state.renderId);return;}
  if(event.target.id==='request-owner'){state.requestOwner=event.target.value;state.requestPage=1;clearTimeout(state.requestTimer);refreshRequests(state.renderId);return;}
  if(event.target.id==='request-tag'){state.requestTag=event.target.value;state.requestPage=1;clearTimeout(state.requestTimer);refreshRequests(state.renderId);return;}
  if(event.target.id==='chart-region'){navigate('charts',{kind:state.kind,region:event.target.value});return;}
  if(event.target.closest('#content-policy-form')&&event.target.name==='age'){const form=event.target.form;form.elements.movieRating.value='';form.elements.tvRating.value='';return;}
  if(event.target.id==='release-filter'){state.releaseFilter=event.target.value;renderReleases(state.releaseItems||[]);return;}
  if(event.target.id==='download-preference'){const select=event.target;select.disabled=true;try{const result=await api('/api/admin/download-preference',{method:'POST',body:{preference:select.value}});toast(result.message);}catch(error){toast(error.message);render();}finally{select.disabled=false;}return;}
  if(event.target.id==='release-job'){showReleases(state.releaseRequest,Number(event.target.value));return;}
  if(event.target.id==='folder-kind'){$('#folder-profile').innerHTML=profileOptions(event.target.value,null,true);const form=$('#folder-form');form.querySelector('.catalog-routing-fields').hidden=!['movie','tv','anime'].includes(event.target.value);form.elements.routingTagPreset.innerHTML=routingTagChoices(event.target.value);return;}
  if(event.target.name==='routingTagPreset'&&event.target.form?.id==='folder-form'){const field=event.target.form.elements.routingTags,value=event.target.value,tags=new Set(field.value.split(/[\s,]+/).filter(Boolean));if(value&&tags.size<8)tags.add(value);field.value=[...tags].join(', ');event.target.value='';return;}
  if(event.target.matches('[data-default-profile]')){
    const control=event.target;control.disabled=true;
    try{const result=await api('/api/admin/profiles/defaults',{method:'POST',body:{kind:control.dataset.defaultProfile,profileId:Number(control.value)}});state.profileData.defaults=result.defaults;control.closest('label').querySelector('.profile-help').textContent=profileSummary(control.dataset.defaultProfile);toast(result.message);}
    catch(error){toast(error.message);render();}finally{control.disabled=false;}
  }
});
document.addEventListener('submit',async event=>{
  if(event.target.matches('[data-edition-request]')){event.preventDefault();const form=event.target;const body={isbn:form.elements.isbn.value.split(',').map(s=>s.trim()).filter(Boolean)};if(form.elements.narrators)body.narrators=form.elements.narrators.value.split(',').map(s=>s.trim()).filter(Boolean);if(form.elements.production?.value)body.production=form.elements.production.value;try{const result=await api('/api/requests/'+form.dataset.editionRequest+'/reading-edition',{method:'POST',body});toast(result.message);await showReleases(Number(form.dataset.editionRequest));}catch(error){toast(error.message);}return;}
  if(event.target.matches('[data-reading-profile]')){event.preventDefault();const form=event.target,kind=form.dataset.readingProfile,p=state.profileData.reading[kind],format=form.elements.format.value;const definition={...p,formats:[format,...(kind==='book'?['epub','pdf']:['m4b','mp3','flac']).filter(f=>f!==format)],maximumGB:Number(form.elements.maximumGB.value)};if(kind==='audiobook'){definition.production=form.elements.production.value;definition.allowAbridged=form.elements.abridged.checked;definition.convertM4b=format==='m4b'&&form.elements.convertM4b.checked;}const button=form.querySelector('button');button.disabled=true;try{const result=await api('/api/admin/profiles/reading',{method:'POST',body:{kind,definition}});state.profileData.reading=result.reading;toast(result.message);}catch(error){toast(error.message);}finally{button.disabled=false;}return;}
  if(event.target.id==='account-access-form'){event.preventDefault();const form=event.target;try{const result=await api('/api/admin/users/'+form.dataset.identity+'/access',{method:'POST',body:{isAdmin:form.elements.isAdmin.checked,canRequest:form.elements.canRequest.checked,disabled:form.elements.disabled.checked}});toast(result.message);$('#detail-dialog').close();render();}catch(error){toast(error.message);}return;}
  if(event.target.id==='issue-report-form'||event.target.id==='issue-comment-form'){event.preventDefault();const form=event.target,button=form.querySelector('[type=submit]');button.disabled=true;try{const result=await api(form.id==='issue-report-form'?'/api/issues':'/api/issues/'+form.dataset.identity+'/comments',{method:'POST',body:form.id==='issue-report-form'?{catalogId:Number(form.dataset.identity),type:form.elements.type.value,body:form.elements.body.value}:{body:form.elements.body.value}});toast(result.message);$('#detail-dialog').close();navigate('issues');}catch(error){toast(error.message);button.disabled=false;}return;}
  if(event.target.id==='season-request-form'){event.preventDefault();const form=event.target,button=form.querySelector('[type=submit]');button.disabled=true;try{const result=await api('/api/requests',{method:'POST',body:{catalogId:Number(form.dataset.identity),manual:form.dataset.manual==='true',seasonSelection:{seasons:[...form.querySelectorAll('[name=season]:checked:not(:disabled)')].map(input=>Number(input.value)),futureSeasons:!!form.elements.futureSeasons?.checked}}});toast(result.message);$('#detail-dialog').close();if(form.dataset.manual==='true'&&result.downloadsEnabled)await showReleases(result.id);else navigate('requests');}catch(error){toast(error.message);updateSeasonChoice();}return;}
  if(event.target.id==='migration-form'){event.preventDefault();await previewMigration(event.target);return;}
  if(['arr-preview-form','arr-apply-form'].includes(event.target.id)){event.preventDefault();await submitArrMigration(event.target);return;}
  if(event.target.id==='content-policy-form'){event.preventDefault();await saveContentPolicy(event.target);return;}
  if(event.target.id==='audience-form'){event.preventDefault();const form=event.target,value=form.elements.minimumAge.value;try{const result=await api('/api/admin/catalog/'+form.dataset.identity+'/audience',{method:'POST',body:{minimumAge:value===''?null:Number(value),scope:form.elements.series?.checked?'series':'title'}});$('#detail-dialog').close();toast(result.message);}catch(error){toast(error.message);}return;}
  if(event.target.id==='connection-form'){event.preventDefault();await submitConnection(true);return;}
  if(event.target.id==='preferences-form'){
    event.preventDefault();const form=event.target;
    try{const result=await api('/api/preferences',{method:'POST',body:{recommendationsEnabled:form.elements.recommendationsEnabled.checked,hideRequested:form.elements.hideRequested.checked,preferredLanguage:form.elements.preferredLanguage.value,foreignAudio:form.elements.foreignAudio.value,discoveryLanguage:form.elements.discoveryLanguage.value,discoveryRegion:form.elements.discoveryRegion.value}});toast(result.message);}catch(error){toast(error.message);}
  }else if(event.target.id==='folder-form'){
    event.preventDefault();const form=event.target;const identity=form.elements.identity.value;
    const body={name:form.elements.name.value,path:form.elements.path.value,kind:form.elements.kind.value,profileId:form.elements.profileId.value?Number(form.elements.profileId.value):null,routingTags:['movie','tv','anime'].includes(form.elements.kind.value)?form.elements.routingTags.value.split(/[\s,]+/).filter(Boolean):[]};
    try{const result=await api('/api/admin/folders'+(identity?'/'+identity:''),{method:identity?'PUT':'POST',body});toast(result.message);render();}catch(error){toast(error.message);}
  }
});

async function finishLocalSignIn(result){
  state.csrf=result.csrf;
  const current=await api('/api/session');
  if(current.user && !current.setupRequired){
    // A fresh navigation lets the server choose the signed-in application.
    location.replace(location.pathname === '/login' ? '/' : location.href);
    return;
  }
  applyInstanceBranding(current.instance);state.user=current.user;state.setupRequired=!!current.setupRequired;state.csrf=current.csrf;state.providers=current.providers;state.authMethods=current.authMethods||{};state.downloadsEnabled=current.downloadsEnabled;state.sharedLibrary=!!current.sharedLibrary;state.contentPolicy=current.contentPolicy||null;state.visibleMediaKinds=current.visibleMediaKinds||null;state.nativeReadingSources=current.nativeReadingSources||[];state.readingLibraries=current.readingLibraries||[];showApp();
}
$('#open-local-invitation').onclick=()=>{
  const form=$('#local-invitation-form');
  $('#login-form').reset();$('#login-form').hidden=true;
  form.reset();form.querySelector('[role=alert]').hidden=true;form.hidden=false;
  form.elements.code.focus();
};
$('#close-local-invitation').onclick=()=>{
  const form=$('#local-invitation-form');
  form.reset();form.hidden=true;$('#login-form').hidden=false;$('#username').focus();
};
$('#local-invitation-form').onsubmit=async event=>{
  event.preventDefault();const form=event.currentTarget,error=form.querySelector('[role=alert]'),button=form.querySelector('[type=submit]');
  const body={code:form.elements.code.value.trim(),password:form.elements.password.value};
  button.disabled=true;error.hidden=true;
  try{
    const result=await api('/api/auth/local-invitation',{method:'POST',body});
    form.reset();await finishLocalSignIn(result);
  }catch(failure){error.textContent=failure.message;error.hidden=false;}
  finally{button.disabled=false;}
};
$('#login-form').addEventListener('submit',async event=>{
  event.preventDefault();const button=event.target.querySelector('button[type=submit]');button.disabled=true;$('#login-error').hidden=true;
  try {
    const endpoint=state.loginProvider==='local'?'/api/login':'/api/auth/media/'+state.loginProvider;
    const result=await api(endpoint,{method:'POST',body:{username:$('#username').value,password:$('#password').value}});
    $('#password').value='';
    await finishLocalSignIn(result);
  } catch(error) { $('#login-error').textContent=error.message;$('#login-error').hidden=false; }
  finally { button.disabled=false; }
});
function searchAsTyped() {
  const field=$('#search-input');
  const query=(field?field.value:state.query).trim();
  navigate('search',{query,kind:state.view==='search'?state.kind:'all',replace:state.view==='search',keepSearchInput:true});
}
(() => {
  const field=$('#search-input'),form=$('#search-form'),clear=$('#search-clear');
  if(!field)return; // the inline field is gone: the search overlay owns typing
  field.addEventListener('input',event=>{
    cancelSearch();if(clear)clear.hidden=!event.target.value;
    if(state.view==='search')++state.renderId;
    if(event.isComposing)return;
    searchTimer=setTimeout(searchAsTyped,event.target.value.trim().length<2?0:300);
  });
  field.addEventListener('compositionstart',cancelSearch);
  field.addEventListener('compositionend',()=>{cancelSearch();searchTimer=setTimeout(searchAsTyped,300);});
  form?.addEventListener('submit',event=>{event.preventDefault();searchAsTyped();});
  clear?.addEventListener('click',()=>{field.value='';searchAsTyped();field.focus();});
})();
document.addEventListener('click',event=>{
  if(!event.target.closest('[data-open-search]'))return;
  event.preventDefault();
  if(window.SOHSearchOverlay)window.SOHSearchOverlay.open();
});
document.addEventListener('submit',async event=>{
  if(event.target.id!=='external-id-form')return;
  event.preventDefault();const form=event.target,button=form.querySelector('[type=submit]'),status=$('#external-id-status'),results=$('#external-id-results');
  let provider=form.elements.provider.value,id=form.elements.externalId.value.trim();
  if(!id){status.textContent='Paste an external ID to look up.';return;}
  if(id.includes(':')){const parts=id.split(':');provider=parts.shift();id=parts.join(':').trim();}
  if(!id){status.textContent='Paste an external ID to look up.';return;}
  button.disabled=true;status.textContent='Looking up '+provider.toUpperCase()+' ID '+id+'…';results.innerHTML='';
  try{
    const data=await api('/api/catalog/lookup?provider='+encodeURIComponent(provider)+'&id='+encodeURIComponent(id));
    const items=data.items||[];
    status.textContent=items.length?items.length+' matching title'+(items.length===1?'':'s')+' for '+String(data.provider||provider).toUpperCase()+' '+data.id:'No local title matches that external ID.';
    results.innerHTML=items.map(item=>`<div class="external-id-result">${card(item)}<button type="button" class="primary" data-request="${Number(item.catalogId)}">${item.inLibrary?'In library':'Add to library'}</button></div>`).join('');
  }catch(error){status.textContent=error.message||'Lookup failed.';}
  finally{button.disabled=false;}
});
// Native top layer escapes the filtered topbar's containing block and makes
// the rest of the page inert. Only the trigger coordinates depend on layout.
function setTopPanel(panel, trigger, open) {
  if (panel.open === open) return;
  trigger.setAttribute('aria-expanded', String(open));
  if (!open) {
    panel.close();
    trigger.focus({preventScroll:true});
    return;
  }
  const place = () => {
    const rect = trigger.getBoundingClientRect();
    panel.style.setProperty('--anchor-right', `${document.documentElement.clientWidth - rect.right}px`);
    panel.style.setProperty('--anchor-bottom', `${rect.bottom + 10}px`);
  };
  place();
  panel.showModal();
  window.addEventListener('resize', place);
  panel.addEventListener('close', () => window.removeEventListener('resize', place), {once:true});
}
function bindTopPanel(panel, dismiss) {
  panel.addEventListener('cancel', event => { event.preventDefault(); dismiss(); });
  panel.querySelector('.panel-close').addEventListener('click', dismiss);
  panel.addEventListener('click', event => {
    if (event.target !== panel) return;
    const r = panel.getBoundingClientRect();
    if (event.clientX < r.left || event.clientX > r.right || event.clientY < r.top || event.clientY > r.bottom) dismiss();
  });
}
function closeAccountMenu(focus=false){
  setTopPanel($('#account-panel'), $('#account-button'), false);
  $('#account-menu').hidden=true;
  if(focus)$('#account-button').focus();
}
function openAccountMenu(){
  $('#account-menu').hidden=false;
  setTopPanel($('#account-panel'), $('#account-button'), true);
  $('#account-menu [role=menuitem]')?.focus();
}
bindTopPanel($('#account-panel'), () => closeAccountMenu(true));
$('#account-button').addEventListener('click',()=>{$('#account-menu').hidden?openAccountMenu():closeAccountMenu();});
$('#account-button').addEventListener('keydown',event=>{if(['ArrowDown','ArrowUp'].includes(event.key)){event.preventDefault();openAccountMenu(true);if(event.key==='ArrowUp')$('#account-menu [role=menuitem]:last-child')?.focus();}});
$('#account-menu').addEventListener('keydown',event=>{
  if(event.key==='Escape'){event.preventDefault();event.stopPropagation();closeAccountMenu(true);return;}

  const items=[...$('#account-menu').querySelectorAll('[role=menuitem]')];let index=items.indexOf(document.activeElement);
  if(['ArrowDown','ArrowUp','Home','End'].includes(event.key)){event.preventDefault();index=event.key==='Home'?0:event.key==='End'?items.length-1:(index+(event.key==='ArrowDown'?1:-1)+items.length)%items.length;items[index]?.focus();}
});
async function signOut() {
  const id=state.user?.id,epoch=state.authEpoch;
  const offline=typeof OfflineAudioUI!=='undefined'?OfflineAudioUI:null;
  let before=null,clearFailed=false;
  try{before=await offline?.snapshotForLogout();}catch{clearFailed=true;}
  if(!state.demo){try{await disableThisBrowserPush();}catch{}}
  if(id!==state.user?.id||epoch!==state.authEpoch)return;
  await api('/api/logout',{method:'POST',body:{}});
  try{await offline?.clear(before);}catch{clearFailed=true;}
  state.csrf=null;
  showLogin();
  try {
    const result=await api('/api/session');
    state.csrf=result.csrf;
    if(clearFailed){
      $('#login-error').textContent='Signed out. This browser could not clear offline audiobooks. Remove them from Offline audiobooks or clear this site’s browser data.';
      $('#login-error').hidden=false;
    }
  } catch(error) {
    if(error.name==='AbortError')return;
    $('#login-error').textContent='You are signed out. Refresh before signing in again.';
    $('#login-error').hidden=false;
  }
}
$('#account-menu').addEventListener('click',async event=>{
  const action=event.target.closest('[data-account-action]')?.dataset.accountAction;if(!action)return;closeAccountMenu();
  if(action==='notifications'){navigate('notifications');return;}
  if(action==='settings'){navigate('settings');return;}
  if(action==='updates'){navigate('updates');return;}
  if(action==='admin'&&state.user.admin){navigate('server');return;}
  if(action==='requests'){state.requestScope='mine';if(state.user.admin)state.requestOwner=String(state.user.id);navigate('requests');return;}
  if(action==='logout')try{await signOut();}catch(error){toast(error.message);}
});
document.addEventListener('click',event=>{if(!event.target.closest('.account'))closeAccountMenu();});
window.addEventListener('keydown',event=>{
  if(event.key!=='Escape')return;
  const menu=document.querySelector('details:is(.request-menu,.hx-row-more)[open]');
  if(!$('#account-menu').hidden)closeAccountMenu(true);
  else if(menu&&!$('dialog[open]')){menu.open=false;menu.querySelector('summary')?.focus();}
  else return;
  event.preventDefault();event.stopPropagation();
},true);
$('#detail-dialog').addEventListener('click',event=>{if(event.target===$('#detail-dialog'))$('#detail-dialog').close();});
$('#dialog-back').addEventListener('click',backInDialog);
$('#detail-dialog').addEventListener('cancel',event=>{if(dialogStack.length){event.preventDefault();backInDialog();}});
$('#detail-dialog').addEventListener('close',event=>{
  // Native close events are queued. A new sheet may already own this dialog.
  if(event.currentTarget.open)return;
  dialogStack=[];
  ++dialogVersion;
  event.currentTarget.classList.remove('title-view');
  if(lastTitle)document.querySelector('[data-title="'+lastTitle+'"]')?.focus({preventScroll:true});
});
document.addEventListener('scroll',event=>{if(event.target.matches?.('.card-row'))updateCarousel(event.target);},true);
window.addEventListener('resize',()=>document.querySelectorAll('.carousel .card-row').forEach(updateCarousel));
document.addEventListener('keydown',event=>{if(event.target.matches('.carousel .card-row')&&['ArrowLeft','ArrowRight'].includes(event.key)){event.preventDefault();event.target.scrollBy({left:(event.key==='ArrowLeft'?-1:1)*event.target.clientWidth*.8,behavior:'smooth'});}});
window.addEventListener('popstate',readLocation);
document.addEventListener('keydown',event=>{if(event.key==='Escape'){const menu=$('.settings-menu.open');if(menu){menu.classList.remove('open');const button=menu.querySelector('button');button.setAttribute('aria-expanded','false');button.focus();}}});
async function initialize(){
  try{
    const result=await api('/api/session');applyInstanceBranding(result.instance);state.demo=!!result.demo;state.setupRequired=!!result.setupRequired;state.csrf=result.csrf;state.user=result.user;state.providers=result.providers||[];state.authMethods=result.authMethods||{};state.downloadsEnabled=!!result.downloadsEnabled;state.sharedLibrary=!!result.sharedLibrary;state.contentPolicy=result.contentPolicy||null;state.visibleMediaKinds=result.visibleMediaKinds||null;state.readingLibraries=result.readingLibraries||[];state.nativeReadingSources=result.nativeReadingSources||[];
    if(!result.user&&new URL(location.href).searchParams.get('auth')==='plex'){
      showLogin();$('#login-error').textContent='Completing Plex sign-in…';$('#login-error').hidden=false;
      for(let attempt=0;attempt<80;attempt++){
        const response=await api('/api/auth/plex/complete',{method:'POST',body:{}});
        if(response.ok){history.replaceState(null,'','/');await initialize();return;}
        await new Promise(resolve=>setTimeout(resolve,2500));
      }
      throw new Error('Plex sign-in expired. Please try again.');
    }
    result.user?showApp():showLogin();
  }catch(error){showLogin();$('#login-error').textContent=error.message||'Stories on Hand is starting. Please refresh in a moment.';$('#login-error').hidden=false;}
}
initialize();

document.addEventListener('keydown',event=>{const menu=$('#detail-more-menu');if(!menu||menu.hidden)return;const buttons=[...menu.querySelectorAll('button')];if(event.key==='Escape'){event.preventDefault();event.stopPropagation();menu.hidden=true;$('#detail-more-toggle').setAttribute('aria-expanded','false');$('#detail-more-toggle').focus();}else if(['ArrowDown','ArrowUp','Home','End'].includes(event.key)){event.preventDefault();let i=buttons.indexOf(document.activeElement);i=event.key==='Home'?0:event.key==='End'?buttons.length-1:(i+(event.key==='ArrowDown'?1:-1)+buttons.length)%buttons.length;buttons[i]?.focus();}});


function profileQualityEditor(profile){
  const d=profile.definition||{};
  const tierNames=['UHD-2160p','HD-1080p','HD-720p','SD-480p'];
  const resolutions={'UHD-2160p':2160,'HD-1080p':1080,'HD-720p':720,'SD-480p':480};
  const existing=(d.profile?.items||[]).map(item=>({name:item.name,allowed:!!item.allowed})).filter(item=>tierNames.includes(item.name));
  let rows=existing.slice();
  for(const name of tierNames)if(!rows.some(row=>row.name===name))rows.push({name,allowed:false});
  if(!existing.length){
    const allowedRes=(d.allowedResolutions||[]).map(Number);
    const preferred=Number(d.preferredResolution||0);
    for(const row of rows){
      const res=resolutions[row.name];
      row.allowed=allowedRes.length?allowedRes.includes(res):(d.application==='radarr'&&res===2160?preferred>=2160:(res<=Math.max(preferred||1080,1080)));
    }
  }
  const allowedRows=rows.filter(row=>row.allowed);
  const cutoff=d.profile?.cutoff||(allowedRows.find(row=>resolutions[row.name]===Number(d.preferredResolution))?.name)||allowedRows[0]?.name||'HD-1080p';
  const formats=(d.formats||[]).filter(item=>item&&item.name);
  const moveButtons=(i,len)=>`<button type="button" class="text-button" data-tier-move="up" ${i===0?'disabled':''} aria-label="Move tier up">↑</button><button type="button" class="text-button" data-tier-move="down" ${i===len-1?'disabled':''} aria-label="Move tier down">↓</button>`;
  return `<form data-profile-quality="${profile.id}" class="profile-quality-form"><h3>Quality order &amp; upgrades</h3>
    <label>Profile name<input name="name" value="${escape(profile.name)}" required maxlength="80"></label>
    <label>Description<input name="description" value="${escape(profile.description||'')}" maxlength="500"></label>
    <p class="subtle">Most preferred first. Check each quality tier you allow; the cutoff marks the tier where upgrades stop.</p>
    <div class="quality-order" data-tier-list>${rows.map((row,i)=>`<div class="quality-tier-row" data-tier="${escape(row.name)}"><label class="inline-check"><input type="checkbox" data-tier-allowed ${row.allowed?'checked':''}><span>${escape(row.name)}</span></label><span class="tier-moves">${moveButtons(i,rows.length)}</span></div>`).join('')}</div>
    <div class="default-grid">
      <label>Cutoff quality<select name="cutoff" data-tier-cutoff>${allowedRows.map(row=>`<option value="${escape(row.name)}" ${row.name===cutoff?'selected':''}>${escape(row.name)}</option>`).join('')}</select></label>
      <label>Minimum custom format score<input name="minFormatScore" type="number" min="-10000" max="10000" step="1" value="${Number(d.profile?.minFormatScore||0)}"></label>
      <label>Cutoff custom format score<input name="cutoffFormatScore" type="number" min="-10000" max="10000" step="1" value="${Number(d.profile?.cutoffFormatScore||0)}"></label>
    </div>
    <label class="inline-check"><input type="checkbox" name="upgradeAllowed" ${(d.profile?.upgradeAllowed??d.videoPolicy?.upgrades)?'checked':''}><span>Monitor better copies (allow quality upgrades)</span></label>
    ${formats.length?`<details class="profile-format-scores"><summary>Custom format scores</summary>${formats.map((row,i)=>`<label><span>${escape(row.name)}</span><input aria-label="Score for ${escape(row.name)}" type="number" name="format-${i}" data-format-name="${escape(row.name)}" min="-10000" max="10000" step="1" value="${Number(row.score||0)}"></label>`).join('')}</details>`:'<p class="subtle">No custom formats are assigned to this profile yet. Add them below, then score them here.</p>'}
    <div class="dialog-actions"><button type="submit" class="primary">Save quality profile</button></div>
  </form>`;
}
function refreshCutoffOptions(form){
  const select=form.querySelector('[data-tier-cutoff]');if(!select)return;
  const allowed=[...form.querySelectorAll('.quality-tier-row')].filter(row=>row.querySelector('[data-tier-allowed]').checked).map(row=>row.dataset.tier);
  const current=select.value;
  select.innerHTML=allowed.length?allowed.map(name=>`<option value="${escape(name)}" ${name===current?'selected':''}>${escape(name)}</option>`).join(''):'<option value="">Allow at least one tier</option>';
}
function mountProfileQualityEditor(panel){
  const form=panel.querySelector('form[data-profile-quality]');if(!form)return;
  form.addEventListener('change',event=>{
    if(event.target.matches('[data-tier-allowed]'))refreshCutoffOptions(form);
  });
  form.addEventListener('click',event=>{
    const move=event.target.closest('[data-tier-move]');if(!move)return;
    const row=move.closest('.quality-tier-row'),list=form.querySelector('[data-tier-list]');
    if(move.dataset.tierMove==='up'&&row.previousElementSibling)list.insertBefore(row,row.previousElementSibling);
    if(move.dataset.tierMove==='down'&&row.nextElementSibling)list.insertBefore(row.nextElementSibling,row);
    [...list.children].forEach((child,index)=>{
      const buttons=child.querySelectorAll('[data-tier-move]');
      if(buttons[0])buttons[0].disabled=index===0;
      if(buttons[1])buttons[1].disabled=index===list.children.length-1;
    });
  });
}
function profileQualityPayload(form){
  const rows=[...form.querySelectorAll('.quality-tier-row')].map(row=>({name:row.dataset.tier,allowed:row.querySelector('[data-tier-allowed]').checked}));
  const payload={qualities:rows,cutoff:form.elements.cutoff.value,upgradeAllowed:!!form.elements.upgradeAllowed?.checked,minFormatScore:Number(form.elements.minFormatScore.value||0),cutoffFormatScore:Number(form.elements.cutoffFormatScore.value||0)};
  if(form.elements.name)payload.name=form.elements.name.value;
  if(form.elements.description)payload.description=form.elements.description.value;
  const formatInputs=[...form.querySelectorAll('[data-format-name]')];
  if(formatInputs.length)payload.formats=formatInputs.map(input=>({name:input.dataset.formatName,score:Number(input.value||0)}));
  return payload;
}

function videoPolicyForm(profile){
  const d=profile.definition,p=d.videoPolicy||{},rows=p.sizes||[];
  const qualities=d.profile?.items?.filter(t=>t.allowed).flatMap(t=>t.items||[t.name])||[];
  return `<form data-video-policy="${profile.id}"><h3>Video policy</h3><p class="subtle">Upgrade monitoring is controlled by “Monitor better copies” in Quality order &amp; upgrades above. Checks copies downloaded by this app every six hours, stopping at your profile’s cutoff and score targets. Previous files are kept.</p>${profile.mediaTypes.some(k=>['tv','anime'].includes(k))?`<label class="inline-check"><input type="checkbox" name="seasonPacks" ${p.seasonPacks?'checked':''}>Try complete season packs before individual episodes</label><p class="subtle">For closed, fully aired seasons. Every file must match a requested episode. Failed or incomplete packs fall back to individual searches.</p>`:''}<label>Corrected releases<select name="corrections">${[['ignore','Use normal scoring'],['prefer','Prefer for new downloads'],['upgrade','Prefer and monitor for corrections']].map(([key,label])=>`<option value="${key}" ${(p.corrections||'ignore')===key?'selected':''}>${label}</option>`).join('')}</select></label><p class="subtle">A PROPER or REPACK can win a tie. Monitoring also requires upgrades to be enabled and a verified earlier release of the same quality.</p><details><summary>Size limits by runtime</summary><p class="subtle">MB per minute. Empty rows keep the profile’s file limit. A configured row requires a verified catalog runtime.</p>${qualities.map(q=>{const r=rows.find(r=>r.quality===q);return `<fieldset class="quality-size-row" data-quality="${escape(q)}"><legend>${escape(q)}</legend>${['minimum','preferred','maximum'].map(k=>`<label>${k[0].toUpperCase()+k.slice(1)}<input type="number" name="${k}" min="0" max="5000" step="0.1" value="${r?Number(r[k]):''}"></label>`).join('')}</fieldset>`;}).join('')}</details><button type="submit" class="secondary">Save video policy</button></form>`;
}

const CF_TYPES=[['ReleaseTitleSpecification','Release title matches pattern'],['ReleaseGroupSpecification','Release group matches pattern'],['EditionSpecification','Edition matches pattern'],['ResolutionSpecification','Resolution (480, 576, 720, 1080, 2160)'],['SourceSpecification','Source (0–9 movies, 0–7 TV)'],['QualityModifierSpecification','Quality modifier (movies only, 0–5)'],['IndexerFlagSpecification','Indexer flag (power of two)'],['LanguageSpecification','Language id (1–25, or 0 / -2)'],['SizeSpecification','Size in GB between'],['ReleaseTypeSpecification','Release type (TV only, 0–4)']];
const CF_REGEX=new Set(['ReleaseTitleSpecification','ReleaseGroupSpecification','EditionSpecification']);

function decisioningPanel(){
  const profiles=state.releaseProfiles||[],defs=state.qualityDefinitions||[],delays=state.tagDelays||[];
  const list=v=>(v||[]).join(', ');
  return `<section class="setup-panel" id="decisioning-section"><div class="panel-heading"><div><h2>Release decisioning</h2><p>Release profiles, size limits, pre-release grace and tag-scoped waiting periods are checked before a release is grabbed or upgraded.</p></div></div><div class="panel-body">
  <h3>Release profiles</h3>
  <div id="release-profiles-list">${profiles.length?profiles.map(p=>`<article class="cf-item" data-release-profile="${p.id}"><div><strong>${escape(p.name)}</strong> <span class="subtle">${p.tags?.length?'tags: '+escape(list(p.tags)):'all titles'}</span><ul class="cf-specs">${p.mustContain?.length?`<li>must contain: ${escape(list(p.mustContain))}</li>`:''}${p.mustNotContain?.length?`<li>must not contain: ${escape(list(p.mustNotContain))}</li>`:''}${p.preferred?.length?`<li>preferred: ${escape(p.preferred.map(w=>w.word+' ('+(w.score>0?'+':'')+w.score+')').join(', '))}</li>`:''}${p.indexers?.length?`<li>indexers: ${escape(list(p.indexers))}</li>`:''}</ul></div><div class="cf-actions"><button type="button" class="text-button" data-edit-rp="${p.id}">Edit</button><button type="button" class="text-button" data-delete-rp="${p.id}">Delete</button></div></article>`).join(''):'<p class="subtle">No release profiles yet.</p>'}</div>
  <form id="release-profile-form" data-release-profile-id=""><h4 id="rp-form-title">New release profile</h4><div class="default-grid"><label>Name<input name="name" maxlength="80" required></label><label>Tags (optional, comma separated)<input name="tags" placeholder="vip, hold"></label><label>Must contain (comma separated)<input name="mustContain" placeholder="EPUB, Retail"></label><label>Must not contain (comma separated)<input name="mustNotContain" placeholder="sample, preview"></label><label>Indexers (optional, comma separated)<input name="indexers"></label><label>Preferred words (one per line: word | score)<textarea name="preferred" rows="2" placeholder="retail | 25"></textarea></label></div><div class="dialog-actions"><button type="button" class="secondary" data-cancel-rp-edit hidden>Cancel edit</button><button type="submit" class="primary">Save release profile</button></div></form>
  <h3>Quality definitions</h3><p class="subtle">Minimum, preferred and maximum size in MB per minute for each quality. Releases outside the limits are rejected during assessment.</p>
  <form id="quality-definitions-form"><div id="quality-definitions-rows">${(defs.length?defs:[{quality:'',minimum:0,preferred:0,maximum:0}]).map(d=>`<div class="cf-rule" data-qd-row><label>Quality<input name="quality" maxlength="80" value="${escape(d.quality||'')}" required></label><label>Minimum MB/min<input name="minimum" type="number" min="0" max="5000" step="0.01" value="${Number(d.minimum??0)}" required></label><label>Preferred MB/min<input name="preferred" type="number" min="0" max="5000" step="0.01" value="${Number(d.preferred??0)}" required></label><label>Maximum MB/min<input name="maximum" type="number" min="0.01" max="5000" step="0.01" value="${Number(d.maximum??0)}" required></label>${d.quality?`<button type="button" class="text-button" data-delete-qd="${escape(d.quality)}">Remove</button>`:''}</div>`).join('')}</div><div class="dialog-actions"><button type="button" class="secondary" data-add-qd-row>Add quality</button><button type="submit" class="primary">Save quality definitions</button></div></form>
  <h3>Pre-release grace period</h3><form id="release-grace-form"><div class="default-grid"><label>Accept releases up to this many hours before the release date<input name="hours" type="number" min="0" max="168" step="0.5" value="${Number(state.releaseGrace||0)}" required></label></div><button type="submit" class="secondary">Save grace period</button></form>
  <h3>Tag-scoped waiting periods</h3><div id="tag-delays-list">${delays.length?delays.map((r,i)=>`<article class="cf-item"><div><strong>${escape(r.tag)}</strong> <span class="subtle">Usenet ${Number(r.usenet||0)} min · Torrent ${Number(r.torrent||0)} min</span></div><div class="cf-actions"><button type="button" class="text-button" data-delete-tag-delay="${i}">Remove</button></div></article>`).join(''):'<p class="subtle">No tag-scoped waiting periods. Global waiting periods apply.</p>'}</div>
  <form id="tag-delay-form"><div class="default-grid"><label>Tag<input name="tag" maxlength="40" required></label><label>Usenet minutes<input name="usenet" type="number" min="0" max="10080" step="1" value="0" required></label><label>Torrent minutes<input name="torrent" type="number" min="0" max="10080" step="1" value="0" required></label></div><p class="subtle">Removing a tag from an item drops its override on the next evaluation.</p><button type="submit" class="secondary">Add tag waiting period</button></form>
  </div></section>`;
}
const DECISION_TERMS=v=>String(v||'').split(/[,\n]/).map(s=>s.trim()).filter(Boolean);
const DECISION_PREFERRED=v=>String(v||'').split(/\n/).map(line=>{const [word,score]=line.split('|');return {word:(word||'').trim(),score:Number((score||'').trim())};}).filter(row=>row.word&&Number.isFinite(row.score));
async function decisioningRefresh(){
  const [releaseData,qualityData,graceData,scopeData]=await Promise.all([api('/api/admin/release-profiles'),api('/api/admin/quality-definitions'),api('/api/admin/release-grace-hours'),api('/api/admin/tag-scopes')]);
  state.releaseProfiles=releaseData.profiles||[];state.qualityDefinitions=qualityData.definitions||[];state.qualityDefinitions=qualityData.definitions||[];
  state.releaseGrace=Number(graceData.hours??graceData.graceHours??0);state.tagDelays=scopeData.releaseDelays||[];
  const section=document.getElementById('decisioning-section');if(section)section.outerHTML=decisioningPanel();
}
function customRuleRow(rule){
  const r=rule||{implementation:'ReleaseTitleSpecification',negate:false,required:false,fields:{value:''}};
  const f=r.fields||{},isSize=r.implementation==='SizeSpecification';
  return `<div class="cf-rule"><label>Condition<select name="implementation">${CF_TYPES.map(([value,label])=>`<option value="${value}" ${value===r.implementation?'selected':''}>${label}</option>`).join('')}</select></label>${isSize?`<label>Minimum GB<input name="min" type="number" min="0" max="10000" step="0.01" value="${f.min??''}"></label><label>Maximum GB<input name="max" type="number" min="0" max="10000" step="0.01" value="${f.max??''}"></label>`:`<label>${CF_REGEX.has(r.implementation)?'Pattern':'Value'}<input name="value" value="${escape(f.value??'')}" ${CF_REGEX.has(r.implementation)?'placeholder="Regular expression"':'type="number" step="1"'} required></label>`}<label class="inline-check"><input name="negate" type="checkbox" ${r.negate?'checked':''}>Negate</label><label class="inline-check"><input name="required" type="checkbox" ${r.required?'checked':''}>Required</label><button type="button" class="text-button" data-remove-cf-rule>Remove</button></div>`;
}

function customFormatsPanel(){
  const formats=(state.customFormats||[]).filter(f=>(f.source||'local')==='local');
  return `<section class="setup-panel" id="custom-formats-section"><div class="panel-heading"><div><h2>Custom formats</h2><p>Score releases by their names, groups, sizes or languages. Give each format a score on a video profile to make it count.</p></div></div><div class="panel-body"><div id="custom-formats-list">${formats.length?formats.map(f=>`<article class="cf-item" data-format-id="${f.id}"><div><strong>${escape(f.name)}</strong> <span class="subtle">${f.application==='radarr'?'Movies':'TV & anime'} · ${f.specifications.length} condition${f.specifications.length===1?'':'s'}</span><ul class="cf-specs">${f.specifications.map(s=>`<li>${escape((CF_TYPES.find(([v])=>v===s.implementation)||[s.implementation,s.implementation])[1])}${s.negate?' (negated)':''}${s.required?' · required':''}${s.fields?.value!=null?' · '+escape(String(s.fields.value)):''}${s.fields?.min!=null?' · '+escape(String(s.fields.min))+'–'+escape(String(s.fields.max))+' GB':''}</li>`).join('')}</ul></div><div class="cf-actions"><button type="button" class="text-button" data-edit-cf="${f.id}">Edit</button><button type="button" class="text-button" data-delete-cf="${f.id}">Delete</button></div></article>`).join(''):'<p class="subtle">No custom formats yet. Create one below, then score it on a video profile.</p>'}</div>
  <form id="custom-format-form" data-custom-format=""><h3 id="cf-form-title">New custom format</h3><input type="hidden" name="id" value=""><label>Name<input name="name" maxlength="100" required></label><label>Applies to<select name="application"><option value="radarr">Movies</option><option value="sonarr">TV & anime</option></select></label><div id="cf-rules">${customRuleRow()}</div><div class="dialog-actions"><button type="button" class="secondary" data-add-cf-rule>Add condition</button><button type="button" class="secondary" data-cancel-cf-edit hidden>Cancel edit</button><button type="submit" class="primary">Save custom format</button></div></form></div></section>`;
}

function profileFormatsForm(profile){
  const d=profile.definition||{};
  const app=d.application||(profile.mediaTypes.every(k=>k==='movie')?'radarr':(profile.mediaTypes.some(k=>['tv','anime'].includes(k))?'sonarr':''));
  if(!app)return '';
  const formats=(state.customFormats||[]).filter(f=>f.application===app&&(f.source||'local')==='local');
  if(!formats.length)return '';
  const scores=d.customFormatScores||[];
  return `<form data-profile-formats="${profile.id}"><h3>Custom format scores</h3><p class="subtle">Scores add to a release’s match score when its conditions match. Leave a format empty to give it no score on this profile.</p>${formats.map(f=>{const row=scores.find(s=>s.id===f.id);return `<label><span>${escape(f.name)}</span><input aria-label="Score for ${escape(f.name)}" type="number" name="format-${f.id}" min="-1000000" max="1000000" step="1" value="${row?Number(row.score):''}" placeholder="No score"></label>`;}).join('')}<button type="submit" class="secondary">Save custom format scores</button></form>`;
}

function profileDelaysForm(profile){
  const d=profile.definition?.releaseDelays;
  return `<form data-profile-delays="${profile.id}"><h3>Release waiting periods</h3><p class="subtle">Minutes a new release waits before automatic selection on this route. This profile’s values override the global waiting periods. Leave both empty to follow the global setting.</p><label>Usenet age in minutes<input type="number" name="usenet" min="0" max="10080" step="1" value="${d?Number(d.usenet):''}" placeholder="Global"></label><label>Torrent age in minutes<input type="number" name="torrent" min="0" max="10080" step="1" value="${d?Number(d.torrent):''}" placeholder="Global"></label><button type="submit" class="secondary">Save waiting periods</button></form>`;
}

async function requestPolicySettings(main,id){
  main.innerHTML=settingsPage('Request policies','Set approval requirements and rolling request limits by category.','<div id="policy-settings">Loading policies…</div>');
  try{
    const data=await api('/api/admin/request-policy');if(id!==state.renderId)return;
    const renderPolicy=(p,override=false)=>`<label class="inline-check"><input name="approval" type="checkbox" ${p.approvalRequired?'checked':''}>Require approval for every request</label><label class="inline-check"><input name="approve4k" type="checkbox" ${p.approve4k?'checked':''}>Require approval for 4K requests</label><label>Maximum titles awaiting approval<input name="pendingLimit" type="number" min="0" max="10000" required value="${Number(p.pendingLimit||0)}"></label><p class="subtle">0 means unlimited. Each collection title counts separately. Removing a request does not reset its budget. Existing requests and imported history are kept; administrators are exempt.</p><div class="default-grid">${Object.entries(p.weeklyLimits).map(([kind,value])=>`<fieldset><legend>${labels[kind]}</legend><label>Title limit<input type="number" name="limit-${kind}" min="0" max="10000" step="1" value="${Number(value)}" required></label><label>Period in days<input type="number" name="days-${kind}" min="1" max="365" step="1" value="${Number(p.periodDays?.[kind]??7)}" required></label></fieldset>`).join('')}</div>${override?'<button type="button" data-use-default>Use default policy for this member</button>':''}`;
    $('#policy-settings').innerHTML=`<section class="setup-panel"><form id="request-policy-form" class="panel-body"><label>Apply to<select name="userId"><option value="0">Default for all members</option>${data.users.map(u=>`<option value="${u.id}">${escape(u.name)}</option>`).join('')}</select></label><div id="imported-policy-fields"></div><div id="policy-fields">${renderPolicy(data.settings)}</div><button type="submit" class="primary">Save policy</button></form></section><p class="subtle">Approve or decline requests in Requests. User-specific policies override the default.</p>`;
    const form=$('#request-policy-form'), scope=form.elements.userId, fields=form.querySelector('#policy-fields');
    const imported=form.querySelector('#imported-policy-fields');
    let generation=0;
    form.addEventListener('click',async event=>{
      const remove=event.target.closest('[data-remove-imported-policy]');
      if(remove&&!scope.disabled&&scope.value!=='0'){
        if(!window.confirm('Remove the imported video limits for this member? Their local request rules will still apply.'))return;
        const submit=form.querySelector('[type="submit"]');
        scope.disabled=submit.disabled=remove.disabled=true;
        try{
          const result=await api('/api/admin/request-policy',{method:'POST',body:{userId:Number(scope.value),removeImportedVideoPolicy:true}});
          if(form.isConnected){imported.innerHTML='';toast(result.message);}
        }catch(error){if(form.isConnected)toast(error.message);}
        finally{scope.disabled=submit.disabled=remove.disabled=false;}
        return;
      }
      const reset=event.target.closest('[data-use-default]');
      if(!reset||scope.disabled||scope.value==='0')return;
      const submit=form.querySelector('[type="submit"]');
      scope.disabled=submit.disabled=reset.disabled=true;
      try {
        const result=await api('/api/admin/request-policy',{method:'POST',body:{userId:Number(scope.value),useDefault:true}});
        if(form.isConnected){fields.innerHTML=renderPolicy(result.settings);toast(result.message);}
      } catch(error){if(form.isConnected)toast(error.message);}
      finally{scope.disabled=submit.disabled=reset.disabled=false;}
    });
    scope.addEventListener('change',async()=>{
      const current=++generation;
      form.querySelector('[type="submit"]').disabled=true;
      imported.innerHTML='';fields.textContent='Loading policy…';
      try {
        const result=await api('/api/admin/request-policy?userId='+scope.value);
        if(!form.isConnected||current!==generation)return;
        fields.innerHTML=renderPolicy(result.settings,result.hasOverride);
        imported.innerHTML=result.importedVideoPolicy?'<section class="automation-settings"><h3>Imported video request rules</h3>'+importedVideoPolicySummary(result.importedVideoPolicy)+'<p class="subtle">These limits are applied in addition to the local rules below.</p><button type="button" data-remove-imported-policy>Remove imported rules</button></section>':'';
        form.querySelector('[type="submit"]').disabled=false;
      } catch(error) {
        if(form.isConnected&&current===generation)fields.textContent=error.message;
      }
    });
  }catch(e){if(id===state.renderId)$('#policy-settings').textContent=e.message;}
}

document.addEventListener('submit',async event=>{
  const form=event.target;
  if(!form.matches('[data-profile-quality],[data-video-policy],[data-profile-delays],#request-policy-form'))return;
  event.preventDefault();const button=form.querySelector('button[type="submit"]');
  if(button.disabled)return;
  button.disabled=true;
  try{
    let result;
    if(form.matches('[data-profile-quality]')){
      const profileId=Number(form.dataset.profileQuality);
      result=await api('/api/admin/profiles/'+profileId,{method:'POST',body:profileQualityPayload(form)});
      const stored=state.profileData?.profiles?.find(p=>p.id===profileId);
      if(stored&&result.profile)Object.assign(stored,result.profile);
      toast(result.message);render();
      if(button)button.disabled=false;
      return;
    }
    if(form.matches('[data-profile-delays]')){
      const usenet=form.elements.usenet.value,torrent=form.elements.torrent.value;
      const body=(usenet===''&&torrent==='')?{clear:true}:{usenet:Number(usenet||0),torrent:Number(torrent||0)};
      result=await api('/api/admin/profiles/'+form.dataset.profileDelays+'/delays',{method:'POST',body});
      state.profileData.profiles.find(p=>p.id===Number(form.dataset.profileDelays)).definition=result.definition;
    }else if(form.matches('[data-video-policy]')){
      const sizes=[...form.querySelectorAll('[data-quality]')].map(row=>({quality:row.dataset.quality,...Object.fromEntries([...row.querySelectorAll('input')].map(i=>[i.name,i.value===''?null:Number(i.value)]))})).filter(r=>['minimum','preferred','maximum'].some(k=>r[k]!==null));
      if(sizes.some(r=>['minimum','preferred','maximum'].some(k=>r[k]===null)))throw new Error('Fill all three limits for each enabled quality.');
      const storedDefinition=state.profileData?.profiles?.find(p=>p.id===Number(form.dataset.videoPolicy))?.definition||{};
      const policy={corrections:form.elements.corrections.value,upgrades:!!storedDefinition.videoPolicy?.upgrades,seasonPacks:!!form.elements.seasonPacks?.checked,sizes};
      result=await api('/api/admin/profiles/'+form.dataset.videoPolicy+'/video-policy',{method:'POST',body:policy});
      state.profileData.profiles.find(p=>p.id===Number(form.dataset.videoPolicy)).definition.videoPolicy=result.policy;
    }else{
      if(!form.elements.approval)return;
      form.elements.userId.disabled=true;
      const periodDays=Object.fromEntries([...form.querySelectorAll('[name^="days-"]')].map(i=>[i.name.slice(5),Number(i.value)]));
      const weeklyLimits=Object.fromEntries([...form.querySelectorAll('[name^="limit-"]')].map(i=>[i.name.slice(6),Number(i.value)]));
      result=await api('/api/admin/request-policy',{method:'POST',body:{userId:Number(form.elements.userId.value),settings:{approvalRequired:form.elements.approval.checked,approve4k:form.elements.approve4k.checked,pendingLimit:Number(form.elements.pendingLimit.value),periodDays,weeklyLimits}}});
      if(form.isConnected)form.elements.userId.dispatchEvent(new Event('change'));
    }
    toast(result.message);
  }catch(e){toast(e.message);}finally{if(form.elements.userId)form.elements.userId.disabled=false;button.disabled=form.id==="request-policy-form"&&!form.elements.approval;}
});
document.addEventListener('click',async event=>{
  const button=event.target.closest('[data-request-decision]');if(!button)return;button.disabled=true;
  try{await api('/api/admin/requests/'+button.dataset.requestDecision+'/decision',{method:'POST',body:{decision:button.dataset.decision}});toast(button.dataset.decision==='approved'?'Request approved.':'Request declined.');await refreshRequests(state.renderId);}catch(e){toast(e.message);}finally{button.disabled=false;}
});


document.addEventListener('click',event=>{
  const button=event.target.closest('[data-free-title]');if(!button)return;
  const item=state.freeOffers?.get(button.dataset.freeTitle);if(!item)return;
  beginDialog({reset:true});
  const action=item.kind==='book'?'Read ebook':item.source==='Internet Archive'?'Watch or download':'Watch film';
  $('#detail-content').innerHTML=`<article class="free-title-sheet"><button class="close-dialog" data-close aria-label="Close title">${icon('close')}</button><div class="free-title-top">${item.cover?`<img class="free-title-cover" src="${escape(item.cover)}" alt="">`:`<div class="free-title-cover free-cover-fallback">${icon('book')}</div>`}<div><div class="eyebrow">${item.kind==='book'?'Book':'Film'} · ${escape(item.source)}</div><h2>${escape(item.title)}</h2><p class="subtle">${escape(item.authors.join(', '))} · ${escape(item.year)}</p><p class="free-title-description">${escape(item.description)}</p>${!state.demo&&(/^(?:standard|archive):/.test(item.id)||item.importSupported===true)?`<button type="button" class="primary free-source-action" data-free-request="${escape(item.id)}">${item.inLibrary?'Add to my library':'Add to library'}</button>`:''}<a class="secondary free-source-action" href="${escape(item.sourceUrl)}" target="_blank" rel="noopener noreferrer">${action}<span aria-hidden="true"> ↗</span></a><p class="free-source-caption">Opens ${escape(item.source)}</p></div></div><details class="free-title-rights"><summary>Source & usage rights</summary><p><a href="${escape(item.rightsUrl)}" target="_blank" rel="noopener noreferrer">${escape(item.rightsLabel)}</a></p><p>${escape(item.attribution)}</p><p>${escape(item.format)}</p><p>Public-domain status varies by country. Follow the publisher’s rights statement and keep required credits.</p></details></article>`;
  const freeCoverImg=$('#detail-content img.free-title-cover');if(freeCoverImg)freeCoverImg.addEventListener('error',()=>{freeCoverImg.outerHTML=`<div class="free-title-cover free-cover-fallback">${icon('book')}</div>`;},{once:true});
});

document.addEventListener('click',async event=>{
 const button=event.target.closest('[data-group-decision]');if(!button)return;button.disabled=true;
 try{const result=await api('/api/admin/collection-requests/'+button.dataset.groupDecision+'/decision',{method:'POST',body:{decision:button.dataset.decision}});toast(result.message);await refreshRequests(state.renderId);}catch(e){toast(e.message);}finally{button.disabled=false;}
});

document.addEventListener('click',async event=>{
 const open=event.target.closest('[data-free-request]');
 if(open){
  const item=state.freeOffers?.get(open.dataset.freeRequest);if(!item||state.demo)return;
  beginDialog({push:true});
  $('#detail-content').innerHTML=`<section class="confirm-dialog"><button class="close-dialog" data-close aria-label="Close confirmation">${icon('close')}</button><h2>Add ${escape(item.title)}</h2><p>Save the publisher’s edition in your configured ${item.kind==='book'?'book':'movie'} library.</p><p><a href="${escape(item.rightsUrl)}" target="_blank" rel="noopener noreferrer">${escape(item.rightsLabel)}</a></p><p class="subtle">Source: ${escape(item.source)}. The offered format and quality are kept; this keeps the edition offered by the source.</p><label class="inline-check"><input id="free-rights-confirmed" type="checkbox">I have checked that I may download this edition where I live.</label><div class="dialog-actions"><button type="button" class="secondary" data-dialog-back>Back</button><button type="button" class="primary" data-confirm-free="${escape(item.id)}" disabled>Confirm & add</button></div><p class="subtle" id="free-request-message" aria-live="polite"></p></section>`;
  $('#free-rights-confirmed').addEventListener('change',e=>{$('[data-confirm-free]').disabled=!e.target.checked;});return;
 }
 const confirm=event.target.closest('[data-confirm-free]');if(!confirm)return;confirm.disabled=true;
 try{
  const result=await api('/api/free-catalog/request',{method:'POST',body:{id:confirm.dataset.confirmFree,rightsConfirmed:$('#free-rights-confirmed').checked}});
  $('#free-request-message').textContent=result.message;confirm.textContent=result.status==='pending'?'Awaiting approval':'Added';toast(result.message);
 }catch(error){$('#free-request-message').textContent=error.message;confirm.disabled=false;}
});

setInterval(notificationBadge,60000);

// Custom formats: shared rule editor for the Settings > Quality profiles page.
function cfForm(){return document.getElementById('custom-format-form');}
function cfResetForm(){
  const form=cfForm();if(!form)return;
  form.reset();form.elements.id.value='';form.querySelector('#cf-form-title').textContent='New custom format';
  form.querySelector('[data-cancel-cf-edit]').hidden=true;
  const rules=form.querySelector('#cf-rules');rules.innerHTML=customRuleRow();
}
function cfSpecsFromForm(form){
  return [...form.querySelectorAll('#cf-rules .cf-rule')].map(row=>{
    const impl=row.querySelector('[name="implementation"]').value;
    let fields;
    if(impl==='SizeSpecification'){
      fields={min:Number(row.querySelector('[name="min"]').value),max:Number(row.querySelector('[name="max"]').value)};
    }else{
      const raw=row.querySelector('[name="value"]').value;
      fields={value:CF_REGEX.has(impl)?raw:Number(raw)};
    }
    return {implementation:impl,negate:row.querySelector('[name="negate"]').checked,required:row.querySelector('[name="required"]').checked,fields};
  });
}
async function cfRefresh(){
  const data=await api('/api/admin/custom-formats');state.customFormats=data.formats||[];
  const section=document.getElementById('custom-formats-section');
  if(section)section.outerHTML=customFormatsPanel();
}
document.addEventListener('change',event=>{
  const select=event.target.closest('#cf-rules [name="implementation"]');if(!select)return;
  const row=select.closest('.cf-rule');
  row.outerHTML=customRuleRow({implementation:select.value,negate:row.querySelector('[name="negate"]').checked,required:row.querySelector('[name="required"]').checked,fields:{}});
});
document.addEventListener('click',async event=>{
  if(event.target.closest('[data-add-cf-rule]')){event.preventDefault();const rules=document.getElementById('cf-rules');if(rules)rules.insertAdjacentHTML('beforeend',customRuleRow());return;}
  const removeBtn=event.target.closest('[data-remove-cf-rule]');
  if(removeBtn){const rules=document.getElementById('cf-rules');if(rules&&rules.querySelectorAll('.cf-rule').length>1)removeBtn.closest('.cf-rule').remove();else toast('A custom format needs at least one condition.');return;}
  const cancel=event.target.closest('[data-cancel-cf-edit]');
  if(cancel){event.preventDefault();cfResetForm();return;}
  const edit=event.target.closest('[data-edit-cf]');
  if(edit){
    const format=(state.customFormats||[]).find(f=>f.id===Number(edit.dataset.editCf));const form=cfForm();
    if(!format||!form)return;
    form.elements.id.value=String(format.id);form.elements.name.value=format.name;form.elements.application.value=format.application;
    form.querySelector('#cf-form-title').textContent='Edit custom format';
    form.querySelector('[data-cancel-cf-edit]').hidden=false;
    form.querySelector('#cf-rules').innerHTML=format.specifications.map(customRuleRow).join('');
    form.scrollIntoView({block:'nearest'});return;
  }
  const del=event.target.closest('[data-delete-cf]');
  if(del){
    const id=Number(del.dataset.deleteCf);
    if(!window.confirm('Delete this custom format? It is removed from every profile that scores it.'))return;
    del.disabled=true;
    try{const result=await api('/api/admin/custom-formats/'+id,{method:'DELETE',body:{}});toast(result.message);await cfRefresh();}
    catch(error){toast(error.message);del.disabled=false;}
  }
});
document.addEventListener('submit',async event=>{
  const form=event.target;
  if(form.matches('#custom-format-form')){
    event.preventDefault();const button=form.querySelector('button[type="submit"]');if(button.disabled)return;button.disabled=true;
    try{
      const id=form.elements.id.value;
      const body={name:form.elements.name.value,application:form.elements.application.value,specifications:cfSpecsFromForm(form)};
      const result=id?await api('/api/admin/custom-formats/'+id,{method:'PUT',body}):await api('/api/admin/custom-formats',{method:'POST',body});
      toast(result.message);await cfRefresh();cfResetForm();
    }catch(error){toast(error.message);}finally{button.disabled=false;}
    return;
  }
  if(form.matches('[data-profile-formats]')){
    event.preventDefault();const button=form.querySelector('button[type="submit"]');if(button.disabled)return;button.disabled=true;
    try{
      const formats=[...form.querySelectorAll('input[name^="format-"]')].filter(input=>input.value!=='').map(input=>({id:Number(input.name.slice(7)),score:Number(input.value)}));
      const id=form.dataset.profileFormats;
      const result=await api('/api/admin/profiles/'+id+'/formats',{method:'POST',body:{formats}});
      const profile=state.profileData.profiles.find(p=>p.id===Number(id));if(profile&&result.definition)profile.definition=result.definition;
      toast(result.message);
    }catch(error){toast(error.message);}finally{button.disabled=false;}
  }
});

document.addEventListener('click',async event=>{
  const editRp=event.target.closest('[data-edit-rp]');
  if(editRp){
    const profile=(state.releaseProfiles||[]).find(p=>p.id===Number(editRp.dataset.editRp));const form=document.getElementById('release-profile-form');
    if(!profile||!form)return;
    form.dataset.releaseProfileId=String(profile.id);form.elements.name.value=profile.name||'';
    form.elements.tags.value=(profile.tags||[]).join(', ');form.elements.mustContain.value=(profile.mustContain||[]).join(', ');
    form.elements.mustNotContain.value=(profile.mustNotContain||[]).join(', ');form.elements.indexers.value=(profile.indexers||[]).join(', ');
    form.elements.preferred.value=(profile.preferred||[]).map(w=>`${w.word} | ${w.score}`).join('\n');
    document.getElementById('rp-form-title').textContent='Edit release profile';
    form.querySelector('[data-cancel-rp-edit]').hidden=false;form.scrollIntoView({block:'nearest'});return;
  }
  const cancelRp=event.target.closest('[data-cancel-rp-edit]');
  if(cancelRp){event.preventDefault();const form=document.getElementById('release-profile-form');if(form){form.reset();form.dataset.releaseProfileId='';document.getElementById('rp-form-title').textContent='New release profile';form.querySelector('[data-cancel-rp-edit]').hidden=true;}return;}
  const deleteRp=event.target.closest('[data-delete-rp]');
  if(deleteRp){
    if(!window.confirm('Delete this release profile? Releases will no longer be checked against it.'))return;
    deleteRp.disabled=true;
    try{const result=await api('/api/admin/release-profiles/'+Number(deleteRp.dataset.deleteRp),{method:'DELETE',body:{}});toast(result.message);await decisioningRefresh();}
    catch(error){toast(error.message);deleteRp.disabled=false;}return;
  }
  const deleteQd=event.target.closest('[data-delete-qd]');
  if(deleteQd){
    const quality=deleteQd.dataset.deleteQd;
    if(!window.confirm('Remove the size definition for '+quality+'? The built-in size limit applies again.'))return;
    deleteQd.disabled=true;
    try{const result=await api('/api/admin/quality-definitions/'+encodeURIComponent(quality),{method:'DELETE',body:{}});toast(result.message);await decisioningRefresh();}
    catch(error){toast(error.message);deleteQd.disabled=false;}return;
  }
  if(event.target.closest('[data-add-qd-row]')){
    event.preventDefault();const rows=document.getElementById('quality-definitions-rows');
    if(rows)rows.insertAdjacentHTML('beforeend','<div class="cf-rule" data-qd-row><label>Quality<input name="quality" maxlength="80" required></label><label>Minimum MB/min<input name="minimum" type="number" min="0" max="5000" step="0.01" value="0" required></label><label>Preferred MB/min<input name="preferred" type="number" min="0" max="5000" step="0.01" value="0" required></label><label>Maximum MB/min<input name="maximum" type="number" min="0.01" max="5000" step="0.01" value="0" required></label></div>');
    return;
  }
  const deleteTagDelay=event.target.closest('[data-delete-tag-delay]');
  if(deleteTagDelay){
    const rows=(state.tagDelays||[]).filter((_,i)=>i!==Number(deleteTagDelay.dataset.deleteTagDelay));
    deleteTagDelay.disabled=true;
    try{const result=await api('/api/admin/tag-scopes',{method:'POST',body:{releaseDelays:rows}});toast(result.message);await decisioningRefresh();}
    catch(error){toast(error.message);deleteTagDelay.disabled=false;}return;
  }
});
document.addEventListener('submit',async event=>{
  const form=event.target;
  if(form.id==='release-profile-form'){
    event.preventDefault();const button=form.querySelector('button[type="submit"]');if(button.disabled)return;button.disabled=true;
    try{
      const id=form.dataset.releaseProfileId;
      const body={name:form.elements.name.value,tags:DECISION_TERMS(form.elements.tags.value),mustContain:DECISION_TERMS(form.elements.mustContain.value),mustNotContain:DECISION_TERMS(form.elements.mustNotContain.value),indexers:DECISION_TERMS(form.elements.indexers.value),preferred:DECISION_PREFERRED(form.elements.preferred.value)};
      const result=id?await api('/api/admin/release-profiles/'+id,{method:'PUT',body}):await api('/api/admin/release-profiles',{method:'POST',body});
      toast(result.message);await decisioningRefresh();
    }catch(error){toast(error.message);}finally{button.disabled=false;}return;
  }
  if(form.id==='quality-definitions-form'){
    event.preventDefault();const button=form.querySelector('button[type="submit"]');if(button.disabled)return;button.disabled=true;
    try{
      const definitions=[...form.querySelectorAll('[data-qd-row]')].map(row=>({quality:row.querySelector('[name="quality"]').value.trim(),minimum:Number(row.querySelector('[name="minimum"]').value),preferred:Number(row.querySelector('[name="preferred"]').value),maximum:Number(row.querySelector('[name="maximum"]').value)})).filter(row=>row.quality);
      const result=await api('/api/admin/quality-definitions',{method:'POST',body:{definitions}});
      toast(result.message);await decisioningRefresh();
    }catch(error){toast(error.message);}finally{button.disabled=false;}return;
  }
  if(form.id==='release-grace-form'){
    event.preventDefault();const button=form.querySelector('button[type="submit"]');if(button.disabled)return;button.disabled=true;
    try{const result=await api('/api/admin/release-grace-hours',{method:'POST',body:{hours:Number(form.elements.hours.value)}});toast(result.message);await decisioningRefresh();}
    catch(error){toast(error.message);}finally{button.disabled=false;}return;
  }
  if(form.id==='tag-delay-form'){
    event.preventDefault();const button=form.querySelector('button[type="submit"]');if(button.disabled)return;button.disabled=true;
    try{
      const rows=[...(state.tagDelays||[]),{tag:form.elements.tag.value.trim(),usenet:Number(form.elements.usenet.value),torrent:Number(form.elements.torrent.value)}];
      const result=await api('/api/admin/tag-scopes',{method:'POST',body:{releaseDelays:rows}});
      toast(result.message);await decisioningRefresh();
    }catch(error){toast(error.message);}finally{button.disabled=false;}return;
  }
});

async function loadDownloadQueue(id){
  const target=$('#download-queue');if(!target)return;
  try{
    const data=await api('/api/admin/downloads/queue');
    if(id!==state.renderId||!$('#download-queue'))return;
    const items=data.items||[],clients=data.clients||{};
    const problems=Object.entries(clients).filter(([,v])=>!v.ok).map(([k,v])=>`${{sabnzbd:'SABnzbd',nzbget:'NZBGet',qbittorrent:'qBittorrent',transmission:'Transmission'}[k]||k}: ${escape(v.message||'unavailable')}`);
    target.innerHTML=`${items.length?`<div class="download-queue-list">${items.map(item=>`<article class="download-queue-item" data-client="${escape(item.client)}" data-queue-id="${escape(String(item.id))}"><div><strong>${escape(item.name||'Download')}</strong><small>${['sabnzbd','nzbget'].includes(item.client)?'Usenet':'Torrent'}${item.status?' · '+escape(String(item.status)):''} · ${Math.round(Number(item.progress||0))}%${item.category?' · '+escape(String(item.category)):''}${item.eta?` · ${escape(String(item.eta))}`:''}</small></div><div class="queue-actions"><button type="button" class="text-button" data-queue-action="pause">Pause</button><button type="button" class="text-button" data-queue-action="resume">Resume</button><button type="button" class="text-button" data-queue-action="remove">Remove</button></div></article>`).join('')}</div>`:'<p class="subtle">No jobs from Stories on Hand are in the download queue.</p>'}${problems.length?`<p class="source-notice">${problems.join(' · ')}</p>`:''}`;
  }catch(error){if(id===state.renderId&&$('#download-queue'))$('#download-queue').innerHTML=`<p class="subtle">${escape(error.message)}</p>`;}
}
document.addEventListener('click',async event=>{
  const button=event.target.closest('[data-queue-action]');if(!button)return;
  const item=button.closest('.download-queue-item');if(!item)return;
  if(button.dataset.queueAction==='remove'&&!window.confirm('Remove this download from the client? Downloaded files for it are deleted.'))return;
  const buttons=item.querySelectorAll('button');buttons.forEach(b=>b.disabled=true);
  try{
    const result=await api('/api/admin/downloads/queue/action',{method:'POST',body:{client:item.dataset.client,id:item.dataset.queueId,action:button.dataset.queueAction}});
    toast(result.message);
    if($('#download-queue'))await loadDownloadQueue(state.renderId);
  }catch(error){toast(error.message);buttons.forEach(b=>b.disabled=false);}
});


/* ---------------- Release dates ---------------- */
const releaseWindowLabels = {announced:'Announced', cinema:'Theatrical or home release', home:'Digital or physical release', override:'Per-title override', air:'Air date', book:'Publication date'};
function formatReleaseText(text){
  // One date style across the card: ISO "YYYY-MM-DD" becomes "Nov 16, 1990" so
  // the release line matches the "Requested Dec 23, 2026" timestamp format.
  return String(text||'').replace(/\b(\d{4})-(\d{2})-(\d{2})\b/g,(whole,y,m,d)=>{
    const date=new Date(Date.UTC(Number(y),Number(m)-1,Number(d)));
    if(Number.isNaN(date.getTime()))return whole;
    return new Intl.DateTimeFormat('en-US',{year:'numeric',month:'short',day:'numeric',timeZone:'UTC'}).format(date);
  });
}
function releaseLine(release) {
  if (!release || release.summary==='Not released yet') return '';
  const text = formatReleaseText(release.summary || '');
  if (!text) return '';
  const cls = release.state === 'unreleased' || release.state === 'unknown' ? ' release-pending' : '';
  return `<small class="request-release${cls}">${escape(text)}</small>`;
}
function releaseBlock(release, kind) {
  if (!release || !release.status) return '';
  const status = release.status;
  const statusDate = status.date || '';
  const seenDates = new Set();
  const dates = (release.dates || []).filter((row) => {
    const key = String(row.date || '');
    // Skip rows that repeat the status line date (or an earlier row).
    if (!key || key === statusDate || seenDates.has(key)) return false;
    seenDates.add(key);
    return true;
  }).map((row) => `<li><span>${escape(row.label)}</span><strong>${escape(formatReleaseText(row.date))}</strong></li>`).join('');
  const override = release.override
    ? `<p class="subtle detail-release-override"><strong>Override</strong> · ${escape(formatReleaseText(release.override.date || '') || releaseWindowLabels[release.override.window] || 'Custom timing')}${release.override.note ? ' · ' + escape(release.override.note) : ''}</p>`
    : '';
  const pillClass = status.state === 'released' ? 'available' : status.state === 'unreleased' ? 'pending' : 'failed';
  const video = ['movie', 'tv', 'anime'].includes(kind || '');
  return `<section class="detail-release" aria-label="Release dates">
    <h3>Release</h3>
    <p class="detail-release-status"><span class="cine-pill cine-pill-${pillClass}"><span class="cine-dot" aria-hidden="true"></span>${escape(status.state === 'released' ? 'Released' : status.state === 'unreleased' ? 'Unreleased' : 'Date unknown')}</span><strong>${escape(formatReleaseText(status.summary || '') || '—')}</strong></p>
    ${dates ? `<ul class="detail-release-dates">${dates}</ul>` : ''}
    ${video ? `<p class="subtle">Minimum availability: ${escape(release.minimumAvailability ? (releaseWindowLabels[release.minimumAvailability] || release.minimumAvailability) : 'Announced')}${release.country ? ' · ' + escape(release.country) : ''}</p>` : ''}
    ${override}
  </section>`;
}
function showReleaseOverride(identity) {
  beginDialog({push:true});
  $('#detail-content').innerHTML = `<section class="release-override"><button class="close-dialog" data-close aria-label="Close release timing">${icon('close')}</button><h2>Release timing</h2>
    <p class="subtle">Override when this title becomes available for acquisition. Leave the date empty to keep the chosen window, or choose a date to force availability from that day.</p>
    <form id="release-override-form" data-identity="${identity}" class="cine-form">
      <label>Window<select name="window"><option value="">Use the server default</option><option value="announced">Announced</option><option value="cinema">Theatrical or home release</option><option value="home">Digital or physical release</option></select></label>
      <label>Release date<input type="date" name="date"></label>
      <label>Note<input name="note" maxlength="200" placeholder="Why this override exists"></label>
      <div class="dialog-actions"><button type="button" class="secondary" data-dialog-back>Back</button><button type="button" class="secondary" data-release-override-clear="${identity}">Clear override</button><button type="submit" class="primary">Save override</button></div>
      <p class="subtle" id="release-override-result" role="status"></p>
    </form></section>`;
}
document.addEventListener('click', async (event) => {
  const opener = event.target.closest('[data-release-override]');
  if (opener) { showReleaseOverride(Number(opener.dataset.releaseOverride)); return; }
  const clear = event.target.closest('[data-release-override-clear]');
  if (clear) {
    clear.disabled = true;
    try {
      const result = await api('/api/admin/catalog/' + clear.dataset.releaseOverrideClear + '/release-override', {method:'POST', body:{clear:true}});
      toast(result.override ? 'Override cleared' : 'No override was set');
      $('#detail-override-refresh');
      await showDetails(Number(clear.dataset.releaseOverrideClear));
    } catch (error) { toast(error.message); if ($('#release-override-result')) $('#release-override-result').textContent = error.message; clear.disabled = false; }
    return;
  }
});
document.addEventListener('submit', async (event) => {
  if (event.target.id !== 'release-override-form') return;
  event.preventDefault();
  const form = event.target, button = form.querySelector('[type=submit]');
  const body = {window: form.elements.window.value, note: form.elements.note.value};
  if (form.elements.date.value) body.date = form.elements.date.value;
  button.disabled = true;
  try {
    const result = await api('/api/admin/catalog/' + form.dataset.identity + '/release-override', {method:'POST', body});
    toast(result.promoted ? `Override saved — ${result.promoted} job(s) queued` : result.parked ? `Override saved — ${result.parked} job(s) parked` : 'Override saved');
    await showDetails(Number(form.dataset.identity));
  } catch (error) {
    toast(error.message);
    if ($('#release-override-result')) $('#release-override-result').textContent = error.message;
    button.disabled = false;
  }
});
