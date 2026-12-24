'use strict';

(() => {
  const topicFor = () => {
    if(document.querySelector('#login:not([hidden])'))return 'sign-in';
    const path=location.pathname.replace(/\/$/,'');
    const pages={'/login':'sign-in','/search':'discover-and-search','/discover':'discover-and-search','/charts':'discover-and-search','/explore':'discover-and-search','/free':'free-books-and-films','/requests':'requests','/library':'library-and-reading-apps','/watchlist':'discover-and-search','/issues':'performance-and-safe-support-reports','/notifications':'notifications-and-profile-menu','/settings':'languages-and-editions','/settings/server':'connections','/settings/libraries':'folders-and-existing-library-matching','/settings/profiles':'quality-profiles-hd-and-4k','/settings/subtitles':'subtitles','/settings/audiobooks':'audiobook-libraries','/settings/users':'accounts-privacy-and-content-access','/settings/policies':'request-policies-and-delegated-roles','/settings/instance':'instance-preferences-and-diagnostics','/settings/migration':'importing-history','/settings/arr-migration':'sonarr-and-radarr-migration','/settings/activity':'request-status-and-troubleshooting','/settings/notification-settings':'notifications-and-profile-menu','/settings/notifications-admin':'notifications-and-profile-menu','/settings/blocklist':'deletion-and-blocking','/settings/updates':'version-and-updates'};
    return pages[path]||'getting-started';
  };
  const normalize=value=>String(value).normalize('NFKD').replace(/[\u0300-\u036f]/g,'').toLocaleLowerCase();
  const pageSearch=document.querySelector('#help-page-search');
  if(pageSearch){
    const articles=[...document.querySelectorAll('[data-help-article]')];
    const clearForLink=()=>{if(location.hash){pageSearch.value='';filter();}};
    function filter(){
      const words=normalize(pageSearch.value.trim()).split(/\s+/).filter(Boolean);let count=0;
      for(const article of articles){const show=words.every(word=>normalize(article.textContent).includes(word));article.hidden=!show;if(show)count++;const link=document.querySelector('[data-help-toc="'+article.id+'"]');if(link)link.hidden=!show;}
      document.querySelector('#help-page-empty').hidden=count>0;
      document.querySelector('#help-page-status').textContent=words.length?count+' matching '+(count===1?'topic':'topics'):'';
    }
    pageSearch.addEventListener('input',filter);window.addEventListener('hashchange',clearForLink);
    document.querySelector('[data-help-page-topics]')?.addEventListener('change',event=>{location.hash=event.target.value;pageSearch.value='';filter();});
  }

  const dialog=document.querySelector('#help-dialog');if(!dialog)return;
  const opener=document.querySelector('#help-open'),search=dialog.querySelector('[data-help-search]'),list=dialog.querySelector('[data-help-results]'),article=dialog.querySelector('[data-help-content]'),status=dialog.querySelector('[data-help-status]');
  const picker=dialog.querySelector('[data-help-mobile-topics]');
  let dataPromise,sections=[],returnTo=null;
  function results(){
    const words=normalize(search.value.trim()).split(/\s+/).filter(Boolean);
    const matches=sections.filter(section=>words.every(word=>normalize(section.title+' '+section.text).includes(word)));
    list.replaceChildren();picker.replaceChildren();picker.disabled=!matches.length;
    for(const section of matches){const button=document.createElement('button');button.type='button';button.textContent=section.title;button.className='help-topic';button.dataset.helpSelect=section.id;button.setAttribute('aria-pressed',String(article.dataset.helpSection===section.id));list.append(button);const option=document.createElement('option');option.value=section.id;option.textContent=section.title;picker.append(option);}
    if(matches.some(section=>section.id===article.dataset.helpSection))picker.value=article.dataset.helpSection;
    status.textContent=words.length?matches.length+' matching '+(matches.length===1?'topic':'topics'):'';
    if(!matches.length)status.textContent='No matching topics. Try folders, language, chapters or a request status.';
    article.hidden=!matches.length;
    if(words.length&&matches.length)select(matches[0].id);
  }
  function select(identity){
    const section=sections.find(row=>row.id===identity);if(!section)return;
    article.innerHTML='<h3 tabindex="-1"></h3>'+section.html;
    article.dataset.helpSection=identity;
    picker.value=identity;
    article.querySelector('h3').textContent=section.title;article.scrollTop=0;article.hidden=false;
    const link=dialog.querySelector('[data-help-full]');link.href='/help#'+section.id;
    for(const button of list.querySelectorAll('button'))button.setAttribute('aria-pressed',String(button.dataset.helpSelect===identity));
  }
  async function open(topic,source){
    returnTo=source||document.activeElement;search.value='';article.replaceChildren();list.replaceChildren();status.textContent='Loading the guide…';
    if(!dialog.open)dialog.showModal();opener?.setAttribute('aria-expanded','true');
    try{
      dataPromise||=fetch('/api/help',{credentials:'same-origin',redirect:'error'}).then(response=>{if(!response.ok)throw Error();return response.json();}).catch(error=>{dataPromise=null;throw error;});
      const data=await dataPromise;if(!dialog.open)return;
      sections=data.sections;results();if(!search.value.trim())select(topic||topicFor());search.focus();
    }catch{if(dialog.open)status.textContent='The quick guide could not load. Open the full guide below or try again.';}
  }
  document.addEventListener('click',event=>{
    const button=event.target.closest('#help-open,[data-help-context],[data-help-topic]');if(!button)return;
    event.preventDefault();open(button.dataset.helpTopic||topicFor(),button);
  });
  dialog.addEventListener('click',event=>{
    if(event.target.closest('[data-help-close]'))dialog.close();
    const topic=event.target.closest('[data-help-select]');if(topic){select(topic.dataset.helpSelect);article.querySelector('h3').focus({preventScroll:true});}
    const link=event.target.closest('a');if(link&&article.contains(link)&&link.getAttribute('href')?.startsWith('/help#')){event.preventDefault();select(link.hash.slice(1));article.querySelector('h3')?.focus({preventScroll:true});}
  });
  search.addEventListener('input',results);
  picker.addEventListener('change',()=>{if(!picker.value)return;select(picker.value.replace(/^#/,'')||picker.value);article.querySelector('h3')?.focus({preventScroll:true});});
  dialog.addEventListener('keydown',event=>event.stopPropagation());
  dialog.addEventListener('close',()=>{opener?.setAttribute('aria-expanded','false');const target=returnTo?.isConnected&&returnTo.getClientRects().length?returnTo:document.querySelector('#detail-dialog[open] #detail-more-toggle')||opener;target?.focus({preventScroll:true});});
})();
