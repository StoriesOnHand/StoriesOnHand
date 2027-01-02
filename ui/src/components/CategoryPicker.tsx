import {useState} from 'react';
import {shelves,shelfGroups,chosenShelves} from '../hub';

type Props={compact?:boolean;selected:string[];change:(keys:string[])=>void;busy:boolean};
export function CategoryPicker({compact=false,selected,change,busy}:Props){
  const [term,find]=useState('');
  const query=term.trim().toLowerCase();
  const keys=Object.keys(shelves);
  const matches=keys.filter(k=>(k+' '+shelves[k]).toLowerCase().includes(query));
  return <fieldset className="min-w-0 space-y-3" disabled={busy}>
    <legend className={compact?"sr-only":"font-semibold"}>Discover categories · {selected.length} of {keys.length}</legend>
    <p className="text-sm text-on-surface-variant">Choose shortcuts for your account. You can still browse and search all titles.</p>
    <input type="search" aria-label="Find a category" placeholder="Find a category" value={term} onChange={e=>find(e.target.value)}
      className="w-full rounded-xl px-3 py-2 bg-surface border border-outline-variant/40"/>
    <div className="flex gap-x-4 flex-wrap text-sm text-primary [&>button]:min-h-11">
      <button type="button" onClick={()=>change(keys)}>Enable all</button>
      <button type="button" onClick={()=>change([])}>Disable all</button>
      <button type="button" onClick={()=>change(chosenShelves({}))}>Use defaults</button>
    </div>
    {!matches.length && <p>No matching categories.</p>}
    {Object.entries(shelfGroups).map(([group,items])=>{
      const visible=Object.keys(items).filter(k=>matches.includes(k));
      if (!visible.length) return null;
      const options = (
        <div className="category-options grid gap-2 grid-cols-[repeat(auto-fit,minmax(min(100%,9rem),1fr))]">
          {visible.map(k=><label key={k} className="flex items-center gap-2 text-sm min-h-11 cursor-pointer">
            <input type="checkbox" checked={selected.includes(k)} className="size-4 shrink-0 accent-[#5082FD]"
              onChange={e=>change(e.target.checked?[...selected,k]:selected.filter(v=>v!==k))}/>{items[k]}
          </label>)}
        </div>
      );
      if (!compact || query) return <div key={group}>
        <h3 className="text-sm font-semibold text-primary">{group}</h3>
        {options}
      </div>;
      const all = Object.keys(items);
      return <details key={group} open className="border-t border-white/10">
        <summary className="cursor-pointer py-3 text-sm font-medium">
          {group}
          <span className="float-right text-on-surface-variant tabular-nums">
            {all.filter(key=>selected.includes(key)).length} / {all.length}
          </span>
        </summary>
        {options}
      </details>;
    })}
  </fieldset>
}

export function WelcomeCategories({save,busy}:{save:(patch:{videoShelves:string})=>void;busy:boolean}){
  const [selected,change]=useState(()=>chosenShelves({}));
  const [open,show]=useState(false);
  return <aside className="glass-panel rounded-2xl px-4 py-3 mb-4 space-y-3">
    <div className="flex items-center flex-wrap gap-3">
      <strong className="mr-auto">Personalize Discover</strong>
      <button className="text-primary text-sm" onClick={()=>show(!open)} aria-expanded={open}>{open?'Collapse':'Choose categories'}</button>
      <button className="text-sm" disabled={busy} onClick={()=>save({videoShelves:(open?selected:chosenShelves({})).join(',')})}>{open?'Save categories':'Keep defaults'}</button>
    </div>
    {open&&<><CategoryPicker selected={selected} change={change} busy={busy}/>
      <button className="bg-primary text-on-primary rounded-xl py-2 px-4" disabled={busy} onClick={()=>save({videoShelves:selected.join(',')})}>Save and browse</button></>}
  </aside>;
}
