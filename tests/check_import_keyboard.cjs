// Pass a fresh GET-only Playwright demo page per run. No import is submitted.
module.exports=async function checkImport(p,origin,delay=false){
const width=p.viewportSize().width;
if(delay){
let intercepted=false;
await p.route('**/api/admin/manual-import?*',async route=>{
 const request=route.request();
 if(request.method()!=='GET'||new URL(request.url()).searchParams.get('path')!=='Samples')return route.fallback();
 intercepted=true;
 await new Promise(resolve=>setTimeout(resolve,500));
 await route.fulfill({json:{items:[],parent:'',readOnly:true}}).catch(()=>{});
});
await p.goto(origin+'/wanted',{waitUntil:'networkidle'});
p.setDefaultTimeout(3500);
const trigger=p.getByRole('button',{name:/^Import file for/}).first();
await trigger.focus();await p.keyboard.press('Enter');
const dialog=p.getByRole('dialog',{name:'Import file'});
await dialog.waitFor();
const dir=dialog.getByRole('button',{name:'Samples/'});
await dir.focus();await p.keyboard.press('Enter');
await p.waitForTimeout(80);await p.keyboard.press('Escape');
await p.waitForTimeout(900);

if(!intercepted||await dialog.count()||!await trigger.evaluate(el=>el===document.activeElement))throw Error('late response reopened import');
console.log(width,'late response passed');
return;
}
await p.goto(origin+'/wanted',{waitUntil:'networkidle'});
p.setDefaultTimeout(3500);
const trigger=p.getByRole('button',{name:/^Import file for/}).first();
await trigger.focus();await p.keyboard.press('Enter');
const dialog=p.getByRole('dialog',{name:'Import file'});
await dialog.waitFor();
const dir=dialog.getByRole('button',{name:'Samples/'});
await dir.focus();await p.keyboard.press('Enter');
await dialog.getByRole("button",{name:"Fictional Harbor.mkv"}).waitFor();
if(!await dialog.getByRole("button",{name:"Fictional Harbor.mkv"}).isDisabled())throw Error('demo writes enabled');
if(!await dialog.getByRole("button",{name:"Cancel"}).evaluate(x=>x===document.activeElement))throw Error('focus lost');
const next=dialog.getByRole('button',{name:'Next',exact:true});
await next.click();
await dialog.getByRole('button',{name:'Fictional Valley.mkv'}).waitFor();
if(!await next.isDisabled())throw Error('last page still advances');
await dialog.getByRole('button',{name:'Previous',exact:true}).click();
await dialog.getByRole('button',{name:'Fictional Harbor.mkv'}).waitFor();
await p.keyboard.press('Tab');await p.keyboard.press('Enter');
await dir.waitFor();
await p.keyboard.press('Escape');await dialog.waitFor({state:'hidden'});
if(!await trigger.evaluate(el=>document.activeElement===el))throw Error('no focus return');
console.log(width,'import passed');
};
