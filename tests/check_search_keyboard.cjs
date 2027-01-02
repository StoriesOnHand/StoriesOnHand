// Use a fresh Playwright page with GET-only routing to the fictional demo.
module.exports=async function checkSearch(p,origin){
const width=p.viewportSize().width;
await p.goto(origin+'/discover',{waitUntil:'networkidle'});
await p.getByText('Demo · Pro',{exact:true}).waitFor({timeout:4500});
for(const mode of ['Pro','Simple']){
const modes=p.getByRole('group',{name:'Pro view'});
const sw=modes.getByRole('button',{name:'Simple',exact:true});
await modes.getByRole('button',{name:'Pro',pressed:true}).waitFor({timeout:4000});
if(mode==='Simple'){await sw.click({timeout:4000});await modes.getByRole('button',{name:'Simple',pressed:true}).waitFor({timeout:4000});await p.getByText('Demo · Simple',{exact:true}).waitFor({timeout:4500});}
const opener=p.getByRole('button',{name:/^Search/}).first();
await opener.focus({timeout:4000});
await p.keyboard.press('Enter');
const field=p.getByPlaceholder('Jump to a title, release, or setting…');
await field.waitFor({timeout:3500});
await p.getByRole('dialog',{name:'Search',exact:true}).waitFor({timeout:3500});
if(!await field.evaluate(el=>el===document.activeElement))throw Error('no focus');
await p.keyboard.press('Shift+Tab');await p.keyboard.press('Shift+Tab');
if(!await p.evaluate(()=>!!document.activeElement.closest('dialog[open]')))throw Error('focus escaped');
await p.keyboard.press('Escape');
await field.waitFor({state:'hidden',timeout:2500});
if(!await opener.evaluate(el=>el===document.activeElement))throw Error('no focus return');
await p.keyboard.press('Control+k');
await field.waitFor({timeout:3000});
await p.getByRole('button',{name:'Close search',exact:true}).click({timeout:3500});
await field.waitFor({state:'hidden',timeout:2500});
console.log(width,mode,'keyboard passed')
}
};